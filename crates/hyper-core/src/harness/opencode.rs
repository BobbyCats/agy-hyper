use super::{
    collect_recent_files, matches_all_terms, normalize_epoch_ms, system_time_ms,
    workspace_basename, HarnessAdapter, ACTIVE_MS, MAX_EXTERNAL_FILES, MAX_OPENCODE_JSON_BYTES,
};
use crate::namer::{resolve_session_identity, SessionRegistry};
use crate::radar::{apply_identity_labels, RadarSessionItem, SessionLiveState};
use crate::session_index::{SessionSearchQuery, UnifiedSessionItem};
use serde_json::Value;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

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

