use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

const MAX_SCAN_FILE_BYTES: usize = 256 * 1024;
const TOKENS_PER_MCP_SERVER: u64 = 350;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HygieneItem {
    pub kind: String,
    pub path: String,
    pub bytes: usize,
    pub lines: usize,
    pub est_tokens: u64,
    pub negative_rules: usize,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HygieneCategorySummary {
    pub count: usize,
    pub total_bytes: usize,
    pub est_tokens: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HygieneReport {
    pub workspace: String,
    pub severity: String,
    pub total_fixed_est_tokens: u64,
    pub rules: HygieneCategorySummary,
    pub skills: HygieneCategorySummary,
    pub mcp_servers: usize,
    pub active_hooks: usize,
    pub duplicate_skills: Vec<String>,
    pub oversized_files: Vec<HygieneItem>,
    pub top_offenders: Vec<HygieneItem>,
    pub findings: Vec<String>,
    pub recommendations: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub empirical_turn1_p50_tokens: Option<u64>,
}

/// Estimates token count across mixed CJK and ASCII prose/code.
pub fn estimate_tokens(text: &str) -> u64 {
    if text.trim().is_empty() {
        return 0;
    }
    let mut non_ascii_chars: u64 = 0;
    let mut non_ascii_bytes: usize = 0;
    for ch in text.chars() {
        if !ch.is_ascii() {
            non_ascii_chars += 1;
            non_ascii_bytes += ch.len_utf8();
        }
    }
    let ascii_bytes = text.len().saturating_sub(non_ascii_bytes) as u64;
    let cjk_tokens = (non_ascii_chars * 3).div_ceil(2);
    let ascii_tokens = ascii_bytes.div_ceil(4);
    (cjk_tokens + ascii_tokens).max(1)
}

fn read_bounded_utf8(path: &Path) -> Option<(String, usize)> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let total_bytes = meta.len() as usize;
    let mut file = File::open(path).ok()?;
    let mut buf = Vec::with_capacity(total_bytes.min(MAX_SCAN_FILE_BYTES));
    file.by_ref()
        .take(MAX_SCAN_FILE_BYTES as u64)
        .read_to_end(&mut buf)
        .ok()?;
    Some((String::from_utf8_lossy(&buf).into_owned(), total_bytes))
}

fn display_safe_path(path: &Path, workspace: &Path, home_dir: Option<&Path>) -> String {
    if let Ok(rel) = path.strip_prefix(workspace) {
        let s = rel.display().to_string();
        if !s.is_empty() {
            return s;
        }
    }
    if let Some(home) = home_dir {
        if let Ok(rel) = path.strip_prefix(home) {
            return format!("~/{}", rel.display());
        }
    }
    path.file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown")
        .to_string()
}

fn count_negative_constraints(text: &str) -> usize {
    let upper = text.to_ascii_uppercase();
    let en_markers = ["NEVER", "DO NOT", "MUST NOT", "DON'T"];
    let zh_markers = ["严禁", "禁止", "不要", "绝不", "切勿"];
    let en_count: usize = en_markers.iter().map(|m| upper.matches(m).count()).sum();
    let zh_count: usize = zh_markers.iter().map(|m| text.matches(m).count()).sum();
    en_count + zh_count
}

fn has_legacy_token_threshold(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    ["120k", "180k", "200k", "280k"]
        .iter()
        .any(|needle| lower.contains(needle))
}

fn parse_skill_frontmatter(text: &str) -> (Option<String>, String) {
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some("---") {
        let head: String = text.chars().take(320).collect();
        return (None, head);
    }
    let mut name: Option<String> = None;
    let mut desc_lines: Vec<String> = Vec::new();
    let mut in_desc_block = false;
    for line in lines {
        let trimmed = line.trim();
        if trimmed == "---" {
            break;
        }
        if let Some(rest) = trimmed.strip_prefix("name:") {
            in_desc_block = false;
            let val = rest.trim().trim_matches('"').trim_matches('\'');
            if !val.is_empty() {
                name = Some(val.to_string());
            }
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("description:") {
            let val = rest.trim().trim_matches('"').trim_matches('\'');
            if val == "|" || val == ">" || val == "|-" || val == ">-" {
                in_desc_block = true;
            } else {
                in_desc_block = false;
                if !val.is_empty() {
                    desc_lines.push(val.to_string());
                }
            }
            continue;
        }
        if in_desc_block && (line.starts_with(' ') || line.starts_with('\t')) {
            if !trimmed.is_empty() {
                desc_lines.push(trimmed.to_string());
            }
        } else {
            in_desc_block = false;
        }
    }
    let summary = format!(
        "{} {}",
        name.as_deref().unwrap_or(""),
        desc_lines.join(" ")
    )
    .trim()
    .to_string();
    (name, summary)
}

fn collect_md_files_in_dir(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_file()
            && p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("md"))
        {
            out.push(p);
        }
    }
}

fn collect_skill_files_in_root(skills_root: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(skills_root) else {
        return;
    };
    for entry in entries.flatten() {
        let skill_md = entry.path().join("SKILL.md");
        if skill_md.is_file() {
            out.push(skill_md);
        }
    }
}

fn count_mcp_servers_in_json(path: &Path) -> usize {
    let Some((raw, _)) = read_bounded_utf8(path) else {
        return 0;
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return 0;
    };
    if let Some(servers) = val.get("mcpServers").and_then(Value::as_object) {
        return servers.len();
    }
    if let Some(obj) = val.as_object() {
        return obj
            .keys()
            .filter(|k| !matches!(k.as_str(), "$schema" | "version" | "disabled"))
            .count();
    }
    0
}

fn count_hooks_in_json(path: &Path) -> (usize, usize) {
    let Some((raw, _)) = read_bounded_utf8(path) else {
        return (0, 0);
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return (0, 0);
    };
    let Some(root_obj) = val.as_object() else {
        return (0, 0);
    };
    let mut total_hooks = 0usize;
    let mut pre_invocation_hooks = 0usize;
    for group in root_obj.values() {
        let Some(group_obj) = group.as_object() else {
            continue;
        };
        if group_obj.get("enabled").and_then(Value::as_bool) == Some(false) {
            continue;
        }
        for (event_name, entries) in group_obj {
            if let Some(arr) = entries.as_array() {
                total_hooks += arr.len();
                if event_name == "PreInvocation" {
                    pre_invocation_hooks += arr.len();
                }
            }
        }
    }
    (total_hooks, pre_invocation_hooks)
}

/// Audits fixed Turn-1 context tax across rules, skills, MCP servers, and lifecycle hooks.
pub fn run_hygiene_audit_in(
    workspace: &Path,
    home_dir: Option<&Path>,
    gemini_dir: Option<&Path>,
    empirical_turn1_p50_tokens: Option<u64>,
) -> HygieneReport {
    let mut seen_canon: HashSet<PathBuf> = HashSet::new();
    let mut rule_candidates: Vec<PathBuf> = Vec::new();
    for rel in [
        "AGENTS.md",
        "CLAUDE.md",
        "GEMINI.md",
        ".gemini/AGENTS.md",
        ".gemini/GEMINI.md",
    ] {
        let p = workspace.join(rel);
        if p.is_file() {
            rule_candidates.push(p);
        }
    }
    collect_md_files_in_dir(&workspace.join(".gemini").join("rules"), &mut rule_candidates);

    if let Some(gemini) = gemini_dir {
        for name in ["GEMINI.md", "AGENTS.md"] {
            let p = gemini.join(name);
            if p.is_file() {
                rule_candidates.push(p);
            }
        }
        let plugins_dir = gemini.join("config").join("plugins");
        if let Ok(entries) = fs::read_dir(&plugins_dir) {
            for entry in entries.flatten() {
                let pdir = entry.path();
                if pdir.is_dir() {
                    collect_md_files_in_dir(&pdir.join("rules"), &mut rule_candidates);
                }
            }
        }
    }

    let mut rules_summary = HygieneCategorySummary::default();
    let mut oversized_files: Vec<HygieneItem> = Vec::new();
    let mut all_items: Vec<HygieneItem> = Vec::new();
    let mut legacy_threshold_hits: Vec<String> = Vec::new();

    for path in rule_candidates {
        let canon = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if !seen_canon.insert(canon) {
            continue;
        }
        let Some((text, total_bytes)) = read_bounded_utf8(&path) else {
            continue;
        };
        let lines = text.lines().count();
        let est_tokens = estimate_tokens(&text);
        let negative_rules = count_negative_constraints(&text);
        let display_path = display_safe_path(&path, workspace, home_dir);

        let mut warnings = Vec::new();
        let is_oversized = lines > 120 || est_tokens > 2_500;
        if is_oversized {
            warnings.push("oversized_rule (>120L or >2.5k tok)".into());
        }
        if negative_rules >= 8 {
            warnings.push(format!("high_negative_constraints ({})", negative_rules));
        }
        if has_legacy_token_threshold(&text) {
            warnings.push("legacy_token_threshold".into());
            legacy_threshold_hits.push(display_path.clone());
        }

        rules_summary.count += 1;
        rules_summary.total_bytes += total_bytes;
        rules_summary.est_tokens += est_tokens;

        let item = HygieneItem {
            kind: "rule".into(),
            path: display_path,
            bytes: total_bytes,
            lines,
            est_tokens,
            negative_rules,
            warnings,
        };
        if is_oversized {
            oversized_files.push(item.clone());
        }
        all_items.push(item);
    }

    let mut skill_candidates: Vec<PathBuf> = Vec::new();
    collect_skill_files_in_root(&workspace.join(".agents").join("skills"), &mut skill_candidates);
    if let Some(home) = home_dir {
        collect_skill_files_in_root(&home.join(".agents").join("skills"), &mut skill_candidates);
    }
    if let Some(gemini) = gemini_dir {
        collect_skill_files_in_root(
            &gemini.join("config").join("skills"),
            &mut skill_candidates,
        );
        let plugins_dir = gemini.join("config").join("plugins");
        if let Ok(entries) = fs::read_dir(&plugins_dir) {
            for entry in entries.flatten() {
                let pdir = entry.path();
                if pdir.is_dir() {
                    collect_skill_files_in_root(&pdir.join("skills"), &mut skill_candidates);
                }
            }
        }
    }

    let mut skills_summary = HygieneCategorySummary::default();
    let mut seen_skill_names: BTreeMap<String, String> = BTreeMap::new();
    let mut duplicate_skills_set: BTreeSet<String> = BTreeSet::new();

    for path in skill_candidates {
        let canon = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if !seen_canon.insert(canon) {
            continue;
        }
        let Some((text, total_bytes)) = read_bounded_utf8(&path) else {
            continue;
        };
        let lines = text.lines().count();
        let (parsed_name, frontmatter_summary) = parse_skill_frontmatter(&text);
        let skill_name = parsed_name.unwrap_or_else(|| {
            path.parent()
                .and_then(|p| p.file_name())
                .and_then(|s| s.to_str())
                .unwrap_or("unknown")
                .to_string()
        });
        let display_path = display_safe_path(&path, workspace, home_dir);
        if let Some(prev_path) = seen_skill_names.get(&skill_name) {
            if prev_path != &display_path {
                duplicate_skills_set.insert(skill_name.clone());
            }
        } else {
            seen_skill_names.insert(skill_name, display_path.clone());
        }

        // Turn-1 baseline pays metadata index tokens; full body is loaded lazily on skill activation.
        let index_tokens = estimate_tokens(&frontmatter_summary).max(16);
        let negative_rules = count_negative_constraints(&text);
        let mut warnings = Vec::new();
        let is_oversized = lines > 300;
        if is_oversized {
            warnings.push("oversized_skill (>300L)".into());
        }
        if negative_rules >= 12 {
            warnings.push(format!("high_negative_constraints ({})", negative_rules));
        }

        skills_summary.count += 1;
        skills_summary.total_bytes += total_bytes;
        skills_summary.est_tokens += index_tokens;

        let item = HygieneItem {
            kind: "skill".into(),
            path: display_path,
            bytes: total_bytes,
            lines,
            est_tokens: index_tokens,
            negative_rules,
            warnings,
        };
        if is_oversized {
            oversized_files.push(item.clone());
        }
        all_items.push(item);
    }

    let mut mcp_candidates: Vec<PathBuf> = vec![workspace.join(".gemini").join("mcp_config.json")];
    let mut hook_candidates: Vec<PathBuf> = vec![workspace.join(".gemini").join("hooks.json")];
    if let Some(gemini) = gemini_dir {
        mcp_candidates.push(gemini.join("config").join("mcp_config.json"));
        hook_candidates.push(gemini.join("config").join("hooks.json"));
        let plugins_dir = gemini.join("config").join("plugins");
        if let Ok(entries) = fs::read_dir(&plugins_dir) {
            for entry in entries.flatten() {
                let pdir = entry.path();
                if pdir.is_dir() {
                    mcp_candidates.push(pdir.join("mcp_config.json"));
                    hook_candidates.push(pdir.join("hooks.json"));
                }
            }
        }
    }

    let mut mcp_servers = 0usize;
    let mut seen_mcp: HashSet<PathBuf> = HashSet::new();
    for path in mcp_candidates {
        if !path.is_file() {
            continue;
        }
        let canon = fs::canonicalize(&path).unwrap_or(path);
        if seen_mcp.insert(canon.clone()) {
            mcp_servers += count_mcp_servers_in_json(&canon);
        }
    }

    let mut active_hooks = 0usize;
    let mut pre_invocation_hooks = 0usize;
    let mut seen_hooks: HashSet<PathBuf> = HashSet::new();
    for path in hook_candidates {
        if !path.is_file() {
            continue;
        }
        let canon = fs::canonicalize(&path).unwrap_or(path);
        if seen_hooks.insert(canon.clone()) {
            let (tot, pre) = count_hooks_in_json(&canon);
            active_hooks += tot;
            pre_invocation_hooks += pre;
        }
    }

    let duplicate_skills: Vec<String> = duplicate_skills_set.into_iter().collect();
    let total_fixed_est_tokens = rules_summary.est_tokens
        + skills_summary.est_tokens
        + (mcp_servers as u64 * TOKENS_PER_MCP_SERVER);

    let severity = if total_fixed_est_tokens >= 18_000
        || duplicate_skills.len() >= 3
        || oversized_files.len() >= 3
        || active_hooks >= 6
    {
        "bloated"
    } else if total_fixed_est_tokens >= 8_000
        || !duplicate_skills.is_empty()
        || !oversized_files.is_empty()
    {
        "watch"
    } else {
        "healthy"
    };

    all_items.sort_by(|a, b| {
        b.est_tokens
            .cmp(&a.est_tokens)
            .then_with(|| a.path.cmp(&b.path))
    });
    let top_offenders: Vec<HygieneItem> = all_items.into_iter().take(15).collect();

    let mut findings = Vec::new();
    let mut recommendations = Vec::new();

    if !oversized_files.is_empty() {
        findings.push(format!(
            "{} oversized instruction/skill file(s) inflating Turn-1 baseline.",
            oversized_files.len()
        ));
        recommendations.push(
            "Trim oversized rule files below 120 lines and move procedural details into on-demand references."
                .into(),
        );
    }
    if !duplicate_skills.is_empty() {
        findings.push(format!(
            "{} duplicate skill name(s) detected across roots: {}.",
            duplicate_skills.len(),
            duplicate_skills.join(", ")
        ));
        recommendations.push(
            "Consolidate duplicate skill roots so each skill name resolves to a single canonical SKILL.md."
                .into(),
        );
    }
    if pre_invocation_hooks >= 2 {
        findings.push(format!(
            "{} active PreInvocation hook(s) registered across config/plugins.",
            pre_invocation_hooks
        ));
        recommendations.push(
            "Keep PreInvocation hooks silent for routine context turns; reserve injection for hard physical errors."
                .into(),
        );
    }
    if !legacy_threshold_hits.is_empty() {
        findings.push(format!(
            "Legacy token thresholds (120k-280k) referenced in {} rule file(s).",
            legacy_threshold_hits.len()
        ));
        recommendations.push(
            "Remove hardcoded legacy context thresholds from instruction files for 1M-window frontier models."
                .into(),
        );
    }
    if mcp_servers >= 8 {
        findings.push(format!(
            "{} MCP servers configured (~{} est. schema tokens/turn).",
            mcp_servers,
            mcp_servers as u64 * TOKENS_PER_MCP_SERVER
        ));
        recommendations.push(
            "Disable unused MCP servers or prefer lazy tool loading to cut Turn-1 schema overhead."
                .into(),
        );
    }
    if findings.is_empty() {
        findings.push("Turn-1 instruction, skill, MCP, and hook footprint looks clean.".into());
    }

    let ws_label = workspace
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("workspace")
        .to_string();

    HygieneReport {
        workspace: ws_label,
        severity: severity.to_string(),
        total_fixed_est_tokens,
        rules: rules_summary,
        skills: skills_summary,
        mcp_servers,
        active_hooks,
        duplicate_skills,
        oversized_files,
        top_offenders,
        findings,
        recommendations,
        empirical_turn1_p50_tokens,
    }
}

/// Runs the hygiene audit against the user's local Antigravity directories and given workspace.
pub fn run_hygiene_audit(workspace: &Path) -> HygieneReport {
    let home = dirs::home_dir();
    let gemini = home.as_ref().map(|h| h.join(".gemini"));
    let empirical = estimate_empirical_turn1_p50(16);
    run_hygiene_audit_in(workspace, home.as_deref(), gemini.as_deref(), empirical)
}

fn estimate_empirical_turn1_p50(max_sessions: usize) -> Option<u64> {
    let sessions = crate::sessions::discover_session_summaries(max_sessions);
    let mut turn1_totals: Vec<u64> = Vec::new();
    for s in sessions {
        let p = Path::new(&s.transcript_path);
        if !p.is_file() {
            continue;
        }
        if let Ok(b) = crate::bench::analyze_transcript(p) {
            if let Some(first_turn) = b.turns.first() {
                let total = first_turn.input_tokens + first_turn.cache_read_tokens;
                if total > 0 {
                    turn1_totals.push(total);
                }
            }
        }
    }
    if turn1_totals.is_empty() {
        return None;
    }
    turn1_totals.sort_unstable();
    Some(turn1_totals[turn1_totals.len() / 2])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimate_tokens_handles_ascii_and_cjk() {
        assert_eq!(estimate_tokens(""), 0);
        assert_eq!(estimate_tokens("   \n\t "), 0);
        assert_eq!(estimate_tokens("hello world!"), 3); // 12 ASCII bytes -> 3 tokens
        let cjk = "严禁冗余规则";
        assert!(estimate_tokens(cjk) >= 9);
    }

    #[test]
    fn clean_workspace_reports_healthy_hygiene() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("app");
        let home = tmp.path().join("home");
        let gemini = home.join(".gemini");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(gemini.join("config")).unwrap();
        fs::write(ws.join("AGENTS.md"), "# Contract\nUse cargo test.\n").unwrap();

        let rep = run_hygiene_audit_in(&ws, Some(&home), Some(&gemini), None);
        assert_eq!(rep.severity, "healthy");
        assert_eq!(rep.rules.count, 1);
        assert!(rep.duplicate_skills.is_empty());
        assert!(rep.oversized_files.is_empty());
        assert!(rep.total_fixed_est_tokens < 200);
    }

    #[test]
    fn bloated_rules_duplicate_skills_and_hooks_trigger_findings() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("app");
        let home = tmp.path().join("home");
        let gemini = home.join(".gemini");

        fs::create_dir_all(ws.join(".agents/skills/dup-skill")).unwrap();
        fs::create_dir_all(gemini.join("config/skills/dup-skill")).unwrap();
        fs::create_dir_all(gemini.join("config/plugins/p1/rules")).unwrap();

        let mut big_rule = String::from("# Legacy Rules\nNever exceed 280k tokens.\n");
        for i in 0..140 {
            big_rule.push_str(&format!(
                "- Rule {}: NEVER do X, DO NOT do Y, MUST NOT do Z, 严禁偷懒.\n",
                i
            ));
        }
        fs::write(ws.join("GEMINI.md"), big_rule).unwrap();

        let mut big_skill = String::from("---\nname: dup-skill\ndescription: Duplicate skill for testing.\n---\n");
        for i in 0..320 {
            big_skill.push_str(&format!("Step {}\n", i));
        }
        fs::write(ws.join(".agents/skills/dup-skill/SKILL.md"), &big_skill).unwrap();
        fs::write(
            gemini.join("config/skills/dup-skill/SKILL.md"),
            "---\nname: dup-skill\ndescription: Global duplicate.\n---\nBody\n",
        )
        .unwrap();

        fs::write(
            gemini.join("config/mcp_config.json"),
            r#"{"mcpServers":{"a":{},"b":{},"c":{},"d":{},"e":{},"f":{},"g":{},"h":{}}}"#,
        )
        .unwrap();
        fs::write(
            gemini.join("config/plugins/p1/rules/AGENTS.md"),
            "---\n".repeat(140),
        )
        .unwrap();
        fs::write(
            gemini.join("config/hooks.json"),
            r#"{"p1":{"enabled":true,"PreInvocation":[{},{}],"Stop":[{}]}}"#,
        )
        .unwrap();

        let rep = run_hygiene_audit_in(&ws, Some(&home), Some(&gemini), Some(142_000));
        assert_eq!(rep.severity, "bloated");
        assert_eq!(rep.duplicate_skills, vec!["dup-skill".to_string()]);
        assert_eq!(rep.oversized_files.len(), 3);
        assert_eq!(rep.mcp_servers, 8);
        assert_eq!(rep.active_hooks, 3);
        assert_eq!(rep.empirical_turn1_p50_tokens, Some(142_000));
        assert!(rep.findings.iter().any(|f| f.contains("duplicate skill")));
        assert!(rep.findings.iter().any(|f| f.contains("PreInvocation")));
        assert!(rep.findings.iter().any(|f| f.contains("Legacy token thresholds")));
        // Ensure zero raw private path leakage
        let json = serde_json::to_string(&rep).unwrap();
        assert!(!json.contains(&tmp.path().display().to_string()));
    }
}
