    use super::*;
    use crate::radar::{now_epoch_ms_u64, SessionLiveState};

    #[test]
    fn missing_external_dirs_return_empty_without_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let now_ms = now_epoch_ms_u64();
        for adapter in default_external_adapters() {
            assert!(adapter
                .scan_radar(now_ms, Some(tmp.path()), None, Duration::from_millis(500))
                .is_empty());
            assert!(adapter
                .search_sessions(&SessionSearchQuery::default(), &[], now_ms, Some(tmp.path()), None)
                .is_empty());
        }
    }

    #[test]
    fn claude_and_opencode_adapters_scan_radar_and_search_cjk() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();

        // Claude Code fixture
        let claude_dir = home.join(".claude/projects/demo-app");
        fs::create_dir_all(&claude_dir).unwrap();
        let claude_file = claude_dir.join("sess-claude-1.jsonl");
        fs::write(
            &claude_file,
            concat!(
                "{\"type\":\"user\",\"sessionId\":\"sess-claude-1\",\"cwd\":\"/work/payment-api\",\"timestamp\":\"2026-12-13T10:00:00Z\",\"message\":{\"role\":\"user\",\"content\":\"修复支付对账超时问题\"}}\n",
                "{\"type\":\"assistant\",\"sessionId\":\"sess-claude-1\",\"message\":{\"role\":\"assistant\",\"stop_reason\":null,\"content\":[{\"type\":\"tool_use\",\"name\":\"bash\"}]}}\n"
            ),
        )
        .unwrap();

        // OpenCode fixture
        let oc_dir = home.join(".local/share/opencode/storage/session/proj1");
        fs::create_dir_all(&oc_dir).unwrap();
        let now_ms = now_epoch_ms_u64();
        let oc_file = oc_dir.join("oc-99.json");
        fs::write(
            &oc_file,
            format!(
                r#"{{"id":"oc-99","title":"Refactor checkout cache","directory":"/work/shop-web","time":{{"created":{},"updated":{}}}}}"#,
                now_ms - 5_000,
                now_ms
            ),
        )
        .unwrap();

        let claude = ClaudeCodeAdapter::default();
        let cr = claude.scan_radar(now_ms, Some(home), None, Duration::from_millis(500));
        assert_eq!(cr.len(), 1);
        assert_eq!(cr[0].client, "claude");
        assert_eq!(cr[0].workspace, "payment-api");
        assert_eq!(cr[0].live_state, SessionLiveState::Running);
        assert!(cr[0].title.contains("修复支付对账"));

        let cs = claude.search_sessions(
            &SessionSearchQuery::default(),
            &["对账".to_string()],
            now_ms,
            Some(home),
            None,
        );
        assert_eq!(cs.len(), 1);
        assert_eq!(cs[0].id, "sess-claude-1");

        let oc = OpenCodeAdapter::default();
        let or = oc.scan_radar(now_ms, Some(home), None, Duration::from_millis(500));
        assert_eq!(or.len(), 1);
        assert_eq!(or[0].client, "opencode");
        assert_eq!(or[0].workspace, "shop-web");
        assert_eq!(or[0].live_state, SessionLiveState::Running);

        let os = oc.search_sessions(
            &SessionSearchQuery::default(),
            &["checkout".to_string()],
            now_ms,
            Some(home),
            None,
        );
        assert_eq!(os.len(), 1);
        assert_eq!(os[0].id, "oc-99");
    }
