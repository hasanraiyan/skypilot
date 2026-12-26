use serde::Serialize;
use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager};

const MAX_LOG_ENTRIES: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionStatus {
    Idle = 0,
    Active = 1,
    Paused = 2,
    Stopped = 3,
}

impl SessionStatus {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Active,
            2 => Self::Paused,
            3 => Self::Stopped,
            _ => Self::Idle,
        }
    }
}

/// Fine-grained visual indicator state for the 4 dots on the Skydive pill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentActivity {
    Idle = 0,
    Listening = 1,
    Working = 2,
    Speaking = 3,
    Paused = 4,
    Stopped = 5,
}

impl AgentActivity {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Listening,
            2 => Self::Working,
            3 => Self::Speaking,
            4 => Self::Paused,
            5 => Self::Stopped,
            _ => Self::Idle,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionLogEntry {
    pub timestamp_ms: u128,
    pub level: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StateSnapshot {
    pub status: SessionStatus,
    pub activity: AgentActivity,
    pub mic_muted: bool,
    pub reason: Option<String>,
    pub last_capture_ms: Option<f64>,
    pub last_stop_latency_ms: Option<f64>,
    pub logs: Vec<ActionLogEntry>,
}

struct InnerState {
    reason: Option<String>,
    last_capture_ms: Option<f64>,
    last_stop_latency_ms: Option<f64>,
    logs: VecDeque<ActionLogEntry>,
    app_handle: Option<AppHandle>,
}

pub struct SharedState {
    status_code: AtomicU8,
    activity_code: AtomicU8,
    pub mic_muted: Arc<AtomicBool>,
    /// Fast lock-free flag checked before every injected input event.
    pub cancel_requested: AtomicBool,
    /// True only while SkyPilot is physically injecting mouse/keyboard events.
    pub injecting_input: AtomicBool,
    inner: Mutex<InnerState>,
}

impl SharedState {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            status_code: AtomicU8::new(SessionStatus::Idle as u8),
            activity_code: AtomicU8::new(AgentActivity::Idle as u8),
            mic_muted: Arc::new(AtomicBool::new(false)),
            cancel_requested: AtomicBool::new(false),
            injecting_input: AtomicBool::new(false),
            inner: Mutex::new(InnerState {
                reason: None,
                last_capture_ms: None,
                last_stop_latency_ms: None,
                logs: VecDeque::with_capacity(MAX_LOG_ENTRIES),
                app_handle: None,
            }),
        })
    }

    pub fn set_app_handle(&self, handle: AppHandle) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.app_handle = Some(handle);
        }
    }

    pub fn app_handle(&self) -> Option<AppHandle> {
        self.inner.lock().ok().and_then(|g| g.app_handle.clone())
    }

    /// Temporarily makes the floating pill window click-through so AI clicks at top-center
    /// pass straight through to the app behind it (Chrome tabs, YouTube headers, titlebars).
    pub fn set_pill_click_through(&self, ignore: bool) {
        let handle = self.inner.lock().ok().and_then(|g| g.app_handle.clone());
        if let Some(app) = handle {
            if let Some(win) = app.get_webview_window("main") {
                let _ = win.set_ignore_cursor_events(ignore);
            }
        }
    }

    pub fn status(&self) -> SessionStatus {
        SessionStatus::from_u8(self.status_code.load(Ordering::SeqCst))
    }

    pub fn activity(&self) -> AgentActivity {
        AgentActivity::from_u8(self.activity_code.load(Ordering::SeqCst))
    }

    pub fn is_active(&self) -> bool {
        self.status() == SessionStatus::Active && !self.cancel_requested.load(Ordering::SeqCst)
    }

    pub fn set_activity(&self, activity: AgentActivity) {
        let prev = self.activity_code.swap(activity as u8, Ordering::SeqCst);
        if prev == activity as u8 {
            return;
        }
        let (snapshot, handle) = {
            let inner = self.inner.lock().unwrap();
            (self.build_snapshot_locked(&inner), inner.app_handle.clone())
        };
        if let Some(app) = handle {
            let _ = app.emit("skypilot://state", snapshot);
        }
    }

    /// Broadcasts a visual FX event (edge glow, click ripple, drag trail) to the click-through overlay window.
    pub fn emit_fx(&self, payload: serde_json::Value) {
        let handle = self
            .inner
            .lock()
            .ok()
            .and_then(|inner| inner.app_handle.clone());
        if let Some(app) = handle {
            let _ = app.emit("skypilot://fx", payload);
        }
    }

    pub fn set_mic_muted(&self, muted: bool) {
        self.mic_muted.store(muted, Ordering::SeqCst);
        let (snapshot, handle) = {
            let mut inner = self.inner.lock().unwrap();
            push_log_locked(
                &mut inner.logs,
                "info",
                if muted {
                    "Microphone muted".to_string()
                } else {
                    "Microphone unmuted".to_string()
                },
            );
            (self.build_snapshot_locked(&inner), inner.app_handle.clone())
        };
        if let Some(app) = handle {
            let _ = app.emit("skypilot://state", snapshot);
        }
    }

    pub fn transition(
        &self,
        new_status: SessionStatus,
        reason: Option<String>,
        stop_latency_ms: Option<f64>,
    ) {
        self.status_code.store(new_status as u8, Ordering::SeqCst);
        self.cancel_requested
            .store(new_status != SessionStatus::Active, Ordering::SeqCst);

        let default_activity = match new_status {
            SessionStatus::Active => AgentActivity::Listening,
            SessionStatus::Paused => AgentActivity::Paused,
            SessionStatus::Stopped => AgentActivity::Stopped,
            SessionStatus::Idle => AgentActivity::Idle,
        };
        self.activity_code
            .store(default_activity as u8, Ordering::SeqCst);

        let (snapshot, handle) = {
            let mut inner = self.inner.lock().unwrap();
            inner.reason = reason.clone();
            if let Some(lat) = stop_latency_ms {
                inner.last_stop_latency_ms = Some(lat);
            }
            let level = match new_status {
                SessionStatus::Active => "ok",
                SessionStatus::Paused => "warn",
                SessionStatus::Stopped => "stop",
                SessionStatus::Idle => "info",
            };
            let msg = match reason {
                Some(r) => format!("Session → {:?}: {}", new_status, r),
                None => format!("Session → {:?}", new_status),
            };
            push_log_locked(&mut inner.logs, level, msg);
            (self.build_snapshot_locked(&inner), inner.app_handle.clone())
        };

        if let Some(app) = handle {
            let _ = app.emit("skypilot://state", snapshot);
        }
    }

    pub fn set_last_capture_ms(&self, ms: f64) {
        let (snapshot, handle) = {
            let mut inner = self.inner.lock().unwrap();
            inner.last_capture_ms = Some(ms);
            (self.build_snapshot_locked(&inner), inner.app_handle.clone())
        };
        if let Some(app) = handle {
            let _ = app.emit("skypilot://state", snapshot);
        }
    }

    pub fn log(&self, level: &str, message: impl Into<String>) {
        let (snapshot, handle) = {
            let mut inner = self.inner.lock().unwrap();
            push_log_locked(&mut inner.logs, level, message.into());
            (self.build_snapshot_locked(&inner), inner.app_handle.clone())
        };
        if let Some(app) = handle {
            let _ = app.emit("skypilot://state", snapshot);
        }
    }

    pub fn snapshot(&self) -> StateSnapshot {
        let inner = self.inner.lock().unwrap();
        self.build_snapshot_locked(&inner)
    }

    fn build_snapshot_locked(&self, inner: &InnerState) -> StateSnapshot {
        StateSnapshot {
            status: self.status(),
            activity: self.activity(),
            mic_muted: self.mic_muted.load(Ordering::SeqCst),
            reason: inner.reason.clone(),
            last_capture_ms: inner.last_capture_ms,
            last_stop_latency_ms: inner.last_stop_latency_ms,
            logs: inner.logs.iter().cloned().collect(),
        }
    }
}

fn audit_log_path() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    let dir = PathBuf::from(base).join("SkyPilot");
    let _ = fs::create_dir_all(&dir);
    Some(dir.join("agent.log"))
}

const MAX_AUDIT_LOG_BYTES: u64 = 2 * 1024 * 1024;

fn append_audit_file(timestamp_ms: u128, level: &str, message: &str) {
    // Redact anything that looks like a key/secret or raw typed text before writing to disk.
    let lower = message.to_lowercase();
    if message.contains("AQ.")
        || message.contains("AIza")
        || lower.contains("apikey=")
        || lower.contains("type(\"")
    {
        return;
    }
    if let Some(path) = audit_log_path() {
        // Keep agent.log bounded at 2 MB (rotate to agent.log.old once exceeded).
        if let Ok(meta) = fs::metadata(&path) {
            if meta.len() >= MAX_AUDIT_LOG_BYTES {
                let backup = path.with_extension("log.old");
                let _ = fs::rename(&path, backup);
            }
        }
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(file, "{timestamp_ms} [{level}] {message}");
        }
    }
}

fn push_log_locked(logs: &mut VecDeque<ActionLogEntry>, level: &str, message: String) {
    let timestamp_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    append_audit_file(timestamp_ms, level, &message);
    if logs.len() >= MAX_LOG_ENTRIES {
        logs.pop_front();
    }
    logs.push_back(ActionLogEntry {
        timestamp_ms,
        level: level.to_string(),
        message,
    });
}
