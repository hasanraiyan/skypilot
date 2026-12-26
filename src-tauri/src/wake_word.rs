use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const DEFAULT_WAKE_PHRASE: &str = "Friday";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WakeWordConfig {
    pub enabled: bool,
    pub phrase: String,
}

impl Default for WakeWordConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            phrase: DEFAULT_WAKE_PHRASE.to_string(),
        }
    }
}

/// Sanitizes a wake phrase to ASCII alphanumeric characters and single spaces.
/// Falls back to `"Friday"` when empty after sanitization.
pub fn sanitize_wake_phrase(raw: &str) -> String {
    let mut cleaned = String::new();
    let mut prev_space = true;
    for c in raw.chars() {
        if c.is_ascii_alphanumeric() {
            cleaned.push(c);
            prev_space = false;
        } else if c.is_whitespace() && !prev_space {
            cleaned.push(' ');
            prev_space = true;
        }
        if cleaned.len() >= 24 {
            break;
        }
    }
    let out = cleaned.trim().to_string();
    if out.is_empty() {
        DEFAULT_WAKE_PHRASE.to_string()
    } else {
        out
    }
}

fn config_path() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(base).join("SkyPilot").join("wake_word.json"))
}

pub fn load_config() -> WakeWordConfig {
    let Some(path) = config_path() else {
        return WakeWordConfig::default();
    };
    let Ok(raw) = std::fs::read_to_string(path) else {
        return WakeWordConfig::default();
    };
    match serde_json::from_str::<WakeWordConfig>(&raw) {
        Ok(mut cfg) => {
            cfg.phrase = sanitize_wake_phrase(&cfg.phrase);
            cfg
        }
        Err(_) => WakeWordConfig::default(),
    }
}

pub fn save_config(enabled: bool, phrase: &str) -> Result<WakeWordConfig, String> {
    let Some(path) = config_path() else {
        return Err("LOCALAPPDATA not set.".to_string());
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let cfg = WakeWordConfig {
        enabled,
        phrase: sanitize_wake_phrase(phrase),
    };
    let json = serde_json::to_string_pretty(&cfg).map_err(|e| e.to_string())?;
    std::fs::write(&path, json).map_err(|e| format!("Could not save wake word config: {e}"))?;
    Ok(cfg)
}

fn build_sapi_script(safe_phrase: &str) -> String {
    let lower = safe_phrase.to_ascii_lowercase();
    format!(
        "try {{ \
           Add-Type -AssemblyName System.Speech; \
           $e = New-Object System.Speech.Recognition.SpeechRecognitionEngine; \
           $c = New-Object System.Speech.Recognition.Choices; \
           $c.Add(@('{lower}','hey {lower}','ok {lower}','hi {lower}')); \
           $gb = New-Object System.Speech.Recognition.GrammarBuilder; \
           $gb.Append($c); \
           $e.LoadGrammar((New-Object System.Speech.Recognition.Grammar($gb))); \
           $e.SetInputToDefaultAudioDevice(); \
           while ($true) {{ \
             $r = $e.Recognize(); \
             if ($r -and $r.Confidence -ge 0.45) {{ \
               [Console]::WriteLine('WAKE'); \
               [Console]::Out.Flush() \
             }} \
           }} \
         }} catch {{ exit 1 }}"
    )
}

/// Hidden local wake-word listener backed by Windows built-in SAPI (`System.Speech`).
/// Zero extra binaries, zero console flash (`CREATE_NO_WINDOW`), cleanly stopped on Drop.
pub struct WakeWordListener {
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
}

impl WakeWordListener {
    pub fn start(phrase: String, on_wake_tx: mpsc::UnboundedSender<()>) -> Self {
        let safe = sanitize_wake_phrase(&phrase);
        let stop = Arc::new(AtomicBool::new(false));
        let child_slot: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));

        let stop_bg = Arc::clone(&stop);
        let child_bg = Arc::clone(&child_slot);
        let script = build_sapi_script(&safe);

        std::thread::spawn(move || {
            let Ok(mut child) = Command::new("powershell.exe")
                .args(["-NoProfile", "-NonInteractive", "-Command", &script])
                .creation_flags(CREATE_NO_WINDOW)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
            else {
                return;
            };

            let stdout = child.stdout.take();
            if let Ok(mut g) = child_bg.lock() {
                if stop_bg.load(Ordering::SeqCst) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return;
                }
                *g = Some(child);
            }

            if let Some(out) = stdout {
                let reader = BufReader::new(out);
                for line in reader.lines() {
                    if stop_bg.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(text) = line else { break };
                    if text.trim() == "WAKE" {
                        let _ = on_wake_tx.send(());
                    }
                }
            }

            if let Ok(mut g) = child_bg.lock() {
                if let Some(mut c) = g.take() {
                    let _ = c.kill();
                    let _ = c.wait();
                }
            }
        });

        Self {
            stop,
            child: child_slot,
        }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Ok(mut g) = self.child.lock() {
            if let Some(mut c) = g.take() {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
    }
}

impl Drop for WakeWordListener {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_wake_phrase_cleans_and_falls_back() {
        assert_eq!(sanitize_wake_phrase("  Hey   Friday! "), "Hey Friday");
        assert_eq!(sanitize_wake_phrase("Friday'; rm -rf /"), "Friday rm rf");
        assert_eq!(sanitize_wake_phrase("!!!   "), "Friday");
        assert_eq!(sanitize_wake_phrase(""), "Friday");
        assert_eq!(sanitize_wake_phrase("Jarvis 2"), "Jarvis 2");
    }

    #[test]
    fn config_json_round_trip_and_default() {
        let def = WakeWordConfig::default();
        assert!(def.enabled);
        assert_eq!(def.phrase, "Friday");

        let json = serde_json::to_string(&WakeWordConfig {
            enabled: false,
            phrase: "Nova".to_string(),
        })
        .unwrap();
        let parsed: WakeWordConfig = serde_json::from_str(&json).unwrap();
        assert!(!parsed.enabled);
        assert_eq!(parsed.phrase, "Nova");
    }
}
