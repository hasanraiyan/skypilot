use serde::Serialize;
use std::path::Path;
use windows::core::PWSTR;
use windows::Win32::Foundation::{BOOL, CloseHandle, HWND, LPARAM, RECT};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, OpenProcess, QueryFullProcessImageNameW,
    PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GetForegroundWindow, GetWindowRect, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, IsZoomed,
    SetForegroundWindow, ShowWindow, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SW_SHOW,
};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowInfo {
    pub hwnd: isize,
    pub title: String,
    pub process_name: String,
    pub pid: u32,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub is_minimized: bool,
    pub is_maximized: bool,
    pub is_active: bool,
}

fn window_info_from_hwnd(hwnd: HWND, active_hwnd: HWND) -> Option<WindowInfo> {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return None;
        }
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return None;
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let copied = GetWindowTextW(hwnd, &mut buf);
        if copied <= 0 {
            return None;
        }
        let title = String::from_utf16_lossy(&buf[..copied as usize]).trim().to_string();
        if title.is_empty() {
            return None;
        }

        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return None;
        }
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        let is_minimized = IsIconic(hwnd).as_bool();
        let is_maximized = IsZoomed(hwnd).as_bool();
        if !is_minimized && (width < 40 || height < 40) {
            return None;
        }

        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let process_name = get_process_name(pid).unwrap_or_else(|| "unknown".to_string());

        Some(WindowInfo {
            hwnd: hwnd.0 as isize,
            title,
            process_name,
            pid,
            x: rect.left,
            y: rect.top,
            width,
            height,
            is_minimized,
            is_maximized,
            is_active: hwnd == active_hwnd,
        })
    }
}

fn get_process_name(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 1024];
        let mut size = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_FORMAT(0),
            PWSTR(buf.as_mut_ptr()),
            &mut size,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if !ok || size == 0 {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..size as usize]);
        Path::new(&full)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
    }
}

struct EnumCtx {
    active_hwnd: HWND,
    windows: Vec<WindowInfo>,
}

unsafe extern "system" fn enum_callback(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = &mut *(lparam.0 as *mut EnumCtx);
    if let Some(info) = window_info_from_hwnd(hwnd, ctx.active_hwnd) {
        ctx.windows.push(info);
    }
    BOOL(1)
}

pub fn list_windows() -> Vec<WindowInfo> {
    unsafe {
        let active_hwnd = GetForegroundWindow();
        let mut ctx = EnumCtx {
            active_hwnd,
            windows: Vec::new(),
        };
        let ptr = &mut ctx as *mut EnumCtx as isize;
        let _ = EnumWindows(Some(enum_callback), LPARAM(ptr));
        ctx.windows.sort_by(|a, b| {
            b.is_active
                .cmp(&a.is_active)
                .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
        });
        ctx.windows
    }
}

pub fn get_active_window() -> Option<WindowInfo> {
    unsafe {
        let active_hwnd = GetForegroundWindow();
        if active_hwnd.0.is_null() {
            return None;
        }
        window_info_from_hwnd(active_hwnd, active_hwnd)
    }
}

pub fn focus_window(hwnd_val: isize) -> Result<(), String> {
    let hwnd = HWND(hwnd_val as *mut _);
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        } else {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
        if SetForegroundWindow(hwnd).as_bool() {
            let _ = BringWindowToTop(hwnd);
            return Ok(());
        }
        // Windows 11 foreground-lock fallback: briefly attach thread input to the
        // current foreground window's thread, bring target to front, then detach.
        let fg = GetForegroundWindow();
        let fg_tid = if fg.0.is_null() {
            0
        } else {
            GetWindowThreadProcessId(fg, None)
        };
        let target_tid = GetWindowThreadProcessId(hwnd, None);
        let cur_tid = GetCurrentThreadId();
        let attached_fg = fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(cur_tid, fg_tid, true).as_bool();
        let attached_target = target_tid != 0 && target_tid != cur_tid && target_tid != fg_tid && AttachThreadInput(cur_tid, target_tid, true).as_bool();

        let _ = BringWindowToTop(hwnd);
        let ok = SetForegroundWindow(hwnd).as_bool();

        if attached_target {
            let _ = AttachThreadInput(cur_tid, target_tid, false);
        }
        if attached_fg {
            let _ = AttachThreadInput(cur_tid, fg_tid, false);
        }
        if !ok {
            return Err("Windows denied SetForegroundWindow (target may be elevated or protected by UIPI).".to_string());
        }
    }
    Ok(())
}

pub fn set_window_state(hwnd_val: isize, action: &str) -> Result<(), String> {
    let hwnd = HWND(hwnd_val as *mut _);
    unsafe {
        let cmd = match action {
            "minimize" => SW_MINIMIZE,
            "maximize" => SW_MAXIMIZE,
            "restore" => {
                // Never shrink an already-maximized window when asked to restore a hidden one.
                if IsZoomed(hwnd).as_bool() {
                    SW_MAXIMIZE
                } else {
                    SW_RESTORE
                }
            }
            _ => return Err(format!("Unknown window action: {action}")),
        };
        let _ = ShowWindow(hwnd, cmd);
    }
    Ok(())
}
