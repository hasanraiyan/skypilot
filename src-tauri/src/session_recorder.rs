use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use serde::Serialize;
use serde_json::{json, Value};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSummary {
    pub id: String,
    pub dir: String,
    pub started_ms: u64,
    pub has_video: bool,
    pub video_path: Option<String>,
    pub frame_count: usize,
    pub event_count: usize,
}

/// Per-session debug recorder writing everything to ONE folder:
///   %LOCALAPPDATA%\SkyPilot\sessions\<start_ms>\
///     events.jsonl   — chronological timeline of every prompt, tool(args+result),
///                      vision frame metadata, token usage, loop warnings, and AI speech
///     frames\*.jpg   — exact image bytes sent to Gemini Live
///     session.mp4    — smooth live desktop recording (when ffmpeg is installed)
pub struct SessionRecorder {
    dir: Option<PathBuf>,
    frames_dir: Option<PathBuf>,
    seq: AtomicU64,
    frame_seq: AtomicU64,
    video_child: Mutex<Option<Child>>,
}

const MAX_SAVED_SESSIONS: usize = 25;

fn video_flag_path() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(base).join("SkyPilot").join("record_video.enabled"))
}

pub fn is_video_recording_enabled() -> bool {
    video_flag_path().map(|p| p.is_file()).unwrap_or(false)
}

pub fn set_video_recording_enabled(enabled: bool) -> Result<bool, String> {
    let Some(path) = video_flag_path() else {
        return Err("LOCALAPPDATA not set.".to_string());
    };
    if enabled {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        fs::write(&path, "1").map_err(|e| e.to_string())?;
    } else if path.exists() {
        let _ = fs::remove_file(&path);
    }
    Ok(enabled)
}

fn prune_old_sessions(keep: usize) {
    let Some(root) = sessions_root() else { return };
    let Ok(entries) = fs::read_dir(&root) else { return };
    let mut dirs: Vec<(u64, PathBuf)> = entries
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let ts = name.split('_').next().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
            (ts, e.path())
        })
        .collect();
    if dirs.len() <= keep {
        return;
    }
    dirs.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, path) in dirs.into_iter().skip(keep) {
        let _ = fs::remove_dir_all(path);
    }
}

impl SessionRecorder {
    pub fn start(session_label: &str) -> Self {
        prune_old_sessions(MAX_SAVED_SESSIONS);
        let dir = sessions_root().map(|root| root.join(format!("{}_{}", now_ms(), sanitize(session_label))));
        let frames_dir = dir.as_ref().map(|d| d.join("frames"));
        if let Some(ref fdir) = frames_dir {
            let _ = fs::create_dir_all(fdir);
        }
        let rec = Self {
            dir,
            frames_dir,
            seq: AtomicU64::new(0),
            frame_seq: AtomicU64::new(0),
            video_child: Mutex::new(None),
        };
        // Opt-in desktop video recording (default OFF to avoid silently capturing unmasked passwords).
        if is_video_recording_enabled() {
            rec.start_video();
        }
        rec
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
            video_child: Mutex::new(None),
        }
    }

    fn start_video(&self) {
        let Some(ref dir) = self.dir else { return };
        let Some(ffmpeg) = find_ffmpeg() else {
            self.record_event("video.skipped", json!({ "reason": "ffmpeg not found" }));
            return;
        };
        let out_path = dir.join("session.mp4");
        let mut cmd = Command::new(&ffmpeg);
        cmd.args([
            "-y",
            "-loglevel", "error",
            "-f", "gdigrab",
            "-framerate", "15",
            "-draw_mouse", "1",
            "-i", "desktop",
            "-vf", "scale=1280:-2",
            "-c:v", "libx264",
            "-preset", "ultrafast",
            "-crf", "28",
            "-pix_fmt", "yuv420p",
            "-movflags", "+faststart",
        ])
        .arg(&out_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        match cmd.spawn() {
            Ok(child) => {
                if let Ok(mut g) = self.video_child.lock() {
                    *g = Some(child);
                }
                self.record_event("video.start", json!({ "file": "session.mp4", "fps": 15 }));
            }
            Err(e) => {
                self.record_event("video.error", json!({ "error": e.to_string() }));
            }
        }
    }

    pub fn stop_video(&self) {
        let child_opt = self.video_child.lock().ok().and_then(|mut g| g.take());
        let Some(mut child) = child_opt else { return };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(b"q\n");
            let _ = stdin.flush();
        }
        // Give ffmpeg up to ~2.5s to flush MP4 moov atom cleanly.
        for _ in 0..25 {
            match child.try_wait() {
                Ok(Some(_)) => {
                    self.record_event("video.stop", json!({ "file": "session.mp4" }));
                    return;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(100)),
                Err(_) => break,
            }
        }
        let _ = child.kill();
        let _ = child.wait();
        self.record_event("video.stop", json!({ "file": "session.mp4", "forced": true }));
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

impl Drop for SessionRecorder {
    fn drop(&mut self) {
        self.stop_video();
    }
}

pub fn sessions_root_path() -> Option<PathBuf> {
    sessions_root()
}

pub fn list_sessions(limit: usize) -> Vec<SessionSummary> {
    let Some(root) = sessions_root() else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let id = entry.file_name().to_string_lossy().to_string();
        let started_ms = id
            .split('_')
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        let video = path.join("session.mp4");
        let has_video = video.is_file();
        let frame_count = fs::read_dir(path.join("frames"))
            .map(|rd| rd.flatten().count())
            .unwrap_or(0);
        let event_count = fs::read_to_string(path.join("events.jsonl"))
            .map(|s| s.lines().count())
            .unwrap_or(0);
        items.push(SessionSummary {
            id,
            dir: path.display().to_string(),
            started_ms,
            has_video,
            video_path: has_video.then(|| video.display().to_string()),
            frame_count,
            event_count,
        });
    }
    items.sort_by(|a, b| b.started_ms.cmp(&a.started_ms));
    items.truncate(limit);
    items
}

fn find_ffmpeg() -> Option<PathBuf> {
    let mut probe = Command::new("ffmpeg");
    probe
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        probe.creation_flags(CREATE_NO_WINDOW);
    }
    if let Ok(status) = probe.status() {
        if status.success() {
            return Some(PathBuf::from("ffmpeg"));
        }
    }
    // Check common WinGet Gyan.FFmpeg install location (useful before PATH refreshes).
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let pkg_root = PathBuf::from(local).join("Microsoft").join("WinGet").join("Packages");
        if let Ok(entries) = fs::read_dir(&pkg_root) {
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if name.starts_with("Gyan.FFmpeg") {
                    if let Ok(subs) = fs::read_dir(e.path()) {
                        for sub in subs.flatten() {
                            let cand = sub.path().join("bin").join("ffmpeg.exe");
                            if cand.is_file() {
                                return Some(cand);
                            }
                        }
                    }
                }
            }
        }
    }
    None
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
