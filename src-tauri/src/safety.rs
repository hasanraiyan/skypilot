use crate::state::{SessionStatus, SharedState};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, SetWindowsHookExW, TranslateMessage,
    UnhookWindowsHookEx, KBDLLHOOKSTRUCT, LLKHF_INJECTED, MSG, WH_KEYBOARD_LL, WM_KEYDOWN,
    WM_SYSKEYDOWN,
};

struct HookRuntime {
    state: Arc<SharedState>,
    last_esc: Mutex<Option<Instant>>,
}

static HOOK_RT: OnceLock<HookRuntime> = OnceLock::new();

unsafe extern "system" fn keyboard_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let msg = wparam.0 as u32;
        if msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN {
            let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
            let is_injected = (kb.flags.0 & LLKHF_INJECTED.0) != 0;
            if !is_injected && kb.vkCode == VK_ESCAPE.0 as u32 {
                if let Some(rt) = HOOK_RT.get() {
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
                }
            }
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

/// Spawns the background low-level keyboard hook for double-`Esc` emergency stop ONLY.
/// Casual mouse movement and typing will never pause or cancel the session.
pub fn spawn_safety_hooks(state: Arc<SharedState>) {
    let _ = HOOK_RT.set(HookRuntime {
        state,
        last_esc: Mutex::new(None),
    });

    thread::spawn(|| unsafe {
        let hmod = GetModuleHandleW(None).unwrap_or_default();
        let kb_hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook), hmod, 0);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        if let Ok(h) = kb_hook {
            let _ = UnhookWindowsHookEx(h);
        }
    });
}
