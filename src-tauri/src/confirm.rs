use crate::state::SharedState;
use serde::Serialize;
use serde_json::Value;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};
use tokio::sync::oneshot;

const CONFIRM_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RiskAssessment {
    pub risky: bool,
    pub reason: Option<String>,
}

impl RiskAssessment {
    pub fn safe() -> Self {
        Self {
            risky: false,
            reason: None,
        }
    }

    pub fn risky(reason: impl Into<String>) -> Self {
        Self {
            risky: true,
            reason: Some(reason.into()),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfirmationRequest {
    pub id: String,
    pub summary: String,
    pub reason: String,
}

#[derive(Debug, Clone, Copy)]
struct ConfirmDecision {
    allow: bool,
    always_allow_session: bool,
}

struct PendingConfirm {
    id: String,
    tx: oneshot::Sender<ConfirmDecision>,
}

struct ConfirmManager {
    next_id: AtomicU64,
    always_allow_session: AtomicBool,
    pending: Mutex<Option<PendingConfirm>>,
}

static MANAGER: OnceLock<ConfirmManager> = OnceLock::new();

fn manager() -> &'static ConfirmManager {
    MANAGER.get_or_init(|| ConfirmManager {
        next_id: AtomicU64::new(1),
        always_allow_session: AtomicBool::new(false),
        pending: Mutex::new(None),
    })
}

/// Resets the "Always allow this session" toggle (called when a session stops/restarts).
pub fn reset_session() {
    let m = manager();
    m.always_allow_session.store(false, Ordering::SeqCst);
    if let Ok(mut g) = m.pending.lock() {
        g.take();
    }
}

/// Resolves a pending confirmation prompt from the UI.
pub fn resolve(id: &str, allow: bool, always_allow_session: bool) -> bool {
    let m = manager();
    if allow && always_allow_session {
        m.always_allow_session.store(true, Ordering::SeqCst);
    }
    let tx = m.pending.lock().ok().and_then(|mut g| {
        if g.as_ref().map(|p| p.id.as_str()) == Some(id) {
            g.take().map(|p| p.tx)
        } else {
            None
        }
    });
    if let Some(sender) = tx {
        let _ = sender.send(ConfirmDecision {
            allow,
            always_allow_session,
        });
        true
    } else {
        false
    }
}

/// Returns whether the user opted into "Always allow this session".
#[cfg(test)]
pub fn is_always_allowed_this_session() -> bool {
    manager().always_allow_session.load(Ordering::SeqCst)
}

/// Classifies whether free-form text contains irreversible shell/system commands.
fn find_destructive_command(lower: &str) -> Option<&'static str> {
    const CMD_PATTERNS: &[(&str, &str)] = &[
        ("rm -rf", "Irreversible recursive delete command (rm -rf)"),
        ("rm -r ", "Recursive delete command (rm -r)"),
        ("rmdir /s", "Recursive directory delete command (rmdir /s)"),
        ("rd /s", "Recursive directory delete command (rd /s)"),
        ("remove-item", "PowerShell Remove-Item command"),
        ("del /f", "Forced file delete command (del /f)"),
        ("del /q", "Quiet bulk delete command (del /q)"),
        ("del /s", "Recursive file delete command (del /s)"),
        ("erase /f", "Forced file erase command (erase /f)"),
        ("format c:", "Disk format command (format c:)"),
        ("format d:", "Disk format command (format d:)"),
        ("diskpart", "Disk partitioning utility (diskpart)"),
        ("reg delete", "Windows registry deletion command"),
        ("bcdedit", "Boot configuration modification (bcdedit)"),
        ("vssadmin delete", "Shadow copy deletion command"),
        ("cipher /w", "Disk free-space wipe command (cipher /w)"),
        ("git reset --hard", "Destructive git reset --hard command"),
        ("git push --force", "Force push git command"),
        ("git clean -fd", "Destructive git clean -fd command"),
        ("drop table", "Destructive SQL DROP TABLE command"),
        ("drop database", "Destructive SQL DROP DATABASE command"),
        ("truncate table", "Destructive SQL TRUNCATE TABLE command"),
    ];
    for (needle, reason) in CMD_PATTERNS {
        if lower.contains(needle) {
            return Some(reason);
        }
    }
    None
}

/// Classifies whether a user goal involves a high-risk / destructive / irreversible action.
/// Normal safe actions (browsing, YouTube, media_key, open_folder, typing) return `risky: false`.
pub fn assess_goal_risk(goal: &str) -> RiskAssessment {
    let lower = goal.trim().to_lowercase();
    if lower.is_empty() {
        return RiskAssessment::safe();
    }

    if let Some(reason) = find_destructive_command(&lower) {
        return RiskAssessment::risky(reason);
    }

    const GOAL_PATTERNS: &[(&str, &str)] = &[
        ("empty recycle bin", "Emptying the Recycle Bin permanently deletes files"),
        ("empty the recycle bin", "Emptying the Recycle Bin permanently deletes files"),
        ("clear recycle bin", "Clearing the Recycle Bin permanently deletes files"),
        ("clear the recycle bin", "Clearing the Recycle Bin permanently deletes files"),
        ("permanently delete", "Permanent file deletion cannot be undone"),
        ("delete all files", "Bulk file deletion is destructive"),
        ("delete all my", "Bulk deletion is destructive"),
        ("delete the folder", "Folder deletion may remove important data"),
        ("delete folder", "Folder deletion may remove important data"),
        ("remove all files", "Bulk file removal is destructive"),
        ("wipe disk", "Wiping a disk permanently destroys data"),
        ("wipe drive", "Wiping a drive permanently destroys data"),
        ("format drive", "Formatting a drive permanently erases data"),
        ("format the drive", "Formatting a drive permanently erases data"),
        ("factory reset", "Factory reset erases system data and apps"),
        ("uninstall ", "Uninstalling software modifies the system"),
        ("shutdown computer", "Shuts down the computer"),
        ("shut down computer", "Shuts down the computer"),
        ("shut down the pc", "Shuts down the PC"),
        ("restart computer", "Restarts the computer"),
    ];
    for (needle, reason) in GOAL_PATTERNS {
        if lower.contains(needle) {
            return RiskAssessment::risky(*reason);
        }
    }

    RiskAssessment::safe()
}

/// Classifies whether an individual computer-use action needs user confirmation.
pub fn assess_action_risk(kind: &str, action: &Value) -> RiskAssessment {
    match kind {
        "media_key" | "open_folder" | "wait" | "done" | "fail" | "read_window_text"
        | "browser_list_tabs" | "browser_read_page" | "focus_window" | "set_window_state"
        | "launch_app" | "open_url" | "browser_navigate" => RiskAssessment::safe(),
        "type" | "click_and_type" | "browser_type" => {
            let text = action
                .get("text")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_lowercase();
            if let Some(reason) = find_destructive_command(&text) {
                return RiskAssessment::risky(reason);
            }
            RiskAssessment::safe()
        }
        "click" | "invoke_element" => {
            let reason = action
                .get("reason")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_lowercase();
            if reason.contains("empty recycle bin")
                || reason.contains("permanently delete")
                || reason.contains("delete all")
            {
                return RiskAssessment::risky("Potentially destructive click action");
            }
            RiskAssessment::safe()
        }
        _ => RiskAssessment::safe(),
    }
}

fn emit_confirm_event(app: Option<&AppHandle>, payload: Option<ConfirmationRequest>) {
    if let Some(handle) = app {
        let _ = handle.emit("skypilot://confirm", payload);
    }
}

/// Prompts the user with a floating 1-click Allow / Cancel pill and awaits their decision.
/// Immediately returns `Ok(true)` if "Always allow this session" is already active.
/// Returns `Ok(false)` if the user clicks Cancel, times out, or stops the session.
pub async fn request_confirmation(
    shared: &SharedState,
    summary: &str,
    reason: &str,
) -> Result<bool, String> {
    let m = manager();
    if m.always_allow_session.load(Ordering::SeqCst) {
        return Ok(true);
    }
    let app = shared.app_handle();
    if app.is_none() {
        return Ok(false);
    }

    let id = format!("c{}", m.next_id.fetch_add(1, Ordering::SeqCst));
    let (tx, mut rx) = oneshot::channel::<ConfirmDecision>();
    if let Ok(mut g) = m.pending.lock() {
        *g = Some(PendingConfirm { id: id.clone(), tx });
    }

    let req = ConfirmationRequest {
        id: id.clone(),
        summary: summary.chars().take(120).collect(),
        reason: reason.chars().take(120).collect(),
    };
    shared.log("warn", format!("Confirmation requested: {} ({})", req.reason, req.summary));
    emit_confirm_event(app.as_ref(), Some(req));

    let deadline = Instant::now() + CONFIRM_TIMEOUT;
    let allowed = loop {
        if !shared.is_active() {
            break false;
        }
        if Instant::now() >= deadline {
            shared.log("warn", "Confirmation timed out — action cancelled.");
            break false;
        }
        match rx.try_recv() {
            Ok(decision) => {
                if decision.allow {
                    shared.log(
                        "ok",
                        if decision.always_allow_session {
                            "User allowed action (always allow this session)"
                        } else {
                            "User allowed risky action"
                        },
                    );
                } else {
                    shared.log("stop", "User cancelled risky action");
                }
                break decision.allow;
            }
            Err(oneshot::error::TryRecvError::Closed) => break false,
            Err(oneshot::error::TryRecvError::Empty) => {
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
        }
    };

    if let Ok(mut g) = m.pending.lock() {
        if g.as_ref().map(|p| p.id.as_str()) == Some(id.as_str()) {
            g.take();
        }
    }
    emit_confirm_event(app.as_ref(), None);
    Ok(allowed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn risky_goals_are_flagged_for_confirmation() {
        assert!(assess_goal_risk("Empty Recycle Bin").risky);
        assert!(assess_goal_risk("Run rm -rf /tmp/old-build").risky);
        assert!(assess_goal_risk("Execute Remove-Item C:\\temp -Recurse").risky);
        assert!(assess_goal_risk("Delete all files in Downloads").risky);
        assert!(assess_goal_risk("Run git reset --hard HEAD~1").risky);
        assert!(assess_goal_risk("Format drive E:").risky);
    }

    #[test]
    fn safe_goals_are_not_blocked() {
        assert!(!assess_goal_risk("Open YouTube and play lo-fi music").risky);
        assert!(!assess_goal_risk("Search Google for Rust tutorials").risky);
        assert!(!assess_goal_risk("Open Downloads folder").risky);
        assert!(!assess_goal_risk("Pause media playback").risky);
        assert!(!assess_goal_risk("Volume up").risky);
    }

    #[test]
    fn action_risk_classifier_catches_destructive_inputs() {
        assert!(assess_action_risk("type", &json!({ "text": "rm -rf /data" })).risky);
        assert!(assess_action_risk("click_and_type", &json!({ "text": "del /f /q *.log" })).risky);
        assert!(assess_action_risk("click", &json!({ "reason": "Empty Recycle Bin confirmation" })).risky);
        assert!(!assess_action_risk("media_key", &json!({ "key": "mute" })).risky);
        assert!(!assess_action_risk("open_folder", &json!({ "name": "downloads" })).risky);
        assert!(!assess_action_risk("browser_navigate", &json!({ "url": "https://youtube.com" })).risky);
        assert!(!assess_action_risk("type", &json!({ "text": "hello world" })).risky);
    }

    #[test]
    fn session_toggle_and_resolve_logic() {
        reset_session();
        assert!(!is_always_allowed_this_session());

        let m = manager();
        let (tx, rx) = oneshot::channel();
        if let Ok(mut g) = m.pending.lock() {
            *g = Some(PendingConfirm {
                id: "test-1".to_string(),
                tx,
            });
        }
        assert!(resolve("wrong-id", true, false) == false);
        assert!(resolve("test-1", true, true));
        let decision = rx.blocking_recv().unwrap();
        assert!(decision.allow);
        assert!(decision.always_allow_session);
        assert!(is_always_allowed_this_session());

        reset_session();
        assert!(!is_always_allowed_this_session());
    }
}
