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
    MOUSEEVENTF_MOVE, MOUSEEVENTF_VIRTUALDESK, MOUSEINPUT, VIRTUAL_KEY, VK_CONTROL, VK_RETURN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN,
};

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

fn read_clipboard_text() -> Option<String> {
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

fn write_clipboard_text(text: &str) -> Result<(), String> {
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

/// Inserts text reliably via clipboard + Ctrl+V (avoids Win11 Notepad Unicode key-repeat glitches),
/// restoring the user's previous text clipboard afterwards.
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

/// Moves the real Windows cursor smoothly along an ease-in-out cubic curve (Skydive-style),
/// checking `state.is_active()` on every frame so physical takeover or Esc×2 halts mid-motion.
pub fn smooth_move_to(state: &SharedState, target_x: i32, target_y: i32, duration_ms: u64) -> Result<(), String> {
    let mut start = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut start);
    }
    let (vx, vy, vw, vh) = virtual_screen_metrics();
    let steps = (duration_ms / 8).clamp(12, 120) as usize;
    let step_delay = Duration::from_millis((duration_ms / steps as u64).max(4));

    let dx = (target_x - start.x) as f64;
    let dy = (target_y - start.y) as f64;

    state
        .injecting_input
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let res = (|| -> Result<(), String> {
        for i in 1..=steps {
            if !state.is_active() {
                return Err("Mouse motion interrupted (user takeover or stop).".to_string());
            }
            let t = i as f64 / steps as f64;
            let eased = if t < 0.5 {
                4.0 * t * t * t
            } else {
                1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
            };
            let cx = (start.x as f64 + dx * eased).round() as i32;
            let cy = (start.y as f64 + dy * eased).round() as i32;
            send_move_abs(cx, cy, vx, vy, vw, vh)?;
            thread::sleep(step_delay);
        }
        Ok(())
    })();
    state
        .injecting_input
        .store(false, std::sync::atomic::Ordering::SeqCst);
    res
}

/// Multi-monitor & DPI-aware smooth move + left click (Skydive-style visible cursor motion).
pub fn click_at(state: &SharedState, x: i32, y: i32) -> Result<(), String> {
    smooth_move_to(state, x, y, 280)?;
    if !state.is_active() {
        return Err("Cancelled: session is not active.".to_string());
    }
    let down = INPUT {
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
    };
    let up = INPUT {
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
    };
    send_single(down)?;
    thread::sleep(Duration::from_millis(20));
    send_single(up)?;
    Ok(())
}
