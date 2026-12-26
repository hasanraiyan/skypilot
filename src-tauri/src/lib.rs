mod agent;
mod audio;
mod browser_bridge;
mod capture;
mod computer_agent;
mod confirm;
mod credentials;
mod input;
mod loop_guard;
mod memory;
mod otlp;
mod overlay;
mod policy;
mod privacy;
mod provider;
mod recipes;
mod safety;
mod session_recorder;
mod state;
mod telemetry;
mod tool_registry;
mod uia;
mod video_mf;
mod vision_policy;
mod visual_designer;
mod wake_word;
mod windows_api;

use capture::CaptureResult;
use serde::Serialize;
use state::{SessionStatus, SharedState, StateSnapshot};
use std::process::Command;
use std::sync::Arc;
use std::thread;
use std::time::Duration;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Manager, State};
use uia::UiaSnapshot;
use windows_api::WindowInfo;

struct AppCtx {
    shared: Arc<SharedState>,
    live: Arc<agent::LiveSessionManager>,
    tel: Arc<telemetry::Telemetry>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct SmokeTestResult {
    capture: CaptureResult,
    verified: bool,
    verification_note: String,
}

#[tauri::command]
fn get_browser_bridge_status() -> Vec<String> {
    browser_bridge::connected_profiles()
}

fn chrome_extension_target_dir() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(std::path::PathBuf::from(base).join("SkyPilot").join("chrome-extension"))
}

fn ensure_chrome_extension_bundled(app: &tauri::AppHandle) -> Result<std::path::PathBuf, String> {
    let target = chrome_extension_target_dir()
        .ok_or_else(|| "LOCALAPPDATA environment variable unavailable.".to_string())?;
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(res_dir) = app.path().resource_dir() {
        candidates.push(res_dir.join("chrome-extension"));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("chrome-extension"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("chrome-extension"));
        if let Some(parent) = cwd.parent() {
            candidates.push(parent.join("chrome-extension"));
        }
    }

    let source = candidates
        .into_iter()
        .find(|p| p.join("manifest.json").is_file());

    std::fs::create_dir_all(&target).map_err(|e| format!("Failed to create extension dir: {e}"))?;
    if let Some(src) = source {
        let same_dir = std::fs::canonicalize(&src).ok() == std::fs::canonicalize(&target).ok();
        if !same_dir {
            for entry in std::fs::read_dir(&src).map_err(|e| e.to_string())? {
                let Ok(entry) = entry else { continue };
                let path = entry.path();
                if path.is_file() {
                    if let Some(name) = path.file_name() {
                        let _ = std::fs::copy(&path, target.join(name));
                    }
                }
            }
        }
    }
    Ok(target)
}

#[tauri::command]
fn get_chrome_extension_path() -> Result<String, String> {
    let target = chrome_extension_target_dir()
        .ok_or_else(|| "LOCALAPPDATA environment variable unavailable.".to_string())?;
    Ok(target.to_string_lossy().to_string())
}

#[tauri::command]
fn open_chrome_extension_folder() -> Result<(), String> {
    let target = chrome_extension_target_dir()
        .ok_or_else(|| "LOCALAPPDATA environment variable unavailable.".to_string())?;
    std::fs::create_dir_all(&target).map_err(|e| format!("Failed to create extension dir: {e}"))?;
    Command::new("explorer.exe")
        .arg(&target)
        .spawn()
        .map_err(|e| format!("Could not open extension folder: {e}"))?;
    Ok(())
}

#[tauri::command]
fn open_chrome_extensions_page() -> Result<(), String> {
    if Command::new("chrome.exe").arg("chrome://extensions").spawn().is_ok() {
        return Ok(());
    }
    if Command::new("cmd")
        .args(["/C", "start", "", "chrome", "chrome://extensions"])
        .spawn()
        .is_ok()
    {
        return Ok(());
    }
    open_chrome_extension_folder()
}

#[tauri::command]
fn resolve_confirmation(id: String, allow: bool, always_allow_session: bool) -> bool {
    confirm::resolve(&id, allow, always_allow_session)
}

#[tauri::command]
fn get_state(ctx: State<'_, AppCtx>) -> StateSnapshot {
    ctx.shared.snapshot()
}

#[tauri::command]
fn start_session(ctx: State<'_, AppCtx>) -> StateSnapshot {
    confirm::reset_session();
    ctx.shared
        .transition(SessionStatus::Active, Some("User started session".to_string()), None);
    ctx.shared.snapshot()
}

#[tauri::command]
fn pause_session(ctx: State<'_, AppCtx>) -> StateSnapshot {
    ctx.shared
        .transition(SessionStatus::Paused, Some("User paused session".to_string()), None);
    ctx.shared.snapshot()
}

#[tauri::command]
fn stop_session(ctx: State<'_, AppCtx>) -> StateSnapshot {
    confirm::reset_session();
    ctx.live.stop();
    input::restore_system_cursor();
    ctx.shared.emit_fx(serde_json::json!({ "type": "active", "on": false }));
    ctx.shared.emit_fx(serde_json::json!({ "type": "session_glow", "on": false }));
    ctx.shared.emit_fx(serde_json::json!({ "type": "clear_annotations" }));
    ctx.shared
        .transition(SessionStatus::Stopped, Some("User clicked Stop".to_string()), Some(0.0));
    ctx.shared.snapshot()
}

#[tauri::command]
fn list_windows() -> Vec<WindowInfo> {
    windows_api::list_windows()
}

#[tauri::command]
fn get_active_window() -> Option<WindowInfo> {
    windows_api::get_active_window()
}

#[tauri::command]
fn focus_window(ctx: State<'_, AppCtx>, hwnd: isize) -> Result<(), String> {
    let res = windows_api::focus_window(hwnd);
    if res.is_ok() {
        ctx.shared.log("info", format!("Focused window 0x{hwnd:x}"));
    } else if let Err(ref e) = res {
        ctx.shared.log("warn", e.clone());
    }
    res
}

#[tauri::command]
fn set_window_state(hwnd: isize, action: String) -> Result<(), String> {
    windows_api::set_window_state(hwnd, &action)
}

#[tauri::command]
fn capture_target(ctx: State<'_, AppCtx>, hwnd: Option<isize>) -> Result<CaptureResult, String> {
    let res = capture::capture_single_frame(hwnd)?;
    ctx.shared.set_last_capture_ms(res.capture_ms);
    ctx.shared.log(
        "ok",
        format!(
            "WGC captured {}×{} in {:.1} ms (+{:.1} ms PNG)",
            res.width, res.height, res.capture_ms, res.encode_ms
        ),
    );
    Ok(res)
}

#[tauri::command]
fn inspect_window_uia(ctx: State<'_, AppCtx>, hwnd: isize) -> Result<UiaSnapshot, String> {
    let snap = uia::inspect_window(hwnd, 60, 400)?;
    ctx.shared.log(
        "info",
        format!(
            "UIA found {} controls in {:.1} ms{}",
            snap.element_count,
            snap.elapsed_ms,
            if snap.truncated { " (capped)" } else { "" }
        ),
    );
    Ok(snap)
}

#[tauri::command]
fn uia_invoke_element(
    ctx: State<'_, AppCtx>,
    hwnd: isize,
    name: String,
    control_type: String,
    fallback_x: i32,
    fallback_y: i32,
) -> Result<String, String> {
    if !ctx.shared.is_active() {
        return Err("Start an Active session before invoking controls.".to_string());
    }
    match uia::invoke_by_name(hwnd, name.clone(), control_type) {
        Ok(msg) => {
            ctx.shared.log("ok", msg.clone());
            Ok(msg)
        }
        Err(_) => {
            input::click_at(&ctx.shared, fallback_x, fallback_y)?;
            let msg = format!("Clicked '{name}' via SendInput fallback ({fallback_x}, {fallback_y})");
            ctx.shared.log("warn", msg.clone());
            Ok(msg)
        }
    }
}

#[tauri::command]
fn move_mouse_smooth(
    ctx: State<'_, AppCtx>,
    x: i32,
    y: i32,
    duration_ms: Option<u64>,
) -> Result<(), String> {
    if !ctx.shared.is_active() {
        return Err("Start an Active session before moving the mouse.".to_string());
    }
    input::smooth_move_to(&ctx.shared, x, y, duration_ms.unwrap_or(320))?;
    ctx.shared.log("ok", format!("Moved cursor smoothly to ({x}, {y})"));
    Ok(())
}

#[tauri::command]
fn click_at_smooth(ctx: State<'_, AppCtx>, x: i32, y: i32) -> Result<(), String> {
    if !ctx.shared.is_active() {
        return Err("Start an Active session before clicking.".to_string());
    }
    input::click_at(&ctx.shared, x, y)?;
    ctx.shared.log("ok", format!("Clicked smoothly at ({x}, {y})"));
    Ok(())
}

#[tauri::command]
fn type_text(ctx: State<'_, AppCtx>, text: String, prefer_paste: Option<bool>) -> Result<usize, String> {
    if !ctx.shared.is_active() {
        return Err("Start an Active session before injecting keyboard input.".to_string());
    }
    let count = if prefer_paste.unwrap_or(true) {
        input::paste_text(&ctx.shared, &text)?
    } else {
        input::type_text(&ctx.shared, &text)?
    };
    ctx.shared.log("ok", format!("Inserted {count} characters"));
    Ok(count)
}

#[tauri::command]
fn has_gemini_api_key() -> bool {
    credentials::has_api_key()
}

#[tauri::command]
fn save_gemini_api_key(ctx: State<'_, AppCtx>, api_key: String) -> Result<(), String> {
    credentials::save_api_key(&api_key)?;
    ctx.shared
        .log("ok", "Saved Gemini Live API key in Windows Credential Manager (redacted)");
    Ok(())
}

#[tauri::command]
fn get_traces(ctx: State<'_, AppCtx>) -> Vec<telemetry::TraceSpan> {
    ctx.tel.list()
}

#[tauri::command]
fn clear_traces(ctx: State<'_, AppCtx>) {
    ctx.tel.clear();
}

#[tauri::command]
fn list_mics() -> Vec<String> {
    audio::list_input_devices()
}

#[tauri::command]
fn list_speakers() -> Vec<String> {
    audio::list_output_devices()
}

#[tauri::command]
async fn test_microphone(
    app: tauri::AppHandle,
    mic_name: Option<String>,
) -> Result<audio::MicTestResult, String> {
    use tauri::Emitter;
    tokio::task::spawn_blocking(move || {
        audio::test_microphone(mic_name, |rms| {
            let _ = app.emit("skypilot://mic-level", rms);
        })
    })
    .await
    .map_err(|_| "Mic test task panicked".to_string())?
}

#[tauri::command]
fn set_mic_muted(ctx: State<'_, AppCtx>, muted: bool) -> StateSnapshot {
    ctx.shared.set_mic_muted(muted);
    ctx.shared.snapshot()
}

#[tauri::command]
fn run_agent_prompt(
    ctx: State<'_, AppCtx>,
    prompt: Option<String>,
    model_id: Option<String>,
    live_screen: Option<bool>,
    mic_name: Option<String>,
    speaker_name: Option<String>,
) -> Result<bool, String> {
    let model = model_id.unwrap_or_else(|| "gemini-4-live".to_string());
    let stream_video = live_screen.unwrap_or(true);
    let reused = ctx.live.is_connected();
    ctx.live.send_or_start(
        Arc::clone(&ctx.shared),
        Arc::clone(&ctx.tel),
        prompt,
        model,
        stream_video,
        mic_name,
        speaker_name,
    )?;
    Ok(reused)
}

#[tauri::command]
fn delete_gemini_api_key(ctx: State<'_, AppCtx>) -> Result<(), String> {
    credentials::delete_api_key()?;
    ctx.shared
        .log("info", "Removed Gemini Live API key from Windows Credential Manager");
    Ok(())
}

/// Verified end-to-end smoke test:
/// Launches Notepad, focuses it, pastes exact text cleanly, verifies via UIA, and captures WGC proof.
#[tauri::command]
fn run_notepad_smoke_test(ctx: State<'_, AppCtx>) -> Result<SmokeTestResult, String> {
    if !ctx.shared.is_active() {
        ctx.shared.transition(
            SessionStatus::Active,
            Some("Verified Notepad smoke test started".to_string()),
            None,
        );
    }
    ctx.shared.log("info", "Launching notepad.exe…");
    Command::new("notepad.exe")
        .spawn()
        .map_err(|e| format!("Failed to launch notepad.exe: {e}"))?;

    thread::sleep(Duration::from_millis(900));
    if !ctx.shared.is_active() {
        return Err("Smoke test cancelled before input.".to_string());
    }

    let notepad_hwnd = windows_api::list_windows()
        .into_iter()
        .find(|w| w.process_name.eq_ignore_ascii_case("notepad.exe"))
        .map(|w| w.hwnd);

    if let Some(hwnd) = notepad_hwnd {
        let _ = windows_api::focus_window(hwnd);
        thread::sleep(Duration::from_millis(250));
    }

    let expected = "Hello from SkyPilot — WGC + UIA + SendInput verified!";
    let count = input::paste_text(&ctx.shared, expected)?;
    ctx.shared.log("ok", format!("Inserted {count} chars cleanly into Notepad"));

    thread::sleep(Duration::from_millis(250));

    // Verify result via Windows UI Automation text readback
    let (verified, verification_note) = match notepad_hwnd.map(uia::read_primary_text) {
        Some(Ok(actual)) if actual.contains(expected) => {
            (true, "UIA verified exact text match inside Notepad".to_string())
        }
        Some(Ok(actual)) => {
            let preview: String = actual.chars().take(60).collect();
            (false, format!("UIA mismatch — read: \"{preview}\""))
        }
        Some(Err(e)) => (false, format!("UIA read skipped: {e}")),
        None => (false, "Notepad HWND not found for UIA verification".to_string()),
    };

    ctx.shared.log(
        if verified { "ok" } else { "warn" },
        verification_note.clone(),
    );

    let capture = capture::capture_single_frame(notepad_hwnd)?;
    ctx.shared.set_last_capture_ms(capture.capture_ms);
    ctx.shared.transition(
        SessionStatus::Idle,
        Some(if verified {
            "Smoke test PASSED (verified via UIA + WGC)".to_string()
        } else {
            "Smoke test completed (see verification note)".to_string()
        }),
        None,
    );

    Ok(SmokeTestResult {
        capture,
        verified,
        verification_note,
    })
}

struct SingleInstanceGuard(windows::Win32::Foundation::HANDLE);

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

fn acquire_single_instance_guard() -> Option<SingleInstanceGuard> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, SetForegroundWindow, ShowWindow, SW_SHOW,
    };

    let name: Vec<u16> = "Local\\SkyPilotSingleInstanceMutex\0".encode_utf16().collect();
    let handle = unsafe { CreateMutexW(None, true, PCWSTR(name.as_ptr())).ok()? };
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        let title: Vec<u16> = "SkyPilot\0".encode_utf16().collect();
        unsafe {
            if let Ok(hwnd) = FindWindowW(None, PCWSTR(title.as_ptr())) {
                if !hwnd.0.is_null() {
                    let _ = ShowWindow(hwnd, SW_SHOW);
                    let _ = SetForegroundWindow(hwnd);
                }
            }
            let _ = CloseHandle(handle);
        }
        return None;
    }
    Some(SingleInstanceGuard(handle))
}

pub fn run() {
    let Some(_single_instance) = acquire_single_instance_guard() else {
        return;
    };
    let shared = SharedState::new();
    let live = agent::LiveSessionManager::new();
    let tel = telemetry::Telemetry::new();
    let shared_for_hooks = Arc::clone(&shared);
    let shared_for_setup = Arc::clone(&shared);

    tauri::Builder::default()
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .manage(AppCtx { shared, live, tel })
        .setup(move |app| {
            shared_for_setup.set_app_handle(app.handle().clone());
            safety::spawn_safety_hooks(shared_for_hooks);

            let toggle_item = MenuItem::with_id(app, "toggle", "Show / Hide SkyPilot", true, None::<&str>)?;
            let pause_item = MenuItem::with_id(app, "pause", "Pause Session", true, None::<&str>)?;
            let stop_item = MenuItem::with_id(app, "stop", "Emergency Stop", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&toggle_item, &pause_item, &stop_item, &quit_item])?;

            let shared_for_tray = Arc::clone(&shared_for_setup);
            TrayIconBuilder::new()
                .icon(app.default_window_icon().cloned().unwrap())
                .tooltip("SkyPilot (Ctrl+Shift+Space)")
                .menu(&menu)
                .on_menu_event(move |app, event| match event.id.as_ref() {
                    "toggle" => toggle_main_window(app),
                    "pause" => shared_for_tray.transition(
                        SessionStatus::Paused,
                        Some("Paused from tray".to_string()),
                        None,
                    ),
                    "stop" => shared_for_tray.transition(
                        SessionStatus::Stopped,
                        Some("Stopped from tray".to_string()),
                        Some(0.0),
                    ),
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        toggle_main_window(tray.app_handle());
                    }
                })
                .build(app)?;

            if let Some(main_win) = app.get_webview_window("main") {
                if let Ok(Some(mon)) = app.primary_monitor() {
                    let scale = mon.scale_factor();
                    let phys_w = (448.0 * scale).round() as i32;
                    let x = mon.position().x + ((mon.size().width as i32 - phys_w) / 2);
                    let y = mon.position().y + (12.0 * scale).round() as i32;
                    let _ = main_win.set_position(tauri::PhysicalPosition::new(x, y));
                }
                if let Ok(hwnd) = main_win.hwnd() {
                    use windows::Win32::Foundation::HWND;
                    use windows::Win32::UI::WindowsAndMessaging::{
                        SetWindowDisplayAffinity, WDA_NONE,
                    };
                    let ok = unsafe {
                        SetWindowDisplayAffinity(HWND(hwnd.0), WDA_NONE).is_ok()
                    };
                    if ok {
                        shared_for_setup.log("ok", "Pill visible in screen recordings (WDA_NONE)");
                    }
                }
                let _ = main_win.show();
            }

            // Spawn transparent click-through full-screen FX overlay (excluded from screenshots!)
            if let Ok(Some(mon)) = app.primary_monitor() {
                let scale = mon.scale_factor();
                let log_w = mon.size().width as f64 / scale;
                let log_h = mon.size().height as f64 / scale;
                let fx_url = tauri::WebviewUrl::App("overlay.html".into());
                if let Ok(ov) = tauri::WebviewWindowBuilder::new(app, "overlay", fx_url)
                    .title("SkyPilot FX")
                    .inner_size(log_w, log_h)
                    .position(mon.position().x as f64 / scale, mon.position().y as f64 / scale)
                    .transparent(true)
                    .decorations(false)
                    .shadow(false)
                    .always_on_top(true)
                    .skip_taskbar(true)
                    .focused(false)
                    .resizable(false)
                    .build()
                {
                    let _ = ov.set_ignore_cursor_events(true);
                    if let Ok(hwnd) = ov.hwnd() {
                        use windows::Win32::Foundation::HWND;
                        use windows::Win32::UI::WindowsAndMessaging::{
                            GetWindowLongPtrW, SetWindowDisplayAffinity, SetWindowLongPtrW,
                            GWL_EXSTYLE, WDA_NONE, WS_EX_LAYERED, WS_EX_NOACTIVATE,
                            WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
                        };
                        unsafe {
                            let h = HWND(hwnd.0);
                            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
                            SetWindowLongPtrW(
                                h,
                                GWL_EXSTYLE,
                                ex | WS_EX_LAYERED.0 as isize
                                    | WS_EX_TRANSPARENT.0 as isize
                                    | WS_EX_NOACTIVATE.0 as isize
                                    | WS_EX_TOOLWINDOW.0 as isize,
                            );
                            let _ = SetWindowDisplayAffinity(h, WDA_NONE);
                        }
                    }
                    shared_for_setup.log("ok", "Click-through FX overlay ready (WDA_NONE)");
                }
            }

            shared_for_setup.log("info", "SkyPilot ready (Medium Integrity / UIPI respected)");
            if let Ok(mem_dir) = memory::ensure_initialized() {
                shared_for_setup.log(
                    "ok",
                    format!("Memory VFS ready at {}", mem_dir.to_string_lossy()),
                );
            }
            match ensure_chrome_extension_bundled(app.handle()) {
                Ok(ext_dir) => {
                    shared_for_setup.log(
                        "ok",
                        format!("Chrome Extension ready at {}", ext_dir.to_string_lossy()),
                    );
                }
                Err(e) => {
                    shared_for_setup.log("warn", format!("Chrome Extension sync skipped: {e}"));
                }
            }
            browser_bridge::start_server();
            shared_for_setup.log("info", "Chrome Extension bridge listening on ws://127.0.0.1:39420");
            input::force_restore_system_cursor();
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_state,
            get_browser_bridge_status,
            get_chrome_extension_path,
            open_chrome_extension_folder,
            open_chrome_extensions_page,
            resolve_confirmation,
            start_session,
            pause_session,
            stop_session,
            list_windows,
            get_active_window,
            focus_window,
            set_window_state,
            capture_target,
            inspect_window_uia,
            uia_invoke_element,
            move_mouse_smooth,
            click_at_smooth,
            type_text,
            has_gemini_api_key,
            save_gemini_api_key,
            delete_gemini_api_key,
            get_traces,
            clear_traces,
            list_mics,
            list_speakers,
            test_microphone,
            set_mic_muted,
            set_capture_visibility,
            get_user_context,
            save_user_context,
            open_memory_folder,
            memory_list_files,
            memory_read_file,
            memory_delete_file,
            memory_clear_episodes,
            get_assistant_name,
            save_assistant_name,
            get_wake_word_config,
            set_wake_word_config,
            open_api_keys_page,
            list_sessions,
            get_session_events,
            get_session_frame_data_url,
            get_video_recording_enabled,
            set_video_recording_enabled,
            open_session_path,
            run_agent_prompt,
            run_notepad_smoke_test
        ])
        .run(tauri::generate_context!())
        .expect("error while running SkyPilot");
}

#[tauri::command]
fn get_session_frame_data_url(id: String, image_file: String) -> Result<String, String> {
    use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
    let Some(root) = session_recorder::sessions_root_path() else {
        return Err("Sessions directory unavailable.".to_string());
    };
    if id.contains('/') || id.contains('\\') || id.contains("..") {
        return Err("Invalid session id.".to_string());
    }
    if image_file.contains("..") || !image_file.starts_with("frames/") {
        return Err("Invalid frame path.".to_string());
    }
    let session_dir = std::fs::canonicalize(root.join(&id)).map_err(|e| e.to_string())?;
    let target = std::fs::canonicalize(session_dir.join(&image_file)).map_err(|e| e.to_string())?;
    if !target.starts_with(&session_dir) {
        return Err("Refused to read frame outside session directory.".to_string());
    }
    let bytes = std::fs::read(&target).map_err(|e| e.to_string())?;
    let mime = if image_file.ends_with(".png") { "image/png" } else { "image/jpeg" };
    Ok(format!("data:{mime};base64,{}", B64.encode(bytes)))
}

#[tauri::command]
fn get_video_recording_enabled() -> bool {
    session_recorder::is_video_recording_enabled()
}

#[tauri::command]
fn set_video_recording_enabled(ctx: State<'_, AppCtx>, enabled: bool) -> Result<bool, String> {
    let saved = session_recorder::set_video_recording_enabled(enabled)?;
    ctx.shared.log(
        "info",
        if saved {
            "Session video recording enabled (applies to next session)"
        } else {
            "Session video recording disabled"
        },
    );
    Ok(saved)
}

#[tauri::command]
fn list_sessions() -> Vec<session_recorder::SessionSummary> {
    session_recorder::list_sessions(25)
}

#[tauri::command]
fn get_session_events(id: String) -> Result<Vec<serde_json::Value>, String> {
    let Some(root) = session_recorder::sessions_root_path() else {
        return Err("Sessions directory unavailable.".to_string());
    };
    if id.contains('/') || id.contains('\\') || id.contains("..") {
        return Err("Invalid session id.".to_string());
    }
    let events_path = root.join(&id).join("events.jsonl");
    if !events_path.is_file() {
        return Ok(Vec::new());
    }
    let raw = std::fs::read_to_string(&events_path).map_err(|e| e.to_string())?;
    let mut events = Vec::new();
    for line in raw.lines() {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(line) {
            events.push(v);
        }
    }
    Ok(events)
}

#[tauri::command]
fn open_session_path(path: String) -> Result<(), String> {
    let Some(root) = session_recorder::sessions_root_path() else {
        return Err("Sessions directory unavailable.".to_string());
    };
    let target = std::path::PathBuf::from(&path);
    let root_canon = std::fs::canonicalize(&root).map_err(|e| e.to_string())?;
    let target_canon = std::fs::canonicalize(&target).map_err(|e| e.to_string())?;
    if !target_canon.starts_with(&root_canon) {
        return Err("Refused to open path outside SkyPilot sessions folder.".to_string());
    }
    Command::new("explorer")
        .arg(&target_canon)
        .spawn()
        .map_err(|e| format!("Could not open path: {e}"))?;
    Ok(())
}

#[tauri::command]
fn get_user_context() -> String {
    credentials::read_user_context()
}

#[tauri::command]
fn open_memory_folder() -> Result<(), String> {
    let dir = memory::ensure_initialized()?;
    Command::new("explorer.exe")
        .arg(&dir)
        .spawn()
        .map_err(|e| format!("Could not open memory folder: {e}"))?;
    Ok(())
}

#[tauri::command]
fn memory_list_files() -> serde_json::Value {
    memory::execute(&serde_json::json!({ "action": "list" }))
}

#[tauri::command]
fn memory_read_file(path: String) -> serde_json::Value {
    memory::execute(&serde_json::json!({ "action": "read", "path": path }))
}

#[tauri::command]
fn memory_delete_file(path: String) -> serde_json::Value {
    memory::execute(&serde_json::json!({ "action": "delete", "path": path }))
}

#[tauri::command]
fn memory_clear_episodes() -> Result<usize, String> {
    memory::clear_all_episodes()
}

#[tauri::command]
fn get_assistant_name() -> String {
    credentials::read_assistant_name()
}

#[tauri::command]
fn get_wake_word_config() -> wake_word::WakeWordConfig {
    wake_word::load_config()
}

#[tauri::command]
fn set_wake_word_config(
    ctx: State<'_, AppCtx>,
    enabled: bool,
    phrase: String,
) -> Result<wake_word::WakeWordConfig, String> {
    let saved = wake_word::save_config(enabled, &phrase)?;
    ctx.shared.log(
        "info",
        if saved.enabled {
            format!("Wake word enabled (\"{}\")", saved.phrase)
        } else {
            "Wake word disabled (always listening)".to_string()
        },
    );
    Ok(saved)
}

#[tauri::command]
fn save_assistant_name(ctx: State<'_, AppCtx>, name: String) -> Result<String, String> {
    let saved = credentials::save_assistant_name(&name)?;
    ctx.shared
        .log("ok", format!("Assistant name set to '{saved}'"));
    Ok(saved)
}

#[tauri::command]
fn open_api_keys_page() -> Result<(), String> {
    const URL: &str = "https://aistudio.google.com/api-keys";
    Command::new("rundll32")
        .args(["url.dll,FileProtocolHandler", URL])
        .spawn()
        .map_err(|e| format!("Could not open API keys page: {e}"))?;
    Ok(())
}

#[tauri::command]
fn save_user_context(ctx: State<'_, AppCtx>, text: String) -> Result<String, String> {
    let saved = credentials::save_user_context(&text)?;
    ctx.shared.log(
        "info",
        if saved.is_empty() {
            "User context cleared".to_string()
        } else {
            format!("User context saved ({} chars)", saved.len())
        },
    );
    Ok(saved)
}

#[tauri::command]
fn set_capture_visibility(
    app: tauri::AppHandle,
    ctx: State<'_, AppCtx>,
    visible: bool,
) -> Result<bool, String> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_NONE,
    };
    let affinity = if visible { WDA_NONE } else { WDA_EXCLUDEFROMCAPTURE };
    let mut updated = 0usize;
    for label in ["main", "overlay"] {
        if let Some(win) = app.get_webview_window(label) {
            if let Ok(hwnd) = win.hwnd() {
                let ok = unsafe { SetWindowDisplayAffinity(HWND(hwnd.0), affinity).is_ok() };
                if ok {
                    updated += 1;
                }
            }
        }
    }
    if updated == 0 {
        return Err("Could not update window capture affinity.".to_string());
    }
    let msg = if visible {
        "Screen recording visibility ON (pill & FX visible in recordings)"
    } else {
        "Screen recording visibility OFF (WDA_EXCLUDEFROMCAPTURE)"
    };
    ctx.shared.log("info", msg);
    Ok(visible)
}

fn toggle_main_window(app: &tauri::AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let visible = win.is_visible().unwrap_or(false);
        if visible {
            let _ = win.hide();
        } else {
            let _ = win.show();
            let _ = win.set_focus();
        }
    }
}
