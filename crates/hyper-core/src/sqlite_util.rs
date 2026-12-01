use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const SQLITE_HEADER_MAGIC: &[u8; 16] = b"SQLite format 3\0";
const DEFAULT_MAX_STDOUT_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoundedExecError {
    NotFound,
    SpawnFailed,
    TimedOut,
    NonZeroExit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoundedOutputError {
    NotFound,
    SpawnFailed,
    TimedOut,
    NonZeroExit {
        code: Option<i32>,
        output_snippet: String,
    },
}

fn spawn_pipe_reader<R: Read + Send + 'static>(
    pipe_opt: Option<R>,
    cap: usize,
) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut pipe) = pipe_opt {
            let mut chunk = [0u8; 4096];
            loop {
                match pipe.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        if buf.len() < cap {
                            let take = (cap - buf.len()).min(n);
                            buf.extend_from_slice(&chunk[..take]);
                        }
                    }
                    Err(_) => break,
                }
            }
        }
        buf
    })
}

fn summarize_pipe_snippet(stderr: &[u8], stdout: &[u8]) -> String {
    let raw = if !stderr.is_empty() {
        String::from_utf8_lossy(stderr)
    } else {
        String::from_utf8_lossy(stdout)
    };
    let clean = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    clean.chars().take(200).collect()
}

/// Spawn `cmd` with a hard wall-clock deadline and bounded stdout + stderr capture,
/// surfacing a concise stdout/stderr snippet in `NonZeroExit`.
pub fn run_command_bounded_with_output(
    cmd: &mut Command,
    timeout: Duration,
    max_output_bytes: usize,
) -> Result<Vec<u8>, BoundedOutputError> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(BoundedOutputError::NotFound);
        }
        Err(_) => return Err(BoundedOutputError::SpawnFailed),
    };

    let cap = max_output_bytes.max(1024);
    let stdout_handle = spawn_pipe_reader(child.stdout.take(), cap);
    let stderr_handle = spawn_pipe_reader(child.stderr.take(), 64 * 1024);

    let deadline = Instant::now() + timeout.max(Duration::from_millis(50));
    let mut poll_ms = 1u64;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                let now = Instant::now();
                if now >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                let rem = deadline.saturating_duration_since(now);
                std::thread::sleep(rem.min(Duration::from_millis(poll_ms)));
                poll_ms = (poll_ms * 2).min(15);
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };

    let stdout_bytes = stdout_handle.join().unwrap_or_default();
    let stderr_bytes = stderr_handle.join().unwrap_or_default();
    match status {
        None => Err(BoundedOutputError::TimedOut),
        Some(st) if st.success() => Ok(stdout_bytes),
        Some(st) => Err(BoundedOutputError::NonZeroExit {
            code: st.code(),
            output_snippet: summarize_pipe_snippet(&stderr_bytes, &stdout_bytes),
        }),
    }
}

/// Fast `<0.05ms` pre-flight check verifying `path` is a non-empty regular file carrying the
/// canonical 16-byte SQLite3 file header. Prevents spawning subprocesses against missing,
/// empty, truncated, or corrupted database files.
pub fn is_valid_sqlite_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() || meta.len() < 100 {
        return false;
    }
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut header = [0u8; 16];
    f.read_exact(&mut header).is_ok() && &header == SQLITE_HEADER_MAGIC
}

/// Spawn `cmd` with a hard wall-clock deadline and bounded stdout capture.
/// Kills and reaps the child immediately on timeout so external CLI/DB locks can never
/// stall core MCP tools, lifecycle hooks, or daemon polling loops.
pub fn run_command_bounded_result(
    cmd: &mut Command,
    timeout: Duration,
    max_stdout_bytes: usize,
) -> Result<Vec<u8>, BoundedExecError> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(BoundedExecError::NotFound);
        }
        Err(_) => return Err(BoundedExecError::SpawnFailed),
    };

    let stdout_cap = max_stdout_bytes.max(1024);
    let stdout_pipe = child.stdout.take();
    let reader_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut pipe) = stdout_pipe {
            let mut chunk = [0u8; 4096];
            loop {
                match pipe.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        if buf.len() < stdout_cap {
                            let take = (stdout_cap - buf.len()).min(n);
                            buf.extend_from_slice(&chunk[..take]);
                        }
                    }
                    Err(_) => break,
                }
            }
        }
        buf
    });

    let deadline = Instant::now() + timeout.max(Duration::from_millis(50));
    let mut poll_ms = 1u64;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                let now = Instant::now();
                if now >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                let rem = deadline.saturating_duration_since(now);
                std::thread::sleep(rem.min(Duration::from_millis(poll_ms)));
                poll_ms = (poll_ms * 2).min(15);
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };

    let bytes = reader_handle.join().unwrap_or_default();
    match status {
        None => Err(BoundedExecError::TimedOut),
        Some(st) if st.success() => Ok(bytes),
        Some(_) => Err(BoundedExecError::NonZeroExit),
    }
}

/// Convenience wrapper returning `Option<Vec<u8>>` for fail-small callers.
pub fn run_command_bounded(
    cmd: &mut Command,
    timeout: Duration,
    max_stdout_bytes: usize,
) -> Option<Vec<u8>> {
    run_command_bounded_result(cmd, timeout, max_stdout_bytes).ok()
}

/// Execute a read-only SQLite query returning tab-separated rows under strict Fail-Small isolation:
/// 1. Validates the SQLite3 header before spawning.
/// 2. Enforces both SQLite `.timeout` and a hard OS subprocess wall-clock kill deadline.
/// 3. Falls back to Python's stdlib `sqlite3` (read-only URI mode) ONLY when the `sqlite3` CLI
///    binary is absent from `PATH` (e.g., stock Windows hosts).
pub fn run_sqlite_readonly_tsv(db_path: &Path, sql: &str, timeout_ms: u64) -> Option<String> {
    if !is_valid_sqlite_file(db_path) {
        return None;
    }
    let wall_ms = timeout_ms.clamp(250, 5_000);
    let busy_ms = (wall_ms / 2).clamp(150, 800);
    let wall_dur = Duration::from_millis(wall_ms);

    let mut cmd = Command::new("sqlite3");
    cmd.args(["-readonly", "-cmd", &format!(".timeout {}", busy_ms), "-separator", "\t"])
        .arg(db_path)
        .arg(sql);

    match run_command_bounded_result(&mut cmd, wall_dur, DEFAULT_MAX_STDOUT_BYTES) {
        Ok(bytes) => return Some(String::from_utf8_lossy(&bytes).into_owned()),
        Err(BoundedExecError::NotFound) => {}
        Err(_) => return None,
    }

    let py_timeout_secs = format!("{:.2}", busy_ms as f64 / 1000.0);
    let py_script = concat!(
        "import sqlite3, sys\n",
        "from pathlib import Path\n",
        "sys.stdout.reconfigure(encoding='utf-8')\n",
        "uri = Path(sys.argv[1]).resolve().as_uri() + '?mode=ro'\n",
        "con = sqlite3.connect(uri, uri=True, timeout=float(sys.argv[3]))\n",
        "cur = con.execute(sys.argv[2])\n",
        "for row in cur:\n",
        "    print('\\t'.join('' if v is None else str(v) for v in row))\n",
        "con.close()\n"
    );
    for bin in ["python3", "python"] {
        let mut py = Command::new(bin);
        py.env("PYTHONUTF8", "1")
            .arg("-c")
            .arg(py_script)
            .arg(db_path)
            .arg(sql)
            .arg(&py_timeout_secs);
        match run_command_bounded_result(&mut py, wall_dur, DEFAULT_MAX_STDOUT_BYTES) {
            Ok(bytes) => return Some(String::from_utf8_lossy(&bytes).into_owned()),
            Err(BoundedExecError::NotFound) => continue,
            Err(_) => return None,
        }
    }
    None
}

/// Bounded SQLite write helper (used for timestamp preservation in `namer.rs`).
pub fn run_sqlite_write_bounded(db_path: &Path, sql: &str, timeout_ms: u64) -> bool {
    if !is_valid_sqlite_file(db_path) {
        return false;
    }
    let wall_ms = timeout_ms.clamp(250, 5_000);
    let busy_ms = (wall_ms / 2).clamp(150, 800);
    let mut cmd = Command::new("sqlite3");
    cmd.args(["-cmd", &format!(".timeout {}", busy_ms)])
        .arg(db_path)
        .arg(sql);
    run_command_bounded(&mut cmd, Duration::from_millis(wall_ms), 64 * 1024).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn rejects_missing_empty_and_corrupt_sqlite_files_immediately() {
        let dir = tempdir().unwrap();
        assert!(!is_valid_sqlite_file(&dir.path().join("missing.db")));

        let empty = dir.path().join("empty.db");
        fs::write(&empty, b"").unwrap();
        assert!(!is_valid_sqlite_file(&empty));

        let corrupt = dir.path().join("corrupt.db");
        fs::write(&corrupt, vec![b'X'; 4096]).unwrap();
        assert!(!is_valid_sqlite_file(&corrupt));
        assert!(run_sqlite_readonly_tsv(&corrupt, "SELECT 1;", 500).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn bounded_command_kills_hanging_subprocess_promptly() {
        let started = Instant::now();
        let mut cmd = Command::new("sleep");
        cmd.arg("10");
        let res = run_command_bounded_result(&mut cmd, Duration::from_millis(120), 4096);
        assert_eq!(res, Err(BoundedExecError::TimedOut));
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "bounded timeout took too long: {:?}",
            started.elapsed()
        );
    }
}
