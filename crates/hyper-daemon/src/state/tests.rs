    use super::*;
    use crate::protocol::CockpitSnapshot;
    use hyper_core::transcript::{HealthLevel, TranscriptPulse};
    use notify::event::{AccessKind, CreateKind, DataChange, MetadataKind};

    #[test]
    fn watch_filters_ignore_access_metadata_and_build_artifacts() {
        assert!(!is_content_mutation_event(&EventKind::Access(AccessKind::Any)));
        assert!(!is_content_mutation_event(&EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any))));
        assert!(is_content_mutation_event(&EventKind::Modify(ModifyKind::Data(DataChange::Content))));
        assert!(is_content_mutation_event(&EventKind::Create(CreateKind::File)));

        assert!(is_noisy_watch_path(Path::new("/repo/.vite/deps/chunk.js")));
        assert!(is_noisy_watch_path(Path::new("/repo/playwright-report/index.html")));
        assert!(is_noisy_watch_path(Path::new("/repo/test-results/trace.zip")));
        assert!(is_noisy_watch_path(Path::new("/repo/data/app.db-wal")));
        assert!(is_noisy_watch_path(Path::new("/repo/logs/server.log")));
        assert!(!is_noisy_watch_path(Path::new("/repo/src/main.rs")));
        assert!(!is_noisy_watch_path(Path::new("/repo/apps/web/src/App.tsx")));
    }

    #[test]
    fn completed_redline_subagents_do_not_trigger_active_redline_alert() {
        assert!(is_active_redline(true, HealthLevel::Red));
        assert!(!is_active_redline(false, HealthLevel::Red));
        assert!(!is_active_redline(true, HealthLevel::Yellow));
        assert!(!is_active_redline(true, HealthLevel::Green));
        assert!(!is_active_redline(false, HealthLevel::Green));
    }

    #[test]
    fn stalled_subagent_requires_active_and_90s_silence() {
        assert!(!is_stalled_subagent(true, 89));
        assert!(is_stalled_subagent(true, 90));
        assert!(is_stalled_subagent(true, 300));
        assert!(!is_stalled_subagent(false, 600));
    }

    #[test]
    fn error_loop_subagent_catches_active_retry_loops_even_with_fresh_mtime() {
        assert!(!is_error_loop_subagent(true, 0));
        assert!(!is_error_loop_subagent(true, 1));
        assert!(is_error_loop_subagent(true, 2));
        assert!(is_error_loop_subagent(true, 6));
        assert!(!is_error_loop_subagent(false, 6));
    }

    #[test]
    fn singleflight_prewarm_coalesces_concurrent_waiters_and_clears_on_drop() {
        let ws = "/tmp/fake-singleflight-ws".to_string();
        let preset = "cargo_check".to_string();
        let revs = Arc::new(Mutex::new(HashMap::from([(ws.clone(), 7u64)])));
        let cache: Arc<Mutex<HashMap<(String, String), PrewarmedCheck>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let in_flight: InFlightPrewarm = Arc::new((Mutex::new(HashSet::new()), Condvar::new()));

        // Mark (ws, preset, 7) in-flight and finish asynchronously after 60ms
        let flight_key = (ws.clone(), preset.clone(), 7u64);
        in_flight.0.lock().unwrap().insert(flight_key.clone());
        let guard = InFlightPrewarmGuard {
            coord: in_flight.clone(),
            key: flight_key,
        };
        let cache_writer = cache.clone();
        let ws_writer = ws.clone();
        let preset_writer = preset.clone();
        std::thread::spawn(move || {
            let _guard = guard;
            std::thread::sleep(Duration::from_millis(60));
            cache_writer.lock().unwrap().insert(
                (ws_writer.clone(), preset_writer.clone()),
                PrewarmedCheck {
                    workspace: ws_writer,
                    preset: preset_writer,
                    workspace_rev: 7,
                    command_display: "cargo check".into(),
                    exit_code: 0,
                    duration_ms: 1450,
                    total_output_bytes: 42,
                    summary_lines: vec!["Finished `dev` profile".into()],
                    toc_hint: None,
                    truncated: false,
                    spill_handle: None,
                    completed_ts_ms: now_ms(),
                },
            );
        });

        // Two concurrent callers wait on the same in-flight prewarm and both receive the finished result
        let mut waiters = Vec::new();
        for _ in 0..2 {
            let r = revs.clone();
            let c = cache.clone();
            let f = in_flight.clone();
            let w = ws.clone();
            let p = preset.clone();
            waiters.push(std::thread::spawn(move || {
                lookup_prewarm_coalesced(&r, &c, &f, &w, &p, Duration::from_secs(3))
            }));
        }
        for handle in waiters {
            let hit = handle.join().unwrap().expect("expected coalesced prewarm hit");
            assert_eq!(hit.workspace_rev, 7);
            assert_eq!(hit.duration_ms, 1450);
        }
        assert!(in_flight.0.lock().unwrap().is_empty());

        // RAII guard also clears in-flight set and wakes waiters on early return / error
        let err_key = (ws.clone(), preset.clone(), 8u64);
        revs.lock().unwrap().insert(ws.clone(), 8);
        in_flight.0.lock().unwrap().insert(err_key.clone());
        let err_guard = InFlightPrewarmGuard {
            coord: in_flight.clone(),
            key: err_key,
        };
        std::thread::spawn(move || {
            let _g = err_guard;
            std::thread::sleep(Duration::from_millis(20));
            // Early return without inserting into cache
        });
        let t0 = Instant::now();
        let miss = lookup_prewarm_coalesced(&revs, &cache, &in_flight, &ws, &preset, Duration::from_secs(3));
        assert!(miss.is_none());
        assert!(t0.elapsed() < Duration::from_secs(1));
        assert!(in_flight.0.lock().unwrap().is_empty());
    }

    #[test]
    fn per_file_ast_cache_invalidation_preserves_siblings_and_supports_broad_fallback() {
        let tmp = std::env::temp_dir().join(format!(
            "agy-hyper-per-file-ast-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        let ws_a = tmp.join("ws_a");
        let ws_b = tmp.join("ws_b");
        fs::create_dir_all(ws_a.join("src")).unwrap();
        fs::create_dir_all(ws_b.join("src")).unwrap();
        fs::write(
            ws_a.join("src/mod_a.rs"),
            "pub fn compute_a(v: u32) -> u32 {\n    v + 1\n}\n",
        )
        .unwrap();
        fs::write(
            ws_a.join("src/mod_a_sib.rs"),
            "pub fn compute_sib(v: u32) -> u32 {\n    v + 3\n}\n",
        )
        .unwrap();
        fs::write(
            ws_b.join("src/mod_b.rs"),
            "pub fn compute_b(v: u32) -> u32 {\n    v + 9\n}\n",
        )
        .unwrap();

        let mut state = DaemonState::new();
        state.config.allow_outside_workspace = false;
        state.config.block_secret_files = true;
        let ws_a_str = ws_a.to_str().unwrap();
        let ws_b_str = ws_b.to_str().unwrap();

        let req_a = ContextPackRequest {
            query: Some("compute_a".into()),
            focus_paths: vec!["src/mod_a.rs".into()],
            symbols: vec!["compute_a".into()],
            include_outlines: true,
            include_git: false,
            max_bytes: 8200,
        };
        let req_sib = ContextPackRequest {
            query: Some("compute_sib".into()),
            focus_paths: vec!["src/mod_a_sib.rs".into()],
            symbols: vec!["compute_sib".into()],
            include_outlines: true,
            include_git: false,
            max_bytes: 8200,
        };
        let req_b = ContextPackRequest {
            query: Some("compute_b".into()),
            focus_paths: vec!["src/mod_b.rs".into()],
            symbols: vec!["compute_b".into()],
            include_outlines: true,
            include_git: false,
            max_bytes: 8200,
        };

        // Populate AST cache for mod_a, mod_a_sib, and ws_b/mod_b.
        let (_, hit_a1) = state.pack_context(ws_a_str, &req_a).unwrap();
        let (_, hit_s1) = state.pack_context(ws_a_str, &req_sib).unwrap();
        let (_, hit_b1) = state.pack_context(ws_b_str, &req_b).unwrap();
        assert!(!hit_a1 && !hit_s1 && !hit_b1);
        let asts_before = state.cache_entry_counts().1;
        assert!(asts_before >= 3);
        let status = state.engine_status();
        assert_eq!(status.pack_cache_hits, 0);
        assert_eq!(status.pack_cache_misses, 0);

        // 1. Per-file invalidation removes ONLY src/mod_a.rs, keeping src/mod_a_sib.rs and ws_b cached.
        fs::write(
            ws_a.join("src/mod_a.rs"),
            "pub fn compute_a(v: u32) -> u32 {\n    v + 2\n}\n",
        )
        .unwrap();
        state.notify_write_paths(ws_a_str, &["src/mod_a.rs".into()]);
        assert_eq!(
            state.cache_entry_counts().1,
            asts_before - 1,
            "per-file write must evict only the modified file from ast_cache"
        );

        let hits_before_sib = state.ast_cache.hits;
        let _ = state.pack_context(ws_a_str, &req_sib).unwrap();
        assert!(
            state.ast_cache.hits > hits_before_sib,
            "unmodified sibling src/mod_a_sib.rs must remain cached in ast_cache"
        );
        let (pack_a2, _) = state.pack_context(ws_a_str, &req_a).unwrap();
        assert!(pack_a2.compact_markdown.contains("v + 2"));

        // 2. Per-file wal_capture event removes only the listed path.
        let asts_before_wal = state.cache_entry_counts().1;
        state.record_event_with_paths(
            "wal_capture".into(),
            Some(ws_a_str.to_string()),
            vec!["src/mod_a.rs".into()],
            1,
            0,
            0,
            "captured edit_file".into(),
            false,
        );
        assert_eq!(state.cache_entry_counts().1, asts_before_wal - 1);

        // 3. Rollback event invalidates only restored_files, preserving siblings.
        let _ = state.pack_context(ws_a_str, &req_a).unwrap();
        let asts_before_rb = state.cache_entry_counts().1;
        state.record_rollback(
            "tx_test_1",
            &RollbackResult {
                tx_id: "tx_test_1".into(),
                workspace_root: ws_a_str.to_string(),
                restored_files: vec!["src/mod_a.rs".into()],
                removed_created_files: vec![],
                skipped_or_conflicts: vec![],
            },
        );
        assert_eq!(state.cache_entry_counts().1, asts_before_rb - 1);

        // 4. Broad directory invalidation (empty paths) clears the workspace's ast_cache entries while keeping ws_b.
        let _ = state.pack_context(ws_a_str, &req_a).unwrap();
        state.notify_write(ws_a_str);
        assert_eq!(state.cache_entry_counts().1, 1);

        // Workspace-less rollback clears all remaining entries.
        state.record_rollback(
            "tx_test_2",
            &RollbackResult {
                tx_id: "tx_test_2".into(),
                workspace_root: String::new(),
                restored_files: vec![],
                removed_created_files: vec![],
                skipped_or_conflicts: vec![],
            },
        );
        assert_eq!(state.cache_entry_counts().1, 0);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn watch_workspace_rejects_temp_and_missing_dirs_prunes_and_evicts_true_lru() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "agy-hyper-watch-lru-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp_dir);
        fs::create_dir_all(&tmp_dir).unwrap();
        let mut state = DaemonState::new();

        // 1. Rejects temp directories, non-existent directories, root `/`, and `$HOME`.
        assert_eq!(state.watch_workspace(tmp_dir.to_str().unwrap()), 0);
        assert_eq!(state.watch_workspace("/tmp"), 0);
        assert_eq!(state.watch_workspace("/nonexistent-agy-hyper-dir-xyz"), 0);
        assert_eq!(state.bump_workspace_rev(tmp_dir.to_str().unwrap()), 0);
        assert_eq!(state.bump_workspace_rev("/nonexistent-agy-hyper-dir-xyz"), 0);
        #[cfg(unix)]
        assert_eq!(state.watch_workspace("/"), 0);
        if let Some(home) = dirs::home_dir() {
            assert_eq!(state.watch_workspace(&home.display().to_string()), 0);
        }
        assert!(state.watchers.is_empty());
        assert!(state.workspace_revs.lock().unwrap().is_empty());

        // 2. True LRU eviction at MAX_WATCHED_WORKSPACES = 8 (touching #0 before #8 keeps #0 and evicts #1).
        let mut dirs_vec = Vec::new();
        for i in 0..9 {
            let d = tmp_dir.join(format!("ws_{}", i));
            fs::create_dir_all(&d).unwrap();
            dirs_vec.push(d);
        }
        for d in &dirs_vec[..8] {
            let rev = state.watch_workspace_with_temp_policy(d.to_str().unwrap(), true);
            assert_eq!(rev, 1);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(state.watchers.len(), MAX_WATCHED_WORKSPACES);
        // Touch ws_0 so ws_1 becomes least-recently-used.
        std::thread::sleep(Duration::from_millis(2));
        let _ = state.watch_workspace_with_temp_policy(dirs_vec[0].to_str().unwrap(), true);
        std::thread::sleep(Duration::from_millis(2));
        // Insert ws_8 -> must evict ws_1, keeping ws_0.
        let _ = state.watch_workspace_with_temp_policy(dirs_vec[8].to_str().unwrap(), true);
        assert_eq!(state.watchers.len(), MAX_WATCHED_WORKSPACES);

        let canon_0 = canonical_or_raw(&dirs_vec[0]).display().to_string();
        let canon_1 = canonical_or_raw(&dirs_vec[1]).display().to_string();
        let canon_8 = canonical_or_raw(&dirs_vec[8]).display().to_string();
        assert!(state.watchers.contains_key(&canon_0), "recently accessed ws_0 must stay");
        assert!(!state.watchers.contains_key(&canon_1), "LRU ws_1 must be evicted");
        assert!(state.watchers.contains_key(&canon_8), "new ws_8 must be present");

        // 3. Deleting a directory prunes it from workspace_revs and watchers cleanly.
        fs::remove_dir_all(&dirs_vec[0]).unwrap();
        state.prune_and_cap_workspace_revs_with_temp_policy(true);
        assert!(!state.watchers.contains_key(&canon_0));
        assert!(!state.workspace_revs.lock().unwrap().contains_key(&canon_0));

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn evaluates_live_quota_alerts_and_deserializes_legacy_cockpit_snapshot() {
        use hyper_core::bench::{ModelSwitchEvent, SessionSplitStats};

        let pulse = TranscriptPulse {
            conversation_id: "conv-bleed-1".into(),
            model: Some("gemini-4-neon-xhigh".into()),
            zero_cache_streak: 3,
            zero_cache_input_tokens: 95_000,
            four_x_agent_risk: true,
            four_x_agent_evidence: Some("custom agent flag `--agent reviewer`".into()),
            quota_remaining_pct: Some(15.0),
            banked_reset_ready: true,
            ..Default::default()
        };
        let bench = SessionBenchmark {
            split_stats: SessionSplitStats {
                primary_model: Some("gemini-4-neon-xhigh".into()),
                model_switches: vec![ModelSwitchEvent {
                    step_index: 4,
                    from_model: "gemini-4-neon".into(),
                    to_model: "gemini-4-carbon".into(),
                    from_raw_model: "gemini-4-neon-xhigh".into(),
                    to_raw_model: "gemini-4-carbon-medium".into(),
                    same_family: false,
                    is_orchestrator_transition: false,
                    prev_cache_hit_ratio: 0.94,
                    post_cache_hit_ratio: 0.04,
                    cache_drop_ratio: 0.90,
                    uncached_input_tokens: 80_000,
                    prompt_tokens: 84_000,
                }],
                ..Default::default()
            },
            ..Default::default()
        };

        // Fallback to transcript quota_remaining_pct when no fresh live CLI reading exists.
        let (alerts, orch_active) = evaluate_live_quota_alerts(Some(&pulse), Some(&bench), None, None);
        assert!(!orch_active);
        let codes: Vec<&str> = alerts.iter().map(|a| a.code.as_str()).collect();
        assert!(codes.contains(&"zero_cache_streak"));
        assert!(codes.contains(&"four_x_agent_risk"));
        assert!(codes.contains(&"split_cache_drop"));
        assert!(codes.contains(&"banked_reset_ready"));
        assert_eq!(alerts[0].severity, "critical");

        // Exhausted Claude/GPT bucket (0%) + stale transcript 6% MUST NOT trigger Low quota on active Gemini (95%) session!
        let mut stale_pulse = pulse.clone();
        stale_pulse.quota_remaining_pct = Some(6.0);
        let live_quota = LiveQuotaSnapshot {
            remaining_pct: Some(0.0),
            family_remaining_pct: HashMap::from([
                ("gemini".to_string(), 95.0),
                ("claude-gpt".to_string(), 0.0),
            ]),
        };
        let (gem_alerts, _) =
            evaluate_live_quota_alerts(Some(&stale_pulse), Some(&bench), None, Some(&live_quota));
        assert!(
            !gem_alerts.iter().any(|a| a.code == "banked_reset_ready"),
            "active Gemini 95% must override stale 6% and exhausted Claude/GPT 0%"
        );

        // Active Claude session with 0% claude-gpt bucket DOES trigger Low quota.
        let mut claude_pulse = stale_pulse.clone();
        claude_pulse.model = Some("claude-sonnet-4".into());
        let (claude_alerts, _) =
            evaluate_live_quota_alerts(Some(&claude_pulse), None, None, Some(&live_quota));
        let low_q = claude_alerts
            .iter()
            .find(|a| a.code == "banked_reset_ready")
            .expect("active Claude 0% must trigger banked_reset_ready");
        assert_eq!(low_q.metric_value, Some(0.0));

        // Freshly reset overall live quota (95%) clears stale transcript 6% alert.
        let reset_quota = LiveQuotaSnapshot {
            remaining_pct: Some(95.0),
            family_remaining_pct: HashMap::new(),
        };
        let (reset_alerts, _) =
            evaluate_live_quota_alerts(Some(&stale_pulse), None, None, Some(&reset_quota));
        assert!(!reset_alerts.iter().any(|a| a.code == "banked_reset_ready"));

        // DaemonState live quota storage preserves family map across StatuslinePulse updates.
        let ds = DaemonState::new();
        ds.record_live_quota(
            Some(0.0),
            HashMap::from([
                ("gemini".to_string(), 95.0),
                ("claude-gpt".to_string(), 0.0),
            ]),
        );
        ds.record_reported_quota(0.0);
        let stored = ds.recent_live_quota().unwrap();
        assert_eq!(stored.family_remaining_pct.get("gemini"), Some(&95.0));

        // Orchestrator session emits info `orchestrator_active` and no false-positive `split_cache_drop`.
        let orch_pulse = TranscriptPulse {
            conversation_id: "conv-orch-1".into(),
            model: Some("gemini-pro-orchestrator-argon".into()),
            orchestrator_active: true,
            orchestrator_evidence: Some("orchestrator model gemini-pro-orchestrator-argon".into()),
            ..Default::default()
        };
        let orch_bench = SessionBenchmark {
            split_stats: SessionSplitStats {
                primary_model: Some("gemini-pro-orchestrator-argon".into()),
                orchestrator_active: true,
                orchestrator_transition_count: 2,
                model_switches: vec![ModelSwitchEvent {
                    step_index: 3,
                    from_model: "gemini-pro-orchestrator-argon".into(),
                    to_model: "gemini-4-hydrogen".into(),
                    from_raw_model: "gemini-pro-orchestrator-argon".into(),
                    to_raw_model: "gemini-4-hydrogen-low".into(),
                    same_family: false,
                    is_orchestrator_transition: true,
                    prev_cache_hit_ratio: 0.92,
                    post_cache_hit_ratio: 0.10,
                    cache_drop_ratio: 0.82,
                    uncached_input_tokens: 60_000,
                    prompt_tokens: 65_000,
                }],
                ..Default::default()
            },
            ..Default::default()
        };
        let orch_live = LiveQuotaSnapshot {
            remaining_pct: Some(18.0),
            family_remaining_pct: HashMap::new(),
        };
        let (orch_alerts, is_orch) =
            evaluate_live_quota_alerts(Some(&orch_pulse), Some(&orch_bench), None, Some(&orch_live));
        assert!(is_orch);
        assert!(orch_alerts.iter().any(|a| a.code == "orchestrator_active" && a.severity == "info"));
        assert!(orch_alerts.iter().any(|a| a.code == "banked_reset_ready" && a.severity == "info"));
        assert!(!orch_alerts.iter().any(|a| a.code == "split_cache_drop"));

        // Backwards compatibility: legacy CockpitSnapshot JSON without new v0.6.1 fields deserializes cleanly.
        let legacy_snap = serde_json::json!({
            "engine": EngineStatus {
                pid: 1,
                version: "0.6.0".into(),
                uptime_secs: 10,
                rss_mb: 12.0,
                active_workspaces: vec![],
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
            },
            "config": HyperConfig::default(),
            "pulse": null,
            "benchmark": null,
            "recent_sessions": [],
            "transactions": [],
            "recent_events": []
        });
        let parsed: CockpitSnapshot = serde_json::from_value(legacy_snap).unwrap();
        assert!(parsed.quota_alerts.is_empty());
        assert!(!parsed.orchestrator_active);
        assert!(parsed.radar_summary.is_none());
    }
