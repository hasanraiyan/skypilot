use crate::state::SharedState;
use std::collections::HashSet;
use std::sync::OnceLock;

const BLOCKED_DOMAINS_RAW: &str = include_str!("../data/blocked_domains.txt");
static BLOCKED_DOMAINS: OnceLock<HashSet<&'static str>> = OnceLock::new();

fn blocked_domains() -> &'static HashSet<&'static str> {
    BLOCKED_DOMAINS.get_or_init(|| {
        BLOCKED_DOMAINS_RAW
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect()
    })
}

/// Checks exact domain and every parent suffix (e.g. `m.example.com` -> `example.com`).
pub fn is_blocked_domain(host: &str) -> bool {
    let mut h = host
        .trim()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if let Some(stripped) = h.strip_prefix("www.") {
        h = stripped.to_string();
    }
    if h.is_empty() || !h.contains('.') {
        return false;
    }
    let set = blocked_domains();
    let mut cur: &str = &h;
    loop {
        if set.contains(cur) {
            return true;
        }
        match cur.find('.') {
            Some(idx) => {
                let next = &cur[idx + 1..];
                if !next.contains('.') {
                    return false;
                }
                cur = next;
            }
            None => return false,
        }
    }
}

/// Extracts domain-like tokens from free-form goals or URLs and checks the offline blocklist.
fn contains_blocked_domain(text: &str) -> bool {
    for raw in text.split_whitespace() {
        let cleaned = raw
            .trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '.' && c != '-' && c != ':' && c != '/');
        if cleaned.is_empty() {
            continue;
        }
        let no_scheme = cleaned
            .strip_prefix("https://")
            .or_else(|| cleaned.strip_prefix("http://"))
            .unwrap_or(cleaned);
        let host_port = no_scheme.split('/').next().unwrap_or(no_scheme);
        let host = host_port.split('?').next().unwrap_or(host_port);
        let host = host.split(':').next().unwrap_or(host);
        if host.contains('.') && is_blocked_domain(host) {
            return true;
        }
    }
    false
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionRisk {
    ReadOnly,
    Input,
    Launch,
    Blocked,
}

const ALLOWED_APPS: &[&str] = &[
    "notepad.exe",
    "notepad",
    "calc.exe",
    "calc",
    "mspaint.exe",
    "mspaint",
    "explorer.exe",
    "explorer",
    "code.exe",
    "code",
    "chrome.exe",
    "chrome",
    "msedge.exe",
    "msedge",
    "spotify.exe",
    "spotify",
];

/// Strict read-only command allowlist for autonomous `run_safe_command` (no shell chaining).
fn is_safe_command(cmd: &str) -> bool {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return false;
    }
    // Block shell chaining / redirection / env-expansion / subshell metacharacters.
    const FORBIDDEN: &[char] = &['&', '|', ';', '>', '<', '`', '$', '%', '\n', '\r'];
    if trimmed.chars().any(|c| FORBIDDEN.contains(&c)) {
        return false;
    }
    let lower = trimmed.to_lowercase();
    if lower.contains("--output") || lower.contains(" -o ") {
        return false;
    }
    let exact_or_arg = [
        "git status",
        "git diff",
        "git log",
        "git branch",
        "dir",
        "whoami",
        "hostname",
        "date /t",
        "time /t",
        "ipconfig",
        "ver",
        "echo",
    ];
    exact_or_arg
        .iter()
        .any(|p| lower == *p || lower.starts_with(&format!("{p} ")))
}

fn is_safe_url(url: &str) -> bool {
    let lower = url.trim().to_lowercase();
    (lower.starts_with("https://") || lower.starts_with("http://")) && !is_unsafe_goal(&lower)
}

/// Checks whether a goal/URL references an offline-blocked adult domain (76k+ list)
/// OR explicit adult/NSFW phrasing BEFORE executing any browser navigation.
pub fn is_unsafe_goal(text: &str) -> bool {
    if contains_blocked_domain(text) {
        return true;
    }
    let lower = text.to_lowercase();
    const BLOCKED_TERMS: &[&str] = &[
        "porn",
        "hentai",
        "nsfw",
        "adult video",
        "explicit video",
        "nude generator",
        "undress ai",
        "deepnude",
    ];
    BLOCKED_TERMS.iter().any(|t| lower.contains(t))
}

pub fn classify_tool(name: &str, args: &serde_json::Value) -> ActionRisk {
    match name {
        "list_windows" | "get_active_window" | "capture_screen" | "inspect_uia"
        | "read_window_text" | "wait_ms" | "clipboard_read"
        | "set_avatar_emotion" | "trigger_avatar_reaction" | "memory" => ActionRisk::ReadOnly,
        "focus_window" | "set_window_state" | "move_mouse" | "click_at" | "click_id"
        | "drag_mouse" | "scroll" | "type_text" | "press_key" | "hotkey" | "invoke_element"
        | "clipboard_write" => ActionRisk::Input,
        "launch_app" => {
            let app = args
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_lowercase();
            if ALLOWED_APPS.contains(&app.as_str()) {
                ActionRisk::Launch
            } else {
                ActionRisk::Blocked
            }
        }
        "open_url" => {
            let url = args.get("url").and_then(|v| v.as_str()).unwrap_or("");
            if is_safe_url(url) {
                ActionRisk::Launch
            } else {
                ActionRisk::Blocked
            }
        }
        "media_key" => ActionRisk::Input,
        "open_folder" => ActionRisk::Launch,
        "run_safe_command" => {
            let cmd = args.get("command").and_then(|v| v.as_str()).unwrap_or("");
            if is_safe_command(cmd) {
                ActionRisk::Launch
            } else {
                ActionRisk::Blocked
            }
        }
        _ => ActionRisk::Blocked,
    }
}

/// Deterministic policy enforcement executed OUTSIDE the LLM loop.
pub fn authorize(state: &SharedState, name: &str, args: &serde_json::Value) -> Result<(), String> {
    let risk = classify_tool(name, args);
    match risk {
        ActionRisk::ReadOnly => Ok(()),
        ActionRisk::Input | ActionRisk::Launch => {
            if !state.is_active() {
                return Err("Action blocked: session is paused or stopped.".to_string());
            }
            Ok(())
        }
        ActionRisk::Blocked => Err(format!(
            "Policy blocked '{name}' (unsafe or not allowlisted)."
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn open_url_only_allows_http_and_https() {
        assert_eq!(
            classify_tool("open_url", &json!({ "url": "https://youtube.com" })),
            ActionRisk::Launch
        );
        assert_eq!(
            classify_tool("open_url", &json!({ "url": "file:///C:/Windows/System32/cmd.exe" })),
            ActionRisk::Blocked
        );
        assert_eq!(
            classify_tool("open_url", &json!({ "url": "javascript:alert(1)" })),
            ActionRisk::Blocked
        );
    }

    #[test]
    fn safe_command_blocks_injection_chaining() {
        assert_eq!(
            classify_tool("run_safe_command", &json!({ "command": "git status" })),
            ActionRisk::Launch
        );
        assert_eq!(
            classify_tool("run_safe_command", &json!({ "command": "git status && del foo" })),
            ActionRisk::Blocked
        );
        assert_eq!(
            classify_tool("run_safe_command", &json!({ "command": "rm -rf /" })),
            ActionRisk::Blocked
        );
    }

    #[test]
    fn offline_blocklist_blocks_adult_domains_without_false_positives() {
        assert!(blocked_domains().len() > 50_000);
        assert!(is_blocked_domain("pornhub.com"));
        assert!(is_blocked_domain("www.pornhub.com"));
        assert!(is_blocked_domain("m.xvideos.com"));
        assert!(is_unsafe_goal("Open https://www.pornhub.com/video in Chrome"));
        assert!(is_unsafe_goal("go to pornai.com"));
        assert!(!is_blocked_domain("youtube.com"));
        assert!(!is_blocked_domain("github.com"));
        assert!(!is_unsafe_goal("Open Google Chrome and play Aashiq Banaya Aapne on YouTube"));
    }
}
