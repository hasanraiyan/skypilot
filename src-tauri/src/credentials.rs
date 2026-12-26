use std::ptr::null_mut;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Security::Credentials::{
    CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE,
    CRED_TYPE_GENERIC,
};

const TARGET_NAME: &str = "SkyPilot/GeminiLiveApiKey";

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Saves the Gemini Live API key in Windows Credential Manager (never plaintext disk or logs).
pub fn save_api_key(api_key: &str) -> Result<(), String> {
    let trimmed = api_key.trim();
    if trimmed.is_empty() {
        return Err("API key cannot be empty.".to_string());
    }
    let mut target = to_wide(TARGET_NAME);
    let mut user = to_wide("skypilot");
    let mut secret_bytes = trimmed.as_bytes().to_vec();

    let cred = CREDENTIALW {
        Flags: Default::default(),
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(target.as_mut_ptr()),
        Comment: PWSTR::null(),
        LastWritten: Default::default(),
        CredentialBlobSize: secret_bytes.len() as u32,
        CredentialBlob: secret_bytes.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        AttributeCount: 0,
        Attributes: null_mut(),
        TargetAlias: PWSTR::null(),
        UserName: PWSTR(user.as_mut_ptr()),
    };

    unsafe {
        CredWriteW(&cred, 0).map_err(|e| format!("Windows Credential Manager write failed: {e}"))?;
    }
    Ok(())
}

/// Reads the stored Gemini Live API key strictly inside Rust (never exposed over IPC or logs).
pub(crate) fn read_api_key() -> Option<String> {
    let target = to_wide(TARGET_NAME);
    unsafe {
        let mut pcred: *mut CREDENTIALW = null_mut();
        if CredReadW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, 0, &mut pcred).is_ok() {
            if pcred.is_null() {
                return None;
            }
            let cred = &*pcred;
            let bytes = std::slice::from_raw_parts(
                cred.CredentialBlob,
                cred.CredentialBlobSize as usize,
            );
            let secret = String::from_utf8(bytes.to_vec()).ok();
            CredFree(pcred as *const _);
            return secret;
        }
    }
    None
}

/// Returns whether a Gemini Live API key is stored (without exposing the secret to the frontend).
pub fn has_api_key() -> bool {
    let target = to_wide(TARGET_NAME);
    unsafe {
        let mut pcred: *mut CREDENTIALW = null_mut();
        if CredReadW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, 0, &mut pcred).is_ok() {
            if !pcred.is_null() {
                CredFree(pcred as *const _);
            }
            return true;
        }
    }
    false
}

/// Deletes the stored Gemini Live API key from Windows Credential Manager.
pub fn delete_api_key() -> Result<(), String> {
    let target = to_wide(TARGET_NAME);
    unsafe {
        CredDeleteW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, 0)
            .map_err(|e| format!("Credential delete failed: {e}"))?;
    }
    Ok(())
}

fn user_context_path() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(std::path::PathBuf::from(base).join("SkyPilot").join("user_context.txt"))
}

/// Reads optional local user preferences (name, preferred Chrome profile, tone, etc.).
/// Stored locally in `%LOCALAPPDATA%\SkyPilot\user_context.txt` (never secrets).
pub fn read_user_context() -> String {
    let Some(path) = user_context_path() else {
        return String::new();
    };
    std::fs::read_to_string(path)
        .map(|s| s.trim().chars().take(400).collect())
        .unwrap_or_default()
}

/// Saves optional local user preferences (capped at 400 chars).
pub fn save_user_context(text: &str) -> Result<String, String> {
    let Some(path) = user_context_path() else {
        return Err("LOCALAPPDATA not set.".to_string());
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let cleaned: String = text.trim().chars().take(400).collect();
    std::fs::write(&path, &cleaned).map_err(|e| format!("Could not save user context: {e}"))?;
    Ok(cleaned)
}

fn assistant_name_path() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(std::path::PathBuf::from(base).join("SkyPilot").join("assistant_name.txt"))
}

/// Reads the user-chosen assistant name (defaults to "SkyPilot").
pub fn read_assistant_name() -> String {
    let Some(path) = assistant_name_path() else {
        return "SkyPilot".to_string();
    };
    let name: String = std::fs::read_to_string(path)
        .map(|s| s.trim().chars().take(32).collect())
        .unwrap_or_default();
    if name.is_empty() {
        "SkyPilot".to_string()
    } else {
        name
    }
}

/// Saves the user-chosen assistant name locally (defaults to "SkyPilot" if blank).
pub fn save_assistant_name(name: &str) -> Result<String, String> {
    let Some(path) = assistant_name_path() else {
        return Err("LOCALAPPDATA not set.".to_string());
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let cleaned: String = name.trim().chars().take(32).collect();
    let final_name = if cleaned.is_empty() {
        "SkyPilot".to_string()
    } else {
        cleaned
    };
    std::fs::write(&path, &final_name).map_err(|e| format!("Could not save assistant name: {e}"))?;
    Ok(final_name)
}
