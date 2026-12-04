mod apps;

#[cfg(test)]
pub(crate) use apps::fallback_engine_status;

use anyhow::{anyhow, Result};
use apps::{
    build_rollback_json, build_tx_diff_json, handle_app_cockpit_data, handle_app_set_profile,
    handle_app_tx_diff, handle_app_tx_rollback, handle_cockpit, handle_resources_read,
    resource_definitions, tx_manifest_to_json, COCKPIT_RESOURCE_URI, MAX_COCKPIT_TEXT_BYTES,
    MAX_INLINE_LIST_DIFF_BYTES, MAX_STRUCTURED_DIFF_BYTES, TX_DIFF_RESOURCE_URI,
};
use hyper_core::config::{truncate_utf8_bytes, HyperConfig};
use hyper_core::context_pack::{build_context_pack, ContextPackRequest};
use hyper_core::git::inspect_repo;
use hyper_core::jail::WorkspaceJail;
use hyper_core::runner::{discover_presets, run_check, CheckRequest};
use hyper_core::search::{batch_search, glob_files, SearchQuery};
use hyper_core::tx_edit::{apply_transactional_edits_with_writer, FileEditOp};
use hyper_core::wal::{
    list_transactions, preflight_rollback_transaction, rollback_transaction, WalManifest,
    WAL_REWIND_NOTE,
};
use hyper_daemon::client::ensure_and_send;
use hyper_daemon::protocol::{DaemonRequest, DaemonResponse, DrillOutput, HandleStored};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

const MCP_PROTOCOL_VERSION: &str = "2024-11-05";

pub(super) struct ToolCallOutput {
    pub(super) text: String,
    pub(super) structured_content: Option<Value>,
}

impl ToolCallOutput {
    pub(super) fn text_only(text: String) -> Self {
        Self {
            text,
            structured_content: None,
        }
    }

    pub(super) fn with_structured(text: String, structured: Value) -> Self {
        Self {
            text,
            structured_content: Some(structured),
        }
    }
}

fn initialize_result() -> Value {
    json!({
        "protocolVersion": MCP_PROTOCOL_VERSION,
        "capabilities": {
            "tools": { "listChanged": false },
            "resources": {}
        },
        "serverInfo": { "name": "agy-hyper", "version": hyper_core::version() }
    })
}

pub fn run_mcp_stdio() -> Result<()> {
    let stdin = io::stdin();
    let stdout = Arc::new(Mutex::new(io::stdout()));
    let active_cancels: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let mut workers: Vec<std::thread::JoinHandle<()>> = Vec::new();

    let cancel_on_exit = active_cancels.clone();
    std::thread::spawn(move || {
        if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            rt.block_on(async {
                let _ = tokio::signal::ctrl_c().await;
                if let Ok(map) = cancel_on_exit.lock() {
                    for flag in map.values() {
                        flag.store(true, Ordering::Relaxed);
                    }
                }
            });
        }
    });

    for line in stdin.lock().lines() {
        let Ok(raw) = line else { break };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                write_json(
                    &stdout,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": Value::Null,
                        "error": { "code": -32700, "message": format!("Parse error: {}", e) }
                    }),
                );
                continue;
            }
        };

        let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
        let id = msg.get("id").cloned();

        if method == "notifications/initialized" {
            continue;
        }
        if method == "notifications/cancelled" {
            if let Some(req_id) = msg.get("params").and_then(|p| p.get("requestId")) {
                if let Ok(map) = active_cancels.lock() {
                    if let Some(flag) = map.get(&req_id.to_string()) {
                        flag.store(true, Ordering::Relaxed);
                    }
                }
            }
            continue;
        }

        let Some(req_id) = id else { continue };

        match method {
            "initialize" => write_json(
                &stdout,
                &json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "result": initialize_result()
                }),
            ),
            "ping" => write_json(
                &stdout,
                &json!({ "jsonrpc": "2.0", "id": req_id, "result": {} }),
            ),
            "resources/list" => write_json(
                &stdout,
                &json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "result": { "resources": resource_definitions() }
                }),
            ),
            "resources/read" => {
                let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));
                let resp = match handle_resources_read(&params) {
                    Ok(res) => json!({ "jsonrpc": "2.0", "id": req_id, "result": res }),
                    Err((code, message)) => json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "error": { "code": code, "message": message }
                    }),
                };
                write_json(&stdout, &resp);
            }
            "tools/list" => {
                let cfg = HyperConfig::load();
                write_json(
                    &stdout,
                    &json!({ "jsonrpc": "2.0", "id": req_id, "result": { "tools": tool_definitions(&cfg) } }),
                )
            }
            "tools/call" => {
                let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));
                let stdout_c = stdout.clone();
                let cancels_c = active_cancels.clone();
                let key = req_id.to_string();
                let cancel_flag = Arc::new(AtomicBool::new(false));
                if let Ok(mut map) = cancels_c.lock() {
                    map.insert(key.clone(), cancel_flag.clone());
                }
                workers.retain(|h| !h.is_finished());

                workers.push(std::thread::spawn(move || {
                    let result = dispatch_tool(&params, cancel_flag);
                    if let Ok(mut map) = cancels_c.lock() {
                        map.remove(&key);
                    }
                    let resp = match result {
                        Ok(out) => {
                            let mut res = json!({
                                "content": [{ "type": "text", "text": out.text }],
                                "isError": false
                            });
                            if let Some(sc) = out.structured_content {
                                res["structuredContent"] = sc;
                            }
                            json!({
                                "jsonrpc": "2.0",
                                "id": req_id,
                                "result": res
                            })
                        }
                        Err(err) => json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "result": { "content": [{ "type": "text", "text": format!("ERROR: {}", err) }], "isError": true }
                        }),
                    };
                    write_json(&stdout_c, &resp);
                }));
            }
            _ => write_json(
                &stdout,
                &json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "error": { "code": -32601, "message": format!("Method not found: {}", method) }
                }),
            ),
        }
    }

    for h in workers {
        let _ = h.join();
    }
    Ok(())
}

fn write_json(stdout: &Arc<Mutex<io::Stdout>>, val: &Value) {
    if let Ok(mut out) = stdout.lock() {
        if let Ok(s) = serde_json::to_string(val) {
            let _ = writeln!(out, "{}", s);
            let _ = out.flush();
        }
    }
}

fn canonical_or_raw(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn is_installed_plugin_dir(
    candidate: &Path,
    exe_path: Option<&Path>,
    home: Option<&Path>,
    env_plugin_root: Option<&Path>,
) -> bool {
    let cand = canonical_or_raw(candidate);
    // Developing a Rust source checkout (e.g. agy-hyper repo itself) is never a deployed plugin dir.
    if cand.join("Cargo.toml").is_file() {
        return false;
    }

    if let Some(root) = env_plugin_root {
        let root_c = canonical_or_raw(root);
        if !root_c.join("Cargo.toml").is_file() && cand.starts_with(&root_c) {
            return true;
        }
    }

    if let Some(exe) = exe_path {
        let exe_c = canonical_or_raw(exe);
        if let Some(bin_dir) = exe_c.parent() {
            let is_bin = bin_dir
                .file_name()
                .and_then(|s| s.to_str())
                .map(|s| s.eq_ignore_ascii_case("bin"))
                .unwrap_or(false);
            if is_bin {
                if let Some(plugin_root) = bin_dir.parent() {
                    if plugin_root.join("plugin.json").is_file()
                        && !plugin_root.join("Cargo.toml").is_file()
                        && cand.starts_with(plugin_root)
                    {
                        return true;
                    }
                }
            }
        }
    }

    if let Some(h) = home {
        let h_c = canonical_or_raw(h);
        for rel in [
            ".gemini/config/plugins",
            ".gemini/antigravity/plugins",
            ".gemini/antigravity-cli/plugins",
        ] {
            let plugins_root = canonical_or_raw(&h_c.join(rel));
            if cand.starts_with(&plugins_root) {
                return true;
            }
        }
    }

    false
}

pub(super) fn unsafe_default_cwd_reason(
    cwd: &Path,
    exe_path: Option<&Path>,
    home: Option<&Path>,
    env_plugin_root: Option<&Path>,
) -> Option<&'static str> {
    if is_installed_plugin_dir(cwd, exe_path, home, env_plugin_root) {
        return Some("the installed plugin directory");
    }
    let cwd_c = canonical_or_raw(cwd);
    if cwd_c.parent().is_none() {
        return Some("the filesystem root");
    }
    if let Some(h) = home {
        if cwd_c == canonical_or_raw(h) {
            return Some("the user home directory");
        }
    }
    None
}

pub(crate) fn detect_remote_uri_prefix(raw: &str) -> Option<&'static str> {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.starts_with("vscode-remote://") {
        Some("vscode-remote://")
    } else if lower.starts_with("ssh-remote://") {
        Some("ssh-remote://")
    } else {
        None
    }
}

pub(crate) fn current_ssh_session() -> Option<(&'static str, String)> {
    for key in ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"] {
        if let Ok(val) = std::env::var(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some((key, trimmed.to_string()));
            }
        }
    }
    None
}

fn resolve_mcp_workspace_with_ssh(
    explicit: Option<&str>,
    allow_outside_workspace: bool,
    cwd: Option<&Path>,
    exe_path: Option<&Path>,
    home: Option<&Path>,
    env_plugin_root: Option<&Path>,
    ssh_session: Option<(&str, &str)>,
) -> Result<String> {
    let trimmed = explicit.map(str::trim).filter(|s| !s.is_empty());
    if let Some(ws) = trimmed {
        if let Some(prefix) = detect_remote_uri_prefix(ws) {
            return Err(anyhow!(
                "remote workspace URI '{}' ({}) is not a local filesystem path; pass the host-native absolute path (e.g., \"/home/user/project\") on the machine running agy-hyper, or run agy-hyper directly on the remote SSH host",
                ws,
                prefix
            ));
        }
        if ws != "." {
            let p = Path::new(ws);
            if !allow_outside_workspace
                && is_installed_plugin_dir(p, exe_path, home, env_plugin_root)
            {
                return Err(anyhow!(
                    "refusing to target installed plugin directory '{}' as workspace; pass your project root path",
                    ws
                ));
            }
            if let Some((ssh_var, _)) = ssh_session {
                if !p.exists() {
                    return Err(anyhow!(
                        "SSH session detected ({}): workspace path '{}' does not exist on this host. Confirm whether agy-hyper is running locally or on the remote SSH host and pass an absolute path valid on this host.",
                        ssh_var,
                        ws
                    ));
                }
            }
            return Ok(ws.to_string());
        }
    }

    let Some(cwd_path) = cwd else {
        let ssh_note = ssh_session
            .map(|(k, _)| format!("; SSH session detected via {}", k))
            .unwrap_or_default();
        return Err(anyhow!(
            "workspace parameter is required (could not determine MCP process working directory{})",
            ssh_note
        ));
    };

    let cwd_lossy = cwd_path.to_string_lossy();
    if let Some(prefix) = detect_remote_uri_prefix(&cwd_lossy) {
        return Err(anyhow!(
            "remote workspace URI '{}' ({}) is not a local filesystem path; pass the host-native absolute 'workspace' path",
            cwd_lossy,
            prefix
        ));
    }

    if let Some(reason) = unsafe_default_cwd_reason(cwd_path, exe_path, home, env_plugin_root) {
        let ssh_suffix = ssh_session
            .map(|(k, _)| {
                format!(
                    " (SSH session detected via {}: pass an absolute path on the remote host)",
                    k
                )
            })
            .unwrap_or_default();
        return Err(anyhow!(
            "workspace parameter is required: MCP process cwd ('{}') points to {}, not your project workspace. Re-call this tool with an explicit absolute 'workspace' path (e.g., workspace: \"/path/to/project\").{}",
            cwd_path.display(),
            reason,
            ssh_suffix
        ));
    }

    if let Some((ssh_var, _)) = ssh_session {
        if !cwd_path.exists() {
            return Err(anyhow!(
                "SSH session detected ({}): MCP process cwd '{}' does not exist on this host; pass an explicit absolute 'workspace' path valid on this host.",
                ssh_var,
                cwd_path.display()
            ));
        }
    }

    Ok(cwd_path.display().to_string())
}

fn resolve_mcp_workspace(
    explicit: Option<&str>,
    allow_outside_workspace: bool,
    cwd: Option<&Path>,
    exe_path: Option<&Path>,
    home: Option<&Path>,
    env_plugin_root: Option<&Path>,
) -> Result<String> {
    let ssh = current_ssh_session();
    let ssh_ref = ssh.as_ref().map(|(k, v)| (*k, v.as_str()));
    resolve_mcp_workspace_with_ssh(
        explicit,
        allow_outside_workspace,
        cwd,
        exe_path,
        home,
        env_plugin_root,
        ssh_ref,
    )
}

pub(super) fn env_plugin_root() -> Option<PathBuf> {
    for key in [
        "PLUGIN_ROOT",
        "AGY_PLUGIN_ROOT",
        "ANTIGRAVITY_PLUGIN_ROOT",
        "CLAUDE_PLUGIN_ROOT",
    ] {
        if let Ok(val) = std::env::var(key) {
            let t = val.trim();
            if !t.is_empty() {
                return Some(PathBuf::from(t));
            }
        }
    }
    None
}

fn dispatch_tool(params: &Value, cancel_flag: Arc<AtomicBool>) -> Result<ToolCallOutput> {
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("missing tool name"))?;
    let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
    let cfg = HyperConfig::load();
    let started = Instant::now();
    let max_bytes = cfg.max_output_bytes.clamp(2_000, 8_500);

    if !cfg.is_mcp_tool_enabled(name) {
        let hint = if name == "hyper_edit" {
            "Use Antigravity's built-in edit_file (native inline diff preserved; PostToolUse still records WAL snapshots) or enable enable_mcp_edit in Hyper Deck."
        } else {
            "Use Antigravity's built-in tools or switch profile / toggle MCP acceleration in Hyper Deck."
        };
        return Err(anyhow!(
            "tool '{}' is disabled under current AGY Hyper profile '{}' ({})",
            name,
            cfg.profile.as_str(),
            hint
        ));
    }

    let explicit_ws = args
        .get("workspace")
        .and_then(Value::as_str)
        .map(String::from);
    let mut output = match name {
        "hyper_tx" => handle_tx(
            explicit_ws.as_deref().filter(|s| !s.trim().is_empty()),
            args,
            started,
        )?,
        "hyper_cockpit" => handle_cockpit(args, &cfg)?,
        "hyper_app_tx_diff" => handle_app_tx_diff(&HyperConfig::wal_dir(), args)?,
        "hyper_app_tx_rollback" => handle_app_tx_rollback(
            &HyperConfig::wal_dir(),
            explicit_ws.as_deref().filter(|s| !s.trim().is_empty()),
            args,
            started,
        )?,
        "hyper_app_cockpit_data" => handle_app_cockpit_data(args, &cfg)?,
        "hyper_app_set_profile" => {
            handle_app_set_profile(&HyperConfig::config_path(), args, true)?
        }
        "hyper_pack" | "hyper_search" | "hyper_edit" | "hyper_check" => {
            let cwd = std::env::current_dir().ok();
            let exe = std::env::current_exe().ok();
            let home = dirs::home_dir();
            let env_root = env_plugin_root();
            let workspace = resolve_mcp_workspace(
                explicit_ws.as_deref(),
                cfg.allow_outside_workspace,
                cwd.as_deref(),
                exe.as_deref(),
                home.as_deref(),
                env_root.as_deref(),
            )?;
            let text = match name {
                "hyper_pack" => handle_pack(&workspace, args, &cfg, started)?,
                "hyper_search" => handle_search(&workspace, args, &cfg, started)?,
                "hyper_edit" => handle_edit(&workspace, args, &cfg, started)?,
                "hyper_check" => handle_check(&workspace, args, &cfg, started, cancel_flag)?,
                _ => unreachable!(),
            };
            ToolCallOutput::text_only(text)
        }
        unknown => return Err(anyhow!("unknown tool '{}'", unknown)),
    };

    let cap_limit = if name == "hyper_cockpit" {
        MAX_COCKPIT_TEXT_BYTES.min(max_bytes)
    } else {
        max_bytes
    };
    let (capped, was_cut) = truncate_utf8_bytes(&output.text, cap_limit);
    if was_cut {
        output.text = format!("{}\n… [capped at {}B inline]", capped, cap_limit);
    }
    Ok(output)
}

fn handle_pack(workspace: &str, args: Value, cfg: &HyperConfig, started: Instant) -> Result<String> {
    let jail = WorkspaceJail::new(workspace, cfg.allow_outside_workspace, cfg.block_secret_files)?;
    let req: ContextPackRequest = serde_json::from_value(args)?;
    let ws_str = jail.root().display().to_string();

    let (pack, cache_hit) = match ensure_and_send(&DaemonRequest::PackContext {
        workspace: ws_str.clone(),
        request: req.clone(),
    }) {
        Ok(DaemonResponse::Ok { data }) => {
            let hit = data
                .get("cache_hit")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            serde_json::from_value::<hyper_core::context_pack::ContextPackResult>(
                data.get("pack").cloned().unwrap_or(Value::Null),
            )
            .map(|p| (p, hit))
            .unwrap_or_else(|_| {
                (
                    build_context_pack(&jail, &req, cfg.block_secret_files).unwrap(),
                    false,
                )
            })
        }
        _ => (
            build_context_pack(&jail, &req, cfg.block_secret_files)?,
            false,
        ),
    };

    let turns_saved = if pack.files.len() >= 2 && req.include_git {
        2
    } else if !pack.files.is_empty() {
        1
    } else {
        0
    };
    record_telemetry(
        "hyper_pack",
        Some(ws_str),
        started.elapsed().as_millis() as u64,
        0,
        turns_saved,
        format!(
            "packed {} files ({}B{})",
            pack.files.len(),
            pack.used_bytes,
            if cache_hit { ", daemon-cache HIT" } else { "" }
        ),
        false,
    );
    Ok(pack.compact_markdown)
}

fn handle_search(
    workspace: &str,
    args: Value,
    cfg: &HyperConfig,
    started: Instant,
) -> Result<String> {
    let jail = WorkspaceJail::new(workspace, cfg.allow_outside_workspace, cfg.block_secret_files)?;
    let queries: Vec<SearchQuery> = args
        .get("queries")
        .cloned()
        .map(serde_json::from_value)
        .transpose()?
        .unwrap_or_default();
    let glob_pat = args.get("glob").and_then(Value::as_str);
    let glob_path = args.get("path").and_then(Value::as_str);
    let include_git = args
        .get("include_git")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let mut out = String::new();
    if !queries.is_empty() {
        for qr in &batch_search(&jail, &queries, cfg.block_secret_files) {
            out.push_str(&format!(
                "## search `{}` ({} hits, {} files{})\n",
                qr.pattern,
                qr.matches.len(),
                qr.total_files_scanned,
                if qr.truncated { ", truncated" } else { "" }
            ));
            if let Some(err) = &qr.error {
                out.push_str(&format!("  error: {}\n", err));
            }
            for m in &qr.matches {
                out.push_str(&format!("  {}:{}: {}\n", m.path, m.line, m.text));
            }
        }
    }
    if glob_pat.is_some() || (queries.is_empty() && !include_git) {
        let g = glob_files(&jail, glob_pat, glob_path, 120, cfg.block_secret_files)?;
        out.push_str(&format!(
            "## files ({} shown / {} matched{})\n",
            g.files.len(),
            g.total_matched,
            if g.truncated { ", truncated" } else { "" }
        ));
        for f in &g.files {
            out.push_str(&format!("  {}\n", f));
        }
    }
    if include_git {
        let git = inspect_repo(&jail, 10, 40, true);
        out.push_str(&format!(
            "## git ({} · {}@{})\n",
            git.engine,
            git.branch.as_deref().unwrap_or("nogit"),
            git.head_oid.as_deref().unwrap_or("-")
        ));
        if !git.dirty_files.is_empty() {
            out.push_str(&format!("  dirty: {}\n", git.dirty_files.join(", ")));
        }
        for c in git.recent_commits.iter().take(8) {
            out.push_str(&format!("  {} {} — {}\n", c.oid, c.author, c.subject));
        }
    }

    let turns_saved =
        (queries.len().saturating_sub(1) as u32) + u32::from(include_git && !queries.is_empty());
    record_telemetry(
        "hyper_search",
        Some(jail.root().display().to_string()),
        started.elapsed().as_millis() as u64,
        0,
        turns_saved,
        format!("{} queries, git={}", queries.len(), include_git),
        false,
    );
    Ok(out)
}

fn handle_edit(workspace: &str, args: Value, cfg: &HyperConfig, started: Instant) -> Result<String> {
    let jail = match WorkspaceJail::new(workspace, cfg.allow_outside_workspace, cfg.block_secret_files)
    {
        Ok(j) => j,
        Err(e) => {
            record_telemetry(
                "hyper_edit",
                Some(workspace.to_string()),
                1,
                0,
                0,
                e.to_string(),
                true,
            );
            return Err(e.into());
        }
    };
    let edits: Vec<FileEditOp> = serde_json::from_value(
        args.get("edits")
            .cloned()
            .ok_or_else(|| anyhow!("missing 'edits' array"))?,
    )?;
    let writer_tag = std::env::var("AGY_CONVERSATION_ID")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("mcp-pid:{}", std::process::id()));
    let tx = match apply_transactional_edits_with_writer(
        &jail,
        &edits,
        &HyperConfig::wal_dir(),
        cfg.max_wal_entries,
        Some(&writer_tag),
    ) {
        Ok(t) => t,
        Err(e) => {
            let msg = e.to_string();
            let is_etag = msg.contains("ETag CAS conflict");
            let blocked = is_etag || msg.contains("jail") || msg.contains("secret");
            record_telemetry(
                if is_etag { "etag_conflict" } else { "hyper_edit" },
                Some(jail.root().display().to_string()),
                started.elapsed().as_millis() as u64,
                0,
                0,
                msg,
                blocked,
            );
            return Err(e);
        }
    };

    let changed_paths: Vec<String> = tx
        .files
        .iter()
        .map(|f| jail.root().join(&f.path).display().to_string())
        .collect();
    let _ = ensure_and_send(&DaemonRequest::NotifyChange {
        workspace: jail.root().display().to_string(),
        paths: changed_paths.clone(),
    });

    let elapsed = started.elapsed().as_millis() as u64;
    let turns_saved = tx.files.len().saturating_sub(1) as u32;
    let _ = ensure_and_send(&DaemonRequest::TelemetryEvent {
        kind: "hyper_edit".into(),
        conversation_id: None,
        workspace: Some(jail.root().display().to_string()),
        paths: changed_paths,
        duration_ms: elapsed,
        saved_ms: 0,
        turns_saved,
        detail: format!(
            "{} ({} files, {} syntax err)",
            tx.tx_id,
            tx.files.len(),
            tx.total_syntax_errors
        ),
        blocked: false,
    });

    let mut out = format!(
        "# committed {} ({} file(s), {} syntax error(s), {}ms)\n",
        tx.tx_id,
        tx.files.len(),
        tx.total_syntax_errors,
        elapsed
    );
    for f in &tx.files {
        out.push_str(&format!(
            "## {} [{} · +{} -{} · etag:{}]\n",
            f.path, f.action, f.lines_added, f.lines_removed, f.etag_after
        ));
        if !f.diff_preview.is_empty() {
            out.push_str(&f.diff_preview);
            out.push('\n');
        }
        for se in &f.syntax_errors {
            out.push_str(&format!(
                "  ⚠ SYNTAX L{}:{} {} `{}`\n",
                se.line, se.col, se.kind, se.snippet
            ));
        }
    }
    Ok(out)
}

fn handle_check(
    workspace: &str,
    args: Value,
    cfg: &HyperConfig,
    started: Instant,
    cancel_flag: Arc<AtomicBool>,
) -> Result<String> {
    let jail = WorkspaceJail::new(workspace, cfg.allow_outside_workspace, cfg.block_secret_files)?;
    if args
        .get("list_presets")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        let presets = discover_presets(jail.root());
        let mut out = format!("# discovered presets ({})\n", presets.len());
        for p in presets {
            out.push_str(&format!(
                "  {} => `{} {}` ({}{})\n",
                p.id,
                p.program,
                p.args.join(" "),
                p.source,
                if p.read_only_safe { ", read-only" } else { "" }
            ));
        }
        return Ok(out);
    }

    let req: CheckRequest = serde_json::from_value(args)?;

    let mut res = match run_check(&jail, cfg, &req, Some(cancel_flag)) {
        Ok(r) => r,
        Err(e) => {
            record_telemetry(
                "hyper_check",
                Some(jail.root().display().to_string()),
                started.elapsed().as_millis() as u64,
                0,
                0,
                e.to_string(),
                true,
            );
            return Err(e);
        }
    };

    if res.digest.truncated && !res.full_captured_log.is_empty() {
        if let Ok(DaemonResponse::Ok { data }) = ensure_and_send(&DaemonRequest::StoreHandle {
            label: res.command_display.clone(),
            content: res.full_captured_log.clone(),
        }) {
            if let Ok(stored) = serde_json::from_value::<HandleStored>(data) {
                res.spill_handle = Some(stored.handle_id);
            }
        }
    }

    let abort_tag = res
        .abort_reason
        .as_deref()
        .map(|r| format!(" [{}]", r))
        .unwrap_or_default();
    record_telemetry(
        "hyper_check",
        Some(jail.root().display().to_string()),
        res.duration_ms,
        0,
        0,
        format!(
            "`{}` exit={} ({}ms){}",
            res.command_display, res.exit_code, res.duration_ms, abort_tag
        ),
        false,
    );

    let mut out = format!(
        "# check `{}` · exit={} · {}ms · {}B\n",
        res.command_display, res.exit_code, res.duration_ms, res.total_output_bytes
    );
    if res.fail_fast_triggered {
        out.push_str(
            "⚠ FAIL-FAST ABORT (fatal_hang: fatal stderr signature followed by silence; process tree killed cleanly)\n",
        );
    } else if res.idle_timed_out {
        out.push_str(
            "⚠ IDLE HANG ABORT (idle_hang: silent hang exceeded idle watchdog; process tree killed cleanly)\n",
        );
    } else if res.timed_out {
        out.push_str("⚠ TIMED OUT (process tree killed cleanly)\n");
    }
    if res.cancelled {
        out.push_str("⚠ CANCELLED by client (process tree killed cleanly)\n");
    }
    if let Some(hint) = &res.digest.toc_hint {
        out.push_str(&format!("digest: {}\n", hint));
    }
    if let Some(h) = &res.spill_handle {
        out.push_str(&format!(
            "handle: {} (call hyper_tx action=\"drill\" handle_id=\"{}\" to inspect raw lines)\n",
            h, h
        ));
    }
    for l in &res.digest.summary_lines {
        out.push_str(l);
        out.push('\n');
    }
    Ok(out)
}

fn infer_tx_workspace(explicit: Option<&str>, txs: &[WalManifest]) -> String {
    if let Some(ws) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return ws.to_string();
    }
    if let Some(ws) = txs
        .iter()
        .map(|t| t.workspace_root.trim())
        .find(|s| !s.is_empty())
    {
        return ws.to_string();
    }
    std::env::current_dir()
        .ok()
        .map(|p| p.display().to_string())
        .unwrap_or_default()
}

fn handle_tx(workspace: Option<&str>, args: Value, started: Instant) -> Result<ToolCallOutput> {
    handle_tx_in(&HyperConfig::wal_dir(), workspace, args, started, true)
}

pub(super) fn handle_tx_in(
    wal_dir: &Path,
    workspace: Option<&str>,
    args: Value,
    started: Instant,
    emit_telemetry: bool,
) -> Result<ToolCallOutput> {
    let action = args.get("action").and_then(Value::as_str).unwrap_or("list");
    match action {
        "list" => {
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(15) as usize;
            let txs = list_transactions(wal_dir, limit);
            let mut out = format!("# WAL transactions ({})\n", txs.len());
            for t in &txs {
                let files: Vec<&str> = t.files.iter().map(|f| f.rel_path.as_str()).collect();
                out.push_str(&format!(
                    "  {} [{}] {}\n",
                    t.tx_id,
                    if t.rolled_back {
                        "rolled-back"
                    } else {
                        "committed"
                    },
                    files.join(", ")
                ));
            }
            let ws_str = infer_tx_workspace(workspace, &txs);
            let tx_items: Vec<Value> = txs.iter().map(tx_manifest_to_json).collect();
            let selected_tx_id = args
                .get("tx_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .or_else(|| txs.first().map(|t| t.tx_id.clone()));

            let mut structured = json!({
                "action": "list",
                "workspace": ws_str,
                "transactions": tx_items
            });
            if let Some(sel_id) = &selected_tx_id {
                structured["selected_tx_id"] = json!(sel_id);
                if let Ok(diff_val) =
                    build_tx_diff_json(wal_dir, sel_id, 240, MAX_INLINE_LIST_DIFF_BYTES)
                {
                    structured["diff"] = diff_val;
                }
            }
            Ok(ToolCallOutput::with_structured(out, structured))
        }
        "diff" => {
            let tx_id = args
                .get("tx_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("diff requires 'tx_id'"))?;
            let max_lines = args
                .get("max_lines")
                .and_then(Value::as_u64)
                .unwrap_or(400) as usize;
            let diff_val =
                build_tx_diff_json(wal_dir, tx_id, max_lines, MAX_STRUCTURED_DIFF_BYTES)?;
            let txs = list_transactions(wal_dir, 15);
            let ws_str = infer_tx_workspace(workspace, &txs);
            let tx_items: Vec<Value> = txs.iter().map(tx_manifest_to_json).collect();

            let file_count = diff_val
                .get("files")
                .and_then(Value::as_array)
                .map(Vec::len)
                .unwrap_or(0);
            let diff_text = diff_val
                .get("diff_text")
                .and_then(Value::as_str)
                .unwrap_or("");
            let text = format!("# WAL diff {} ({} file(s))\n{}", tx_id, file_count, diff_text);
            let structured = json!({
                "action": "diff",
                "workspace": ws_str,
                "transactions": tx_items,
                "selected_tx_id": tx_id,
                "diff": diff_val,
                "rewind_note": WAL_REWIND_NOTE
            });
            Ok(ToolCallOutput::with_structured(text, structured))
        }
        "rollback" => {
            let tx_id = args
                .get("tx_id")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("rollback requires 'tx_id'"))?;
            let preflight = args
                .get("preflight")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if preflight {
                let pf = preflight_rollback_transaction(wal_dir, tx_id)?;
                let pf_val = serde_json::to_value(&pf)?;
                let text = format!(
                    "Pre-flight {}: {} file(s), {} drifted (requires_force={}). {}",
                    pf.tx_id,
                    pf.files.len(),
                    pf.drift_count,
                    pf.requires_force,
                    pf.rewind_note
                );
                return Ok(ToolCallOutput::with_structured(text, pf_val));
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
            let txs = list_transactions(wal_dir, 15);
            let ws_str = infer_tx_workspace(workspace, &txs);
            let tx_items: Vec<Value> = txs.iter().map(tx_manifest_to_json).collect();
            let structured = json!({
                "action": "rollback",
                "workspace": ws_str,
                "transactions": tx_items,
                "selected_tx_id": tx_id,
                "rollback": build_rollback_json(&rb),
                "rewind_note": WAL_REWIND_NOTE
            });
            Ok(ToolCallOutput::with_structured(
                serde_json::to_string_pretty(&rb)?,
                structured,
            ))
        }
        "drill" => {
            let handle_id = args
                .get("handle_id")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("drill requires 'handle_id'"))?;
            let offset_lines = args
                .get("offset_lines")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize;
            let limit_lines = args
                .get("limit_lines")
                .and_then(Value::as_u64)
                .unwrap_or(80) as usize;
            let grep = args.get("grep").and_then(Value::as_str).map(String::from);
            match ensure_and_send(&DaemonRequest::DrillHandle {
                handle_id: handle_id.to_string(),
                offset_lines,
                limit_lines,
                grep,
            })? {
                DaemonResponse::Ok { data } => {
                    let d: DrillOutput = serde_json::from_value(data)?;
                    let range = if d.returned_lines == 0 {
                        format!("0 of {}", d.total_lines)
                    } else {
                        format!(
                            "{}-{} of {}",
                            d.offset_lines + 1,
                            d.offset_lines + d.returned_lines,
                            d.total_lines
                        )
                    };
                    let text = format!(
                        "# drill {} (`{}` · lines {})\n{}",
                        d.handle_id, d.label, range, d.content
                    );
                    let txs = list_transactions(wal_dir, 15);
                    let ws_str = infer_tx_workspace(workspace, &txs);
                    let tx_items: Vec<Value> = txs.iter().map(tx_manifest_to_json).collect();
                    let structured = json!({
                        "action": "drill",
                        "workspace": ws_str,
                        "transactions": tx_items,
                        "drill": {
                            "handle_id": d.handle_id,
                            "label": d.label,
                            "total_lines": d.total_lines,
                            "returned_lines": d.returned_lines,
                            "offset_lines": d.offset_lines,
                            "content": d.content
                        }
                    });
                    Ok(ToolCallOutput::with_structured(text, structured))
                }
                DaemonResponse::Err { message } => Err(anyhow!(message)),
            }
        }
        other => Err(anyhow!("unknown hyper_tx action '{}'", other)),
    }
}

fn record_telemetry(
    kind: &str,
    workspace: Option<String>,
    duration_ms: u64,
    saved_ms: u64,
    turns_saved: u32,
    detail: String,
    blocked: bool,
) {
    let _ = ensure_and_send(&DaemonRequest::TelemetryEvent {
        kind: kind.into(),
        conversation_id: None,
        workspace,
        paths: Vec::new(),
        duration_ms,
        saved_ms,
        turns_saved,
        detail,
        blocked,
    });
}

pub(super) fn tool_definitions(cfg: &HyperConfig) -> Value {
    let all = vec![
        json!({
            "name": "hyper_pack",
            "description": "Semantic context packer (Tree-sitter AST outlines + inline matched symbol slices + single-pass ripgrep + 1-hop import neighbors + read-only gix git signals) packed strictly <= 8.5KB inline.",
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": { "type": "string", "description": "Absolute project workspace root path (required when host spawns MCP outside the project directory)" },
                    "query": { "type": "string", "description": "Task keywords or symbol names to pack" },
                    "symbols": { "type": "array", "items": { "type": "string" }, "description": "Optional symbol names to inline full AST-sliced bodies for (eliminates follow-up read_file)." },
                    "focus_paths": { "type": "array", "items": { "type": "string" } },
                    "include_outlines": { "type": "boolean", "default": true },
                    "include_git": { "type": "boolean", "default": true },
                    "max_bytes": { "type": "integer", "default": 8200 }
                }
            }
        }),
        json!({
            "name": "hyper_search",
            "description": "Batched pure-Rust ripgrep search, glob file listing, and physically read-only gix git inspection.",
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": { "type": "string" },
                    "queries": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "required": ["pattern"],
                            "properties": {
                                "pattern": { "type": "string" },
                                "path": { "type": "string" },
                                "glob": { "type": "string" },
                                "fixed_strings": { "type": "boolean" },
                                "case_sensitive": { "type": "boolean" },
                                "max_matches": { "type": "integer" }
                            }
                        }
                    },
                    "glob": { "type": "string" },
                    "path": { "type": "string" },
                    "include_git": { "type": "boolean" }
                }
            }
        }),
        json!({
            "name": "hyper_edit",
            "description": "Crash-safe WAL-journaled atomic multi-file editor with BLAKE3 ETag CAS locking, exact or Tree-sitter symbol replacement, zero ENOSPC truncation, and instant inline syntax verification.",
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": false },
            "inputSchema": {
                "type": "object",
                "required": ["edits"],
                "properties": {
                    "workspace": { "type": "string" },
                    "edits": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "required": ["path"],
                            "properties": {
                                "path": { "type": "string" },
                                "old_text": { "type": "string" },
                                "new_text": { "type": "string" },
                                "symbol": { "type": "string" },
                                "create_content": { "type": "string" },
                                "expected_etag": { "type": "string" },
                                "replace_all": { "type": "boolean" }
                            }
                        }
                    }
                }
            }
        }),
        json!({
            "name": "hyper_check",
            "description": "Synchronous shell-free preset/argv verification runner (<=60s in-loop to preserve prompt cache) with smart idle/fatal-hang watchdog, head+tail ring buffer, error digest, process-tree cleanup, and LRU spill handles.",
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": false },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": { "type": "string" },
                    "list_presets": { "type": "boolean" },
                    "preset": { "type": "string" },
                    "argv": { "type": "array", "items": { "type": "string" } },
                    "timeout_secs": { "type": "integer", "default": 60 },
                    "idle_timeout_secs": { "type": "integer", "description": "Optional silence watchdog seconds (default: off for compile/static presets, 45s for tests/scripts)" },
                    "fail_fast": { "type": "boolean", "description": "Abort hung runs on fatal stderr + 4s silence (default: false for compile/static checks, true for tests/scripts)" },
                    "cwd": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "hyper_tx",
            "description": "Inspect WAL edit transactions, view unified diffs, atomically rollback a tx_id, or 1ms drill into spilled check handles.",
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": false },
            "_meta": {
                "ui": {
                    "resourceUri": TX_DIFF_RESOURCE_URI
                }
            },
            "inputSchema": {
                "type": "object",
                "required": ["action"],
                "properties": {
                    "workspace": { "type": "string" },
                    "action": { "type": "string", "enum": ["list", "diff", "rollback", "drill"] },
                    "tx_id": { "type": "string" },
                    "force": { "type": "boolean" },
                    "preflight": { "type": "boolean", "default": false, "description": "Read-only rollback drift check without mutating files." },
                    "handle_id": { "type": "string" },
                    "offset_lines": { "type": "integer" },
                    "limit_lines": { "type": "integer" },
                    "grep": { "type": "string" },
                    "limit": { "type": "integer" },
                    "max_lines": { "type": "integer" }
                }
            }
        }),
        json!({
            "name": "hyper_cockpit",
            "description": "Open the AGY Hyper Cockpit telemetry view (context warmth, subagent watchdog, usage ledger, burn audit, and recent WAL transactions). All arguments are optional.",
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false },
            "_meta": {
                "ui": {
                    "resourceUri": COCKPIT_RESOURCE_URI
                },
                "com.google.antigravity/ui": {
                    "entrypoints": [
                        { "type": "aux_pane", "title": "AGY Hyper Cockpit" },
                        { "type": "global", "title": "AGY Hyper" }
                    ]
                }
            },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "usage_window": { "type": "string", "enum": ["24h", "7d", "30d", "90d"], "default": "7d" },
                    "audit_days": { "type": "integer", "default": 14 },
                    "workspace": { "type": "string" },
                    "conversation_id": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "hyper_app_tx_diff",
            "description": "App-only: load unified diff and file breakdown for a WAL transaction.",
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false },
            "_meta": {
                "ui": {
                    "visibility": ["app"]
                }
            },
            "inputSchema": {
                "type": "object",
                "required": ["tx_id"],
                "properties": {
                    "tx_id": { "type": "string" },
                    "max_lines": { "type": "integer", "default": 400 }
                }
            }
        }),
        json!({
            "name": "hyper_app_tx_rollback",
            "description": "App-only: safely rollback a WAL transaction by tx_id, or run read-only ETag drift pre-flight when preflight=true.",
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": false },
            "_meta": {
                "ui": {
                    "visibility": ["app"]
                }
            },
            "inputSchema": {
                "type": "object",
                "required": ["tx_id"],
                "properties": {
                    "tx_id": { "type": "string" },
                    "force": { "type": "boolean", "default": false },
                    "preflight": { "type": "boolean", "default": false }
                }
            }
        }),
        json!({
            "name": "hyper_app_cockpit_data",
            "description": "App-only: fetch live AGY Hyper Cockpit telemetry, subagent watchdog, usage ledger, burn audit, and WAL history.",
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false },
            "_meta": {
                "ui": {
                    "visibility": ["app"]
                }
            },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "usage_window": { "type": "string", "enum": ["24h", "7d", "30d", "90d"], "default": "7d" },
                    "audit_days": { "type": "integer", "default": 14 },
                    "workspace": { "type": "string" },
                    "conversation_id": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "hyper_app_set_profile",
            "description": "App-only: switch active AGY Hyper profile (observe|safe|balanced|hyper).",
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false },
            "_meta": {
                "ui": {
                    "visibility": ["app"]
                }
            },
            "inputSchema": {
                "type": "object",
                "required": ["profile"],
                "properties": {
                    "profile": { "type": "string", "enum": ["observe", "safe", "balanced", "hyper"] }
                }
            }
        }),
    ];
    let filtered: Vec<Value> = all
        .into_iter()
        .filter(|def| {
            def.get("name")
                .and_then(Value::as_str)
                .map(|n| cfg.is_mcp_tool_enabled(n))
                .unwrap_or(true)
        })
        .collect();
    Value::Array(filtered)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_workspace_guard_blocks_plugin_root_home_and_fs_root() {
        let tmp = std::env::temp_dir().join(format!("agy-hyper-mcp-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let home = tmp.join("home");
        let plugin_root = home.join(".gemini/config/plugins/agy-hyper");
        let plugin_bin = plugin_root.join("bin");
        let source_repo = tmp.join("src/agy-hyper");
        let user_project = tmp.join("work/my-app");
        std::fs::create_dir_all(&plugin_bin).unwrap();
        std::fs::create_dir_all(&source_repo).unwrap();
        std::fs::create_dir_all(&user_project).unwrap();
        std::fs::write(plugin_root.join("plugin.json"), r#"{"name":"agy-hyper"}"#).unwrap();
        std::fs::write(plugin_bin.join("agy-hyper"), b"").unwrap();
        std::fs::write(source_repo.join("Cargo.toml"), "[workspace]\n").unwrap();
        let exe = plugin_bin.join("agy-hyper");

        // 1. Omitted workspace when cwd == installed PLUGIN_ROOT -> fail fast
        let err =
            resolve_mcp_workspace(None, false, Some(&plugin_root), Some(&exe), Some(&home), None)
                .unwrap_err();
        assert!(
            err.to_string().contains("installed plugin directory"),
            "got: {}",
            err
        );

        // 2. Dot workspace "." when cwd == installed PLUGIN_ROOT -> fail fast
        let err = resolve_mcp_workspace(
            Some("."),
            false,
            Some(&plugin_root),
            Some(&exe),
            Some(&home),
            None,
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("installed plugin directory"),
            "got: {}",
            err
        );

        // 3. Explicit workspace targeting installed PLUGIN_ROOT -> blocked
        let err = resolve_mcp_workspace(
            Some(plugin_root.to_str().unwrap()),
            false,
            Some(&user_project),
            Some(&exe),
            Some(&home),
            None,
        )
        .unwrap_err();
        assert!(
            err.to_string()
                .contains("refusing to target installed plugin directory"),
            "got: {}",
            err
        );

        // 4. Omitted workspace when cwd == $HOME -> fail fast
        let err = resolve_mcp_workspace(None, false, Some(&home), Some(&exe), Some(&home), None)
            .unwrap_err();
        assert!(
            err.to_string().contains("user home directory"),
            "got: {}",
            err
        );

        // 5. Omitted workspace when cwd == real project directory -> allowed (CLI compatibility)
        let ok = resolve_mcp_workspace(
            None,
            false,
            Some(&user_project),
            Some(&exe),
            Some(&home),
            None,
        )
        .unwrap();
        assert_eq!(PathBuf::from(ok), user_project);

        // 6. Explicit workspace targeting the agy-hyper source repo (has Cargo.toml) -> allowed
        let ok = resolve_mcp_workspace(
            Some(source_repo.to_str().unwrap()),
            false,
            Some(&plugin_root),
            Some(&exe),
            Some(&home),
            None,
        )
        .unwrap();
        assert_eq!(PathBuf::from(ok), source_repo);

        // 7. Filesystem root as omitted cwd -> fail fast
        #[cfg(unix)]
        {
            let err = resolve_mcp_workspace(
                None,
                false,
                Some(Path::new("/")),
                Some(&exe),
                Some(&home),
                None,
            )
            .unwrap_err();
            assert!(
                err.to_string().contains("filesystem root"),
                "got: {}",
                err
            );
        }

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn hyper_pack_schema_exposes_symbols_array_property() {
        let cfg = HyperConfig::default();
        let defs = tool_definitions(&cfg);
        let tools = defs.as_array().unwrap();
        let pack = tools
            .iter()
            .find(|t| t.get("name").and_then(Value::as_str) == Some("hyper_pack"))
            .expect("hyper_pack definition present");
        let symbols_prop = &pack["inputSchema"]["properties"]["symbols"];
        assert_eq!(symbols_prop["type"], "array");
        assert_eq!(symbols_prop["items"]["type"], "string");
        assert!(symbols_prop["description"]
            .as_str()
            .unwrap()
            .contains("AST-sliced bodies"));
    }

    #[test]
    fn initialize_declares_resources_and_tools_capabilities() {
        let init = initialize_result();
        assert_eq!(init["protocolVersion"], MCP_PROTOCOL_VERSION);
        assert!(init["capabilities"]["tools"].is_object());
        assert_eq!(init["capabilities"]["resources"], json!({}));
        assert_eq!(init["serverInfo"]["name"], "agy-hyper");
    }

    #[test]
    fn ssh_remote_workspace_guard_rejects_remote_uris_and_missing_remote_paths() {
        let tmp = std::env::temp_dir().join(format!(
            "agy-hyper-mcp-ssh-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let existing_proj = tmp.join("remote-repo");
        let fake_home = tmp.join("home");
        std::fs::create_dir_all(&existing_proj).unwrap();
        std::fs::create_dir_all(&fake_home).unwrap();

        // 1. Remote URI prefixes rejected cleanly
        let err1 = resolve_mcp_workspace_with_ssh(
            Some("vscode-remote://ssh-remote+devbox/home/dev/app"),
            false,
            Some(&existing_proj),
            None,
            Some(&fake_home),
            None,
            None,
        )
        .unwrap_err();
        assert!(err1.to_string().contains("vscode-remote://"), "got: {}", err1);
        assert!(
            err1.to_string().contains("not a local filesystem path"),
            "got: {}",
            err1
        );

        let err2 = resolve_mcp_workspace_with_ssh(
            Some("ssh-remote://devbox/home/dev/app"),
            false,
            Some(&existing_proj),
            None,
            Some(&fake_home),
            None,
            None,
        )
        .unwrap_err();
        assert!(err2.to_string().contains("ssh-remote://"), "got: {}", err2);

        // 2. Active SSH session + missing explicit path gives actionable host-mismatch error
        let missing = tmp.join("does-not-exist-on-host");
        let err3 = resolve_mcp_workspace_with_ssh(
            Some(missing.to_str().unwrap()),
            false,
            Some(&existing_proj),
            None,
            Some(&fake_home),
            None,
            Some(("SSH_CONNECTION", "10.0.0.1 54321 10.0.0.2 22")),
        )
        .unwrap_err();
        assert!(
            err3.to_string()
                .contains("SSH session detected (SSH_CONNECTION)"),
            "got: {}",
            err3
        );
        assert!(
            err3.to_string().contains("does not exist on this host"),
            "got: {}",
            err3
        );

        // 3. Active SSH session + $HOME cwd includes SSH note
        let err4 = resolve_mcp_workspace_with_ssh(
            None,
            false,
            Some(&fake_home),
            None,
            Some(&fake_home),
            None,
            Some(("SSH_TTY", "/dev/pts/1")),
        )
        .unwrap_err();
        assert!(err4.to_string().contains("SSH_TTY"), "got: {}", err4);

        // 4. Active SSH session + valid existing project path works normally
        let ok = resolve_mcp_workspace_with_ssh(
            Some(existing_proj.to_str().unwrap()),
            false,
            Some(&fake_home),
            None,
            Some(&fake_home),
            None,
            Some(("SSH_CLIENT", "10.0.0.1 54321 22")),
        )
        .unwrap();
        assert_eq!(PathBuf::from(ok), existing_proj);

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
