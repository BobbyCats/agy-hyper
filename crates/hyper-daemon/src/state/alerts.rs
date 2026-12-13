use super::{now_ms, LiveQuotaSnapshot};
use crate::protocol::{QuotaAlert, RadarAttentionItem, RadarCompactSummary, SessionTreeSummary};
use hyper_core::bench::SessionBenchmark;
use hyper_core::config::HyperConfig;
use hyper_core::sessions::is_subagent_cleanly_parked;
use hyper_core::transcript::{
    inspect_transcript_tail, HealthLevel, TranscriptPulse, BANKED_RESET_QUOTA_THRESHOLD_PCT,
    FOUR_X_AGENT_REMEDIATION_HINT,
};
use hyper_core::usage::{
    is_orchestrator_executor_model, is_orchestrator_model, is_orchestrator_planner_model,
    is_orchestrator_transition,
};
use std::collections::HashSet;

const STALLED_SUBAGENT_IDLE_SECS: u64 = 90;
const SUBAGENT_ERROR_LOOP_THRESHOLD: u32 = 2;

pub(crate) fn severity_rank(sev: &str) -> u8 {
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

pub(crate) fn merge_subagent_attention_into_radar(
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

