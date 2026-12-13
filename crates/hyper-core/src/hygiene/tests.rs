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
