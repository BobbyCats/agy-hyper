use super::{
    collect_recent_files, extract_text_from_value, matches_all_terms, read_head_and_tail_lines,
    workspace_basename, HarnessAdapter, ACTIVE_MS, MAX_EXTERNAL_FILES,
};
use crate::namer::{resolve_session_identity, SessionRegistry};
use crate::radar::{apply_identity_labels, RadarSessionItem, SessionLiveState};
use crate::session_index::{SessionSearchQuery, UnifiedSessionItem};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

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

