use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct RecipeStore {
    shortcuts: HashMap<String, String>,
}

fn recipes_path() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(base).join("SkyPilot").join("recipes.json"))
}

fn load_store() -> RecipeStore {
    let Some(path) = recipes_path() else {
        return RecipeStore::default();
    };
    let Ok(raw) = fs::read_to_string(path) else {
        return RecipeStore::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

fn save_store(store: &RecipeStore) {
    let Some(path) = recipes_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string_pretty(store) {
        let _ = fs::write(path, text);
    }
}

fn normalize_tokens(text: &str) -> Vec<String> {
    const STOP: &[&str] = &[
        "the", "a", "an", "on", "to", "in", "for", "of", "my", "with", "using", "via",
        "open", "launch", "start", "double", "click", "doubleclick",
        "desktop", "shortcut", "icon", "app", "application", "profile",
        "window", "please", "pls", "google",
    ];
    let mut out = Vec::new();
    for tok in text
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty() && !STOP.contains(t))
    {
        let s = tok.to_string();
        if !out.contains(&s) {
            out.push(s);
        }
    }
    out
}

/// Returns true only when `goal` is a pure single-shortcut launch request
/// (no multi-step instructions like "and search", "then type", "go to", etc.).
pub fn is_pure_launch_goal(goal: &str) -> bool {
    let g = goal.trim().to_lowercase();
    let starts_ok = g.starts_with("open ")
        || g.starts_with("launch ")
        || g.starts_with("start ")
        || g.starts_with("double click ")
        || g.starts_with("double-click ");
    if !starts_ok {
        return false;
    }
    const MULTI_HINTS: &[&str] = &[
        " and ", " then ", "search", "type ", "play ", "go to", "navigate",
        "http://", "https://", ".com", ".org", ".in", "send ", "message",
    ];
    !MULTI_HINTS.iter().any(|h| g.contains(h))
}

fn desktop_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        let p = PathBuf::from(&profile);
        dirs.push(p.join("Desktop"));
        dirs.push(p.join("OneDrive").join("Desktop"));
    }
    dirs.push(PathBuf::from(r"C:\Users\Public\Desktop"));
    dirs
}

fn scan_desktop_shortcuts() -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    for dir in desktop_dirs() {
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let path = entry.path();
            if path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("lnk"))
                .unwrap_or(false)
            {
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    out.push((stem.to_string(), path));
                }
            }
        }
    }
    out
}

/// Scores how well a shortcut stem matches the requested goal tokens.
/// Returns `Some(score)` only when ALL shortcut-distinguishing tokens match or all goal tokens match.
fn match_score(goal_tokens: &[String], stem: &str) -> Option<usize> {
    if goal_tokens.is_empty() {
        return None;
    }
    let stem_tokens = normalize_tokens(stem);
    if stem_tokens.is_empty() {
        return None;
    }
    let overlap = goal_tokens
        .iter()
        .filter(|gt| stem_tokens.contains(gt))
        .count();
    // Require exact coverage of all goal tokens so "open chrome" doesn't blindly pick "Raiyan - Chrome"
    // unless the user specifically named the profile (e.g. "raiyan chrome").
    if overlap == goal_tokens.len() && overlap == stem_tokens.len() {
        return Some(overlap * 10);
    }
    if goal_tokens.len() >= 2 && overlap == goal_tokens.len() {
        return Some(overlap * 8);
    }
    None
}

/// Resolves a pure launch goal to a desktop `.lnk` shortcut path (using local cache first).
pub fn resolve_shortcut_for_goal(goal: &str) -> Option<(String, PathBuf)> {
    if !is_pure_launch_goal(goal) {
        return None;
    }
    let goal_tokens = normalize_tokens(goal);
    if goal_tokens.is_empty() {
        return None;
    }
    let cache_key = goal_tokens.join(" ");

    let mut store = load_store();
    if let Some(cached_path) = store.shortcuts.get(&cache_key) {
        let p = Path::new(cached_path);
        if p.exists() {
            let label = p
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(&cache_key)
                .to_string();
            return Some((label, p.to_path_buf()));
        }
    }

    let shortcuts = scan_desktop_shortcuts();
    let best = shortcuts
        .into_iter()
        .filter_map(|(stem, path)| match_score(&goal_tokens, &stem).map(|sc| (sc, stem, path)))
        .max_by_key(|(sc, _, _)| *sc);

    if let Some((_, stem, path)) = best {
        store
            .shortcuts
            .insert(cache_key, path.to_string_lossy().to_string());
        save_store(&store);
        return Some((stem, path));
    }
    None
}

/// Pure zero-GUI OS fast-path commands resolved with 0 LLM calls in <50ms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FastOsAction {
    MediaKey { key: &'static str, steps: u32 },
    OpenFolder { name: &'static str, path: PathBuf },
    NavigateUrl { url: String },
}

/// Resolves simple single-intent voice/text goals to instant OS/browser actions (0 LLM calls).
pub fn resolve_fast_os_action(goal: &str) -> Option<FastOsAction> {
    let g = goal.trim().to_lowercase();
    // Never hijack multi-step instructions.
    if g.contains(" and ") || g.contains(" then ") || g.contains("search") {
        return None;
    }

    // 1. Instant media / volume controls
    let media = match g.as_str() {
        "mute" | "mute volume" | "mute audio" | "unmute" | "unmute volume" | "toggle mute" => {
            Some(("mute", 1))
        }
        "volume up" | "increase volume" | "turn up volume" | "louder" => Some(("volup", 5)),
        "volume down" | "decrease volume" | "turn down volume" | "quieter" => Some(("voldown", 5)),
        "pause" | "pause video" | "pause music" | "resume" | "resume video" | "play/pause"
        | "toggle play" => Some(("playpause", 1)),
        "next track" | "next song" | "skip song" | "skip track" => Some(("media_next", 1)),
        "previous track" | "previous song" | "prev song" => Some(("media_prev", 1)),
        _ => None,
    };
    if let Some((key, steps)) = media {
        return Some(FastOsAction::MediaKey { key, steps });
    }

    // 2. Instant allowlisted user folder opens
    if let Some(rest) = g
        .strip_prefix("open ")
        .or_else(|| g.strip_prefix("show "))
        .map(|s| s.trim().trim_end_matches(" folder").trim_start_matches("my ").trim_start_matches("the "))
    {
        if let Some(folder) = match rest {
            "downloads" => Some(("downloads", "Downloads")),
            "documents" => Some(("documents", "Documents")),
            "pictures" => Some(("pictures", "Pictures")),
            "desktop" => Some(("desktop", "Desktop")),
            _ => None,
        } {
            if let Some(profile) = std::env::var_os("USERPROFILE") {
                let p = PathBuf::from(profile).join(folder.1);
                if p.exists() {
                    return Some(FastOsAction::OpenFolder {
                        name: folder.0,
                        path: p,
                    });
                }
            }
        }
    }

    // 3. Instant single-URL navigation ("go to youtube.com", "open github.com")
    if let Some(raw) = g
        .strip_prefix("go to ")
        .or_else(|| g.strip_prefix("navigate to "))
        .or_else(|| g.strip_prefix("open "))
    {
        let target = raw.trim().trim_end_matches('.');
        if !target.contains(' ')
            && (target.starts_with("http://")
                || target.starts_with("https://")
                || (target.contains('.') && target.len() >= 4 && !target.ends_with(".lnk")))
        {
            let url = if target.starts_with("http://") || target.starts_with("https://") {
                target.to_string()
            } else {
                format!("https://{target}")
            };
            if crate::policy::classify_tool("open_url", &serde_json::json!({ "url": url }))
                != crate::policy::ActionRisk::Blocked
            {
                return Some(FastOsAction::NavigateUrl { url });
            }
        }
    }

    None
}

/// Launches a `.lnk` shortcut natively via `explorer.exe` (preserves `--profile-directory=...` args,
/// zero console flash, zero shell injection).
pub fn launch_shortcut(path: &Path) -> Result<(), String> {
    std::process::Command::new("explorer.exe")
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Failed to launch shortcut: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_pure_launch_goals_only() {
        assert!(is_pure_launch_goal("Double click the Raiyan - Chrome desktop shortcut"));
        assert!(is_pure_launch_goal("Open Google Chrome"));
        assert!(!is_pure_launch_goal("Open Chrome and go to youtube.com"));
        assert!(!is_pure_launch_goal("Click the Ask ChatGPT box and type hello"));
    }

    #[test]
    fn matches_profile_specific_chrome_shortcut_safely() {
        let tokens_raiyan = normalize_tokens("Double click the Raiyan - Chrome desktop shortcut");
        assert!(match_score(&tokens_raiyan, "Raiyan - Chrome").is_some());
        assert!(match_score(&tokens_raiyan, "Sadique - Chrome").is_none());

        let tokens_verbose = normalize_tokens("Open Google Chrome using the Raiyan - Chrome profile shortcut");
        assert!(match_score(&tokens_verbose, "Raiyan - Chrome").is_some());

        let tokens_generic = normalize_tokens("Open Chrome");
        // Generic "Open Chrome" must NOT blindly match a profile-specific shortcut.
        assert!(match_score(&tokens_generic, "Raiyan - Chrome").is_none());
        assert!(match_score(&tokens_generic, "Chrome").is_some());
    }

    #[test]
    fn resolves_zero_llm_fast_os_actions() {
        assert_eq!(
            resolve_fast_os_action("Volume up"),
            Some(FastOsAction::MediaKey { key: "volup", steps: 5 })
        );
        assert_eq!(
            resolve_fast_os_action("Mute"),
            Some(FastOsAction::MediaKey { key: "mute", steps: 1 })
        );
        assert_eq!(
            resolve_fast_os_action("go to youtube.com"),
            Some(FastOsAction::NavigateUrl { url: "https://youtube.com".to_string() })
        );
        // Must reject multi-step goals.
        assert!(resolve_fast_os_action("open youtube.com and search music").is_none());
        // Must respect safety blocklist.
        assert!(resolve_fast_os_action("open pornhub.com").is_none());
    }
}
