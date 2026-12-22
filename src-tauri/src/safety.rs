use crate::state::{SessionStatus, SharedState};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, SetWindowsHookExW, TranslateMessage,
    UnhookWindowsHookEx, KBDLLHOOKSTRUCT, LLKHF_INJECTED, LLMHF_INJECTED, MSG, MSLLHOOKSTRUCT,
    WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYDOWN, WM_MOUSEMOVE, WM_SYSKEYDOWN,
};

struct HookRuntime {
    state: Arc<SharedState>,
    last_esc: Mutex<Option<Instant>>,
    last_mouse: Mutex<Option<(i32, i32)>>,
}

static HOOK_RT: OnceLock<HookRuntime> = OnceLock::new();

unsafe extern "system" fn keyboard_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let msg = wparam.0 as u32;
        if msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN {
            let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
            let is_injected = (kb.flags.0 & LLKHF_INJECTED.0) != 0;
            if !is_injected {
                if let Some(rt) = HOOK_RT.get() {
                    if kb.vkCode == VK_ESCAPE.0 as u32 {
                        let now = Instant::now();
                        let mut last = rt.last_esc.lock().unwrap();
                        if let Some(prev) = *last {
                            if now.duration_since(prev) <= Duration::from_millis(1000) {
                                *last = None;
                                drop(last);
                                let latency_ms = now.elapsed().as_secs_f64() * 1000.0;
                                rt.state.transition(
                                    SessionStatus::Stopped,
                                    Some("Emergency stop (Esc × 2)".to_string()),
                                    Some(latency_ms),
                                );
                                return CallNextHookEx(None, code, wparam, lparam);
                            }
                        }
                        *last = Some(now);
                    } else if rt.state.is_active()
                        && rt.state.injecting_input.load(std::sync::atomic::Ordering::SeqCst)
                    {
                        rt.state.transition(
                            SessionStatus::Paused,
                            Some("User keyboard input detected".to_string()),
                            None,
                        );
                    }
                }
            }
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

unsafe extern "system" fn mouse_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let msg = wparam.0 as u32;
        if msg == WM_MOUSEMOVE {
            let ms = &*(lparam.0 as *const MSLLHOOKSTRUCT);
            let is_injected = (ms.flags & LLMHF_INJECTED) != 0;
            if !is_injected {
                if let Some(rt) = HOOK_RT.get() {
                    if rt.state.is_active()
                        && rt.state.injecting_input.load(std::sync::atomic::Ordering::SeqCst)
                    {
                        let mut last = rt.last_mouse.lock().unwrap();
                        if let Some((lx, ly)) = *last {
                            let dx = (ms.pt.x - lx).abs();
                            let dy = (ms.pt.y - ly).abs();
                            // Ignore tiny sensor jitter; real hand movement pauses immediately.
                            if dx + dy > 14 {
                                *last = Some((ms.pt.x, ms.pt.y));
                                drop(last);
                                rt.state.transition(
                                    SessionStatus::Paused,
                                    Some("User mouse movement detected".to_string()),
                                    None,
                                );
                            }
                        } else {
                            *last = Some((ms.pt.x, ms.pt.y));
                        }
                    } else if let Ok(mut last) = rt.last_mouse.lock() {
                        *last = Some((ms.pt.x, ms.pt.y));
                    }
                }
            }
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

/// Spawns the background low-level input hook thread for:
/// 1. Emergency stop: double-`Esc` within 1000 ms
/// 2. Physical override: any non-injected key press or mouse movement pauses Active sessions
pub fn spawn_safety_hooks(state: Arc<SharedState>) {
    let _ = HOOK_RT.set(HookRuntime {
        state,
        last_esc: Mutex::new(None),
        last_mouse: Mutex::new(None),
    });

    thread::spawn(|| unsafe {
        let hmod = GetModuleHandleW(None).unwrap_or_default();
        let kb_hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook), hmod, 0);
        let ms_hook = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), hmod, 0);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        if let Ok(h) = kb_hook {
            let _ = UnhookWindowsHookEx(h);
        }
        if let Ok(h) = ms_hook {
            let _ = UnhookWindowsHookEx(h);
        }
    });
}
