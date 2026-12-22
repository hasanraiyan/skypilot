use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use serde_json::{json, Value};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Per-session debug recorder writing everything to ONE folder:
///   %LOCALAPPDATA%\SkyPilot\sessions\<start_ms>\
///     events.jsonl   — chronological timeline of every prompt, tool(args+result),
///                      vision frame metadata, token usage, loop warnings, and AI speech
///     frames\*.jpg   — exact image bytes sent to Gemini Live
pub struct SessionRecorder {
    dir: Option<PathBuf>,
    frames_dir: Option<PathBuf>,
    seq: AtomicU64,
    frame_seq: AtomicU64,
}

impl SessionRecorder {
    pub fn start(session_label: &str) -> Self {
        let dir = sessions_root().map(|root| root.join(format!("{}_{}", now_ms(), sanitize(session_label))));
        let frames_dir = dir.as_ref().map(|d| d.join("frames"));
        if let Some(ref fdir) = frames_dir {
            let _ = fs::create_dir_all(fdir);
        }
        Self {
            dir,
            frames_dir,
            seq: AtomicU64::new(0),
            frame_seq: AtomicU64::new(0),
        }
    }

    #[cfg(test)]
    pub fn start_in(dir: PathBuf) -> Self {
        let frames_dir = dir.join("frames");
        let _ = fs::create_dir_all(&frames_dir);
        Self {
            dir: Some(dir),
            frames_dir: Some(frames_dir),
            seq: AtomicU64::new(0),
            frame_seq: AtomicU64::new(0),
        }
    }

    pub fn dir_display(&self) -> Option<String> {
        self.dir.as_ref().map(|d| d.display().to_string())
    }

    /// Appends one structured event line to `events.jsonl`.
    pub fn record_event(&self, kind: &str, data: Value) {
        let Some(ref dir) = self.dir else { return };
        let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let line = json!({
            "tsMs": now_ms(),
            "seq": seq,
            "kind": kind,
            "data": data,
        });
        let path = dir.join("events.jsonl");
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(file, "{line}");
        }
    }

    /// Saves exact image bytes sent to Gemini under `frames/` and logs a linked `vision.sent` event.
    pub fn record_frame(&self, tag: &str, mime: &str, b64: &str, mut meta: Value) {
        let ext = if mime.contains("png") { "png" } else { "jpg" };
        let fnum = self.frame_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let rel = format!("frames/{fnum:04}_{}.{}", sanitize(tag), ext);
        let mut bytes_len: usize = 0;
        let mut saved = false;

        if let Some(ref dir) = self.dir {
            if self.frames_dir.is_some() {
                if let Ok(raw) = B64.decode(b64) {
                    bytes_len = raw.len();
                    if fs::write(dir.join(&rel), &raw).is_ok() {
                        saved = true;
                    }
                }
            }
        }

        if let Some(obj) = meta.as_object_mut() {
            obj.insert("tag".to_string(), json!(tag));
            obj.insert("mime".to_string(), json!(mime));
            obj.insert("bytes".to_string(), json!(bytes_len));
            if saved {
                obj.insert("imageFile".to_string(), json!(rel));
            }
        }
        self.record_event("vision.sent", meta);
    }
}

fn sessions_root() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    let dir = PathBuf::from(base).join("SkyPilot").join("sessions");
    let _ = fs::create_dir_all(&dir);
    Some(dir)
}

fn sanitize(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .take(32)
        .collect()
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_events_and_frame_files() {
        let tmp = std::env::temp_dir().join(format!("skypilot_rec_test_{}", now_ms()));
        let rec = SessionRecorder::start_in(tmp.clone());
        rec.record_event("tool.call", json!({ "name": "hotkey", "args": { "keys": ["win"] } }));
        let fake_jpg = B64.encode(b"\xff\xd8\xff\xe0test");
        rec.record_frame("post_hotkey", "image/jpeg", &fake_jpg, json!({ "seq": 42 }));

        let events = fs::read_to_string(tmp.join("events.jsonl")).unwrap();
        assert!(events.contains("\"tool.call\""));
        assert!(events.contains("\"keys\":[\"win\"]"));
        assert!(events.contains("frames/0001_post_hotkey.jpg"));
        assert!(tmp.join("frames/0001_post_hotkey.jpg").exists());

        let _ = fs::remove_dir_all(tmp);
    }
}
