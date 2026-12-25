use serde::Serialize;
use std::time::{Duration, Instant};
use windows::core::{BSTR, Interface};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationInvokePattern,
    IUIAutomationTextPattern, IUIAutomationValuePattern, TreeScope_Descendants,
    UIA_ButtonControlTypeId, UIA_CheckBoxControlTypeId, UIA_ComboBoxControlTypeId,
    UIA_DocumentControlTypeId, UIA_EditControlTypeId, UIA_HyperlinkControlTypeId,
    UIA_InvokePatternId, UIA_ListItemControlTypeId, UIA_MenuItemControlTypeId,
    UIA_TabItemControlTypeId, UIA_TextPatternId, UIA_ValuePatternId,
};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiaElementInfo {
    pub index: usize,
    pub name: String,
    pub control_type: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub is_enabled: bool,
    pub supports_invoke: bool,
    pub supports_value: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiaSnapshot {
    pub hwnd: isize,
    pub element_count: usize,
    pub elapsed_ms: f64,
    pub truncated: bool,
    pub elements: Vec<UiaElementInfo>,
}

fn control_type_label(id: i32) -> Option<&'static str> {
    match id {
        x if x == UIA_ButtonControlTypeId.0 => Some("Button"),
        x if x == UIA_EditControlTypeId.0 => Some("Edit"),
        x if x == UIA_DocumentControlTypeId.0 => Some("Document"),
        x if x == UIA_MenuItemControlTypeId.0 => Some("MenuItem"),
        x if x == UIA_TabItemControlTypeId.0 => Some("TabItem"),
        x if x == UIA_CheckBoxControlTypeId.0 => Some("CheckBox"),
        x if x == UIA_ComboBoxControlTypeId.0 => Some("ComboBox"),
        x if x == UIA_ListItemControlTypeId.0 => Some("ListItem"),
        x if x == UIA_HyperlinkControlTypeId.0 => Some("Hyperlink"),
        _ => None,
    }
}

fn with_uia<T, F>(f: F) -> Result<T, String>
where
    F: FnOnce(&IUIAutomation) -> Result<T, String> + Send + 'static,
    T: Send + 'static,
{
    std::thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let res = (|| {
            let uia: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
                    .map_err(|e| format!("Failed to create CUIAutomation: {e}"))?;
            f(&uia)
        })();
        CoUninitialize();
        res
    })
    .join()
    .map_err(|_| "UIA worker thread panicked".to_string())?
}

/// Inspects interactive UI Automation controls for a target window with strict
/// count and time budgets so complex apps (Chrome/VS Code) never stall.
pub fn inspect_window(hwnd: isize, max_elements: usize, budget_ms: u64) -> Result<UiaSnapshot, String> {
    with_uia(move |uia| unsafe {
        let start = Instant::now();
        let budget = Duration::from_millis(budget_ms);
        let root = uia
            .ElementFromHandle(HWND(hwnd as *mut _))
            .map_err(|e| format!("ElementFromHandle failed: {e}"))?;
        let condition = uia
            .CreateTrueCondition()
            .map_err(|e| format!("CreateTrueCondition failed: {e}"))?;
        let arr = root
            .FindAll(TreeScope_Descendants, &condition)
            .map_err(|e| format!("FindAll failed: {e}"))?;
        let total = arr.Length().unwrap_or(0) as usize;

        let mut elements = Vec::new();
        let mut truncated = false;

        for i in 0..total {
            if start.elapsed() >= budget || elements.len() >= max_elements {
                truncated = true;
                break;
            }
            let Ok(el) = arr.GetElement(i as i32) else {
                continue;
            };
            let Ok(ct) = el.CurrentControlType() else {
                continue;
            };
            let Some(label) = control_type_label(ct.0) else {
                continue;
            };
            let name = el
                .CurrentName()
                .map(|b| b.to_string().trim().to_string())
                .unwrap_or_default();
            let rect = el.CurrentBoundingRectangle().unwrap_or_default();
            let width = rect.right - rect.left;
            let height = rect.bottom - rect.top;
            if width <= 0 || height <= 0 {
                continue;
            }
            if name.is_empty() && label != "Edit" && label != "Document" {
                continue;
            }

            let is_enabled = el.CurrentIsEnabled().map(|b| b.as_bool()).unwrap_or(true);
            let supports_invoke = el.GetCurrentPattern(UIA_InvokePatternId).is_ok();
            let supports_value = el.GetCurrentPattern(UIA_ValuePatternId).is_ok();

            elements.push(UiaElementInfo {
                index: elements.len(),
                name: if name.is_empty() { format!("({label})") } else { name },
                control_type: label.to_string(),
                x: rect.left,
                y: rect.top,
                width,
                height,
                is_enabled,
                supports_invoke,
                supports_value,
            });
        }

        Ok(UiaSnapshot {
            hwnd,
            element_count: elements.len(),
            elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
            truncated,
            elements,
        })
    })
}

/// Computes a token-efficient delta diff between previous and current compact UIA rows.
/// Returns `(is_delta, text)` — sends only `+added / -removed` lines when >= 60% unchanged.
pub fn format_delta_or_full(prev_lines: &[String], cur_lines: &[String]) -> (bool, String) {
    if prev_lines.is_empty() || cur_lines.is_empty() {
        return (false, cur_lines.join("\n"));
    }
    let prev_set: std::collections::HashSet<&str> = prev_lines.iter().map(|s| s.as_str()).collect();
    let cur_set: std::collections::HashSet<&str> = cur_lines.iter().map(|s| s.as_str()).collect();
    let unchanged = cur_set.intersection(&prev_set).count();
    if unchanged * 5 < cur_set.len() * 3 {
        // Screen changed substantially; full list is clearer & shorter than a huge diff.
        return (false, cur_lines.join("\n"));
    }
    let mut out = Vec::new();
    for line in cur_lines {
        if !prev_set.contains(line.as_str()) {
            out.push(format!("+{line}"));
        }
    }
    for line in prev_lines {
        if !cur_set.contains(line.as_str()) {
            out.push(format!("-{line}"));
        }
    }
    if out.is_empty() {
        return (true, "(no UI changes)".to_string());
    }
    (true, out.join("\n"))
}

/// Token-efficient UIA summary (~6–8× smaller than verbose JSON).
/// Format per line: `idx|type|name|cx,cy|I` (where `I` = supports InvokePattern).
/// Includes center coordinates directly so the model never wastes tokens doing box math.
pub fn format_compact(snap: &UiaSnapshot, max_lines: usize) -> String {
    let mut lines = Vec::with_capacity(snap.elements.len().min(max_lines));
    for el in snap.elements.iter().take(max_lines) {
        let cx = el.x + el.width / 2;
        let cy = el.y + el.height / 2;
        let inv = if el.supports_invoke { "I" } else { "-" };
        let clean_name: String = el
            .name
            .replace(['|', '\n', '\r'], " ")
            .chars()
            .take(48)
            .collect();
        lines.push(format!("{}|{}|{}|{cx},{cy}|{inv}", el.index, el.control_type, clean_name));
    }
    lines.join("\n")
}

/// Reads visible text from the first Document or Edit control inside a window
/// (used to verify actions like typing into Notepad).
pub fn read_primary_text(hwnd: isize) -> Result<String, String> {
    with_uia(move |uia| unsafe {
        let root = uia
            .ElementFromHandle(HWND(hwnd as *mut _))
            .map_err(|e| format!("ElementFromHandle failed: {e}"))?;
        let condition = uia
            .CreateTrueCondition()
            .map_err(|e| format!("CreateTrueCondition failed: {e}"))?;
        let arr = root
            .FindAll(TreeScope_Descendants, &condition)
            .map_err(|e| format!("FindAll failed: {e}"))?;
        let total = arr.Length().unwrap_or(0).min(400) as usize;

        for i in 0..total {
            let Ok(el) = arr.GetElement(i as i32) else {
                continue;
            };
            let Ok(ct) = el.CurrentControlType() else {
                continue;
            };
            if ct.0 != UIA_DocumentControlTypeId.0 && ct.0 != UIA_EditControlTypeId.0 {
                continue;
            }
            if let Some(txt) = extract_element_text(&el) {
                if !txt.trim().is_empty() {
                    return Ok(txt);
                }
            }
        }
        Err("No readable Document/Edit text found via UIA.".to_string())
    })
}

unsafe fn extract_element_text(el: &IUIAutomationElement) -> Option<String> {
    if let Ok(pat) = el.GetCurrentPattern(UIA_TextPatternId) {
        if let Ok(tp) = pat.cast::<IUIAutomationTextPattern>() {
            if let Ok(range) = tp.DocumentRange() {
                if let Ok(text) = range.GetText(4096) {
                    return Some(text.to_string());
                }
            }
        }
    }
    if let Ok(pat) = el.GetCurrentPattern(UIA_ValuePatternId) {
        if let Ok(vp) = pat.cast::<IUIAutomationValuePattern>() {
            if let Ok(val) = vp.CurrentValue() {
                return Some(val.to_string());
            }
        }
    }
    None
}

/// Best-effort browser profile detection for Chromium windows (Chrome / Edge / Brave).
/// Reads the top-right toolbar profile avatar button name via UIA (cached briefly per hwnd+title).
pub fn detect_browser_profile(hwnd: isize, process_name: &str, title: &str) -> Option<String> {
    let is_chromium = process_name.eq_ignore_ascii_case("chrome.exe")
        || process_name.eq_ignore_ascii_case("msedge.exe")
        || process_name.eq_ignore_ascii_case("brave.exe");
    if !is_chromium || title.trim().is_empty() {
        return None;
    }

    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    use std::sync::{Mutex, OnceLock};

    static CACHE: OnceLock<Mutex<std::collections::HashMap<isize, (u64, Option<String>)>>> =
        OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(std::collections::HashMap::new()));
    let mut hasher = DefaultHasher::new();
    title.hash(&mut hasher);
    let title_hash = hasher.finish();
    if let Ok(g) = cache.lock() {
        if let Some((h, prof)) = g.get(&hwnd) {
            if *h == title_hash {
                return prof.clone();
            }
        }
    }

    let found = with_uia(move |uia| unsafe {
        let root = uia
            .ElementFromHandle(HWND(hwnd as *mut _))
            .map_err(|e| e.to_string())?;
        let rect = root.CurrentBoundingRectangle().map_err(|e| e.to_string())?;
        let win_right = rect.right;
        let win_top = rect.top;

        let cond = uia
            .CreateTrueCondition()
            .map_err(|e| e.to_string())?;
        let arr = root
            .FindAll(TreeScope_Descendants, &cond)
            .map_err(|e| e.to_string())?;
        let total = arr.Length().unwrap_or(0).min(140) as usize;

        const SKIP: &[&str] = &[
            "minimize", "maximize", "restore", "close", "back", "forward", "reload",
            "home", "extensions", "chrome", "side panel", "bookmark this tab",
            "new tab", "tab search", "view site information", "share", "read aloud",
            "customize and control google chrome", "settings and more", "favorites",
            "downloads", "history", "copilot", "menu", "more", "google", "you",
            "profile", "account", "sign in", "incognito",
        ];

        for i in 0..total {
            let Ok(el) = arr.GetElement(i as i32) else {
                continue;
            };
            let Ok(ct) = el.CurrentControlType() else {
                continue;
            };
            if ct.0 != UIA_ButtonControlTypeId.0 {
                continue;
            }
            let Ok(r) = el.CurrentBoundingRectangle() else {
                continue;
            };
            // Toolbar profile button sits near the top-right corner of the browser window.
            if r.top < win_top || r.top > win_top + 140 || r.right < win_right - 220 {
                continue;
            }
            let name = el
                .CurrentName()
                .ok()
                .map(|s| s.to_string().trim().to_string())
                .unwrap_or_default();
            if name.is_empty() || name.len() > 36 {
                continue;
            }
            let lower = name.to_lowercase();
            if SKIP.iter().any(|k| lower == *k)
                || lower.starts_with("customize and control")
                || lower.starts_with("settings and more")
                || lower.contains("google apps")
                || lower.contains("control your music")
                || lower.contains("media")
                || lower.contains("send to your device")
                || lower.contains("pinned")
                || lower.contains("translate")
                || lower.contains("zoom")
                || lower.contains("install")
                || lower.contains("lens")
                || lower.contains("ai mode")
                || lower.contains("cast")
                || lower.contains("reading mode")
                || lower.contains("copy link")
                || lower.contains("manage")
                || lower.contains("settings")
                || lower.contains("bookmark")
                || lower.contains("side panel")
                || lower.contains("search")
                || lower.contains("history")
                || lower.contains("download")
                || lower.contains("close")
                || lower.contains("minimize")
                || lower.contains("maximize")
                || lower.contains("restore")
            {
                continue;
            }
            if r.right - r.left <= 64 && r.bottom - r.top <= 64 {
                return Ok(Some(name));
            }
        }
        Ok(None)
    })
    .ok()
    .flatten();

    if let Ok(mut g) = cache.lock() {
        g.insert(hwnd, (title_hash, found.clone()));
    }
    found
}

/// Invokes a named control semantically via UIA InvokePattern.
/// Returns the bounding center `(cx, cy)` if the caller wants to fall back to `click_at`.
pub fn invoke_by_name(hwnd: isize, target_name: String, control_type: String) -> Result<String, String> {
    with_uia(move |uia| unsafe {
        let root = uia
            .ElementFromHandle(HWND(hwnd as *mut _))
            .map_err(|e| format!("ElementFromHandle failed: {e}"))?;
        let condition = uia
            .CreateTrueCondition()
            .map_err(|e| format!("CreateTrueCondition failed: {e}"))?;
        let arr = root
            .FindAll(TreeScope_Descendants, &condition)
            .map_err(|e| format!("FindAll failed: {e}"))?;
        let total = arr.Length().unwrap_or(0).min(800) as usize;

        for i in 0..total {
            let Ok(el) = arr.GetElement(i as i32) else {
                continue;
            };
            let Ok(ct) = el.CurrentControlType() else {
                continue;
            };
            let Some(label) = control_type_label(ct.0) else {
                continue;
            };
            if label != control_type {
                continue;
            }
            let name = el
                .CurrentName()
                .map(|b| b.to_string().trim().to_string())
                .unwrap_or_default();
            if name != target_name {
                continue;
            }
            if let Ok(pat) = el.GetCurrentPattern(UIA_InvokePatternId) {
                if let Ok(inv) = pat.cast::<IUIAutomationInvokePattern>() {
                    inv.Invoke().map_err(|e| format!("Invoke failed: {e}"))?;
                    return Ok(format!("Invoked {control_type} '{target_name}' via UIA InvokePattern"));
                }
            }
            return Err(format!("Control '{target_name}' does not expose UIA InvokePattern."));
        }
        Err(format!("Could not find {control_type} '{target_name}' via UIA."))
    })
}

/// Sets text on a named Edit/Document control via UIA ValuePattern when supported.
#[allow(dead_code)]
pub fn set_value_by_name(hwnd: isize, target_name: String, value: String) -> Result<(), String> {
    with_uia(move |uia| unsafe {
        let root = uia
            .ElementFromHandle(HWND(hwnd as *mut _))
            .map_err(|e| format!("ElementFromHandle failed: {e}"))?;
        let condition = uia
            .CreateTrueCondition()
            .map_err(|e| format!("CreateTrueCondition failed: {e}"))?;
        let arr = root
            .FindAll(TreeScope_Descendants, &condition)
            .map_err(|e| format!("FindAll failed: {e}"))?;
        let total = arr.Length().unwrap_or(0).min(800) as usize;

        for i in 0..total {
            let Ok(el) = arr.GetElement(i as i32) else {
                continue;
            };
            let name = el
                .CurrentName()
                .map(|b| b.to_string().trim().to_string())
                .unwrap_or_default();
            if name != target_name {
                continue;
            }
            if let Ok(pat) = el.GetCurrentPattern(UIA_ValuePatternId) {
                if let Ok(vp) = pat.cast::<IUIAutomationValuePattern>() {
                    vp.SetValue(&BSTR::from(value.as_str()))
                        .map_err(|e| format!("ValuePattern.SetValue failed: {e}"))?;
                    return Ok(());
                }
            }
        }
        Err(format!("Could not set value on '{target_name}' via UIA."))
    })
}
