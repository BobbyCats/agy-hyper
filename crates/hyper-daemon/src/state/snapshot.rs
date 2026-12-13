use super::{
    count_unhealthy_active_children, evaluate_live_quota_alerts, is_active_redline,
    is_error_loop_subagent, is_stalled_subagent, merge_subagent_attention_into_radar, now_ms,
    BenchCache, InFlightPrewarm, LiveQuotaSnapshot, UsageLedgerCache,
};
use crate::protocol::{
    AuditEvent, CockpitSnapshot, EngineStatus, LiveSplitCacheSummary, PrewarmedCheck,
    RadarCompactSummary, SessionTreeSummary, StatuslinePulseResponse, SubagentSnapshot,
};
use hyper_core::bench::{analyze_transcript, SessionBenchmark};
use hyper_core::config::HyperConfig;
use hyper_core::os_watchdog::OsWatchdogSummary;
use hyper_core::radar::{build_radar_compact_summary, build_session_radar, SessionRadarResponse};
use hyper_core::sessions::{
    collect_descendant_sessions, discover_primary_transcript, discover_session_summaries,
    is_subagent_cleanly_parked, resolve_root_conversation_id,
};
use hyper_core::transcript::{inspect_transcript_tail, resolve_transcript_path, HealthLevel};
use hyper_core::update::load_update_state;
use hyper_core::usage::{
    build_session_usage, is_orchestrator_model, is_orchestrator_transition, model_ttl_family,
    ModelTtlEstimate, TokenBucket, UsageLedger,
};
use hyper_core::wal::{list_transactions, rollback_transaction, RollbackResult};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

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

pub fn execute_rollback_unlocked(tx_id: &str, force: bool) -> Result<RollbackResult, String> {
    rollback_transaction(&HyperConfig::wal_dir(), tx_id, force).map_err(|e| e.to_string())
}

