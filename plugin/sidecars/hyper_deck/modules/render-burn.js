(() => {
  const root = (window.HyperDeck = window.HyperDeck || {});
  const {
    $,
    escapeHtml,
    fmtCurrency,
    fmtRelTime,
    fmtSec,
    fmtTokens,
    setCustomSelectValue,
    setTip,
    t,
  } = root.api;
  const { renderUsageChart } = root.charts;

  function renderSessionUsageRibbon(snap) {
    const ribbon = $('session-usage-ribbon');
    if (!ribbon) return;
    const u = snap.session_usage;
    const ccy = u?.currency || snap.config?.display_currency || 'USD';
    setCustomSelectValue('simple-currency-select', ccy);

    if (!u || (u.tree_tokens <= 0 && u.session_tokens <= 0)) {
      ribbon.classList.add('hidden');
      return;
    }
    ribbon.classList.remove('hidden');

    const hasTree = u.subagent_count > 0 && u.tree_tokens > u.session_tokens;
    const tokens = hasTree ? u.tree_tokens : u.session_tokens;
    const cost = hasTree ? u.tree_cost : u.session_cost;
    const saved = hasTree ? u.tree_cache_saved : u.session_cache_saved;
    const attrRatio = hasTree ? u.tree_attributed_ratio : u.session_attributed_ratio;

    $('s-usage-label').textContent = hasTree
      ? t('usage.ribbon_tree', { count: u.subagent_count })
      : t('usage.ribbon_session');
    const openUsageBtn = $('btn-open-usage');
    if (openUsageBtn) {
      setTip(
        openUsageBtn,
        hasTree && attrRatio > 0
          ? t('usage.ribbon_tree_tip', {
              root: fmtCurrency(u.session_cost || 0, ccy),
              fleet: fmtCurrency(Math.max(0, (u.tree_cost || 0) - (u.session_cost || 0)), ccy),
              count: u.subagent_count,
            })
          : t('tabs.usage')
      );
    }
    $('s-usage-tokens').textContent = `${fmtTokens(tokens)} tok`;
    $('s-usage-cost').textContent = attrRatio > 0
      ? `≈ ${fmtCurrency(cost, ccy)}`
      : t('usage.unattributed_short');

    const savedEl = $('s-usage-saved');
    if (attrRatio > 0 && saved > 0) {
      savedEl.textContent = t('usage.ribbon_saved', { val: fmtCurrency(saved, ccy) });
      savedEl.classList.remove('hidden');
    } else {
      savedEl.classList.add('hidden');
    }
  }

  function renderUsageReport(report, state) {
    if (!report || report.error) return;
    const ccy = report.currency || 'USD';
    setCustomSelectValue('usage-currency-select', ccy);

    document.querySelectorAll('.win-btn[data-uwin]').forEach((b) => {
      b.classList.toggle('active', b.dataset.uwin === (report.window || state.usageWindow));
    });
    document.querySelectorAll('.metric-btn[data-umetric]').forEach((b) => {
      b.classList.toggle('active', b.dataset.umetric === state.usageMetric);
    });

    const hasPriced = (report.attributed_tokens || 0) > 0 || (report.estimated_cost || 0) > 0;
    $('u-cost').textContent = hasPriced ? fmtCurrency(report.estimated_cost, ccy) : '—';
    $('u-saved').textContent = hasPriced ? fmtCurrency(report.cache_saved, ccy) : '—';
    $('u-tokens').textContent = fmtTokens(report.total_tokens || 0);
    $('u-cache').textContent = `${Math.round((report.cache_hit_ratio || 0) * 100)}%`;
    setTip(
      $('u-cache'),
      t('usage.sessions_hint', {
        sessions: report.active_sessions || 0,
        turns: report.total_turns || 0,
      })
    );

    const attrPct = Math.round((report.attributed_ratio ?? 1) * 100);
    const attrBanner = $('u-attr-banner');
    if ((report.unattributed_tokens || 0) > 0) {
      attrBanner.textContent = t('usage.unattributed_banner', {
        pct: attrPct,
        tokens: fmtTokens(report.unattributed_tokens),
      });
      attrBanner.classList.remove('hidden');
    } else {
      attrBanner.classList.add('hidden');
    }

    const srcLbl = report.fx_source === 'live'
      ? t('usage.fx_live')
      : report.fx_source === 'custom'
        ? t('usage.fx_custom')
        : t('usage.fx_offline');
    const ageLbl = report.fx_updated_at_ms ? ` · ${fmtRelTime(report.fx_updated_at_ms)}` : '';
    const rateStr = ccy === 'USD' ? 'USD' : `1 USD = ${Number(report.fx_rate || 1).toFixed(2)} ${ccy}`;
    $('u-fx-meta').textContent = `${rateStr} · ${srcLbl}${ageLbl}`;

    $('usage-chart-title').textContent = report.window === '24h'
      ? t('usage.trend_hourly')
      : t('usage.trend_daily');

    const modelsBox = $('usage-models');
    const models = report.models || [];
    if (!models.length) {
      modelsBox.innerHTML = `<div class="empty-state">${escapeHtml(t('usage.empty'))}</div>`;
    } else {
      const maxTok = models[0]?.total_tokens || 1;
      modelsBox.innerHTML = models
        .map((m) => {
          const w = Math.max(4, Math.round((m.total_tokens / maxTok) * 100));
          const label = m.attributed ? m.model : t('usage.unattributed_row');
          const costStr = m.priced ? fmtCurrency(m.estimated_cost, ccy) : '—';
          const hitStr = `${Math.round((m.cache_hit_ratio || 0) * 100)}%`;
          return `
            <div class="prop-row${m.attributed ? '' : ' muted-row'}">
              <div class="prop-fill" style="width:${w}%"></div>
              <span class="prop-label" data-tip="${escapeHtml(label)}">${escapeHtml(label)}</span>
              <span class="prop-count">${escapeHtml(fmtTokens(m.total_tokens))} <span style="opacity:.65">(${hitStr})</span> · ${escapeHtml(costStr)}</span>
            </div>`;
        })
        .join('');
    }

    try {
      renderUsageChart(report, state.usageMetric);
    } catch {
      // keep UI responsive
    }
  }

  function renderAuditPanel(audit) {
    const block = $('usage-audit-block');
    if (!block) return;
    if (!audit || audit.error || (!audit.sessions_analyzed && !(audit.model_ttl_cliffs || []).length)) {
      block.classList.add('hidden');
      return;
    }
    block.classList.remove('hidden');

    const verdictEl = $('audit-verdict-pill');
    if (verdictEl) {
      const v = String(audit.verdict || '').toUpperCase();
      if (v === 'BLEEDING' || v === 'WATCH' || v === 'HEALTHY') {
        const cls = v === 'BLEEDING' ? 'err' : v === 'WATCH' ? 'warn' : 'muted';
        const lblKey = v === 'BLEEDING' ? 'usage.verdict_bleeding' : v === 'WATCH' ? 'usage.verdict_watch' : 'usage.verdict_healthy';
        verdictEl.className = `status-pill ${cls}`;
        verdictEl.textContent = t(lblKey);
        setTip(verdictEl, audit.verdict_reason || '');
        verdictEl.classList.remove('hidden');
      } else {
        verdictEl.classList.add('hidden');
      }
    }

    const pills = [];
    if (audit.pre_edit_delta_p50_tokens !== null && audit.pre_edit_delta_p50_tokens !== undefined) {
      const dCls =
        audit.pre_edit_delta_p50_tokens >= 120000
          ? 'status-pill err'
          : audit.pre_edit_delta_p50_tokens >= 70000
            ? 'status-pill warn'
            : 'mono-tag';
      const tip = audit.first_edit_p50_tokens > 0
        ? t('usage.audit_pre_edit_delta_tip', {
            delta: fmtTokens(audit.pre_edit_delta_p50_tokens),
            raw: fmtTokens(audit.first_edit_p50_tokens),
          })
        : '';
      pills.push(
        `<span class="${dCls}"${tip ? ` data-tip="${escapeHtml(tip)}"` : ''}>${escapeHtml(
          t('usage.audit_pre_edit_delta', { delta: fmtTokens(audit.pre_edit_delta_p50_tokens) })
        )}</span>`
      );
    } else if (audit.first_edit_p50_tokens > 0) {
      pills.push(
        `<span class="mono-tag">${escapeHtml(t('usage.audit_first_edit', { ctx: fmtTokens(audit.first_edit_p50_tokens) }))}</span>`
      );
    }
    if ((audit.transport_error_count || 0) > 0) {
      const rCls = audit.transport_error_count >= 3 ? 'status-pill err' : 'status-pill warn';
      const rTip = t('usage.audit_transport_resets_tip', {
        count: audit.transport_error_count,
        eof: audit.eof_reset_count || 0,
        time: fmtSec(audit.total_retry_backoff_ms || 0),
      });
      pills.push(
        `<span class="${rCls}" data-tip="${escapeHtml(rTip)}">${escapeHtml(
          t('usage.audit_transport_resets', {
            count: audit.transport_error_count,
            time: fmtSec(audit.total_retry_backoff_ms || 0),
          })
        )}</span>`
      );
    }
    if (audit.blanket_read_turns > 0) {
      pills.push(
        `<span class="status-pill warn">${escapeHtml(t('usage.audit_blanket', { count: audit.blanket_read_turns }))}</span>`
      );
    }
    if (audit.uncached_input_cost > 0) {
      pills.push(
        `<span class="mono-tag">${escapeHtml(
          t('usage.audit_uncached', { val: fmtCurrency(audit.uncached_input_cost, audit.currency || 'USD') })
        )}</span>`
      );
    }
    if (audit.top_quota_drain?.model_family) {
      pills.push(
        `<span class="mono-tag">${escapeHtml(
          t('usage.audit_top_drain', {
            model: audit.top_quota_drain.model_family,
            pct: Math.round(audit.top_quota_drain.share_pct || 0),
          })
        )}</span>`
      );
    }
    $('audit-kpi-pills').innerHTML = pills.join('');

    const cliffs = audit.model_ttl_cliffs || [];
    const ttl = Math.min(...cliffs.map(({ effective_ttl_secs }) => effective_ttl_secs).filter(Number.isFinite));
    const switchDrop = Math.round(audit.split_cache?.headline_cache_drop_pct || 0);
    $('audit-summary').textContent = [
      Number.isFinite(ttl) && t('usage.audit_summary_ttl', { seconds: ttl }),
      switchDrop > 0 && t('usage.audit_summary_switch', { percent: switchDrop }),
    ].filter(Boolean).join(' · ');
    $('audit-ttl-chips').innerHTML = cliffs
      .slice(0, 6)
      .map((m) => {
        const cls = m.source !== 'empirical' ? 'ok' : m.effective_ttl_secs <= 120 ? 'high' : m.effective_ttl_secs <= 180 ? 'warn' : 'ok';
        const tag = m.source === 'empirical' ? 'emp' : 'def';
        return `<span class="audit-ttl-chip ${cls}" data-tip="n=${m.total_samples}">${escapeHtml(m.model_family)} · ${m.effective_ttl_secs}s (${tag})</span>`;
      })
      .join('');

    const splitBadges = $('audit-split-badges');
    const splitEmpty = $('audit-split-empty');
    const splitBody = $('audit-split-body');
    const splitKpis = $('audit-split-kpis');
    const splitList = $('audit-split-list');
    if (splitBadges && splitEmpty && splitBody && splitKpis && splitList) {
      const sc = audit.split_cache || null;
      const totalTransitions = Number(sc?.total_transitions || 0);
      if (!sc || totalTransitions === 0) {
        splitBadges.innerHTML = '';
        splitEmpty.classList.remove('hidden');
        splitBody.classList.add('hidden');
        splitKpis.innerHTML = '';
        splitList.innerHTML = '';
      } else {
        splitEmpty.classList.add('hidden');
        splitBody.classList.remove('hidden');
        const dropPct = Math.round(sc.headline_cache_drop_pct || 0);
        const dropCls = dropPct >= 35 ? 'err' : dropPct >= 15 ? 'warn' : 'muted';
        const ccy = audit.currency || 'USD';
        splitBadges.innerHTML = [
          `<span class="status-pill ${dropCls}">${escapeHtml(t('usage.split_drop_badge', { pct: dropPct }))}</span>`,
          `<span class="mono-tag">${escapeHtml(t('usage.split_count_badge', { count: totalTransitions }))}</span>`,
        ].join('');

        const penTok = fmtTokens(sc.uncached_penalty_tokens || 0);
        const penCost = (sc.est_uncached_penalty || 0) > 0 ? ` · ${fmtCurrency(sc.est_uncached_penalty, ccy)}` : '';
        const hasExec = (sc.executor_turns || 0) > 0;
        const thirdLabel = hasExec ? t('usage.split_kpi_orch_exec') : t('usage.split_kpi_switches');
        const thirdVal = hasExec
          ? `${Math.round((sc.orchestrator_cache_hit_ratio || 0) * 100)}% / ${Math.round((sc.executor_cache_hit_ratio || 0) * 100)}%`
          : `${sc.model_switch_count || 0}×`;
        splitKpis.innerHTML = `
          <div class="split-kpi-cell">
            <span>${escapeHtml(t('usage.split_kpi_drop'))}</span>
            <strong class="${dropCls}">-${dropPct}%</strong>
          </div>
          <div class="split-kpi-cell">
            <span>${escapeHtml(t('usage.split_kpi_penalty'))}</span>
            <strong data-tip="${escapeHtml(penTok + penCost)}">${escapeHtml(penTok + penCost)}</strong>
          </div>
          <div class="split-kpi-cell">
            <span>${escapeHtml(thirdLabel)}</span>
            <strong>${escapeHtml(thirdVal)}</strong>
          </div>`;

        const transitions = (sc.top_transitions || []).slice(0, 3);
        splitList.innerHTML = transitions
          .map((tr) => {
            const isSub = tr.kind === 'subagent_handoff';
            const kindLbl = isSub ? t('usage.split_kind_subagent') : t('usage.split_kind_switch');
            const kindCls = isSub ? 'subagent' : 'switch';
            const cnt = tr.transitions > 1 ? ` ×${tr.transitions}` : '';
            const route = `${tr.from_model || '?'} → ${tr.to_model || '?'}${cnt}`;
            const pre = Math.round((tr.pre_cache_hit_ratio || 0) * 100);
            const post = Math.round((tr.post_cache_hit_ratio || 0) * 100);
            const trDrop = Math.round(tr.cache_drop_pct || 0);
            const trDropCls = trDrop >= 35 ? 'err' : trDrop >= 15 ? 'warn' : 'muted';
            const uncached = fmtTokens(tr.uncached_input_tokens || 0);
            return `
              <div class="split-trans-row">
                <span class="split-trans-main">
                  <span class="split-trans-kind ${kindCls}">${escapeHtml(kindLbl)}</span>
                  <span class="split-trans-route" data-tip="${escapeHtml(route)}">${escapeHtml(route)}</span>
                </span>
                <span class="split-trans-meta">${pre}%→${post}% <strong class="${trDropCls}">(-${trDrop}pp)</strong> · ${escapeHtml(uncached)}</span>
              </div>`;
          })
          .join('');
      }
    }

    const findings = audit.findings || [];
    $('audit-findings-list').innerHTML = findings
      .slice(0, 3)
      .map(
        (f) => `
          <div class="audit-finding-row">
            <span class="audit-finding-dot ${escapeHtml(f.severity || 'ok')}"></span>
            <span>${escapeHtml(f.title)}</span>
          </div>`
      )
      .join('');
  }

  function renderUpdateRadar(snap, state) {
    const pill = $('update-pill');
    const banner = $('update-banner');
    if (!pill || !banner) return;

    const us = snap.update_state || null;
    const cfg = snap.config || {};
    const latest = String(us?.latest_version || '').trim().replace(/^v/i, '');
    const dismissed = String(us?.dismissed_version || '').trim().replace(/^v/i, '');
    const enabled = cfg.enable_update_check !== false || Boolean(state.forceShowUpdate);
    const actionable = Boolean(
      enabled &&
        us?.update_available &&
        latest &&
        (Boolean(state.forceShowUpdate) || dismissed !== latest)
    );

    if (!actionable) {
      pill.classList.add('hidden');
      pill.classList.remove('active');
      pill.setAttribute('aria-expanded', 'false');
      banner.classList.add('hidden');
      state.updateBannerOpen = false;
      return;
    }

    pill.textContent = t('update.pill_badge', { version: latest });
    setTip(pill, t('update.pill_tip', { version: latest }));
    pill.classList.remove('hidden');
    pill.classList.toggle('active', Boolean(state.updateBannerOpen));
    pill.setAttribute('aria-expanded', String(Boolean(state.updateBannerOpen)));

    if (state.updateBannerOpen) {
      banner.classList.remove('hidden');
      const txtEl = $('update-banner-text');
      if (txtEl) txtEl.textContent = t('update.banner_title', { version: latest });
      const notesEl = $('btn-update-notes');
      if (notesEl) {
        notesEl.href =
          us?.release_url || `https://github.com/BobbyCats/agy-hyper/releases/tag/v${latest}`;
      }
      const nowBtn = $('btn-update-now');
      if (nowBtn) {
        nowBtn.disabled = Boolean(state.updateApplying);
        nowBtn.textContent = state.updateApplying ? t('update.btn_updating') : t('update.btn_now');
      }
    } else {
      banner.classList.add('hidden');
    }
  }

  function renderQuotaAlerts(snap, state) {
    const orchBadge = $('orchestrator-badge');
    if (orchBadge) {
      const active = Boolean(snap?.orchestrator_active);
      orchBadge.classList.toggle('hidden', !active);
      if (active) {
        orchBadge.textContent = t('alerts.orchestrator_badge');
        setTip(orchBadge, t('alerts.orchestrator_tip'));
      } else {
        setTip(orchBadge, '');
      }
    }

    const strip = $('quota-alerts-strip');
    if (!strip) return;
    if (state.tab !== 'live') { strip.classList.add('hidden'); return; }
    const rawAlerts = Array.isArray(snap?.quota_alerts) ? snap.quota_alerts : [];
    // Normal Collapses / Abnormal Auto-Surfaces: show warning/critical + actionable banked_reset_ready
    const visible = rawAlerts.filter((al) => {
      const sev = String(al?.severity || 'info').toLowerCase();
      const code = String(al?.code || '').toLowerCase();
      return sev === 'critical' || sev === 'error' || sev === 'warning' || code === 'banked_reset_ready';
    });
    const signatureOf = (alert) => JSON.stringify([
      alert.code, alert.severity, alert.session_id, alert.title, alert.detail,
      Object.entries(alert.params || {}).sort(),
    ]);
    const alert = visible.find((item) => !state.dismissedAlerts.has(signatureOf(item)));
    if (!alert) {
      strip.classList.add('hidden');
      strip.innerHTML = '';
      delete strip.dataset.rendered;
      return;
    }

    const localizeAlert = (al) => {
      const code = String(al?.code || '').toLowerCase();
      const rawParams = al?.params && typeof al.params === 'object' ? { ...al.params } : {};
      // Backwards-compatible fallback when older daemons omit `params`
      if (code === 'zero_cache_streak') {
        if (rawParams.streak == null && al?.metric_value != null) rawParams.streak = Math.round(al.metric_value);
        if (rawParams.uncached_k == null) {
          const m = /\(([\d.]+)k\s+uncached/i.exec(String(al?.detail || ''));
          if (m) rawParams.uncached_k = m[1];
        }
      } else if (code === 'split_cache_drop') {
        if (rawParams.drop_pct == null && al?.metric_value != null) rawParams.drop_pct = Number(al.metric_value).toFixed(1);
        if (rawParams.uncached_k_int == null) {
          const m = /\(([\d.]+)k\s+uncached/i.exec(String(al?.title || ''));
          if (m) rawParams.uncached_k_int = m[1];
        }
        if (rawParams.count == null || rawParams.uncached_k == null) {
          const m = /^(\d+)\s+.*triggered\s+([\d.]+)k/i.exec(String(al?.detail || ''));
          if (m) {
            if (rawParams.count == null) rawParams.count = m[1];
            if (rawParams.uncached_k == null) rawParams.uncached_k = m[2];
          }
        }
      } else if (code === 'four_x_agent_risk' && rawParams.evidence == null) {
        const m = /\(([^)]+)\)/.exec(String(al?.detail || ''));
        rawParams.evidence = m ? m[1] : 'custom agent';
      } else if (code === 'banked_reset_ready') {
        const mv = al?.metric_value != null ? Number(al.metric_value) : null;
        if (rawParams.remaining_pct == null && mv != null) rawParams.remaining_pct = Math.round(mv);
        if (rawParams.remaining_pct_1dp == null && mv != null) rawParams.remaining_pct_1dp = mv.toFixed(1);
      }

      const tryKey = (prefix, fallback) => {
        const key = `alerts.${prefix}_${code}`;
        const tr = t(key, rawParams);
        if (!tr || tr === key || /\{\{[^}]+\}\}/.test(tr)) return fallback || '';
        return tr;
      };

      const badgeKey = `alerts.code_${code}`;
      const badge = t(badgeKey, { defaultValue: t('alerts.code_default') });
      return {
        title: tryKey('title', al?.title || badge),
        detail: tryKey('detail', al?.detail || ''),
        hint: al?.action_hint || code === 'banked_reset_ready' ? tryKey('hint', al?.action_hint || '') : '',
      };
    };

    const signature = signatureOf(alert);
    state.visibleAlert = signature;
    const expanded = state.expandedAlert === signature;
    const loc = localizeAlert(alert);
    const cls = alert.severity === 'critical' || alert.severity === 'error' ? 'err' : 'warn';
    strip.classList.remove('hidden');
    const markup = `
      <div class="quota-alert-summary">
        <i class="quota-alert-dot ${cls}" aria-hidden="true"></i>
        <span class="quota-alert-title">${escapeHtml(loc.title)}</span>
        <button type="button" class="btn-ghost btn-xs" data-alert-expand aria-controls="quota-alert-detail" aria-expanded="${expanded}">${escapeHtml(t(expanded ? 'deck.collapse' : 'deck.expand'))}</button>
        <button type="button" class="btn-ghost btn-xs" data-alert-dismiss>${escapeHtml(t('deck.dismiss'))}</button>
      </div>
      <div id="quota-alert-detail" class="quota-alert-copy${expanded ? '' : ' hidden'}">
        ${loc.detail ? `<span class="quota-alert-detail">${escapeHtml(loc.detail)}</span>` : ''}
        ${loc.hint ? `<span class="quota-alert-hint">${escapeHtml(loc.hint)}</span>` : ''}
        ${alert.code === 'zero_cache_streak' ? `<button type="button" class="btn-ghost btn-xs" data-alert-copy-compact>${escapeHtml(t('alerts.copy_compact_btn'))}</button>` : ''}
      </div>`;
    if (strip.dataset.rendered !== markup) {
      strip.innerHTML = markup;
      strip.dataset.rendered = markup;
    }
  }


  root.renderBurn = {
    renderSessionUsageRibbon,
    renderUsageReport,
    renderAuditPanel,
    renderUpdateRadar,
    renderQuotaAlerts,
  };
})();
