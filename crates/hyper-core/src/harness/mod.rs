mod claude;
mod opencode;
#[cfg(test)]
mod tests;

pub use claude::ClaudeCodeAdapter;
pub use opencode::OpenCodeAdapter;

use crate::namer::SessionRegistry;
use crate::radar::RadarSessionItem;
use crate::session_index::{SessionSearchQuery, UnifiedSessionItem};
use serde_json::Value;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub(crate) const MAX_EXTERNAL_FILES: usize = 60;
const HEAD_TAIL_BYTES: usize = 16 * 1024;
pub(crate) const MAX_OPENCODE_JSON_BYTES: usize = 64 * 1024;
pub(crate) const ACTIVE_MS: u64 = 45_000;

/// Adapter interface for external coding-agent harnesses (Claude Code, OpenCode, etc.).
pub trait HarnessAdapter: Send + Sync {
    fn id(&self) -> &'static str;

    fn scan_radar(
        &self,
        now_ms: u64,
        home_dir: Option<&Path>,
        registry: Option<&SessionRegistry>,
        budget: Duration,
    ) -> Vec<RadarSessionItem>;

    fn search_sessions(
        &self,
        req: &SessionSearchQuery,
        terms: &[String],
        now_ms: u64,
        home_dir: Option<&Path>,
        registry: Option<&SessionRegistry>,
    ) -> Vec<UnifiedSessionItem>;
}

pub fn default_external_adapters() -> Vec<Box<dyn HarnessAdapter>> {
    vec![
        Box::new(ClaudeCodeAdapter::default()),
        Box::new(OpenCodeAdapter::default()),
    ]
}

pub(crate) fn system_time_ms(st: SystemTime) -> u64 {
    st.duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub(crate) fn collect_recent_files(root: &Path, ext: &str, max_depth: usize, limit: usize) -> Vec<(PathBuf, u64)> {
    let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 0)];
    let mut files: Vec<(PathBuf, u64)> = Vec::new();
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_dir() {
                if depth < max_depth {
                    stack.push((path, depth + 1));
                }
            } else if meta.is_file()
                && path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case(ext))
            {
                let mtime_ms = meta.modified().map(system_time_ms).unwrap_or(0);
                files.push((path, mtime_ms));
            }
        }
    }
    files.sort_by_key(|b| std::cmp::Reverse(b.1));
    files.truncate(limit);
    files
}

pub(crate) fn read_head_and_tail_lines(path: &Path) -> Option<(Vec<String>, Vec<String>, u64)> {
    let meta = fs::metadata(path).ok()?;
    let len = meta.len();
    let mtime_ms = meta.modified().map(system_time_ms).unwrap_or(0);
    let mut file = File::open(path).ok()?;
    let mut head_buf = Vec::with_capacity((len as usize).min(HEAD_TAIL_BYTES));
    file.by_ref()
        .take(HEAD_TAIL_BYTES as u64)
        .read_to_end(&mut head_buf)
        .ok()?;
    let head_lines: Vec<String> = String::from_utf8_lossy(&head_buf)
        .lines()
        .map(str::to_string)
        .collect();

    let tail_lines = if len as usize <= HEAD_TAIL_BYTES {
        head_lines.clone()
    } else {
        let start = len.saturating_sub(HEAD_TAIL_BYTES as u64);
        file.seek(SeekFrom::Start(start)).ok()?;
        let mut tail_buf = Vec::with_capacity(HEAD_TAIL_BYTES);
        file.read_to_end(&mut tail_buf).ok()?;
        let s = String::from_utf8_lossy(&tail_buf);
        let mut lines: Vec<String> = s.lines().map(str::to_string).collect();
        if start > 0 && !lines.is_empty() {
            lines.remove(0);
        }
        lines
    };
    Some((head_lines, tail_lines, mtime_ms))
}

pub(crate) fn extract_text_from_value(val: &Value) -> String {
    match val {
        Value::String(s) => s.trim().to_string(),
        Value::Array(arr) => {
            let mut parts = Vec::new();
            for item in arr {
                if let Some(txt) = item.get("text").and_then(Value::as_str) {
                    if !txt.trim().is_empty() {
                        parts.push(txt.trim().to_string());
                    }
                } else if let Some(txt) = item.as_str() {
                    if !txt.trim().is_empty() {
                        parts.push(txt.trim().to_string());
                    }
                }
            }
            parts.join(" ")
        }
        Value::Object(map) => {
            if let Some(c) = map.get("content") {
                extract_text_from_value(c)
            } else if let Some(t) = map.get("text").and_then(Value::as_str) {
                t.trim().to_string()
            } else {
                String::new()
            }
        }
        _ => String::new(),
    }
}

pub(crate) fn workspace_basename(cwd: &str, home_dir: Option<&Path>) -> String {
    if cwd.trim().is_empty() {
        return String::new();
    }
    let p = Path::new(cwd);
    if home_dir.is_some_and(|h| p == h) {
        return String::new();
    }
    p.file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string()
}

pub(crate) fn matches_all_terms(haystack: &str, terms: &[String]) -> bool {
    if terms.is_empty() {
        return true;
    }
    let lower = haystack.to_lowercase();
    terms.iter().all(|t| lower.contains(t.as_str()))
}

pub(crate) fn normalize_epoch_ms(raw: u64) -> u64 {
    if raw > 0 && raw < 10_000_000_000 {
        raw.saturating_mul(1000)
    } else {
        raw
    }
}

