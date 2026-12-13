use crate::protocol::{AuditEvent, DrillOutput, EngineStatus, HandleStored, PrewarmedCheck};
use hyper_core::bench::{analyze_transcript, SessionBenchmark};
use hyper_core::config::{truncate_utf8_bytes, HyperConfig, Profile};
use hyper_core::context_pack::{
    build_context_pack_with_cache, AstOutlineCache, ContextPackRequest, ContextPackResult,
};
use hyper_core::jail::WorkspaceJail;
use hyper_core::os_watchdog::{OsDiskTracker, OsWatchdogSummary};
use hyper_core::usage::{default_brain_dirs, now_epoch_ms, ModelTtlEstimate, UsageLedger, UsageWindow, UsageWindowReport};
use hyper_core::wal::RollbackResult;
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

mod alerts;
mod snapshot;
#[cfg(test)]
mod tests;

pub use alerts::*;
pub use snapshot::*;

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

