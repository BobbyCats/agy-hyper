mod agy;
mod codex;
mod heuristic;

pub use agy::{
    build_namer_cli_args, discover_all_local_ls, discover_all_local_ls_in, discover_local_ls,
    discover_local_ls_in, get_conversation, load_active_agy_titles,
    load_active_agy_titles_from_db, post_connect_json, update_conversation, LsConversation,
    LsEndpoint,
};
pub use codex::discover_unmanaged_recent_codex_sessions;
pub use heuristic::{
    compute_substantive_fingerprint, disambiguate_duplicate_title, extract_namer_turns,
    is_bare_slash_uuid_or_url, is_trivial_warmup_text, mmdd_from_rfc3339,
    normalize_and_validate_candidate, synthesize_fallback_title, validate_title_candidate,
};

use agy::{
    invoke_agy_namer_cli, resolve_summaries_db_path, restore_db_timestamps_if_drifted,
    snapshot_db_timestamps,
};
use codex::process_codex_session_naming_with_options;
use heuristic::build_namer_prompt;

use crate::config::{sanitize_id, HyperConfig};
use crate::sessions::{decode_workspace_uris, is_subagent_conversation, percent_decode_utf8};
use crate::sqlite_util::{run_sqlite_readonly_tsv, run_sqlite_write_bounded};
use crate::transcript::resolve_transcript_path;
use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) const NAMER_SQLITE_TIMEOUT_MS: u64 = 900;

pub const ALLOWED_TITLE_EMOJIS: &[&str] = &["🎬", "🧩", "🔎", "📝", "📊", "🎨", "⚙️", "💬"];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionRegistry {
    pub version: u32,
    pub default_code: String,
    pub rules: Vec<SessionRegistryRule>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionRegistryRule {
    pub id: String,
    pub code: String,
    pub tag: String,
    pub group: String,
    pub path_prefixes: Vec<String>,
    pub keywords: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedIdentity {
    pub rule_id: Option<String>,
    pub prefix: Option<String>,
    pub tag: Option<String>,
    pub group: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionTitleState {
    pub conversation_id: String,
    pub locked_manual: bool,
    pub lock_reason: Option<String>,
    pub last_auto_title: String,
    pub last_fingerprint: String,
    pub consecutive_trivial_skips: u32,
    pub updated_at_ms: u64,
    #[serde(default)]
    pub consecutive_failures: u32,
    #[serde(default)]
    pub last_failed_fingerprint: String,
    #[serde(default)]
    pub backoff_until_ms: u64,
    #[serde(default)]
    pub last_error: Option<String>,
}

fn failure_backoff_ms(consecutive_failures: u32) -> u64 {
    match consecutive_failures {
        0 => 0,
        1 => 120_000,   // 2m
        2 => 300_000,   // 5m
        3 => 900_000,   // 15m
        _ => 3_600_000, // 60m cap
    }
}

pub(crate) fn is_in_failure_backoff(
    state: &SessionTitleState,
    fingerprint: Option<&str>,
    now_ms: u64,
    force: bool,
) -> bool {
    if force {
        return false;
    }
    if state.backoff_until_ms > now_ms {
        return true;
    }
    if let Some(fp) = fingerprint {
        if state.consecutive_failures >= 3
            && !state.last_failed_fingerprint.is_empty()
            && state.last_failed_fingerprint == fp
        {
            return true;
        }
    }
    false
}

pub(crate) fn record_namer_failure(
    state: &mut SessionTitleState,
    fingerprint: &str,
    err_msg: &str,
    now_ms: u64,
) {
    state.consecutive_failures = state.consecutive_failures.saturating_add(1);
    state.last_failed_fingerprint = fingerprint.to_string();
    state.backoff_until_ms = now_ms.saturating_add(failure_backoff_ms(state.consecutive_failures));
    state.last_error = Some(err_msg.chars().take(240).collect());
    state.updated_at_ms = now_ms;
}

pub(crate) fn clear_namer_failure(state: &mut SessionTitleState) {
    state.consecutive_failures = 0;
    state.last_failed_fingerprint.clear();
    state.backoff_until_ms = 0;
    state.last_error = None;
}

#[derive(Debug, Clone)]
pub struct NamerTurn {
    pub user_text: String,
    pub assistant_text: String,
    pub is_trivial_confirmation: bool,
    pub is_bare_handoff_without_reply: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ExtractedTranscript {
    pub turns: Vec<NamerTurn>,
    pub is_delegated_subagent: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum NamingOutcome {
    Renamed { title: String },
    Kept { title: String, reason: String },
    LockedManual { reason: String },
    Skipped { reason: String },
}

pub(crate) fn now_epoch_ms_u64() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Pure-Rust standard SHA-256 (FIPS 180-4) hex digest for turn-window fingerprinting.
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity(data.len() + 72);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0x00);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = String::with_capacity(64);
    for word in h {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{:08x}", word);
    }
    out
}

pub fn load_session_registry() -> Option<SessionRegistry> {
    load_session_registry_from(&HyperConfig::session_registry_path())
}

pub fn load_session_registry_from(path: &Path) -> Option<SessionRegistry> {
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str::<SessionRegistry>(&raw).ok()
}

pub(crate) fn normalize_ws_candidate(raw: &str) -> (String, String) {
    let stripped = raw.trim().strip_prefix("file://").unwrap_or(raw.trim());
    let clean_raw = stripped.trim_end_matches('/').to_string();
    let decoded = percent_decode_utf8(&clean_raw)
        .trim_end_matches('/')
        .to_string();
    (clean_raw, decoded)
}

fn path_matches_prefix(path: &str, prefix: &str) -> bool {
    let p = path.trim_end_matches('/');
    let pref = prefix.trim().trim_end_matches('/');
    if p.is_empty() || pref.is_empty() {
        return false;
    }
    if p == pref {
        return true;
    }
    if pref.ends_with(['-', '_']) {
        return p.starts_with(pref);
    }
    p.strip_prefix(pref)
        .is_some_and(|rest| rest.starts_with('/') || rest.starts_with('\\'))
}

fn is_broad_or_home_path(path: &str, home_dir: Option<&Path>) -> bool {
    let trimmed = path.trim().trim_end_matches('/');
    if trimmed.is_empty() || trimmed == "/" {
        return true;
    }
    let p = Path::new(trimmed);
    if p.parent().is_none() {
        return true;
    }
    if let Some(h) = home_dir {
        let h_str = h.to_string_lossy();
        let h_clean = h_str.trim_end_matches('/');
        if trimmed == h_clean {
            return true;
        }
        if let (Ok(cp), Ok(ch)) = (fs::canonicalize(p), fs::canonicalize(h)) {
            if cp == ch {
                return true;
            }
        }
    }
    false
}

/// Resolve optional business prefix, tag, and group from `<DATA_DIR>/session_registry.json`,
/// gracefully falling back to workspace directory basename when `session_registry.json` is absent
/// or when opening an unregistered repository directory.
pub fn resolve_session_identity(
    registry: Option<&SessionRegistry>,
    workspace_paths: &[String],
    user_text: &str,
    project_id: &str,
    home_dir: Option<&Path>,
) -> ResolvedIdentity {
    let normalized_ws: Vec<(String, String)> = workspace_paths
        .iter()
        .filter(|s| !s.trim().is_empty())
        .map(|s| normalize_ws_candidate(s))
        .collect();

    if let Some(reg) = registry {
        // 1. Longest `path_prefixes` match across workspacePaths / cwd (both decoded & raw forms).
        let mut best_path_match: Option<(&SessionRegistryRule, usize)> = None;
        for rule in &reg.rules {
            for raw_pref in &rule.path_prefixes {
                let (pref_raw, pref_dec) = normalize_ws_candidate(raw_pref);
                for (ws_raw, ws_dec) in &normalized_ws {
                    for (cand_p, cand_pref) in [
                        (ws_dec.as_str(), pref_dec.as_str()),
                        (ws_raw.as_str(), pref_raw.as_str()),
                        (ws_raw.as_str(), pref_dec.as_str()),
                    ] {
                        if path_matches_prefix(cand_p, cand_pref) {
                            let score = cand_pref.len();
                            if best_path_match.is_none_or(|(_, best)| score > best) {
                                best_path_match = Some((rule, score));
                            }
                        }
                    }
                }
            }
        }
        if let Some((rule, _)) = best_path_match {
            let code = (!rule.code.trim().is_empty()).then(|| rule.code.trim().to_string());
            let group = if !rule.group.trim().is_empty() {
                Some(rule.group.trim().to_string())
            } else {
                code.clone()
            };
            let tag = (!rule.tag.trim().is_empty()).then(|| rule.tag.trim().to_string());
            return ResolvedIdentity {
                rule_id: (!rule.id.trim().is_empty()).then(|| rule.id.trim().to_string()),
                prefix: code,
                tag,
                group,
            };
        }

        // 2. Keyword match in user text when in $HOME, root, empty workspace, `outside-of-project`,
        //    or transient worktree/scratch paths outside canonical project roots.
        let is_transient_scratch = normalized_ws.iter().any(|(_, dec)| {
            dec.contains("/.codex/worktrees/")
                || dec.contains("/bridge-worktrees/")
                || dec.contains("/Documents/Codex")
        });
        let is_unscoped = normalized_ws.is_empty()
            || is_transient_scratch
            || project_id.trim().eq_ignore_ascii_case("outside-of-project")
            || normalized_ws
                .iter()
                .all(|(_, dec)| is_broad_or_home_path(dec, home_dir));

        if is_unscoped && !user_text.trim().is_empty() {
            let lowered_text = user_text.to_lowercase();
            let mut best_kw: Option<(&SessionRegistryRule, usize, usize)> = None;
            for rule in &reg.rules {
                let mut hits = 0usize;
                let mut longest = 0usize;
                for kw in &rule.keywords {
                    let clean_kw = kw.trim().to_lowercase();
                    if !clean_kw.is_empty() && lowered_text.contains(&clean_kw) {
                        hits += 1;
                        longest = longest.max(clean_kw.chars().count());
                    }
                }
                if hits > 0 && best_kw.is_none_or(|(_, bh, bl)| (hits, longest) > (bh, bl)) {
                    best_kw = Some((rule, hits, longest));
                }
            }
            if let Some((rule, _, _)) = best_kw {
                let code = (!rule.code.trim().is_empty()).then(|| rule.code.trim().to_string());
                let group = if !rule.group.trim().is_empty() {
                    Some(rule.group.trim().to_string())
                } else {
                    code.clone()
                };
                let tag = (!rule.tag.trim().is_empty()).then(|| rule.tag.trim().to_string());
                return ResolvedIdentity {
                    rule_id: (!rule.id.trim().is_empty()).then(|| rule.id.trim().to_string()),
                    prefix: code,
                    tag,
                    group,
                };
            }
        }

        if is_unscoped && !reg.default_code.trim().is_empty() {
            let def = reg.default_code.trim().to_string();
            return ResolvedIdentity {
                rule_id: None,
                prefix: Some(def.clone()),
                tag: None,
                group: Some(def),
            };
        }
    }

    // 3. Graceful fallback to workspace directory basename when non-home directory is available.
    for (_, dec) in &normalized_ws {
        if !is_broad_or_home_path(dec, home_dir) {
            if let Some(base) = Path::new(dec)
                .file_name()
                .and_then(|s| s.to_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return ResolvedIdentity {
                    rule_id: None,
                    prefix: Some(base.to_string()),
                    tag: None,
                    group: Some(base.to_string()),
                };
            }
        }
    }

    ResolvedIdentity::default()
}

pub fn merge_managed_tags(existing_tags: &[String], registry_tag: Option<&str>) -> Vec<String> {
    let mut out: Vec<String> = existing_tags
        .iter()
        .map(|t| t.trim())
        .filter(|t| !t.is_empty() && *t != "namer:auto" && !t.starts_with("biz:"))
        .map(String::from)
        .collect();
    if !out.iter().any(|t| t == "namer:auto") {
        out.push("namer:auto".to_string());
    }
    if let Some(rt) = registry_tag.map(str::trim).filter(|s| !s.is_empty()) {
        if !out.iter().any(|t| t == rt) {
            out.push(rt.to_string());
        }
    }
    out
}

pub fn title_state_path(titles_dir: &Path, conversation_id: &str) -> Option<PathBuf> {
    let safe = sanitize_id(conversation_id)?;
    Some(titles_dir.join(format!("{}.json", safe)))
}

pub fn load_title_state(titles_dir: &Path, conversation_id: &str) -> SessionTitleState {
    let Some(path) = title_state_path(titles_dir, conversation_id) else {
        return SessionTitleState {
            conversation_id: conversation_id.to_string(),
            ..Default::default()
        };
    };
    fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<SessionTitleState>(&raw).ok())
        .map(|mut st| {
            if st.conversation_id.is_empty() {
                st.conversation_id = conversation_id.to_string();
            }
            st
        })
        .unwrap_or_else(|| SessionTitleState {
            conversation_id: conversation_id.to_string(),
            ..Default::default()
        })
}

pub fn save_title_state(titles_dir: &Path, state: &SessionTitleState) -> Result<()> {
    let Some(path) = title_state_path(titles_dir, &state.conversation_id) else {
        return Err(anyhow!("invalid conversation_id"));
    };
    fs::create_dir_all(titles_dir)?;
    let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
    let body = serde_json::to_vec_pretty(state)?;
    fs::write(&tmp, &body)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }
    fs::rename(&tmp, &path)?;
    Ok(())
}

/// Provenance & manual-title lock state machine:
/// - Honors `"namer:manual"` tag immediately.
/// - On Turn 1 (when `last_auto_title` is empty), does NOT treat Antigravity's built-in auto-title
///   as manual unless `"namer:manual"` is set.
/// - Once `last_auto_title` is established, any external non-empty change to `annotations.title`
///   permanently sets `locked_manual = true`.
pub fn evaluate_manual_lock(
    state: &mut SessionTitleState,
    current_title: &str,
    current_tags: &[String],
) -> bool {
    if state.locked_manual {
        return true;
    }
    if current_tags.iter().any(|t| t.trim() == "namer:manual") {
        state.locked_manual = true;
        state.lock_reason = Some("tag:namer:manual".to_string());
        state.updated_at_ms = now_epoch_ms_u64();
        return true;
    }
    let cur = current_title.trim();
    let prev_auto = state.last_auto_title.trim();
    if !prev_auto.is_empty() && !cur.is_empty() && cur != prev_auto {
        state.locked_manual = true;
        state.lock_reason = Some("manual_title_override".to_string());
        state.updated_at_ms = now_epoch_ms_u64();
        return true;
    }
    false
}

/// Fast `<1ms` read-only scan of recent top-level Antigravity conversations whose current title
/// does NOT yet conform to `<Emoji> <Object>｜<Goal>` and is not manually locked.
/// Enables automatic Turn-1 / `/swarm` naming from the 3s radar loop and 1-click batch sync.
pub fn discover_unmanaged_recent_agy_sessions(limit: usize) -> Vec<(String, Vec<String>)> {
    let Some(db_path) = resolve_summaries_db_path() else {
        return Vec::new();
    };
    let cap = limit.clamp(1, 64);
    let sql = format!(
        "SELECT conversation_id, replace(replace(coalesce(title, ''), char(9), ' '), char(10), ' '), replace(coalesce(workspace_uris, ''), char(9), ' '), coalesce(step_count, 0) FROM conversation_summaries WHERE nesting_depth = 0 AND coalesce(parent_conversation_id, '') = '' AND coalesce(agent_name, '') = '' AND coalesce(killed, 0) = 0 AND coalesce(project_id, '') != 'default-cli-project' ORDER BY last_modified_time DESC LIMIT {};",
        cap * 3
    );
    let Some(stdout) = run_sqlite_readonly_tsv(&db_path, &sql, NAMER_SQLITE_TIMEOUT_MS) else {
        return Vec::new();
    };

    let titles_dir = HyperConfig::session_titles_dir();
    let now_ms = now_epoch_ms_u64();
    let mut results = Vec::new();
    for line in stdout.lines() {
        if results.len() >= cap {
            break;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 4 {
            continue;
        }
        let Some(cid) = sanitize_id(cols[0].trim()) else {
            continue;
        };
        let title = cols[1].trim();
        let ws = decode_workspace_uris(cols[2].trim());
        let steps = cols[3].trim().parse::<i64>().unwrap_or(0);
        if steps < 2 {
            continue;
        }
        if ws.iter().any(|w| w.contains("/agy-hyper-namer-")) {
            continue;
        }
        if !title.is_empty() && validate_title_candidate(title).is_ok() {
            continue;
        }
        let st = load_title_state(&titles_dir, cid);
        if st.locked_manual || is_in_failure_backoff(&st, None, now_ms, false) {
            continue;
        }
        if !st.last_auto_title.is_empty() && !title.is_empty() && title != st.last_auto_title {
            continue;
        }
        results.push((cid.to_string(), ws));
    }
    if results.len() < cap {
        let codex_rem = (cap - results.len()).max(4);
        results.extend(discover_unmanaged_recent_codex_sessions(codex_rem));
    }
    results
}

/// Execute the full coalesced session naming pipeline for one top-level conversation.
pub fn process_session_stop(
    cfg: &HyperConfig,
    conversation_id: &str,
    explicit_transcript_path: Option<&str>,
    workspace_hints: &[String],
) -> Result<NamingOutcome> {
    process_session_naming_with_options(
        cfg,
        conversation_id,
        explicit_transcript_path,
        workspace_hints,
        false,
    )
}

pub fn process_session_naming_with_options(
    cfg: &HyperConfig,
    conversation_id: &str,
    explicit_transcript_path: Option<&str>,
    workspace_hints: &[String],
    force: bool,
) -> Result<NamingOutcome> {
    if let Some(codex_tid) = conversation_id.trim().strip_prefix("codex:") {
        return process_codex_session_naming_with_options(cfg, codex_tid, workspace_hints, force);
    }
    if !force && !cfg.session_naming.enabled {
        return Ok(NamingOutcome::Skipped {
            reason: "disabled".into(),
        });
    }
    let Some(cid) = sanitize_id(conversation_id) else {
        return Ok(NamingOutcome::Skipped {
            reason: "invalid_id".into(),
        });
    };

    // 1. Filter out child / subagent / `run_workflow` sessions via SQLite summary metadata.
    if is_subagent_conversation(cid) {
        return Ok(NamingOutcome::Skipped {
            reason: "subagent_db".into(),
        });
    }

    // 2. Probe all active Language Servers (`<0.1ms` discovery + `~1ms` RPC); if the conversation
    // belongs to a closed workspace (not loaded in any live LS), fall back to SQLite summary metadata.
    let mut live_ep: Option<LsEndpoint> = None;
    let mut conv_opt: Option<LsConversation> = None;
    for cand_ep in discover_all_local_ls() {
        if let Ok(c) = get_conversation(&cand_ep, cid) {
            live_ep = Some(cand_ep);
            conv_opt = Some(c);
            break;
        }
    }
    let esc_cid = cid.replace('\'', "''");
    let conv = if let Some(c) = conv_opt {
        c
    } else if let Some(db_path) = resolve_summaries_db_path() {
        let q = format!(
            "SELECT replace(replace(coalesce(title, ''), char(9), ' '), char(10), ' '), coalesce(parent_conversation_id, ''), coalesce(killed, 0), coalesce(last_user_input_time, '') FROM conversation_summaries WHERE conversation_id = '{}' LIMIT 1;",
            esc_cid
        );
        let Some(out) = run_sqlite_readonly_tsv(&db_path, &q, NAMER_SQLITE_TIMEOUT_MS) else {
            return Ok(NamingOutcome::Skipped {
                reason: "conversation_not_found".into(),
            });
        };
        let Some(line) = out.lines().next() else {
            return Ok(NamingOutcome::Skipped {
                reason: "conversation_not_found".into(),
            });
        };
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 4 || cols[2].trim().parse::<i64>().unwrap_or(0) != 0 {
            return Ok(NamingOutcome::Skipped {
                reason: "conversation_not_found".into(),
            });
        }
        LsConversation {
            id: cid.to_string(),
            title: cols[0].trim().to_string(),
            parent_conversation_id: cols[1].trim().to_string(),
            run_state: "RUN_STATE_IDLE".to_string(),
            create_time: cols[3].trim().to_string(),
            ..Default::default()
        }
    } else {
        return Ok(NamingOutcome::Skipped {
            reason: "ls_unavailable".into(),
        });
    };
    if !conv.parent_conversation_id.trim().is_empty() {
        return Ok(NamingOutcome::Skipped {
            reason: "subagent_rpc".into(),
        });
    }
    if conv.archived {
        return Ok(NamingOutcome::Skipped {
            reason: "archived".into(),
        });
    }

    // 3. Provenance & manual-title protection (`<DATA_DIR>/session_titles/<cid>.json`).
    let titles_dir = HyperConfig::session_titles_dir();
    let mut state = load_title_state(&titles_dir, cid);
    if force {
        state.locked_manual = false;
        state.lock_reason = None;
        state.last_fingerprint.clear();
        state.consecutive_trivial_skips = 0;
        clear_namer_failure(&mut state);
    } else if evaluate_manual_lock(&mut state, &conv.title, &conv.tags) {
        let _ = save_title_state(&titles_dir, &state);
        return Ok(NamingOutcome::LockedManual {
            reason: state
                .lock_reason
                .clone()
                .unwrap_or_else(|| "locked_manual".into()),
        });
    }

    // 4. Read `transcript.jsonl`, verify not a swarm/workflow worker, and check warmup/fingerprint skips.
    let Some(tpath) = resolve_transcript_path(explicit_transcript_path, Some(cid)) else {
        return Ok(NamingOutcome::Skipped {
            reason: "transcript_missing".into(),
        });
    };
    let extracted = extract_namer_turns(&tpath);
    if extracted.is_delegated_subagent {
        return Ok(NamingOutcome::Skipped {
            reason: "delegated_worker_transcript".into(),
        });
    }

    if !force
        && !state.last_auto_title.is_empty()
        && extracted
            .turns
            .last()
            .is_some_and(|t| t.is_trivial_confirmation)
        && state.consecutive_trivial_skips < 2
    {
        state.consecutive_trivial_skips += 1;
        state.updated_at_ms = now_epoch_ms_u64();
        let _ = save_title_state(&titles_dir, &state);
        return Ok(NamingOutcome::Skipped {
            reason: "trivial_confirmation".into(),
        });
    }

    let (active_titles, db_workspaces) = load_active_agy_titles(cid);
    let mut all_workspaces: Vec<String> = workspace_hints
        .iter()
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .collect();
    for w in db_workspaces {
        if !all_workspaces.contains(&w) {
            all_workspaces.push(w);
        }
    }

    let combined_user_text: String = extracted
        .turns
        .iter()
        .filter(|t| !t.is_trivial_confirmation)
        .rev()
        .take(5)
        .map(|t| t.user_text.as_str())
        .collect::<Vec<_>>()
        .join("\n");

    let registry = load_session_registry();
    let home = dirs::home_dir();
    let identity = resolve_session_identity(
        registry.as_ref(),
        &all_workspaces,
        &combined_user_text,
        &conv.project_id,
        home.as_deref(),
    );

    let Some(fingerprint) =
        compute_substantive_fingerprint(&extracted.turns, identity.prefix.as_deref())
    else {
        return Ok(NamingOutcome::Skipped {
            reason: "warmup_only".into(),
        });
    };

    if !force
        && !state.last_auto_title.is_empty()
        && state.last_fingerprint == fingerprint
        && conv.title.trim() == state.last_auto_title.trim()
    {
        return Ok(NamingOutcome::Skipped {
            reason: "unchanged_fingerprint".into(),
        });
    }
    let now_ms = now_epoch_ms_u64();
    if is_in_failure_backoff(&state, Some(&fingerprint), now_ms, force) {
        return Ok(NamingOutcome::Skipped {
            reason: "failure_backoff".into(),
        });
    }

    // 5. Generate candidate title via zero-MCP isolated `agy -p`, with deterministic local fallback.
    let before_title = conv.title.clone();
    let prior_for_prompt = if force {
        ""
    } else {
        state.last_auto_title.as_str()
    };
    let conflict_sample: Vec<String> = active_titles.iter().take(25).cloned().collect();
    let prompt = build_namer_prompt(
        prior_for_prompt,
        identity.prefix.as_deref(),
        &extracted.turns,
        &conflict_sample,
        None,
    );

    let validated = match invoke_agy_namer_cli(&cfg.session_naming.model, &prompt) {
        Ok((mut action, mut raw_candidate)) => {
            if action == "keep" && prior_for_prompt.is_empty() {
                let retry_prompt = build_namer_prompt(
                    "",
                    identity.prefix.as_deref(),
                    &extracted.turns,
                    &conflict_sample,
                    Some("No prior managed auto-title exists yet; return action='rename' with a formatted `<Emoji> <Object>｜<Goal>` title."),
                );
                if let Ok((r_act, r_title)) =
                    invoke_agy_namer_cli(&cfg.session_naming.model, &retry_prompt)
                {
                    action = r_act;
                    raw_candidate = r_title;
                }
            }

            if action == "keep" && !prior_for_prompt.is_empty() {
                state.last_fingerprint = fingerprint;
                state.consecutive_trivial_skips = 0;
                clear_namer_failure(&mut state);
                state.updated_at_ms = now_epoch_ms_u64();
                let _ = save_title_state(&titles_dir, &state);
                return Ok(NamingOutcome::Kept {
                    title: state.last_auto_title.clone(),
                    reason: "model_keep".into(),
                });
            }

            match normalize_and_validate_candidate(&raw_candidate, identity.prefix.as_deref()) {
                Ok(v) => v,
                Err(e) => {
                    let err_msg = format!("invalid candidate {:?}: {}", raw_candidate, e);
                    if prior_for_prompt.is_empty() {
                        match synthesize_fallback_title(
                            identity.prefix.as_deref(),
                            &all_workspaces,
                            &extracted.turns,
                        ) {
                            Some(fb) => fb,
                            None => {
                                record_namer_failure(&mut state, &fingerprint, &err_msg, now_ms);
                                let _ = save_title_state(&titles_dir, &state);
                                return Err(anyhow!(err_msg));
                            }
                        }
                    } else if let Some(kept) = preserve_valid_title_on_namer_failure(
                        &titles_dir,
                        &mut state,
                        &fingerprint,
                        &err_msg,
                        now_ms,
                    ) {
                        return Ok(kept);
                    } else {
                        return Err(anyhow!(err_msg));
                    }
                }
            }
        }
        Err(cli_err) => {
            let err_msg = cli_err.to_string();
            if prior_for_prompt.is_empty() {
                match synthesize_fallback_title(
                    identity.prefix.as_deref(),
                    &all_workspaces,
                    &extracted.turns,
                ) {
                    Some(fb) => fb,
                    None => {
                        record_namer_failure(&mut state, &fingerprint, &err_msg, now_ms);
                        let _ = save_title_state(&titles_dir, &state);
                        return Err(cli_err);
                    }
                }
            } else if let Some(kept) = preserve_valid_title_on_namer_failure(
                &titles_dir,
                &mut state,
                &fingerprint,
                &err_msg,
                now_ms,
            ) {
                return Ok(kept);
            } else {
                return Err(cli_err);
            }
        }
    };

    let final_title = disambiguate_duplicate_title(
        &validated,
        &active_titles,
        (!conv.create_time.is_empty()).then_some(conv.create_time.as_str()),
    );

    // 6. Post-LLM TOCTOU CAS re-check via `GetConversation` before `UpdateConversation` (or offline SQLite write for closed workspaces).
    if let Some(ep) = live_ep.as_ref() {
        let after_conv = get_conversation(ep, cid)?;
        if !force && after_conv.title != before_title {
            let transitioned_from_empty_to_unformatted = before_title.trim().is_empty()
                && validate_title_candidate(after_conv.title.trim()).is_err();
            if !transitioned_from_empty_to_unformatted {
                if evaluate_manual_lock(&mut state, &after_conv.title, &after_conv.tags) {
                    let _ = save_title_state(&titles_dir, &state);
                    return Ok(NamingOutcome::LockedManual {
                        reason: "changed_during_naming".into(),
                    });
                }
                return Ok(NamingOutcome::Skipped {
                    reason: "title_changed_concurrently".into(),
                });
            }
        }

        let db_path_opt = (after_conv.run_state == "RUN_STATE_IDLE")
            .then(resolve_summaries_db_path)
            .flatten();
        let db_ts_snap = db_path_opt
            .as_deref()
            .and_then(|dbp| snapshot_db_timestamps(dbp, cid));

        let merged_tags = merge_managed_tags(&after_conv.tags, identity.tag.as_deref());
        if after_conv.title.trim() != final_title || after_conv.tags != merged_tags {
            let _ = update_conversation(ep, cid, &final_title, &merged_tags)?;
        }

        if let (Some(dbp), Some(snap)) = (db_path_opt.as_deref(), db_ts_snap.as_ref()) {
            restore_db_timestamps_if_drifted(dbp, cid, snap);
        }
    } else if let Some(dbp) = resolve_summaries_db_path() {
        let esc = final_title.replace('\'', "''");
        let sql = format!(
            "UPDATE conversation_summaries SET title = '{}' WHERE conversation_id = '{}';",
            esc, esc_cid
        );
        let _ = run_sqlite_write_bounded(&dbp, &sql, 1_500);
    }

    state.last_auto_title = final_title.clone();
    state.last_fingerprint = fingerprint;
    state.consecutive_trivial_skips = 0;
    clear_namer_failure(&mut state);
    state.updated_at_ms = now_epoch_ms_u64();
    save_title_state(&titles_dir, &state)?;

    Ok(NamingOutcome::Renamed { title: final_title })
}

fn preserve_valid_title_on_namer_failure(
    titles_dir: &Path,
    state: &mut SessionTitleState,
    fingerprint: &str,
    err_msg: &str,
    now_ms: u64,
) -> Option<NamingOutcome> {
    record_namer_failure(state, fingerprint, err_msg, now_ms);
    if !state.last_auto_title.trim().is_empty()
        && validate_title_candidate(state.last_auto_title.trim()).is_ok()
    {
        state.last_fingerprint = fingerprint.to_string();
        state.consecutive_trivial_skips = 0;
        let _ = save_title_state(titles_dir, state);
        return Some(NamingOutcome::Kept {
            title: state.last_auto_title.clone(),
            reason: "kept_on_cli_failure".into(),
        });
    }
    let _ = save_title_state(titles_dir, state);
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use crate::sqlite_util::{run_command_bounded_with_output, BoundedOutputError};
    use serde_json::json;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    #[cfg(unix)]
    use std::process::Command;
    #[cfg(unix)]
    use std::time::Duration;
    use tempfile::tempdir;

    #[test]
    fn sha256_matches_nist_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn manual_lock_state_machine_allows_turn1_builtin_title_and_locks_manual_edits() {
        let mut st = SessionTitleState {
            conversation_id: "conv-1".into(),
            ..Default::default()
        };

        // Turn 1: built-in Antigravity English auto-title must NOT trigger manual lock
        assert!(!evaluate_manual_lock(
            &mut st,
            "Current Network And Proxy Status",
            &[]
        ));
        assert!(!st.locked_manual);

        // Namer establishes auto-title
        st.last_auto_title = "🔎 网络代理｜排查连接异常".into();
        assert!(!evaluate_manual_lock(
            &mut st,
            "🔎 网络代理｜排查连接异常",
            &["namer:auto".into()]
        ));

        // User renames conversation manually in sidebar -> locks forever
        assert!(evaluate_manual_lock(
            &mut st,
            "保留这个自定义标题",
            &["namer:auto".into()]
        ));
        assert!(st.locked_manual);
        assert_eq!(st.lock_reason.as_deref(), Some("manual_title_override"));

        // Explicit `namer:manual` tag locks even on Turn 1
        let mut st_tag = SessionTitleState::default();
        assert!(evaluate_manual_lock(
            &mut st_tag,
            "My Custom Chat",
            &["namer:manual".into()]
        ));
        assert!(st_tag.locked_manual);
    }

    #[test]
    fn registry_matching_handles_longest_path_keywords_and_basename_fallback() {
        let fake_home = Path::new("/tmp/fake-user-home");
        let reg = SessionRegistry {
            version: 1,
            default_code: "系统".into(),
            rules: vec![
                SessionRegistryRule {
                    id: "store".into(),
                    code: "商城".into(),
                    tag: "biz:store".into(),
                    group: "线上商城".into(),
                    path_prefixes: vec!["/work/store".into()],
                    keywords: vec!["订单".into(), "提现".into()],
                },
                SessionRegistryRule {
                    id: "pos".into(),
                    code: "收银".into(),
                    tag: "biz:pos".into(),
                    group: "门店收银".into(),
                    path_prefixes: vec!["/work/store/sub/pos-terminal".into()],
                    keywords: vec!["小票打印机".into()],
                },
            ],
        };

        // 1. Longest path prefix wins (nested sub-repo beats parent repo)
        let m_sub = resolve_session_identity(
            Some(&reg),
            &["file:///work/store/sub/pos-terminal/crates".into()],
            "",
            "proj-1",
            Some(fake_home),
        );
        assert_eq!(m_sub.prefix.as_deref(), Some("收银"));
        assert_eq!(m_sub.group.as_deref(), Some("门店收银"));
        assert_eq!(m_sub.tag.as_deref(), Some("biz:pos"));

        // 2. Keyword match in $HOME / outside-of-project
        let m_kw = resolve_session_identity(
            Some(&reg),
            &["/tmp/fake-user-home".into()],
            "帮我核对一下本月的提现和订单流水",
            "home-proj",
            Some(fake_home),
        );
        assert_eq!(m_kw.prefix.as_deref(), Some("商城"));
        assert_eq!(m_kw.tag.as_deref(), Some("biz:store"));

        // 3. Unmatched $HOME with registry uses `default_code`
        let m_def = resolve_session_identity(
            Some(&reg),
            &["/tmp/fake-user-home".into()],
            "查看本地网卡状态",
            "outside-of-project",
            Some(fake_home),
        );
        assert_eq!(m_def.prefix.as_deref(), Some("系统"));

        // 4. Absent `session_registry.json` falls back cleanly to workspace directory basename
        let m_base = resolve_session_identity(
            None,
            &["/work/open-source/cool-engine".into()],
            "Refactor parser",
            "proj-2",
            Some(fake_home),
        );
        assert_eq!(m_base.prefix.as_deref(), Some("cool-engine"));
        assert_eq!(m_base.group.as_deref(), Some("cool-engine"));
        assert!(m_base.tag.is_none());

        // 5. Absent `session_registry.json` in $HOME yields None cleanly
        let m_home_none = resolve_session_identity(
            None,
            &["/tmp/fake-user-home".into()],
            "Hello",
            "",
            Some(fake_home),
        );
        assert!(m_home_none.prefix.is_none());
    }

    #[test]
    fn transcript_warmup_skip_and_loopback_connect_rpc_work_hermetically() {
        let dir = tempdir().unwrap();
        let tpath = dir.path().join("transcript.jsonl");
        fs::write(
            &tpath,
            concat!(
                "{\"step_index\":1,\"type\":\"USER_INPUT\",\"content\":\"<USER_REQUEST>\\n确认收到\\n</USER_REQUEST>\"}\n",
                "{\"step_index\":2,\"type\":\"PLANNER_RESPONSE\",\"response\":\"收到，请发送任务。\"}\n",
                "{\"step_index\":3,\"type\":\"USER_INPUT\",\"content\":\"<USER_REQUEST>\\n/wc-local\\n</USER_REQUEST>\"}\n"
            ),
        )
        .unwrap();
        let warmup_only = extract_namer_turns(&tpath);
        assert!(!warmup_only.is_delegated_subagent);
        assert!(compute_substantive_fingerprint(&warmup_only.turns, None).is_none());

        // Add substantive reply to `/wc-local` + concrete follow-up -> produces stable SHA-256 fingerprint
        fs::write(
            &tpath,
            concat!(
                "{\"step_index\":1,\"type\":\"USER_INPUT\",\"content\":\"<USER_REQUEST>\\n确认收到\\n</USER_REQUEST>\"}\n",
                "{\"step_index\":2,\"type\":\"USER_INPUT\",\"content\":\"<USER_REQUEST>\\n排查门店打印机断连问题\\n</USER_REQUEST>\"}\n",
                "{\"step_index\":3,\"type\":\"PLANNER_RESPONSE\",\"response\":\"正在检查蓝牙与局域网队列。\"}\n",
                "{\"step_index\":4,\"type\":\"USER_INPUT\",\"content\":\"<USER_REQUEST>\\n继续\\n</USER_REQUEST>\"}\n"
            ),
        )
        .unwrap();
        let substantive = extract_namer_turns(&tpath);
        let fp1 = compute_substantive_fingerprint(&substantive.turns, Some("收银")).unwrap();
        assert_eq!(fp1.len(), 64);

        // Mock local Connect-RPC server (never touches real user conversations!)
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let hub_dir = dir.path().join("daemon");
        fs::create_dir_all(&hub_dir).unwrap();
        fs::write(
            hub_dir.join(format!("hub_{}.json", port)),
            serde_json::to_string(&json!({
                "pid": std::process::id(),
                "httpPort": port,
                "httpsPort": port,
                "csrfToken": "test-csrf-token"
            }))
            .unwrap(),
        )
        .unwrap();

        let ep = discover_local_ls_in(&hub_dir).expect("discovers live hub json");
        assert_eq!(ep.http_port, port);

        let handle = std::thread::spawn(move || {
            let (mut s1, _) = listener.accept().unwrap();
            let mut b1 = [0u8; 1024];
            let n1 = s1.read(&mut b1).unwrap();
            let req1 = String::from_utf8_lossy(&b1[..n1]);
            assert!(req1.contains("/product.v1.ConversationService/GetConversation"));
            assert!(req1.contains("x-antigravity-csrf-token: test-csrf-token"));
            let body1 = r#"{"id":"mock-1","metadata":{"createTime":"2026-11-26T09:00:00Z","projectId":"p1"},"annotations":{"title":"Auto Title","tags":["user-tag"]},"state":{"runState":"RUN_STATE_IDLE"}}"#;
            write!(
                s1,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                body1.len(),
                body1
            )
            .unwrap();

            let (mut s2, _) = listener.accept().unwrap();
            let mut req2_bytes = Vec::new();
            let mut b2 = [0u8; 2048];
            loop {
                let n2 = s2.read(&mut b2).unwrap();
                if n2 == 0 {
                    break;
                }
                req2_bytes.extend_from_slice(&b2[..n2]);
                if String::from_utf8_lossy(&req2_bytes).contains("namer:auto") {
                    break;
                }
            }
            let req2 = String::from_utf8_lossy(&req2_bytes);
            assert!(req2.contains("/product.v1.ConversationService/UpdateConversation"));
            assert!(req2.contains("namer:auto"));
            let body2 = r#"{"id":"mock-1","annotations":{"title":"🧩 收银·打印机｜排查断连","tags":["user-tag","namer:auto","biz:pos"]},"state":{"runState":"RUN_STATE_IDLE"}}"#;
            write!(
                s2,
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{}\r\n0\r\n\r\n",
                body2.len(),
                body2
            )
            .unwrap();
        });

        let got = get_conversation(&ep, "mock-1").unwrap();
        assert_eq!(got.run_state, "RUN_STATE_IDLE");
        assert_eq!(got.tags, vec!["user-tag".to_string()]);
        let merged = merge_managed_tags(&got.tags, Some("biz:pos"));
        let upd = update_conversation(&ep, "mock-1", "🧩 收银·打印机｜排查断连", &merged).unwrap();
        assert_eq!(upd.title, "🧩 收银·打印机｜排查断连");
        assert_eq!(upd.tags.len(), 3);
        handle.join().unwrap();
    }

    #[test]
    fn namer_bulkhead_degrades_cleanly_on_corrupt_db_and_missing_transcript() {
        let dir = tempdir().unwrap();
        let corrupt_db = dir.path().join("corrupt_summaries.db");
        fs::write(&corrupt_db, b"not-sqlite-data").unwrap();
        assert!(
            snapshot_db_timestamps(&corrupt_db, "11111111-2222-3333-4444-555555555555").is_none()
        );

        let missing_transcript = dir.path().join("missing.jsonl");
        let extracted = extract_namer_turns(&missing_transcript);
        assert!(extracted.turns.is_empty());
        assert!(!extracted.is_delegated_subagent);

        let missing_dir = dir.path().join("no-discovery-dir");
        assert!(discover_local_ls_in(&missing_dir).is_none());
    }

    #[test]
    fn namer_omits_model_for_auto_captures_stderr_and_preserves_turn2_title_with_backoff() {
        // 1. "auto", empty, and legacy "gemini-3.8-flash-low" omit `--model`; explicit model passes it.
        let auto_args = build_namer_cli_args("auto", "hello", "{}");
        assert!(!auto_args.iter().any(|a| a == "--model"));
        let legacy_args = build_namer_cli_args("gemini-3.8-flash-low", "hello", "{}");
        assert!(!legacy_args.iter().any(|a| a == "--model"));
        let custom_args = build_namer_cli_args("gemini-4-hydrogen-low", "hello", "{}");
        assert!(custom_args
            .windows(2)
            .any(|w| w == ["--model", "gemini-4-hydrogen-low"]));

        // 2. NonZeroExit captures stderr snippet from child command.
        #[cfg(unix)]
        {
            let mut fail_cmd = Command::new("sh");
            fail_cmd.args([
                "-c",
                "echo 'model gemini-3.8-flash-low not found' >&2; exit 2",
            ]);
            let err =
                run_command_bounded_with_output(&mut fail_cmd, Duration::from_secs(2), 4096)
                    .unwrap_err();
            match err {
                BoundedOutputError::NonZeroExit {
                    code,
                    output_snippet,
                } => {
                    assert_eq!(code, Some(2));
                    assert!(output_snippet.contains("not found"));
                }
                other => panic!("expected NonZeroExit, got {:?}", other),
            }
        }

        // 3. Turn 2+ failure preserves existing valid title, updates fingerprint + exponential backoff.
        let dir = tempdir().unwrap();
        let titles_dir = dir.path().join("session_titles");
        let mut st = SessionTitleState {
            conversation_id: "conv-turn2".into(),
            last_auto_title: "🧩 网关｜修复超时参数".into(),
            last_fingerprint: "fp-turn-1".into(),
            ..Default::default()
        };
        let now_ms = 1_700_000_000_000u64;
        let outcome = preserve_valid_title_on_namer_failure(
            &titles_dir,
            &mut st,
            "fp-turn-2",
            "agy -p exited non-zero (1): unknown model",
            now_ms,
        )
        .expect("Turn 2+ with valid title must return Kept instead of Err");
        assert_eq!(
            outcome,
            NamingOutcome::Kept {
                title: "🧩 网关｜修复超时参数".into(),
                reason: "kept_on_cli_failure".into(),
            }
        );
        assert_eq!(st.last_fingerprint, "fp-turn-2");
        assert_eq!(st.last_failed_fingerprint, "fp-turn-2");
        assert_eq!(st.consecutive_failures, 1);
        assert_eq!(st.backoff_until_ms, now_ms + 120_000);
        assert!(is_in_failure_backoff(
            &st,
            Some("fp-turn-2"),
            now_ms + 45_000,
            false
        ));
        assert!(!is_in_failure_backoff(
            &st,
            Some("fp-turn-2"),
            now_ms + 120_001,
            false
        ));
        assert!(!is_in_failure_backoff(
            &st,
            Some("fp-turn-2"),
            now_ms + 45_000,
            true
        ));

        // Exponential backoff increases on consecutive failures and latches circuit breaker at >=3 for unchanged fp.
        record_namer_failure(&mut st, "fp-turn-2", "err2", now_ms + 200_000);
        assert_eq!(st.consecutive_failures, 2);
        assert_eq!(st.backoff_until_ms, now_ms + 200_000 + 300_000);
        record_namer_failure(&mut st, "fp-turn-2", "err3", now_ms + 600_000);
        assert_eq!(st.consecutive_failures, 3);
        assert!(is_in_failure_backoff(
            &st,
            Some("fp-turn-2"),
            now_ms + 10_000_000,
            false
        ));
    }
}
