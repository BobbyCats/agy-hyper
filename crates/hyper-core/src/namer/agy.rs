use super::NAMER_SQLITE_TIMEOUT_MS;
use crate::config::{normalize_namer_model, sanitize_id};
use crate::sessions::decode_workspace_uris;
use crate::sqlite_util::{
    run_command_bounded_with_output, run_sqlite_readonly_tsv, run_sqlite_write_bounded,
    BoundedOutputError,
};
use anyhow::{anyhow, Context, Result};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_LS_RESP_BYTES: usize = 4 * 1024 * 1024;
const NAMER_CLI_WALL_TIMEOUT_SECS: u64 = 24;

#[derive(Debug, Clone)]
pub struct LsEndpoint {
    pub pid: i32,
    pub http_port: u16,
    pub csrf_token: String,
}

#[derive(Debug, Clone, Default)]
pub struct LsConversation {
    pub id: String,
    pub title: String,
    pub tags: Vec<String>,
    pub archived: bool,
    pub pinned: bool,
    pub starred: bool,
    pub group_id: String,
    pub project_id: String,
    pub parent_conversation_id: String,
    pub create_time: String,
    pub run_state: String,
}

fn is_pid_alive(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    #[cfg(unix)]
    {
        let rc = unsafe { libc::kill(pid, 0) };
        if rc == 0 {
            return true;
        }
        std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        true
    }
}

/// Zero-subprocess `<0.1ms` discovery of Antigravity's running Language Server via `daemon/hub_*.json`.
pub fn discover_local_ls() -> Option<LsEndpoint> {
    discover_all_local_ls().into_iter().next()
}

pub fn discover_all_local_ls() -> Vec<LsEndpoint> {
    if let Ok(custom_dir) = std::env::var("AGY_HYPER_HUB_DIR") {
        if !custom_dir.trim().is_empty() {
            return discover_all_local_ls_in(Path::new(custom_dir.trim()));
        }
    }
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for product in ["antigravity", "antigravity-ide"] {
        let dir = home.join(".gemini").join(product).join("daemon");
        out.extend(discover_all_local_ls_in(&dir));
    }
    out
}

pub fn discover_local_ls_in(daemon_dir: &Path) -> Option<LsEndpoint> {
    discover_all_local_ls_in(daemon_dir).into_iter().next()
}

pub fn discover_all_local_ls_in(daemon_dir: &Path) -> Vec<LsEndpoint> {
    let Ok(entries) = fs::read_dir(daemon_dir) else {
        return Vec::new();
    };
    let mut candidates: Vec<(SystemTime, LsEndpoint)> = Vec::new();
    for entry in entries.flatten().take(128) {
        let p = entry.path();
        let Some(fname) = p.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if !fname.starts_with("hub_") || !fname.ends_with(".json") {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&p) else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        let pid = val.get("pid").and_then(Value::as_i64).unwrap_or(0) as i32;
        let http_port = val.get("httpPort").and_then(Value::as_u64).unwrap_or(0) as u16;
        let csrf_token = val
            .get("csrfToken")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if http_port == 0 || csrf_token.is_empty() || !is_pid_alive(pid) {
            continue;
        }
        let mtime = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .unwrap_or(UNIX_EPOCH);
        candidates.push((
            mtime,
            LsEndpoint {
                pid,
                http_port,
                csrf_token,
            },
        ));
    }
    candidates.sort_by_key(|(mt, _)| std::cmp::Reverse(*mt));
    candidates.into_iter().map(|(_, ep)| ep).collect()
}

fn decode_chunked_body(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len());
    let mut pos = 0usize;
    while pos < raw.len() {
        let Some(rel_end) = raw[pos..].windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let size_line = String::from_utf8_lossy(&raw[pos..pos + rel_end]);
        let hex_part = size_line.split(';').next().unwrap_or("").trim();
        let Ok(chunk_len) = usize::from_str_radix(hex_part, 16) else {
            break;
        };
        pos += rel_end + 2;
        if chunk_len == 0 {
            break;
        }
        let end = (pos + chunk_len).min(raw.len());
        out.extend_from_slice(&raw[pos..end]);
        pos = (end + 2).min(raw.len());
    }
    out
}

pub fn post_connect_json(
    ep: &LsEndpoint,
    method: &str,
    payload: &Value,
    timeout_ms: u64,
) -> Result<Value> {
    let addr = SocketAddr::from(([127, 0, 0, 1], ep.http_port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(500))
        .with_context(|| format!("connect local LS 127.0.0.1:{}", ep.http_port))?;
    let rw_timeout = Duration::from_millis(timeout_ms.clamp(100, 10_000));
    let deadline = Instant::now() + rw_timeout;
    stream.set_read_timeout(Some(rw_timeout))?;
    stream.set_write_timeout(Some(rw_timeout))?;

    let body = serde_json::to_vec(payload)?;
    let req_head = format!(
        "POST /product.v1.ConversationService/{} HTTP/1.1\r\n\
         Host: 127.0.0.1:{}\r\n\
         Content-Type: application/json\r\n\
         Connect-Protocol-Version: 1\r\n\
         x-antigravity-csrf-token: {}\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\r\n",
        method,
        ep.http_port,
        ep.csrf_token,
        body.len()
    );
    stream.write_all(req_head.as_bytes())?;
    stream.write_all(&body)?;
    stream.flush()?;

    let mut resp_bytes = Vec::with_capacity(2048);
    let mut chunk_buf = [0u8; 2048];
    let hdr_end = loop {
        if let Some(pos) = resp_bytes.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        if Instant::now() >= deadline {
            return Err(anyhow!(
                "ConversationService/{} header read timed out",
                method
            ));
        }
        let n = stream.read(&mut chunk_buf)?;
        if n == 0 {
            return Err(anyhow!(
                "malformed HTTP response from ConversationService/{}",
                method
            ));
        }
        resp_bytes.extend_from_slice(&chunk_buf[..n]);
        if resp_bytes.len() > 64 * 1024 {
            return Err(anyhow!(
                "oversized HTTP headers from ConversationService/{}",
                method
            ));
        }
    };

    let header_str = String::from_utf8_lossy(&resp_bytes[..hdr_end]);
    let status_code = header_str
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    let content_len: Option<usize> = header_str.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        if k.trim().eq_ignore_ascii_case("content-length") {
            v.trim().parse::<usize>().ok()
        } else {
            None
        }
    });
    let is_chunked = header_str.lines().any(|l| {
        let lower = l.to_ascii_lowercase();
        lower.starts_with("transfer-encoding:") && lower.contains("chunked")
    });

    let body_start = hdr_end + 4;
    let decoded_body = if let Some(cl) = content_len {
        if cl > MAX_LS_RESP_BYTES {
            return Err(anyhow!(
                "oversized HTTP body ({}B) from ConversationService/{}",
                cl,
                method
            ));
        }
        while resp_bytes.len() < body_start + cl {
            if Instant::now() >= deadline {
                return Err(anyhow!("ConversationService/{} body read timed out", method));
            }
            let n = stream.read(&mut chunk_buf)?;
            if n == 0 {
                break;
            }
            resp_bytes.extend_from_slice(&chunk_buf[..n]);
        }
        let end = (body_start + cl).min(resp_bytes.len());
        resp_bytes[body_start..end].to_vec()
    } else if is_chunked {
        while !resp_bytes[body_start..].ends_with(b"0\r\n\r\n") {
            if Instant::now() >= deadline || resp_bytes.len() > MAX_LS_RESP_BYTES {
                return Err(anyhow!(
                    "ConversationService/{} chunked body exceeded deadline/limit",
                    method
                ));
            }
            let n = stream.read(&mut chunk_buf)?;
            if n == 0 {
                break;
            }
            resp_bytes.extend_from_slice(&chunk_buf[..n]);
        }
        decode_chunked_body(&resp_bytes[body_start..])
    } else {
        while resp_bytes.len() < MAX_LS_RESP_BYTES {
            if Instant::now() >= deadline {
                return Err(anyhow!(
                    "ConversationService/{} stream read timed out",
                    method
                ));
            }
            let n = stream.read(&mut chunk_buf)?;
            if n == 0 {
                break;
            }
            resp_bytes.extend_from_slice(&chunk_buf[..n]);
        }
        resp_bytes[body_start..].to_vec()
    };

    if !(200..300).contains(&status_code) {
        let msg = String::from_utf8_lossy(&decoded_body);
        return Err(anyhow!(
            "ConversationService/{} returned HTTP {}: {}",
            method,
            status_code,
            msg.chars().take(180).collect::<String>()
        ));
    }
    serde_json::from_slice(&decoded_body)
        .with_context(|| format!("decode JSON from ConversationService/{}", method))
}

fn parse_ls_conversation(raw: &Value, fallback_id: &str) -> LsConversation {
    let conv = raw.get("conversation").unwrap_or(raw);
    let annotations = conv.get("annotations").unwrap_or(&Value::Null);
    let metadata = conv.get("metadata").unwrap_or(&Value::Null);
    let state = conv.get("state").unwrap_or(&Value::Null);

    let tags = annotations
        .get("tags")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();

    LsConversation {
        id: conv
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or(fallback_id)
            .to_string(),
        title: annotations
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        tags,
        archived: annotations
            .get("archived")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        pinned: annotations
            .get("pinned")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        starred: annotations
            .get("starred")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        group_id: annotations
            .get("conversationGroupId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        project_id: metadata
            .get("projectId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        parent_conversation_id: metadata
            .get("parentConversationId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        create_time: metadata
            .get("createTime")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        run_state: state
            .get("runState")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    }
}

pub fn get_conversation(ep: &LsEndpoint, conversation_id: &str) -> Result<LsConversation> {
    let raw = post_connect_json(
        ep,
        "GetConversation",
        &json!({ "conversationId": conversation_id }),
        2500,
    )?;
    Ok(parse_ls_conversation(&raw, conversation_id))
}

pub fn update_conversation(
    ep: &LsEndpoint,
    conversation_id: &str,
    title: &str,
    tags: &[String],
) -> Result<LsConversation> {
    let mut anno = serde_json::Map::new();
    anno.insert("title".to_string(), Value::String(title.to_string()));
    if !tags.is_empty() {
        anno.insert(
            "tags".to_string(),
            Value::Array(tags.iter().cloned().map(Value::String).collect()),
        );
    }
    let raw = post_connect_json(
        ep,
        "UpdateConversation",
        &json!({
            "conversationId": conversation_id,
            "annotations": Value::Object(anno),
        }),
        3000,
    )?;
    Ok(parse_ls_conversation(&raw, conversation_id))
}

pub fn load_active_agy_titles(exclude_id: &str) -> (HashSet<String>, Vec<String>) {
    let Some(home) = dirs::home_dir() else {
        return (HashSet::new(), Vec::new());
    };
    let Some(db) = ["antigravity", "antigravity-ide", "antigravity-cli"]
        .into_iter()
        .map(|p| home.join(".gemini").join(p).join("conversation_summaries.db"))
        .find(|p| p.is_file())
    else {
        return (HashSet::new(), Vec::new());
    };
    load_active_agy_titles_from_db(&db, exclude_id)
}

pub fn load_active_agy_titles_from_db(
    db_path: &Path,
    exclude_id: &str,
) -> (HashSet<String>, Vec<String>) {
    let sql = "SELECT conversation_id, replace(replace(coalesce(title, ''), char(9), ' '), char(10), ' '), replace(coalesce(workspace_uris, ''), char(9), ' ') FROM conversation_summaries WHERE nesting_depth = 0 AND coalesce(parent_conversation_id, '') = '' AND coalesce(agent_name, '') = '' AND coalesce(killed, 0) = 0 ORDER BY last_modified_time DESC LIMIT 250;";
    let Some(stdout) = run_sqlite_readonly_tsv(db_path, sql, NAMER_SQLITE_TIMEOUT_MS) else {
        return (HashSet::new(), Vec::new());
    };

    let mut titles = HashSet::new();
    let mut target_workspaces = Vec::new();
    for line in stdout.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 3 {
            continue;
        }
        let cid = cols[0].trim();
        let t = cols[1].trim();
        if cid == exclude_id {
            target_workspaces = decode_workspace_uris(cols[2].trim());
            continue;
        }
        if !t.is_empty() {
            titles.insert(t.to_string());
        }
    }
    (titles, target_workspaces)
}

fn find_agy_bin() -> PathBuf {
    if let Ok(custom) = std::env::var("AGY_HYPER_AGY_BIN") {
        if !custom.trim().is_empty() {
            return PathBuf::from(custom.trim());
        }
    }
    let mut candidates = vec![
        PathBuf::from("/opt/homebrew/bin/agy"),
        PathBuf::from("/usr/local/bin/agy"),
    ];
    if let Some(home) = dirs::home_dir() {
        candidates.push(home.join(".local/bin/agy"));
        candidates.push(home.join(".gemini/antigravity/bin/agy"));
    }
    for c in candidates {
        if c.is_file() {
            return c;
        }
    }
    PathBuf::from("agy")
}

fn extract_first_json_object(raw: &str) -> Option<Value> {
    let trimmed = raw.trim();
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        if v.is_object() {
            return Some(v);
        }
    }
    let bytes = trimmed.as_bytes();
    let mut last_valid: Option<Value> = None;
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'{' {
            let mut de = serde_json::Deserializer::from_slice(&bytes[idx..]).into_iter::<Value>();
            if let Some(Ok(v)) = de.next() {
                if v.is_object() {
                    last_valid = Some(v);
                }
            }
        }
    }
    last_valid
}

fn prepare_isolated_agy_home(tmp_dir: &Path) {
    let Some(real_home) = dirs::home_dir() else {
        return;
    };
    let cli_dst = tmp_dir.join(".gemini").join("antigravity-cli");
    let _ = fs::create_dir_all(&cli_dst);
    let cli_src = real_home.join(".gemini").join("antigravity-cli");
    for fname in ["jetski_state.pbtxt", "installation_id"] {
        let src = cli_src.join(fname);
        let dst = cli_dst.join(fname);
        if src.exists() && !dst.exists() {
            #[cfg(unix)]
            {
                let _ = std::os::unix::fs::symlink(&src, &dst);
            }
            #[cfg(not(unix))]
            {
                let _ = fs::copy(&src, &dst);
            }
        }
    }

    #[cfg(target_os = "macos")]
    {
        let lib_dst = tmp_dir.join("Library");
        let _ = fs::create_dir_all(&lib_dst);
        let lib_src = real_home.join("Library");
        for sub in ["Keychains", "Preferences"] {
            let src = lib_src.join(sub);
            let dst = lib_dst.join(sub);
            if src.exists() && !dst.exists() {
                let _ = std::os::unix::fs::symlink(&src, &dst);
            }
        }
    }
}

pub fn build_namer_cli_args(model: &str, prompt: &str, schema: &str) -> Vec<String> {
    let normalized = normalize_namer_model(model);
    let mut args = vec!["-p".to_string(), prompt.to_string()];
    if !normalized.is_empty() && !normalized.eq_ignore_ascii_case("auto") {
        args.push("--model".to_string());
        args.push(normalized);
    }
    args.extend([
        "--disable-slash-commands".to_string(),
        "--sandbox".to_string(),
        "--output-format".to_string(),
        "json".to_string(),
        "--json-schema".to_string(),
        schema.to_string(),
        "--print-timeout".to_string(),
        "18s".to_string(),
    ]);
    args
}

pub(super) fn invoke_agy_namer_cli(model: &str, prompt: &str) -> Result<(String, String)> {
    static TMP_SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_dir = std::env::temp_dir().join(format!(
        "agy-hyper-namer-{}-{}",
        std::process::id(),
        seq
    ));
    fs::create_dir_all(&tmp_dir)?;

    struct TempCleanup(PathBuf);
    impl Drop for TempCleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = TempCleanup(tmp_dir.clone());
    prepare_isolated_agy_home(&tmp_dir);

    let agy_bin = find_agy_bin();
    let schema = r#"{"type":"object","properties":{"action":{"type":"string","enum":["keep","rename"]},"title":{"type":"string"},"reason":{"type":"string"}},"required":["action","title","reason"]}"#;
    let cli_args = build_namer_cli_args(model, prompt, schema);
    let mut cmd = Command::new(&agy_bin);
    cmd.current_dir(&tmp_dir)
        .args(&cli_args)
        .env("HOME", &tmp_dir)
        .env("AGY_HYPER_NAMER_WORKER", "1")
        .env("AGY_HYPER_NO_UPDATE_CHECK", "1");

    // Strip all host Antigravity runtime variables to prevent recursion or host-session mutation.
    for (k, _) in std::env::vars_os() {
        if let Some(ks) = k.to_str() {
            if ks.starts_with("ANTIGRAVITY_") {
                cmd.env_remove(ks);
            }
        }
    }

    let raw_stdout = run_command_bounded_with_output(
        &mut cmd,
        Duration::from_secs(NAMER_CLI_WALL_TIMEOUT_SECS),
        512 * 1024,
    )
    .map_err(|e| match e {
        BoundedOutputError::NotFound => anyhow!("{} binary not found", agy_bin.display()),
        BoundedOutputError::TimedOut => {
            anyhow!(
                "{} -p exceeded {}s hard wall timeout",
                agy_bin.display(),
                NAMER_CLI_WALL_TIMEOUT_SECS
            )
        }
        BoundedOutputError::NonZeroExit {
            code,
            output_snippet,
        } => {
            let code_label = code
                .map(|c| c.to_string())
                .unwrap_or_else(|| "signal".to_string());
            if output_snippet.is_empty() {
                anyhow!("{} -p exited non-zero ({})", agy_bin.display(), code_label)
            } else {
                anyhow!(
                    "{} -p exited non-zero ({}): {}",
                    agy_bin.display(),
                    code_label,
                    output_snippet
                )
            }
        }
        BoundedOutputError::SpawnFailed => anyhow!("failed to spawn {} -p", agy_bin.display()),
    })?;
    let stdout = String::from_utf8_lossy(&raw_stdout);
    let envelope = extract_first_json_object(&stdout)
        .ok_or_else(|| anyhow!("namer CLI returned non-JSON output"))?;

    if let Some(status) = envelope.get("status").and_then(Value::as_str) {
        if status != "SUCCESS" {
            let err_msg = envelope
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("non-success status");
            return Err(anyhow!("agy -p status {}: {}", status, err_msg));
        }
        let resp_str = envelope
            .get("response")
            .and_then(Value::as_str)
            .unwrap_or("");
        let inner = extract_first_json_object(resp_str)
            .ok_or_else(|| anyhow!("namer model response was not a JSON object"))?;
        let action = inner
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("rename")
            .trim()
            .to_ascii_lowercase();
        let title = inner
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        return Ok((action, title));
    }

    let action = envelope
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("rename")
        .trim()
        .to_ascii_lowercase();
    let title = envelope
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    Ok((action, title))
}

pub(super) fn resolve_summaries_db_path() -> Option<PathBuf> {
    let home = dirs::home_dir()?;
    ["antigravity", "antigravity-ide"]
        .into_iter()
        .map(|p| home.join(".gemini").join(p).join("conversation_summaries.db"))
        .find(|p| p.is_file())
}

pub(super) fn snapshot_db_timestamps(db_path: &Path, cid: &str) -> Option<(String, String)> {
    let cid = sanitize_id(cid)?;
    let esc_cid = cid.replace('\'', "''");
    let sql = format!(
        "SELECT coalesce(last_modified_time, ''), coalesce(last_user_input_time, '') FROM conversation_summaries WHERE conversation_id = '{}' LIMIT 1;",
        esc_cid
    );
    let text = run_sqlite_readonly_tsv(db_path, &sql, NAMER_SQLITE_TIMEOUT_MS)?;
    let line = text.lines().next()?;
    let (m, u) = line.split_once('\t')?;
    if m.trim().is_empty() {
        return None;
    }
    Some((m.trim().to_string(), u.trim().to_string()))
}

pub(super) fn restore_db_timestamps_if_drifted(
    db_path: &Path,
    cid: &str,
    snap: &(String, String),
) {
    let Some(cid) = sanitize_id(cid) else {
        return;
    };
    let Some(after) = snapshot_db_timestamps(db_path, cid) else {
        return;
    };
    if &after == snap {
        return;
    }
    let esc_m = snap.0.replace('\'', "''");
    let esc_u = snap.1.replace('\'', "''");
    let esc_cid = cid.replace('\'', "''");
    let sql = format!(
        "UPDATE conversation_summaries SET last_modified_time = '{}', last_user_input_time = '{}' WHERE conversation_id = '{}';",
        esc_m, esc_u, esc_cid
    );
    let _ = run_sqlite_write_bounded(db_path, &sql, 1_000);
}
