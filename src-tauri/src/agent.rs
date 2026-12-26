use crate::{
    audio, capture, computer_agent, credentials, input, loop_guard, memory, overlay, policy,
    privacy, session_recorder, state, telemetry, tool_registry, uia, vision_policy,
    visual_designer, wake_word, windows_api,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use state::{AgentActivity, SessionStatus, SharedState};
use std::collections::HashMap;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::Emitter;
use tokio::sync::mpsc;
use tokio_tungstenite::{connect_async, tungstenite::Message};

const IDLE_TIMEOUT_SECS: u64 = 90;
const MAX_RECONNECTS: u32 = 3;
const REPEAT_SUPPRESS_WINDOW: Duration = Duration::from_secs(12);

fn normalize_transcript(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace())
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn transcript_is_repeat(prev: &str, now: &str) -> bool {
    if now.len() < 12 {
        return false;
    }
    if prev.starts_with(now) || now.starts_with(prev) {
        return true;
    }
    let a: std::collections::HashSet<&str> = prev.split_whitespace().collect();
    let b: std::collections::HashSet<&str> = now.split_whitespace().collect();
    if a.len() < 4 || b.len() < 4 {
        return false;
    }
    let inter = a.intersection(&b).count() as f32;
    let union = a.union(&b).count() as f32;
    union > 0.0 && (inter / union) >= 0.55
}

fn norm_to_screen(nx: i64, ny: i64, screen_w: u32, screen_h: u32) -> (i32, i32) {
    let cx = nx.clamp(0, 1000) as f64 / 1000.0;
    let cy = ny.clamp(0, 1000) as f64 / 1000.0;
    let px = (cx * screen_w.saturating_sub(1) as f64).round() as i32;
    let py = (cy * screen_h.saturating_sub(1) as f64).round() as i32;
    (px, py)
}

fn extract_action_marker(
    name: &str,
    args: &Value,
    screen_w: u32,
    screen_h: u32,
) -> Option<overlay::ActionMarker> {
    match name {
        "click_at" => {
            let nx = args.get("x").and_then(|v| v.as_i64())?;
            let ny = args.get("y").and_then(|v| v.as_i64())?;
            let (x, y) = norm_to_screen(nx, ny, screen_w, screen_h);
            Some(overlay::ActionMarker::Click { x, y })
        }
        "drag_mouse" => {
            let (x1, y1) = norm_to_screen(
                args.get("x1").and_then(|v| v.as_i64())?,
                args.get("y1").and_then(|v| v.as_i64())?,
                screen_w,
                screen_h,
            );
            let (x2, y2) = norm_to_screen(
                args.get("x2").and_then(|v| v.as_i64())?,
                args.get("y2").and_then(|v| v.as_i64())?,
                screen_w,
                screen_h,
            );
            Some(overlay::ActionMarker::Drag { x1, y1, x2, y2 })
        }
        _ => None,
    }
}

#[derive(Debug)]
enum LiveCmd {
    SendText(String),
    Stop,
}

#[derive(Debug)]
enum LoopOutcome {
    CleanExit,
    RetryableDrop(String),
}

/// Manages ONE persistent Gemini Live WebSocket session across turns
/// with continuous 16 kHz mic input (+ local VAD), 24 kHz speaker output,
/// task-scoped Adaptive Vision (JPEG + perceptual diff, 0 FPS at rest),
/// barge-in, auto-reconnect on transient drops, and clean emergency shutdown.
type BgTaskMap = HashMap<String, (Arc<AtomicBool>, Arc<Mutex<computer_agent::TaskProgress>>)>;

pub struct LiveSessionManager {
    tx: Mutex<Option<mpsc::UnboundedSender<LiveCmd>>>,
    resumption_handle: Mutex<Option<String>>,
    /// Fix #7: task registry lives on LiveSessionManager so tasks survive WebSocket reconnects.
    bg_tasks: Arc<Mutex<BgTaskMap>>,
    next_task_id: Arc<AtomicUsize>,
    active_bg_tasks: Arc<AtomicUsize>,
    /// Compact rolling memory of last 3 completed tasks (carried forward across context compaction!).
    recent_tasks: Arc<Mutex<Vec<String>>>,
}

impl LiveSessionManager {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            tx: Mutex::new(None),
            resumption_handle: Mutex::new(None),
            bg_tasks: Arc::new(Mutex::new(HashMap::new())),
            next_task_id: Arc::new(AtomicUsize::new(1)),
            active_bg_tasks: Arc::new(AtomicUsize::new(0)),
            recent_tasks: Arc::new(Mutex::new(Vec::new())),
        })
    }

    pub fn is_connected(&self) -> bool {
        self.tx.lock().map(|g| g.is_some()).unwrap_or(false)
    }

    pub fn stop(&self) {
        if let Ok(tasks) = self.bg_tasks.lock() {
            for (cancel, _) in tasks.values() {
                cancel.store(true, Ordering::SeqCst);
            }
        }
        if let Ok(mut guard) = self.tx.lock() {
            if let Some(tx) = guard.take() {
                let _ = tx.send(LiveCmd::Stop);
            }
        }
    }

    /// Sends a text prompt into the existing live session, or starts a new persistent
    /// session (with selected mic + speaker + adaptive vision) if none is active.
    pub fn send_or_start(
        self: &Arc<Self>,
        shared: Arc<SharedState>,
        tel: Arc<telemetry::Telemetry>,
        prompt: Option<String>,
        model_id: String,
        live_screen: bool,
        mic_name: Option<String>,
        speaker_name: Option<String>,
    ) -> Result<(), String> {
        // Fast path: reuse already-open persistent session (zero reconnect delay!)
        if let Ok(guard) = self.tx.lock() {
            if let Some(ref existing_tx) = *guard {
                if let Some(text) = prompt {
                    existing_tx
                        .send(LiveCmd::SendText(text))
                        .map_err(|_| "Live session closed.".to_string())?;
                }
                return Ok(());
            }
        }

        let api_key = credentials::read_api_key()
            .ok_or_else(|| "Gemini API key not set in Windows Credential Manager.".to_string())?;

        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<LiveCmd>();
        let mut initial_prompts = Vec::new();
        if let Some(text) = prompt {
            initial_prompts.push(text);
        }

        {
            let mut guard = self.tx.lock().unwrap();
            *guard = Some(cmd_tx);
        }

        // Fix #2: transition back to Active BEFORE spawning so Stop -> Start always works cleanly!
        shared.transition(
            SessionStatus::Active,
            Some("Connecting to Gemini Live".to_string()),
            None,
        );
        shared.set_activity(AgentActivity::Working);

        let manager = Arc::clone(self);
        tauri::async_runtime::spawn(async move {
            let mut attempt: u32 = 0;
            let mut carry_prompts = initial_prompts;

            loop {
                if shared.status() == SessionStatus::Stopped {
                    break;
                }
                let resume = manager.resumption_handle.lock().ok().and_then(|g| g.clone());
                let res = run_persistent_loop(
                    Arc::clone(&manager),
                    Arc::clone(&shared),
                    Arc::clone(&tel),
                    api_key.clone(),
                    model_id.clone(),
                    live_screen,
                    mic_name.clone(),
                    speaker_name.clone(),
                    resume,
                    &mut carry_prompts,
                    &mut cmd_rx,
                )
                .await;

                match res {
                    Ok(LoopOutcome::CleanExit) => break,
                    Ok(LoopOutcome::RetryableDrop(reason)) => {
                        if shared.status() == SessionStatus::Stopped || attempt >= MAX_RECONNECTS {
                            shared.log("stop", format!("Disconnected: {reason}"));
                            break;
                        }
                        attempt += 1;
                        let backoff = 1u64 << (attempt - 1); // 1s, 2s, 4s
                        shared.log(
                            "warn",
                            format!("Transient drop ({reason}) — auto-reconnecting ({attempt}/{MAX_RECONNECTS}) in {backoff}s"),
                        );
                        tokio::time::sleep(Duration::from_secs(backoff)).await;
                    }
                    Err(e) => {
                        // Treat transient network/socket errors as retryable with backoff.
                        if (e.contains("10054") || e.contains("1008") || e.contains("WebSocket error") || e.contains("connect failed"))
                            && shared.status() != SessionStatus::Stopped
                            && attempt < MAX_RECONNECTS
                        {
                            if e.contains("1008") {
                                if let Ok(mut g) = manager.resumption_handle.lock() {
                                    *g = None;
                                }
                            }
                            attempt += 1;
                            let backoff = 1u64 << (attempt - 1);
                            shared.log(
                                "warn",
                                format!("Connection error ({e}) — retrying ({attempt}/{MAX_RECONNECTS}) in {backoff}s"),
                            );
                            tokio::time::sleep(Duration::from_secs(backoff)).await;
                            continue;
                        }
                        shared.log("stop", e);
                        break;
                    }
                }
            }

            if let Ok(mut guard) = manager.tx.lock() {
                *guard = None;
            }
            if shared.status() != SessionStatus::Stopped {
                shared.transition(
                    SessionStatus::Idle,
                    Some("Live session closed".to_string()),
                    None,
                );
            }
        });

        Ok(())
    }
}

fn tool_declarations() -> Value {
    tool_registry::active_declarations()
}

fn compact_ui_context() -> Value {
    let wins = windows_api::list_windows();
    let active = wins
        .iter()
        .find(|w| w.is_active)
        .map(|w| {
            let title: String = w.title.chars().take(48).collect();
            let prof = uia::detect_browser_profile(w.hwnd, &w.process_name, &w.title)
                .map(|p| format!(" [profile={p}]"))
                .unwrap_or_default();
            format!("{}{prof} | {}", w.process_name, title)
        });
    let open: Vec<String> = wins
        .iter()
        .take(6)
        .map(|w| {
            let mark = if w.is_active { "*" } else { "" };
            let title: String = w.title.chars().take(28).collect();
            let prof = uia::detect_browser_profile(w.hwnd, &w.process_name, &w.title)
                .map(|p| format!("[{p}]"))
                .unwrap_or_default();
            format!("{}{mark}{prof}:{}", w.process_name.trim_end_matches(".exe"), title)
        })
        .collect();
    json!({
        "active": active,
        "open": open,
    })
}

fn compact_windows_list() -> String {
    windows_api::list_windows()
        .into_iter()
        .take(20)
        .map(|w| {
            let star = if w.is_active { "*" } else { "-" };
            let title: String = w.title.replace(['|', '\n', '\r'], " ").chars().take(52).collect();
            format!("{}|{}|{}x{}|{}|{}", w.hwnd, w.process_name, w.width, w.height, star, title)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Exact post-tool screenshot policy:
/// Returns `Some(settle_ms)` for visual/state-changing tools so Gemini receives a fresh JPEG
/// synchronously right after `toolResponse`, and `None` for read-only/volume tools (0 wasted tokens).
fn post_action_settle_ms(name: &str, args: &Value) -> Option<u64> {
    match name {
        "click_at" | "click_id" => Some(180),
        "drag_mouse" => Some(150),
        "invoke_element" => Some(220),
        "scroll" => Some(160),
        "focus_window" => Some(120),
        "set_window_state" => Some(180),
        "launch_app" => Some(180),
        "open_url" => Some(750),
        "hotkey" => Some(200),
        "press_key" => {
            let k = args
                .get("key")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_lowercase();
            // Skip pure volume/mute keys — screen does not change.
            if matches!(k.as_str(), "volup" | "volume_up" | "voldown" | "volume_down" | "mute" | "volume_mute") {
                None
            } else {
                Some(180)
            }
        }
        _ => None,
    }
}

struct SessionToolState {
    loop_guard: loop_guard::LoopGuard,
    last_uia_hwnd: Option<isize>,
    last_uia_elements: Vec<uia::UiaElementInfo>,
    last_uia_lines: Vec<String>,
}

impl SessionToolState {
    fn new() -> Self {
        Self {
            loop_guard: loop_guard::LoopGuard::new(),
            last_uia_hwnd: None,
            last_uia_elements: Vec::new(),
            last_uia_lines: Vec::new(),
        }
    }
}

fn active_window_summary() -> Value {
    match windows_api::get_active_window() {
        Some(w) => json!({ "hwnd": w.hwnd, "title": w.title, "proc": w.process_name }),
        None => Value::Null,
    }
}

fn execute_tool(
    state: &SharedState,
    live_stream: Option<&capture::LiveScreenStream>,
    tool_state: &mut SessionToolState,
    name: &str,
    args: &Value,
) -> (Value, Option<(&'static str, String)>) {
    if !tool_registry::is_enabled(name) {
        let msg = format!("Tool '{name}' is not registered in the active tool registry.");
        state.log("warn", msg.clone());
        return (json!({ "ok": false, "error": msg }), None);
    }

    if let Err(reason) = policy::authorize(state, name, args) {
        state.log("warn", reason.clone());
        return (json!({ "ok": false, "error": reason }), None);
    }

    match name {
        "list_windows" => (
            json!({ "ok": true, "fmt": "hwnd|proc|WxH|*|title", "rows": compact_windows_list() }),
            None,
        ),
        "get_active_window" => (
            json!({ "ok": true, "active": active_window_summary() }),
            None,
        ),
        "focus_window" => {
            let hwnd = args.get("hwnd").and_then(|v| v.as_i64()).unwrap_or(0) as isize;
            match windows_api::focus_window(hwnd) {
                Ok(_) => {
                    state.log("ok", format!("Agent focused window 0x{hwnd:x}"));
                    (json!({ "ok": true, "active": active_window_summary() }), None)
                }
                Err(e) => (json!({ "ok": false, "error": e }), None),
            }
        }
        "set_window_state" => {
            let hwnd = args.get("hwnd").and_then(|v| v.as_i64()).unwrap_or(0) as isize;
            let action = args.get("action").and_then(|v| v.as_str()).unwrap_or("minimize");
            match windows_api::set_window_state(hwnd, action) {
                Ok(_) => {
                    state.log("ok", format!("Agent {action}d window 0x{hwnd:x}"));
                    (json!({ "ok": true, "hwnd": hwnd, "action": action, "active": active_window_summary() }), None)
                }
                Err(e) => (json!({ "ok": false, "error": e }), None),
            }
        }
        "launch_app" => {
            let app = args.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
            let before_hwnds: std::collections::HashSet<isize> = windows_api::list_windows()
                .into_iter()
                .map(|w| w.hwnd)
                .collect();
            match Command::new(app).spawn() {
                Ok(_) => {
                    // Fast poll (50 ms) up to 2.5s instead of blind sleep; return new hwnd+title directly!
                    let stem = app.to_lowercase().replace(".exe", "");
                    let start = Instant::now();
                    let mut found = None;
                    while start.elapsed() < Duration::from_millis(2500) {
                        std::thread::sleep(Duration::from_millis(50));
                        let list = windows_api::list_windows();
                        if let Some(w) = list.into_iter().find(|w| {
                            !before_hwnds.contains(&w.hwnd)
                                || w.process_name.to_lowercase().contains(&stem)
                        }) {
                            let _ = windows_api::focus_window(w.hwnd);
                            found = Some(w);
                            break;
                        }
                    }
                    state.log("ok", format!("Agent launched {app} ({} ms)", start.elapsed().as_millis()));
                    match found {
                        Some(w) => (
                            json!({ "ok": true, "launched": app, "hwnd": w.hwnd, "title": w.title }),
                            None,
                        ),
                        None => (
                            json!({ "ok": true, "launched": app, "active": active_window_summary() }),
                            None,
                        ),
                    }
                }
                Err(e) => (json!({ "ok": false, "error": e.to_string() }), None),
            }
        }
        "open_url" => {
            let url = args.get("url").and_then(|v| v.as_str()).unwrap_or("").trim();
            // Fix #13: Use rundll32 url.dll,FileProtocolHandler directly (no cmd.exe `&` injection!).
            match Command::new("rundll32").args(["url.dll,FileProtocolHandler", url]).spawn() {
                Ok(_) => {
                    std::thread::sleep(Duration::from_millis(450));
                    state.log("ok", format!("Agent opened URL: {url}"));
                    (json!({ "ok": true, "url": url, "active": active_window_summary() }), None)
                }
                Err(e) => (json!({ "ok": false, "error": e.to_string() }), None),
            }
        }
        "capture_screen" => {
            let hwnd = args.get("hwnd").and_then(|v| v.as_i64()).map(|h| h as isize);
            let (sw, sh) = input::primary_screen_size();
            // Fast path: reuse warm LiveScreenStream JPEG (~15–40 ms instead of cold 1,500 ms PNG)!
            if hwnd.is_none() {
                if let Some(stream) = live_stream {
                    if let Some(frame) = stream.capture_fresh(Duration::from_millis(350)).or_else(|| stream.latest()) {
                        // Fix #5: ALWAYS mask focused password fields (fail-closed!).
                        let Some(safe_b64) = privacy::prepare_jpeg_for_upload(&frame.jpeg_b64, sw, sh) else {
                            return (json!({ "ok": false, "error": "Screen capture withheld (password masking failed)." }), None);
                        };
                        state.set_last_capture_ms(frame.encode_ms);
                        return (
                            json!({
                                "ok": true,
                                "width": frame.width,
                                "height": frame.height,
                                "kb": frame.jpeg_bytes / 1024,
                                "warm": true
                            }),
                            Some(("image/jpeg", safe_b64)),
                        );
                    }
                }
            }
            match capture::capture_single_frame(hwnd) {
                Ok(cap) => {
                    // Fix #5: Block unmasked PNG upload while a password input is focused!
                    if privacy::focused_password_rect().is_some() {
                        return (json!({ "ok": false, "error": "Screen capture paused while password field is focused." }), None);
                    }
                    state.set_last_capture_ms(cap.capture_ms);
                    let raw_b64 = cap
                        .image_data_url
                        .strip_prefix("data:image/png;base64,")
                        .unwrap_or("")
                        .to_string();
                    (
                        json!({
                            "ok": true,
                            "width": cap.width,
                            "height": cap.height,
                            "captureMs": cap.capture_ms,
                            "warm": false
                        }),
                        Some(("image/png", raw_b64)),
                    )
                }
                Err(e) => (json!({ "ok": false, "error": e }), None),
            }
        }
        "inspect_uia" => {
            let hwnd = args.get("hwnd").and_then(|v| v.as_i64()).unwrap_or(0) as isize;
            match uia::inspect_window(hwnd, 35, 350) {
                Ok(snap) => {
                    let compact = uia::format_compact(&snap, 35);
                    let cur_lines: Vec<String> = if compact.is_empty() {
                        Vec::new()
                    } else {
                        compact.lines().map(|s| s.to_string()).collect()
                    };
                    let (is_delta, payload_rows) = if tool_state.last_uia_hwnd == Some(hwnd) {
                        uia::format_delta_or_full(&tool_state.last_uia_lines, &cur_lines)
                    } else {
                        (false, compact)
                    };
                    tool_state.last_uia_hwnd = Some(hwnd);
                    tool_state.last_uia_elements = snap.elements;
                    tool_state.last_uia_lines = cur_lines;
                    (
                        json!({
                            "ok": true,
                            "delta": is_delta,
                            "fmt": "idx|type|name|cx,cy|I (use click_id(idx))",
                            "count": snap.element_count,
                            "rows": payload_rows
                        }),
                        None,
                    )
                }
                Err(e) => (json!({ "ok": false, "error": e }), None),
            }
        }
        "click_id" => {
            let id = args.get("id").and_then(|v| v.as_u64()).unwrap_or(usize::MAX as u64) as usize;
            let Some(hwnd) = tool_state.last_uia_hwnd else {
                return (json!({ "ok": false, "error": "Call inspect_uia first before click_id." }), None);
            };
            let Some(el) = tool_state.last_uia_elements.get(id).cloned() else {
                return (json!({ "ok": false, "error": format!("Element id {id} not found in latest inspect_uia.") }), None);
            };
            let cx = el.x + el.width / 2;
            let cy = el.y + el.height / 2;
            match uia::invoke_by_name(hwnd, el.name.clone(), el.control_type.clone()) {
                Ok(msg) => (
                    json!({ "ok": true, "id": id, "detail": msg, "active": active_window_summary() }),
                    None,
                ),
                Err(_) => match input::click_at(state, cx, cy) {
                    Ok(_) => (
                        json!({
                            "ok": true,
                            "id": id,
                            "detail": format!("Smooth-clicked #{id} '{}' at ({cx},{cy})", el.name),
                            "active": active_window_summary()
                        }),
                        None,
                    ),
                    Err(e) => (json!({ "ok": false, "error": e }), None),
                },
            }
        }
        "invoke_element" => {
            let hwnd = args.get("hwnd").and_then(|v| v.as_i64()).unwrap_or(0) as isize;
            let el_name = args.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let ct = args.get("controlType").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let fx = args.get("fallbackX").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
            let fy = args.get("fallbackY").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
            match uia::invoke_by_name(hwnd, el_name.clone(), ct) {
                Ok(msg) => (
                    json!({ "ok": true, "detail": msg, "active": active_window_summary() }),
                    None,
                ),
                Err(_) => match input::click_at(state, fx, fy) {
                    Ok(_) => (
                        json!({
                            "ok": true,
                            "detail": format!("Clicked ({fx},{fy})"),
                            "active": active_window_summary()
                        }),
                        None,
                    ),
                    Err(e) => (json!({ "ok": false, "error": e }), None),
                },
            }
        }
        "move_mouse" => {
            let x = args.get("x").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
            let y = args.get("y").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
            match input::smooth_move_to(state, x, y, 200) {
                Ok(_) => (json!({ "ok": true }), None),
                Err(e) => (json!({ "ok": false, "error": e }), None),
            }
        }
        "click_at" => {
            let (sw, sh) = input::primary_screen_size();
            let nx = args.get("x").and_then(|v| v.as_i64()).unwrap_or(500);
            let ny = args.get("y").and_then(|v| v.as_i64()).unwrap_or(500);
            let button = args.get("button").and_then(|v| v.as_str()).unwrap_or("left");
            let clicks = args.get("clicks").and_then(|v| v.as_u64()).unwrap_or(1) as u32;
            let (x, y) = norm_to_screen(nx, ny, sw, sh);
            match input::click_at_ex(state, x, y, button, clicks) {
                Ok(_) => (
                    json!({
                        "ok": true,
                        "clickedNorm": [nx, ny],
                        "clickedPx": [x, y],
                        "button": button,
                        "clicks": clicks.clamp(1, 3),
                        "active": active_window_summary()
                    }),
                    None,
                ),
                Err(e) => (json!({ "ok": false, "error": e }), None),
            }
        }
        "drag_mouse" => {
            let (sw, sh) = input::primary_screen_size();
            let (x1, y1) = norm_to_screen(
                args.get("x1").and_then(|v| v.as_i64()).unwrap_or(0),
                args.get("y1").and_then(|v| v.as_i64()).unwrap_or(0),
                sw,
                sh,
            );
            let (x2, y2) = norm_to_screen(
                args.get("x2").and_then(|v| v.as_i64()).unwrap_or(0),
                args.get("y2").and_then(|v| v.as_i64()).unwrap_or(0),
                sw,
                sh,
            );
            let dur = args.get("durationMs").and_then(|v| v.as_u64()).unwrap_or(260).clamp(80, 1200);
            match input::drag_mouse(state, x1, y1, x2, y2, dur) {
                Ok(_) => (json!({ "ok": true, "fromPx": [x1, y1], "toPx": [x2, y2] }), None),
                Err(e) => (json!({ "ok": false, "error": e }), None),
            }
        }
        "scroll" => {
            let (sw, sh) = input::primary_screen_size();
            let delta = args.get("delta").and_then(|v| v.as_i64()).unwrap_or(-3) as i32;
            let pos = match (
                args.get("x").and_then(|v| v.as_i64()),
                args.get("y").and_then(|v| v.as_i64()),
            ) {
                (Some(nx), Some(ny)) => Some(norm_to_screen(nx, ny, sw, sh)),
                _ => None,
            };
            match input::scroll_wheel(state, delta, pos) {
                Ok(_) => (json!({ "ok": true }), None),
                Err(e) => (json!({ "ok": false, "error": e }), None),
            }
        }
        "type_text" => {
            let text = args.get("text").and_then(|v| v.as_str()).unwrap_or("");
            match input::paste_text(state, text) {
                Ok(n) => (json!({ "ok": true, "chars": n, "active": active_window_summary() }), None),
                Err(e) => (json!({ "ok": false, "error": e }), None),
            }
        }
        "press_key" => {
            let key = args.get("key").and_then(|v| v.as_str()).unwrap_or("");
            match input::vk_from_name(key) {
                Some(code) => match input::press_vk(state, code) {
                    Ok(_) => (json!({ "ok": true, "key": key }), None),
                    Err(e) => (json!({ "ok": false, "error": e }), None),
                },
                None => (json!({ "ok": false, "error": format!("Unsupported key: {key}") }), None),
            }
        }
        "hotkey" => {
            let keys: Vec<String> = args
                .get("keys")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|k| k.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            match input::press_hotkey(state, &keys) {
                Ok(_) => (json!({ "ok": true, "active": active_window_summary() }), None),
                Err(e) => (json!({ "ok": false, "error": e }), None),
            }
        }
        "clipboard_read" => {
            let text = input::read_clipboard_text().unwrap_or_default();
            let preview: String = text.chars().take(1500).collect();
            (json!({ "ok": true, "text": preview }), None)
        }
        "clipboard_write" => {
            let text = args.get("text").and_then(|v| v.as_str()).unwrap_or("");
            match input::write_clipboard_text(text) {
                Ok(_) => (json!({ "ok": true, "chars": text.chars().count() }), None),
                Err(e) => (json!({ "ok": false, "error": e }), None),
            }
        }
        "run_safe_command" => {
            let cmd = args.get("command").and_then(|v| v.as_str()).unwrap_or("");
            let mut command = Command::new("cmd");
            command.args(["/C", cmd]);
            #[cfg(target_os = "windows")]
            {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                command.creation_flags(CREATE_NO_WINDOW);
            }
            match command.output() {
                Ok(out) => {
                    let stdout: String = String::from_utf8_lossy(&out.stdout).chars().take(1200).collect();
                    let stderr: String = String::from_utf8_lossy(&out.stderr).chars().take(400).collect();
                    (
                        json!({
                            "ok": out.status.success(),
                            "code": out.status.code(),
                            "stdout": stdout.trim(),
                            "stderr": stderr.trim()
                        }),
                        None,
                    )
                }
                Err(e) => (json!({ "ok": false, "error": e.to_string() }), None),
            }
        }
        "read_window_text" => {
            let hwnd = args.get("hwnd").and_then(|v| v.as_i64()).unwrap_or(0) as isize;
            match uia::read_primary_text(hwnd) {
                Ok(text) => {
                    let trimmed: String = text.chars().take(1500).collect();
                    (json!({ "ok": true, "text": trimmed }), None)
                }
                Err(e) => (json!({ "ok": false, "error": e }), None),
            }
        }
        "wait_ms" => {
            let ms = args
                .get("ms")
                .and_then(|v| v.as_u64())
                .unwrap_or(1000)
                .clamp(100, 5000);
            std::thread::sleep(Duration::from_millis(ms));
            (json!({ "ok": true, "waitedMs": ms, "active": active_window_summary() }), None)
        }
        "media_key" => {
            let raw_key = args
                .get("key")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_lowercase();
            let mapped = match raw_key.as_str() {
                "mute" | "volmute" => Some("mute"),
                "volup" | "volume_up" | "up" => Some("volup"),
                "voldown" | "volume_down" | "down" => Some("voldown"),
                "playpause" | "play" | "pause" => Some("playpause"),
                "next" => Some("media_next"),
                "prev" | "previous" => Some("media_prev"),
                _ => None,
            };
            let steps = args
                .get("steps")
                .and_then(|v| v.as_u64())
                .unwrap_or(1)
                .clamp(1, 10);
            match mapped.and_then(input::vk_from_name) {
                Some(vk) => {
                    for _ in 0..steps {
                        let _ = input::press_vk(state, vk);
                        std::thread::sleep(Duration::from_millis(35));
                    }
                    (json!({ "ok": true, "key": raw_key, "steps": steps }), None)
                }
                None => (json!({ "ok": false, "error": format!("Unsupported media key: {raw_key}") }), None),
            }
        }
        "open_folder" => {
            let name = args
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_lowercase();
            let target = std::env::var_os("USERPROFILE").and_then(|p| {
                let base = std::path::PathBuf::from(p);
                match name.as_str() {
                    "desktop" => Some(base.join("Desktop")),
                    "downloads" => Some(base.join("Downloads")),
                    "documents" => Some(base.join("Documents")),
                    "pictures" => Some(base.join("Pictures")),
                    _ => None,
                }
            });
            match target {
                Some(dir) => match Command::new("explorer.exe").arg(&dir).spawn() {
                    Ok(_) => (json!({ "ok": true, "opened": name }), None),
                    Err(e) => (json!({ "ok": false, "error": e.to_string() }), None),
                },
                None => (json!({ "ok": false, "error": format!("Folder '{name}' not allowed (use desktop/downloads/documents/pictures)") }), None),
            }
        }
        "set_avatar_emotion" => {
            const ALLOWED: &[&str] = &["neutral", "happy", "thinking", "surprised", "shy", "sad"];
            let emotion = args
                .get("emotion")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_lowercase();
            if !ALLOWED.contains(&emotion.as_str()) {
                return (
                    json!({ "ok": false, "error": format!("Invalid emotion '{emotion}'") }),
                    None,
                );
            }
            if let Some(app) = state.app_handle() {
                let _ = app.emit(
                    "skypilot://avatar",
                    json!({ "type": "emotion", "emotion": emotion }),
                );
            }
            (json!({ "ok": true, "emotion": emotion }), None)
        }
        "trigger_avatar_reaction" => {
            const ALLOWED: &[&str] = &["blink", "wave", "thumbs_up", "think", "bow", "nod"];
            let reaction = args
                .get("reaction")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_lowercase();
            if !ALLOWED.contains(&reaction.as_str()) {
                return (
                    json!({ "ok": false, "error": format!("Invalid reaction '{reaction}'") }),
                    None,
                );
            }
            if let Some(app) = state.app_handle() {
                let _ = app.emit(
                    "skypilot://avatar",
                    json!({ "type": "reaction", "reaction": reaction }),
                );
            }
            (json!({ "ok": true, "reaction": reaction }), None)
        }
        "memory" => (memory::execute(args), None),
        _ => (json!({ "ok": false, "error": format!("Unknown tool: {name}") }), None),
    }
}

fn capture_masked_screenshot_part(
    live_stream: &Option<Arc<capture::LiveScreenStream>>,
    recorder: &session_recorder::SessionRecorder,
    tag: &str,
    source: &str,
) -> Option<(Value, u64, [u8; vision_policy::THUMB_LEN])> {
    let stream = live_stream.as_ref()?;
    let frame = stream
        .capture_fresh(Duration::from_millis(650))
        .or_else(|| stream.latest());
    stream.set_armed(false);
    let frame = frame?;
    let (sw, sh) = input::primary_screen_size();
    let safe_b64 = privacy::prepare_jpeg_for_upload(&frame.jpeg_b64, sw, sh)?;
    recorder.record_frame(
        tag,
        "image/jpeg",
        &safe_b64,
        json!({
            "source": source,
            "frameSeq": frame.seq,
            "width": frame.width,
            "height": frame.height,
            "encodeMs": frame.encode_ms,
        }),
    );
    Some((
        json!({
            "inlineData": {
                "mimeType": "image/jpeg",
                "data": safe_b64
            }
        }),
        frame.seq,
        frame.thumb,
    ))
}

#[allow(clippy::too_many_arguments)]
async fn run_persistent_loop(
    manager: Arc<LiveSessionManager>,
    shared: Arc<SharedState>,
    tel: Arc<telemetry::Telemetry>,
    api_key: String,
    model_id: String,
    live_screen: bool,
    mic_name: Option<String>,
    speaker_name: Option<String>,
    resume_handle: Option<String>,
    pending_prompts: &mut Vec<String>,
    cmd_rx: &mut mpsc::UnboundedReceiver<LiveCmd>,
) -> Result<LoopOutcome, String> {
    let trace_id = telemetry::Telemetry::new_trace_id();
    let hs_start_ms = telemetry::now_ms();
    let hs_timer = Instant::now();
    shared.transition(
        SessionStatus::Active,
        Some("Connecting to Gemini Live".to_string()),
        None,
    );

    let url = format!(
        "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent?key={api_key}"
    );
    let (ws_stream, _) = tokio::time::timeout(Duration::from_secs(12), connect_async(&url))
        .await
        .map_err(|_| "Timed out connecting to Gemini Live (12s).".to_string())?
        .map_err(|e| format!("Gemini Live connection failed: {e}"))?;
    let (mut write, mut read) = ws_stream.split();

    let model_path = if model_id.starts_with("models/") {
        model_id.clone()
    } else {
        format!("models/{model_id}")
    };

    let mut setup = json!({
        "model": model_path,
        "generationConfig": { "responseModalities": ["AUDIO"] },
        "outputAudioTranscription": {},
        "inputAudioTranscription": {},
        "proactivity": {
            "proactiveAudio": true,
            "proactiveVideo": false
        },
        "contextWindowCompression": {
            "triggerTokens": "25000",
            "slidingWindow": { "targetTokens": "12500" }
        },
        "realtimeInputConfig": {
            "automaticActivityDetection": {
                "disabled": false,
                "silenceDurationMs": 600
            }
        },
        "systemInstruction": {
            "parts": [{
                "text": tool_registry::build_system_prompt()
            }]
        },
        "tools": tool_declarations()
    });
    shared.log("ok", tool_registry::active_summary());
    if let Some(handle) = resume_handle {
        setup["sessionResumption"] = json!({ "handle": handle });
    } else {
        setup["sessionResumption"] = json!({});
    }

    write
        .send(Message::Text(json!({ "setup": setup }).to_string()))
        .await
        .map_err(|e| format!("Setup send failed: {e}"))?;

    // Real-time 24 kHz PCM output player (honors user's selected headset/speaker!)
    let player = match audio::AudioPlayer::new(speaker_name) {
        Ok(p) => {
            shared.log("ok", format!("Speaker active: {}", p.device_name));
            Some(p)
        }
        Err(e) => {
            shared.log("warn", format!("Speaker unavailable: {e}"));
            None
        }
    };

    // Real-time lip-sync emitter: streams live AI speaker playback RMS (~30 Hz) to Sakura avatar.
    struct LipSyncGuard(Arc<AtomicBool>, Option<tauri::AppHandle>);
    impl Drop for LipSyncGuard {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
            if let Some(ref app) = self.1 {
                let _ = app.emit("skypilot://avatar-volume", 0.0f32);
            }
        }
    }
    let lip_stop = Arc::new(AtomicBool::new(false));
    let _lip_guard = LipSyncGuard(Arc::clone(&lip_stop), shared.app_handle());
    if let (Some(ref p), Some(app)) = (&player, shared.app_handle()) {
        let rms_handle = p.playback_rms_handle();
        let stop_bg = Arc::clone(&lip_stop);
        tokio::spawn(async move {
            let mut last_sent = -1.0f32;
            while !stop_bg.load(Ordering::SeqCst) {
                let raw = f32::from_bits(rms_handle.load(Ordering::Relaxed));
                // Boost normal speech RMS (~0.04..0.25) to expressive 0.0..1.0 mouth openness.
                let level = if raw < 0.004 {
                    0.0
                } else {
                    ((raw * 4.5).sqrt()).clamp(0.0, 1.0)
                };
                if (level - last_sent).abs() >= 0.02 || (level == 0.0 && last_sent != 0.0) {
                    let _ = app.emit("skypilot://avatar-volume", level);
                    last_sent = level;
                }
                tokio::time::sleep(Duration::from_millis(33)).await;
            }
        });
    }

    // Continuous 16 kHz PCM mic capture stream (100ms batched, silence-gated, echo-shielded)
    let (mic_tx, mut mic_rx) = mpsc::unbounded_channel::<String>();
    let (vad_tx, mut vad_rx) = mpsc::unbounded_channel::<audio::VadEvent>();
    let (mic_stop_tx, mic_stop_rx) = std::sync::mpsc::channel::<()>();
    let shared_mic = Arc::clone(&shared);
    let muted_flag = Arc::clone(&shared.mic_muted);
    let ai_speaking_flag = Arc::new(AtomicBool::new(false));
    let ai_speaking_mic = Arc::clone(&ai_speaking_flag);
    std::thread::spawn(move || {
        match audio::start_mic_stream_16k(mic_tx, vad_tx, mic_name, muted_flag, ai_speaking_mic) {
            Ok((_stream, summary)) => {
                shared_mic.log("ok", format!("Mic active: {summary}"));
                let _ = mic_stop_rx.recv();
            }
            Err(e) => {
                shared_mic.log("warn", format!("Mic failed to open: {e}"));
            }
        }
    });

    // Persistent zero-flicker WGC monitor stream (0% CPU when idle, JPEG q=72 + 16×10 thumb when armed)
    let live_stream: Option<Arc<capture::LiveScreenStream>> = if live_screen {
        match capture::LiveScreenStream::start_primary_monitor() {
            Ok(s) => Some(Arc::new(s)),
            Err(e) => {
                shared.log("warn", format!("Live screen stream unavailable: {e}"));
                None
            }
        }
    } else {
        None
    };

    let recorder = Arc::new(session_recorder::SessionRecorder::start(&model_id));
    if let Some(dir) = recorder.dir_display() {
        shared.log("ok", format!("Debug session folder: {dir}"));
    }
    recorder.record_event(
        "session.start",
        json!({
            "model": model_id,
            "liveScreen": live_screen,
            "activeTools": tool_registry::ACTIVE_TOOLS,
        }),
    );

    // Async background ComputerAgent task registry owned by LiveSessionManager (survives reconnects!)
    let bg_tasks = Arc::clone(&manager.bg_tasks);
    let active_bg_tasks = Arc::clone(&manager.active_bg_tasks);
    let (task_done_tx, mut task_done_rx) = mpsc::unbounded_channel::<(String, Value)>();

    let mut tool_state = SessionToolState::new();
    let mut last_sent_frame_seq: u64 = 0;
    let mut last_sent_thumb: Option<[u8; vision_policy::THUMB_LEN]> = None;
    let mut setup_ready = false;
    let mut logged_first_mic = false;
    let mut turn_transcript = String::new();
    let mut input_transcript = String::new();
    let mut last_spoken: Option<(String, Instant)> = None;
    let mut user_turn_since_reply = true;
    let mut suppressing_repeat = false;
    let mut user_hearing = false;
    let mut wake_cfg = wake_word::load_config();
    const WAKE_AWAKE_TIMEOUT: Duration = Duration::from_secs(20);
    let mut awake = !wake_cfg.enabled || !pending_prompts.is_empty();
    let mut last_awake_activity = Instant::now();
    let mut session_episode_tasks: Vec<String> = Vec::new();
    let (wake_tx, mut wake_rx) = mpsc::unbounded_channel::<()>();
    let emit_wake = |is_awake: bool, phrase: &str| {
        if let Some(app) = shared.app_handle() {
            let _ = app.emit(
                "skypilot://wake",
                json!({ "awake": is_awake, "phrase": phrase }),
            );
        }
    };
    let mut wake_listener = if wake_cfg.enabled {
        shared.log("info", format!("Wake-word standby active (say \"{}\")", wake_cfg.phrase));
        emit_wake(awake, &wake_cfg.phrase);
        Some(wake_word::WakeWordListener::start(
            wake_cfg.phrase.clone(),
            wake_tx.clone(),
        ))
    } else {
        emit_wake(true, &wake_cfg.phrase);
        None
    };
    let mut last_activity = Instant::now();
    let mut user_turn_seq: u64 = 0;
    let mut active_task_turn_seq: u64 = 0;
    let mut pending_task_notifies: std::collections::VecDeque<(String, Value)> = std::collections::VecDeque::new();
    let mut notify_flush_tick = tokio::time::interval(Duration::from_millis(120));
    let mut idle_tick = tokio::time::interval(Duration::from_secs(5));
    let mut outcome = LoopOutcome::CleanExit;

    loop {
        if shared.status() == SessionStatus::Stopped {
            if let Some(ref p) = player {
                p.clear();
            }
            if let Ok(tasks) = bg_tasks.lock() {
                for (cancel, _) in tasks.values() {
                    cancel.store(true, Ordering::SeqCst);
                }
            }
            shared.log("stop", "Persistent live session stopped by user");
            break;
        }

        // Sync echo-shield flag + exact 4-dot color states (never stuck!):
        // - Speaking / Background task working: BLUE wave
        // - Hearing user voice: GREEN wave
        // - Silent/Waiting: Idle (flat gray dots)
        let speaking = player.as_ref().map(|p| p.has_pending()).unwrap_or(false);
        let working = active_bg_tasks.load(Ordering::SeqCst) > 0;
        if speaking || working {
            last_awake_activity = Instant::now();
        }
        ai_speaking_flag.store(speaking, Ordering::SeqCst);
        if setup_ready {
            if speaking {
                shared.set_activity(AgentActivity::Speaking);
            } else if working {
                shared.set_activity(AgentActivity::Working);
            } else if user_hearing {
                shared.set_activity(AgentActivity::Listening);
            } else {
                shared.set_activity(AgentActivity::Idle);
            }
        }

        // Flush queued background-task notifications only once the AI finishes speaking
        // so `clientContent` + `turnComplete: true` never cuts the AI off mid-sentence (`ai.barge_in`).
        if !speaking {
            if let Some((tid, res)) = pending_task_notifies.pop_front() {
                let was_cancelled = res.get("error").and_then(|v| v.as_str()) == Some("Cancelled.");
                let another_running = bg_tasks
                    .lock()
                    .ok()
                    .map(|map| {
                        map.iter().any(|(k, (f, p))| {
                            k != &tid
                                && !f.load(Ordering::SeqCst)
                                && p.lock().map(|g| g.status == "running").unwrap_or(false)
                        })
                    })
                    .unwrap_or(false);
                if !(was_cancelled && another_running) {
                    last_activity = Instant::now();
                    user_turn_since_reply = true;
                    suppressing_repeat = false;
                    let ok = res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
                    let brief = res
                        .get("summary")
                        .or_else(|| res.get("error"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .chars()
                        .take(110)
                        .collect::<String>();
                    let ep_entry = format!("{tid} ({}): {brief}", if ok { "ok" } else { "fail" });
                    session_episode_tasks.push(ep_entry.clone());
                    if let Ok(mut rt) = manager.recent_tasks.lock() {
                        rt.push(ep_entry);
                        if rt.len() > 3 {
                            let drop_n = rt.len() - 3;
                            rt.drain(0..drop_n);
                        }
                    }
                    let active_win = active_window_summary();
                    let steps = res.get("steps").and_then(|v| v.as_u64()).unwrap_or(0);
                    let note = format!(
                        "[BACKGROUND TASK {tid} {}] steps={steps} active=\"{active_win}\" result={res}\nInspect the attached fresh screenshot now and issue the single NEXT minimal step (or confirm done if visibly complete).",
                        if ok { "COMPLETED" } else { "FAILED" },
                    );
                    let mut parts = vec![json!({ "text": note })];
                    if live_screen {
                        if let Some((img_part, seq, thumb)) = capture_masked_screenshot_part(
                            &live_stream,
                            &recorder,
                            &format!("cu_done_{tid}_to_live"),
                            "cu_done_snapshot",
                        ) {
                            parts.push(img_part);
                            last_sent_frame_seq = seq;
                            last_sent_thumb = Some(thumb);
                        }
                    }
                    recorder.record_event("cu.notify_live", json!({ "taskId": tid, "ok": ok, "active": active_win, "result": res, "withScreenshot": parts.len() > 1 }));
                    let msg = json!({
                        "clientContent": {
                            "turns": [{ "role": "user", "parts": parts }],
                            "turnComplete": true
                        }
                    });
                    let _ = write.send(Message::Text(msg.to_string())).await;
                }
            }
        }

        tokio::select! {
            // Local SAPI wake-word listener trigger.
            Some(()) = wake_rx.recv() => {
                if !awake {
                    awake = true;
                    last_awake_activity = Instant::now();
                    last_activity = Instant::now();
                    shared.log("ok", "Wake word detected — listening");
                    emit_wake(true, &wake_cfg.phrase);
                    if let Some(app) = shared.app_handle() {
                        let _ = app.emit(
                            "skypilot://avatar",
                            json!({ "type": "reaction", "reaction": "blink" }),
                        );
                    }
                    shared.set_activity(AgentActivity::Listening);
                }
            }

            // Wake every 120ms when a notification is waiting for AI speech to end.
            _ = notify_flush_tick.tick(), if !pending_task_notifies.is_empty() => {}

            // Async background computer_agent completion notifier — queued if AI is still speaking!
            Some((tid, res)) = task_done_rx.recv() => {
                if speaking {
                    recorder.record_event("cu.notify_deferred", json!({ "taskId": tid, "reason": "ai_speaking" }));
                }
                pending_task_notifies.push_back((tid, res));
            }

            Some(vad_ev) = vad_rx.recv() => {
                let speaking_now = player.as_ref().map(|p| p.has_pending()).unwrap_or(false);
                if setup_ready && awake && !speaking_now {
                    match vad_ev {
                        audio::VadEvent::SpeechStarted => {
                            user_hearing = true;
                            tool_state.loop_guard.reset();
                            shared.set_activity(AgentActivity::Listening);
                            last_activity = Instant::now();
                            last_awake_activity = Instant::now();
                            user_turn_since_reply = true;
                            suppressing_repeat = false;
                        }
                        audio::VadEvent::SpeechEnded => {
                            user_hearing = false;
                            user_turn_seq += 1;
                            shared.set_activity(AgentActivity::Idle);
                            last_activity = Instant::now();
                            last_awake_activity = Instant::now();
                            user_turn_since_reply = true;
                            suppressing_repeat = false;
                            // Explicitly flush server audio buffer so Gemini ends the turn cleanly!
                            // Attach a single on-demand screenshot only when no computer-use task is active.
                            if live_screen && active_bg_tasks.load(Ordering::SeqCst) == 0 {
                                if let Some((img_part, seq, thumb)) = capture_masked_screenshot_part(
                                    &live_stream,
                                    &recorder,
                                    "user_voice_snapshot",
                                    "user_voice",
                                ) {
                                    let frame_msg = json!({
                                        "realtimeInput": {
                                            "mediaChunks": [img_part["inlineData"].clone()]
                                        }
                                    });
                                    let _ = write.send(Message::Text(frame_msg.to_string())).await;
                                    last_sent_frame_seq = seq;
                                    last_sent_thumb = Some(thumb);
                                }
                            }
                            let end_msg = json!({ "realtimeInput": { "audioStreamEnd": true } });
                            let _ = write.send(Message::Text(end_msg.to_string())).await;
                        }
                    }
                }
            }

            _ = idle_tick.tick() => {
                let latest_wake = wake_word::load_config();
                if latest_wake != wake_cfg {
                    wake_cfg = latest_wake;
                    if let Some(old) = wake_listener.take() {
                        old.stop();
                    }
                    if wake_cfg.enabled {
                        wake_listener = Some(wake_word::WakeWordListener::start(
                            wake_cfg.phrase.clone(),
                            wake_tx.clone(),
                        ));
                        awake = false;
                        emit_wake(false, &wake_cfg.phrase);
                        shared.set_activity(AgentActivity::Idle);
                        shared.log("info", format!("Wake-word standby active (say \"{}\")", wake_cfg.phrase));
                    } else {
                        awake = true;
                        emit_wake(true, &wake_cfg.phrase);
                    }
                }
                let speaking_now = player.as_ref().map(|p| p.has_pending()).unwrap_or(false);
                let working_now = active_bg_tasks.load(Ordering::SeqCst) > 0;
                if wake_cfg.enabled
                    && awake
                    && !speaking_now
                    && !working_now
                    && !user_hearing
                    && last_awake_activity.elapsed() >= WAKE_AWAKE_TIMEOUT
                {
                    awake = false;
                    emit_wake(false, &wake_cfg.phrase);
                    shared.set_activity(AgentActivity::Idle);
                    shared.log("info", "Returning to wake-word standby");
                }
                if (!wake_cfg.enabled || awake)
                    && !speaking_now
                    && !working_now
                    && last_activity.elapsed() > Duration::from_secs(IDLE_TIMEOUT_SECS)
                {
                    shared.log("info", "Auto-stopped idle Gemini Live session (90s inactive) to save tokens");
                    break;
                }
            }

            Some(cmd) = cmd_rx.recv() => {
                last_activity = Instant::now();
                match cmd {
                    LiveCmd::Stop => {
                        if let Some(ref p) = player { p.clear(); }
                        break;
                    }
                    LiveCmd::SendText(text) => {
                        if !awake {
                            awake = true;
                            emit_wake(true, &wake_cfg.phrase);
                        }
                        last_awake_activity = Instant::now();
                        if shared.status() != SessionStatus::Active {
                            shared.transition(
                                SessionStatus::Active,
                                Some("Resumed for user command".to_string()),
                                None,
                            );
                        }
                        if !setup_ready {
                            pending_prompts.push(text);
                        } else {
                            user_turn_since_reply = true;
                            user_turn_seq += 1;
                            suppressing_repeat = false;
                            tool_state.loop_guard.reset();
                            // Attach 1 fresh JPEG snapshot atomically inside the user's message (no background streaming!).
                            let mut parts = vec![json!({ "text": text })];
                            if live_screen {
                                if let Some((img_part, seq, thumb)) = capture_masked_screenshot_part(
                                    &live_stream,
                                    &recorder,
                                    "user_text_snapshot",
                                    "user_text",
                                ) {
                                    parts.push(img_part);
                                    last_sent_frame_seq = seq;
                                    last_sent_thumb = Some(thumb);
                                }
                            }
                            let msg = json!({
                                "clientContent": {
                                    "turns": [{ "role": "user", "parts": parts }],
                                    "turnComplete": true
                                }
                            });
                            let _ = write.send(Message::Text(msg.to_string())).await;
                            recorder.record_event("user.text", json!({ "text": text }));
                            shared.log("info", "User sent follow-up in persistent session");
                        }
                    }
                }
            }

            Some(mic_b64) = mic_rx.recv() => {
                // Only stream mic audio when session is Active AND awake (Sleeping = 0 idle tokens!).
                if setup_ready && awake && shared.status() == SessionStatus::Active {
                    if !logged_first_mic {
                        logged_first_mic = true;
                        shared.log("info", "First silence-gated 16kHz audio chunk streamed (realtimeInput.audio)");
                    }
                    let chunk = json!({
                        "realtimeInput": {
                            "audio": {
                                "mimeType": "audio/pcm;rate=16000",
                                "data": mic_b64
                            }
                        }
                    });
                    let _ = write.send(Message::Text(chunk.to_string())).await;
                }
            }

            ws_opt = read.next() => {
                let Some(ws_res) = ws_opt else {
                    outcome = LoopOutcome::RetryableDrop("stream ended".to_string());
                    break;
                };
                let msg = match ws_res {
                    Ok(m) => m,
                    Err(e) => {
                        outcome = LoopOutcome::RetryableDrop(format!("WebSocket error: {e}"));
                        break;
                    }
                };
                let text = match msg {
                    Message::Text(t) => t,
                    Message::Binary(b) => String::from_utf8_lossy(&b).to_string(),
                    Message::Close(frame) => {
                        let code = frame.as_ref().map(|f| u16::from(f.code)).unwrap_or(0);
                        let reason = frame
                            .map(|f| format!("Closed ({}): {}", f.code, f.reason))
                            .unwrap_or_else(|| "Gemini Live closed connection".to_string());
                        if code == 1008 || reason.contains("already connected") {
                            if let Ok(mut g) = manager.resumption_handle.lock() {
                                *g = None;
                            }
                        }
                        if code == 1000 {
                            shared.log("info", reason);
                        } else {
                            outcome = LoopOutcome::RetryableDrop(reason);
                        }
                        break;
                    }
                    _ => continue,
                };

                let Ok(payload) = serde_json::from_str::<Value>(&text) else { continue; };

                if let Some(err_obj) = payload.get("error") {
                    let msg = err_obj.get("message").and_then(|v| v.as_str()).unwrap_or("API error");
                    return Err(format!("Gemini API error: {msg}"));
                }

                if let Some(handle) = payload
                    .pointer("/sessionResumptionUpdate/newHandle")
                    .and_then(|v| v.as_str())
                {
                    if let Ok(mut g) = manager.resumption_handle.lock() {
                        *g = Some(handle.to_string());
                    }
                }

                if payload.get("setupComplete").is_some() && !setup_ready {
                    setup_ready = true;
                    last_activity = Instant::now();
                    shared.set_activity(AgentActivity::Listening);
                    tel.record(telemetry::TraceSpan {
                        trace_id: trace_id.clone(),
                        span_id: telemetry::Telemetry::new_span_id(),
                        parent_span_id: None,
                        name: "gemini.handshake".to_string(),
                        start_ms: hs_start_ms,
                        duration_ms: hs_timer.elapsed().as_secs_f64() * 1000.0,
                        status: "ok".to_string(),
                        detail: format!("model={model_id} (event-driven JPEG vision, 0 background frames)"),
                    });
                    shared.log("ok", format!("Persistent Gemini Live ready ({model_id}, on-demand vision ON)"));
                    shared.emit_fx(json!({ "type": "session_glow", "on": true }));
                    for queued in pending_prompts.drain(..) {
                        let mut parts = vec![json!({ "text": queued })];
                        if live_screen {
                            if let Some((img_part, seq, thumb)) = capture_masked_screenshot_part(
                                &live_stream,
                                &recorder,
                                "user_text_snapshot",
                                "user_text",
                            ) {
                                parts.push(img_part);
                                last_sent_frame_seq = seq;
                                last_sent_thumb = Some(thumb);
                            }
                        }
                        let msg = json!({
                            "clientContent": {
                                "turns": [{ "role": "user", "parts": parts }],
                                "turnComplete": true
                            }
                        });
                        let _ = write.send(Message::Text(msg.to_string())).await;
                    }
                    continue;
                }

                if let Some(usage) = payload.get("usageMetadata") {
                    let prompt_tok = usage.get("promptTokenCount").and_then(|v| v.as_u64()).unwrap_or(0);
                    let resp_tok = usage.get("responseTokenCount").and_then(|v| v.as_u64()).unwrap_or(0);
                    let total_tok = usage.get("totalTokenCount").and_then(|v| v.as_u64()).unwrap_or(0);
                    let think_tok = usage.get("thoughtsTokenCount").and_then(|v| v.as_u64()).unwrap_or(0);
                    if total_tok > 0 {
                        let summary = format!(
                            "tokens: in={prompt_tok} out={resp_tok} think={think_tok} total={total_tok}"
                        );
                        shared.log("info", summary.clone());
                        recorder.record_event(
                            "gemini.usage",
                            json!({
                                "in": prompt_tok,
                                "out": resp_tok,
                                "think": think_tok,
                                "total": total_tok,
                            }),
                        );
                        tel.record(telemetry::TraceSpan {
                            trace_id: trace_id.clone(),
                            span_id: telemetry::Telemetry::new_span_id(),
                            parent_span_id: None,
                            name: "gemini.usage".to_string(),
                            start_ms: telemetry::now_ms(),
                            duration_ms: 0.0,
                            status: "ok".to_string(),
                            detail: summary,
                        });
                    }
                }

                if let Some(tool_call) = payload.get("toolCall") {
                    last_activity = Instant::now();
                    shared.set_activity(AgentActivity::Working);
                    if let Some(calls) = tool_call.get("functionCalls").and_then(|v| v.as_array()) {
                        let mut responses = Vec::new();
                        for call in calls {
                            let id = call.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                            let name = call.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
                            let args = call.get("args").cloned().unwrap_or_else(|| json!({}));
                            let settle_ms = post_action_settle_ms(&name, &args);
                            let (sw, sh) = input::primary_screen_size();
                            let marker = extract_action_marker(&name, &args, sw, sh);
                            let pre_seq = live_stream.as_ref().map(|s| s.current_seq()).unwrap_or(0);
                            if let Some(loop_warn) = tool_state.loop_guard.check_and_record(&name, &args) {
                                shared.log("warn", loop_warn.clone());
                                recorder.record_event(
                                    "tool.loop_blocked",
                                    json!({ "name": name, "args": args, "warning": loop_warn }),
                                );
                                responses.push(json!({
                                    "id": id,
                                    "name": name,
                                    "response": { "ok": false, "error": loop_warn }
                                }));
                                continue;
                            }
                            shared.log("info", format!("Agent → {name} {args}"));
                            recorder.record_event("tool.call", json!({ "id": id, "name": name, "args": args }));
                            let span_start = telemetry::now_ms();
                            let span_timer = Instant::now();
                            let (mut result, img) = if name == "run_computer_task" {
                                let goal_check = args.get("goal").and_then(|v| v.as_str()).unwrap_or("");
                                if policy::is_unsafe_goal(goal_check) {
                                    shared.log("warn", "Blocked unsafe/explicit computer task request");
                                    recorder.record_event("policy.blocked", json!({ "tool": "run_computer_task", "reason": "unsafe_or_explicit_content" }));
                                    (
                                        json!({
                                            "ok": false,
                                            "blocked": true,
                                            "error": "Blocked by SkyPilot safety policy: cannot open or interact with explicit/adult websites or requests. Politely decline this request without calling tools again."
                                        }),
                                        None,
                                    )
                                } else if {
                                    // Check if another task is still actively running (ignore already-cancelled ones).
                                    let running_id = bg_tasks
                                        .lock()
                                        .ok()
                                        .and_then(|map| {
                                            map.iter()
                                                .find(|(_, (f, p))| {
                                                    !f.load(Ordering::SeqCst)
                                                        && p.lock().map(|g| g.status == "running").unwrap_or(false)
                                                })
                                                .map(|(k, _)| k.clone())
                                        });
                                    if let Some(ref active_id) = running_id {
                                        if user_turn_seq > active_task_turn_seq {
                                            // User sent a NEW command — auto-cancel stale task and proceed immediately!
                                            if let Ok(map) = bg_tasks.lock() {
                                                if let Some((f, p)) = map.get(active_id) {
                                                    f.store(true, Ordering::SeqCst);
                                                    if let Ok(mut g) = p.lock() {
                                                        g.status = "cancelled".to_string();
                                                    }
                                                }
                                            }
                                            shared.log("info", format!("Auto-cancelled stale task {active_id} for new user command"));
                                            recorder.record_event("cu.auto_cancelled", json!({ "taskId": active_id, "reason": "new_user_turn" }));
                                            false
                                        } else {
                                            true
                                        }
                                    } else {
                                        false
                                    }
                                } {
                                    let active_id = bg_tasks
                                        .lock()
                                        .ok()
                                        .and_then(|map| {
                                            map.iter()
                                                .find(|(_, (f, p))| {
                                                    !f.load(Ordering::SeqCst)
                                                        && p.lock().map(|g| g.status == "running").unwrap_or(false)
                                                })
                                                .map(|(k, _)| k.clone())
                                        })
                                        .unwrap_or_else(|| "unknown".to_string());
                                    shared.log("warn", format!("Rejected concurrent run_computer_task — {active_id} is still running"));
                                    (
                                        json!({
                                            "ok": false,
                                            "error": format!("Computer-use task {active_id} is already running. Only ONE computer-use task may be active at a time — wait for its completion notification or call cancel_task({active_id}) first.")
                                        }),
                                        None,
                                    )
                                } else {
                                active_task_turn_seq = user_turn_seq;
                                let goal = args.get("goal").and_then(|v| v.as_str()).unwrap_or("").to_string();
                                // Harness-enforced tight micro-step budget (default 4, clamped 1..=6)
                                // so Gemini Live stays in full control and inspects a fresh screenshot after each step.
                                let max_steps = args
                                    .get("maxSteps")
                                    .and_then(|v| v.as_u64())
                                    .map(|n| (n as usize).clamp(1, 6))
                                    .or(Some(4));
                                let expect = args.get("expect").cloned();
                                let wait_for_done = args.get("wait").and_then(|v| v.as_bool()).unwrap_or(true);
                                let tid = format!("task_{}", manager.next_task_id.fetch_add(1, Ordering::SeqCst));
                                let cancel_flag = Arc::new(AtomicBool::new(false));
                                let prog = Arc::new(Mutex::new(computer_agent::TaskProgress {
                                    status: "running".to_string(),
                                    steps: 0,
                                    last_action: "starting".to_string(),
                                    result: None,
                                }));
                                if let Ok(mut map) = bg_tasks.lock() {
                                    map.insert(tid.clone(), (Arc::clone(&cancel_flag), Arc::clone(&prog)));
                                }
                                active_bg_tasks.fetch_add(1, Ordering::SeqCst);
                                shared.set_activity(AgentActivity::Working);

                                if wait_for_done {
                                    let cu_res = computer_agent::run_computer_task(
                                        &shared,
                                        live_stream.as_deref(),
                                        &recorder,
                                        &goal,
                                        max_steps,
                                        expect,
                                        Some(cancel_flag),
                                        Some(prog),
                                    )
                                    .await;
                                    active_bg_tasks.fetch_sub(1, Ordering::SeqCst);
                                    let ok = cu_res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
                                    let brief = cu_res
                                        .get("summary")
                                        .or_else(|| cu_res.get("error"))
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("")
                                        .chars()
                                        .take(110)
                                        .collect::<String>();
                                    let line = format!("{tid} ({}): {brief}", if ok { "ok" } else { "fail" });
                                    session_episode_tasks.push(line.clone());
                                    if let Ok(mut rt) = manager.recent_tasks.lock() {
                                        rt.push(line);
                                        if rt.len() > 3 {
                                            let drop_n = rt.len() - 3;
                                            rt.drain(0..drop_n);
                                        }
                                    }
                                    let img_out = if live_screen {
                                        capture_masked_screenshot_part(
                                            &live_stream,
                                            &recorder,
                                            &format!("cu_sync_{tid}_to_live"),
                                            "cu_sync_snapshot",
                                        )
                                        .and_then(|(part, seq, thumb)| {
                                            last_sent_frame_seq = seq;
                                            last_sent_thumb = Some(thumb);
                                            part.pointer("/inlineData/data")
                                                .and_then(|v| v.as_str())
                                                .map(|b64| ("image/jpeg", b64.to_string()))
                                        })
                                    } else {
                                        None
                                    };
                                    (
                                        json!({
                                            "ok": ok,
                                            "taskId": tid,
                                            "status": if ok { "done" } else { "failed" },
                                            "active": active_window_summary(),
                                            "result": cu_res,
                                        }),
                                        img_out,
                                    )
                                } else {
                                let shared_bg = Arc::clone(&shared);
                                let stream_bg = live_stream.clone();
                                let rec_bg = Arc::clone(&recorder);
                                let done_tx = task_done_tx.clone();
                                let counter_bg = Arc::clone(&active_bg_tasks);
                                let tid_bg = tid.clone();
                                let goal_bg = goal.clone();
                                tokio::spawn(async move {
                                    let cu_res = computer_agent::run_computer_task(
                                        &shared_bg,
                                        stream_bg.as_deref(),
                                        &rec_bg,
                                        &goal_bg,
                                        max_steps,
                                        expect,
                                        Some(cancel_flag),
                                        Some(prog),
                                    )
                                    .await;
                                    counter_bg.fetch_sub(1, Ordering::SeqCst);
                                    let _ = done_tx.send((tid_bg, cu_res));
                                });

                                (
                                    json!({
                                        "ok": true,
                                        "taskId": tid,
                                        "status": "running",
                                        "note": "Started in background. Do NOT read any goal text, coordinates, or tool instructions aloud — stay completely silent until notified (or say at most 2 natural words like 'On it!')."
                                    }),
                                    None,
                                )
                                }
                                }
                            } else if name == "wait_for_change" {
                                if active_bg_tasks.load(Ordering::SeqCst) > 0 {
                                    (
                                        json!({
                                            "ok": false,
                                            "error": "A background computer-use task is currently running. Do NOT call wait_for_change or run_computer_task — wait silently for its automatic completion notification."
                                        }),
                                        None,
                                    )
                                } else {
                                let timeout_ms = args
                                    .get("timeoutMs")
                                    .and_then(|v| v.as_u64())
                                    .unwrap_or(8000)
                                    .clamp(500, 15000);
                                let min_diff = args
                                    .get("minDiff")
                                    .and_then(|v| v.as_f64())
                                    .unwrap_or(4.0)
                                    .clamp(1.0, 30.0) as f32;
                                let t0 = Instant::now();
                                let mut changed = false;
                                let mut final_diff: f32 = 0.0;
                                let mut final_img: Option<(&'static str, String)> = None;
                                if let Some(ref stream) = live_stream {
                                    let baseline = stream
                                        .capture_fresh(Duration::from_millis(450))
                                        .or_else(|| stream.latest())
                                        .map(|f| f.thumb);
                                    while t0.elapsed() < Duration::from_millis(timeout_ms) {
                                        if shared.status() != SessionStatus::Active {
                                            break;
                                        }
                                        tokio::time::sleep(Duration::from_millis(300)).await;
                                        if let Some(frame) = stream.capture_fresh(Duration::from_millis(350)) {
                                            if let Some(ref base) = baseline {
                                                let d = vision_policy::thumbnail_diff(base, &frame.thumb);
                                                final_diff = d;
                                                if d >= min_diff {
                                                    changed = true;
                                                    let (sw, sh) = input::primary_screen_size();
                                                    if let Some(safe) = privacy::prepare_jpeg_for_upload(&frame.jpeg_b64, sw, sh) {
                                                        final_img = Some(("image/jpeg", safe));
                                                    }
                                                    last_sent_frame_seq = frame.seq;
                                                    last_sent_thumb = Some(frame.thumb);
                                                    break;
                                                }
                                            }
                                        }
                                    }
                                    if final_img.is_none() {
                                        if let Some(frame) = stream.capture_fresh(Duration::from_millis(400)).or_else(|| stream.latest()) {
                                            let (sw, sh) = input::primary_screen_size();
                                            if let Some(safe) = privacy::prepare_jpeg_for_upload(&frame.jpeg_b64, sw, sh) {
                                                final_img = Some(("image/jpeg", safe));
                                            }
                                        }
                                    }
                                    stream.set_armed(false);
                                }
                                (
                                    json!({
                                        "ok": true,
                                        "changed": changed,
                                        "diff": (final_diff * 10.0).round() / 10.0,
                                        "waitedMs": t0.elapsed().as_millis() as u64,
                                    }),
                                    final_img,
                                )
                                }
                            } else if name == "check_task_status" {
                                let tid = args.get("taskId").and_then(|v| v.as_str()).unwrap_or("");
                                let entry = bg_tasks.lock().ok().and_then(|map| map.get(tid).map(|(_, p)| Arc::clone(p)));
                                if let Some(prog) = entry {
                                    let g = prog.lock().unwrap();
                                    (
                                        json!({
                                            "ok": true,
                                            "taskId": tid,
                                            "status": g.status,
                                            "steps": g.steps,
                                            "lastAction": g.last_action,
                                            "result": g.result,
                                        }),
                                        None,
                                    )
                                } else {
                                    (json!({ "ok": false, "error": format!("Unknown taskId: {tid}") }), None)
                                }
                            } else if name == "render_visual" {
                                let diagram = args.get("diagram").filter(|v| v.is_object());
                                let raw_html = args.get("html").and_then(|v| v.as_str()).unwrap_or("").trim();
                                let brief = args.get("prompt").and_then(|v| v.as_str()).unwrap_or("").trim();
                                let duration_ms = args
                                    .get("durationMs")
                                    .and_then(|v| v.as_u64())
                                    .unwrap_or(12000)
                                    .clamp(3000, 30000);
                                // Auto-detect dark vs light screen from 16×10 thumbnail luma unless explicitly overridden.
                                let dark_bg = args
                                    .get("darkBg")
                                    .and_then(|v| v.as_bool())
                                    .unwrap_or_else(|| {
                                        live_stream
                                            .as_ref()
                                            .and_then(|s| s.latest())
                                            .map(|f| {
                                                let sum: u32 = f.thumb.iter().map(|&v| v as u32).sum();
                                                (sum as f32 / f.thumb.len() as f32) < 135.0
                                            })
                                            .unwrap_or(true)
                                    });

                                if let Some(diag) = diagram {
                                    // Low-token Tier 2 template path: ~50 tokens, 0 extra LLM calls, instant render!
                                    match visual_designer::render_diagram_template(diag, dark_bg) {
                                        Ok(html) => {
                                            shared.emit_fx(json!({
                                                "type": "visual_card",
                                                "html": html,
                                                "durationMs": duration_ms,
                                                "darkBg": dark_bg,
                                            }));
                                            recorder.record_event(
                                                "fx.visual_card",
                                                json!({ "mode": "template", "darkBg": dark_bg, "bytes": html.len(), "durationMs": duration_ms }),
                                            );
                                            shared.log("ok", "Rendered diagram template card (0 extra LLM calls)");
                                            (
                                                json!({
                                                    "ok": true,
                                                    "status": "rendered",
                                                    "mode": "template",
                                                    "durationMs": duration_ms,
                                                    "darkBg": dark_bg
                                                }),
                                                None,
                                            )
                                        }
                                        Err(e) => (
                                            json!({ "ok": false, "error": e }),
                                            None,
                                        ),
                                    }
                                } else if !brief.is_empty() {
                                    // Tier 3 custom illustration path: delegate to cheap fast designer model (~15 Live tokens).
                                    let shared_bg = Arc::clone(&shared);
                                    let rec_bg = Arc::clone(&recorder);
                                    let brief_owned = brief.to_string();
                                    tokio::spawn(async move {
                                        match visual_designer::generate_visual_html(&brief_owned, dark_bg).await {
                                            Ok(html) => {
                                                shared_bg.emit_fx(json!({
                                                    "type": "visual_card",
                                                    "html": html,
                                                    "durationMs": duration_ms,
                                                    "darkBg": dark_bg,
                                                }));
                                                rec_bg.record_event(
                                                    "fx.visual_card",
                                                    json!({ "mode": "designer", "prompt": brief_owned, "darkBg": dark_bg, "bytes": html.len(), "durationMs": duration_ms }),
                                                );
                                                if let Some(dir) = rec_bg.dir_display() {
                                                    let path = std::path::Path::new(&dir)
                                                        .join("frames")
                                                        .join(format!("visual_{}.html", telemetry::now_ms()));
                                                    let full = format!(
                                                        "<!doctype html><html><body style='margin:0;height:100vh;display:grid;place-items:center;background:#0f172a;font-family:Segoe UI,system-ui,sans-serif'>{html}</body></html>"
                                                    );
                                                    let _ = std::fs::write(path, full);
                                                }
                                                shared_bg.log("ok", "Rendered live visual card (designer model)");
                                            }
                                            Err(e) => {
                                                shared_bg.log("warn", format!("render_visual failed: {e}"));
                                                rec_bg.record_event("fx.visual_error", json!({ "error": e }));
                                            }
                                        }
                                    });
                                    (
                                        json!({
                                            "ok": true,
                                            "status": "rendering",
                                            "mode": "designer",
                                            "durationMs": duration_ms
                                        }),
                                        None,
                                    )
                                } else if !raw_html.is_empty() {
                                    // Direct raw HTML override (sanitized).
                                    let html = visual_designer::sanitize_visual_html(
                                        &visual_designer::strip_code_fences(raw_html),
                                    );
                                    if html.trim().is_empty() {
                                        (
                                            json!({ "ok": false, "error": "Provided HTML was empty after sanitization." }),
                                            None,
                                        )
                                    } else {
                                        shared.emit_fx(json!({
                                            "type": "visual_card",
                                            "html": html,
                                            "durationMs": duration_ms,
                                            "darkBg": dark_bg,
                                        }));
                                        recorder.record_event(
                                            "fx.visual_card",
                                            json!({ "mode": "direct_html", "darkBg": dark_bg, "bytes": html.len(), "durationMs": duration_ms }),
                                        );
                                        shared.log("ok", "Rendered live visual card (direct HTML)");
                                        (
                                            json!({
                                                "ok": true,
                                                "status": "rendered",
                                                "mode": "direct_html",
                                                "durationMs": duration_ms,
                                                "darkBg": dark_bg
                                            }),
                                            None,
                                        )
                                    }
                                } else {
                                    (
                                        json!({ "ok": false, "error": "Provide 'diagram' (preferred), 'prompt', or 'html'." }),
                                        None,
                                    )
                                }
                            } else if name == "draw_on_screen" {
                                let clear = args.get("clear").and_then(|v| v.as_bool()).unwrap_or(false);
                                if clear {
                                    shared.emit_fx(json!({ "type": "clear_annotations" }));
                                    recorder.record_event("fx.clear", json!({}));
                                    (json!({ "ok": true, "cleared": true }), None)
                                } else {
                                    let shapes = args.get("shapes").cloned().unwrap_or_else(|| json!([]));
                                    let duration_ms = args
                                        .get("durationMs")
                                        .and_then(|v| v.as_u64())
                                        .unwrap_or(6500)
                                        .clamp(1500, 25000);
                                    let count = shapes.as_array().map(|a| a.len()).unwrap_or(0);
                                    shared.emit_fx(json!({
                                        "type": "annotate",
                                        "shapes": shapes,
                                        "durationMs": duration_ms,
                                    }));
                                    recorder.record_event(
                                        "fx.draw",
                                        json!({ "count": count, "durationMs": duration_ms, "shapes": shapes }),
                                    );
                                    // Save a self-contained HTML preview (background screenshot + drawn SVG) in the session folder for debugging!
                                    if let (Some(dir), Some(stream)) = (recorder.dir_display(), live_stream.as_ref()) {
                                        if let Some(frame) = stream.latest() {
                                            let preview_path = std::path::Path::new(&dir)
                                                .join("frames")
                                                .join(format!("draw_{}.html", telemetry::now_ms()));
                                            let html = format!(
                                                "<!doctype html><html><body style='margin:0;background:#000'>\
                                                 <div style='position:relative;width:100vw;height:100vh'>\
                                                 <img src='data:image/jpeg;base64,{}' style='width:100%;height:100%;object-fit:fill'/>\
                                                 <pre style='position:fixed;bottom:8px;left:8px;background:rgba(0,0,0,.78);color:#e2e8f0;padding:8px 12px;border-radius:8px;font:12px monospace;max-width:95vw;overflow:auto'>{}</pre>\
                                                 </div></body></html>",
                                                frame.jpeg_b64,
                                                shapes.to_string().replace('<', "&lt;").replace('>', "&gt;")
                                            );
                                            let _ = std::fs::write(preview_path, html);
                                        }
                                    }
                                    (json!({ "ok": true, "drawn": count, "durationMs": duration_ms }), None)
                                }
                            } else if name == "cancel_task" {
                                let tid = args.get("taskId").and_then(|v| v.as_str()).unwrap_or("");
                                let cancel_opt = bg_tasks.lock().ok().and_then(|map| map.get(tid).map(|(c, _)| Arc::clone(c)));
                                if let Some(cancel) = cancel_opt {
                                    cancel.store(true, Ordering::SeqCst);
                                    (json!({ "ok": true, "taskId": tid, "status": "cancelling" }), None)
                                } else {
                                    (json!({ "ok": false, "error": format!("Unknown taskId: {tid}") }), None)
                                }
                            } else if name == "wait_ms" {
                                // Fix #9: Async sleep — never block the Tokio runtime thread!
                                let ms = args
                                    .get("ms")
                                    .and_then(|v| v.as_u64())
                                    .unwrap_or(500)
                                    .clamp(50, 5000);
                                tokio::time::sleep(Duration::from_millis(ms)).await;
                                (json!({ "ok": true, "waitedMs": ms }), None)
                            } else {
                                execute_tool(&shared, live_stream.as_deref(), &mut tool_state, &name, &args)
                            };
                            let dur_ms = span_timer.elapsed().as_secs_f64() * 1000.0;
                            let ok = result.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);

                            // Attach fresh screenshot DIRECTLY inside this exact functionResponse.parts!
                            // Atomic image+text eliminates the race condition where Gemini acted before seeing the frame.
                            let mut attached_parts: Vec<Value> = Vec::new();
                            if let Some((mime, b64)) = img {
                                if !b64.is_empty() {
                                    if let Some(ref stream) = live_stream {
                                        let cur_seq = stream.current_seq();
                                        if cur_seq > last_sent_frame_seq {
                                            last_sent_frame_seq = cur_seq;
                                        }
                                        if let Some(f) = stream.latest() {
                                            last_sent_thumb = Some(f.thumb);
                                        }
                                    }
                                    recorder.record_frame(
                                        &format!("tool_{name}"),
                                        mime,
                                        &b64,
                                        json!({ "source": "tool_response_part", "tool": name }),
                                    );
                                    attached_parts.push(json!({
                                        "inlineData": { "mimeType": mime, "data": b64 }
                                    }));
                                }
                            } else if live_screen {
                                if let Some(wait_ms) = settle_ms {
                                    if let Some(ref stream) = live_stream {
                                        tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                                        if let Some(frame) = stream.wait_for_newer(pre_seq, Duration::from_millis(750)) {
                                            let diff = last_sent_thumb
                                                .as_ref()
                                                .map(|prev| vision_policy::thumbnail_diff(prev, &frame.thumb))
                                                .unwrap_or(255.0);
                                            let screen_changed = diff >= 2.0;
                                            if let Some(obj) = result.as_object_mut() {
                                                obj.insert("screenChanged".to_string(), json!(screen_changed));
                                                obj.insert("diffScore".to_string(), json!((diff * 10.0).round() / 10.0));
                                            }
                                            let should_attach = frame.seq > last_sent_frame_seq || marker.is_some();
                                            if should_attach {
                                                last_sent_frame_seq = frame.seq.max(last_sent_frame_seq);
                                                last_sent_thumb = Some(frame.thumb);
                                                shared.set_last_capture_ms(frame.encode_ms);
                                                let marked_b64 = if let Some(m) = marker {
                                                    overlay::annotate_jpeg_b64(&frame.jpeg_b64, frame.width, frame.height, m)
                                                } else {
                                                    frame.jpeg_b64
                                                };
                                                let final_b64 = if let Some(pw) = privacy::focused_password_rect() {
                                                    shared.log("info", "Privacy mask redacted focused password field");
                                                    match privacy::mask_regions_jpeg_b64_checked(&marked_b64, frame.width, frame.height, &[pw]) {
                                                        Some(m) => m,
                                                        None => String::new(),
                                                    }
                                                } else {
                                                    marked_b64
                                                };
                                                let frame_tag = if marker.is_some() {
                                                    format!("post_{name}_marked")
                                                } else {
                                                    format!("post_{name}")
                                                };
                                                recorder.record_frame(
                                                    &frame_tag,
                                                    "image/jpeg",
                                                    &final_b64,
                                                    json!({
                                                        "source": "post_tool_part",
                                                        "tool": name,
                                                        "settleMs": wait_ms,
                                                        "prevSeq": pre_seq,
                                                        "frameSeq": frame.seq,
                                                        "width": frame.width,
                                                        "height": frame.height,
                                                        "encodeMs": frame.encode_ms,
                                                        "screenChanged": screen_changed,
                                                        "diffScore": (diff * 10.0).round() / 10.0,
                                                        "marked": marker.is_some(),
                                                    }),
                                                );
                                                attached_parts.push(json!({
                                                    "inlineData": { "mimeType": "image/jpeg", "data": final_b64 }
                                                }));
                                            }
                                        } else {
                                            recorder.record_event(
                                                "vision.missed",
                                                json!({ "source": "post_tool_part", "tool": name, "settleMs": wait_ms, "prevSeq": pre_seq }),
                                            );
                                        }
                                    }
                                }
                            }

                            if let Some(ref stream) = live_stream {
                                let cur_seq = stream.current_seq();
                                if cur_seq > last_sent_frame_seq {
                                    last_sent_frame_seq = cur_seq;
                                }
                            }
                            if let Some(obj) = result.as_object_mut() {
                                if !obj.contains_key("ui") {
                                    obj.insert("ui".to_string(), compact_ui_context());
                                }
                            }
                            recorder.record_event(
                                "tool.result",
                                json!({
                                    "id": id,
                                    "name": name,
                                    "ok": ok,
                                    "durationMs": dur_ms,
                                    "result": result,
                                }),
                            );
                            let detail = if ok {
                                "ok".to_string()
                            } else {
                                result
                                    .get("error")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("failed")
                                    .to_string()
                            };
                            tel.record(telemetry::TraceSpan {
                                trace_id: trace_id.clone(),
                                span_id: telemetry::Telemetry::new_span_id(),
                                parent_span_id: None,
                                name: format!("tool.{name}"),
                                start_ms: span_start,
                                duration_ms: dur_ms,
                                status: if ok { "ok".to_string() } else { "error".to_string() },
                                detail,
                            });

                            let mut fn_resp = json!({ "id": id, "name": name, "response": result });
                            if !attached_parts.is_empty() {
                                fn_resp["parts"] = json!(attached_parts);
                            }
                            responses.push(fn_resp);
                        }

                        let reply = json!({ "toolResponse": { "functionResponses": responses } });
                        let _ = write.send(Message::Text(reply.to_string())).await;
                    }
                    shared.set_activity(AgentActivity::Listening);
                }

                if let Some(sc) = payload.get("serverContent") {
                    last_activity = Instant::now();
                    if let Some(itx) = sc.pointer("/inputTranscription/text").and_then(|v| v.as_str()) {
                        input_transcript.push_str(itx);
                    }
                    if let Some(tx) = sc.pointer("/outputTranscription/text").and_then(|v| v.as_str()) {
                        turn_transcript.push_str(tx);
                        // Last-line anti-repeat guard: only check during the opening portion of a turn
                        // so we never abruptly chop audio mid-sentence after playback is underway.
                        if !user_turn_since_reply && !suppressing_repeat {
                            let norm_now = normalize_transcript(&turn_transcript);
                            if let Some((ref prev_norm, prev_at)) = last_spoken {
                                if !norm_now.is_empty()
                                    && norm_now.len() <= 48
                                    && prev_at.elapsed() <= REPEAT_SUPPRESS_WINDOW
                                    && transcript_is_repeat(prev_norm, &norm_now)
                                {
                                    suppressing_repeat = true;
                                    if let Some(ref p) = player {
                                        p.clear();
                                    }
                                    shared.log("warn", "Suppressed duplicate AI reply (no new user turn)");
                                    recorder.record_event("ai.suppressed_repeat", json!({ "partial": turn_transcript.trim() }));
                                }
                            }
                        }
                    }
                    if !suppressing_repeat {
                        if let Some(tx) = sc.pointer("/outputTranscription/text").and_then(|v| v.as_str()) {
                            if !tx.trim().is_empty() {
                                if let Some(app) = shared.app_handle() {
                                    let _ = app.emit(
                                        "skypilot://avatar",
                                        json!({ "type": "transcript", "text": tx }),
                                    );
                                }
                            }
                        }
                        if let Some(parts) = sc.pointer("/modelTurn/parts").and_then(|v| v.as_array()) {
                            for part in parts {
                                if let Some(inline) = part.get("inlineData") {
                                    let mime = inline.get("mimeType").and_then(|v| v.as_str()).unwrap_or("");
                                    if mime.starts_with("audio/pcm") {
                                        if let Some(b64) = inline.get("data").and_then(|v| v.as_str()) {
                                            if let Some(ref p) = player {
                                                p.push_pcm24k_base64(b64);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if sc.get("interrupted").and_then(|v| v.as_bool()).unwrap_or(false) {
                        if let Some(ref p) = player {
                            p.clear();
                        }
                        turn_transcript.clear();
                        suppressing_repeat = false;
                        shared.log("info", "Barge-in: cleared buffered AI speech");
                        recorder.record_event("ai.barge_in", json!({}));
                    }
                    if sc.get("turnComplete").and_then(|v| v.as_bool()).unwrap_or(false) {
                        if !input_transcript.trim().is_empty() {
                            let heard = input_transcript.trim().to_string();
                            shared.log("info", format!("Heard: {heard}"));
                            recorder.record_event("user.heard", json!({ "text": heard }));
                            input_transcript.clear();
                        }
                        if !turn_transcript.trim().is_empty() {
                            if !suppressing_repeat {
                                let reply_text = turn_transcript.trim().to_string();
                                let norm = normalize_transcript(&reply_text);
                                shared.log("ok", format!("AI: {reply_text}"));
                                recorder.record_event("ai.reply", json!({ "text": reply_text }));
                                if !norm.is_empty() {
                                    last_spoken = Some((norm, Instant::now()));
                                }
                            }
                            turn_transcript.clear();
                        }
                        user_turn_since_reply = false;
                        suppressing_repeat = false;
                    }
                }
            }
        }
    }

    let _ = mic_stop_tx.send(());
    if !session_episode_tasks.is_empty() {
        memory::append_episode(&format!(
            "Session ended ({} tasks): {}",
            session_episode_tasks.len(),
            session_episode_tasks.join(" | ")
        ));
        session_episode_tasks.clear();
    }
    if matches!(outcome, LoopOutcome::CleanExit) {
        shared.emit_fx(json!({ "type": "session_glow", "on": false }));
    }
    recorder.record_event("session.end", json!({ "outcome": format!("{outcome:?}") }));
    if let Some(ref p) = player {
        p.clear();
    }
    let _ = write.close().await;
    Ok(outcome)
}
