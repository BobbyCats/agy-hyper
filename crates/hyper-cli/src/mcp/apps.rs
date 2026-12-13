use super::{env_plugin_root, unsafe_default_cwd_reason, ToolCallOutput};
use anyhow::{anyhow, Result};
use hyper_core::audit::{build_audit_report, BurnAuditReport};
use hyper_core::config::{truncate_utf8_bytes, HyperConfig, Profile};
use hyper_core::transcript::HealthLevel;
use hyper_core::usage::{
    default_brain_dirs, now_epoch_ms, UsageLedger, UsageWindow, UsageWindowReport,
};
use hyper_core::wal::{
    format_epoch_ms_rfc3339, inspect_transaction_diff, list_transactions,
    preflight_rollback_transaction, rollback_transaction, RollbackResult, WalManifest,
    WAL_REWIND_NOTE,
};
use hyper_daemon::client::{ensure_and_send, send_request, send_request_with_timeout};
use hyper_daemon::protocol::{
    CockpitSnapshot, DaemonRequest, DaemonResponse, EngineStatus, SubagentSnapshot,
};
use hyper_daemon::state::build_cockpit_snapshot;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Instant;

pub(super) const MCP_APP_MIME_TYPE: &str = "text/html;profile=mcp-app";
pub(super) const MAX_MCP_APP_BYTES: usize = 10 * 1024 * 1024;
pub(super) const MAX_STRUCTURED_DIFF_BYTES: usize = 256 * 1024;
pub(super) const MAX_INLINE_LIST_DIFF_BYTES: usize = 64 * 1024;
pub(super) const MAX_COCKPIT_TEXT_BYTES: usize = 2_000;
pub(super) const TX_DIFF_RESOURCE_URI: &str = "ui://agy-hyper/tx-diff.html";
pub(super) const COCKPIT_RESOURCE_URI: &str = "ui://agy-hyper/cockpit.html";

#[derive(Debug)]
pub(super) enum ResourceReadError {
    NotFound(String),
    Invalid(String),
}

pub(super) fn resource_definitions() -> Value {
    json!([
        {
            "uri": TX_DIFF_RESOURCE_URI,
            "name": "AGY Hyper TX Diff Viewer",
            "description": "Interactive WAL transaction timeline, unified diff viewer, and rollback controls.",
            "mimeType": MCP_APP_MIME_TYPE,
            "_meta": { "ui": { "prefersBorder": false } }
        },
        {
            "uri": COCKPIT_RESOURCE_URI,
            "name": "AGY Hyper Cockpit",
            "description": "Live telemetry cockpit for context warmth, subagent watchdog, usage ledger, burn audit, and WAL history.",
            "mimeType": MCP_APP_MIME_TYPE,
            "_meta": { "ui": { "prefersBorder": false } }
        }
    ])
}

fn env_mcp_apps_dir() -> Option<PathBuf> {
    std::env::var("AGY_HYPER_MCP_APPS_DIR")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

fn fallback_ui_html(title: &str, resource_uri: &str) -> String {
    format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width,initial-scale=1" />
<title>{title}</title>
<style>
  body {{
    margin: 0;
    padding: 16px;
    background: var(--color-background-primary, #111318);
    color: var(--color-text-primary, #e6e8ee);
    font-family: var(--font-sans, system-ui, -apple-system, sans-serif);
    font-size: 13px;
    line-height: 1.5;
  }}
  .card {{
    border: 1px solid var(--color-border-primary, #2b303b);
    border-radius: 8px;
    padding: 12px 14px;
    background: var(--color-background-secondary, #181b22);
  }}
  h1 {{ margin: 0 0 8px 0; font-size: 14px; font-weight: 600; }}
  pre {{
    margin: 8px 0 0 0;
    white-space: pre-wrap;
    word-break: break-word;
    font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
    font-size: 12px;
    color: var(--color-text-secondary, #a8b0c0);
  }}
</style>
</head>
<body>
  <div class="card">
    <h1>{title}</h1>
    <div id="status">Built-in fallback view ({resource_uri})</div>
    <pre id="payload">Waiting for tool payload...</pre>
  </div>
  <script>
  (function () {{
    var payloadEl = document.getElementById('payload');
    var statusEl = document.getElementById('status');
    window.addEventListener('message', function (ev) {{
      var msg = ev.data;
      if (!msg || typeof msg !== 'object') return;
      if (msg.method === 'ui/notifications/tool-result' && msg.params) {{
        var data = msg.params.structuredContent || msg.params;
        statusEl.textContent = 'Loaded payload';
        payloadEl.textContent = JSON.stringify(data, null, 2);
      }}
    }});
    try {{
      window.parent.postMessage({{
        jsonrpc: '2.0',
        id: 1,
        method: 'ui/initialize',
        params: {{ appInfo: {{ name: 'agy-hyper-fallback', version: '0.6.5' }}, capabilities: {{}} }}
      }}, '*');
      window.parent.postMessage({{
        jsonrpc: '2.0',
        method: 'ui/notifications/initialized',
        params: {{}}
      }}, '*');
    }} catch (_) {{}}
  }})();
  </script>
</body>
</html>
"#
    )
}

fn validate_ui_resource_bytes(bytes: &[u8], source_label: &str) -> Result<String, ResourceReadError> {
    if bytes.is_empty() {
        return Err(ResourceReadError::Invalid(format!(
            "UI resource '{}' is empty (0 bytes)",
            source_label
        )));
    }
    if bytes.len() >= MAX_MCP_APP_BYTES {
        return Err(ResourceReadError::Invalid(format!(
            "UI resource '{}' exceeds 10 MiB limit ({} bytes)",
            source_label,
            bytes.len()
        )));
    }
    String::from_utf8(bytes.to_vec()).map_err(|e| {
        ResourceReadError::Invalid(format!(
            "UI resource '{}' is not valid UTF-8: {}",
            source_label, e
        ))
    })
}

fn read_ui_resource_with_context(
    uri: &str,
    env_apps_dir: Option<&Path>,
    env_plugin_root: Option<&Path>,
    exe_path: Option<&Path>,
    home: Option<&Path>,
) -> Result<Value, ResourceReadError> {
    let (filename, fallback_title) = match uri.trim() {
        TX_DIFF_RESOURCE_URI => ("tx-diff.html", "AGY Hyper TX Diff Viewer"),
        COCKPIT_RESOURCE_URI => ("cockpit.html", "AGY Hyper Cockpit"),
        other => {
            return Err(ResourceReadError::NotFound(format!(
                "unknown resource URI '{}'",
                other
            )));
        }
    };

    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(dir) = env_apps_dir {
        candidates.push(dir.join(filename));
    }
    if let Some(root) = env_plugin_root {
        candidates.push(root.join("mcp_apps").join(filename));
    }
    if let Some(exe) = exe_path {
        if let Some(bin_dir) = exe.parent() {
            candidates.push(bin_dir.join("mcp_apps").join(filename));
            candidates.push(bin_dir.join("../mcp_apps").join(filename));
            candidates.push(bin_dir.join("../../plugin/mcp_apps").join(filename));
        }
    }
    if let Some(h) = home {
        candidates.push(
            h.join(".gemini")
                .join("config")
                .join("plugins")
                .join("agy-hyper")
                .join("mcp_apps")
                .join(filename),
        );
    }

    let mut html_opt: Option<String> = None;
    for candidate in candidates {
        match std::fs::read(&candidate) {
            Ok(bytes) => {
                let html = validate_ui_resource_bytes(&bytes, &candidate.display().to_string())?;
                html_opt = Some(html);
                break;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => {
                return Err(ResourceReadError::Invalid(format!(
                    "failed to read UI resource '{}': {}",
                    candidate.display(),
                    e
                )));
            }
        }
    }

    let html = match html_opt {
        Some(h) => h,
        None => {
            let fb = fallback_ui_html(fallback_title, uri);
            validate_ui_resource_bytes(fb.as_bytes(), uri)?
        }
    };

    Ok(json!({
        "contents": [
            {
                "uri": uri.trim(),
                "mimeType": MCP_APP_MIME_TYPE,
                "text": html,
                "_meta": { "ui": { "prefersBorder": false } }
            }
        ]
    }))
}

fn read_ui_resource(uri: &str) -> Result<Value, ResourceReadError> {
    let apps_dir = env_mcp_apps_dir();
    let plugin_root = env_plugin_root();
    let exe = std::env::current_exe().ok();
    let home = dirs::home_dir();

    read_ui_resource_with_context(
        uri,
        apps_dir.as_deref(),
        plugin_root.as_deref(),
        exe.as_deref(),
        home.as_deref(),
    )
}

pub(super) fn handle_resources_read(params: &Value) -> std::result::Result<Value, (i64, String)> {
    let uri = params
        .get("uri")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| (-32602, "missing 'uri' parameter".to_string()))?;

    read_ui_resource(uri).map_err(|err| match err {
        ResourceReadError::NotFound(m) => (-32002, m),
        ResourceReadError::Invalid(m) => (-32603, m),
    })
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn round4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

fn format_tx_summary(m: &WalManifest) -> String {
    let added: usize = m.files.iter().map(|f| f.lines_added).sum();
    let removed: usize = m.files.iter().map(|f| f.lines_removed).sum();
    if m.files.is_empty() {
        return "0 files".to_string();
    }
    if m.files.len() == 1 {
        return format!("{} (+{}/-{})", m.files[0].rel_path, added, removed);
    }
    let preview: Vec<&str> = m
        .files
        .iter()
        .take(2)
        .map(|f| f.rel_path.as_str())
        .collect();
    let more = if m.files.len() > 2 { ", …" } else { "" };
    format!(
        "{} files (+{}/-{}): {}{}",
        m.files.len(),
        added,
        removed,
        preview.join(", "),
        more
    )
}

pub(super) fn tx_manifest_to_json(m: &WalManifest) -> Value {
    let files: Vec<Value> = m
        .files
        .iter()
        .map(|f| {
            json!({
                "path": f.rel_path,
                "abs_path": f.abs_path,
                "added": f.lines_added,
                "removed": f.lines_removed
            })
        })
        .collect();
    json!({
        "tx_id": m.tx_id,
        "created_at": format_epoch_ms_rfc3339(m.timestamp_ms),
        "source": m.source,
        "summary": format_tx_summary(m),
        "files": files,
        "rolled_back": m.rolled_back
    })
}

pub(super) fn build_tx_diff_json(
    wal_dir: &Path,
    tx_id: &str,
    max_lines_per_file: usize,
    max_diff_bytes: usize,
) -> Result<Value> {
    let payload = inspect_transaction_diff(wal_dir, tx_id, max_lines_per_file)?;
    let mut combined = String::new();
    let mut files = Vec::with_capacity(payload.files.len());
    for (idx, f) in payload.files.iter().enumerate() {
        if idx > 0 && !combined.is_empty() && !combined.ends_with('\n') {
            combined.push('\n');
        }
        if !f.unified_diff.is_empty() {
            combined.push_str(&f.unified_diff);
            combined.push('\n');
        } else if let Some(reason) = &f.unavailable_reason {
            combined.push_str(&format!(
                "--- a/{}\n+++ b/{}\n# {}\n",
                f.rel_path, f.rel_path, reason
            ));
        } else {
            combined.push_str(&format!(
                "--- a/{}\n+++ b/{}\n# (no line changes)\n",
                f.rel_path, f.rel_path
            ));
        }
        files.push(json!({
            "path": f.rel_path,
            "abs_path": f.abs_path,
            "added": f.lines_added,
            "removed": f.lines_removed
        }));
    }

    let cap = max_diff_bytes.min(MAX_STRUCTURED_DIFF_BYTES);
    let (capped, was_cut) = truncate_utf8_bytes(&combined, cap);
    let diff_text = if was_cut {
        format!("{}\n... [diff truncated at {}B]", capped, cap)
    } else {
        capped.trim_end_matches('\n').to_string()
    };

    let mut diff_obj = json!({
        "tx_id": payload.tx_id,
        "diff_text": diff_text,
        "files": files,
        "rewind_note": WAL_REWIND_NOTE
    });
    if let Ok(pf) = preflight_rollback_transaction(wal_dir, tx_id) {
        if let Ok(pf_val) = serde_json::to_value(pf) {
            diff_obj["preflight"] = pf_val;
        }
    }
    Ok(diff_obj)
}

pub(super) fn build_rollback_json(rb: &RollbackResult) -> Value {
    let ok = rb.skipped_or_conflicts.is_empty();
    let mut parts = Vec::new();
    if !rb.restored_files.is_empty() {
        parts.push(format!("restored {} file(s)", rb.restored_files.len()));
    }
    if !rb.removed_created_files.is_empty() {
        parts.push(format!(
            "removed {} created file(s)",
            rb.removed_created_files.len()
        ));
    }
    if !rb.skipped_or_conflicts.is_empty() {
        parts.push(format!(
            "skipped {} conflict(s): {}",
            rb.skipped_or_conflicts.len(),
            rb.skipped_or_conflicts.join("; ")
        ));
    }
    let message = if parts.is_empty() {
        format!("Transaction {} had no files to modify.", rb.tx_id)
    } else if ok {
        format!("Rolled back {} ({}).", rb.tx_id, parts.join(", "))
    } else {
        format!("Rollback incomplete for {} ({}).", rb.tx_id, parts.join(", "))
    };
    let mut restored_files = rb.restored_files.clone();
    restored_files.extend(rb.removed_created_files.iter().cloned());
    json!({
        "ok": ok,
        "tx_id": rb.tx_id,
        "message": message,
        "restored_files": restored_files,
        "removed_created_files": rb.removed_created_files,
        "skipped_or_conflicts": rb.skipped_or_conflicts,
        "rewind_note": WAL_REWIND_NOTE
    })
}

pub(super) fn handle_app_tx_diff(wal_dir: &Path, args: Value) -> Result<ToolCallOutput> {
    let tx_id = args
        .get("tx_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("hyper_app_tx_diff requires 'tx_id'"))?;
    let max_lines = args
        .get("max_lines")
        .and_then(Value::as_u64)
        .unwrap_or(400) as usize;
    let diff_val = build_tx_diff_json(wal_dir, tx_id, max_lines, MAX_STRUCTURED_DIFF_BYTES)?;
    let file_count = diff_val
        .get("files")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    let text = format!("Loaded WAL diff for {} ({} file(s)).", tx_id, file_count);
    Ok(ToolCallOutput::with_structured(text, diff_val))
}

pub(super) fn handle_app_tx_rollback(
    wal_dir: &Path,
    workspace: Option<&str>,
    args: Value,
    started: Instant,
) -> Result<ToolCallOutput> {
    handle_app_tx_rollback_in(wal_dir, workspace, args, started, true)
}

pub(super) fn handle_app_tx_rollback_in(
    wal_dir: &Path,
    workspace: Option<&str>,
    args: Value,
    started: Instant,
    emit_telemetry: bool,
) -> Result<ToolCallOutput> {
    let tx_id = args
        .get("tx_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("hyper_app_tx_rollback requires 'tx_id'"))?;
    let preflight = args
        .get("preflight")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if preflight {
        let pf = preflight_rollback_transaction(wal_dir, tx_id)?;
        let structured = serde_json::to_value(&pf)?;
        let msg = format!(
            "Pre-flight {}: {} file(s), {} drifted (requires_force={}). {}",
            pf.tx_id,
            pf.files.len(),
            pf.drift_count,
            pf.requires_force,
            pf.rewind_note
        );
        return Ok(ToolCallOutput::with_structured(msg, structured));
    }
    let force = args.get("force").and_then(Value::as_bool).unwrap_or(false);
    let rb = rollback_transaction(wal_dir, tx_id, force)?;
    let notify_ws = (!rb.workspace_root.trim().is_empty())
        .then(|| rb.workspace_root.clone())
        .or_else(|| workspace.map(String::from));
    if emit_telemetry {
        let mut changed_paths = rb.restored_files.clone();
        changed_paths.extend(rb.removed_created_files.iter().cloned());
        if let Some(ws) = notify_ws.as_ref() {
            let _ = ensure_and_send(&DaemonRequest::NotifyChange {
                workspace: ws.clone(),
                paths: changed_paths.clone(),
            });
        }
        let _ = ensure_and_send(&DaemonRequest::TelemetryEvent {
            kind: "rollback".into(),
            conversation_id: None,
            workspace: notify_ws,
            paths: changed_paths,
            duration_ms: started.elapsed().as_millis() as u64,
            saved_ms: 0,
            turns_saved: 0,
            detail: format!("rollback {} ({} restored)", tx_id, rb.restored_files.len()),
            blocked: false,
        });
    }
    let structured = build_rollback_json(&rb);
    let msg = structured
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("Rollback completed.")
        .to_string();
    Ok(ToolCallOutput::with_structured(msg, structured))
}

pub(super) fn handle_app_set_profile(
    config_path: &Path,
    args: Value,
    notify_daemon: bool,
) -> Result<ToolCallOutput> {
    let raw = args
        .get("profile")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("hyper_app_set_profile requires 'profile'"))?;
    let profile = Profile::from_str_loose(raw).ok_or_else(|| {
        anyhow!(
            "invalid profile '{}'; expected observe|safe|balanced|hyper",
            raw
        )
    })?;
    let mut cfg = HyperConfig::load_from(config_path);
    cfg.apply_profile(profile);
    cfg.save_to(config_path)?;
    if notify_daemon {
        let _ = send_request(&DaemonRequest::SetProfile {
            profile: profile.as_str().to_string(),
        });
    }
    let name = profile.as_str();
    let structured = json!({
        "ok": true,
        "profile": name
    });
    Ok(ToolCallOutput::with_structured(
        format!("Profile switched to '{}'.", name),
        structured,
    ))
}

pub(crate) fn fallback_engine_status() -> EngineStatus {
    EngineStatus {
        pid: std::process::id(),
        version: hyper_core::version().into(),
        uptime_secs: 0,
        rss_mb: 0.0,
        active_workspaces: Vec::new(),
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
    }
}

fn format_subagent_rescue_prompt(s: &SubagentSnapshot, role: &str, state: &str) -> String {
    let short_id = &s.conversation_id[..s.conversation_id.len().min(8)];
    if s.error_loop || s.consecutive_error_streak >= 2 {
        let err_note = s
            .last_error_summary
            .as_deref()
            .filter(|t| !t.trim().is_empty())
            .map(|t| format!(" ({})", t.trim()))
            .unwrap_or_default();
        format!(
            "Subagent {} #{} hit {} consecutive errors{}. Verify what it already completed, kill the stuck subagent, and spawn a narrower fresh subagent for only the remaining work.",
            role, short_id, s.consecutive_error_streak, err_note
        )
    } else if s.stalled {
        format!(
            "Subagent {} #{} has been silent for {}s (likely hung). Inspect its latest progress, kill it if stuck, and continue only the remaining work in a fresh subagent.",
            role, short_id, s.idle_secs
        )
    } else {
        format!(
            "Inspect status of subagent {} #{} ({}, {} tokens) and collect its summary if ready.",
            role, short_id, state, s.total_tokens
        )
    }
}

fn build_cockpit_app_payload_with(
    args: &Value,
    cfg: &HyperConfig,
    wal_dir: &Path,
    ledger_path: &Path,
    try_daemon: bool,
) -> Value {
    let raw_window = args
        .get("usage_window")
        .and_then(Value::as_str)
        .unwrap_or("7d");
    let usage_window = UsageWindow::parse(raw_window);
    let audit_days = args
        .get("audit_days")
        .and_then(Value::as_u64)
        .unwrap_or(14)
        .clamp(1, 90) as u32;
    let explicit_ws = args
        .get("workspace")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let conv_id = args
        .get("conversation_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let allow_daemon = try_daemon && std::env::var_os("AGY_HYPER_BRAIN_DIR").is_none();

    let snapshot: CockpitSnapshot = if allow_daemon {
        match send_request_with_timeout(
            &DaemonRequest::Snapshot {
                conversation_id: conv_id.map(String::from),
                transcript_path: None,
            },
            1500,
        ) {
            Ok(DaemonResponse::Ok { data }) => serde_json::from_value(data).unwrap_or_else(|_| {
                build_cockpit_snapshot(
                    fallback_engine_status(),
                    cfg.clone(),
                    Vec::new(),
                    None,
                    None,
                    conv_id,
                    None,
                )
            }),
            _ => build_cockpit_snapshot(
                fallback_engine_status(),
                cfg.clone(),
                Vec::new(),
                None,
                None,
                conv_id,
                None,
            ),
        }
    } else {
        build_cockpit_snapshot(
            fallback_engine_status(),
            cfg.clone(),
            Vec::new(),
            None,
            None,
            conv_id,
            None,
        )
    };

    let usage_report: UsageWindowReport = if allow_daemon {
        match send_request_with_timeout(
            &DaemonRequest::UsageSummary {
                window: usage_window.as_str().to_string(),
                currency: None,
                tz_offset_mins: Some(0),
                force_sync: false,
            },
            1500,
        ) {
            Ok(DaemonResponse::Ok { data }) => serde_json::from_value(data).unwrap_or_else(|_| {
                let mut ledger = UsageLedger::load_from(ledger_path);
                let now_ms = now_epoch_ms();
                let outcome = ledger.sync_from_dirs(&default_brain_dirs(), now_ms);
                ledger.query_window(usage_window, cfg, None, 0, now_ms, outcome.scan_ms)
            }),
            _ => {
                let mut ledger = UsageLedger::load_from(ledger_path);
                let now_ms = now_epoch_ms();
                let outcome = ledger.sync_from_dirs(&default_brain_dirs(), now_ms);
                ledger.query_window(usage_window, cfg, None, 0, now_ms, outcome.scan_ms)
            }
        }
    } else {
        let mut ledger = UsageLedger::load_from(ledger_path);
        let now_ms = now_epoch_ms();
        let outcome = ledger.sync_from_dirs(&default_brain_dirs(), now_ms);
        ledger.query_window(usage_window, cfg, None, 0, now_ms, outcome.scan_ms)
    };

    let audit_report: BurnAuditReport = if allow_daemon {
        match send_request_with_timeout(
            &DaemonRequest::AuditReport {
                days: audit_days,
                max_sessions: 80,
                tz_offset_mins: 0,
            },
            2000,
        ) {
            Ok(DaemonResponse::Ok { data }) => serde_json::from_value(data)
                .unwrap_or_else(|_| build_audit_report(audit_days, 80, cfg, 0)),
            _ => build_audit_report(audit_days, 80, cfg, 0),
        }
    } else {
        build_audit_report(audit_days, 80, cfg, 0)
    };

    let txs = list_transactions(wal_dir, 15);
    let workspace = explicit_ws
        .map(String::from)
        .or_else(|| {
            snapshot
                .engine
                .active_workspaces
                .first()
                .map(|(w, _)| w.clone())
        })
        .or_else(|| {
            txs.iter()
                .map(|t| t.workspace_root.trim())
                .find(|s| !s.is_empty())
                .map(String::from)
        })
        .or_else(|| {
            let cwd = std::env::current_dir().ok()?;
            let exe = std::env::current_exe().ok();
            let home = dirs::home_dir();
            let env_root = env_plugin_root();
            if unsafe_default_cwd_reason(&cwd, exe.as_deref(), home.as_deref(), env_root.as_deref())
                .is_none()
            {
                Some(cwd.display().to_string())
            } else {
                None
            }
        })
        .unwrap_or_default();

    let pulse = snapshot.pulse.as_ref();
    let health_level = match pulse.map(|p| p.health).unwrap_or(HealthLevel::Green) {
        HealthLevel::Green => "green",
        HealthLevel::Yellow => "yellow",
        HealthLevel::Red => "red",
    };
    let context_tokens = pulse.map(|p| p.total_tokens).unwrap_or(0);
    let context_limit = pulse
        .map(|p| {
            if p.model_context_limit > 0 {
                p.model_context_limit
            } else if p.effective_red_tokens > 0 {
                p.effective_red_tokens
            } else {
                1_000_000
            }
        })
        .unwrap_or(1_000_000);
    let cache_ratio = pulse
        .filter(|p| p.total_tokens > 0)
        .map(|p| p.cache_hit_ratio)
        .or_else(|| snapshot.benchmark.as_ref().map(|b| b.cache_hit_ratio))
        .unwrap_or(0.0);
    let cache_ttl_secs = pulse
        .map(|p| p.effective_cache_ttl_secs)
        .unwrap_or(cfg.cache_warm_window_secs);
    let cache_ttl_source = pulse
        .map(|p| p.cache_ttl_source.clone())
        .unwrap_or_else(|| "default".to_string());
    let cache_age_secs = pulse
        .and_then(|p| p.seconds_since_last_planner)
        .unwrap_or(0);
    let active_model = pulse.and_then(|p| p.model.clone()).unwrap_or_default();

    let subagents: Vec<Value> = snapshot
        .session_tree
        .as_ref()
        .map(|tree| {
            tree.subagents
                .iter()
                .map(|s| {
                    let role = if !s.agent_name.trim().is_empty() {
                        s.agent_name.trim().to_string()
                    } else if !s.title.trim().is_empty() {
                        s.title.trim().to_string()
                    } else {
                        "subagent".to_string()
                    };
                    let state = if s.error_loop {
                        "error_loop"
                    } else if s.stalled {
                        "stalled"
                    } else if s.active {
                        "active"
                    } else {
                        "done"
                    };
                    let rescue_prompt = format_subagent_rescue_prompt(s, &role, state);
                    json!({
                        "id": s.conversation_id,
                        "role": role,
                        "state": state,
                        "stalled": s.stalled,
                        "idle_secs": s.idle_secs,
                        "crash_loop_count": s.consecutive_error_streak,
                        "context_tokens": s.total_tokens,
                        "rescue_prompt": rescue_prompt
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let fx_div = if usage_report.fx_rate > 0.0 {
        usage_report.fx_rate
    } else {
        1.0
    };
    let daily: Vec<Value> = usage_report
        .series
        .iter()
        .map(|pt| {
            let prompt_denom = pt.input_tokens.saturating_add(pt.cache_read_tokens);
            let hit_pct = if prompt_denom > 0 {
                round1((pt.cache_read_tokens as f64 / prompt_denom as f64) * 100.0)
            } else {
                0.0
            };
            json!({
                "date": pt.iso_key,
                "tokens": pt.total_tokens,
                "cache_hit_pct": hit_pct,
                "cost_usd": round4(pt.estimated_cost / fx_div),
                "cost": round4(pt.estimated_cost)
            })
        })
        .collect();

    let top_findings: Vec<String> = audit_report
        .findings
        .iter()
        .take(5)
        .map(|f| {
            if f.detail.trim().is_empty() {
                f.title.clone()
            } else {
                format!("{}: {}", f.title, f.detail)
            }
        })
        .collect();

    let recent_txs: Vec<Value> = txs
        .iter()
        .take(15)
        .map(|t| {
            json!({
                "tx_id": t.tx_id,
                "created_at": format_epoch_ms_rfc3339(t.timestamp_ms),
                "source": t.source,
                "summary": format_tx_summary(t),
                "files_count": t.files.len(),
                "rolled_back": t.rolled_back
            })
        })
        .collect();

    json!({
        "version": hyper_core::version(),
        "profile": cfg.profile.as_str(),
        "workspace": workspace,
        "health": {
            "level": health_level,
            "context_tokens": context_tokens,
            "context_limit": context_limit,
            "cache_hit_pct": round1(cache_ratio * 100.0),
            "cache_ttl_secs": cache_ttl_secs,
            "cache_ttl_source": cache_ttl_source,
            "cache_age_secs": cache_age_secs,
            "active_model": active_model
        },
        "subagents": subagents,
        "usage": {
            "window": usage_report.window,
            "total_input": usage_report.total_input_tokens,
            "total_cache_read": usage_report.total_cache_read_tokens,
            "total_output": usage_report.total_output_tokens,
            "est_cost_usd": usage_report.estimated_cost_usd,
            "est_cost": usage_report.estimated_cost,
            "currency": usage_report.currency,
            "daily": daily
        },
        "audit": {
            "grade": audit_report.verdict,
            "cache_hit_pct": round1(audit_report.overall_cache_hit_ratio * 100.0),
            "first_edit_p50_tokens": audit_report.first_edit_p50_tokens.unwrap_or(0),
            "split_cache_drop_pct": audit_report.split_cache.headline_cache_drop_pct,
            "top_findings": top_findings
        },
        "recent_txs": recent_txs,
        "quota_alerts": snapshot.quota_alerts,
        "orchestrator_active": snapshot.orchestrator_active,
        "radar_summary": snapshot.radar_summary
    })
}

fn format_cockpit_text_summary(payload: &Value) -> String {
    let ver = payload["version"].as_str().unwrap_or(hyper_core::version());
    let profile = payload["profile"].as_str().unwrap_or("balanced");
    let health = &payload["health"];
    let level = health["level"].as_str().unwrap_or("green");
    let ctx_tok = health["context_tokens"].as_u64().unwrap_or(0);
    let ctx_lim = health["context_limit"].as_u64().unwrap_or(1_000_000);
    let cache_pct = health["cache_hit_pct"].as_f64().unwrap_or(0.0);
    let ttl_secs = health["cache_ttl_secs"].as_u64().unwrap_or(240);
    let model = health["active_model"].as_str().unwrap_or("");
    let sub_arr = payload["subagents"].as_array();
    let sub_count = sub_arr.map(Vec::len).unwrap_or(0);
    let unhealthy_subs = sub_arr
        .map(|arr| {
            arr.iter()
                .filter(|s| {
                    s["stalled"].as_bool().unwrap_or(false)
                        || s["crash_loop_count"].as_u64().unwrap_or(0) >= 2
                })
                .count()
        })
        .unwrap_or(0);
    let usage = &payload["usage"];
    let u_win = usage["window"].as_str().unwrap_or("7d");
    let est_usd = usage["est_cost_usd"].as_f64().unwrap_or(0.0);
    let audit = &payload["audit"];
    let grade = audit["grade"].as_str().unwrap_or("HEALTHY");
    let tx_count = payload["recent_txs"].as_array().map(Vec::len).unwrap_or(0);
    let orch_note = if payload["orchestrator_active"].as_bool().unwrap_or(false) {
        " · Orchestrator"
    } else {
        ""
    };
    let alert_titles: Vec<&str> = payload["quota_alerts"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter(|a| a["severity"].as_str() != Some("info"))
                .filter_map(|a| a["title"].as_str())
                .take(3)
                .collect()
        })
        .unwrap_or_default();
    let alert_line = if alert_titles.is_empty() {
        String::new()
    } else {
        format!("\nAlerts: {}", alert_titles.join(" | "))
    };

    let model_note = if model.is_empty() {
        "n/a".to_string()
    } else {
        model.to_string()
    };
    let text = format!(
        "# AGY Hyper Cockpit v{} (profile: {}{})\n\
         Health: {} · Context: {:.1}k/{:.0}k · Cache: {:.1}% (TTL {}s) · Model: {}\n\
         Subagents: {} ({} needing attention) · Usage ({}): ${:.2} USD · Audit: {} · WAL TXs: {}{}",
        ver,
        profile,
        orch_note,
        level.to_uppercase(),
        ctx_tok as f64 / 1000.0,
        ctx_lim as f64 / 1000.0,
        cache_pct,
        ttl_secs,
        model_note,
        sub_count,
        unhealthy_subs,
        u_win,
        est_usd,
        grade,
        tx_count,
        alert_line
    );
    let (capped, _) = truncate_utf8_bytes(&text, MAX_COCKPIT_TEXT_BYTES);
    capped.to_string()
}

pub(super) fn handle_cockpit(args: Value, cfg: &HyperConfig) -> Result<ToolCallOutput> {
    let payload = build_cockpit_app_payload_with(
        &args,
        cfg,
        &HyperConfig::wal_dir(),
        &HyperConfig::ledger_path(),
        true,
    );
    let summary = format_cockpit_text_summary(&payload);
    Ok(ToolCallOutput::with_structured(summary, payload))
}

pub(super) fn handle_app_cockpit_data(args: Value, cfg: &HyperConfig) -> Result<ToolCallOutput> {
    let payload = build_cockpit_app_payload_with(
        &args,
        cfg,
        &HyperConfig::wal_dir(),
        &HyperConfig::ledger_path(),
        true,
    );
    let summary = format_cockpit_text_summary(&payload);
    Ok(ToolCallOutput::with_structured(summary, payload))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::{handle_tx_in, tool_definitions};
    use hyper_core::jail::WorkspaceJail;
    use hyper_core::tx_edit::{apply_transactional_edits_with_writer, FileEditOp};

    #[test]
    fn resources_list_and_read_follow_resolution_chain_and_size_guards() {
        let listed = resource_definitions();
        let arr = listed.as_array().expect("resources array");
        assert_eq!(arr.len(), 2);
        for expected_uri in [TX_DIFF_RESOURCE_URI, COCKPIT_RESOURCE_URI] {
            let item = arr
                .iter()
                .find(|r| r["uri"] == expected_uri)
                .expect("expected UI resource");
            assert_eq!(item["mimeType"], MCP_APP_MIME_TYPE);
            assert_eq!(item["_meta"]["ui"]["prefersBorder"], false);
        }

        let tmp = std::env::temp_dir().join(format!(
            "agy-hyper-mcp-res-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let env_dir = tmp.join("override_apps");
        let plugin_root = tmp.join("plugin_root");
        let exe_dir = tmp.join("bin_parent/bin");
        let sibling_apps = tmp.join("bin_parent/mcp_apps");
        let empty_home = tmp.join("empty_home");
        std::fs::create_dir_all(&env_dir).unwrap();
        std::fs::create_dir_all(plugin_root.join("mcp_apps")).unwrap();
        std::fs::create_dir_all(&exe_dir).unwrap();
        std::fs::create_dir_all(&sibling_apps).unwrap();
        std::fs::create_dir_all(&empty_home).unwrap();
        let fake_exe = exe_dir.join("agy-hyper");
        std::fs::write(&fake_exe, b"").unwrap();

        // 1. Built-in fallback when no files exist
        let fb = read_ui_resource_with_context(
            TX_DIFF_RESOURCE_URI,
            None,
            None,
            Some(&fake_exe),
            Some(&empty_home),
        )
        .unwrap();
        let fb_item = &fb["contents"][0];
        assert_eq!(fb_item["uri"], TX_DIFF_RESOURCE_URI);
        assert_eq!(fb_item["mimeType"], MCP_APP_MIME_TYPE);
        assert_eq!(fb_item["_meta"]["ui"]["prefersBorder"], false);
        assert!(fb_item["text"].as_str().unwrap().contains("<!DOCTYPE html>"));

        // 2. Sibling ../mcp_apps relative to binary
        std::fs::write(
            sibling_apps.join("tx-diff.html"),
            "<!DOCTYPE html><div>sibling</div>",
        )
        .unwrap();
        let sib = read_ui_resource_with_context(
            TX_DIFF_RESOURCE_URI,
            None,
            None,
            Some(&fake_exe),
            Some(&empty_home),
        )
        .unwrap();
        assert!(sib["contents"][0]["text"]
            .as_str()
            .unwrap()
            .contains("sibling"));

        // 3. PLUGIN_ROOT overrides sibling
        std::fs::write(
            plugin_root.join("mcp_apps/tx-diff.html"),
            "<!DOCTYPE html><div>plugin-root</div>",
        )
        .unwrap();
        let pr = read_ui_resource_with_context(
            TX_DIFF_RESOURCE_URI,
            None,
            Some(&plugin_root),
            Some(&fake_exe),
            Some(&empty_home),
        )
        .unwrap();
        assert!(pr["contents"][0]["text"]
            .as_str()
            .unwrap()
            .contains("plugin-root"));

        // 4. AGY_HYPER_MCP_APPS_DIR overrides PLUGIN_ROOT
        std::fs::write(
            env_dir.join("tx-diff.html"),
            "<!DOCTYPE html><div>env-override</div>",
        )
        .unwrap();
        let ov = read_ui_resource_with_context(
            TX_DIFF_RESOURCE_URI,
            Some(&env_dir),
            Some(&plugin_root),
            Some(&fake_exe),
            Some(&empty_home),
        )
        .unwrap();
        assert!(ov["contents"][0]["text"]
            .as_str()
            .unwrap()
            .contains("env-override"));

        // 5. Empty file rejected
        std::fs::write(env_dir.join("cockpit.html"), b"").unwrap();
        let empty_err = read_ui_resource_with_context(
            COCKPIT_RESOURCE_URI,
            Some(&env_dir),
            None,
            Some(&fake_exe),
            Some(&empty_home),
        )
        .unwrap_err();
        assert!(matches!(empty_err, ResourceReadError::Invalid(_)));

        // 6. >= 10 MiB payload rejected
        let oversized = vec![b'a'; MAX_MCP_APP_BYTES];
        let size_err = validate_ui_resource_bytes(&oversized, "oversized.html").unwrap_err();
        assert!(matches!(size_err, ResourceReadError::Invalid(_)));

        // 7. Unknown URI returns NotFound
        let nf = read_ui_resource_with_context(
            "ui://agy-hyper/missing.html",
            None,
            None,
            Some(&fake_exe),
            Some(&empty_home),
        )
        .unwrap_err();
        assert!(matches!(nf, ResourceReadError::NotFound(_)));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn tools_list_exposes_mcp_apps_meta_entrypoints_and_app_only_visibility() {
        let mut observe_cfg = HyperConfig::default();
        observe_cfg.apply_profile(Profile::Observe);
        let defs = tool_definitions(&observe_cfg);
        let tools = defs.as_array().unwrap();

        // Model code-accel tools hidden in Observe, but UI/cockpit/app-only tools stay enabled
        assert!(tools.iter().all(|t| t["name"] != "hyper_pack"));
        assert!(tools.iter().all(|t| t["name"] != "hyper_edit"));

        let tx = tools
            .iter()
            .find(|t| t["name"] == "hyper_tx")
            .expect("hyper_tx present in observe");
        assert_eq!(tx["_meta"]["ui"]["resourceUri"], TX_DIFF_RESOURCE_URI);

        let cockpit = tools
            .iter()
            .find(|t| t["name"] == "hyper_cockpit")
            .expect("hyper_cockpit present in observe");
        assert_eq!(cockpit["_meta"]["ui"]["resourceUri"], COCKPIT_RESOURCE_URI);
        let entrypoints = cockpit["_meta"]["com.google.antigravity/ui"]["entrypoints"]
            .as_array()
            .expect("entrypoints array");
        assert_eq!(entrypoints.len(), 2);
        assert_eq!(entrypoints[0]["type"], "aux_pane");
        assert_eq!(entrypoints[0]["title"], "AGY Hyper Cockpit");
        assert_eq!(entrypoints[1]["type"], "global");
        assert_eq!(entrypoints[1]["title"], "AGY Hyper");
        assert!(cockpit["inputSchema"].get("required").is_none());

        for app_tool in [
            "hyper_app_tx_diff",
            "hyper_app_tx_rollback",
            "hyper_app_cockpit_data",
            "hyper_app_set_profile",
        ] {
            let def = tools
                .iter()
                .find(|t| t["name"] == app_tool)
                .unwrap_or_else(|| panic!("missing app-only tool {}", app_tool));
            assert_eq!(def["_meta"]["ui"]["visibility"], json!(["app"]));
        }
    }

    #[test]
    fn hyper_tx_and_app_tx_tools_emit_contract_structured_content_and_rollback() {
        let tmp = std::env::temp_dir().join(format!(
            "agy-hyper-mcp-tx-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let ws = tmp.join("repo");
        let wal = tmp.join("wal");
        std::fs::create_dir_all(ws.join("src")).unwrap();
        let file = ws.join("src/lib.rs");
        std::fs::write(
            &file,
            "pub fn greeting() -> &'static str {\n    \"hello\"\n}\n",
        )
        .unwrap();

        let jail = WorkspaceJail::new(ws.to_str().unwrap(), false, true).unwrap();
        let tx_res = apply_transactional_edits_with_writer(
            &jail,
            &[FileEditOp {
                path: "src/lib.rs".into(),
                old_text: Some("\"hello\"".into()),
                new_text: Some("\"world\"".into()),
                symbol: None,
                create_content: None,
                expected_etag: None,
                replace_all: false,
            }],
            &wal,
            50,
            Some("test-writer"),
        )
        .unwrap();

        // 1. hyper_tx action=list
        let list_out = handle_tx_in(
            &wal,
            Some(ws.to_str().unwrap()),
            json!({ "action": "list", "limit": 10 }),
            Instant::now(),
            false,
        )
        .unwrap();
        assert!(list_out.text.contains("# WAL transactions (1)"));
        assert!(list_out.text.contains(&tx_res.tx_id));
        let sc = list_out
            .structured_content
            .expect("structuredContent present");
        assert_eq!(sc["action"], "list");
        assert_eq!(sc["selected_tx_id"], tx_res.tx_id);
        let txs = sc["transactions"].as_array().unwrap();
        assert_eq!(txs.len(), 1);
        assert_eq!(txs[0]["tx_id"], tx_res.tx_id);
        assert_eq!(txs[0]["source"], "hyper_edit");
        assert_eq!(txs[0]["rolled_back"], false);
        assert!(txs[0]["created_at"].as_str().unwrap().contains('T'));
        assert_eq!(txs[0]["files"][0]["path"], "src/lib.rs");
        assert!(!txs[0]["files"][0]["abs_path"].as_str().unwrap().is_empty());
        assert_eq!(txs[0]["files"][0]["added"], 1);
        assert_eq!(txs[0]["files"][0]["removed"], 1);
        assert!(
            sc["diff"]["diff_text"]
                .as_str()
                .unwrap()
                .contains("-\"hello\"")
                || sc["diff"]["diff_text"]
                    .as_str()
                    .unwrap()
                    .contains("\"world\"")
        );

        // 2. hyper_app_tx_diff
        let diff_out = handle_app_tx_diff(&wal, json!({ "tx_id": tx_res.tx_id })).unwrap();
        let diff_sc = diff_out
            .structured_content
            .expect("diff structuredContent");
        assert_eq!(diff_sc["tx_id"], tx_res.tx_id);
        assert!(
            diff_sc["diff_text"]
                .as_str()
                .unwrap()
                .contains("+\"world\"")
                || diff_sc["diff_text"]
                    .as_str()
                    .unwrap()
                    .contains("+    \"world\"")
        );
        assert_eq!(diff_sc["files"][0]["path"], "src/lib.rs");
        assert_eq!(diff_sc["files"][0]["added"], 1);
        assert_eq!(diff_sc["files"][0]["removed"], 1);
        assert_eq!(diff_sc["rewind_note"], hyper_core::wal::WAL_REWIND_NOTE);
        assert_eq!(diff_sc["preflight"]["drift_count"], 0);
        assert_eq!(diff_sc["preflight"]["requires_force"], false);

        // 2b. hyper_app_tx_rollback with preflight=true (clean & drifted) performs read-only check without mutating files
        let pf_clean_out = handle_app_tx_rollback_in(
            &wal,
            Some(ws.to_str().unwrap()),
            json!({ "tx_id": tx_res.tx_id, "preflight": true }),
            Instant::now(),
            false,
        )
        .unwrap();
        let pf_clean = pf_clean_out
            .structured_content
            .expect("preflight structuredContent");
        assert_eq!(pf_clean["preflight"], true);
        assert_eq!(pf_clean["tx_id"], tx_res.tx_id);
        assert_eq!(pf_clean["drift_count"], 0);
        assert_eq!(pf_clean["requires_force"], false);
        assert_eq!(pf_clean["rewind_note"], hyper_core::wal::WAL_REWIND_NOTE);
        assert_eq!(pf_clean["files"][0]["path"], "src/lib.rs");
        assert_eq!(pf_clean["files"][0]["exists"], true);
        assert_eq!(pf_clean["files"][0]["drifted"], false);
        assert!(std::fs::read_to_string(&file).unwrap().contains("\"world\""));

        // Introduce external drift and verify preflight detects it without touching the file
        std::fs::write(
            &file,
            "pub fn greeting() -> &'static str {\n    \"drifted\"\n}\n",
        )
        .unwrap();
        let pf_drift_out = handle_tx_in(
            &wal,
            Some(ws.to_str().unwrap()),
            json!({ "action": "rollback", "tx_id": tx_res.tx_id, "preflight": true }),
            Instant::now(),
            false,
        )
        .unwrap();
        let pf_drift = pf_drift_out
            .structured_content
            .expect("drifted preflight structuredContent");
        assert_eq!(pf_drift["preflight"], true);
        assert_eq!(pf_drift["drift_count"], 1);
        assert_eq!(pf_drift["requires_force"], true);
        assert_eq!(pf_drift["files"][0]["drifted"], true);
        assert_eq!(pf_drift["rewind_note"], hyper_core::wal::WAL_REWIND_NOTE);
        assert!(std::fs::read_to_string(&file)
            .unwrap()
            .contains("\"drifted\""));

        // Restore post-tx content so normal non-force rollback proceeds cleanly
        std::fs::write(
            &file,
            "pub fn greeting() -> &'static str {\n    \"world\"\n}\n",
        )
        .unwrap();

        // 3. hyper_app_tx_rollback
        let rb_out = handle_app_tx_rollback_in(
            &wal,
            Some(ws.to_str().unwrap()),
            json!({ "tx_id": tx_res.tx_id }),
            Instant::now(),
            false,
        )
        .unwrap();
        let rb_sc = rb_out
            .structured_content
            .expect("rollback structuredContent");
        assert_eq!(rb_sc["ok"], true);
        assert_eq!(rb_sc["tx_id"], tx_res.tx_id);
        assert_eq!(rb_sc["restored_files"], json!(["src/lib.rs"]));
        assert_eq!(rb_sc["rewind_note"], hyper_core::wal::WAL_REWIND_NOTE);
        let restored_body = std::fs::read_to_string(&file).unwrap();
        assert!(restored_body.contains("\"hello\""));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn hyper_cockpit_empty_call_and_app_set_profile_match_contract() {
        let tmp = std::env::temp_dir().join(format!(
            "agy-hyper-mcp-cockpit-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let wal = tmp.join("wal");
        let ledger = tmp.join("usage_ledger.json");
        let cfg_path = tmp.join("config.json");

        // Test hyper_app_set_profile
        let set_out =
            handle_app_set_profile(&cfg_path, json!({ "profile": "safe" }), false).unwrap();
        let set_sc = set_out.structured_content.unwrap();
        assert_eq!(set_sc["ok"], true);
        assert_eq!(set_sc["profile"], "safe");
        let loaded = HyperConfig::load_from(&cfg_path);
        assert_eq!(loaded.profile, Profile::Safe);
        assert!(handle_app_set_profile(&cfg_path, json!({ "profile": "invalid" }), false).is_err());

        // Test hyper_cockpit / hyper_app_cockpit_data with empty `{}` args (no daemon required)
        let payload = build_cockpit_app_payload_with(&json!({}), &loaded, &wal, &ledger, false);
        assert_eq!(payload["version"], hyper_core::version());
        assert_eq!(payload["profile"], "safe");
        assert!(payload["workspace"].is_string());

        let health = &payload["health"];
        assert!(matches!(
            health["level"].as_str(),
            Some("green" | "yellow" | "red")
        ));
        assert!(health["context_tokens"].is_u64());
        assert!(health["context_limit"].as_u64().unwrap_or(0) > 0);
        assert!(health["cache_hit_pct"].is_f64());
        assert!(health["cache_ttl_secs"].is_u64());
        assert!(health["cache_ttl_source"].is_string());
        assert!(health["cache_age_secs"].is_u64());
        assert!(health["active_model"].is_string());

        assert!(payload["subagents"].is_array());
        assert_eq!(payload["usage"]["window"], "7d");
        assert!(payload["usage"]["total_input"].is_u64());
        assert!(payload["usage"]["total_cache_read"].is_u64());
        assert!(payload["usage"]["total_output"].is_u64());
        assert!(payload["usage"]["est_cost_usd"].is_f64());
        assert!(payload["usage"]["currency"].is_string());
        assert!(payload["usage"]["daily"].is_array());

        assert!(payload["audit"]["grade"].is_string());
        assert!(payload["audit"]["cache_hit_pct"].is_f64());
        assert!(payload["audit"]["first_edit_p50_tokens"].is_u64());
        assert!(payload["audit"]["split_cache_drop_pct"].is_f64());
        assert!(payload["audit"]["top_findings"].is_array());

        assert!(payload["recent_txs"].is_array());
        assert!(payload["quota_alerts"].is_array());
        assert!(payload["orchestrator_active"].is_boolean());
        assert!(payload["radar_summary"].is_object());
        assert!(payload["radar_summary"]["attention_items"].is_array());

        let text = format_cockpit_text_summary(&payload);
        assert!(text.len() <= MAX_COCKPIT_TEXT_BYTES);
        assert!(text.contains("AGY Hyper Cockpit"));
        assert!(text.contains("profile: safe"));

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
