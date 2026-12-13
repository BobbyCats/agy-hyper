use crate::protocol::{
    AuditEvent, CockpitSnapshot, DrillOutput, EngineStatus, HandleStored, LiveSplitCacheSummary,
    PrewarmedCheck, QuotaAlert, RadarAttentionItem, RadarCompactSummary, SessionTreeSummary,
    StatuslinePulseResponse, SubagentSnapshot,
};
use hyper_core::bench::{analyze_transcript, SessionBenchmark};
use hyper_core::config::{truncate_utf8_bytes, HyperConfig, Profile};
use hyper_core::context_pack::{
    build_context_pack_with_cache, AstOutlineCache, ContextPackRequest, ContextPackResult,
};
use hyper_core::jail::WorkspaceJail;
use hyper_core::os_watchdog::{OsDiskTracker, OsWatchdogSummary};
use hyper_core::radar::{
    build_radar_compact_summary, build_session_radar, SessionRadarResponse,
};
use hyper_core::sessions::{
    collect_descendant_sessions, discover_primary_transcript, discover_session_summaries,
    is_subagent_cleanly_parked, resolve_root_conversation_id,
};
use hyper_core::transcript::{
    inspect_transcript_tail, resolve_transcript_path, HealthLevel, TranscriptPulse,
    BANKED_RESET_QUOTA_THRESHOLD_PCT, FOUR_X_AGENT_REMEDIATION_HINT,
};
use hyper_core::update::load_update_state;
use hyper_core::usage::{
    build_session_usage, default_brain_dirs, is_orchestrator_executor_model, is_orchestrator_model,
    is_orchestrator_planner_model, is_orchestrator_transition, model_ttl_family, now_epoch_ms,
    ModelTtlEstimate, TokenBucket, UsageLedger, UsageWindow, UsageWindowReport,
};
use hyper_core::wal::{list_transactions, rollback_transaction, RollbackResult};
use notify::event::ModifyKind;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_HANDLES: usize = 64;
const MAX_HANDLE_TOTAL_BYTES: usize = 24 * 1024 * 1024;
const MAX_EVENTS: usize = 120;
const MAX_WATCHED_WORKSPACES: usize = 8;
const MAX_WORKSPACE_REVS: usize = 32;
const LIVE_QUOTA_TTL_SECS: u64 = 900;
const OS_WATCHDOG_TTL_SECS: u64 = 30;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct LiveQuotaSnapshot {
    pub remaining_pct: Option<f64>,
    pub family_remaining_pct: HashMap<String, f64>,
}

struct WatchedWorkspaceEntry {
    _watcher: RecommendedWatcher,
    last_accessed_at: Instant,
    last_accessed_seq: u64,
}

fn canonical_or_raw(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

pub fn is_temp_workspace_dir(path: &Path) -> bool {
    let mut candidates = vec![path.to_path_buf()];
    let canon = canonical_or_raw(path);
    if canon != path {
        candidates.push(canon);
    }

    let mut temp_roots = vec![
        PathBuf::from("/tmp"),
        PathBuf::from("/private/tmp"),
        PathBuf::from("/var/folders"),
        PathBuf::from("/private/var/folders"),
    ];
    let sys_tmp = std::env::temp_dir();
    if sys_tmp.parent().is_some() {
        let sys_tmp_canon = canonical_or_raw(&sys_tmp);
        temp_roots.push(sys_tmp);
        if !temp_roots.contains(&sys_tmp_canon) {
            temp_roots.push(sys_tmp_canon);
        }
    }

    candidates
        .iter()
        .any(|cand| temp_roots.iter().any(|root| cand.starts_with(root)))
}

pub fn is_too_broad_workspace(path: &Path) -> bool {
    is_too_broad_with_temp_policy(path, false)
}

fn is_too_broad_with_temp_policy(path: &Path, allow_temp: bool) -> bool {
    if !path.is_dir() {
        return true;
    }
    let canon = canonical_or_raw(path);
    if canon.parent().is_none() || path.parent().is_none() {
        return true;
    }
    if dirs::home_dir()
        .map(|h| canonical_or_raw(&h))
        .is_some_and(|h| canon == h)
    {
        return true;
    }
    if !allow_temp && (is_temp_workspace_dir(path) || is_temp_workspace_dir(&canon)) {
        return true;
    }
    false
}

struct StoredHandle {
    id: String,
    label: String,
    content: String,
    bytes: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct PersistedStats {
    total_calls: u64,
    total_saved_ms: u64,
    total_turns_saved: u64,
    blocked_security_events: u64,
    cumulative_tool_ms: u64,
    ast_cache_hits: u64,
    ast_cache_misses: u64,
    pack_cache_hits: u64,
    pack_cache_misses: u64,
    tool_counts: HashMap<String, u64>,
}

/// Shared mtime/size-keyed transcript benchmark cache so 2.5s cockpit polls never reparse 50MB logs.
#[derive(Debug, Default)]
pub struct BenchCache {
    entries: HashMap<PathBuf, (u128, u64, SessionBenchmark)>,
}

impl BenchCache {
    pub fn analyze_cached(&mut self, path: &Path) -> Option<SessionBenchmark> {
        let meta = fs::metadata(path).ok()?;
        let size = meta.len();
        let mtime_ns = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        if let Some((cm, cs, bench)) = self.entries.get(path) {
            if *cm == mtime_ns && *cs == size {
                return Some(bench.clone());
            }
        }
        let fresh = analyze_transcript(path).ok()?;
        if self.entries.len() >= 64 {
            if let Some(evict) = self.entries.keys().next().cloned() {
                self.entries.remove(&evict);
            }
        }
        self.entries
            .insert(path.to_path_buf(), (mtime_ns, size, fresh.clone()));
        Some(fresh)
    }
}

#[derive(Debug, Default)]
pub struct OsWatchdogCache {
    tracker: OsDiskTracker,
    last_sample: Option<(Instant, OsWatchdogSummary)>,
}

impl OsWatchdogCache {
    pub fn sample_cached(&mut self) -> OsWatchdogSummary {
        if let Some((ts, cached)) = &self.last_sample {
            if ts.elapsed() < Duration::from_secs(OS_WATCHDOG_TTL_SECS) {
                return cached.clone();
            }
        }
        let fresh = self.tracker.sample_default();
        self.last_sample = Some((Instant::now(), fresh.clone()));
        fresh
    }
}

#[derive(Debug, Default)]
pub struct UsageLedgerCache {
    loaded: bool,
    ledger: UsageLedger,
    last_sync: Option<Instant>,
}

impl UsageLedgerCache {
    fn ensure_loaded(&mut self) {
        if !self.loaded {
            self.ledger = UsageLedger::load_from(&HyperConfig::ledger_path());
            self.loaded = true;
        }
    }

    fn sync_if_needed(&mut self, force_sync: bool, min_interval_secs: u64) -> (i64, u64) {
        self.ensure_loaded();
        let now_ms = now_epoch_ms();
        let should_sync = force_sync
            || self
                .last_sync
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(min_interval_secs));
        let mut scan_ms = 0u64;
        if should_sync {
            let ledger_path = HyperConfig::ledger_path();
            let outcome = self.ledger.sync_from_dirs(&default_brain_dirs(), now_ms);
            scan_ms = outcome.scan_ms;
            if outcome.dirty {
                let _ = self.ledger.save_to(&ledger_path);
            }
            self.last_sync = Some(Instant::now());
        }
        (now_ms, scan_ms)
    }

    pub fn query_window(
        &mut self,
        window: UsageWindow,
        cfg: &HyperConfig,
        currency: Option<&str>,
        tz_offset_mins: i32,
        force_sync: bool,
    ) -> UsageWindowReport {
        let (now_ms, scan_ms) = self.sync_if_needed(force_sync, 10);
        self.ledger
            .query_window(window, cfg, currency, tz_offset_mins, now_ms, scan_ms)
    }

    pub fn estimate_ttl_cached(
        &mut self,
        model: Option<&str>,
        cfg: &HyperConfig,
        allow_sync: bool,
    ) -> ModelTtlEstimate {
        if allow_sync {
            let _ = self.sync_if_needed(false, 60);
        } else {
            self.ensure_loaded();
        }
        self.ledger
            .estimate_model_ttl(model, cfg.cache_warm_window_secs)
    }

    pub fn all_ttl_estimates_cached(
        &mut self,
        cfg: &HyperConfig,
        force_sync: bool,
    ) -> Vec<ModelTtlEstimate> {
        let _ = self.sync_if_needed(force_sync, 60);
        self.ledger
            .all_model_ttl_estimates(cfg.cache_warm_window_secs)
    }
}

pub type PrewarmFlightKey = (String, String, u64);
pub type InFlightPrewarm = Arc<(Mutex<HashSet<PrewarmFlightKey>>, Condvar)>;
pub type PrewarmLookupParts = (
    Arc<Mutex<HashMap<String, u64>>>,
    Arc<Mutex<HashMap<(String, String), PrewarmedCheck>>>,
    InFlightPrewarm,
);

#[cfg_attr(not(test), allow(dead_code))]
struct InFlightPrewarmGuard {
    coord: InFlightPrewarm,
    key: PrewarmFlightKey,
}

impl Drop for InFlightPrewarmGuard {
    fn drop(&mut self) {
        if let Ok(mut set) = self.coord.0.lock() {
            set.remove(&self.key);
        }
        self.coord.1.notify_all();
    }
}

pub struct DaemonState {
    started_at: Instant,
    config: HyperConfig,
    stats: PersistedStats,
    last_stats_flush: Instant,
    workspace_revs: Arc<Mutex<HashMap<String, u64>>>,
    workspace_last_used: HashMap<String, u64>,
    watch_access_seq: u64,
    watchers: HashMap<String, WatchedWorkspaceEntry>,
    prewarm_cache: Arc<Mutex<HashMap<(String, String), PrewarmedCheck>>>,
    in_flight_prewarm: InFlightPrewarm,
    last_check_preset: Arc<Mutex<HashMap<String, String>>>,
    pub bench_cache: Arc<Mutex<BenchCache>>,
    pub usage_cache: Arc<Mutex<UsageLedgerCache>>,
    pub os_watchdog_cache: Arc<Mutex<OsWatchdogCache>>,
    ast_cache: AstOutlineCache,
    handles: Arc<Mutex<HandleStore>>,
    last_reported_quota: Arc<Mutex<Option<(Instant, LiveQuotaSnapshot)>>>,
    events: VecDeque<AuditEvent>,
}

#[derive(Default)]
struct HandleStore {
    items: VecDeque<StoredHandle>,
    total_bytes: usize,
    seq: u64,
}

impl HandleStore {
    fn store(&mut self, label: String, content: String) -> HandleStored {
        self.seq += 1;
        let hash = blake3::hash(format!("{}:{}", self.seq, now_ms()).as_bytes());
        let id = format!("h_{}", &hash.to_hex()[..8]);
        let total_lines = content.lines().count();
        let bytes = content.len();

        while self.items.len() >= MAX_HANDLES
            || (self.total_bytes + bytes > MAX_HANDLE_TOTAL_BYTES && !self.items.is_empty())
        {
            if let Some(old) = self.items.pop_front() {
                self.total_bytes = self.total_bytes.saturating_sub(old.bytes);
            }
        }
        self.total_bytes += bytes;
        self.items.push_back(StoredHandle {
            id: id.clone(),
            label,
            content,
            bytes,
        });
        HandleStored {
            handle_id: id,
            total_lines,
            total_bytes: bytes,
        }
    }

    fn drill(
        &self,
        handle_id: &str,
        offset_lines: usize,
        limit_lines: usize,
        grep: Option<&str>,
        max_output_bytes: usize,
    ) -> Result<DrillOutput, String> {
        let item = self
            .items
            .iter()
            .find(|h| h.id == handle_id)
            .ok_or_else(|| format!("handle '{}' not found or evicted from LRU", handle_id))?;

        let all_lines: Vec<&str> = item.content.lines().collect();
        let filtered: Vec<(usize, &str)> = if let Some(pat) = grep.filter(|s| !s.trim().is_empty())
        {
            let needle = pat.to_ascii_lowercase();
            all_lines
                .iter()
                .enumerate()
                .filter(|(_, l)| l.to_ascii_lowercase().contains(&needle))
                .map(|(i, l)| (i + 1, *l))
                .collect()
        } else {
            all_lines
                .iter()
                .enumerate()
                .map(|(i, l)| (i + 1, *l))
                .collect()
        };

        let limit = limit_lines.clamp(1, 200);
        let slice: Vec<String> = filtered
            .iter()
            .skip(offset_lines)
            .take(limit)
            .map(|(ln, txt)| format!("{}: {}", ln, txt))
            .collect();
        let joined = slice.join("\n");
        let (capped, _) = truncate_utf8_bytes(&joined, max_output_bytes.min(7_800));

        Ok(DrillOutput {
            handle_id: item.id.clone(),
            label: item.label.clone(),
            total_lines: filtered.len(),
            returned_lines: slice.len(),
            offset_lines,
            content: capped.to_string(),
        })
    }
}

pub type SnapshotParts = (
    EngineStatus,
    HyperConfig,
    Vec<AuditEvent>,
    Arc<Mutex<BenchCache>>,
    Arc<Mutex<UsageLedgerCache>>,
);

pub type StatuslineParts = (
    HyperConfig,
    Arc<Mutex<BenchCache>>,
    Arc<Mutex<UsageLedgerCache>>,
);

impl Default for DaemonState {
    fn default() -> Self {
        Self::new()
    }
}

impl DaemonState {
    pub fn new() -> Self {
        let config = HyperConfig::load();
        let stats = load_stats(&stats_path());
        Self {
            started_at: Instant::now(),
            config,
            stats,
            last_stats_flush: Instant::now(),
            workspace_revs: Arc::new(Mutex::new(HashMap::new())),
            workspace_last_used: HashMap::new(),
            watch_access_seq: 0,
            watchers: HashMap::new(),
            prewarm_cache: Arc::new(Mutex::new(HashMap::new())),
            in_flight_prewarm: Arc::new((Mutex::new(HashSet::new()), Condvar::new())),
            last_check_preset: Arc::new(Mutex::new(HashMap::new())),
            bench_cache: Arc::new(Mutex::new(BenchCache::default())),
            usage_cache: Arc::new(Mutex::new(UsageLedgerCache::default())),
            os_watchdog_cache: Arc::new(Mutex::new(OsWatchdogCache::default())),
            ast_cache: AstOutlineCache::default(),
            handles: Arc::new(Mutex::new(HandleStore::default())),
            last_reported_quota: Arc::new(Mutex::new(None)),
            events: VecDeque::with_capacity(MAX_EVENTS),
        }
    }

    pub fn record_live_quota(
        &self,
        remaining_pct: Option<f64>,
        family_remaining_pct: HashMap<String, f64>,
    ) {
        let overall = remaining_pct.filter(|pct| pct.is_finite() && (0.0..=100.0).contains(pct));
        let cleaned_families: HashMap<String, f64> = family_remaining_pct
            .into_iter()
            .filter_map(|(k, v)| {
                let key = k.trim().to_ascii_lowercase();
                if !key.is_empty() && v.is_finite() && (0.0..=100.0).contains(&v) {
                    Some((key, v))
                } else {
                    None
                }
            })
            .collect();
        if overall.is_none() && cleaned_families.is_empty() {
            return;
        }
        if let Ok(mut guard) = self.last_reported_quota.lock() {
            *guard = Some((
                Instant::now(),
                LiveQuotaSnapshot {
                    remaining_pct: overall,
                    family_remaining_pct: cleaned_families,
                },
            ));
        }
    }

    pub fn record_reported_quota(&self, pct: f64) {
        if !pct.is_finite() || !(0.0..=100.0).contains(&pct) {
            return;
        }
        if let Ok(mut guard) = self.last_reported_quota.lock() {
            let preserved_families = guard
                .as_ref()
                .filter(|(ts, _)| ts.elapsed() <= Duration::from_secs(LIVE_QUOTA_TTL_SECS))
                .map(|(_, snap)| snap.family_remaining_pct.clone())
                .unwrap_or_default();
            *guard = Some((
                Instant::now(),
                LiveQuotaSnapshot {
                    remaining_pct: Some(pct),
                    family_remaining_pct: preserved_families,
                },
            ));
        }
    }

    pub fn recent_live_quota(&self) -> Option<LiveQuotaSnapshot> {
        let guard = self.last_reported_quota.lock().ok()?;
        let (ts, snap) = guard.as_ref()?;
        if ts.elapsed() <= Duration::from_secs(LIVE_QUOTA_TTL_SECS) {
            Some(snap.clone())
        } else {
            None
        }
    }

    pub fn recent_reported_quota(&self) -> Option<f64> {
        self.recent_live_quota().and_then(|q| q.remaining_pct)
    }

    /// Strict per-file DELETE-on-write invalidation for `ast_cache`, falling back to
    /// full workspace invalidation only when `paths` is empty (e.g. directory/git-reset events).
    pub fn invalidate_paths(&mut self, workspace: &str, paths: &[String]) {
        if paths.is_empty() {
            self.invalidate_workspace_caches(workspace);
            return;
        }
        let trimmed = workspace.trim();
        let ws_raw = Path::new(trimmed);
        let ws_canon = if !trimmed.is_empty() {
            canonical_or_raw(ws_raw)
        } else {
            ws_raw.to_path_buf()
        };

        for raw_p in paths {
            let clean = raw_p.trim();
            if clean.is_empty() {
                continue;
            }
            let p = Path::new(clean);
            if p.is_absolute() {
                self.ast_cache.invalidate_path(p);
            } else if !trimmed.is_empty() {
                self.ast_cache.invalidate_path(&ws_raw.join(p));
                if ws_canon != ws_raw {
                    self.ast_cache.invalidate_path(&ws_canon.join(p));
                }
            }
        }
    }

    /// Strict DELETE-on-write invalidation for `ast_cache` and `prewarm_cache`.
    /// Never attempts stale in-place patching when workspace files mutate.
    pub fn invalidate_workspace_caches(&mut self, workspace: &str) {
        let trimmed = workspace.trim();
        if trimmed.is_empty() {
            return;
        }
        let raw_path = Path::new(trimmed);
        let canon_path = fs::canonicalize(raw_path).unwrap_or_else(|_| raw_path.to_path_buf());
        let canon_str = canon_path.display().to_string();

        self.ast_cache.invalidate_workspace(raw_path);
        if canon_path != raw_path {
            self.ast_cache.invalidate_workspace(&canon_path);
        }

        if let Ok(mut prewarm) = self.prewarm_cache.lock() {
            prewarm.retain(|(ws, _), _| ws != trimmed && ws != &canon_str);
        }
    }

    /// Fallback full DELETE invalidation when a rollback/write lacks a workspace path.
    pub fn invalidate_all_caches(&mut self) {
        self.ast_cache.clear();
        if let Ok(mut prewarm) = self.prewarm_cache.lock() {
            prewarm.clear();
        }
    }

    #[cfg(test)]
    pub(crate) fn cache_entry_counts(&self) -> (usize, usize) {
        (0, self.ast_cache.len())
    }

    pub fn flush_stats_now(&mut self) {
        save_stats(&stats_path(), &self.snapshot_persisted_stats());
        self.last_stats_flush = Instant::now();
    }

    fn maybe_flush_stats(&mut self) {
        if self.last_stats_flush.elapsed() >= Duration::from_secs(2) {
            self.flush_stats_now();
        }
    }

    pub fn engine_status(&self) -> EngineStatus {
        let home_str = dirs::home_dir().map(|h| h.display().to_string());
        let workspaces: Vec<(String, u64)> = self
            .workspace_revs
            .lock()
            .map(|mut m| {
                m.retain(|k, _| {
                    let p = Path::new(k);
                    p.is_dir() && !is_too_broad_workspace(p)
                });
                let mut v: Vec<(String, u64)> = m
                    .iter()
                    .map(|(k, r)| {
                        let display = match &home_str {
                            Some(h) if k == h => "~".to_string(),
                            Some(h) if k.starts_with(h) => format!("~{}", &k[h.len()..]),
                            _ => k.clone(),
                        };
                        (display, *r)
                    })
                    .collect();
                v.sort_by(|a, b| a.0.cmp(&b.0));
                v
            })
            .unwrap_or_default();

        let handles_cached = self.handles.lock().map(|h| h.items.len()).unwrap_or(0);
        let avg_latency = if self.stats.total_calls > 0 {
            self.stats.cumulative_tool_ms as f64 / self.stats.total_calls as f64
        } else {
            0.0
        };

        EngineStatus {
            pid: std::process::id(),
            version: hyper_core::version().into(),
            uptime_secs: self.started_at.elapsed().as_secs(),
            rss_mb: current_rss_mb(),
            active_workspaces: workspaces,
            handles_cached,
            prewarm_cached: 0,
            ast_cache_entries: self.ast_cache.len(),
            ast_cache_hits: self.stats.ast_cache_hits + self.ast_cache.hits,
            ast_cache_misses: self.stats.ast_cache_misses + self.ast_cache.misses,
            pack_cache_hits: 0,
            pack_cache_misses: 0,
            tool_counts: self.stats.tool_counts.clone(),
            total_calls: self.stats.total_calls,
            total_saved_ms: self.stats.total_saved_ms,
            total_turns_saved: self.stats.total_turns_saved,
            blocked_security_events: self.stats.blocked_security_events,
            avg_tool_latency_ms: (avg_latency * 10.0).round() / 10.0,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_event(
        &mut self,
        kind: String,
        workspace: Option<String>,
        duration_ms: u64,
        saved_ms: u64,
        turns_saved: u32,
        detail: String,
        blocked: bool,
    ) {
        self.record_event_with_paths(
            kind,
            workspace,
            Vec::new(),
            duration_ms,
            saved_ms,
            turns_saved,
            detail,
            blocked,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_event_with_paths(
        &mut self,
        kind: String,
        workspace: Option<String>,
        paths: Vec<String>,
        duration_ms: u64,
        saved_ms: u64,
        turns_saved: u32,
        detail: String,
        blocked: bool,
    ) {
        if !blocked && matches!(kind.as_str(), "wal_capture" | "hyper_edit" | "rollback") {
            if let Some(ws) = workspace.as_deref().filter(|s| !s.trim().is_empty()) {
                self.invalidate_paths(ws, &paths);
            } else if kind == "rollback" {
                self.invalidate_all_caches();
            }
        }
        if kind != "wal_capture" {
            self.stats.total_calls += 1;
            self.stats.cumulative_tool_ms += duration_ms;
            self.stats.total_saved_ms += saved_ms;
            self.stats.total_turns_saved += turns_saved as u64;
            *self.stats.tool_counts.entry(kind.clone()).or_insert(0) += 1;
        }
        if blocked {
            self.stats.blocked_security_events += 1;
        }
        if self.events.len() >= MAX_EVENTS {
            self.events.pop_front();
        }
        self.events.push_back(AuditEvent {
            ts_ms: now_ms(),
            kind,
            workspace,
            duration_ms,
            saved_ms,
            detail,
            blocked,
        });
        self.maybe_flush_stats();
    }

    pub fn pack_context(
        &mut self,
        workspace: &str,
        req: &ContextPackRequest,
    ) -> Result<(ContextPackResult, bool), String> {
        let _rev = self.watch_workspace(workspace);
        let jail = WorkspaceJail::new(
            workspace,
            self.config.allow_outside_workspace,
            self.config.block_secret_files,
        )
        .map_err(|e| e.to_string())?;

        let mut norm_req = req.clone();
        norm_req.query = norm_req
            .query
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        norm_req.focus_paths.sort();
        norm_req.focus_paths.dedup();
        norm_req.symbols = norm_req
            .symbols
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        norm_req.symbols.sort();
        norm_req.symbols.dedup();

        let block_secrets = self.config.block_secret_files;
        let pack = build_context_pack_with_cache(
            &jail,
            &norm_req,
            block_secrets,
            Some(&mut self.ast_cache),
        )
        .map_err(|e| e.to_string())?;

        self.maybe_flush_stats();
        Ok((pack, false))
    }

    fn snapshot_persisted_stats(&self) -> PersistedStats {
        let mut s = self.stats.clone();
        s.ast_cache_hits += self.ast_cache.hits;
        s.ast_cache_misses += self.ast_cache.misses;
        s.pack_cache_hits = 0;
        s.pack_cache_misses = 0;
        s
    }

    fn prune_and_cap_workspace_revs(&mut self) {
        self.prune_and_cap_workspace_revs_with_temp_policy(false);
    }

    fn prune_and_cap_workspace_revs_with_temp_policy(&mut self, allow_temp: bool) {
        self.watchers.retain(|k, _| {
            let p = Path::new(k);
            p.is_dir() && !is_too_broad_with_temp_policy(p, allow_temp)
        });
        if let Ok(mut map) = self.workspace_revs.lock() {
            map.retain(|k, _| {
                let p = Path::new(k);
                p.is_dir() && !is_too_broad_with_temp_policy(p, allow_temp)
            });
            while map.len() > MAX_WORKSPACE_REVS {
                let evict = map
                    .keys()
                    .min_by_key(|k| {
                        let in_watchers = u8::from(self.watchers.contains_key(*k));
                        let used_seq = self.workspace_last_used.get(*k).copied().unwrap_or(0);
                        (in_watchers, used_seq, (*k).clone())
                    })
                    .cloned();
                let Some(key) = evict else {
                    break;
                };
                map.remove(&key);
                self.workspace_last_used.remove(&key);
            }
            self.workspace_last_used.retain(|k, _| map.contains_key(k));
        }
    }

    fn next_watch_access_seq(&mut self, canonical: &str) -> u64 {
        self.watch_access_seq = self.watch_access_seq.saturating_add(1);
        let seq = self.watch_access_seq;
        self.workspace_last_used.insert(canonical.to_string(), seq);
        seq
    }

    pub fn watch_workspace(&mut self, workspace: &str) -> u64 {
        self.watch_workspace_with_temp_policy(workspace, false)
    }

    pub(crate) fn watch_workspace_with_temp_policy(
        &mut self,
        workspace: &str,
        allow_temp_for_test: bool,
    ) -> u64 {
        self.prune_and_cap_workspace_revs_with_temp_policy(allow_temp_for_test);

        let raw_path = Path::new(workspace.trim());
        if !raw_path.is_dir() || is_too_broad_with_temp_policy(raw_path, allow_temp_for_test) {
            return 0;
        }
        let canonical_path = canonical_or_raw(raw_path);
        if is_too_broad_with_temp_policy(&canonical_path, allow_temp_for_test) {
            return 0;
        }
        let canonical = canonical_path.display().to_string();
        let seq = self.next_watch_access_seq(&canonical);

        let rev = {
            let mut map = self.workspace_revs.lock().unwrap();
            *map.entry(canonical.clone()).or_insert(1)
        };
        self.prune_and_cap_workspace_revs_with_temp_policy(allow_temp_for_test);

        if let Some(entry) = self.watchers.get_mut(&canonical) {
            entry.last_accessed_at = Instant::now();
            entry.last_accessed_seq = seq;
            return rev;
        }

        if self.watchers.len() >= MAX_WATCHED_WORKSPACES {
            if let Some(evict_key) = self
                .watchers
                .iter()
                .min_by_key(|(_, entry)| (entry.last_accessed_at, entry.last_accessed_seq))
                .map(|(k, _)| k.clone())
            {
                self.watchers.remove(&evict_key);
            }
        }
        let revs_arc = self.workspace_revs.clone();
        let ws_key = canonical.clone();
        if let Ok(mut watcher) = notify::recommended_watcher(move |res: notify::Result<Event>| {
            if let Ok(ev) = res {
                if !is_content_mutation_event(&ev.kind) {
                    return;
                }
                let ignore_noise = ev.paths.is_empty()
                    || ev.paths.iter().all(|p| is_noisy_watch_path(p));
                if !ignore_noise {
                    if let Ok(mut guard) = revs_arc.lock() {
                        let e = guard.entry(ws_key.clone()).or_insert(1);
                        *e += 1;
                    }
                }
            }
        }) {
            if watcher
                .watch(Path::new(&canonical), RecursiveMode::Recursive)
                .is_ok()
            {
                self.watchers.insert(
                    canonical,
                    WatchedWorkspaceEntry {
                        _watcher: watcher,
                        last_accessed_at: Instant::now(),
                        last_accessed_seq: seq,
                    },
                );
            }
        }
        rev
    }

    pub fn bump_workspace_rev(&mut self, workspace: &str) -> u64 {
        self.prune_and_cap_workspace_revs();

        let raw_path = Path::new(workspace.trim());
        if !raw_path.is_dir() || is_too_broad_workspace(raw_path) {
            return 0;
        }
        let canonical_path = canonical_or_raw(raw_path);
        if is_too_broad_workspace(&canonical_path) {
            return 0;
        }
        let canonical = canonical_path.display().to_string();
        let seq = self.next_watch_access_seq(&canonical);
        if let Some(entry) = self.watchers.get_mut(&canonical) {
            entry.last_accessed_at = Instant::now();
            entry.last_accessed_seq = seq;
        }

        let rev = {
            let mut map = self.workspace_revs.lock().unwrap();
            let entry = map.entry(canonical).or_insert(1);
            *entry += 1;
            *entry
        };
        self.prune_and_cap_workspace_revs();
        rev
    }

    /// Strict DELETE-on-write hook for explicit edit/write/rollback notifications:
    /// invalidates only `paths` from `ast_cache` when provided, or the full workspace when empty,
    /// before bumping the workspace revision.
    pub fn notify_write_paths(&mut self, workspace: &str, paths: &[String]) -> u64 {
        self.invalidate_paths(workspace, paths);
        self.bump_workspace_rev(workspace)
    }

    pub fn notify_write(&mut self, workspace: &str) -> u64 {
        self.notify_write_paths(workspace, &[])
    }

    pub fn record_check_target(&mut self, workspace: &str, preset: &str) {
        let canonical = fs::canonicalize(workspace)
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| workspace.to_string());
        if let Ok(mut map) = self.last_check_preset.lock() {
            if map.len() >= 32 && !map.contains_key(&canonical) {
                if let Some(old_k) = map.keys().next().cloned() {
                    map.remove(&old_k);
                }
            }
            map.insert(canonical, preset.to_string());
        }
    }

    /// Background `prewarm_tier2` fan-out is disabled to eliminate wasted background CPU/IO.
    pub fn schedule_tier2_prewarm(&self, _canonical_ws: &str, _target_rev: u64) {}

    pub fn prewarm_lookup_parts(&self) -> PrewarmLookupParts {
        (
            self.workspace_revs.clone(),
            self.prewarm_cache.clone(),
            self.in_flight_prewarm.clone(),
        )
    }

    pub fn lookup_prewarm(&self, _workspace: &str, _preset: &str) -> Option<PrewarmedCheck> {
        None
    }

    pub fn store_handle(&mut self, label: String, content: String) -> HandleStored {
        self.handles.lock().unwrap().store(label, content)
    }

    pub fn drill_handle(
        &self,
        handle_id: &str,
        offset_lines: usize,
        limit_lines: usize,
        grep: Option<&str>,
    ) -> Result<DrillOutput, String> {
        self.handles
            .lock()
            .unwrap()
            .drill(handle_id, offset_lines, limit_lines, grep, self.config.max_output_bytes)
    }

    pub fn set_profile(&mut self, profile_str: &str) -> Result<HyperConfig, String> {
        let p = Profile::from_str_loose(profile_str).ok_or_else(|| {
            format!(
                "unknown profile '{}' (expected observe|safe|balanced|hyper)",
                profile_str
            )
        })?;
        self.config.apply_profile(p);
        self.config.save().map_err(|e| e.to_string())?;
        Ok(self.config.clone())
    }

    pub fn set_toggle(&mut self, key: &str, value: bool) -> Result<HyperConfig, String> {
        let mut config = self.config.clone();
        config.set_toggle(key, value).map_err(|e| e.to_string())?;
        config.save().map_err(|e| e.to_string())?;
        self.config = config;
        Ok(self.config.clone())
    }

    pub fn set_burn_pet(
        &mut self,
        pet_id: Option<&str>,
        size: Option<&str>,
    ) -> Result<HyperConfig, String> {
        let mut config = self.config.clone();
        config.set_burn_pet(pet_id, size).map_err(|e| e.to_string())?;
        config.save().map_err(|e| e.to_string())?;
        self.config = config;
        Ok(self.config.clone())
    }

    pub fn set_currency(&mut self, currency: &str) -> Result<HyperConfig, String> {
        self.config
            .set_currency(currency)
            .map_err(|e| e.to_string())?;
        self.config.save().map_err(|e| e.to_string())?;
        Ok(self.config.clone())
    }

    pub fn set_ui_language(&mut self, language: &str) -> Result<HyperConfig, String> {
        self.config
            .set_ui_language(language)
            .map_err(|e| e.to_string())?;
        self.config.save().map_err(|e| e.to_string())?;
        Ok(self.config.clone())
    }

    pub fn set_radar_glyph_style(&mut self, style: &str) -> Result<HyperConfig, String> {
        self.config
            .set_radar_glyph_style(style)
            .map_err(|e| e.to_string())?;
        self.config.save().map_err(|e| e.to_string())?;
        Ok(self.config.clone())
    }

    pub fn update_fx_rates(
        &mut self,
        rates: BTreeMap<String, f64>,
        source: Option<&str>,
    ) -> Result<HyperConfig, String> {
        self.config
            .update_fx_rates(rates, source.unwrap_or("live"), now_ms())
            .map_err(|e| e.to_string())?;
        self.config.save().map_err(|e| e.to_string())?;
        Ok(self.config.clone())
    }

    pub fn usage_parts(&self) -> (HyperConfig, Arc<Mutex<UsageLedgerCache>>) {
        (self.config.clone(), self.usage_cache.clone())
    }

    pub fn statusline_parts(&self) -> StatuslineParts {
        (
            self.config.clone(),
            self.bench_cache.clone(),
            self.usage_cache.clone(),
        )
    }

    pub fn config_clone(&self) -> HyperConfig {
        self.config.clone()
    }

    /// Capture lightweight in-memory state in `<10us` so heavy disk/transcript I/O runs lock-free.
    pub fn snapshot_parts(&self) -> SnapshotParts {
        (
            self.engine_status(),
            self.config.clone(),
            self.events.iter().rev().take(40).cloned().collect(),
            self.bench_cache.clone(),
            self.usage_cache.clone(),
        )
    }

    pub fn os_watchdog_cache(&self) -> Arc<Mutex<OsWatchdogCache>> {
        self.os_watchdog_cache.clone()
    }

    pub fn record_rollback(&mut self, tx_id: &str, res: &RollbackResult) {
        let ws_opt = (!res.workspace_root.trim().is_empty()).then(|| res.workspace_root.clone());
        let mut changed_paths: Vec<String> = res.restored_files.clone();
        changed_paths.extend(res.removed_created_files.iter().cloned());
        if let Some(ws) = ws_opt.as_deref() {
            self.notify_write_paths(ws, &changed_paths);
        } else {
            self.invalidate_all_caches();
        }
        self.record_event_with_paths(
            "rollback".into(),
            ws_opt,
            changed_paths,
            2,
            0,
            0,
            format!("rolled back {} ({} restored)", tx_id, res.restored_files.len()),
            false,
        );
        self.flush_stats_now();
    }
}

const STALLED_SUBAGENT_IDLE_SECS: u64 = 90;
const SUBAGENT_ERROR_LOOP_THRESHOLD: u32 = 2;

/// Ultra-lightweight lock-free pulse for Antigravity CLI `statusLine` & `title` (`<2ms`).
/// Never scans 60 sessions, never invokes sqlite3, and never scans brain directories on hot ticks.
pub fn build_statusline_pulse(
    config: &HyperConfig,
    bench_cache: Option<&Mutex<BenchCache>>,
    usage_cache: Option<&Mutex<UsageLedgerCache>>,
    conversation_id: Option<&str>,
    transcript_path: Option<&str>,
    model_hint: Option<&str>,
) -> Option<StatuslinePulseResponse> {
    let tpath = resolve_transcript_path(transcript_path, conversation_id)
        .or_else(discover_primary_transcript)?;
    let mut pulse = inspect_transcript_tail(&tpath, config)?;
    let effective_model = pulse
        .model
        .as_deref()
        .or_else(|| model_hint.filter(|s| !s.trim().is_empty()));

    if let Some(uc) = usage_cache {
        if let Ok(mut guard) = uc.lock() {
            let est = guard.estimate_ttl_cached(effective_model, config, false);
            pulse.apply_cache_ttl(est.effective_ttl_secs, est.source);
        }
    }

    let bench = if let Some(cache) = bench_cache {
        cache.lock().ok().and_then(|mut c| c.analyze_cached(&tpath))
    } else {
        analyze_transcript(&tpath).ok()
    };

    let unhealthy_subagents = count_unhealthy_active_children(&pulse.conversation_id, config);

    Some(StatuslinePulseResponse {
        model: pulse
            .model
            .clone()
            .or_else(|| model_hint.map(String::from)),
        effective_cache_ttl_secs: pulse.effective_cache_ttl_secs,
        cache_ttl_source: pulse.cache_ttl_source,
        cache_warm_remaining_secs: pulse.cache_warm_remaining_secs,
        cache_is_cold: pulse.cache_is_cold,
        total_tokens: pulse.total_tokens,
        effective_red_tokens: pulse.effective_red_tokens,
        cache_hit_ratio: bench
            .as_ref()
            .map(|b| b.cache_hit_ratio)
            .unwrap_or(pulse.cache_hit_ratio),
        health: pulse.health,
        consecutive_error_streak: pulse.consecutive_error_streak,
        unhealthy_subagents,
        median_turn_ms: bench.as_ref().map(|b| b.median_turn_ms).unwrap_or(0),
        median_llm_ms: bench.as_ref().map(|b| b.median_llm_ms).unwrap_or(0),
        effective_tps: bench.as_ref().map(|b| b.effective_tps).unwrap_or(0.0),
        hyper_adoption_ratio: bench.as_ref().map(|b| b.hyper_adoption_ratio).unwrap_or(0.0),
        total_turns: bench.as_ref().map(|b| b.total_turns).unwrap_or(0),
        zero_cache_streak: pulse.zero_cache_streak,
        four_x_agent_risk: pulse.four_x_agent_risk,
        orchestrator_active: pulse.orchestrator_active
            || bench
                .as_ref()
                .is_some_and(|b| b.split_stats.orchestrator_active),
        quota_remaining_pct: pulse.quota_remaining_pct,
    })
}

fn severity_rank(sev: &str) -> u8 {
    match sev {
        "critical" => 0,
        "warning" => 1,
        _ => 2,
    }
}

pub fn quota_family_for_model(model: Option<&str>) -> Option<&'static str> {
    let m = model?.trim().to_ascii_lowercase();
    if m.is_empty() {
        return None;
    }
    if m.contains("gemini") {
        Some("gemini")
    } else if m.contains("claude")
        || m.contains("gpt")
        || m.contains("opus")
        || m.contains("sonnet")
        || m.contains("haiku")
    {
        Some("claude-gpt")
    } else {
        None
    }
}

/// Pure, single-source-of-truth live quota-bleed & orchestrator alert evaluator for `CockpitSnapshot`.
pub fn evaluate_live_quota_alerts(
    pulse: Option<&TranscriptPulse>,
    benchmark: Option<&SessionBenchmark>,
    session_tree: Option<&SessionTreeSummary>,
    cached_cli_quota: Option<&LiveQuotaSnapshot>,
) -> (Vec<QuotaAlert>, bool) {
    let selected_id = pulse.map(|p| p.conversation_id.clone());

    let root_model = pulse
        .and_then(|p| p.model.as_deref())
        .or_else(|| benchmark.and_then(|b| b.split_stats.primary_model.as_deref()));

    let tree_has_orchestrator = session_tree.is_some_and(|tree| {
        let root_is_planner = is_orchestrator_planner_model(root_model);
        tree.subagents.iter().any(|s| {
            is_orchestrator_model(s.model.as_deref())
                || (root_is_planner && is_orchestrator_executor_model(s.model.as_deref()))
        })
    });

    let orchestrator_active = pulse.is_some_and(|p| p.orchestrator_active)
        || benchmark.is_some_and(|b| b.split_stats.orchestrator_active)
        || is_orchestrator_model(root_model)
        || tree_has_orchestrator;

    let mut alerts: Vec<QuotaAlert> = Vec::new();

    // 1. Live zero-cache streak (cold miss bleeding)
    if let Some(p) = pulse {
        if p.zero_cache_streak >= 2 {
            let severity = if p.zero_cache_streak >= 3 || p.zero_cache_input_tokens >= 80_000 {
                "critical"
            } else {
                "warning"
            };
            let uncached_k = format!("{:.1}", p.zero_cache_input_tokens as f64 / 1000.0);
            alerts.push(QuotaAlert {
                code: "zero_cache_streak".to_string(),
                severity: severity.to_string(),
                title: format!(
                    "Cold cache streak ({} turns · 0 cache read)",
                    p.zero_cache_streak
                ),
                detail: format!(
                    "{} consecutive turns ran with 0 cache_read_tokens ({}k uncached input).",
                    p.zero_cache_streak, uncached_k
                ),
                action_hint: Some(
                    "Keep turns inside prompt-cache TTL, avoid mid-session model or prompt churn, or run /compact if cache fails to warm."
                        .to_string(),
                ),
                session_id: Some(p.conversation_id.clone()),
                metric_value: Some(f64::from(p.zero_cache_streak)),
                params: Some(serde_json::json!({
                    "streak": p.zero_cache_streak,
                    "uncached_k": uncached_k,
                })),
            });
        }

        // 2. 4x custom/plugin agent risk (Antigravity CLI v1.5.17+)
        if p.four_x_agent_risk {
            let evidence = p
                .four_x_agent_evidence
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("custom agent");
            alerts.push(QuotaAlert {
                code: "four_x_agent_risk".to_string(),
                severity: "warning".to_string(),
                title: "Custom agent 4x quota multiplier risk".to_string(),
                detail: format!(
                    "Detected non-default agent invocation ({}) which may incur a 4x quota multiplier in Antigravity CLI v1.5.17+.",
                    evidence
                ),
                action_hint: Some(FOUR_X_AGENT_REMEDIATION_HINT.to_string()),
                session_id: Some(p.conversation_id.clone()),
                metric_value: Some(4.0),
                params: Some(serde_json::json!({
                    "evidence": evidence,
                })),
            });
        }
    }

    // 3. Accidental split-cache drop (excluding intentional Orchestrator planner <-> Hydrogen transitions)
    let mut accidental_drop_pct = 0.0f64;
    let mut accidental_uncached = 0u64;
    let mut accidental_count = 0usize;

    if let Some(b) = benchmark {
        let mut drop_sum = 0.0f64;
        for ev in &b.split_stats.model_switches {
            let is_orch = ev.is_orchestrator_transition
                || is_orchestrator_transition(&ev.from_raw_model, &ev.to_raw_model);
            if !is_orch {
                accidental_count += 1;
                drop_sum += ev.cache_drop_ratio;
                accidental_uncached = accidental_uncached.saturating_add(ev.uncached_input_tokens);
            }
        }
        if accidental_count > 0 {
            accidental_drop_pct = ((drop_sum / accidental_count as f64) * 1000.0).round() / 10.0;
        }
    }

    if accidental_count == 0 {
        if let Some(sc) = session_tree.and_then(|t| t.split_cache.as_ref()) {
            let total_acc = sc.model_switch_count + sc.subagent_handoffs;
            if total_acc > 0 && sc.cache_drop_pct >= 25.0 && sc.uncached_penalty_tokens >= 20_000 {
                accidental_count = total_acc;
                accidental_drop_pct = sc.cache_drop_pct;
                accidental_uncached = sc.uncached_penalty_tokens;
            }
        }
    }

    if accidental_count > 0 && accidental_drop_pct >= 25.0 && accidental_uncached >= 20_000 {
        let severity = if accidental_drop_pct >= 60.0 && accidental_uncached >= 100_000 {
            "critical"
        } else {
            "warning"
        };
        let drop_str = format!("{:.1}", accidental_drop_pct);
        let uncached_int = format!("{:.0}", accidental_uncached as f64 / 1000.0);
        let uncached_1dp = format!("{:.1}", accidental_uncached as f64 / 1000.0);
        alerts.push(QuotaAlert {
            code: "split_cache_drop".to_string(),
            severity: severity.to_string(),
            title: format!(
                "Split-cache drop -{}pp ({}k uncached)",
                drop_str, uncached_int
            ),
            detail: format!(
                "{} non-orchestrator model switch or cold subagent handoff(s) triggered {}k uncached prefill tokens.",
                accidental_count, uncached_1dp
            ),
            action_hint: Some(
                "Avoid mid-session cross-family model switches; keep one model family warm per thread or use Orchestrator mode."
                    .to_string(),
            ),
            session_id: selected_id.clone(),
            metric_value: Some(accidental_drop_pct),
            params: Some(serde_json::json!({
                "drop_pct": drop_str,
                "uncached_k_int": uncached_int,
                "uncached_k": uncached_1dp,
                "count": accidental_count,
            })),
        });
    }

    // 4. Orchestrator awareness (informational — never a false-positive split-cache alarm)
    if orchestrator_active {
        let raw_ev = pulse
            .and_then(|p| p.orchestrator_evidence.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("");
        let ev_note = if raw_ev.is_empty() {
            String::new()
        } else {
            format!(" ({})", raw_ev)
        };
        alerts.push(QuotaAlert {
            code: "orchestrator_active".to_string(),
            severity: "info".to_string(),
            title: "Orchestrator mode active".to_string(),
            detail: format!(
                "Intentional planner + Hydrogen executor delegation detected{}; expected cross-tier transitions are excluded from split-cache alarms.",
                ev_note
            ),
            action_hint: None,
            session_id: selected_id.clone(),
            metric_value: None,
            params: Some(serde_json::json!({
                "evidence": raw_ev,
            })),
        });
    }

    // 5. Low quota & Banked Quota Reset threshold awareness (< 20% reported remaining, agy v1.5.20+)
    // Live CLI quota overrides stale transcript `[quota]` regex notices.
    // Match active session model family first, then overall live `remaining_pct`, then transcript fallback.
    let active_family = quota_family_for_model(root_model);
    let live_cli_pct = cached_cli_quota.and_then(|lq| {
        active_family
            .and_then(|fam| lq.family_remaining_pct.get(fam).copied())
            .filter(|pct| pct.is_finite() && (0.0..=100.0).contains(pct))
            .or_else(|| {
                lq.remaining_pct
                    .filter(|pct| pct.is_finite() && (0.0..=100.0).contains(pct))
            })
    });
    let effective_quota_pct = live_cli_pct.or_else(|| pulse.and_then(|p| p.quota_remaining_pct));
    if let Some(pct) = effective_quota_pct {
        if pct.is_finite() && (0.0..BANKED_RESET_QUOTA_THRESHOLD_PCT).contains(&pct) {
            let rounded = (pct * 10.0).round() / 10.0;
            let rem_int = format!("{:.0}", rounded);
            let rem_1dp = format!("{:.1}", rounded);
            alerts.push(QuotaAlert {
                code: "banked_reset_ready".to_string(),
                severity: "info".to_string(),
                title: format!("Low quota ({}% remaining)", rem_int),
                detail: format!(
                    "Reported quota remaining is {}% (<20%). If your Google account holds a Banked Quota Reset voucher, you can claim it in agy CLI (v1.5.20+) via /usage; otherwise wait for the scheduled refresh.",
                    rem_1dp
                ),
                action_hint: Some(
                    "Run /usage in agy CLI to check Banked Resets, or shift routine work to a lighter tier to preserve burst quota."
                        .to_string(),
                ),
                session_id: selected_id,
                metric_value: Some(rounded),
                params: Some(serde_json::json!({
                    "remaining_pct": rem_int,
                    "remaining_pct_1dp": rem_1dp,
                })),
            });
        }
    }

    alerts.sort_by_key(|a| severity_rank(&a.severity));
    (alerts, orchestrator_active)
}

fn merge_subagent_attention_into_radar(
    mut summary: RadarCompactSummary,
    session_tree: Option<&SessionTreeSummary>,
) -> RadarCompactSummary {
    let Some(tree) = session_tree else {
        return summary;
    };
    let mut existing: HashSet<String> = summary
        .attention_items
        .iter()
        .map(|it| it.session_id.clone())
        .collect();
    for sub in &tree.subagents {
        if !sub.active || (!sub.error_loop && !sub.stalled) {
            continue;
        }
        if !existing.insert(sub.conversation_id.clone()) {
            continue;
        }
        summary.total = summary.total.saturating_add(1);
        let (state, reason) = if sub.error_loop {
            summary.error = summary.error.saturating_add(1);
            let detail = sub
                .last_error_summary
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(|s| format!("{} consecutive errors: {}", sub.consecutive_error_streak, s))
                .unwrap_or_else(|| format!("{} consecutive errors", sub.consecutive_error_streak));
            ("error".to_string(), detail)
        } else {
            summary.stalled = summary.stalled.saturating_add(1);
            ("stalled".to_string(), format!("Subagent silent for {}s", sub.idle_secs))
        };
        let title = if !sub.title.trim().is_empty() {
            sub.title.clone()
        } else if !sub.agent_name.trim().is_empty() {
            format!("{} #{}", sub.agent_name, &sub.conversation_id[..sub.conversation_id.len().min(8)])
        } else {
            format!("Subagent #{}", &sub.conversation_id[..sub.conversation_id.len().min(8)])
        };
        summary.attention_items.push(RadarAttentionItem {
            session_id: sub.conversation_id.clone(),
            title,
            client: "agy".to_string(),
            state,
            idle_secs: sub.idle_secs,
            alert_reason: reason,
        });
    }
    summary.attention_items.truncate(12);
    summary
}

/// Shared lock-free cockpit snapshot builder used by both the daemon and CLI fallback.
pub fn build_cockpit_snapshot(
    engine: EngineStatus,
    config: HyperConfig,
    recent_events: Vec<AuditEvent>,
    bench_cache: Option<&Mutex<BenchCache>>,
    usage_cache: Option<&Mutex<UsageLedgerCache>>,
    conversation_id: Option<&str>,
    transcript_path: Option<&str>,
) -> CockpitSnapshot {
    build_cockpit_snapshot_with_context(
        engine,
        config,
        recent_events,
        bench_cache,
        usage_cache,
        conversation_id,
        transcript_path,
        None,
        None,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn build_cockpit_snapshot_with_context(
    engine: EngineStatus,
    config: HyperConfig,
    recent_events: Vec<AuditEvent>,
    bench_cache: Option<&Mutex<BenchCache>>,
    usage_cache: Option<&Mutex<UsageLedgerCache>>,
    conversation_id: Option<&str>,
    transcript_path: Option<&str>,
    cached_radar: Option<&SessionRadarResponse>,
    cached_cli_quota: Option<&LiveQuotaSnapshot>,
    os_watchdog: Option<OsWatchdogSummary>,
) -> CockpitSnapshot {
    let all_sessions = discover_session_summaries(60);
    let tpath = resolve_transcript_path(transcript_path, conversation_id)
        .or_else(|| {
            all_sessions
                .iter()
                .find(|s| !s.is_subagent)
                .or_else(|| all_sessions.first())
                .map(|s| PathBuf::from(&s.transcript_path))
        })
        .or_else(discover_primary_transcript);

    let model_ttl_estimates: Vec<ModelTtlEstimate> = if let Some(uc) = usage_cache {
        uc.lock()
            .ok()
            .map(|mut c| c.all_ttl_estimates_cached(&config, false))
            .unwrap_or_default()
    } else {
        UsageLedger::load_from(&HyperConfig::ledger_path())
            .all_model_ttl_estimates(config.cache_warm_window_secs)
    };
    let resolve_ttl = |model: Option<&str>| -> (u64, String) {
        let fam = model_ttl_family(model);
        model_ttl_estimates
            .iter()
            .find(|e| e.model_family == fam)
            .map(|e| (e.effective_ttl_secs, e.source.clone()))
            .unwrap_or_else(|| (config.cache_warm_window_secs, "default".to_string()))
    };

    let analyze_path = |p: &Path| -> Option<SessionBenchmark> {
        if let Some(cache) = bench_cache {
            cache.lock().ok().and_then(|mut c| c.analyze_cached(p))
        } else {
            analyze_transcript(p).ok()
        }
    };

    let pulse = tpath.as_deref().and_then(|p| {
        let mut tp = inspect_transcript_tail(p, &config)?;
        let (ttl, src) = resolve_ttl(tp.model.as_deref());
        tp.apply_cache_ttl(ttl, src);
        Some(tp)
    });
    let benchmark = tpath.as_deref().and_then(analyze_path);

    let selected_id = pulse
        .as_ref()
        .map(|p| p.conversation_id.clone())
        .or_else(|| conversation_id.filter(|s| !s.trim().is_empty()).map(String::from));

    let mut tree_model_usage: BTreeMap<String, TokenBucket> = BTreeMap::new();
    let session_tree = selected_id.as_deref().map(|sel_id| {
        let root_id = resolve_root_conversation_id(sel_id, &all_sessions);
        let selected_meta = all_sessions.iter().find(|s| s.conversation_id == sel_id);
        let selected_is_subagent = root_id != sel_id
            || selected_meta.is_some_and(|s| s.is_subagent);
        let parent_conversation_id = selected_meta
            .and_then(|s| s.parent_conversation_id.clone())
            .or_else(|| (root_id != sel_id).then(|| root_id.clone()));

        let root_bench = if root_id == sel_id {
            benchmark.clone()
        } else {
            all_sessions
                .iter()
                .find(|s| s.conversation_id == root_id)
                .and_then(|s| analyze_path(Path::new(&s.transcript_path)))
        };

        if let Some(rb) = &root_bench {
            for (model, bucket) in &rb.model_usage {
                tree_model_usage
                    .entry(model.clone())
                    .or_default()
                    .add_assign(bucket);
            }
        }

        let mut combined_turns = root_bench.as_ref().map(|b| b.total_turns).unwrap_or(0);
        let mut combined_input = root_bench.as_ref().map(|b| b.total_input_tokens).unwrap_or(0);
        let mut combined_cache = root_bench
            .as_ref()
            .map(|b| b.total_cache_read_tokens)
            .unwrap_or(0);
        let mut combined_hyper = root_bench.as_ref().map(|b| b.hyper_tool_calls).unwrap_or(0);
        let mut combined_tools = root_bench.as_ref().map(|b| b.total_tool_calls).unwrap_or(0);

        let root_in = combined_input;
        let root_cr = combined_cache;
        let root_raw_model = root_bench
            .as_ref()
            .and_then(|b| b.split_stats.primary_model.as_deref());
        let root_primary_fam = root_raw_model
            .map(|m| model_ttl_family(Some(m)))
            .filter(|f| f != hyper_core::usage::UNATTRIBUTED_MODEL);
        let mut tree_switch_count = 0usize;
        let mut tree_switch_uncached = 0u64;
        let mut tree_switch_drop_sum: f64 = 0.0;
        if let Some(rb) = &root_bench {
            for ev in &rb.split_stats.model_switches {
                if !ev.is_orchestrator_transition
                    && !is_orchestrator_transition(&ev.from_raw_model, &ev.to_raw_model)
                {
                    tree_switch_count += 1;
                    tree_switch_uncached =
                        tree_switch_uncached.saturating_add(ev.uncached_input_tokens);
                    tree_switch_drop_sum += ev.cache_drop_ratio;
                }
            }
        }
        let mut exec_in = 0u64;
        let mut exec_cr = 0u64;
        let mut exec_cold_in = 0u64;
        let mut exec_cold_cr = 0u64;
        let mut exec_handoffs = 0usize;
        let mut cross_model_subagents = 0usize;

        let descendants = collect_descendant_sessions(&root_id, &all_sessions);
        let mut subagents = Vec::with_capacity(descendants.len());
        let mut active_subagents = 0usize;
        let mut redline_subagents = 0usize;
        let mut stalled_subagents = 0usize;
        let mut error_loop_subagents = 0usize;
        let snap_now_ms = now_ms();

        for child in descendants {
            let cp = Path::new(&child.transcript_path);
            let child_pulse = inspect_transcript_tail(cp, &config).map(|mut tp| {
                let (ttl, src) = resolve_ttl(tp.model.as_deref());
                tp.apply_cache_ttl(ttl, src);
                tp
            });
            let child_bench = analyze_path(cp);
            if let Some(cb) = &child_bench {
                for (model, bucket) in &cb.model_usage {
                    tree_model_usage
                        .entry(model.clone())
                        .or_default()
                        .add_assign(bucket);
                }
                for ev in &cb.split_stats.model_switches {
                    if !ev.is_orchestrator_transition
                        && !is_orchestrator_transition(&ev.from_raw_model, &ev.to_raw_model)
                    {
                        tree_switch_count += 1;
                        tree_switch_uncached =
                            tree_switch_uncached.saturating_add(ev.uncached_input_tokens);
                        tree_switch_drop_sum += ev.cache_drop_ratio;
                    }
                }
                let child_raw_m = cb.split_stats.primary_model.as_deref();
                let is_orch_child = is_orchestrator_model(child_raw_m)
                    || match (root_raw_model, child_raw_m) {
                        (Some(rm), Some(cm)) => is_orchestrator_transition(rm, cm),
                        _ => false,
                    };
                let cf_in = cb.split_stats.first_turn_input_tokens;
                let cf_cr = cb.split_stats.first_turn_cache_read_tokens;
                if cf_in + cf_cr > 0 && !is_orch_child {
                    exec_handoffs += 1;
                    exec_cold_in = exec_cold_in.saturating_add(cf_in);
                    exec_cold_cr = exec_cold_cr.saturating_add(cf_cr);
                }
                if let (Some(rf), Some(cm)) = (root_primary_fam.as_deref(), child_raw_m) {
                    let cf = model_ttl_family(Some(cm));
                    if cf != hyper_core::usage::UNATTRIBUTED_MODEL && cf != rf && !is_orch_child {
                        cross_model_subagents += 1;
                    }
                }
            }

            let health = child_pulse
                .as_ref()
                .map(|p| p.health)
                .unwrap_or(HealthLevel::Green);
            let health_reason = child_pulse
                .as_ref()
                .map(|p| p.health_reason.clone())
                .unwrap_or_else(|| "healthy".into());
            let consecutive_error_streak = child_pulse
                .as_ref()
                .map(|p| p.consecutive_error_streak)
                .unwrap_or(0);
            let last_error_summary = child_pulse
                .as_ref()
                .and_then(|p| p.repeat_error_signature.clone());
            let checkpoint_count = child_pulse
                .as_ref()
                .map(|p| p.checkpoint_count)
                .unwrap_or(0);
            let media_items_recent = child_pulse
                .as_ref()
                .map(|p| p.media_items_recent)
                .unwrap_or(0);
            let idle_secs = snap_now_ms.saturating_sub(child.mtime_ms) / 1000;
            let error_loop = is_error_loop_subagent(child.active, consecutive_error_streak);
            let cleanly_parked = !error_loop && is_subagent_cleanly_parked(cp);
            let stalled = !error_loop && !cleanly_parked && is_stalled_subagent(child.active, idle_secs);
            if child.active {
                active_subagents += 1;
            }
            if error_loop {
                error_loop_subagents += 1;
            }
            if is_active_redline(child.active, health) && !error_loop {
                redline_subagents += 1;
            }
            if stalled {
                stalled_subagents += 1;
            }

            let c_in = child_bench.as_ref().map(|b| b.total_input_tokens).unwrap_or(0);
            let c_cache = child_bench
                .as_ref()
                .map(|b| b.total_cache_read_tokens)
                .unwrap_or(0);
            let c_turns = child_bench.as_ref().map(|b| b.total_turns).unwrap_or(0);
            let c_hyper = child_bench.as_ref().map(|b| b.hyper_tool_calls).unwrap_or(0);
            let c_tools = child_bench.as_ref().map(|b| b.total_tool_calls).unwrap_or(0);

            combined_turns += c_turns;
            combined_input += c_in;
            combined_cache += c_cache;
            combined_hyper += c_hyper;
            combined_tools += c_tools;
            exec_in = exec_in.saturating_add(c_in);
            exec_cr = exec_cr.saturating_add(c_cache);

            subagents.push(SubagentSnapshot {
                conversation_id: child.conversation_id,
                parent_conversation_id: child.parent_conversation_id,
                agent_name: child.agent_name,
                title: child.title,
                nesting_depth: child.nesting_depth,
                active: child.active,
                mtime_ms: child.mtime_ms,
                idle_secs,
                stalled,
                error_loop,
                consecutive_error_streak,
                last_error_summary,
                checkpoint_count,
                media_items_recent,
                model: child_pulse.as_ref().and_then(|p| p.model.clone()),
                health,
                health_reason,
                total_tokens: child_pulse.as_ref().map(|p| p.total_tokens).unwrap_or(0),
                cache_hit_ratio: child_bench
                    .as_ref()
                    .map(|b| b.cache_hit_ratio)
                    .or_else(|| child_pulse.as_ref().map(|p| p.cache_hit_ratio))
                    .unwrap_or(0.0),
                max_step: child_pulse.as_ref().map(|p| p.max_step).unwrap_or(0),
                total_turns: c_turns,
                cumulative_tokens: c_in + c_cache,
                hyper_tool_calls: c_hyper,
                total_tool_calls: c_tools,
            });
        }

        let combined_tokens = combined_input + combined_cache;
        let combined_cache_hit_ratio = if combined_tokens > 0 {
            combined_cache as f64 / combined_tokens as f64
        } else {
            0.0
        };

        let total_transitions = tree_switch_count + exec_handoffs;
        let split_cache = if total_transitions > 0 || !subagents.is_empty() {
            let orch_denom = root_in.saturating_add(root_cr);
            let orch_hit = if orch_denom > 0 {
                root_cr as f64 / orch_denom as f64
            } else {
                0.0
            };
            let exec_denom = exec_in.saturating_add(exec_cr);
            let exec_hit = if exec_denom > 0 {
                exec_cr as f64 / exec_denom as f64
            } else {
                0.0
            };
            let cold_denom = exec_cold_in.saturating_add(exec_cold_cr);
            let cold_hit = if cold_denom > 0 {
                exec_cold_cr as f64 / cold_denom as f64
            } else {
                0.0
            };
            let baseline = if orch_denom > 0 { orch_hit } else { exec_hit };
            let sub_drop_pct = if exec_handoffs > 0 {
                ((baseline - cold_hit).max(0.0) * 1000.0).round() / 10.0
            } else {
                0.0
            };
            let sw_drop_pct = if tree_switch_count > 0 {
                ((tree_switch_drop_sum / tree_switch_count as f64) * 1000.0).round() / 10.0
            } else {
                0.0
            };
            let cache_drop_pct = if total_transitions > 0 {
                let weighted = sw_drop_pct * tree_switch_count as f64
                    + sub_drop_pct * exec_handoffs as f64;
                ((weighted / total_transitions as f64) * 10.0).round() / 10.0
            } else {
                0.0
            };
            Some(LiveSplitCacheSummary {
                orchestrator_cache_hit_ratio: (orch_hit * 10_000.0).round() / 10_000.0,
                executor_cache_hit_ratio: (exec_hit * 10_000.0).round() / 10_000.0,
                executor_cold_start_hit_ratio: (cold_hit * 10_000.0).round() / 10_000.0,
                model_switch_count: tree_switch_count,
                subagent_handoffs: exec_handoffs,
                cross_model_subagents,
                cache_drop_pct,
                uncached_penalty_tokens: tree_switch_uncached.saturating_add(exec_cold_in),
            })
        } else {
            None
        };

        let workflow_node_count = subagents
            .iter()
            .filter(|s| s.agent_name.starts_with("wf:"))
            .count();

        SessionTreeSummary {
            root_conversation_id: root_id,
            selected_is_subagent,
            parent_conversation_id,
            subagent_count: subagents.len(),
            workflow_node_count,
            active_subagents,
            redline_subagents,
            stalled_subagents,
            error_loop_subagents,
            combined_turns,
            combined_tokens,
            combined_hyper_calls: combined_hyper,
            combined_total_tools: combined_tools,
            combined_cache_hit_ratio,
            currency: config.display_currency.clone(),
            root_cost: 0.0,
            fleet_worker_cost: 0.0,
            tree_cost: 0.0,
            split_cache,
            subagents,
        }
    });

    let mut session_tree = session_tree;
    let session_usage = benchmark.as_ref().map(|b| {
        let sub_count = session_tree
            .as_ref()
            .map(|t| t.subagent_count)
            .unwrap_or(0);
        let tree_models = if tree_model_usage.is_empty() {
            &b.model_usage
        } else {
            &tree_model_usage
        };
        build_session_usage(&config, &b.model_usage, tree_models, sub_count)
    });
    if let (Some(tree), Some(usage)) = (&mut session_tree, &session_usage) {
        tree.currency = usage.currency.clone();
        tree.root_cost = usage.session_cost;
        tree.tree_cost = usage.tree_cost;
        tree.fleet_worker_cost = (usage.tree_cost - usage.session_cost).max(0.0);
    }

    let recent_sessions = all_sessions
        .into_iter()
        .filter(|s| !s.is_subagent)
        .take(8)
        .collect();
    let transactions = list_transactions(&HyperConfig::wal_dir(), 25);
    let snap_now_ms = now_ms();
    let write_collisions =
        hyper_core::wal::detect_write_collisions(&transactions, snap_now_ms, 600_000);
    let update_state = Some(load_update_state(&engine.version));

    let (quota_alerts, orchestrator_active) = evaluate_live_quota_alerts(
        pulse.as_ref(),
        benchmark.as_ref(),
        session_tree.as_ref(),
        cached_cli_quota,
    );

    let radar_compact_base = if let Some(radar_resp) = cached_radar {
        build_radar_compact_summary(radar_resp, snap_now_ms)
    } else if std::env::var_os("AGY_HYPER_BRAIN_DIR").is_some()
        && std::env::var_os("AGY_HYPER_SUMMARIES_DB").is_none()
        && std::env::var_os("AGY_HYPER_CODEX_DB").is_none()
    {
        RadarCompactSummary::default()
    } else {
        let radar_resp = build_session_radar(8, config.enable_radar_sound, None, None);
        build_radar_compact_summary(&radar_resp, snap_now_ms)
    };
    let radar_summary = Some(merge_subagent_attention_into_radar(
        radar_compact_base,
        session_tree.as_ref(),
    ));

    CockpitSnapshot {
        engine,
        config,
        pulse,
        benchmark,
        recent_sessions,
        session_tree,
        session_usage,
        model_ttl_estimates,
        transactions,
        write_collisions,
        recent_events,
        update_state,
        quota_alerts,
        orchestrator_active,
        radar_summary,
        os_watchdog,
    }
}

/// Lock-free singleflight prewarm lookup: returns an immediate cache hit if ready, or waits
/// on `in_flight` Condvar (up to `max_wait`) when `(canonical_ws, preset, cur_rev)` is actively
/// compiling in the background so concurrent `hyper_check` calls coalesce instead of contending
/// on `target/` locks.
pub fn lookup_prewarm_coalesced(
    revs: &Mutex<HashMap<String, u64>>,
    cache: &Mutex<HashMap<(String, String), PrewarmedCheck>>,
    in_flight: &InFlightPrewarm,
    workspace: &str,
    preset: &str,
    max_wait: Duration,
) -> Option<PrewarmedCheck> {
    let canonical = fs::canonicalize(workspace)
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| workspace.to_string());
    let cur_rev = revs.lock().ok().and_then(|m| m.get(&canonical).copied())?;

    let check_cache = |expected_rev: u64| -> Option<PrewarmedCheck> {
        let guard = cache.lock().ok()?;
        let item = guard.get(&(canonical.clone(), preset.to_string()))?;
        if item.workspace_rev == expected_rev
            && now_ms().saturating_sub(item.completed_ts_ms) <= 300_000
        {
            Some(item.clone())
        } else {
            None
        }
    };

    if let Some(hit) = check_cache(cur_rev) {
        return Some(hit);
    }

    let flight_key = (canonical.clone(), preset.to_string(), cur_rev);
    let deadline = Instant::now() + max_wait;
    let (lock, cvar) = &**in_flight;
    let mut set = lock.lock().ok()?;
    while set.contains(&flight_key) {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let rem = deadline.duration_since(now);
        let (next_set, timeout_res) = cvar.wait_timeout(set, rem).ok()?;
        set = next_set;
        if timeout_res.timed_out() {
            break;
        }
    }
    drop(set);

    let latest_rev = revs.lock().ok().and_then(|m| m.get(&canonical).copied())?;
    if latest_rev != cur_rev {
        return None;
    }
    check_cache(cur_rev)
}

pub(crate) fn is_active_redline(active: bool, health: HealthLevel) -> bool {
    active && health == HealthLevel::Red
}

pub(crate) fn is_stalled_subagent(active: bool, idle_secs: u64) -> bool {
    active && idle_secs >= STALLED_SUBAGENT_IDLE_SECS
}

pub(crate) fn is_error_loop_subagent(active: bool, consecutive_error_streak: u32) -> bool {
    active && consecutive_error_streak >= SUBAGENT_ERROR_LOOP_THRESHOLD
}

/// Fast O(active_children) count of unhealthy (crash-looping >=3 or silent >=90s) child subagents.
pub fn count_unhealthy_active_children(parent_conv_id: &str, config: &HyperConfig) -> usize {
    if parent_conv_id.trim().is_empty() {
        return 0;
    }
    let children = hyper_core::sessions::discover_active_child_sessions(parent_conv_id);
    if children.is_empty() {
        return 0;
    }
    let now = now_ms();
    let mut bad = 0usize;
    for child in children {
        let idle_secs = now.saturating_sub(child.mtime_ms) / 1000;
        let streak = inspect_transcript_tail(&child.transcript_path, config)
            .map(|p| p.consecutive_error_streak)
            .unwrap_or(0);
        if streak >= 3
            || (idle_secs >= STALLED_SUBAGENT_IDLE_SECS
                && !is_subagent_cleanly_parked(&child.transcript_path))
        {
            bad += 1;
        }
    }
    bad
}

pub(crate) fn is_content_mutation_event(kind: &EventKind) -> bool {
    matches!(
        kind,
        EventKind::Create(_)
            | EventKind::Remove(_)
            | EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Name(_) | ModifyKind::Any)
    )
}

pub(crate) fn is_noisy_watch_path(path: &Path) -> bool {
    let norm = path.to_string_lossy().replace('\\', "/");
    const IGNORED_SEGMENTS: &[&str] = &[
        "/.git/",
        "/target/",
        "/node_modules/",
        "/dist/",
        "/build/",
        "/.next/",
        "/.nuxt/",
        "/.vite/",
        "/.turbo/",
        "/.parcel-cache/",
        "/__pycache__/",
        "/.pytest_cache/",
        "/.mypy_cache/",
        "/.ruff_cache/",
        "/.cache/",
        "/coverage/",
        "/playwright-report/",
        "/test-results/",
        "/.playwright/",
        "/.venv/",
        "/venv/",
        "/tmp/",
        "/output/",
        "/out/",
    ];
    if IGNORED_SEGMENTS.iter().any(|seg| norm.contains(seg)) {
        return true;
    }
    let fname = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    if fname.starts_with(".agy-hyper.") || fname == ".DS_Store" {
        return true;
    }
    const IGNORED_SUFFIXES: &[&str] = &[
        ".swp",
        ".swo",
        ".tmp",
        ".log",
        ".db-wal",
        ".db-shm",
        ".sqlite-wal",
        ".sqlite-shm",
        ".pid",
        ".lock",
    ];
    IGNORED_SUFFIXES.iter().any(|suf| fname.ends_with(suf))
}

pub fn execute_rollback_unlocked(tx_id: &str, force: bool) -> Result<RollbackResult, String> {
    rollback_transaction(&HyperConfig::wal_dir(), tx_id, force).map_err(|e| e.to_string())
}

fn stats_path() -> PathBuf {
    HyperConfig::data_dir().join("stats.json")
}

fn load_stats(path: &Path) -> PersistedStats {
    fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn save_stats(path: &Path, stats: &PersistedStats) {
    if let Some(p) = path.parent() {
        let _ = fs::create_dir_all(p);
    }
    if let Ok(bytes) = serde_json::to_vec(stats) {
        let tmp = path.with_extension("json.tmp");
        if fs::write(&tmp, bytes).is_ok() {
            let _ = fs::rename(&tmp, path);
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn current_rss_mb() -> f64 {
    #[cfg(target_os = "linux")]
    {
        if let Ok(statm) = fs::read_to_string("/proc/self/statm") {
            if let Some(pages) = statm.split_whitespace().nth(1).and_then(|s| s.parse::<u64>().ok()) {
                let page_bytes = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as f64;
                if page_bytes > 0.0 {
                    return (((pages as f64) * page_bytes) / (1024.0 * 1024.0) * 10.0).round() / 10.0;
                }
            }
        }
    }
    #[cfg(target_os = "macos")]
    unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        if libc::getrusage(libc::RUSAGE_SELF, &mut usage) == 0 {
            return ((usage.ru_maxrss as f64) / (1024.0 * 1024.0) * 10.0).round() / 10.0;
        }
    }
    0.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::{AccessKind, CreateKind, DataChange, MetadataKind};

    #[test]
    fn watch_filters_ignore_access_metadata_and_build_artifacts() {
        assert!(!is_content_mutation_event(&EventKind::Access(AccessKind::Any)));
        assert!(!is_content_mutation_event(&EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any))));
        assert!(is_content_mutation_event(&EventKind::Modify(ModifyKind::Data(DataChange::Content))));
        assert!(is_content_mutation_event(&EventKind::Create(CreateKind::File)));

        assert!(is_noisy_watch_path(Path::new("/repo/.vite/deps/chunk.js")));
        assert!(is_noisy_watch_path(Path::new("/repo/playwright-report/index.html")));
        assert!(is_noisy_watch_path(Path::new("/repo/test-results/trace.zip")));
        assert!(is_noisy_watch_path(Path::new("/repo/data/app.db-wal")));
        assert!(is_noisy_watch_path(Path::new("/repo/logs/server.log")));
        assert!(!is_noisy_watch_path(Path::new("/repo/src/main.rs")));
        assert!(!is_noisy_watch_path(Path::new("/repo/apps/web/src/App.tsx")));
    }

    #[test]
    fn completed_redline_subagents_do_not_trigger_active_redline_alert() {
        assert!(is_active_redline(true, HealthLevel::Red));
        assert!(!is_active_redline(false, HealthLevel::Red));
        assert!(!is_active_redline(true, HealthLevel::Yellow));
        assert!(!is_active_redline(true, HealthLevel::Green));
        assert!(!is_active_redline(false, HealthLevel::Green));
    }

    #[test]
    fn stalled_subagent_requires_active_and_90s_silence() {
        assert!(!is_stalled_subagent(true, 89));
        assert!(is_stalled_subagent(true, 90));
        assert!(is_stalled_subagent(true, 300));
        assert!(!is_stalled_subagent(false, 600));
    }

    #[test]
    fn error_loop_subagent_catches_active_retry_loops_even_with_fresh_mtime() {
        assert!(!is_error_loop_subagent(true, 0));
        assert!(!is_error_loop_subagent(true, 1));
        assert!(is_error_loop_subagent(true, 2));
        assert!(is_error_loop_subagent(true, 6));
        assert!(!is_error_loop_subagent(false, 6));
    }

    #[test]
    fn singleflight_prewarm_coalesces_concurrent_waiters_and_clears_on_drop() {
        let ws = "/tmp/fake-singleflight-ws".to_string();
        let preset = "cargo_check".to_string();
        let revs = Arc::new(Mutex::new(HashMap::from([(ws.clone(), 7u64)])));
        let cache: Arc<Mutex<HashMap<(String, String), PrewarmedCheck>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let in_flight: InFlightPrewarm = Arc::new((Mutex::new(HashSet::new()), Condvar::new()));

        // Mark (ws, preset, 7) in-flight and finish asynchronously after 60ms
        let flight_key = (ws.clone(), preset.clone(), 7u64);
        in_flight.0.lock().unwrap().insert(flight_key.clone());
        let guard = InFlightPrewarmGuard {
            coord: in_flight.clone(),
            key: flight_key,
        };
        let cache_writer = cache.clone();
        let ws_writer = ws.clone();
        let preset_writer = preset.clone();
        std::thread::spawn(move || {
            let _guard = guard;
            std::thread::sleep(Duration::from_millis(60));
            cache_writer.lock().unwrap().insert(
                (ws_writer.clone(), preset_writer.clone()),
                PrewarmedCheck {
                    workspace: ws_writer,
                    preset: preset_writer,
                    workspace_rev: 7,
                    command_display: "cargo check".into(),
                    exit_code: 0,
                    duration_ms: 1450,
                    total_output_bytes: 42,
                    summary_lines: vec!["Finished `dev` profile".into()],
                    toc_hint: None,
                    truncated: false,
                    spill_handle: None,
                    completed_ts_ms: now_ms(),
                },
            );
        });

        // Two concurrent callers wait on the same in-flight prewarm and both receive the finished result
        let mut waiters = Vec::new();
        for _ in 0..2 {
            let r = revs.clone();
            let c = cache.clone();
            let f = in_flight.clone();
            let w = ws.clone();
            let p = preset.clone();
            waiters.push(std::thread::spawn(move || {
                lookup_prewarm_coalesced(&r, &c, &f, &w, &p, Duration::from_secs(3))
            }));
        }
        for handle in waiters {
            let hit = handle.join().unwrap().expect("expected coalesced prewarm hit");
            assert_eq!(hit.workspace_rev, 7);
            assert_eq!(hit.duration_ms, 1450);
        }
        assert!(in_flight.0.lock().unwrap().is_empty());

        // RAII guard also clears in-flight set and wakes waiters on early return / error
        let err_key = (ws.clone(), preset.clone(), 8u64);
        revs.lock().unwrap().insert(ws.clone(), 8);
        in_flight.0.lock().unwrap().insert(err_key.clone());
        let err_guard = InFlightPrewarmGuard {
            coord: in_flight.clone(),
            key: err_key,
        };
        std::thread::spawn(move || {
            let _g = err_guard;
            std::thread::sleep(Duration::from_millis(20));
            // Early return without inserting into cache
        });
        let t0 = Instant::now();
        let miss = lookup_prewarm_coalesced(&revs, &cache, &in_flight, &ws, &preset, Duration::from_secs(3));
        assert!(miss.is_none());
        assert!(t0.elapsed() < Duration::from_secs(1));
        assert!(in_flight.0.lock().unwrap().is_empty());
    }

    #[test]
    fn per_file_ast_cache_invalidation_preserves_siblings_and_supports_broad_fallback() {
        let tmp = std::env::temp_dir().join(format!(
            "agy-hyper-per-file-ast-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        let ws_a = tmp.join("ws_a");
        let ws_b = tmp.join("ws_b");
        fs::create_dir_all(ws_a.join("src")).unwrap();
        fs::create_dir_all(ws_b.join("src")).unwrap();
        fs::write(
            ws_a.join("src/mod_a.rs"),
            "pub fn compute_a(v: u32) -> u32 {\n    v + 1\n}\n",
        )
        .unwrap();
        fs::write(
            ws_a.join("src/mod_a_sib.rs"),
            "pub fn compute_sib(v: u32) -> u32 {\n    v + 3\n}\n",
        )
        .unwrap();
        fs::write(
            ws_b.join("src/mod_b.rs"),
            "pub fn compute_b(v: u32) -> u32 {\n    v + 9\n}\n",
        )
        .unwrap();

        let mut state = DaemonState::new();
        state.config.allow_outside_workspace = false;
        state.config.block_secret_files = true;
        let ws_a_str = ws_a.to_str().unwrap();
        let ws_b_str = ws_b.to_str().unwrap();

        let req_a = ContextPackRequest {
            query: Some("compute_a".into()),
            focus_paths: vec!["src/mod_a.rs".into()],
            symbols: vec!["compute_a".into()],
            include_outlines: true,
            include_git: false,
            max_bytes: 8200,
        };
        let req_sib = ContextPackRequest {
            query: Some("compute_sib".into()),
            focus_paths: vec!["src/mod_a_sib.rs".into()],
            symbols: vec!["compute_sib".into()],
            include_outlines: true,
            include_git: false,
            max_bytes: 8200,
        };
        let req_b = ContextPackRequest {
            query: Some("compute_b".into()),
            focus_paths: vec!["src/mod_b.rs".into()],
            symbols: vec!["compute_b".into()],
            include_outlines: true,
            include_git: false,
            max_bytes: 8200,
        };

        // Populate AST cache for mod_a, mod_a_sib, and ws_b/mod_b.
        let (_, hit_a1) = state.pack_context(ws_a_str, &req_a).unwrap();
        let (_, hit_s1) = state.pack_context(ws_a_str, &req_sib).unwrap();
        let (_, hit_b1) = state.pack_context(ws_b_str, &req_b).unwrap();
        assert!(!hit_a1 && !hit_s1 && !hit_b1);
        let asts_before = state.cache_entry_counts().1;
        assert!(asts_before >= 3);
        let status = state.engine_status();
        assert_eq!(status.pack_cache_hits, 0);
        assert_eq!(status.pack_cache_misses, 0);

        // 1. Per-file invalidation removes ONLY src/mod_a.rs, keeping src/mod_a_sib.rs and ws_b cached.
        fs::write(
            ws_a.join("src/mod_a.rs"),
            "pub fn compute_a(v: u32) -> u32 {\n    v + 2\n}\n",
        )
        .unwrap();
        state.notify_write_paths(ws_a_str, &["src/mod_a.rs".into()]);
        assert_eq!(
            state.cache_entry_counts().1,
            asts_before - 1,
            "per-file write must evict only the modified file from ast_cache"
        );

        let hits_before_sib = state.ast_cache.hits;
        let _ = state.pack_context(ws_a_str, &req_sib).unwrap();
        assert!(
            state.ast_cache.hits > hits_before_sib,
            "unmodified sibling src/mod_a_sib.rs must remain cached in ast_cache"
        );
        let (pack_a2, _) = state.pack_context(ws_a_str, &req_a).unwrap();
        assert!(pack_a2.compact_markdown.contains("v + 2"));

        // 2. Per-file wal_capture event removes only the listed path.
        let asts_before_wal = state.cache_entry_counts().1;
        state.record_event_with_paths(
            "wal_capture".into(),
            Some(ws_a_str.to_string()),
            vec!["src/mod_a.rs".into()],
            1,
            0,
            0,
            "captured edit_file".into(),
            false,
        );
        assert_eq!(state.cache_entry_counts().1, asts_before_wal - 1);

        // 3. Rollback event invalidates only restored_files, preserving siblings.
        let _ = state.pack_context(ws_a_str, &req_a).unwrap();
        let asts_before_rb = state.cache_entry_counts().1;
        state.record_rollback(
            "tx_test_1",
            &RollbackResult {
                tx_id: "tx_test_1".into(),
                workspace_root: ws_a_str.to_string(),
                restored_files: vec!["src/mod_a.rs".into()],
                removed_created_files: vec![],
                skipped_or_conflicts: vec![],
            },
        );
        assert_eq!(state.cache_entry_counts().1, asts_before_rb - 1);

        // 4. Broad directory invalidation (empty paths) clears the workspace's ast_cache entries while keeping ws_b.
        let _ = state.pack_context(ws_a_str, &req_a).unwrap();
        state.notify_write(ws_a_str);
        assert_eq!(state.cache_entry_counts().1, 1);

        // Workspace-less rollback clears all remaining entries.
        state.record_rollback(
            "tx_test_2",
            &RollbackResult {
                tx_id: "tx_test_2".into(),
                workspace_root: String::new(),
                restored_files: vec![],
                removed_created_files: vec![],
                skipped_or_conflicts: vec![],
            },
        );
        assert_eq!(state.cache_entry_counts().1, 0);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn watch_workspace_rejects_temp_and_missing_dirs_prunes_and_evicts_true_lru() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "agy-hyper-watch-lru-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp_dir);
        fs::create_dir_all(&tmp_dir).unwrap();
        let mut state = DaemonState::new();

        // 1. Rejects temp directories, non-existent directories, root `/`, and `$HOME`.
        assert_eq!(state.watch_workspace(tmp_dir.to_str().unwrap()), 0);
        assert_eq!(state.watch_workspace("/tmp"), 0);
        assert_eq!(state.watch_workspace("/nonexistent-agy-hyper-dir-xyz"), 0);
        assert_eq!(state.bump_workspace_rev(tmp_dir.to_str().unwrap()), 0);
        assert_eq!(state.bump_workspace_rev("/nonexistent-agy-hyper-dir-xyz"), 0);
        #[cfg(unix)]
        assert_eq!(state.watch_workspace("/"), 0);
        if let Some(home) = dirs::home_dir() {
            assert_eq!(state.watch_workspace(&home.display().to_string()), 0);
        }
        assert!(state.watchers.is_empty());
        assert!(state.workspace_revs.lock().unwrap().is_empty());

        // 2. True LRU eviction at MAX_WATCHED_WORKSPACES = 8 (touching #0 before #8 keeps #0 and evicts #1).
        let mut dirs_vec = Vec::new();
        for i in 0..9 {
            let d = tmp_dir.join(format!("ws_{}", i));
            fs::create_dir_all(&d).unwrap();
            dirs_vec.push(d);
        }
        for d in &dirs_vec[..8] {
            let rev = state.watch_workspace_with_temp_policy(d.to_str().unwrap(), true);
            assert_eq!(rev, 1);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(state.watchers.len(), MAX_WATCHED_WORKSPACES);
        // Touch ws_0 so ws_1 becomes least-recently-used.
        std::thread::sleep(Duration::from_millis(2));
        let _ = state.watch_workspace_with_temp_policy(dirs_vec[0].to_str().unwrap(), true);
        std::thread::sleep(Duration::from_millis(2));
        // Insert ws_8 -> must evict ws_1, keeping ws_0.
        let _ = state.watch_workspace_with_temp_policy(dirs_vec[8].to_str().unwrap(), true);
        assert_eq!(state.watchers.len(), MAX_WATCHED_WORKSPACES);

        let canon_0 = canonical_or_raw(&dirs_vec[0]).display().to_string();
        let canon_1 = canonical_or_raw(&dirs_vec[1]).display().to_string();
        let canon_8 = canonical_or_raw(&dirs_vec[8]).display().to_string();
        assert!(state.watchers.contains_key(&canon_0), "recently accessed ws_0 must stay");
        assert!(!state.watchers.contains_key(&canon_1), "LRU ws_1 must be evicted");
        assert!(state.watchers.contains_key(&canon_8), "new ws_8 must be present");

        // 3. Deleting a directory prunes it from workspace_revs and watchers cleanly.
        fs::remove_dir_all(&dirs_vec[0]).unwrap();
        state.prune_and_cap_workspace_revs_with_temp_policy(true);
        assert!(!state.watchers.contains_key(&canon_0));
        assert!(!state.workspace_revs.lock().unwrap().contains_key(&canon_0));

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn evaluates_live_quota_alerts_and_deserializes_legacy_cockpit_snapshot() {
        use hyper_core::bench::{ModelSwitchEvent, SessionSplitStats};

        let pulse = TranscriptPulse {
            conversation_id: "conv-bleed-1".into(),
            model: Some("gemini-4-neon-xhigh".into()),
            zero_cache_streak: 3,
            zero_cache_input_tokens: 95_000,
            four_x_agent_risk: true,
            four_x_agent_evidence: Some("custom agent flag `--agent reviewer`".into()),
            quota_remaining_pct: Some(15.0),
            banked_reset_ready: true,
            ..Default::default()
        };
        let bench = SessionBenchmark {
            split_stats: SessionSplitStats {
                primary_model: Some("gemini-4-neon-xhigh".into()),
                model_switches: vec![ModelSwitchEvent {
                    step_index: 4,
                    from_model: "gemini-4-neon".into(),
                    to_model: "gemini-4-carbon".into(),
                    from_raw_model: "gemini-4-neon-xhigh".into(),
                    to_raw_model: "gemini-4-carbon-medium".into(),
                    same_family: false,
                    is_orchestrator_transition: false,
                    prev_cache_hit_ratio: 0.94,
                    post_cache_hit_ratio: 0.04,
                    cache_drop_ratio: 0.90,
                    uncached_input_tokens: 80_000,
                    prompt_tokens: 84_000,
                }],
                ..Default::default()
            },
            ..Default::default()
        };

        // Fallback to transcript quota_remaining_pct when no fresh live CLI reading exists.
        let (alerts, orch_active) = evaluate_live_quota_alerts(Some(&pulse), Some(&bench), None, None);
        assert!(!orch_active);
        let codes: Vec<&str> = alerts.iter().map(|a| a.code.as_str()).collect();
        assert!(codes.contains(&"zero_cache_streak"));
        assert!(codes.contains(&"four_x_agent_risk"));
        assert!(codes.contains(&"split_cache_drop"));
        assert!(codes.contains(&"banked_reset_ready"));
        assert_eq!(alerts[0].severity, "critical");

        // Exhausted Claude/GPT bucket (0%) + stale transcript 6% MUST NOT trigger Low quota on active Gemini (95%) session!
        let mut stale_pulse = pulse.clone();
        stale_pulse.quota_remaining_pct = Some(6.0);
        let live_quota = LiveQuotaSnapshot {
            remaining_pct: Some(0.0),
            family_remaining_pct: HashMap::from([
                ("gemini".to_string(), 95.0),
                ("claude-gpt".to_string(), 0.0),
            ]),
        };
        let (gem_alerts, _) =
            evaluate_live_quota_alerts(Some(&stale_pulse), Some(&bench), None, Some(&live_quota));
        assert!(
            !gem_alerts.iter().any(|a| a.code == "banked_reset_ready"),
            "active Gemini 95% must override stale 6% and exhausted Claude/GPT 0%"
        );

        // Active Claude session with 0% claude-gpt bucket DOES trigger Low quota.
        let mut claude_pulse = stale_pulse.clone();
        claude_pulse.model = Some("claude-sonnet-4".into());
        let (claude_alerts, _) =
            evaluate_live_quota_alerts(Some(&claude_pulse), None, None, Some(&live_quota));
        let low_q = claude_alerts
            .iter()
            .find(|a| a.code == "banked_reset_ready")
            .expect("active Claude 0% must trigger banked_reset_ready");
        assert_eq!(low_q.metric_value, Some(0.0));

        // Freshly reset overall live quota (95%) clears stale transcript 6% alert.
        let reset_quota = LiveQuotaSnapshot {
            remaining_pct: Some(95.0),
            family_remaining_pct: HashMap::new(),
        };
        let (reset_alerts, _) =
            evaluate_live_quota_alerts(Some(&stale_pulse), None, None, Some(&reset_quota));
        assert!(!reset_alerts.iter().any(|a| a.code == "banked_reset_ready"));

        // DaemonState live quota storage preserves family map across StatuslinePulse updates.
        let ds = DaemonState::new();
        ds.record_live_quota(
            Some(0.0),
            HashMap::from([
                ("gemini".to_string(), 95.0),
                ("claude-gpt".to_string(), 0.0),
            ]),
        );
        ds.record_reported_quota(0.0);
        let stored = ds.recent_live_quota().unwrap();
        assert_eq!(stored.family_remaining_pct.get("gemini"), Some(&95.0));

        // Orchestrator session emits info `orchestrator_active` and no false-positive `split_cache_drop`.
        let orch_pulse = TranscriptPulse {
            conversation_id: "conv-orch-1".into(),
            model: Some("gemini-pro-orchestrator-argon".into()),
            orchestrator_active: true,
            orchestrator_evidence: Some("orchestrator model gemini-pro-orchestrator-argon".into()),
            ..Default::default()
        };
        let orch_bench = SessionBenchmark {
            split_stats: SessionSplitStats {
                primary_model: Some("gemini-pro-orchestrator-argon".into()),
                orchestrator_active: true,
                orchestrator_transition_count: 2,
                model_switches: vec![ModelSwitchEvent {
                    step_index: 3,
                    from_model: "gemini-pro-orchestrator-argon".into(),
                    to_model: "gemini-4-hydrogen".into(),
                    from_raw_model: "gemini-pro-orchestrator-argon".into(),
                    to_raw_model: "gemini-4-hydrogen-low".into(),
                    same_family: false,
                    is_orchestrator_transition: true,
                    prev_cache_hit_ratio: 0.92,
                    post_cache_hit_ratio: 0.10,
                    cache_drop_ratio: 0.82,
                    uncached_input_tokens: 60_000,
                    prompt_tokens: 65_000,
                }],
                ..Default::default()
            },
            ..Default::default()
        };
        let orch_live = LiveQuotaSnapshot {
            remaining_pct: Some(18.0),
            family_remaining_pct: HashMap::new(),
        };
        let (orch_alerts, is_orch) =
            evaluate_live_quota_alerts(Some(&orch_pulse), Some(&orch_bench), None, Some(&orch_live));
        assert!(is_orch);
        assert!(orch_alerts.iter().any(|a| a.code == "orchestrator_active" && a.severity == "info"));
        assert!(orch_alerts.iter().any(|a| a.code == "banked_reset_ready" && a.severity == "info"));
        assert!(!orch_alerts.iter().any(|a| a.code == "split_cache_drop"));

        // Backwards compatibility: legacy CockpitSnapshot JSON without new v0.6.1 fields deserializes cleanly.
        let legacy_snap = serde_json::json!({
            "engine": EngineStatus {
                pid: 1,
                version: "0.6.0".into(),
                uptime_secs: 10,
                rss_mb: 12.0,
                active_workspaces: vec![],
                handles_cached: 0,
                prewarm_cached: 0,
                ast_cache_entries: 0,
                ast_cache_hits: 0,
                ast_cache_misses: 0,
                pack_cache_hits: 0,
                pack_cache_misses: 0,
                tool_counts: HashMap::new(),
                total_calls: 0,
                total_saved_ms: 0,
                total_turns_saved: 0,
                blocked_security_events: 0,
                avg_tool_latency_ms: 0.0,
            },
            "config": HyperConfig::default(),
            "pulse": null,
            "benchmark": null,
            "recent_sessions": [],
            "transactions": [],
            "recent_events": []
        });
        let parsed: CockpitSnapshot = serde_json::from_value(legacy_snap).unwrap();
        assert!(parsed.quota_alerts.is_empty());
        assert!(!parsed.orchestrator_active);
        assert!(parsed.radar_summary.is_none());
    }
}
