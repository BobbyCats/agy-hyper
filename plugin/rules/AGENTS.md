# AGY Hyper — Native Rust MCP Contract

Use `agy-hyper_core` via `call_mcp_tool(ServerName="agy-hyper_core", ToolName="...", Arguments={...})` with explicit absolute `workspace` paths. In `Observe`/`Safe` modes, built-in `edit_file` stays active for native inline diffs while passive WAL capture runs automatically; inspect telemetry or undo WAL edits at `[Open Hyper Deck](sidecar://agy-hyper/hyper_deck/)`.

- `hyper_pack`: `{ workspace?, query?, symbols?: string[], focus_paths?: string[], include_outlines?: true, include_git?: true, max_bytes?: 8200 }`
- `hyper_search`: `{ workspace?, queries?: [{ pattern, path?, glob?, fixed_strings?, case_sensitive?, max_matches? }], glob?, path?, include_git?: false }`
- `hyper_edit`: `{ workspace?, edits: [{ path, old_text?, new_text?, symbol?, create_content?, expected_etag?, replace_all? }] }`
- `hyper_check`: `{ workspace?, list_presets?: false, preset?, argv?: string[], timeout_secs?: 60, idle_timeout_secs?, fail_fast?, cwd? }`
- `hyper_tx`: `{ action: "list"|"rollback"|"drill", tx_id?, force?, handle_id?, offset_lines?, limit_lines?, grep?, limit? }`
- For parallel `/swarm` or `run_workflow` writers, pass `workspace="share"` (or `"branch"`) instead of `"inherit"` to prevent file write races.
