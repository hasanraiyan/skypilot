use crate::state::SharedState;
use std::mem::size_of;
use std::ptr::copy_nonoverlapping;
use std::thread;
use std::time::Duration;
use windows::Win32::Foundation::{HANDLE, HGLOBAL, POINT};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK,
    MOUSEEVENTF_WHEEL, MOUSEINPUT, VIRTUAL_KEY, VK_CONTROL, VK_RETURN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CopyIcon, CreateCursor, DestroyCursor, GetCursorPos, GetSystemMetrics, SetSystemCursor,
    SystemParametersInfoW, HCURSOR, OCR_APPSTARTING, OCR_CROSS, OCR_HAND, OCR_IBEAM, OCR_NORMAL,
    OCR_NO, OCR_SIZEALL, OCR_SIZENESW, OCR_SIZENS, OCR_SIZENWSE, OCR_SIZEWE, OCR_UP, OCR_WAIT,
    SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, SPI_SETCURSORS, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};

static CURSOR_HIDDEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Replaces standard Windows system cursors with a 1×1 transparent cursor so only
/// SkyPilot's glowing animated overlay pointer is visible (never two cursors!).
pub fn hide_system_cursor() {
    if CURSOR_HIDDEN.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    const AND_MASK: [u8; 4] = [0xFF, 0xFF, 0xFF, 0xFF];
    const XOR_MASK: [u8; 4] = [0x00, 0x00, 0x00, 0x00];
    let ids = [
        OCR_NORMAL,
        OCR_IBEAM,
        OCR_WAIT,
        OCR_CROSS,
        OCR_UP,
        OCR_SIZENWSE,
        OCR_SIZENESW,
        OCR_SIZEWE,
        OCR_SIZENS,
        OCR_SIZEALL,
        OCR_NO,
        OCR_HAND,
        OCR_APPSTARTING,
    ];
    unsafe {
        if let Ok(blank) = CreateCursor(None, 0, 0, 1, 1, AND_MASK.as_ptr() as *const _, XOR_MASK.as_ptr() as *const _) {
            for id in ids {
                if let Ok(dup) = CopyIcon(blank) {
                    let _ = SetSystemCursor(HCURSOR(dup.0), id);
                }
            }
            let _ = DestroyCursor(blank);
        }
    }
}

/// Restores the user's exact Windows system cursor theme immediately (`SPI_SETCURSORS`).
pub fn restore_system_cursor() {
    if !CURSOR_HIDDEN.swap(false, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_SETCURSORS,
            0,
            None,
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
}

/// Always restores the system cursor on startup in case a previous process crashed.
pub fn force_restore_system_cursor() {
    CURSOR_HIDDEN.store(false, std::sync::atomic::Ordering::SeqCst);
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_SETCURSORS,
            0,
            None,
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
}

pub fn primary_screen_size() -> (u32, u32) {
    unsafe {
        let w = GetSystemMetrics(SM_CXSCREEN).max(1) as u32;
        let h = GetSystemMetrics(SM_CYSCREEN).max(1) as u32;
        (w, h)
    }
}

pub fn get_cursor_pos() -> Option<(i32, i32)> {
    let mut pt = POINT::default();
    unsafe {
        if GetCursorPos(&mut pt).is_ok() {
            Some((pt.x, pt.y))
        } else {
            None
        }
    }
}

const CF_UNICODETEXT: u32 = 13;

fn send_single(input: INPUT) -> Result<(), String> {
    unsafe {
        let sent = SendInput(&[input], size_of::<INPUT>() as i32);
        if sent == 0 {
            return Err("SendInput blocked (target window may be elevated / protected by UIPI).".to_string());
        }
    }
    Ok(())
}

pub fn read_clipboard_text() -> Option<String> {
    unsafe {
        if OpenClipboard(None).is_err() {
            return None;
        }
        let result = (|| {
            let handle = GetClipboardData(CF_UNICODETEXT).ok()?;
            let ptr = GlobalLock(HGLOBAL(handle.0)) as *const u16;
            if ptr.is_null() {
                return None;
            }
            let mut len = 0usize;
            while *ptr.add(len) != 0 {
                len += 1;
            }
            let text = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
            let _ = GlobalUnlock(HGLOBAL(handle.0));
            Some(text)
        })();
        let _ = CloseClipboard();
        result
    }
}

pub fn write_clipboard_text(text: &str) -> Result<(), String> {
    let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = utf16.len() * 2;
    unsafe {
        OpenClipboard(None).map_err(|e| format!("OpenClipboard failed: {e}"))?;
        let res: Result<(), String> = (|| {
            EmptyClipboard().map_err(|e| format!("EmptyClipboard failed: {e}"))?;
            let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes)
                .map_err(|e| format!("GlobalAlloc failed: {e}"))?;
            let ptr = GlobalLock(hmem) as *mut u16;
            if ptr.is_null() {
                return Err("GlobalLock returned null".to_string());
            }
            copy_nonoverlapping(utf16.as_ptr(), ptr, utf16.len());
            let _ = GlobalUnlock(hmem);
            SetClipboardData(CF_UNICODETEXT, HANDLE(hmem.0))
                .map_err(|e| format!("SetClipboardData failed: {e}"))?;
            Ok(())
        })();
        let _ = CloseClipboard();
        res
    }
}

pub fn clear_clipboard() {
    unsafe {
        if OpenClipboard(None).is_ok() {
            let _ = EmptyClipboard();
            let _ = CloseClipboard();
        }
    }
}

/// Inserts text reliably via clipboard + Ctrl+V (avoids Win11 Notepad Unicode key-repeat glitches),
/// restoring the user's previous text clipboard afterwards (or clearing it if it was empty).
pub fn paste_text(state: &SharedState, text: &str) -> Result<usize, String> {
    if !state.is_active() {
        return Err("Cancelled: session is not active.".to_string());
    }
    let prev = read_clipboard_text();
    write_clipboard_text(text)?;

    let ctrl_down = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VK_CONTROL,
                wScan: 0,
                dwFlags: Default::default(),
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let v_down = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(0x56), // 'V'
                wScan: 0,
                dwFlags: Default::default(),
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let v_up = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(0x56),
                wScan: 0,
                dwFlags: KEYEVENTF_KEYUP,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let ctrl_up = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VK_CONTROL,
                wScan: 0,
                dwFlags: KEYEVENTF_KEYUP,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };

    let res: Result<(), String> = (|| {
        state
            .injecting_input
            .store(true, std::sync::atomic::Ordering::SeqCst);
        send_single(ctrl_down)?;
        send_single(v_down)?;
        thread::sleep(Duration::from_millis(25));
        send_single(v_up)?;
        send_single(ctrl_up)?;
        Ok(())
    })();
    state
        .injecting_input
        .store(false, std::sync::atomic::Ordering::SeqCst);

    // Give target app a moment to read the clipboard before restoring previous contents.
    thread::sleep(Duration::from_millis(120));
    if let Some(old) = prev {
        let _ = write_clipboard_text(&old);
    } else {
        clear_clipboard();
    }

    res?;
    Ok(text.chars().count())
}

/// Safely types text character-by-character using Unicode events.
/// Checks `state.is_active()` before every character so Stop / physical override halts immediately.
pub fn type_text(state: &SharedState, text: &str) -> Result<usize, String> {
    let mut typed = 0usize;
    for ch in text.chars() {
        if !state.is_active() {
            return Err(format!("Interrupted after {typed} characters (session paused or stopped)."));
        }

        if ch == '\n' {
            press_vk(state, VK_RETURN.0)?;
        } else {
            let mut units = [0u16; 2];
            for code in ch.encode_utf16(&mut units) {
                let down = INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: VIRTUAL_KEY(0),
                            wScan: *code,
                            dwFlags: KEYEVENTF_UNICODE,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                };
                let up = INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: VIRTUAL_KEY(0),
                            wScan: *code,
                            dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                };
                send_single(down)?;
                send_single(up)?;
            }
        }

        typed += 1;
        thread::sleep(Duration::from_millis(16));
    }
    Ok(typed)
}

pub fn press_vk(state: &SharedState, vk: u16) -> Result<(), String> {
    if !state.is_active() {
        return Err("Cancelled: session is not active.".to_string());
    }
    let down = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: 0,
                dwFlags: Default::default(),
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let up = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: 0,
                dwFlags: KEYEVENTF_KEYUP,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    send_single(down)?;
    send_single(up)?;
    Ok(())
}

fn virtual_screen_metrics() -> (i32, i32, i32, i32) {
    unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1),
            GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1),
        )
    }
}

fn send_move_abs(x: i32, y: i32, vx: i32, vy: i32, vw: i32, vh: i32) -> Result<(), String> {
    let nx = (((x - vx) as f64 / vw as f64) * 65535.0).round() as i32;
    let ny = (((y - vy) as f64 / vh as f64) * 65535.0).round() as i32;
    let move_in = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: nx,
                dy: ny,
                mouseData: 0,
                dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    send_single(move_in)
}

/// Moves the real Windows cursor smoothly along a human-like Cubic Bezier arc
/// with ease-in-out velocity and distance-aware duration, checking `state.is_active()`
/// on every frame so physical takeover or Esc×2 halts mid-motion.
pub fn smooth_move_to(state: &SharedState, target_x: i32, target_y: i32, duration_ms: u64) -> Result<(), String> {
    let mut start = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut start);
    }
    let (vx, vy, vw, vh) = virtual_screen_metrics();
    let dx = (target_x - start.x) as f64;
    let dy = (target_y - start.y) as f64;
    let dist = (dx * dx + dy * dy).sqrt();

    // Distance-aware glide duration (snappy for nearby buttons, smooth arc across the monitor).
    let auto_dur = if dist < 40.0 {
        duration_ms.clamp(90, 160)
    } else {
        (dist * 0.28 + 120.0).round().clamp(160.0, 420.0) as u64
    };
    let steps = (auto_dur / 8).clamp(14, 60) as usize;
    let step_delay = Duration::from_millis((auto_dur / steps as u64).max(5));

    // Gentle perpendicular Bezier curve offset (zero overshoot on short hops).
    let (nx, ny) = if dist > 1.0 {
        (-dy / dist, dx / dist)
    } else {
        (0.0, 0.0)
    };
    let sign = if ((start.x ^ target_y) & 1) == 0 { 1.0 } else { -1.0 };
    let arc = (dist * 0.14).min(68.0) * sign;
    let cp1x = start.x as f64 + dx * 0.30 + nx * arc;
    let cp1y = start.y as f64 + dy * 0.30 + ny * arc;
    let cp2x = start.x as f64 + dx * 0.72 + nx * (arc * 0.45);
    let cp2y = start.y as f64 + dy * 0.72 + ny * (arc * 0.45);

    state
        .injecting_input
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let res = (|| -> Result<(), String> {
        for i in 1..=steps {
            if !state.is_active() {
                return Err("Mouse motion interrupted (user takeover or stop).".to_string());
            }
            let t = i as f64 / steps as f64;
            let u = if t < 0.5 {
                4.0 * t * t * t
            } else {
                1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
            };
            let omt = 1.0 - u;
            let bx = omt * omt * omt * start.x as f64
                + 3.0 * omt * omt * u * cp1x
                + 3.0 * omt * u * u * cp2x
                + u * u * u * target_x as f64;
            let by = omt * omt * omt * start.y as f64
                + 3.0 * omt * omt * u * cp1y
                + 3.0 * omt * u * u * cp2y
                + u * u * u * target_y as f64;
            send_move_abs(bx.round() as i32, by.round() as i32, vx, vy, vw, vh)?;
            thread::sleep(step_delay);
        }
        Ok(())
    })();
    state
        .injecting_input
        .store(false, std::sync::atomic::Ordering::SeqCst);
    res
}

/// Maps human key names to Windows virtual-key codes (supports full nav/media/hotkey set).
pub fn vk_from_name(key: &str) -> Option<u16> {
    let raw = key.trim().to_lowercase();
    let k = raw
        .strip_prefix("number:")
        .or_else(|| raw.strip_prefix("number_"))
        .unwrap_or(&raw);
    match k {
        "space" | "spacebar" | " " => Some(0x20),
        "enter" | "return" => Some(0x0D),
        "tab" => Some(0x09),
        "escape" | "esc" => Some(0x1B),
        "backspace" | "bs" => Some(0x08),
        "delete" | "del" => Some(0x2E),
        "insert" | "ins" => Some(0x2D),
        "home" => Some(0x24),
        "end" => Some(0x23),
        "pageup" | "pgup" => Some(0x21),
        "pagedown" | "pgdn" => Some(0x22),
        "left" => Some(0x25),
        "up" => Some(0x26),
        "right" => Some(0x27),
        "down" => Some(0x28),
        "ctrl" | "control" => Some(0x11),
        "shift" => Some(0x10),
        "alt" => Some(0x12),
        "win" | "windows" | "lwin" | "winleft" | "meta" | "super" => Some(0x5B),
        "f1" => Some(0x70),
        "f2" => Some(0x71),
        "f3" => Some(0x72),
        "f4" => Some(0x73),
        "f5" => Some(0x74),
        "f6" => Some(0x75),
        "f7" => Some(0x76),
        "f8" => Some(0x77),
        "f9" => Some(0x78),
        "f10" => Some(0x79),
        "f11" => Some(0x7A),
        "f12" => Some(0x7B),
        "playpause" | "media_play_pause" | "media_play" | "media_pause" => Some(0xB3),
        "media_stop" | "stop" => Some(0xB2),
        "media_next" | "next" => Some(0xB0),
        "media_prev" | "prev" | "previous" => Some(0xB1),
        "mute" | "volume_mute" => Some(0xAD),
        "volup" | "volume_up" => Some(0xAF),
        "voldown" | "volume_down" => Some(0xAE),
        s if s.len() == 1 => {
            let b = s.as_bytes()[0];
            if b.is_ascii_lowercase() {
                Some((b - b'a' + b'A') as u16)
            } else if b.is_ascii_digit() {
                Some(b as u16)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Presses a chord like `["ctrl", "l"]` or `["alt", "tab"]` safely.
pub fn press_hotkey(state: &SharedState, keys: &[String]) -> Result<(), String> {
    if !state.is_active() {
        return Err("Cancelled: session is not active.".to_string());
    }
    if keys.is_empty() || keys.len() > 4 {
        return Err("Hotkey requires 1 to 4 keys.".to_string());
    }
    let mut vks = Vec::with_capacity(keys.len());
    for k in keys {
        let vk = vk_from_name(k).ok_or_else(|| format!("Unsupported key: {k}"))?;
        vks.push(vk);
    }
    state
        .injecting_input
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let res: Result<(), String> = (|| {
        for &vk in &vks {
            send_single(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(vk),
                        wScan: 0,
                        dwFlags: Default::default(),
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            })?;
        }
        thread::sleep(Duration::from_millis(25));
        for &vk in vks.iter().rev() {
            send_single(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(vk),
                        wScan: 0,
                        dwFlags: KEYEVENTF_KEYUP,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            })?;
        }
        Ok(())
    })();
    state
        .injecting_input
        .store(false, std::sync::atomic::Ordering::SeqCst);
    res
}

/// Multi-monitor & DPI-aware smooth move + left click (fast 140 ms Skydive-style glide).
pub fn click_at(state: &SharedState, x: i32, y: i32) -> Result<(), String> {
    click_at_ex(state, x, y, "left", 1)
}

/// Multi-monitor & DPI-aware smooth move + single/double left or right click.
/// Native double-click uses a 55 ms inter-click gap (well inside Windows' 500 ms threshold).
pub fn click_at_ex(
    state: &SharedState,
    x: i32,
    y: i32,
    button: &str,
    clicks: u32,
) -> Result<(), String> {
    smooth_move_to(state, x, y, 140)?;
    let (down_flag, up_flag) = if button.eq_ignore_ascii_case("right") {
        (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP)
    } else {
        (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP)
    };
    let count = clicks.clamp(1, 3);
    struct PillPassThrough<'a>(&'a SharedState);
    impl<'a> Drop for PillPassThrough<'a> {
        fn drop(&mut self) {
            self.0.set_pill_click_through(false);
        }
    }
    state.set_pill_click_through(true);
    let _pass_guard = PillPassThrough(state);
    for i in 0..count {
        if !state.is_active() {
            return Err("Cancelled: session is not active.".to_string());
        }
        send_single(INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: 0,
                    dwFlags: down_flag,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        })?;
        thread::sleep(Duration::from_millis(18));
        send_single(INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: 0,
                    dwFlags: up_flag,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        })?;
        if i + 1 < count {
            thread::sleep(Duration::from_millis(55));
        }
    }
    Ok(())
}

/// Smoothly drags from `(x1, y1)` to `(x2, y2)` with left button held (great for Paint, sliders, text selection).
pub fn drag_mouse(
    state: &SharedState,
    x1: i32,
    y1: i32,
    x2: i32,
    y2: i32,
    duration_ms: u64,
) -> Result<(), String> {
    smooth_move_to(state, x1, y1, 120)?;
    if !state.is_active() {
        return Err("Cancelled: session is not active.".to_string());
    }
    let (vx, vy, vw, vh) = virtual_screen_metrics();
    struct PillPassThrough<'a>(&'a SharedState);
    impl<'a> Drop for PillPassThrough<'a> {
        fn drop(&mut self) {
            self.0.set_pill_click_through(false);
        }
    }
    state.set_pill_click_through(true);
    let _pass_guard = PillPassThrough(state);
    state
        .injecting_input
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let res: Result<(), String> = (|| {
        send_single(INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: 0,
                    dwFlags: MOUSEEVENTF_LEFTDOWN,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        })?;
        let steps = (duration_ms / 10).clamp(10, 80) as usize;
        let delay = Duration::from_millis((duration_ms / steps as u64).max(5));
        for i in 1..=steps {
            if !state.is_active() {
                break;
            }
            let t = i as f64 / steps as f64;
            let cx = (x1 as f64 + (x2 - x1) as f64 * t).round() as i32;
            let cy = (y1 as f64 + (y2 - y1) as f64 * t).round() as i32;
            send_move_abs(cx, cy, vx, vy, vw, vh)?;
            thread::sleep(delay);
        }
        send_single(INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: 0,
                    dwFlags: MOUSEEVENTF_LEFTUP,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        })?;
        Ok(())
    })();
    state
        .injecting_input
        .store(false, std::sync::atomic::Ordering::SeqCst);
    res
}

/// Scrolls vertically (`delta` in notches, e.g. `-3` down, `+3` up), optionally moving to `(x, y)` first.
pub fn scroll_wheel(
    state: &SharedState,
    delta_notches: i32,
    pos: Option<(i32, i32)>,
) -> Result<(), String> {
    if !state.is_active() {
        return Err("Cancelled: session is not active.".to_string());
    }
    if let Some((x, y)) = pos {
        smooth_move_to(state, x, y, 100)?;
    }
    let wheel_delta = delta_notches.clamp(-15, 15) * 120;
    send_single(INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: wheel_delta as u32,
                dwFlags: MOUSEEVENTF_WHEEL,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    })
}
