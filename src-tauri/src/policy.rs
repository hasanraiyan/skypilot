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
];

pub fn classify_tool(name: &str, args: &serde_json::Value) -> ActionRisk {
    match name {
        "list_windows" | "get_active_window" | "capture_screen" | "inspect_uia"
        | "read_window_text" | "wait_ms" => ActionRisk::ReadOnly,
        "focus_window" | "move_mouse" | "click_at" | "type_text" | "press_key"
        | "invoke_element" => ActionRisk::Input,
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
            "Policy blocked '{name}' (not allowlisted in Phase 3 autonomous mode)."
        )),
    }
}
