use crate::namer::{resolve_session_identity, SessionRegistry};
use crate::radar::{apply_identity_labels, RadarSessionItem, SessionLiveState};
use crate::session_index::{SessionSearchQuery, UnifiedSessionItem};
use serde_json::Value;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_EXTERNAL_FILES: usize = 60;
const HEAD_TAIL_BYTES: usize = 16 * 1024;
const MAX_OPENCODE_JSON_BYTES: usize = 64 * 1024;
const ACTIVE_MS: u64 = 45_000;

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

fn system_time_ms(st: SystemTime) -> u64 {
    st.duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn collect_recent_files(root: &Path, ext: &str, max_depth: usize, limit: usize) -> Vec<(PathBuf, u64)> {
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

fn read_head_and_tail_lines(path: &Path) -> Option<(Vec<String>, Vec<String>, u64)> {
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

fn extract_text_from_value(val: &Value) -> String {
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

fn workspace_basename(cwd: &str, home_dir: Option<&Path>) -> String {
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

fn matches_all_terms(haystack: &str, terms: &[String]) -> bool {
    if terms.is_empty() {
        return true;
    }
    let lower = haystack.to_lowercase();
    terms.iter().all(|t| lower.contains(t.as_str()))
}

fn normalize_epoch_ms(raw: u64) -> u64 {
    if raw > 0 && raw < 10_000_000_000 {
        raw.saturating_mul(1000)
    } else {
        raw
    }
}

#[derive(Default)]
pub struct ClaudeCodeAdapter {
    root_override: Option<PathBuf>,
}

impl ClaudeCodeAdapter {
    pub fn with_root(root: PathBuf) -> Self {
        Self {
            root_override: Some(root),
        }
    }

    fn resolve_root(&self, home_dir: Option<&Path>) -> Option<PathBuf> {
        if let Some(root) = &self.root_override {
            return Some(root.clone());
        }
        home_dir.map(|h| h.join(".claude").join("projects"))
    }

    fn parse_session_file(
        path: &Path,
        now_ms: u64,
        home_dir: Option<&Path>,
        registry: Option<&SessionRegistry>,
    ) -> Option<(RadarSessionItem, String)> {
        let (head_lines, tail_lines, mtime_ms) = read_head_and_tail_lines(path)?;
        let fallback_id = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("claude-session")
            .to_string();

        let mut session_id: Option<String> = None;
        let mut cwd: Option<String> = None;
        let mut title: Option<String> = None;
        let mut created_ms: u64 = 0;

        for line in &head_lines {
            let Ok(v) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if session_id.is_none() {
                session_id = v
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from);
            }
            if cwd.is_none() {
                cwd = v
                    .get("cwd")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from);
            }
            if created_ms == 0 {
                if let Some(ts_str) = v.get("timestamp").and_then(Value::as_str) {
                    if let Some(ms) = crate::transcript::parse_iso8601_epoch_ms(ts_str) {
                        created_ms = ms.max(0) as u64;
                    }
                }
            }
            let kind = v.get("type").and_then(Value::as_str).unwrap_or("");
            let role = v
                .get("message")
                .and_then(|m| m.get("role"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if title.is_none() && (kind == "user" || role == "user") {
                let txt = v
                    .get("message")
                    .map(extract_text_from_value)
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| extract_text_from_value(&v));
                if !txt.is_empty() {
                    title = Some(txt.chars().take(64).collect());
                }
            }
        }

        let mut last_snippet = String::new();
        let mut tail_val: Option<Value> = None;
        for line in tail_lines.iter().rev() {
            if let Ok(v) = serde_json::from_str::<Value>(line) {
                if cwd.is_none() {
                    cwd = v
                        .get("cwd")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(String::from);
                }
                if tail_val.is_none() {
                    tail_val = Some(v.clone());
                }
                if last_snippet.is_empty() {
                    let txt = v
                        .get("message")
                        .map(extract_text_from_value)
                        .unwrap_or_else(|| extract_text_from_value(&v));
                    if !txt.is_empty() {
                        last_snippet = txt.chars().take(160).collect();
                    }
                }
                if tail_val.is_some() && !last_snippet.is_empty() && cwd.is_some() {
                    break;
                }
            }
        }

        let id = session_id.unwrap_or(fallback_id);
        let cwd_str = cwd.unwrap_or_default();
        let ws_basename = workspace_basename(&cwd_str, home_dir);
        let ws_vec = if cwd_str.is_empty() {
            Vec::new()
        } else {
            vec![cwd_str]
        };
        let display_title = title.unwrap_or_else(|| format!("Claude #{}", &id[..id.len().min(8)]));
        let identity =
            resolve_session_identity(registry, &ws_vec, &display_title, "", home_dir);
        let (group, code) = apply_identity_labels(&identity, &ws_basename);

        let age_ms = now_ms.saturating_sub(mtime_ms);
        let (live_state, reason) = if age_ms <= ACTIVE_MS {
            let tail_str = tail_val
                .as_ref()
                .map(|v| v.to_string().to_ascii_lowercase())
                .unwrap_or_default();
            if tail_str.contains("permission_request")
                || tail_str.contains("ask_user")
                || tail_str.contains("\"waiting\"")
            {
                (SessionLiveState::Waiting, "approval_gate")
            } else if tail_val
                .as_ref()
                .and_then(|v| v.get("type").and_then(Value::as_str))
                .is_some_and(|t| matches!(t, "user" | "tool_result" | "progress"))
                || tail_str.contains("\"tool_use\"")
                || tail_str.contains("\"stop_reason\":null")
            {
                (SessionLiveState::Running, "active")
            } else {
                (SessionLiveState::Idle, "recent")
            }
        } else {
            (SessionLiveState::Idle, "recent")
        };

        let item = RadarSessionItem {
            id,
            client: "claude".to_string(),
            title: display_title,
            group,
            code,
            workspace: ws_basename,
            live_state,
            state_reason: reason.to_string(),
            created_at_ms: if created_ms > 0 { created_ms } else { mtime_ms },
            updated_at_ms: mtime_ms.max(created_ms),
            open_url: None,
        };
        Some((item, last_snippet))
    }
}

impl HarnessAdapter for ClaudeCodeAdapter {
    fn id(&self) -> &'static str {
        "claude"
    }

    fn scan_radar(
        &self,
        now_ms: u64,
        home_dir: Option<&Path>,
        registry: Option<&SessionRegistry>,
        budget: Duration,
    ) -> Vec<RadarSessionItem> {
        let Some(root) = self.resolve_root(home_dir).filter(|p| p.is_dir()) else {
            return Vec::new();
        };
        let t0 = Instant::now();
        let files = collect_recent_files(&root, "jsonl", 2, MAX_EXTERNAL_FILES);
        let mut out = Vec::new();
        for (path, _) in files {
            if t0.elapsed() >= budget {
                break;
            }
            if let Some((item, _)) = Self::parse_session_file(&path, now_ms, home_dir, registry) {
                out.push(item);
            }
        }
        out
    }

    fn search_sessions(
        &self,
        _req: &SessionSearchQuery,
        terms: &[String],
        now_ms: u64,
        home_dir: Option<&Path>,
        registry: Option<&SessionRegistry>,
    ) -> Vec<UnifiedSessionItem> {
        let Some(root) = self.resolve_root(home_dir).filter(|p| p.is_dir()) else {
            return Vec::new();
        };
        let files = collect_recent_files(&root, "jsonl", 2, MAX_EXTERNAL_FILES);
        let mut out = Vec::new();
        for (path, _) in files {
            let Some((item, snippet)) = Self::parse_session_file(&path, now_ms, home_dir, registry)
            else {
                continue;
            };
            let haystack = format!(
                "{} {} {} {} {} {}",
                item.title, snippet, item.workspace, item.group, item.code, item.id
            );
            if !matches_all_terms(&haystack, terms) {
                continue;
            }
            out.push(UnifiedSessionItem {
                id: item.id,
                client: item.client,
                title: item.title,
                snippet,
                workspace: item.workspace,
                group: item.group,
                code: item.code,
                tag: None,
                created_at_ms: item.created_at_ms,
                updated_at_ms: item.updated_at_ms,
                active: item.live_state.is_active_work(),
                live_state: item.live_state,
                open_url: item.open_url,
            });
        }
        out
    }
}

#[derive(Default)]
pub struct OpenCodeAdapter {
    root_override: Option<PathBuf>,
}

impl OpenCodeAdapter {
    pub fn with_root(root: PathBuf) -> Self {
        Self {
            root_override: Some(root),
        }
    }

    fn resolve_root(&self, home_dir: Option<&Path>) -> Option<PathBuf> {
        if let Some(root) = &self.root_override {
            return Some(root.clone());
        }
        let real_home = dirs::home_dir();
        if home_dir == real_home.as_deref() {
            if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
                let t = xdg.trim();
                if !t.is_empty() {
                    let candidate = PathBuf::from(t)
                        .join("opencode")
                        .join("storage")
                        .join("session");
                    if candidate.is_dir() {
                        return Some(candidate);
                    }
                }
            }
        }
        home_dir.map(|h| {
            h.join(".local")
                .join("share")
                .join("opencode")
                .join("storage")
                .join("session")
        })
    }

    fn parse_session_file(
        path: &Path,
        now_ms: u64,
        home_dir: Option<&Path>,
        registry: Option<&SessionRegistry>,
    ) -> Option<(RadarSessionItem, String)> {
        let meta = fs::metadata(path).ok()?;
        let mtime_ms = meta.modified().map(system_time_ms).unwrap_or(0);
        let mut file = File::open(path).ok()?;
        let mut buf = Vec::with_capacity((meta.len() as usize).min(MAX_OPENCODE_JSON_BYTES));
        file.by_ref()
            .take(MAX_OPENCODE_JSON_BYTES as u64)
            .read_to_end(&mut buf)
            .ok()?;
        let v: Value = serde_json::from_slice(&buf).ok()?;
        let id = v
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| {
                path.file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("opencode-session")
                    .to_string()
            });
        let raw_title = v
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| format!("OpenCode #{}", &id[..id.len().min(8)]));
        let cwd = v
            .get("directory")
            .or_else(|| v.get("cwd"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let created_raw = v
            .get("time")
            .and_then(|t| t.get("created"))
            .or_else(|| v.get("createdAt"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let updated_raw = v
            .get("time")
            .and_then(|t| t.get("updated"))
            .or_else(|| v.get("updatedAt"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let created_ms = normalize_epoch_ms(created_raw);
        let updated_ms = normalize_epoch_ms(updated_raw).max(mtime_ms).max(created_ms);

        let ws_basename = workspace_basename(cwd, home_dir);
        let ws_vec = if cwd.is_empty() {
            Vec::new()
        } else {
            vec![cwd.to_string()]
        };
        let identity = resolve_session_identity(registry, &ws_vec, &raw_title, "", home_dir);
        let (group, code) = apply_identity_labels(&identity, &ws_basename);

        let (live_state, reason) = if now_ms.saturating_sub(updated_ms) <= ACTIVE_MS {
            (SessionLiveState::Running, "active")
        } else {
            (SessionLiveState::Idle, "recent")
        };

        let item = RadarSessionItem {
            id,
            client: "opencode".to_string(),
            title: raw_title.chars().take(64).collect(),
            group,
            code,
            workspace: ws_basename,
            live_state,
            state_reason: reason.to_string(),
            created_at_ms: if created_ms > 0 { created_ms } else { updated_ms },
            updated_at_ms: updated_ms,
            open_url: None,
        };
        Some((item, cwd.to_string()))
    }
}

impl HarnessAdapter for OpenCodeAdapter {
    fn id(&self) -> &'static str {
        "opencode"
    }

    fn scan_radar(
        &self,
        now_ms: u64,
        home_dir: Option<&Path>,
        registry: Option<&SessionRegistry>,
        budget: Duration,
    ) -> Vec<RadarSessionItem> {
        let Some(root) = self.resolve_root(home_dir).filter(|p| p.is_dir()) else {
            return Vec::new();
        };
        let t0 = Instant::now();
        let files = collect_recent_files(&root, "json", 2, MAX_EXTERNAL_FILES);
        let mut out = Vec::new();
        for (path, _) in files {
            if t0.elapsed() >= budget {
                break;
            }
            if let Some((item, _)) = Self::parse_session_file(&path, now_ms, home_dir, registry) {
                out.push(item);
            }
        }
        out
    }

    fn search_sessions(
        &self,
        _req: &SessionSearchQuery,
        terms: &[String],
        now_ms: u64,
        home_dir: Option<&Path>,
        registry: Option<&SessionRegistry>,
    ) -> Vec<UnifiedSessionItem> {
        let Some(root) = self.resolve_root(home_dir).filter(|p| p.is_dir()) else {
            return Vec::new();
        };
        let files = collect_recent_files(&root, "json", 2, MAX_EXTERNAL_FILES);
        let mut out = Vec::new();
        for (path, _) in files {
            let Some((item, snippet)) = Self::parse_session_file(&path, now_ms, home_dir, registry)
            else {
                continue;
            };
            let haystack = format!(
                "{} {} {} {} {} {}",
                item.title, snippet, item.workspace, item.group, item.code, item.id
            );
            if !matches_all_terms(&haystack, terms) {
                continue;
            }
            out.push(UnifiedSessionItem {
                id: item.id,
                client: item.client,
                title: item.title,
                snippet,
                workspace: item.workspace,
                group: item.group,
                code: item.code,
                tag: None,
                created_at_ms: item.created_at_ms,
                updated_at_ms: item.updated_at_ms,
                active: item.live_state.is_active_work(),
                live_state: item.live_state,
                open_url: item.open_url,
            });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::radar::now_epoch_ms_u64;

    #[test]
    fn missing_external_dirs_return_empty_without_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let now_ms = now_epoch_ms_u64();
        for adapter in default_external_adapters() {
            assert!(adapter
                .scan_radar(now_ms, Some(tmp.path()), None, Duration::from_millis(500))
                .is_empty());
            assert!(adapter
                .search_sessions(&SessionSearchQuery::default(), &[], now_ms, Some(tmp.path()), None)
                .is_empty());
        }
    }

    #[test]
    fn claude_and_opencode_adapters_scan_radar_and_search_cjk() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();

        // Claude Code fixture
        let claude_dir = home.join(".claude/projects/demo-app");
        fs::create_dir_all(&claude_dir).unwrap();
        let claude_file = claude_dir.join("sess-claude-1.jsonl");
        fs::write(
            &claude_file,
            concat!(
                "{\"type\":\"user\",\"sessionId\":\"sess-claude-1\",\"cwd\":\"/work/payment-api\",\"timestamp\":\"2026-12-13T10:00:00Z\",\"message\":{\"role\":\"user\",\"content\":\"修复支付对账超时问题\"}}\n",
                "{\"type\":\"assistant\",\"sessionId\":\"sess-claude-1\",\"message\":{\"role\":\"assistant\",\"stop_reason\":null,\"content\":[{\"type\":\"tool_use\",\"name\":\"bash\"}]}}\n"
            ),
        )
        .unwrap();

        // OpenCode fixture
        let oc_dir = home.join(".local/share/opencode/storage/session/proj1");
        fs::create_dir_all(&oc_dir).unwrap();
        let now_ms = now_epoch_ms_u64();
        let oc_file = oc_dir.join("oc-99.json");
        fs::write(
            &oc_file,
            format!(
                r#"{{"id":"oc-99","title":"Refactor checkout cache","directory":"/work/shop-web","time":{{"created":{},"updated":{}}}}}"#,
                now_ms - 5_000,
                now_ms
            ),
        )
        .unwrap();

        let claude = ClaudeCodeAdapter::default();
        let cr = claude.scan_radar(now_ms, Some(home), None, Duration::from_millis(500));
        assert_eq!(cr.len(), 1);
        assert_eq!(cr[0].client, "claude");
        assert_eq!(cr[0].workspace, "payment-api");
        assert_eq!(cr[0].live_state, SessionLiveState::Running);
        assert!(cr[0].title.contains("修复支付对账"));

        let cs = claude.search_sessions(
            &SessionSearchQuery::default(),
            &["对账".to_string()],
            now_ms,
            Some(home),
            None,
        );
        assert_eq!(cs.len(), 1);
        assert_eq!(cs[0].id, "sess-claude-1");

        let oc = OpenCodeAdapter::default();
        let or = oc.scan_radar(now_ms, Some(home), None, Duration::from_millis(500));
        assert_eq!(or.len(), 1);
        assert_eq!(or[0].client, "opencode");
        assert_eq!(or[0].workspace, "shop-web");
        assert_eq!(or[0].live_state, SessionLiveState::Running);

        let os = oc.search_sessions(
            &SessionSearchQuery::default(),
            &["checkout".to_string()],
            now_ms,
            Some(home),
            None,
        );
        assert_eq!(os.len(), 1);
        assert_eq!(os[0].id, "oc-99");
    }
}
