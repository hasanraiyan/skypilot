use serde_json::{json, Value};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const USER_MD_CAP_CHARS: usize = 800;
pub const MEMORY_MD_CAP_CHARS: usize = 1600;
pub const MEMORY_MD_CAP_LINES: usize = 60;
pub const FACT_MAX_BYTES: usize = 8 * 1024;
pub const EPISODE_MAX_BYTES: usize = 32 * 1024;
pub const READ_MAX_CHARS: usize = 2000;
pub const SEARCH_MAX_HITS: usize = 5;
pub const SEARCH_MAX_CHARS: usize = 1200;
pub const LIST_MAX_ENTRIES: usize = 50;
pub const EPISODE_RETENTION_DAYS: i64 = 30;
pub const RECENT_EPISODE_MAX_CHARS: usize = 300;

/// Virtual File System abstraction for SkyPilot's persistent filesystem memory.
/// Allows swapping storage backends (local Markdown, encrypted, SQLite, sync)
/// without modifying `agent.rs` or `tool_registry.rs`.
pub trait MemoryVfs {
    fn read(&self, rel: &str) -> Result<Value, String>;
    fn write(&self, rel: &str, content: &str) -> Result<Value, String>;
    fn update(&self, rel: &str, target: &str, replacement: &str) -> Result<Value, String>;
    fn delete(&self, rel: &str) -> Result<Value, String>;
    fn list(&self, prefix: Option<&str>) -> Result<Value, String>;
    fn search(&self, query: &str) -> Result<Value, String>;
}

pub struct LocalFsVfs {
    root: PathBuf,
}

impl LocalFsVfs {
    pub fn at(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn ensure_initialized(&self) -> Result<(), String> {
        fs::create_dir_all(self.root.join("facts"))
            .map_err(|e| format!("Failed to create memory/facts: {e}"))?;
        fs::create_dir_all(self.root.join("episodes"))
            .map_err(|e| format!("Failed to create memory/episodes: {e}"))?;

        let user_md = self.root.join("USER.md");
        if !user_md.exists() {
            // One-time seed from legacy user_context.txt (kept untouched).
            let legacy = self
                .root
                .parent()
                .map(|p| p.join("user_context.txt"))
                .and_then(|p| fs::read_to_string(p).ok())
                .unwrap_or_default();
            let seeded = truncate_chars(legacy.trim(), USER_MD_CAP_CHARS);
            let _ = fs::write(&user_md, seeded);
        }

        let memory_md = self.root.join("MEMORY.md");
        if !memory_md.exists() {
            let _ = fs::write(&memory_md, "");
        }
        let _ = prune_old_episodes_at(&self.root, current_epoch_days(), EPISODE_RETENTION_DAYS);
        Ok(())
    }

    /// Normalizes a virtual path (`USER.md`, `/memory/facts/apps.md`, etc.) and validates
    /// strict containment inside `self.root` and allowed prefixes.
    pub fn resolve_safe_path(&self, raw: &str) -> Result<(String, PathBuf), String> {
        let mut s = raw.trim().replace('\\', "/");
        if s.is_empty() || s.contains('\0') {
            return Err("Invalid empty or null memory path.".to_string());
        }
        if s.contains(':') {
            return Err("Drive letters and ':' are not allowed in memory paths.".to_string());
        }
        if let Some(stripped) = s.strip_prefix("/memory/") {
            s = stripped.to_string();
        } else if let Some(stripped) = s.strip_prefix("memory/") {
            s = stripped.to_string();
        } else if let Some(stripped) = s.strip_prefix('/') {
            s = stripped.to_string();
        }
        while let Some(stripped) = s.strip_prefix("./") {
            s = stripped.to_string();
        }
        if s.is_empty() || s.starts_with('/') {
            return Err("Invalid memory path.".to_string());
        }

        let rel_path = Path::new(&s);
        let mut parts: Vec<String> = Vec::new();
        for comp in rel_path.components() {
            match comp {
                Component::Normal(seg) => {
                    let text = seg.to_string_lossy().to_string();
                    if text.is_empty() || text == "." || text == ".." {
                        return Err("Path traversal is not allowed in memory paths.".to_string());
                    }
                    parts.push(text);
                }
                _ => return Err("Path traversal is not allowed in memory paths.".to_string()),
            }
        }

        let normalized = match parts.as_slice() {
            [file] if file.eq_ignore_ascii_case("USER.md") => "USER.md".to_string(),
            [file] if file.eq_ignore_ascii_case("MEMORY.md") => "MEMORY.md".to_string(),
            [dir, file] if dir.eq_ignore_ascii_case("facts") && is_safe_md_name(file) => {
                format!("facts/{file}")
            }
            [dir, file] if dir.eq_ignore_ascii_case("episodes") && is_episode_date_md(file) => {
                format!("episodes/{file}")
            }
            _ => {
                return Err(
                    "Path must be USER.md, MEMORY.md, facts/<topic>.md, or episodes/YYYY-MM-DD.md."
                        .to_string(),
                );
            }
        };

        let _ = self.ensure_initialized();
        let root_canon = fs::canonicalize(&self.root)
            .map_err(|e| format!("Could not resolve memory root: {e}"))?;
        let candidate = self.root.join(&normalized);
        let check = if candidate.exists() {
            fs::canonicalize(&candidate).map_err(|e| format!("Could not resolve path: {e}"))?
        } else {
            let parent = candidate
                .parent()
                .ok_or_else(|| "Invalid parent directory.".to_string())?;
            let parent_canon =
                fs::canonicalize(parent).map_err(|e| format!("Could not resolve parent: {e}"))?;
            parent_canon.join(
                candidate
                    .file_name()
                    .ok_or_else(|| "Invalid filename.".to_string())?,
            )
        };
        if !check.starts_with(&root_canon) {
            return Err("Refused to access path outside SkyPilot memory directory.".to_string());
        }
        Ok((normalized, candidate))
    }

    fn enforce_file_caps(normalized: &str, text: &str) -> String {
        if normalized == "USER.md" {
            truncate_chars(text, USER_MD_CAP_CHARS)
        } else if normalized == "MEMORY.md" {
            let lines: Vec<&str> = text.lines().take(MEMORY_MD_CAP_LINES).collect();
            truncate_chars(&lines.join("\n"), MEMORY_MD_CAP_CHARS)
        } else if normalized.starts_with("facts/") {
            truncate_bytes(text, FACT_MAX_BYTES)
        } else {
            truncate_bytes(text, EPISODE_MAX_BYTES)
        }
    }

    fn collect_md_files(&self) -> Vec<(String, PathBuf)> {
        let mut out = Vec::new();
        for name in ["USER.md", "MEMORY.md"] {
            let p = self.root.join(name);
            if p.is_file() {
                out.push((name.to_string(), p));
            }
        }
        for dir in ["facts", "episodes"] {
            let folder = self.root.join(dir);
            if let Ok(entries) = fs::read_dir(folder) {
                let mut items: Vec<(String, PathBuf)> = entries
                    .filter_map(|e| e.ok())
                    .filter_map(|e| {
                        let p = e.path();
                        if p.is_file() && p.extension().and_then(|x| x.to_str()) == Some("md") {
                            let fname = p.file_name()?.to_string_lossy().to_string();
                            Some((format!("{dir}/{fname}"), p))
                        } else {
                            None
                        }
                    })
                    .collect();
                items.sort_by(|a, b| a.0.cmp(&b.0));
                out.extend(items);
            }
        }
        out
    }
}

impl MemoryVfs for LocalFsVfs {
    fn read(&self, rel: &str) -> Result<Value, String> {
        let (norm, path) = self.resolve_safe_path(rel)?;
        if !path.is_file() {
            return Err(format!("Memory file not found: {norm}"));
        }
        let raw = fs::read_to_string(&path).map_err(|e| format!("Read failed: {e}"))?;
        let size_bytes = raw.len();
        let total_chars = raw.chars().count();
        let truncated = total_chars > READ_MAX_CHARS;
        let content = if truncated {
            truncate_chars(&raw, READ_MAX_CHARS)
        } else {
            raw
        };
        Ok(json!({
            "ok": true,
            "path": norm,
            "content": content,
            "truncated": truncated,
            "sizeBytes": size_bytes
        }))
    }

    fn write(&self, rel: &str, content: &str) -> Result<Value, String> {
        let (norm, path) = self.resolve_safe_path(rel)?;
        let (redacted, redacted_count) = redact_secrets(content);
        let bounded = Self::enforce_file_caps(&norm, &redacted);
        let truncated = bounded.len() < redacted.len();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("Create dir failed: {e}"))?;
        }
        fs::write(&path, &bounded).map_err(|e| format!("Write failed: {e}"))?;
        Ok(json!({
            "ok": true,
            "path": norm,
            "sizeBytes": bounded.len(),
            "redactedCount": redacted_count,
            "truncated": truncated
        }))
    }

    fn update(&self, rel: &str, target: &str, replacement: &str) -> Result<Value, String> {
        let (norm, path) = self.resolve_safe_path(rel)?;
        if target.is_empty() {
            return Err("update requires a non-empty 'target' string.".to_string());
        }
        if !path.is_file() {
            return Err(format!("Memory file not found: {norm}"));
        }
        let existing = fs::read_to_string(&path).map_err(|e| format!("Read failed: {e}"))?;
        let matches = existing.matches(target).count();
        if matches == 0 {
            return Err(format!("Target text not found in {norm}."));
        }
        if matches > 1 {
            return Err(format!(
                "Target text matched {matches} times in {norm}; provide more context for a unique edit."
            ));
        }
        let (clean_repl, redacted_count) = redact_secrets(replacement);
        let updated_raw = existing.replacen(target, &clean_repl, 1);
        let bounded = Self::enforce_file_caps(&norm, &updated_raw);
        let truncated = bounded.len() < updated_raw.len();
        fs::write(&path, &bounded).map_err(|e| format!("Write failed: {e}"))?;
        Ok(json!({
            "ok": true,
            "path": norm,
            "sizeBytes": bounded.len(),
            "redactedCount": redacted_count,
            "truncated": truncated
        }))
    }

    fn delete(&self, rel: &str) -> Result<Value, String> {
        let (norm, path) = self.resolve_safe_path(rel)?;
        if norm == "USER.md" || norm == "MEMORY.md" {
            // Core index files are cleared rather than removed.
            fs::write(&path, "").map_err(|e| format!("Clear failed: {e}"))?;
            return Ok(json!({ "ok": true, "path": norm, "cleared": true }));
        }
        if !path.is_file() {
            return Err(format!("Memory file not found: {norm}"));
        }
        fs::remove_file(&path).map_err(|e| format!("Delete failed: {e}"))?;
        Ok(json!({ "ok": true, "path": norm, "deleted": true }))
    }

    fn list(&self, prefix: Option<&str>) -> Result<Value, String> {
        let _ = self.ensure_initialized();
        let pref = prefix
            .map(|p| p.trim().trim_start_matches('/').replace('\\', "/").to_ascii_lowercase())
            .unwrap_or_default();
        let mut entries = Vec::new();
        for (rel, path) in self.collect_md_files() {
            if !pref.is_empty() && !rel.to_ascii_lowercase().starts_with(&pref) {
                continue;
            }
            let size_bytes = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            entries.push(json!({ "path": rel, "sizeBytes": size_bytes }));
            if entries.len() >= LIST_MAX_ENTRIES {
                break;
            }
        }
        Ok(json!({ "ok": true, "files": entries, "count": entries.len() }))
    }

    fn search(&self, query: &str) -> Result<Value, String> {
        let _ = self.ensure_initialized();
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return Err("search requires a non-empty 'query' string.".to_string());
        }
        let tokens: Vec<&str> = q.split_whitespace().collect();
        let mut scored: Vec<(usize, Value)> = Vec::new();
        for (rel, path) in self.collect_md_files() {
            let Ok(raw) = fs::read_to_string(&path) else {
                continue;
            };
            for (idx, line) in raw.lines().enumerate() {
                let ll = line.to_ascii_lowercase();
                let score = if ll.contains(&q) {
                    tokens.len() + 2
                } else {
                    tokens.iter().filter(|t| ll.contains(**t)).count()
                };
                if score > 0 {
                    let snippet = truncate_chars(line.trim(), 200);
                    scored.push((
                        score,
                        json!({
                            "path": rel,
                            "line": idx + 1,
                            "snippet": snippet
                        }),
                    ));
                }
            }
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0));
        let mut results = Vec::new();
        let mut used_chars = 0usize;
        for (_, hit) in scored.into_iter().take(SEARCH_MAX_HITS) {
            let len = hit.to_string().len();
            if used_chars + len > SEARCH_MAX_CHARS && !results.is_empty() {
                break;
            }
            used_chars += len;
            results.push(hit);
        }
        Ok(json!({ "ok": true, "query": query.trim(), "hits": results, "count": results.len() }))
    }
}

fn is_safe_md_name(file: &str) -> bool {
    if !file.to_ascii_lowercase().ends_with(".md") || file.len() <= 3 {
        return false;
    }
    let stem = &file[..file.len() - 3];
    stem.chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn is_episode_date_md(file: &str) -> bool {
    if file.len() != 13 || !file.ends_with(".md") {
        return false;
    }
    let b = file.as_bytes();
    b[0..4].iter().all(|c| c.is_ascii_digit())
        && b[4] == b'-'
        && b[5..7].iter().all(|c| c.is_ascii_digit())
        && b[7] == b'-'
        && b[8..10].iter().all(|c| c.is_ascii_digit())
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        s.chars().take(max_chars).collect()
    }
}

fn truncate_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

/// Replaces likely secrets/tokens with `[REDACTED_SECRET]` before writing to disk.
pub fn redact_secrets(text: &str) -> (String, usize) {
    let mut out = text.to_string();
    let mut count = 0usize;

    // 1. PEM private key blocks.
    loop {
        let upper = out.to_ascii_uppercase();
        if let Some(start) = upper.find("-----BEGIN ") {
            let end = upper[start..]
                .find("-----END ")
                .and_then(|rel| {
                    let after_end = start + rel;
                    upper[after_end..]
                        .find("-----")
                        .and_then(|d1| {
                            let rest = after_end + d1 + 5;
                            upper[rest..].find("-----").map(|d2| rest + d2 + 5)
                        })
                })
                .unwrap_or(out.len());
            out.replace_range(start..end, "[REDACTED_SECRET]");
            count += 1;
        } else {
            break;
        }
    }

    // 2. Assignment patterns (`password=...`, `api_key=...`, `token=...`, `secret=...`).
    let mut lines_out = Vec::new();
    for line in out.split('\n') {
        let mut new_line = line.to_string();
        for key in ["api_key=", "apikey=", "password=", "token=", "secret=", "api_key:", "password:"] {
            let mut search_from = 0usize;
            while search_from < new_line.len() {
                let lower_slice = new_line[search_from..].to_ascii_lowercase();
                let Some(rel_idx) = lower_slice.find(key) else {
                    break;
                };
                let val_start = search_from + rel_idx + key.len();
                let tail = &new_line[val_start..];
                let trimmed = tail.trim_start();
                if trimmed.is_empty() || trimmed.starts_with("[REDACTED_SECRET]") {
                    search_from = val_start;
                    continue;
                }
                let ws_len = tail.len() - trimmed.len();
                let val_end_rel = trimmed
                    .find(|c: char| c.is_whitespace() || c == ',' || c == ';')
                    .unwrap_or(trimmed.len());
                let abs_start = val_start + ws_len;
                let abs_end = abs_start + val_end_rel;
                if abs_start < abs_end && abs_end <= new_line.len() {
                    new_line.replace_range(abs_start..abs_end, "[REDACTED_SECRET]");
                    count += 1;
                    search_from = abs_start + "[REDACTED_SECRET]".len();
                } else {
                    search_from = val_start;
                }
            }
        }
        lines_out.push(new_line);
    }
    out = lines_out.join("\n");

    // 3. Token-based redaction: `AIza...`, `sk-...`, `Bearer <tok>`, JWT `eyJ...`.
    let mut result = String::with_capacity(out.len());
    let mut prev_word_lower = String::new();
    let mut i = 0;
    let bytes = out.as_bytes();
    while i < bytes.len() {
        let ch = out[i..].chars().next().unwrap();
        if ch.is_whitespace() || ch == '"' || ch == '\'' || ch == ',' || ch == ';' || ch == ')' || ch == '(' {
            result.push(ch);
            i += ch.len_utf8();
            continue;
        }
        let start = i;
        while i < bytes.len() {
            let c = out[i..].chars().next().unwrap();
            if c.is_whitespace() || c == '"' || c == '\'' || c == ',' || c == ';' || c == ')' || c == '(' {
                break;
            }
            i += c.len_utf8();
        }
        let tok = &out[start..i];
        let val_part = tok.rsplit_once('=').map(|(_, v)| v).unwrap_or(tok);
        let is_google_key = val_part.starts_with("AIza") && val_part.len() >= 16;
        let is_sk_key = val_part.starts_with("sk-") && val_part.len() >= 16;
        let is_jwt =
            val_part.starts_with("eyJ") && val_part.matches('.').count() >= 2 && val_part.len() >= 24;
        let is_bearer_val = prev_word_lower == "bearer" && tok.len() >= 12;

        if is_google_key || is_sk_key || is_jwt || is_bearer_val {
            if let Some((prefix, _)) = tok.rsplit_once('=') {
                if !is_bearer_val {
                    result.push_str(prefix);
                    result.push('=');
                }
            }
            result.push_str("[REDACTED_SECRET]");
            count += 1;
        } else {
            result.push_str(tok);
        }
        prev_word_lower = tok.to_ascii_lowercase();
    }

    (result, count)
}

pub fn memory_root() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(base).join("SkyPilot").join("memory"))
}

pub fn default_vfs() -> Result<LocalFsVfs, String> {
    let root = memory_root().ok_or_else(|| "LOCALAPPDATA not set.".to_string())?;
    let vfs = LocalFsVfs::at(root);
    vfs.ensure_initialized()?;
    Ok(vfs)
}

pub fn ensure_initialized() -> Result<PathBuf, String> {
    let vfs = default_vfs()?;
    Ok(vfs.root().to_path_buf())
}

fn current_epoch_days() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
        .div_euclid(86_400)
}

/// Howard Hinnant's inverse civil_from_days: converts `YYYY-MM-DD` to epoch days.
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64;
    let m = m as i64;
    let mp = if m > 2 { m - 3 } else { m + 9 } as u64;
    let doy = (153 * mp + 2) / 5 + d as u64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

fn parse_episode_filename_days(fname: &str) -> Option<i64> {
    if !is_episode_date_md(fname) {
        return None;
    }
    let y: i64 = fname[0..4].parse().ok()?;
    let m: u32 = fname[5..7].parse().ok()?;
    let d: u32 = fname[8..10].parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    Some(days_from_civil(y, m, d))
}

/// Deletes `episodes/YYYY-MM-DD.md` files strictly older than `keep_days`.
pub fn prune_old_episodes_at(root: &Path, today_days: i64, keep_days: i64) -> usize {
    let dir = root.join("episodes");
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0usize;
    for entry in entries.filter_map(|e| e.ok()) {
        let path = entry.path();
        let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if let Some(file_days) = parse_episode_filename_days(fname) {
            if today_days - file_days > keep_days && fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        }
    }
    removed
}

/// Clears all daily episode files inside `%LOCALAPPDATA%\SkyPilot\memory\episodes\`.
pub fn clear_all_episodes() -> Result<usize, String> {
    let vfs = default_vfs()?;
    let dir = vfs.root().join("episodes");
    let Ok(entries) = fs::read_dir(dir) else {
        return Ok(0);
    };
    let mut removed = 0usize;
    for entry in entries.filter_map(|e| e.ok()) {
        let path = entry.path();
        if path.is_file() && path.extension().and_then(|x| x.to_str()) == Some("md") {
            if fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        }
    }
    Ok(removed)
}

/// Reads the last 2–3 non-empty lines from the latest `episodes/YYYY-MM-DD.md` file (capped at `max_chars`).
pub fn load_recent_episode_hint_at(root: &Path, max_chars: usize) -> String {
    let dir = root.join("episodes");
    let Ok(entries) = fs::read_dir(dir) else {
        return String::new();
    };
    let mut files: Vec<(String, PathBuf)> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let p = e.path();
            let fname = p.file_name()?.to_str()?.to_string();
            if p.is_file() && is_episode_date_md(&fname) {
                Some((fname, p))
            } else {
                None
            }
        })
        .collect();
    files.sort_by(|a, b| b.0.cmp(&a.0));
    let Some((_, latest_path)) = files.first() else {
        return String::new();
    };
    let Ok(raw) = fs::read_to_string(latest_path) else {
        return String::new();
    };
    let non_empty: Vec<&str> = raw.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if non_empty.is_empty() {
        return String::new();
    }
    let start = non_empty.len().saturating_sub(3);
    truncate_chars(&non_empty[start..].join("\n"), max_chars)
}

/// Returns today's UTC date formatted as `YYYY-MM-DD`.
pub fn today_ymd() -> String {
    let days = current_epoch_days();
    // Howard Hinnant's civil_from_days algorithm.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

/// Loads always-in-prompt core memory (`USER.md` + `MEMORY.md`), strictly capped at 2,400 chars.
pub fn load_core_prompt() -> String {
    let Ok(vfs) = default_vfs() else {
        return String::new();
    };
    let user_raw = fs::read_to_string(vfs.root().join("USER.md")).unwrap_or_default();
    let mem_raw = fs::read_to_string(vfs.root().join("MEMORY.md")).unwrap_or_default();
    let user = truncate_chars(user_raw.trim(), USER_MD_CAP_CHARS);
    let mem = truncate_chars(
        &mem_raw
            .trim()
            .lines()
            .take(MEMORY_MD_CAP_LINES)
            .collect::<Vec<_>>()
            .join("\n"),
        MEMORY_MD_CAP_CHARS,
    );

    let mut sections = Vec::new();
    if !user.is_empty() {
        sections.push(format!("USER_PROFILE:\n{user}"));
    }
    if !mem.is_empty() {
        sections.push(format!("MEMORY_INDEX:\n{mem}"));
    }
    let recent_ep = load_recent_episode_hint_at(vfs.root(), RECENT_EPISODE_MAX_CHARS);
    if !recent_ep.is_empty() {
        sections.push(format!("RECENT_EPISODES:\n{recent_ep}"));
    }
    sections.join("\n\n")
}

/// Appends a compact timestamped line to today's `episodes/YYYY-MM-DD.md` (used on pre-compaction flush).
pub fn append_episode(line: &str) {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return;
    }
    let Ok(vfs) = default_vfs() else {
        return;
    };
    let rel = format!("episodes/{}.md", today_ymd());
    let Ok((_, path)) = vfs.resolve_safe_path(&rel) else {
        return;
    };
    let (redacted, _) = redact_secrets(trimmed);
    let existing = fs::read_to_string(&path).unwrap_or_default();
    let entry = format!("- {redacted}\n");
    let combined = format!("{existing}{entry}");
    let bounded = if combined.len() > EPISODE_MAX_BYTES {
        let drop_at = combined.len() - EPISODE_MAX_BYTES;
        let mut start = drop_at;
        while start < combined.len() && !combined.is_char_boundary(start) {
            start += 1;
        }
        combined[start..].to_string()
    } else {
        combined
    };
    let _ = fs::write(path, bounded);
}

/// Executes the unified `memory` tool against the default `LocalFsVfs`.
pub fn execute(args: &Value) -> Value {
    let vfs = match default_vfs() {
        Ok(v) => v,
        Err(e) => return json!({ "ok": false, "error": e }),
    };
    execute_with_vfs(&vfs, args)
}

pub fn execute_with_vfs(vfs: &dyn MemoryVfs, args: &Value) -> Value {
    let action = args
        .get("action")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let res = match action.as_str() {
        "read" => {
            let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            vfs.read(path)
        }
        "write" => {
            let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let content = args.get("content").and_then(|v| v.as_str()).unwrap_or("");
            vfs.write(path, content)
        }
        "update" => {
            let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let target = args.get("target").and_then(|v| v.as_str()).unwrap_or("");
            let replacement = args.get("replacement").and_then(|v| v.as_str()).unwrap_or("");
            vfs.update(path, target, replacement)
        }
        "delete" => {
            let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            vfs.delete(path)
        }
        "list" => {
            let prefix = args.get("path").and_then(|v| v.as_str());
            vfs.list(prefix)
        }
        "search" => {
            let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
            vfs.search(query)
        }
        other => Err(format!(
            "Invalid memory action '{other}' (use read|write|update|delete|list|search)."
        )),
    };
    match res {
        Ok(val) => val,
        Err(e) => json!({ "ok": false, "error": e }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_vfs(tag: &str) -> LocalFsVfs {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("skypilot_mem_test_{tag}_{nanos}"));
        let vfs = LocalFsVfs::at(dir);
        vfs.ensure_initialized().unwrap();
        vfs
    }

    #[test]
    fn vfs_crud_list_and_search() {
        let vfs = temp_vfs("crud");
        let w = vfs.write("/memory/facts/apps.md", "Prefers Chrome profile Raiyan\nEditor: VS Code").unwrap();
        assert_eq!(w["ok"], true);
        assert_eq!(w["path"], "facts/apps.md");

        let r = vfs.read("facts/apps.md").unwrap();
        assert!(r["content"].as_str().unwrap().contains("Raiyan"));

        let u = vfs.update("facts/apps.md", "VS Code", "Cursor").unwrap();
        assert_eq!(u["ok"], true);
        assert!(vfs.read("facts/apps.md").unwrap()["content"].as_str().unwrap().contains("Cursor"));

        let l = vfs.list(Some("facts/")).unwrap();
        assert_eq!(l["count"], 1);

        let s = vfs.search("Cursor").unwrap();
        assert_eq!(s["count"], 1);
        assert_eq!(s["hits"][0]["path"], "facts/apps.md");

        let d = vfs.delete("facts/apps.md").unwrap();
        assert_eq!(d["deleted"], true);
        assert!(vfs.read("facts/apps.md").is_err());

        // Deleting USER.md clears instead of removing file.
        vfs.write("USER.md", "Name: Raiyan").unwrap();
        let du = vfs.delete("USER.md").unwrap();
        assert_eq!(du["cleared"], true);
        assert_eq!(vfs.read("USER.md").unwrap()["content"], "");

        let _ = fs::remove_dir_all(vfs.root());
    }

    #[test]
    fn rejects_path_traversal_and_invalid_extensions() {
        let vfs = temp_vfs("traversal");
        assert!(vfs.resolve_safe_path("../USER.md").is_err());
        assert!(vfs.resolve_safe_path("/memory/../secret.md").is_err());
        assert!(vfs.resolve_safe_path("C:\\Windows\\system32\\cmd.exe").is_err());
        assert!(vfs.resolve_safe_path("facts/malware.exe").is_err());
        assert!(vfs.resolve_safe_path("other/note.md").is_err());
        assert!(vfs.resolve_safe_path("episodes/not-a-date.md").is_err());
        assert!(vfs.resolve_safe_path("episodes/2026-12-26.md").is_ok());
        assert!(vfs.resolve_safe_path("/memory/USER.md").is_ok());
        let _ = fs::remove_dir_all(vfs.root());
    }

    #[test]
    fn redacts_secrets_on_write_and_update() {
        let (redacted, n) = redact_secrets(
            "google=AIzaSyDummySecretKeyValue12345 openai=sk-proj1234567890abcdef password=mySuperSecret123 token=secondSecret456 Bearer abcdefghijklmnop",
        );
        assert!(n >= 5, "expected >=5 redactions, got {n}: {redacted}");
        assert!(!redacted.contains("AIzaSy"));
        assert!(!redacted.contains("sk-proj"));
        assert!(!redacted.contains("mySuperSecret123"));
        assert!(!redacted.contains("secondSecret456"));
        assert!(!redacted.contains("abcdefghijklmnop"));
        assert!(redacted.contains("[REDACTED_SECRET]"));
    }

    #[test]
    fn enforces_core_prompt_char_caps() {
        let vfs = temp_vfs("caps");
        let long_user = "u".repeat(1500);
        let long_mem = "line\n".repeat(120);
        vfs.write("USER.md", &long_user).unwrap();
        vfs.write("MEMORY.md", &long_mem).unwrap();
        assert_eq!(vfs.read("USER.md").unwrap()["content"].as_str().unwrap().chars().count(), USER_MD_CAP_CHARS);
        let mem_read = vfs.read("MEMORY.md").unwrap()["content"].as_str().unwrap().to_string();
        assert!(mem_read.lines().count() <= MEMORY_MD_CAP_LINES);
        assert!(mem_read.chars().count() <= MEMORY_MD_CAP_CHARS);
        let _ = fs::remove_dir_all(vfs.root());
    }

    #[test]
    fn loads_recent_episode_hint_and_prunes_old_episodes() {
        let vfs = temp_vfs("episodes");
        let ep_dir = vfs.root().join("episodes");
        fs::write(ep_dir.join("2026-10-01.md"), "- old task\n").unwrap();
        fs::write(ep_dir.join("2026-12-25.md"), "- prev day\n").unwrap();
        fs::write(
            ep_dir.join("2026-12-26.md"),
            "- task 1\n- task 2\n- task 3\n- task 4\n",
        )
        .unwrap();

        let hint = load_recent_episode_hint_at(vfs.root(), RECENT_EPISODE_MAX_CHARS);
        assert!(!hint.contains("task 1"));
        assert!(hint.contains("task 2"));
        assert!(hint.contains("task 4"));
        assert!(hint.chars().count() <= RECENT_EPISODE_MAX_CHARS);

        let today = days_from_civil(2026, 12, 26);
        let pruned = prune_old_episodes_at(vfs.root(), today, EPISODE_RETENTION_DAYS);
        assert_eq!(pruned, 1);
        assert!(!ep_dir.join("2026-10-01.md").exists());
        assert!(ep_dir.join("2026-12-25.md").exists());
        assert!(ep_dir.join("2026-12-26.md").exists());

        let _ = fs::remove_dir_all(vfs.root());
    }
}
