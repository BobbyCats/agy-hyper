(() => {
  const root = (window.HyperDeck = window.HyperDeck || {});
  const {
    $,
    copyTextReliable,
    escapeHtml,
    fmtCurrency,
    fmtRelTime,
    fmtSec,
    fmtTokens,
    setCustomSelectOptions,
    setCustomSelectValue,
    setTip,
    showToast,
    t,
  } = root.api;
  const { renderFullContextChart, renderHeroChart, renderWaterfallChart } = root.charts;
  const { renderSessionUsageRibbon, renderUsageReport, renderAuditPanel, renderUpdateRadar, renderQuotaAlerts } = root.renderBurn;
  const { renderBurnPetControls, renderSessionsView, renderLiveRadar, renderRadarGlyph } = root.renderRadar;

  function fmtIdleShort(secs) {
    const s = Math.max(0, Math.round(secs || 0));
    if (s >= 60) return `${Math.floor(s / 60)}m${String(s % 60).padStart(2, '0')}s`;
    return `${s}s`;
  }

  function fmtBytesShort(bytes) {
    const b = Math.max(0, Number(bytes) || 0);
    if (b >= 1024 * 1024) return `${(b / (1024 * 1024)).toFixed(1)}MB`;
    if (b >= 1024) return `${(b / 1024).toFixed(0)}KB`;
    return `${b}B`;
  }

  function renderWarmthMeter(snap) {
    if (!snap) return;
    const p = snap.pulse;
    const warmWin = (p?.effective_cache_ttl_secs >= 30 ? p.effective_cache_ttl_secs : 0)
      || snap.config?.cache_warm_window_secs
      || 240;
    const ttlSource = p?.cache_ttl_source || 'default';
    const coolThreshold = Math.max(15, Math.floor(warmWin * 0.5));
    let remaining = warmWin;
    if (p?.last_planner_epoch_ms) {
      const elapsed = Math.max(0, Math.floor((Date.now() - p.last_planner_epoch_ms) / 1000));
      remaining = Math.max(0, warmWin - elapsed);
    } else if (p) {
      remaining = p.cache_warm_remaining_secs ?? 0;
    }

    const pct = Math.max(0, Math.min(100, Math.round((remaining / warmWin) * 100)));
    const state = remaining === 0 ? 'err' : remaining <= coolThreshold ? 'warn' : 'ok';
    const stateLabel = remaining === 0 ? t('pulse.cold') : remaining <= coolThreshold ? t('pulse.cooling') : t('pulse.warm');
    const hintTxt = remaining === 0
      ? t('pulse.hint_cold', { secs: warmWin })
      : remaining <= coolThreshold
        ? t('pulse.hint_cooling')
        : t('pulse.hint_warm');

    $('warmth-clock').textContent = remaining === 0 ? `0s / ${warmWin}s` : `${remaining}s / ${warmWin}s`;
    const pill = $('warmth-state-pill');
    pill.className = `status-pill ${state}`;
    pill.textContent = stateLabel;

    const srcEl = $('warmth-ttl-source');
    if (srcEl) {
      const isEmp = ttlSource === 'empirical';
      srcEl.textContent = isEmp
        ? t('pulse.ttl_empirical', { secs: warmWin })
        : t('pulse.ttl_default', { secs: warmWin });
      const matchingEst = (snap.model_ttl_estimates || []).find(
        (e) => e.source === 'empirical' && e.effective_ttl_secs === warmWin
      );
      setTip(
        srcEl,
        isEmp
          ? t('pulse.ttl_tooltip_empirical', {
              secs: warmWin,
              samples: matchingEst?.total_samples || '20+',
              model: matchingEst?.model_family || p?.model || 'model',
            })
          : t('pulse.ttl_tooltip_default', { secs: warmWin })
      );
      srcEl.classList.remove('hidden');
    }

    const fill = $('warmth-fill');
    fill.className = `meter-fill ${state}`;
    fill.style.width = `${remaining === 0 ? 4 : pct}%`;
    const meter = $('warmth-meter');
    meter.setAttribute('aria-valuemax', String(warmWin));
    meter.setAttribute('aria-valuenow', String(remaining));
    $('cache-hint').textContent = hintTxt;
  }

  function renderContextXray(bench) {
    const box = $('ctx-xray');
    if (!box) return;
    const bd = bench?.context_breakdown;
    const cats = (bd?.categories || []).filter((c) => (c.bytes || 0) > 0);
    if (!cats.length || !bd?.total_bytes) {
      box.classList.add('hidden');
      return;
    }
    box.classList.remove('hidden');

    const colorMap = {
      file_reads: '#38bdf8',
      command_outputs: '#f59e0b',
      hyper_tools: '#10b981',
      other_tools: '#a855f7',
      thinking_text: '#6366f1',
      user_system: '#64748b',
    };

    const pills = [];
    if (bench.pre_edit_delta_tokens !== null && bench.pre_edit_delta_tokens !== undefined) {
      const dCls = bench.pre_edit_delta_tokens >= 120000 ? 'status-pill err' : bench.pre_edit_delta_tokens >= 70000 ? 'status-pill warn' : 'mono-tag';
      const tip = bench.first_edit_context_tokens > 0
        ? t('context_pro.xray_first_edit', { ctx: `${(bench.first_edit_context_tokens / 1000).toFixed(0)}k` })
        : '';
      pills.push(
        `<span class="${dCls}"${tip ? ` data-tip="${escapeHtml(tip)}"` : ''}>${escapeHtml(
          t('context_pro.xray_pre_edit_delta', { delta: fmtTokens(bench.pre_edit_delta_tokens) })
        )}</span>`
      );
    } else if (bench.first_edit_context_tokens > 0) {
      const feK = `${(bench.first_edit_context_tokens / 1000).toFixed(0)}k`;
      const cls = bench.first_edit_context_tokens >= 180000 ? 'status-pill warn' : 'mono-tag';
      pills.push(`<span class="${cls}">${escapeHtml(t('context_pro.xray_first_edit', { ctx: feK }))}</span>`);
    }
    if ((bench.blanket_read_turns || 0) > 0) {
      pills.push(
        `<span class="status-pill warn">${escapeHtml(t('context_pro.xray_blanket_reads', { count: bench.blanket_read_turns, max: bench.max_parallel_reads || 4 }))}</span>`
      );
    }
    if ((bd.media_items || 0) > 0) {
      pills.push(`<span class="mono-tag">${escapeHtml(t('context_pro.xray_media', { count: bd.media_items }))}</span>`);
    }
    $('ctx-xray-pills').innerHTML = pills.join('');

    $('ctx-xray-bar').innerHTML = cats
      .map((c) => {
        const col = colorMap[c.key] || '#94a3b8';
        const lbl = t(`context_pro.cat_${c.key}`, { defaultValue: c.key });
        const tip = `${lbl}: ${c.share_pct}% (${fmtBytesShort(c.bytes)})`;
        return `<span class="xray-seg" style="width:${Math.max(1.5, c.share_pct)}%;background:${col}" data-tip="${escapeHtml(tip)}"></span>`;
      })
      .join('');

    const sorted = [...cats].sort((a, b) => (b.bytes || 0) - (a.bytes || 0));
    $('ctx-xray-legend').innerHTML = sorted
      .map((c) => {
        const col = colorMap[c.key] || '#94a3b8';
        const lbl = t(`context_pro.cat_${c.key}`, { defaultValue: c.key });
        return `
          <div class="xray-item">
            <span class="xray-item-lbl"><i class="xray-swatch" style="background:${col}"></i>${escapeHtml(lbl)}</span>
            <span class="xray-item-val">${c.share_pct}% · ${fmtBytesShort(c.bytes)}</span>
          </div>`;
      })
      .join('');
  }

  function renderContextSplit(bench, tree) {
    const box = $('ctx-split-block');
    if (!box) return;
    const ss = bench?.split_stats || null;
    const tsc = tree?.split_cache || null;
    const switches = ss?.model_switches || [];
    const hasSwitches = (ss?.model_switch_count || 0) > 0 || switches.length > 0;
    const hasHandoffs = (tsc?.subagent_handoffs || 0) > 0;
    if (!hasSwitches && !hasHandoffs) {
      box.classList.add('hidden');
      return;
    }
    box.classList.remove('hidden');

    const switchDropPct = Math.round((ss?.avg_switch_cache_drop || 0) * 100);
    const treeDropPct = Math.round(tsc?.cache_drop_pct || 0);
    const dropPct = Math.max(switchDropPct, treeDropPct);
    const uncachedTok = Math.max(
      Number(ss?.switch_uncached_input_tokens || 0),
      Number(tsc?.uncached_penalty_tokens || 0)
    );
    const pills = [];
    if (dropPct > 0) {
      const cls = dropPct >= 35 ? 'err' : dropPct >= 15 ? 'warn' : 'ok';
      pills.push(`<span class="status-pill ${cls}">${escapeHtml(t('context_pro.split_drop_pill', { pct: dropPct }))}</span>`);
    }
    if (uncachedTok > 0) {
      pills.push(`<span class="mono-tag">${escapeHtml(t('context_pro.split_uncached_pill', { tokens: fmtTokens(uncachedTok) }))}</span>`);
    }
    $('ctx-split-pills').innerHTML = pills.join('');

    const rows = [];
    if (hasHandoffs) {
      const orch = Math.round((tsc.orchestrator_cache_hit_ratio || 0) * 100);
      const exec = Math.round((tsc.executor_cache_hit_ratio || 0) * 100);
      const cold = Math.round((tsc.executor_cold_start_hit_ratio || 0) * 100);
      const label = t('context_pro.split_orch_exec_row', { count: tsc.subagent_handoffs });
      const val = t('context_pro.split_orch_exec_val', { orch, exec, cold });
      rows.push(`
        <div class="split-trans-row">
          <span class="split-trans-main">
            <span class="split-trans-kind subagent">${escapeHtml(t('usage.split_kind_subagent'))}</span>
            <span class="split-trans-route" data-tip="${escapeHtml(label)}">${escapeHtml(label)}</span>
          </span>
          <span class="split-trans-meta">${escapeHtml(val)}</span>
        </div>`);
    }
    for (const sw of [...switches].slice(-3).reverse()) {
      const pre = Math.round((sw.prev_cache_hit_ratio || 0) * 100);
      const post = Math.round((sw.post_cache_hit_ratio || 0) * 100);
      const swDrop = Math.round((sw.cache_drop_ratio || 0) * 100);
      const dCls = swDrop >= 35 ? 'err' : swDrop >= 15 ? 'warn' : 'ok';
      const route = t('context_pro.split_step_label', {
        step: sw.step_index ?? 0,
        from: sw.from_model || '?',
        to: sw.to_model || '?',
      });
      const uncached = fmtTokens(sw.uncached_input_tokens || 0);
      rows.push(`
        <div class="split-trans-row">
          <span class="split-trans-main">
            <span class="split-trans-kind switch">${escapeHtml(t('usage.split_kind_switch'))}</span>
            <span class="split-trans-route" data-tip="${escapeHtml(route)}">${escapeHtml(route)}</span>
          </span>
          <span class="split-trans-meta">${pre}%→${post}% <strong class="${dCls}">(-${swDrop}pp)</strong> · ${escapeHtml(uncached)}</span>
        </div>`);
    }
    $('ctx-split-list').innerHTML = rows.join('');
  }

  function renderToolsBars(eng) {
    const container = $('tools-bars');
    const entries = Object.entries(eng?.tool_counts || {})
      .filter(([, v]) => v > 0)
      .sort((a, b) => b[1] - a[1]);

    if (!entries.length) {
      container.innerHTML = `<div class="empty-state">${escapeHtml(t('engine.tools_empty'))}</div>`;
      return;
    }

    const total = entries.reduce((acc, [, v]) => acc + v, 0) || 1;
    const maxVal = entries[0][1] || 1;
    container.innerHTML = entries
      .map(([name, count]) => {
        const widthPct = Math.max(4, Math.round((count / maxVal) * 100));
        const sharePct = Math.round((count / total) * 100);
        return `
          <div class="prop-row">
            <div class="prop-fill" style="width:${widthPct}%"></div>
            <span class="prop-label">${escapeHtml(name)}</span>
            <span class="prop-count">${count} <span style="opacity:.6">(${sharePct}%)</span></span>
          </div>`;
      })
      .join('');
  }

  function txFileDisplay(entry) {
    if (typeof entry === 'string') return entry;
    return entry?.rel_path || entry?.abs_path || '';
  }

  function renderDiffHtml(diffState) {
    if (!diffState) return '';
    if (diffState.loading) {
      return `<div class="tx-diff-drawer"><div class="empty-state">${escapeHtml(t('shield.diff_loading'))}</div></div>`;
    }
    if (diffState.error) {
      return `<div class="tx-diff-drawer"><div class="empty-state">${escapeHtml(diffState.error)}</div></div>`;
    }
    const files = diffState.data?.files || [];
    if (!files.length) {
      return `<div class="tx-diff-drawer"><div class="empty-state">${escapeHtml(t('shield.diff_empty'))}</div></div>`;
    }
    const blocks = files
      .map((f) => {
        const delta = `<span class="tx-delta"><span class="tx-delta-add">+${f.lines_added || 0}</span><span class="tx-delta-del">-${f.lines_removed || 0}</span></span>`;
        if (f.unavailable_reason) {
          return `<div class="diff-file"><div class="diff-file-head"><span>${escapeHtml(f.rel_path)}</span>${delta}</div><div class="empty-state">${escapeHtml(f.unavailable_reason)}</div></div>`;
        }
        const raw = f.unified_diff || '';
        const linesHtml = raw
          ? raw
              .split('\n')
              .map((line) => {
                let cls = 'diff-line-ctx';
                if (line.startsWith('@@')) cls = 'diff-line-hunk';
                else if (line.startsWith('+') && !line.startsWith('+++')) cls = 'diff-line-add';
                else if (line.startsWith('-') && !line.startsWith('---')) cls = 'diff-line-del';
                return `<span class="diff-line ${cls}">${escapeHtml(line)}</span>`;
              })
              .join('')
          : `<span class="diff-line diff-line-ctx">${escapeHtml(t('shield.diff_empty'))}</span>`;
        return `<div class="diff-file"><div class="diff-file-head"><span>${escapeHtml(f.rel_path)}</span>${delta}</div><pre class="diff-pre">${linesHtml}</pre></div>`;
      })
      .join('');
    return `<div class="tx-diff-drawer">${blocks}</div>`;
  }

  function renderTxList(container, txs, onRollback, onToggleDiff, openDiffs, rollbackChecks) {
    if (!txs?.length) {
      container.innerHTML = `<div class="empty-state">${escapeHtml(t('shield.empty_tx'))}</div>`;
      return;
    }
    container.innerHTML = txs
      .map((tx) => {
        const rawPaths = (tx.files || []).map(txFileDisplay).filter(Boolean);
        const files = rawPaths.map((p) => p.split(/[\\/]/).pop()).join(', ');
        const added = (tx.files || []).reduce((acc, f) => acc + (Number(f?.lines_added) || 0), 0);
        const removed = (tx.files || []).reduce((acc, f) => acc + (Number(f?.lines_removed) || 0), 0);
        const deltaHtml =
          added > 0 || removed > 0
            ? `<span class="tx-delta"><span class="tx-delta-add">+${added}</span><span class="tx-delta-del">-${removed}</span></span>`
            : '';
        const diffState = openDiffs[tx.tx_id];
        const diffBtn = `<button type="button" class="btn-diff ${diffState ? 'active' : ''}" data-diff="${escapeHtml(tx.tx_id)}">${escapeHtml(
          diffState ? t('shield.diff_hide') : t('shield.diff_btn')
        )}</button>`;
        const check = rollbackChecks.get(tx.tx_id);
        const undoBtn = tx.rolled_back
          ? `<span class="mono-tag">${escapeHtml(t('shield.undone'))}</span>`
          : `<button type="button" class="btn-undo" data-undo="${escapeHtml(tx.tx_id)}" ${check ? 'disabled' : ''}>${escapeHtml(t(check?.pending ? 'deck.rewind_checking' : 'shield.undo_btn'))}</button>`;
        const drift = check?.requires_force ? `
          <div class="tx-preflight inline-alert warn">
            <strong>${escapeHtml(t('deck.rewind_drift', { count: check.drift_count }))}</strong>
            <ul>${(check.files || []).filter((file) => file.drifted).map((file) => `<li>${escapeHtml(file.path)}</li>`).join('')}</ul>
            <button type="button" class="btn-undo" data-undo="${escapeHtml(tx.tx_id)}" data-action="force">${escapeHtml(t('deck.rewind_force'))}</button>
            <button type="button" class="btn-ghost" data-undo="${escapeHtml(tx.tx_id)}" data-action="cancel">${escapeHtml(t('deck.cancel'))}</button>
          </div>` : '';
        const tsMs = tx.timestamp_ms || tx.created_at_ms || 0;
        const srcTag = tx.source ? ` · ${tx.source}` : '';
        const meta = `${tx.tx_id} · ${fmtRelTime(tsMs)} · ${rawPaths.length}f${srcTag}`;
        return `
          <div class="tx-card">
            <div class="tx-item">
              <div class="tx-main">
                <span class="tx-files" data-tip="${escapeHtml(rawPaths.join('\n'))}">${escapeHtml(files || tx.tx_id)}${deltaHtml}</span>
                <span class="tx-meta">${escapeHtml(meta)}</span>
              </div>
              <div class="tx-actions">${diffBtn}${undoBtn}</div>
            </div>
            ${drift}
            ${renderDiffHtml(diffState)}
          </div>`;
      })
      .join('');

    container.querySelectorAll('[data-undo]').forEach((b) => {
      b.addEventListener('click', () => onRollback(b.dataset.undo, b.dataset.action));
    });
    if (onToggleDiff) {
      container.querySelectorAll('.btn-diff[data-diff]').forEach((b) => {
        b.addEventListener('click', () => onToggleDiff(b.dataset.diff));
      });
    }
  }

  function renderSessionSelect(sessions, tree, selectedConvId, activeConvId) {
    const currentVal = selectedConvId || activeConvId || '';
    const treeSubs = tree?.subagents || [];
    const rootId = tree?.root_conversation_id || '';
    const seen = new Set();
    const items = [{ value: '', label: t('app.session_latest') }];

    const pushSubOption = (sub) => {
      if (seen.has(sub.conversation_id)) return;
      seen.add(sub.conversation_id);
      const role = sub.agent_name || 'sub';
      const rawTitle = (sub.title || sub.conversation_id.slice(0, 8)).trim();
      const shortName = rawTitle.length > 26 ? `${rawTitle.slice(0, 25).trimEnd()}…` : rawTitle;
      const ctx = sub.total_tokens > 0 ? `${(sub.total_tokens / 1000).toFixed(0)}k` : '—';
      items.push({
        value: sub.conversation_id,
        label: `↳ [${role}] ${shortName} · ${ctx}`,
      });
    };

    for (const s of sessions || []) {
      seen.add(s.conversation_id);
      const rawTitle = (s.title || s.preview || s.conversation_id.slice(0, 8)).trim();
      const ws = (s.workspace || '').trim();
      const combined = ws && !rawTitle.toLowerCase().includes(ws.toLowerCase()) ? `${ws} · ${rawTitle}` : rawTitle;
      const shortName = combined.length > 36 ? `${combined.slice(0, 35).trimEnd()}…` : combined;
      const subTag = s.subagent_count > 0 ? ` · ${t('subagents.sub_badge', { count: s.subagent_count })}` : '';
      const age = s.mtime_ms ? fmtRelTime(s.mtime_ms) : '';
      const label = age ? `${shortName}${subTag} · ${age}` : `${shortName}${subTag}`;
      items.push({ value: s.conversation_id, label });

      if (s.conversation_id === rootId && treeSubs.length) {
        for (const sub of treeSubs) pushSubOption(sub);
      }
    }

    if (treeSubs.length) {
      for (const sub of treeSubs) pushSubOption(sub);
    }

    setCustomSelectOptions('session-select', items, currentVal);
  }

  function renderSubagentStrip(tree, activeConvId, onSelectSession, collisions, completedOpen) {
    const strip = $('subagent-strip');
    if (!strip) return;
    if (!tree || !tree.subagents?.length) {
      strip.classList.add('hidden');
      return;
    }
    strip.classList.remove('hidden');

    $('subagent-heading').textContent = t('subagents.heading', { count: tree.subagent_count });
    const wfPill = $('subagent-wf-pill');
    if (wfPill) {
      if ((tree.workflow_node_count || 0) > 0) {
        wfPill.textContent = t('subagents.workflow_badge', { count: tree.workflow_node_count });
        wfPill.classList.remove('hidden');
      } else {
        wfPill.classList.add('hidden');
      }
    }
    const colPill = $('subagent-collision-pill');
    if (colPill) {
      const topCol = (collisions || [])[0];
      if (topCol) {
        const isRace = topCol.kind === 'same_file_race';
        colPill.className = `status-pill ${isRace ? 'err' : 'warn'}`;
        colPill.textContent = isRace
          ? t('subagents.collision_race_badge', { count: (topCol.rel_paths || []).length || 1 })
          : t('subagents.collision_shared_badge', { count: topCol.writer_count || 2 });
        setTip(
          colPill,
          t('subagents.collision_tip', {
            writers: topCol.writer_count || 2,
            files: (topCol.rel_paths || []).join(', ') || 'workspace',
          })
        );
        colPill.classList.remove('hidden');
      } else {
        colPill.classList.add('hidden');
      }
    }
    const actPill = $('subagent-active-pill');
    if (tree.active_subagents > 0) {
      actPill.textContent = t('subagents.active_badge', { count: tree.active_subagents });
      actPill.classList.remove('hidden');
    } else {
      actPill.classList.add('hidden');
    }

    const loopCount = tree.error_loop_subagents || (tree.subagents || []).filter((s) => s.error_loop).length;
    const loopPill = $('subagent-loop-pill');
    if (loopPill) {
      if (loopCount > 0) {
        loopPill.textContent = t('subagents.error_loop_badge', { count: loopCount });
        loopPill.classList.remove('hidden');
      } else {
        loopPill.classList.add('hidden');
      }
    }

    const stalledCount = tree.stalled_subagents || (tree.subagents || []).filter((s) => s.stalled).length;
    const stalledPill = $('subagent-stalled-pill');
    if (stalledPill) {
      if (stalledCount > 0) {
        stalledPill.textContent = t('subagents.stalled_badge', { count: stalledCount });
        stalledPill.classList.remove('hidden');
      } else {
        stalledPill.classList.add('hidden');
      }
    }

    const liveRedlines = (tree.subagents || []).filter((s) => s.active && s.health === 'red' && !s.error_loop).length;
    const redPill = $('subagent-red-pill');
    if (liveRedlines > 0) {
      redPill.textContent = t('subagents.redline_badge', { count: liveRedlines });
      redPill.classList.remove('hidden');
    } else {
      redPill.classList.add('hidden');
    }

    const splitPill = $('subagent-split-pill');
    if (splitPill) {
      const tsc = tree.split_cache;
      const dropPct = Math.round(tsc?.cache_drop_pct || 0);
      if (tsc && (tsc.subagent_handoffs > 0 || tsc.model_switch_count > 0) && dropPct >= 10) {
        splitPill.className = `status-pill ${dropPct >= 35 ? 'err' : 'warn'}`;
        splitPill.textContent = t('subagents.split_drop_badge', { pct: dropPct });
        setTip(
          splitPill,
          t('subagents.split_drop_tip', {
            orch: Math.round((tsc.orchestrator_cache_hit_ratio || 0) * 100),
            exec: Math.round((tsc.executor_cache_hit_ratio || 0) * 100),
            cold: Math.round((tsc.executor_cold_start_hit_ratio || 0) * 100),
            penalty: fmtTokens(tsc.uncached_penalty_tokens || 0),
          })
        );
        splitPill.classList.remove('hidden');
      } else {
        splitPill.classList.add('hidden');
      }
    }

    $('btn-back-parent').classList.toggle('hidden', !tree.selected_is_subagent);
    const treeCcy = tree.currency || 'USD';
    $('subagent-tree-meta').textContent = (tree.tree_cost || 0) > 0
      ? t('subagents.tree_meta_cost', {
          turns: tree.combined_turns || 0,
          tokens: fmtTokens(tree.combined_tokens || 0),
          tree_cost: fmtCurrency(tree.tree_cost || 0, treeCcy),
          root_cost: fmtCurrency(tree.root_cost || 0, treeCcy),
          fleet_cost: fmtCurrency(tree.fleet_worker_cost || 0, treeCcy),
          cache: Math.round((tree.combined_cache_hit_ratio || 0) * 100),
        })
      : t('subagents.tree_meta', {
          turns: tree.combined_turns || 0,
          tokens: fmtTokens(tree.combined_tokens || 0),
          cache: Math.round((tree.combined_cache_hit_ratio || 0) * 100),
        });

    const list = $('subagent-list');
    const colliding = new Set(collisions.flatMap((item) => item.writers || [])
      .map((writer) => writer.conversation_id || writer.id || writer));
    const isCompleted = (sub) => !sub.active && !sub.stalled && !sub.error_loop
      && !sub.error && sub.state !== 'error' && sub.health_reason !== 'error_loop' && !sub.collision && !colliding.has(sub.conversation_id);
    const completed = tree.subagents.filter(isCompleted);
    const collapsible = completed.length > 2 || (completed.length > 0 && tree.subagents.some((sub) => sub.active));
    const expanded = completedOpen.has(tree.root_conversation_id || activeConvId);
    const disclosure = $('subagent-completed');
    disclosure.classList.toggle('hidden', !collapsible);
    disclosure.setAttribute('aria-expanded', String(expanded));
    disclosure.textContent = t(expanded ? 'subagents.completed_hide' : 'subagents.completed_show', { count: completed.length });
    list.innerHTML = tree.subagents
      .filter((sub) => !collapsible || expanded || !isCompleted(sub))
      .map((sub) => {
        const isSel = sub.conversation_id === activeConvId;
        const role = sub.agent_name || 'sub';
        const title = sub.title || `#${sub.conversation_id.slice(0, 8)}`;
        const ctxFull = sub.total_tokens > 0 ? `${(sub.total_tokens / 1000).toFixed(1)}k` : '—';
        const ctxShort = sub.total_tokens > 0
          ? (sub.total_tokens >= 100000 ? `${Math.round(sub.total_tokens / 1000)}k` : `${(sub.total_tokens / 1000).toFixed(1)}k`)
          : '—';
        const cachePctNum = Math.round((sub.cache_hit_ratio || 0) * 100);
        const cachePct = `${cachePctNum}%`;
        const hyperTxt = sub.hyper_tool_calls > 0 ? ` · ⚡${sub.hyper_tool_calls}` : '';
        const cumTxt = fmtTokens(sub.cumulative_tokens || 0);
        const turns = sub.total_turns || 0;
        const errStreak = sub.consecutive_error_streak || 0;
        const errDetail = sub.last_error_summary ? ` · ${sub.last_error_summary}` : '';
        const ckptMeta = (sub.checkpoint_count || 0) > 0 ? ` · ${sub.checkpoint_count} ckpt` : '';
        const isTokenPeak = sub.health === 'red' && sub.health_reason !== 'error_loop';
        const tipKey = sub.error_loop
          ? 'subagents.row_tooltip_error_loop'
          : sub.stalled
            ? 'subagents.row_tooltip_stalled'
            : sub.active
              ? 'subagents.row_tooltip_active'
              : isTokenPeak
                ? 'subagents.row_tooltip_done_peak'
                : 'subagents.row_tooltip_done';
        const rowTip = t(tipKey, {
          ctx: ctxFull,
          cum: cumTxt,
          turns,
          cache: cachePctNum,
          idle: fmtIdleShort(sub.idle_secs),
          streak: errStreak,
          err: errDetail,
          ckpt: ckptMeta,
        });

        let statsHtml;
        if (sub.error_loop) {
          const loopCls = errStreak >= 3 ? 'err' : 'warn';
          statsHtml = `
              <span>${escapeHtml(ctxFull)}</span>
              <span>${escapeHtml(cachePct)}${escapeHtml(hyperTxt)}</span>
              <span class="status-pill ${loopCls}">${escapeHtml(t('subagents.error_loop_pill', { count: errStreak }))}</span>
              <button type="button" class="subagent-rescue-btn ${loopCls}" data-rescue-id="${escapeHtml(sub.conversation_id)}" data-tip="${escapeHtml(t('subagents.rescue_btn_tip'))}" aria-label="${escapeHtml(t('subagents.rescue_btn_tip'))}">${escapeHtml(t('subagents.rescue_btn'))}</button>`;
        } else if (sub.stalled) {
          statsHtml = `
              <span>${escapeHtml(ctxFull)}</span>
              <span>${escapeHtml(cachePct)}${escapeHtml(hyperTxt)}</span>
              <span class="status-pill warn">${escapeHtml(t('subagents.stalled_pill', { idle: fmtIdleShort(sub.idle_secs) }))}</span>
              <button type="button" class="subagent-rescue-btn warn" data-rescue-id="${escapeHtml(sub.conversation_id)}" data-tip="${escapeHtml(t('subagents.rescue_btn_tip'))}" aria-label="${escapeHtml(t('subagents.rescue_btn_tip'))}">${escapeHtml(t('subagents.rescue_btn'))}</button>`;
        } else if (sub.active) {
          const hCls = sub.health === 'red' ? 'err' : sub.health === 'yellow' ? 'warn' : 'ok';
          const hLbl = sub.health === 'red' ? 'RED' : sub.health === 'yellow' ? 'WARN' : 'OK';
          statsHtml = `
              <span>${escapeHtml(ctxFull)}</span>
              <span>${escapeHtml(cachePct)}${escapeHtml(hyperTxt)}</span>
              <span class="status-pill ${hCls}">${hLbl}</span>`;
        } else {
          const pillCls = isTokenPeak ? 'muted-peak' : 'muted';
          const doneLbl = ctxShort !== '—'
            ? t('subagents.done_ctx', { ctx: ctxShort })
            : t('subagents.done_pill');
          statsHtml = `
              <span>${escapeHtml(cachePct)}${escapeHtml(hyperTxt)}</span>
              <span class="status-pill ${pillCls}">${escapeHtml(doneLbl)}</span>`;
        }

        const dotCls = sub.error_loop ? ' err-loop' : sub.stalled ? ' stalled' : sub.active ? ' live' : '';
        const rowStateCls = sub.error_loop ? ' err-loop' : sub.stalled ? ' stalled' : '';
        return `
          <div role="button" tabindex="0" class="subagent-row${sub.active ? '' : ' done'}${rowStateCls}${isSel ? ' selected' : ''}" data-subconv="${escapeHtml(sub.conversation_id)}" data-tip="${escapeHtml(rowTip)}">
            <span class="subagent-row-main">
              <i class="subagent-dot${dotCls}"></i>
              <span class="subagent-role">${escapeHtml(role)}</span>
              <span class="subagent-title">${escapeHtml(title)}</span>
            </span>
            <span class="subagent-stats">${statsHtml}
            </span>
          </div>`;
      })
      .join('');

    const subById = new Map(tree.subagents.map((s) => [s.conversation_id, s]));
    list.querySelectorAll('.subagent-row[data-subconv]').forEach((row) => {
      row.addEventListener('click', () => {
        if (typeof onSelectSession === 'function') onSelectSession(row.dataset.subconv);
      });
      row.addEventListener('keydown', (e) => {
        if (e.key === 'Enter' || e.key === ' ') {
          e.preventDefault();
          if (typeof onSelectSession === 'function') onSelectSession(row.dataset.subconv);
        }
      });
    });
    list.querySelectorAll('.subagent-rescue-btn[data-rescue-id]').forEach((btn) => {
      btn.addEventListener('click', async (e) => {
        e.stopPropagation();
        const sub = subById.get(btn.dataset.rescueId);
        if (!sub) return;
        const role = sub.agent_name || 'subagent';
        const shortId = (sub.conversation_id || '').slice(0, 8);
        const errPart = sub.last_error_summary ? ` (${sub.last_error_summary})` : '';
        const prompt = sub.error_loop
          ? t('subagents.rescue_prompt_loop', {
              role,
              id: shortId,
              count: sub.consecutive_error_streak || 2,
              err: errPart,
            })
          : t('subagents.rescue_prompt_stalled', {
              role,
              id: shortId,
              idle: fmtIdleShort(sub.idle_secs),
            });
        const ok = await copyTextReliable(prompt);
        if (ok) {
          showToast(t('subagents.copied_rescue', { role, id: shortId }));
          const prev = btn.textContent;
          btn.textContent = t('pulse.copied_short');
          setTimeout(() => { btn.textContent = prev; }, 1600);
        } else {
          showToast(t('pulse.copy_fallback'));
        }
      });
    });
  }

  function renderSimpleXrayMicroBar(bench) {
    const strip = $('simple-xray-strip');
    if (!strip) return;
    const bd = bench?.context_breakdown;
    const cats = (bd?.categories || []).filter((c) => (c.bytes || 0) > 0);
    if (!cats.length || !bd?.total_bytes) {
      strip.classList.add('hidden');
      strip.innerHTML = '';
      return;
    }
    const colorMap = {
      file_reads: '#38bdf8',
      command_outputs: '#f59e0b',
      hyper_tools: '#10b981',
      other_tools: '#a855f7',
      thinking_text: '#6366f1',
      user_system: '#64748b',
    };
    const top = [...cats].sort((a, b) => (b.bytes || 0) - (a.bytes || 0))[0];
    const topLbl = top ? t(`context_pro.cat_${top.key}`, { defaultValue: top.key }) : '';
    const segs = cats
      .map((c) => {
        const col = colorMap[c.key] || '#94a3b8';
        const lbl = t(`context_pro.cat_${c.key}`, { defaultValue: c.key });
        const tip = `${lbl}: ${c.share_pct}% (${fmtBytesShort(c.bytes)})`;
        return `<span class="xray-seg" style="width:${Math.max(2, c.share_pct)}%;background:${col}" data-tip="${escapeHtml(tip)}"></span>`;
      })
      .join('');
    strip.classList.remove('hidden');
    strip.innerHTML = `
      <div class="simple-xray-head">
        <span class="simple-xray-lbl">${escapeHtml(t('alerts.micro_xray_label'))}</span>
        ${top ? `<span class="simple-xray-top">${escapeHtml(topLbl)} ${top.share_pct}%</span>` : ''}
      </div>
      <div class="xray-bar micro" role="img" aria-label="${escapeHtml(t('alerts.micro_xray_label'))}">${segs}</div>`;
  }

  function renderSnapshot(snap, state, onRollback, onSelectSession, onToggleDiff) {
    const cfg = snap.config || {};
    const eng = snap.engine || {};
    const pulse = snap.pulse || null;
    const bench = snap.benchmark || null;
    const tree = snap.session_tree || null;
    const activeConvId = pulse?.conversation_id || bench?.conversation_id || '';

    $('version-pill').textContent = `v${eng.version || snap.version || snap.update_state?.current_version || '0.6.5'}`;
    renderUpdateRadar(snap, state);
    renderQuotaAlerts(snap, state);
    renderSimpleXrayMicroBar(bench);
    const isUds = snap.transport === 'uds-daemon';
    $('daemon-dot').classList.toggle('warn', !isUds);
    $('daemon-label').textContent = isUds
      ? t('app.daemon_online', { rtt: snap.rpc_rtt_ms ?? 0 })
      : t('app.daemon_fallback', { rtt: snap.rpc_rtt_ms ?? 0 });

    renderSessionSelect(snap.recent_sessions, tree, state.selectedConvId, activeConvId);
    renderSubagentStrip(tree, activeConvId, onSelectSession, snap.write_collisions || [], state.completedOpen);
    renderSessionUsageRibbon(snap);

    const selectedSub = tree?.selected_is_subagent
      ? (tree.subagents || []).find((s) => s.conversation_id === activeConvId) || null
      : null;

    const hChip = $('health-chip');
    hChip.className = 'status-pill';
    setTip(hChip, '');
    if (selectedSub && !selectedSub.active) {
      const endedOnTokenPeak = pulse?.health === 'red' && pulse?.health_reason !== 'error_loop';
      hChip.classList.add(endedOnTokenPeak ? 'muted-peak' : 'muted');
      hChip.textContent = t('subagents.done_pill');
      if (endedOnTokenPeak) setTip(hChip, t('subagents.done_peak_hint'));
    } else if (pulse?.health_reason === 'error_loop') {
      hChip.classList.add(pulse.health === 'red' ? 'err' : 'warn');
      hChip.textContent = t('pulse.error_loop', { count: pulse.consecutive_error_streak || 2 });
      if (pulse.repeat_error_signature) setTip(hChip, pulse.repeat_error_signature);
    } else if (pulse?.health === 'red') {
      hChip.classList.add('err');
      hChip.textContent = selectedSub ? t('subagents.live_redline') : t('pulse.redline');
    } else if (pulse?.health === 'yellow') {
      hChip.classList.add('warn');
      hChip.textContent = t('pulse.warming');
    } else if (pulse?.recently_compacted && !selectedSub) {
      hChip.classList.add('ok');
      hChip.textContent = t('pulse.compacted');
      setTip(hChip, t('pulse.compacted_hint', { ctx: ((pulse?.total_tokens || 0) / 1000).toFixed(1) }));
    } else {
      hChip.classList.add('ok');
      hChip.textContent = t('pulse.healthy');
    }

    const copyBtn = $('btn-copy-compact');
    if (copyBtn) {
      const isMainLoop =
        pulse?.health_reason === 'error_loop' && !(selectedSub && !selectedSub.active);
      copyBtn.dataset.action = isMainLoop ? 'pivot' : 'compact';
      copyBtn.dataset.streak = String(pulse?.consecutive_error_streak || 2);
      copyBtn.dataset.err = pulse?.repeat_error_signature || '';
      if (!copyBtn.dataset.copiedLock) {
        copyBtn.textContent = isMainLoop ? t('pulse.copy_pivot') : t('pulse.copy_compact');
      }
    }

    const totalTok = pulse?.total_tokens || 0;
    $('s-ctx').textContent = totalTok > 0 ? `${(totalTok / 1000).toFixed(1)}k` : '—';
    $('s-p50').textContent = bench?.median_turn_ms ? fmtSec(bench.median_turn_ms) : '—';
    const stepHitPct = pulse ? Math.round((pulse.cache_hit_ratio || 0) * 100) : null;
    const sessHitPct = bench ? Math.round((bench.cache_hit_ratio || 0) * 100) : null;
    $('s-cache').textContent = stepHitPct !== null
      ? `${stepHitPct}%`
      : sessHitPct !== null
        ? `${sessHitPct}%`
        : '—';
    const cacheTabEl = $('s-cache')?.closest('.kpi-tab');
    if (cacheTabEl) {
      setTip(
        cacheTabEl,
        stepHitPct !== null && sessHitPct !== null
          ? t('pulse.cache_step_vs_session', { step: stepHitPct, avg: sessHitPct })
          : ''
      );
    }

    const sessionHyperCalls = bench?.hyper_tool_calls ?? 0;
    const sessionTotalCalls = bench?.total_tool_calls ?? 0;
    const engineCalls = Object.values(eng.tool_calls || {}).reduce((sum, n) => sum + (Number(n) || 0), 0);
    const walCount = (snap.transactions || []).length;
    const measuredCalls = bench ? sessionHyperCalls : engineCalls;
    $('s-saved').textContent = bench && sessionTotalCalls > 0
      ? `${sessionHyperCalls}/${sessionTotalCalls}`
      : String(measuredCalls);
    setTip($('s-saved-cell'), t('kpi.est_saved_hint', { calls: measuredCalls, wal: walCount }));

    const alertEl = $('cliff-alert');
    if (pulse?.consecutive_error_streak >= 2) {
      const sig = pulse.repeat_error_signature ? ` (${pulse.repeat_error_signature})` : '';
      alertEl.textContent = `${t('pulse.cliff_error_loop', { count: pulse.consecutive_error_streak })}${sig}`;
      alertEl.className = pulse.consecutive_error_streak >= 3 ? 'inline-alert err' : 'inline-alert';
    } else if (pulse?.multimodal_cliff_risk) {
      alertEl.textContent = t('pulse.cliff_multimodal', { count: pulse.media_items_recent });
      alertEl.className = 'inline-alert';
    } else if (pulse?.recent_timeouts > 0) {
      alertEl.textContent = t('pulse.cliff_timeout', { count: pulse.recent_timeouts });
      alertEl.className = 'inline-alert err';
    } else if (pulse?.health_reason === 'proxy_reset') {
      alertEl.textContent = t('pulse.cliff_reset', { count: pulse.recent_resets || 2 });
      alertEl.className = 'inline-alert';
    } else if (pulse?.model_switched_from && pulse?.recently_compacted) {
      alertEl.textContent = t('pulse.cliff_compact_model_switch', { prev: pulse.model_switched_from });
      alertEl.className = 'inline-alert';
    } else if (pulse?.model_switched_from && (pulse.cache_hit_ratio || 0) < 0.35) {
      alertEl.textContent = t('pulse.cliff_model_switch', { prev: pulse.model_switched_from });
      alertEl.className = 'inline-alert info';
    } else if (pulse?.recently_compacted && totalTok > 0) {
      alertEl.textContent = t('pulse.cliff_compacted', { ctx: (totalTok / 1000).toFixed(1) });
      alertEl.className = 'inline-alert ok';
    } else {
      alertEl.classList.add('hidden');
    }

    document.querySelectorAll('.seg-btn[data-profile]').forEach((b) => {
      b.classList.toggle('active', b.dataset.profile === (cfg.profile || 'safe'));
    });
    const secretDot = $('pill-secret').querySelector('i');
    if (secretDot) secretDot.className = cfg.block_secret_files ? 'dot-ok' : 'dot-off';

    const txs = snap.transactions || [];
    $('tx-count-badge').textContent = t('shield.tx_count', { count: txs.length });
    const txColBadge = $('tx-collision-badge');
    if (txColBadge) {
      const topCol = (snap.write_collisions || [])[0];
      if (topCol) {
        const isRace = topCol.kind === 'same_file_race';
        txColBadge.className = `status-pill ${isRace ? 'err' : 'warn'}`;
        txColBadge.textContent = isRace
          ? t('subagents.collision_race_badge', { count: (topCol.rel_paths || []).length || 1 })
          : t('subagents.collision_shared_badge', { count: topCol.writer_count || 2 });
        setTip(
          txColBadge,
          t('subagents.collision_tip', {
            writers: topCol.writer_count || 2,
            files: (topCol.rel_paths || []).join(', ') || 'workspace',
          })
        );
        txColBadge.classList.remove('hidden');
      } else {
        txColBadge.classList.add('hidden');
      }
    }
    renderTxList($('pro-wal-list'), txs, onRollback, onToggleDiff, state.openDiffs, state.rollbackChecks);

    $('wf-p50').textContent = bench?.median_turn_ms ? fmtSec(bench.median_turn_ms) : '—';
    $('wf-p90').textContent = bench?.p90_turn_ms ? fmtSec(bench.p90_turn_ms) : '—';
    $('wf-tps').textContent = bench?.effective_tps ? bench.effective_tps.toFixed(1) : '—';
    $('wf-llm').textContent = bench?.median_llm_ms ? fmtSec(bench.median_llm_ms) : '—';
    $('ctx-pro-summary').textContent = `${(totalTok / 1000).toFixed(1)}k · ${pulse ? Math.round((pulse.cache_hit_ratio || 0) * 100) : 0}%`;

    $('eng-pid').textContent = `PID ${eng.pid || '—'}`;
    $('eng-rtt').textContent = `${snap.rpc_rtt_ms ?? 0} ms`;
    $('eng-rss').textContent = `${(eng.rss_mb || 0).toFixed(1)} MB`;
    $('eng-uptime').textContent = `${eng.uptime_secs || 0}s`;
    const astTotal = (eng.ast_cache_hits || 0) + (eng.ast_cache_misses || 0);
    const astRate = astTotal > 0 ? Math.round(((eng.ast_cache_hits || 0) / astTotal) * 100) : 0;
    $('eng-ast').textContent = `${eng.ast_cache_entries || 0} (${astRate}%)`;
    const packTotal = (eng.pack_cache_hits || 0) + (eng.pack_cache_misses || 0);
    const packRate = packTotal > 0 ? Math.round(((eng.pack_cache_hits || 0) / packTotal) * 100) : 0;
    $('eng-pack').textContent = `${eng.pack_cache_hits || 0}/${packTotal} (${packRate}%)`;
    $('eng-prewarm').textContent = String(eng.prewarm_cached || 0);

    if ($('tog-mcp-read')) $('tog-mcp-read').checked = cfg.enable_mcp_read !== false;
    if ($('tog-mcp-edit')) $('tog-mcp-edit').checked = cfg.enable_mcp_edit !== false;
    if ($('tog-mcp-check')) $('tog-mcp-check').checked = cfg.enable_mcp_check !== false;
    $('tog-prewarm').checked = Boolean(cfg.prewarm_tier2);
    $('tog-secret').checked = Boolean(cfg.block_secret_files);
    $('tog-argv').checked = Boolean(cfg.allow_custom_argv_checks);
    $('tog-pill').checked = Boolean(cfg.enable_ui_pill);
    if ($('tog-watchdog-notify')) $('tog-watchdog-notify').checked = cfg.enable_watchdog_notify !== false;
    if ($('tog-session-naming')) $('tog-session-naming').checked = cfg.session_naming?.enabled !== false;
    if ($('tog-radar-sound')) $('tog-radar-sound').checked = cfg.enable_radar_sound !== false;
    if ($('tog-update-check')) $('tog-update-check').checked = cfg.enable_update_check !== false;

    renderToolsBars(eng);

    const wsList = eng.active_workspaces || [];
    $('eng-workspaces').innerHTML = wsList.length
      ? wsList.map(([p, rev]) => `<div class="audit-row"><span>${escapeHtml(p)}</span><span>rev #${rev}</span></div>`).join('')
      : `<div class="empty-state">${escapeHtml(t('engine.workspaces_empty'))}</div>`;

    const events = snap.recent_events || [];
    $('audit-blocked-chip').textContent = t('security.blocked_badge', { count: eng.blocked_security_events || 0 });
    $('pro-audit-list').innerHTML = events.length
      ? events
          .map(
            (ev) => `
          <div class="audit-row ${ev.blocked ? 'blocked' : ''}">
            <span>${ev.blocked ? escapeHtml(t('security.blocked_tag')) : escapeHtml(ev.kind)} · ${escapeHtml(ev.detail)}</span>
            <span>${ev.duration_ms}ms</span>
          </div>`
          )
          .join('')
      : `<div class="empty-state">${escapeHtml(t('security.audit_empty'))}</div>`;

    renderWarmthMeter(snap);
    renderContextXray(bench);
    renderContextSplit(bench, tree);
    try {
      if (state.tab === 'live' && state.liveView === 'dashboard') {
        renderHeroChart(snap, state.heroTab);
        renderWaterfallChart(bench);
        renderFullContextChart(snap);
      }
    } catch {
      // keep controls responsive even if a chart frame fails
    }
    if (!document.documentElement.classList.contains('ready')) {
      requestAnimationFrame(() => document.documentElement.classList.add('ready'));
    }
  }

  root.render = {
    renderBurnPetControls,
    renderWarmthMeter,
    renderSnapshot,
    renderUsageReport,
    renderAuditPanel,
    renderSessionsView,
    renderLiveRadar,
    renderRadarGlyph,
  };
})();
