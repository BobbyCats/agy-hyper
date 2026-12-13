use crate::config::HyperConfig;
use crate::usage::default_brain_dirs;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_DIR_SCAN_DEPTH: usize = 3;
const DISK_SPIKE_THRESHOLD_MB_PER_MIN: f64 = 50.0;
const DISK_SPIKE_MIN_WINDOW_SECS: f64 = 5.0;
const HUGE_TRANSCRIPT_BYTES: u64 = 100 * 1024 * 1024;
const HIGH_RSS_KB: u64 = 2_048 * 1024;
const ORPHAN_MIN_ETIME_SECS: u64 = 1_800;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct OsWatchdogAlert {
    pub code: String,
    pub severity: String,
    pub title: String,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metric_mb: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct OsWatchdogSummary {
    pub sampled_at_ms: u64,
    pub status: String,
    pub alerts: Vec<OsWatchdogAlert>,
    pub watched_disk_mb: f64,
    pub disk_growth_mb_per_min: f64,
    pub largest_transcript_mb: f64,
    pub orphan_process_count: usize,
    pub high_rss_process_count: usize,
}

#[derive(Debug, Clone, Default)]
pub struct OsDiskTracker {
    prev_sample: Option<(u64, u64)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessSample {
    pub pid: u32,
    pub ppid: u32,
    pub rss_kb: u64,
    pub etime_secs: u64,
    pub comm: String,
    pub args: String,
}

fn now_epoch_ms_u64() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn scan_dirs_bounded(roots: &[PathBuf]) -> (u64, u64) {
    let mut total_bytes: u64 = 0;
    let mut largest_transcript_bytes: u64 = 0;
    let mut stack: Vec<(PathBuf, usize)> = roots
        .iter()
        .filter(|p| p.is_dir())
        .map(|p| (p.clone(), 0))
        .collect();

    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let path = entry.path();
            if ft.is_dir() {
                if depth < MAX_DIR_SCAN_DEPTH {
                    stack.push((path, depth + 1));
                }
            } else if ft.is_file() {
                let len = entry.metadata().map(|m| m.len()).unwrap_or(0);
                total_bytes = total_bytes.saturating_add(len);
                if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
                    if name.starts_with("transcript") && name.ends_with(".jsonl") {
                        largest_transcript_bytes = largest_transcript_bytes.max(len);
                    }
                }
            }
        }
    }
    (total_bytes, largest_transcript_bytes)
}

/// Parses BSD/POSIX `ps -o etime=` formats (`SS`, `MM:SS`, `HH:MM:SS`, `D-HH:MM:SS`).
pub fn parse_etime_secs(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (days, hms) = if let Some((d, rest)) = trimmed.split_once('-') {
        (d.trim().parse::<u64>().ok()?, rest)
    } else {
        (0, trimmed)
    };
    let parts: Vec<u64> = hms
        .split(':')
        .map(|p| p.trim().parse::<u64>().ok())
        .collect::<Option<Vec<_>>>()?;
    let secs = match parts.as_slice() {
        [s] => *s,
        [m, s] => m.saturating_mul(60).saturating_add(*s),
        [h, m, s] => h
            .saturating_mul(3600)
            .saturating_add(m.saturating_mul(60))
            .saturating_add(*s),
        _ => return None,
    };
    Some(days.saturating_mul(86_400).saturating_add(secs))
}

fn is_self_process(comm_lower: &str, args_lower: &str) -> bool {
    comm_lower.contains("agy-hyper")
        || comm_lower.contains("agyhyperbar")
        || args_lower.contains("agy-hyper")
        || args_lower.contains("agyhyperbar")
}

fn is_agent_or_ide_helper(comm_lower: &str, args_lower: &str) -> bool {
    let combined = format!("{} {}", comm_lower, args_lower);
    [
        "antigravity",
        "agy",
        "codex",
        "claude",
        "opencode",
        "chromium",
        "playwright",
        "node",
        "rust-analyzer",
    ]
    .iter()
    .any(|kw| combined.contains(kw))
}

fn is_orphan_helper_command(comm_lower: &str, args_lower: &str) -> bool {
    let combined = format!("{} {}", comm_lower, args_lower);
    combined.contains("playwright")
        || combined.contains("chrome-headless-shell")
        || (combined.contains("chromium") && combined.contains("--headless"))
        || combined.contains("mcp-server")
        || combined.contains("cargo test")
}

/// Parses bounded `ps -eo pid=,ppid=,rss=,etime=,comm=,args=` output into process samples.
pub fn parse_ps_output(stdout: &str, self_pid: u32) -> Vec<ProcessSample> {
    let mut out = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut iter = trimmed.split_whitespace();
        let Some(pid_s) = iter.next() else { continue };
        let Some(ppid_s) = iter.next() else { continue };
        let Some(rss_s) = iter.next() else { continue };
        let Some(etime_s) = iter.next() else { continue };
        let Some(comm_s) = iter.next() else { continue };
        let Ok(pid) = pid_s.parse::<u32>() else { continue };
        if pid == self_pid {
            continue;
        }
        let Ok(ppid) = ppid_s.parse::<u32>() else { continue };
        let Ok(rss_kb) = rss_s.parse::<u64>() else { continue };
        let Some(etime_secs) = parse_etime_secs(etime_s) else { continue };
        let args = iter.collect::<Vec<_>>().join(" ");
        out.push(ProcessSample {
            pid,
            ppid,
            rss_kb,
            etime_secs,
            comm: comm_s.to_string(),
            args,
        });
    }
    out
}

pub fn evaluate_process_samples(samples: &[ProcessSample]) -> (Vec<OsWatchdogAlert>, usize, usize) {
    let mut alerts = Vec::new();
    let mut orphan_count = 0usize;
    let mut high_rss_count = 0usize;

    for p in samples {
        let comm_lower = p.comm.to_ascii_lowercase();
        let args_lower = p.args.to_ascii_lowercase();
        if is_self_process(&comm_lower, &args_lower) {
            continue;
        }
        if p.rss_kb >= HIGH_RSS_KB && is_agent_or_ide_helper(&comm_lower, &args_lower) {
            high_rss_count += 1;
            let mb = round1(p.rss_kb as f64 / 1024.0);
            if alerts.len() < 8 {
                alerts.push(OsWatchdogAlert {
                    code: "high_rss_process".into(),
                    severity: "warn".into(),
                    title: format!("High-RSS helper ({:.0} MB · pid {})", mb, p.pid),
                    detail: format!(
                        "{} is holding {:.1} MB RSS (elapsed {}m).",
                        p.comm,
                        mb,
                        p.etime_secs / 60
                    ),
                    metric_mb: Some(mb),
                    pid: Some(p.pid),
                });
            }
        }
        if p.ppid == 1
            && p.etime_secs >= ORPHAN_MIN_ETIME_SECS
            && is_orphan_helper_command(&comm_lower, &args_lower)
        {
            orphan_count += 1;
            let mb = round1(p.rss_kb as f64 / 1024.0);
            if alerts.len() < 8 {
                alerts.push(OsWatchdogAlert {
                    code: "orphan_agent_process".into(),
                    severity: "warn".into(),
                    title: format!("Orphaned agent helper (pid {})", p.pid),
                    detail: format!(
                        "{} reparented to PID 1 running for {}m ({:.1} MB RSS).",
                        p.comm,
                        p.etime_secs / 60,
                        mb
                    ),
                    metric_mb: Some(mb),
                    pid: Some(p.pid),
                });
            }
        }
    }
    (alerts, orphan_count, high_rss_count)
}

#[cfg(unix)]
pub fn scan_agent_processes() -> Vec<ProcessSample> {
    let mut cmd = std::process::Command::new("ps");
    cmd.args(["-eo", "pid=,ppid=,rss=,etime=,comm=,args="]);
    match crate::sqlite_util::run_command_bounded_with_output(
        &mut cmd,
        std::time::Duration::from_millis(1_500),
        512 * 1024,
    ) {
        Ok(bytes) => parse_ps_output(&String::from_utf8_lossy(&bytes), std::process::id()),
        Err(_) => Vec::new(),
    }
}

#[cfg(not(unix))]
pub fn scan_agent_processes() -> Vec<ProcessSample> {
    Vec::new()
}

impl OsDiskTracker {
    pub fn sample_with_dirs(
        &mut self,
        watched_dirs: &[PathBuf],
        now_ms: u64,
        process_samples: &[ProcessSample],
    ) -> OsWatchdogSummary {
        let (total_bytes, largest_transcript_bytes) = scan_dirs_bounded(watched_dirs);
        let watched_disk_mb = round1(total_bytes as f64 / (1024.0 * 1024.0));
        let largest_transcript_mb = round1(largest_transcript_bytes as f64 / (1024.0 * 1024.0));

        let mut growth_mb_per_min = 0.0f64;
        if let Some((prev_ms, prev_bytes)) = self.prev_sample {
            let dt_secs = now_ms.saturating_sub(prev_ms) as f64 / 1000.0;
            if dt_secs >= DISK_SPIKE_MIN_WINDOW_SECS && total_bytes >= prev_bytes {
                let delta_mb = (total_bytes - prev_bytes) as f64 / (1024.0 * 1024.0);
                growth_mb_per_min = round1(delta_mb * (60.0 / dt_secs));
            }
        }
        self.prev_sample = Some((now_ms, total_bytes));

        let mut alerts = Vec::new();
        if growth_mb_per_min >= DISK_SPIKE_THRESHOLD_MB_PER_MIN {
            let severity = if growth_mb_per_min >= 200.0 {
                "high"
            } else {
                "warn"
            };
            alerts.push(OsWatchdogAlert {
                code: "disk_write_spike".into(),
                severity: severity.into(),
                title: format!("Disk write spike (+{:.1} MB/min)", growth_mb_per_min),
                detail: format!(
                    "Watched agent state directories grew at {:.1} MB/min (now {:.1} MB total).",
                    growth_mb_per_min, watched_disk_mb
                ),
                metric_mb: Some(growth_mb_per_min),
                pid: None,
            });
        }
        if largest_transcript_bytes >= HUGE_TRANSCRIPT_BYTES {
            alerts.push(OsWatchdogAlert {
                code: "huge_transcript".into(),
                severity: "warn".into(),
                title: format!("Oversized transcript ({:.1} MB)", largest_transcript_mb),
                detail: "A local transcript.jsonl exceeds 100 MB, raising tail-read and I/O churn."
                    .into(),
                metric_mb: Some(largest_transcript_mb),
                pid: None,
            });
        }

        let (proc_alerts, orphan_process_count, high_rss_process_count) =
            evaluate_process_samples(process_samples);
        alerts.extend(proc_alerts);

        let status = if alerts.iter().any(|a| a.severity == "high") {
            "high"
        } else if !alerts.is_empty() {
            "warn"
        } else {
            "ok"
        };

        OsWatchdogSummary {
            sampled_at_ms: now_ms,
            status: status.to_string(),
            alerts,
            watched_disk_mb,
            disk_growth_mb_per_min: growth_mb_per_min,
            largest_transcript_mb,
            orphan_process_count,
            high_rss_process_count,
        }
    }

    pub fn sample_default(&mut self) -> OsWatchdogSummary {
        let mut dirs = default_brain_dirs();
        dirs.push(HyperConfig::data_dir());
        let procs = scan_agent_processes();
        self.sample_with_dirs(&dirs, now_epoch_ms_u64(), &procs)
    }
}

/// Runs a one-shot OS physical watchdog probe across local brain/data dirs and active processes.
pub fn sample_os_watchdog_once() -> OsWatchdogSummary {
    let mut tracker = OsDiskTracker::default();
    tracker.sample_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_etime_secs_handles_posix_formats() {
        assert_eq!(parse_etime_secs("45"), Some(45));
        assert_eq!(parse_etime_secs("05:12"), Some(312));
        assert_eq!(parse_etime_secs("02:01:05"), Some(7265));
        assert_eq!(parse_etime_secs("1-00:30:00"), Some(88200));
        assert_eq!(parse_etime_secs("bad"), None);
    }

    #[test]
    fn parse_ps_output_flags_high_rss_and_orphans_while_excluding_self_and_daemon() {
        let raw = "\
  101     1  120000  02:00:00 agy-hyper      agy-hyper daemon start
  102     1   80000  03:00:00 AGYHyperBar    AGYHyperBar
  201     1  250000  01:10:00 node           node /app/playwright-mcp-server
  202   500 2500000  00:15:00 chromium       chromium --headless
  999   500 3000000  00:20:00 rustc          rustc self
";
        let samples = parse_ps_output(raw, 999);
        assert_eq!(samples.len(), 4);
        let (alerts, orphans, high_rss) = evaluate_process_samples(&samples);
        assert_eq!(orphans, 1);
        assert_eq!(high_rss, 1);
        assert!(alerts.iter().any(|a| a.code == "orphan_agent_process" && a.pid == Some(201)));
        assert!(alerts.iter().any(|a| a.code == "high_rss_process" && a.pid == Some(202)));
        assert!(!alerts.iter().any(|a| a.pid == Some(101) || a.pid == Some(102)));
    }

    #[test]
    fn disk_tracker_detects_write_spike_over_five_second_window() {
        let tmp = tempfile::tempdir().unwrap();
        let brain = tmp.path().join("brain/conv1");
        fs::create_dir_all(&brain).unwrap();
        let f = brain.join("transcript.jsonl");
        fs::write(&f, vec![b'a'; 1_000_000]).unwrap();

        let mut tracker = OsDiskTracker::default();
        let s1 = tracker.sample_with_dirs(&[tmp.path().to_path_buf()], 1_000_000, &[]);
        assert_eq!(s1.status, "ok");
        assert_eq!(s1.disk_growth_mb_per_min, 0.0);

        // Grow by +60 MB in 10s -> 360 MB/min -> high spike alert.
        let big = vec![b'b'; 64_000_000];
        fs::write(&f, big).unwrap();
        let s2 = tracker.sample_with_dirs(&[tmp.path().to_path_buf()], 1_010_000, &[]);
        assert_eq!(s2.status, "high");
        assert!(s2.disk_growth_mb_per_min >= 300.0);
        assert!(s2.alerts.iter().any(|a| a.code == "disk_write_spike"));
    }
}
