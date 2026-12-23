use crate::state::SharedState;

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

/// Checks whether a goal/URL references explicit adult/NSFW or high-risk illegal content
/// BEFORE executing any browser navigation or sending screenshots to the model.
pub fn is_unsafe_goal(text: &str) -> bool {
    let lower = text.to_lowercase();
    const BLOCKED_TERMS: &[&str] = &[
        "porn",
        "pornhub",
        "xvideos",
        "xnxx",
        "xhamster",
        "redtube",
        "youporn",
        "onlyfans",
        "hentai",
        "nsfw",
        "xxx",
        "chaturbate",
        "stripchat",
        "brazzers",
        "sex.com",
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
        | "read_window_text" | "wait_ms" | "clipboard_read" => ActionRisk::ReadOnly,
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
}
