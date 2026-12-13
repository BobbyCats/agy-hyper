use super::agy::invoke_agy_namer_cli;
use super::heuristic::{
    build_namer_prompt, clean_fallback_tokens, disambiguate_duplicate_title,
    is_trivial_warmup_text, normalize_and_validate_candidate, synthesize_fallback_title,
    validate_title_candidate,
};
use super::{
    clear_namer_failure, is_in_failure_backoff, load_session_registry, load_title_state,
    now_epoch_ms_u64, resolve_session_identity, save_title_state, sha256_hex, NamerTurn,
    NamingOutcome, NAMER_SQLITE_TIMEOUT_MS,
};
use crate::config::{truncate_utf8_bytes, HyperConfig};
use crate::sqlite_util::{run_sqlite_readonly_tsv, run_sqlite_write_bounded};
use anyhow::{anyhow, Context, Result};
use serde_json::Value;
use std::collections::HashSet;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// Validate that a Codex thread ID is non-empty, bounded, and strictly SQL-safe
/// (ASCII alphanumeric plus `-`, `_`, `.`; rejects quotes, spaces, `;`, slashes, and control chars).
pub(crate) fn sanitize_codex_thread_id(raw: &str) -> Option<&str> {
    let s = raw.trim();
    if s.is_empty() || s.len() > 128 {
        return None;
    }
    if s.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        Some(s)
    } else {
        None
    }
}

fn escape_sql_literal(raw: &str) -> String {
    raw.replace('\0', "").replace('\'', "''")
}

fn build_codex_snapshot_select_sql(tid: &str) -> Option<String> {
    let safe_tid = sanitize_codex_thread_id(tid)?;
    let esc_tid = escape_sql_literal(safe_tid);
    Some(format!(
        "SELECT coalesce(updated_at, 0), coalesce(updated_at_ms, 0), coalesce(recency_at, 0), coalesce(recency_at_ms, 0) FROM threads WHERE id = '{}' LIMIT 1;",
        esc_tid
    ))
}

fn build_codex_fallback_update_sql(tid: &str, new_title: &str) -> Option<String> {
    let safe_tid = sanitize_codex_thread_id(tid)?;
    let esc_tid = escape_sql_literal(safe_tid);
    let esc_title = escape_sql_literal(new_title);
    Some(format!(
        "UPDATE threads SET name = '{}' WHERE id = '{}';",
        esc_title, esc_tid
    ))
}

fn build_codex_restore_ts_sql(tid: &str, u: i64, ums: i64, r: i64, rms: i64) -> Option<String> {
    let safe_tid = sanitize_codex_thread_id(tid)?;
    let esc_tid = escape_sql_literal(safe_tid);
    Some(format!(
        "UPDATE threads SET updated_at = {}, updated_at_ms = {}, recency_at = {}, recency_at_ms = {} WHERE id = '{}';",
        u, ums, r, rms, esc_tid
    ))
}

fn build_codex_thread_lookup_sql(tid: &str) -> Option<String> {
    let safe_tid = sanitize_codex_thread_id(tid)?;
    let esc_tid = escape_sql_literal(safe_tid);
    Some(format!(
        "SELECT source, coalesce(archived, 0), replace(coalesce(cwd, ''), char(9), ' '), replace(replace(coalesce(name, ''), char(9), ' '), char(10), ' '), replace(replace(substr(coalesce(first_user_message, ''), 1, 900), char(9), ' '), char(10), ' '), replace(replace(substr(coalesce(preview, ''), 1, 900), char(9), ' '), char(10), ' '), coalesce(created_at, 0) FROM threads WHERE id = '{}' AND attached_thread_parent_id IS NULL LIMIT 1;",
        esc_tid
    ))
}

fn build_codex_active_names_sql(tid: &str) -> Option<String> {
    let safe_tid = sanitize_codex_thread_id(tid)?;
    let esc_tid = escape_sql_literal(safe_tid);
    Some(format!(
        "SELECT replace(replace(coalesce(name, ''), char(9), ' '), char(10), ' ') FROM threads WHERE archived = 0 AND source = 'vscode' AND id != '{}' AND coalesce(name, '') != '';",
        esc_tid
    ))
}

fn resolve_codex_state_db_path() -> Option<PathBuf> {
    if let Ok(custom) = std::env::var("AGY_HYPER_CODEX_DB") {
        let p = PathBuf::from(custom.trim());
        if p.is_file() {
            return Some(p);
        }
    }
    let home = dirs::home_dir()?;
    let p = home.join(".codex").join("state_5.sqlite");
    p.is_file().then_some(p)
}

fn resolve_codex_bin() -> Option<PathBuf> {
    if let Ok(custom) = std::env::var("AGY_HYPER_CODEX_BIN") {
        let p = PathBuf::from(custom.trim());
        if p.is_file() {
            return Some(p);
        }
    }
    let bin_name = if cfg!(windows) { "codex.exe" } else { "codex" };
    if let Some(path_os) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_os) {
            let cand = dir.join(bin_name);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    if let Some(home) = dirs::home_dir() {
        for rel in [".local/bin/codex", ".cargo/bin/codex"] {
            let cand = home.join(rel);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    for sys in [
        "/Applications/ChatGPT.app/Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex",
        "/Applications/Codex.app/Contents/Resources/codex",
        "/opt/homebrew/bin/codex",
        "/usr/local/bin/codex",
    ] {
        let cand = PathBuf::from(sys);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

/// Fast read-only scan of recent interactive Codex Desktop threads (`source == 'vscode'`) whose
/// `name` does not yet conform to `<Emoji> ...｜...` (or is missing its registry `<Prefix>·` code).
pub fn discover_unmanaged_recent_codex_sessions(limit: usize) -> Vec<(String, Vec<String>)> {
    let Some(db_path) = resolve_codex_state_db_path() else {
        return Vec::new();
    };
    if resolve_codex_bin().is_none() {
        return Vec::new();
    }
    let cap = limit.clamp(1, 32);
    let sql = format!(
        "SELECT id, replace(replace(coalesce(name, ''), char(9), ' '), char(10), ' '), replace(coalesce(cwd, ''), char(9), ' '), replace(replace(substr(coalesce(nullif(trim(first_user_message), ''), nullif(trim(preview), ''), ''), 1, 240), char(9), ' '), char(10), ' ') FROM threads WHERE archived = 0 AND attached_thread_parent_id IS NULL AND source = 'vscode' ORDER BY updated_at DESC LIMIT {};",
        cap * 3
    );
    let Some(stdout) = run_sqlite_readonly_tsv(&db_path, &sql, NAMER_SQLITE_TIMEOUT_MS) else {
        return Vec::new();
    };
    let titles_dir = HyperConfig::session_titles_dir();
    let registry = load_session_registry();
    let home = dirs::home_dir();
    let mut results = Vec::new();
    for line in stdout.lines() {
        if results.len() >= cap {
            break;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 4 {
            continue;
        }
        let Some(tid) = sanitize_codex_thread_id(cols[0].trim()) else {
            continue;
        };
        let cur_name = cols[1].trim();
        let cwd = cols[2].trim();
        let preview = cols[3].trim();
        if preview.is_empty() && cur_name.is_empty() {
            continue;
        }
        let ws: Vec<String> = if cwd.is_empty() {
            Vec::new()
        } else {
            vec![cwd.to_string()]
        };
        let identity = resolve_session_identity(
            registry.as_ref(),
            &ws,
            &format!("{}\n{}", cur_name, preview),
            "",
            home.as_deref(),
        );
        if !cur_name.is_empty()
            && normalize_and_validate_candidate(cur_name, identity.prefix.as_deref())
                .is_ok_and(|norm| norm == cur_name)
        {
            continue;
        }
        let state_key = format!("codex_{}", tid);
        let st = load_title_state(&titles_dir, &state_key);
        if st.locked_manual || is_in_failure_backoff(&st, None, now_epoch_ms_u64(), false) {
            continue;
        }
        if !st.last_auto_title.is_empty() && !cur_name.is_empty() && cur_name != st.last_auto_title
        {
            continue;
        }
        results.push((format!("codex:{}", tid), ws));
    }
    results
}

fn apply_codex_thread_name_preserving_ts(
    codex_bin: &Path,
    db_path: &Path,
    tid: &str,
    new_title: &str,
) -> Result<()> {
    let tid = sanitize_codex_thread_id(tid)
        .ok_or_else(|| anyhow!("invalid or unsafe codex thread id"))?;
    let snap_sql = build_codex_snapshot_select_sql(tid)
        .ok_or_else(|| anyhow!("invalid or unsafe codex thread id"))?;
    let snap_row = run_sqlite_readonly_tsv(db_path, &snap_sql, NAMER_SQLITE_TIMEOUT_MS);

    let init_line = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"clientInfo":{"name":"vscode","title":"AGY Hyper Namer","version":"0.6.5"},"capabilities":{"experimentalApi":true}}}"#;
    let inited_line = r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#;
    let set_line = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "thread/name/set",
        "params": {
            "threadId": tid,
            "name": new_title,
        }
    })
    .to_string();

    let mut child = Command::new(codex_bin)
        .arg("app-server")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .with_context(|| format!("spawn {} app-server", codex_bin.display()))?;

    // Hold `stdin_opt` open until after reading the JSON-RPC response (`EOF` on stdin causes
    // `codex app-server` to exit before emitting the `thread/name/set` response).
    let mut stdin_opt = child.stdin.take();
    if let Some(stdin) = stdin_opt.as_mut() {
        let payload = format!("{}\n{}\n{}\n", init_line, inited_line, set_line);
        let _ = stdin.write_all(payload.as_bytes());
        let _ = stdin.flush();
    }

    let deadline = Instant::now() + Duration::from_secs(6);
    let mut rpc_ok = false;
    if let Some(stdout) = child.stdout.take() {
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        while Instant::now() < deadline {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if let Ok(val) = serde_json::from_str::<Value>(line.trim()) {
                        if val.get("id").and_then(Value::as_i64) == Some(2) {
                            rpc_ok = val.get("error").is_none_or(Value::is_null);
                            break;
                        }
                    }
                }
            }
        }
    }
    drop(stdin_opt);
    let _ = child.kill();
    let _ = child.wait();
    if !rpc_ok {
        // Fallback for threads not currently loaded in `app-server` memory: write directly to SQLite
        let fallback_sql = build_codex_fallback_update_sql(tid, new_title)
            .ok_or_else(|| anyhow!("invalid or unsafe codex thread id"))?;
        if !run_sqlite_write_bounded(db_path, &fallback_sql, 1_500) {
            return Err(anyhow!("codex thread rename failed for {}", tid));
        }
    }

    // Restore original sort timestamps so renaming idle Codex threads never scrambles sidebar order
    if let Some(raw_snap) = snap_row {
        if let Some(first_line) = raw_snap.lines().next() {
            let parts: Vec<&str> = first_line.split('\t').collect();
            if parts.len() >= 4 {
                let u = parts[0].trim().parse::<i64>().unwrap_or(0);
                let ums = parts[1].trim().parse::<i64>().unwrap_or(0);
                let r = parts[2].trim().parse::<i64>().unwrap_or(0);
                let rms = parts[3].trim().parse::<i64>().unwrap_or(0);
                if u > 0 {
                    if let Some(restore_sql) = build_codex_restore_ts_sql(tid, u, ums, r, rms) {
                        let _ = run_sqlite_write_bounded(db_path, &restore_sql, 1_000);
                    }
                }
            }
        }
    }

    // Keep ~/.codex/session_index.jsonl synchronized without bumping updated_at
    if let Some(codex_dir) = db_path.parent() {
        let idx_path = codex_dir.join("session_index.jsonl");
        let mut preserved_ts: Option<String> = None;
        let mut kept: Vec<String> = Vec::new();
        if let Ok(raw_idx) = fs::read_to_string(&idx_path) {
            for l in raw_idx.lines() {
                let s = l.trim();
                if s.is_empty() {
                    continue;
                }
                if let Ok(obj) = serde_json::from_str::<Value>(s) {
                    if obj.get("id").and_then(Value::as_str) == Some(tid) {
                        if let Some(ts) = obj.get("updated_at").and_then(Value::as_str) {
                            preserved_ts = Some(ts.to_string());
                        }
                        continue;
                    }
                }
                kept.push(s.to_string());
            }
        }
        let ts = preserved_ts.unwrap_or_else(|| "2026-01-01T00:00:00Z".to_string());
        kept.push(
            serde_json::json!({
                "id": tid,
                "thread_name": new_title,
                "updated_at": ts,
            })
            .to_string(),
        );
        let tmp_idx = codex_dir.join(format!(".session_index.tmp.{}", std::process::id()));
        if fs::write(&tmp_idx, format!("{}\n", kept.join("\n"))).is_ok() {
            let _ = fs::rename(&tmp_idx, &idx_path);
        }
    }
    Ok(())
}

pub(super) fn process_codex_session_naming_with_options(
    cfg: &HyperConfig,
    raw_tid: &str,
    workspace_hints: &[String],
    force: bool,
) -> Result<NamingOutcome> {
    if !force && !cfg.session_naming.enabled {
        return Ok(NamingOutcome::Skipped {
            reason: "disabled".into(),
        });
    }
    let Some(tid) = sanitize_codex_thread_id(raw_tid) else {
        return Ok(NamingOutcome::Skipped {
            reason: "invalid_id".into(),
        });
    };
    let Some(db_path) = resolve_codex_state_db_path() else {
        return Ok(NamingOutcome::Skipped {
            reason: "codex_db_missing".into(),
        });
    };
    let Some(codex_bin) = resolve_codex_bin() else {
        return Ok(NamingOutcome::Skipped {
            reason: "codex_bin_missing".into(),
        });
    };

    let Some(sql) = build_codex_thread_lookup_sql(tid) else {
        return Ok(NamingOutcome::Skipped {
            reason: "invalid_id".into(),
        });
    };
    let Some(row_out) = run_sqlite_readonly_tsv(&db_path, &sql, NAMER_SQLITE_TIMEOUT_MS) else {
        return Ok(NamingOutcome::Skipped {
            reason: "thread_not_found".into(),
        });
    };
    let Some(first_line) = row_out.lines().next() else {
        return Ok(NamingOutcome::Skipped {
            reason: "thread_not_found".into(),
        });
    };
    let cols: Vec<&str> = first_line.split('\t').collect();
    if cols.len() < 7 {
        return Ok(NamingOutcome::Skipped {
            reason: "malformed_row".into(),
        });
    }
    let source = cols[0].trim();
    let archived = cols[1].trim().parse::<i64>().unwrap_or(0);
    if source != "vscode" || archived != 0 {
        return Ok(NamingOutcome::Skipped {
            reason: "non_interactive_or_archived".into(),
        });
    }
    let cwd = cols[2].trim();
    let cur_name = cols[3].trim();
    let first_u = cols[4].trim();
    let preview = cols[5].trim();
    let created_sec = cols[6].trim().parse::<i64>().unwrap_or(0);

    let titles_dir = HyperConfig::session_titles_dir();
    let state_key = format!("codex_{}", tid);
    let mut state = load_title_state(&titles_dir, &state_key);
    if force {
        state.locked_manual = false;
        state.lock_reason = None;
        state.last_fingerprint.clear();
        clear_namer_failure(&mut state);
    } else if state.locked_manual {
        return Ok(NamingOutcome::LockedManual {
            reason: state
                .lock_reason
                .unwrap_or_else(|| "locked_manual".into()),
        });
    } else if !state.last_auto_title.is_empty()
        && !cur_name.is_empty()
        && cur_name != state.last_auto_title
    {
        state.locked_manual = true;
        state.lock_reason = Some("manual_title_override".into());
        state.updated_at_ms = now_epoch_ms_u64();
        let _ = save_title_state(&titles_dir, &state);
        return Ok(NamingOutcome::LockedManual {
            reason: "manual_title_override".into(),
        });
    }

    let mut all_ws: Vec<String> = workspace_hints
        .iter()
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .collect();
    if !cwd.is_empty() && !all_ws.iter().any(|w| w == cwd) {
        all_ws.insert(0, cwd.to_string());
    }

    let raw_user = if !first_u.is_empty() { first_u } else { preview };
    let clean_u = clean_fallback_tokens(raw_user);
    if clean_u.is_empty() || is_trivial_warmup_text(&clean_u) {
        return Ok(NamingOutcome::Skipped {
            reason: "warmup_only".into(),
        });
    }

    let registry = load_session_registry();
    let home = dirs::home_dir();
    let identity = resolve_session_identity(
        registry.as_ref(),
        &all_ws,
        &format!("{}\n{}", cur_name, clean_u),
        "",
        home.as_deref(),
    );

    // Fast path: if `cur_name` already conforms to `<Emoji> ...｜...` and only lacks `<Prefix>·`, inject prefix deterministically without an LLM call!
    if !force && !cur_name.is_empty() {
        if let Ok(prefixed) = normalize_and_validate_candidate(cur_name, identity.prefix.as_deref())
        {
            if prefixed == cur_name {
                state.conversation_id = state_key;
                state.last_auto_title = cur_name.to_string();
                state.updated_at_ms = now_epoch_ms_u64();
                let _ = save_title_state(&titles_dir, &state);
                return Ok(NamingOutcome::Kept {
                    title: cur_name.to_string(),
                    reason: "already_compliant".into(),
                });
            }
            apply_codex_thread_name_preserving_ts(&codex_bin, &db_path, tid, &prefixed)?;
            state.conversation_id = state_key;
            state.last_auto_title = prefixed.clone();
            state.updated_at_ms = now_epoch_ms_u64();
            let _ = save_title_state(&titles_dir, &state);
            return Ok(NamingOutcome::Renamed { title: prefixed });
        }
    }

    let fp = sha256_hex(
        format!(
            "codex|{}|{}|{}",
            identity.prefix.as_deref().unwrap_or(""),
            clean_u,
            preview
        )
        .as_bytes(),
    );
    if !force && !state.last_fingerprint.is_empty() && state.last_fingerprint == fp {
        return Ok(NamingOutcome::Skipped {
            reason: "unchanged_fingerprint".into(),
        });
    }
    let now_ms = now_epoch_ms_u64();
    if is_in_failure_backoff(&state, Some(&fp), now_ms, force) {
        return Ok(NamingOutcome::Skipped {
            reason: "failure_backoff".into(),
        });
    }

    let synth_turns = vec![NamerTurn {
        user_text: clean_u.clone(),
        assistant_text: truncate_utf8_bytes(preview, 220).0.to_string(),
        is_trivial_confirmation: false,
        is_bare_handoff_without_reply: false,
    }];
    let prompt = build_namer_prompt(
        cur_name,
        identity.prefix.as_deref(),
        &synth_turns,
        &all_ws,
        None,
    );

    let fallback = || {
        synthesize_fallback_title(identity.prefix.as_deref(), &all_ws, &synth_turns)
            .unwrap_or_else(|| "💬 任务处理｜待归档收口".to_string())
    };
    let candidate = match invoke_agy_namer_cli(&cfg.session_naming.model, &prompt) {
        Ok((act, _)) if act == "keep" && validate_title_candidate(cur_name).is_ok() => {
            cur_name.to_string()
        }
        Ok((_, raw_cand)) => normalize_and_validate_candidate(&raw_cand, identity.prefix.as_deref())
            .unwrap_or_else(|_| fallback()),
        Err(_) => fallback(),
    };

    // Deduplicate against active Codex thread names
    let mut active_names = HashSet::new();
    if let Some(active_sql) = build_codex_active_names_sql(tid) {
        if let Some(act_out) =
            run_sqlite_readonly_tsv(&db_path, &active_sql, NAMER_SQLITE_TIMEOUT_MS)
        {
            for l in act_out.lines() {
                let t = l.trim();
                if !t.is_empty() {
                    active_names.insert(t.to_string());
                }
            }
        }
    }
    let created_iso = if created_sec > 0 {
        time::OffsetDateTime::from_unix_timestamp(created_sec)
            .ok()
            .and_then(|dt| dt.format(&time::format_description::well_known::Rfc3339).ok())
    } else {
        None
    };
    let final_title =
        disambiguate_duplicate_title(&candidate, &active_names, created_iso.as_deref());

    if final_title != cur_name {
        apply_codex_thread_name_preserving_ts(&codex_bin, &db_path, tid, &final_title)?;
    }

    state.conversation_id = state_key;
    state.last_auto_title = final_title.clone();
    state.last_fingerprint = fp;
    clear_namer_failure(&mut state);
    state.updated_at_ms = now_epoch_ms_u64();
    let _ = save_title_state(&titles_dir, &state);

    Ok(NamingOutcome::Renamed { title: final_title })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn seed_sqlite_for_test(db_path: &Path, ddl: &str) {
        if let Ok(st) = Command::new("sqlite3").arg(db_path).arg(ddl).status() {
            assert!(st.success(), "sqlite3 DDL seed failed");
            return;
        }
        let py_seed = "import sqlite3, sys; con = sqlite3.connect(sys.argv[1]); con.executescript(sys.argv[2]); con.commit(); con.close()";
        for bin in ["python3", "python"] {
            if let Ok(st) = Command::new(bin)
                .env("PYTHONUTF8", "1")
                .arg("-c")
                .arg(py_seed)
                .arg(db_path)
                .arg(ddl)
                .status()
            {
                if st.success() {
                    return;
                }
            }
        }
        panic!("neither sqlite3 nor python sqlite3 available to seed test DB");
    }

    #[test]
    fn codex_thread_id_sanitizer_and_sql_builders_reject_quotes_and_injection() {
        assert_eq!(
            sanitize_codex_thread_id(" 0194f1c2-3a4b-7c8d-9e0f-123456789abc "),
            Some("0194f1c2-3a4b-7c8d-9e0f-123456789abc")
        );
        assert_eq!(sanitize_codex_thread_id("thread_1.v2"), Some("thread_1.v2"));

        let malicious_ids = [
            "",
            "   ",
            "tid' OR '1'='1",
            "0194f1c2'; DROP TABLE threads; --",
            "tid\" OR \"1\"=\"1",
            "tid;DELETE",
            "tid with spaces",
            "../parent",
            "tid\\slash",
            "tid\0null",
        ];
        for bad in malicious_ids {
            assert!(
                sanitize_codex_thread_id(bad).is_none(),
                "expected rejection for {:?}",
                bad
            );
            assert!(build_codex_snapshot_select_sql(bad).is_none());
            assert!(build_codex_fallback_update_sql(bad, "🧩 Title｜Test").is_none());
            assert!(build_codex_restore_ts_sql(bad, 1, 2, 3, 4).is_none());
            assert!(build_codex_thread_lookup_sql(bad).is_none());
            assert!(build_codex_active_names_sql(bad).is_none());

            let cfg = HyperConfig {
                session_naming: crate::config::SessionNamingConfig {
                    enabled: true,
                    ..Default::default()
                },
                ..Default::default()
            };
            let outcome = process_codex_session_naming_with_options(&cfg, bad, &[], false)
                .expect("invalid id degrades cleanly to Skipped");
            assert_eq!(
                outcome,
                NamingOutcome::Skipped {
                    reason: "invalid_id".into()
                }
            );
        }

        let oversized = "a".repeat(129);
        assert!(sanitize_codex_thread_id(&oversized).is_none());

        // Single quotes in title are safely escaped in fallback UPDATE while tid stays strict.
        let update_sql = build_codex_fallback_update_sql(
            "0194f1c2-3a4b-7c8d-9e0f-123456789abc",
            "🧩 Core·Fix｜Handle user's 'quote'",
        )
        .expect("valid tid builds update sql");
        assert!(update_sql.contains("Handle user''s ''quote''"));
        assert!(update_sql.contains("WHERE id = '0194f1c2-3a4b-7c8d-9e0f-123456789abc';"));
    }

    #[test]
    fn codex_rename_rejects_injection_tids_and_preserves_timestamps_in_sqlite() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("state_5.sqlite");
        let valid_tid = "0194f1c2-3a4b-7c8d-9e0f-123456789abc";
        let canary_tid = "canary-thread-0001";
        let ddl = format!(
            "\
            CREATE TABLE threads (\
                id TEXT PRIMARY KEY,\
                name TEXT NOT NULL DEFAULT '',\
                updated_at INTEGER NOT NULL DEFAULT 0,\
                updated_at_ms INTEGER NOT NULL DEFAULT 0,\
                recency_at INTEGER NOT NULL DEFAULT 0,\
                recency_at_ms INTEGER NOT NULL DEFAULT 0,\
                archived INTEGER NOT NULL DEFAULT 0,\
                attached_thread_parent_id TEXT,\
                source TEXT NOT NULL DEFAULT 'vscode',\
                cwd TEXT NOT NULL DEFAULT '',\
                first_user_message TEXT NOT NULL DEFAULT '',\
                preview TEXT NOT NULL DEFAULT '',\
                created_at INTEGER NOT NULL DEFAULT 0\
            );\
            INSERT INTO threads (id, name, updated_at, updated_at_ms, recency_at, recency_at_ms, source, preview) \
                VALUES ('{valid_tid}', 'Old Title', 1700000100, 1700000100123, 1700000050, 1700000050456, 'vscode', 'fix parser');\
            INSERT INTO threads (id, name, updated_at, updated_at_ms, recency_at, recency_at_ms, source, preview) \
                VALUES ('{canary_tid}', 'Canary Title', 1700000200, 1700000200123, 1700000150, 1700000150456, 'vscode', 'canary');\
            "
        );
        seed_sqlite_for_test(&db_path, &ddl);

        let fake_codex = dir.path().join("fake-codex");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::write(&fake_codex, "#!/bin/sh\nexit 1\n").unwrap();
            fs::set_permissions(&fake_codex, fs::Permissions::from_mode(0o755)).unwrap();
        }
        #[cfg(not(unix))]
        {
            fs::write(&fake_codex, "").unwrap();
        }

        // Injection-like thread ID must fail before touching SQLite or spawning codex.
        let err = apply_codex_thread_name_preserving_ts(
            &fake_codex,
            &db_path,
            "canary-thread-0001' OR '1'='1",
            "Hacked",
        )
        .unwrap_err();
        assert!(err.to_string().contains("invalid or unsafe codex thread id"));

        // Verify canary and target rows remain untouched.
        let check_sql = format!(
            "SELECT id, name FROM threads WHERE id IN ('{}', '{}') ORDER BY id;",
            valid_tid, canary_tid
        );
        let before = run_sqlite_readonly_tsv(&db_path, &check_sql, 1_000).unwrap();
        assert!(before.contains(&format!("{valid_tid}\tOld Title")));
        assert!(before.contains(&format!("{canary_tid}\tCanary Title")));

        // When `sqlite3` CLI is present (Unix/CI), exercise the full fallback UPDATE + timestamp restore path.
        #[cfg(unix)]
        if Command::new("sqlite3")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
        {
            apply_codex_thread_name_preserving_ts(
                &fake_codex,
                &db_path,
                valid_tid,
                "🧩 Core·SQLite｜Fix thread's quote",
            )
            .expect("valid tid fallback SQLite update succeeds");

            let verify_sql = "SELECT id, name, updated_at, updated_at_ms, recency_at, recency_at_ms FROM threads ORDER BY id;";
            let after = run_sqlite_readonly_tsv(&db_path, verify_sql, 1_000).unwrap();
            assert!(after.contains(&format!(
                "{valid_tid}\t🧩 Core·SQLite｜Fix thread's quote\t1700000100\t1700000100123\t1700000050\t1700000050456"
            )));
            assert!(after.contains(&format!(
                "{canary_tid}\tCanary Title\t1700000200\t1700000200123\t1700000150\t1700000150456"
            )));
        }
    }
}
