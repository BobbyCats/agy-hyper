(() => {
  const {
    $,
    apiFetch,
    copyTextReliable,
    initCustomSelect,
    initCustomTooltips,
    initThemeSync,
    isDark,
    showToast,
    t,
  } = window.HyperDeck.api;
  const { renderFullContextChart, renderHeroChart, renderUsageChart, renderWaterfallChart, resizeAllCharts } = window.HyperDeck.charts;
  const { renderBurnPetControls, renderAuditPanel, renderLiveRadar, renderSessionsView, renderSnapshot, renderUsageReport, renderWarmthMeter } = window.HyperDeck.render;

  const SUPPORTED_LANGS = ['en', 'zh-CN', 'ja'];
  const CURRENCIES = ['USD', 'CNY', 'JPY', 'EUR', 'GBP', 'HKD', 'SGD', 'KRW'];
  const state = {
    lastSnap: null,
    lastUsage: null,
    lastAudit: null,
    lastSessions: null,
    lastRadar: null,
    radarRecentOpen: false,
    openDiffs: {},
    rollbackChecks: new Map(),
    tab: 'live',
    liveView: 'dashboard',
    quota: null,
    shareLang: localStorage.getItem('agy-hyper-share-lang') || 'en',
    savedShare: null,
    heroTab: 'context',
    selectedConvId: '',
    sessionsQuery: '',
    sessionsClient: 'all',
    sessionsGroup: '',
    sessionsDays: 0,
    sessionsSort: 'updated',
    usageWindow: localStorage.getItem('agy-hyper-uwin') || '7d',
    usageMetric: localStorage.getItem('agy-hyper-umetric') || 'cost',
    sharePreviewOpen: false,
    updateBannerOpen: false,
    updateApplying: false,
    forceShowUpdate: false,
  };
  let pollInFlight = false;
  let pollSeq = 0;
  let sessionsInFlight = false;
  let sessionsSeq = 0;
  let lastSessionsFetchMs = 0;
  let searchDebounceTimer = null;
  let imeComposing = false;
  let usageInFlight = false;
  let usageSeq = 0;
  let lastUsageFetchMs = 0;
  let auditInFlight = false;
  let auditSeq = 0;
  let lastAuditFetchMs = 0;
  let sharePreviewSeq = 0;
  let sharePreviewObjectUrl = '';
  let radarInFlight = false;
  let lastConsumedFocusSeq = 0;

  function selectSession(convId) {
    state.selectedConvId = convId || '';
    poll(true);
  }

  async function toggleTxDiff(txId) {
    if (!txId) return;
    if (state.openDiffs[txId]) {
      delete state.openDiffs[txId];
      render();
      return;
    }
    state.openDiffs[txId] = { loading: true };
    render();
    try {
      const r = await apiFetch(`/api/tx/diff?txId=${encodeURIComponent(txId)}`, { method: 'GET' }).then((x) => x.json());
      if (state.openDiffs[txId]) {
        state.openDiffs[txId] = r?.ok ? { loading: false, data: r.diff } : { loading: false, error: r?.error || 'diff unavailable' };
        render();
      }
    } catch (e) {
      if (state.openDiffs[txId]) {
        state.openDiffs[txId] = { loading: false, error: String(e?.message || e) };
        render();
      }
    }
  }

  async function pollAudit(force = false) {
    if (state.tab !== 'burn') return;
    if (auditInFlight && !force) return;
    if (!force && state.lastAudit && Date.now() - lastAuditFetchMs < 30000) {
      renderAuditPanel(state.lastAudit);
      return;
    }
    auditInFlight = true;
    const seq = ++auditSeq;
    try {
      const days = state.usageWindow === '24h' ? 1 : state.usageWindow === '7d' ? 7 : state.usageWindow === '30d' ? 30 : 90;
      const tz = -new Date().getTimezoneOffset();
      const rep = await apiFetch(`/api/audit?days=${days}&tzOffsetMins=${tz}`, { method: 'GET' }).then((r) => r.json());
      if (seq === auditSeq && rep && !rep.error) {
        state.lastAudit = rep;
        lastAuditFetchMs = Date.now();
        renderAuditPanel(rep);
      }
    } catch {
      // keep previous audit intact
    } finally {
      if (seq === auditSeq) auditInFlight = false;
    }
  }

  async function fetchAuditSvgPayload() {
    const days = state.usageWindow === '24h' ? 1 : state.usageWindow === '7d' ? 7 : state.usageWindow === '30d' ? 30 : 90;
    const tz = -new Date().getTimezoneOffset();
    const theme = isDark() ? 'dark' : 'light';
    const res = await apiFetch(`/api/audit/svg?days=${days}&theme=${theme}&tzOffsetMins=${tz}`, { method: 'GET' });
    const svgText = await res.text();
    if (!svgText.trim().startsWith('<svg')) {
      throw new Error('invalid SVG response');
    }
    return { days, theme, svgText };
  }

  function triggerBlobDownload(blob, filename) {
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = filename;
    document.body.appendChild(a);
    a.click();
    a.remove();
    setTimeout(() => URL.revokeObjectURL(url), 1500);
  }

  async function renderSvgToPngBlob(svgText, cardW, cardH, outW, outH, theme) {
    const svgBlob = new Blob([svgText], { type: 'image/svg+xml;charset=utf-8' });
    const svgUrl = URL.createObjectURL(svgBlob);
    try {
      const img = await new Promise((resolve, reject) => {
        const el = new Image();
        el.onload = () => resolve(el);
        el.onerror = () => reject(new Error('failed to decode SVG for PNG export'));
        el.src = svgUrl;
      });
      const canvas = document.createElement('canvas');
      canvas.width = outW;
      canvas.height = outH;
      const ctx = canvas.getContext('2d');
      if (!ctx) throw new Error('canvas 2d context unavailable');
      ctx.fillStyle = theme === 'dark' ? '#060911' : '#E2E8F0';
      ctx.fillRect(0, 0, canvas.width, canvas.height);
      const scale = Math.min(2, outW / cardW, outH / cardH);
      const drawW = Math.round(cardW * scale);
      const drawH = Math.round(cardH * scale);
      const dx = Math.round((outW - drawW) / 2);
      const dy = Math.round((outH - drawH) / 2);
      ctx.drawImage(img, dx, dy, drawW, drawH);
      return await new Promise((resolve, reject) => {
        canvas.toBlob((b) => (b ? resolve(b) : reject(new Error('PNG encoding failed'))), 'image/png');
      });
    } finally {
      URL.revokeObjectURL(svgUrl);
    }
  }

  function shareOptions() {
    const days = { '24h': 1, '7d': 7, '30d': 30, '90d': 90 }[state.usageWindow] || 7;
    return { days, theme: isDark() ? 'dark' : 'light', lang: state.shareLang,
      tzOffsetMins: -new Date().getTimezoneOffset() };
  }

  async function fetchShareCardPayload(options = shareOptions()) {
    const url = '/api/audit/share-card?' + new URLSearchParams(options);
    const data = await apiFetch(url, { method: 'GET' }).then((r) => r.json());
    if (!data?.ok || !data?.svg || !String(data.svg).trim().startsWith('<svg')) {
      throw new Error(data?.error || 'share card unavailable');
    }
    return data;
  }

  function syncShareLanguage() {
    document.querySelectorAll('[data-card-lang]').forEach((button) => {
      const active = button.dataset.cardLang === state.shareLang;
      button.classList.toggle('active', active);
      button.setAttribute('aria-pressed', String(active));
    });
  }

  function syncSharePreviewButton() {
    const btn = $('btn-preview-share-card');
    if (btn) {
      btn.textContent = state.sharePreviewOpen ? t('usage.share_preview_hide') : t('usage.share_preview');
    }
  }

  async function refreshSharePreview() {
    if (!state.sharePreviewOpen) return;
    const box = $('share-card-preview-box');
    const loading = $('share-card-preview-loading');
    const img = $('share-card-preview-img');
    if (!box || !loading || !img) return;
    const seq = ++sharePreviewSeq;
    box.classList.remove('hidden');
    loading.textContent = t('usage.share_preview_loading');
    loading.classList.remove('hidden');
    img.classList.add('hidden');
    try {
      const data = await fetchShareCardPayload();
      if (seq !== sharePreviewSeq || !state.sharePreviewOpen) return;
      if (sharePreviewObjectUrl) {
        URL.revokeObjectURL(sharePreviewObjectUrl);
        sharePreviewObjectUrl = '';
      }
      const blob = new Blob([data.svg], { type: 'image/svg+xml;charset=utf-8' });
      sharePreviewObjectUrl = URL.createObjectURL(blob);
      img.src = sharePreviewObjectUrl;
      loading.classList.add('hidden');
      img.classList.remove('hidden');
    } catch (e) {
      if (seq !== sharePreviewSeq) return;
      loading.classList.add('hidden');
      img.classList.add('hidden');
      loading.textContent = t('deck.preview_unavailable');
      loading.classList.remove('hidden');
    }
  }

  function toggleSharePreview() {
    const box = $('share-card-preview-box');
    state.sharePreviewOpen = !state.sharePreviewOpen;
    syncSharePreviewButton();
    if (!state.sharePreviewOpen) {
      sharePreviewSeq++;
      if (box) box.classList.add('hidden');
      if (sharePreviewObjectUrl) {
        URL.revokeObjectURL(sharePreviewObjectUrl);
        sharePreviewObjectUrl = '';
      }
      return;
    }
    refreshSharePreview();
  }

  async function postJson(url, body) {
    const result = await apiFetch(url, { method: 'POST', headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(body) }).then((response) => response.json());
    if (!result?.ok) throw new Error(result?.error || 'Request failed');
    return result;
  }

  async function sharePng(options) {
    const card = await fetchShareCardPayload(options);
    return renderSvgToPngBlob(card.svg, card.svg_width || 920, card.svg_height || 500,
      card.png_width || 1920, card.png_height || 1080, options.theme);
  }

  function encodePng(blob) {
    return new Promise((resolve, reject) => {
      const reader = new FileReader();
      reader.onerror = () => reject(reader.error);
      reader.onload = () => resolve(String(reader.result).split(',')[1]);
      reader.readAsDataURL(blob);
    });
  }

  async function exportShareCard(button, format, copy = false) {
    if (button.disabled) return;
    button.disabled = true;
    const options = shareOptions();
    try {
      let pngBase64;
      if (format === 'png') {
        const png = sharePng(options);
        png.catch(() => {});
        if (copy && navigator.clipboard?.write && window.ClipboardItem) {
          try {
            await navigator.clipboard.write([new ClipboardItem({ 'image/png': png })]);
            showToast(t('deck.copied'));
            return;
          } catch {
            // Some webviews deny clipboard images. Save the same PNG instead.
          }
        }
        pngBase64 = await encodePng(await png);
      }
      const receipt = await postJson('/api/audit/share-card/save', { ...options, format, pngBase64 });
      state.savedShare = receipt;
      renderShareReceipt();
      showToast(t(copy ? 'deck.copy_saved' : 'deck.saved', { path: receipt.path }));
    } catch (error) {
      showToast(t('usage.toast_audit_err', { err: error.message }));
    } finally {
      button.disabled = false;
    }
  }

  function renderShareReceipt() {
    if (!state.savedShare) return;
    $('share-saved-path').textContent = t('deck.saved', { path: state.savedShare.path });
    $('share-receipt').classList.remove('hidden');
  }

  async function exportAuditSvg() {
    const btn = $('btn-export-audit');
    if (!btn || btn.disabled) return;
    btn.disabled = true;
    const prev = btn.textContent;
    btn.textContent = t('usage.exporting_card');
    try {
      const { days, theme, svgText } = await fetchAuditSvgPayload();
      const blob = new Blob([svgText], { type: 'image/svg+xml;charset=utf-8' });
      triggerBlobDownload(blob, `agy-hyper-audit-${days}d-${theme}.svg`);
      showToast(t('usage.toast_audit_ok'));
    } catch (e) {
      showToast(t('usage.toast_audit_err', { err: String(e?.message || e) }));
    } finally {
      btn.disabled = false;
      btn.textContent = prev;
    }
  }

  async function exportAuditPng() {
    const btn = $('btn-export-audit-png');
    if (!btn || btn.disabled) return;
    btn.disabled = true;
    const prev = btn.textContent;
    btn.textContent = t('usage.exporting_card');
    try {
      const { days, theme, svgText } = await fetchAuditSvgPayload();
      const svgBlob = new Blob([svgText], { type: 'image/svg+xml;charset=utf-8' });
      const svgUrl = URL.createObjectURL(svgBlob);
      try {
        const img = await new Promise((resolve, reject) => {
          const el = new Image();
          el.onload = () => resolve(el);
          el.onerror = () => reject(new Error('failed to decode SVG for PNG export'));
          el.src = svgUrl;
        });
        const scale = 2;
        const pad = 20;
        const cardW = 920;
        const cardH = 560;
        const canvas = document.createElement('canvas');
        canvas.width = (cardW + pad * 2) * scale;
        canvas.height = (cardH + pad * 2) * scale;
        const ctx = canvas.getContext('2d');
        if (!ctx) throw new Error('canvas 2d context unavailable');
        ctx.fillStyle = theme === 'dark' ? '#060911' : '#E2E8F0';
        ctx.fillRect(0, 0, canvas.width, canvas.height);
        ctx.drawImage(img, pad * scale, pad * scale, cardW * scale, cardH * scale);
        const pngBlob = await new Promise((resolve, reject) => {
          canvas.toBlob((b) => (b ? resolve(b) : reject(new Error('PNG encoding failed'))), 'image/png');
        });
        triggerBlobDownload(pngBlob, `agy-hyper-audit-${days}d-${theme}.png`);
        showToast(t('usage.toast_audit_png_ok'));
      } finally {
        URL.revokeObjectURL(svgUrl);
      }
    } catch (e) {
      showToast(t('usage.toast_audit_err', { err: String(e?.message || e) }));
    } finally {
      btn.disabled = false;
      btn.textContent = prev;
    }
  }

  let petSaving = false;
  let petPrefs;
  let petReading = false;
  let petWriteVersion = 0;
  let petReadFailed = false;
  let quotaPending = false;
  let quotaCheckedAt = 0;

  function petIsEnabled() {
    const snapshot = state.lastSnap?.config?.burn_pet_enabled;
    return state.tab === 'burn' ? (petPrefs?.enabled ?? Boolean(snapshot)) : (snapshot ?? petPrefs?.enabled ?? false);
  }

  function renderPet() {
    const enabled = petIsEnabled();
    const hint = t(enabled ? 'deck.pet_on' : 'deck.pet_off');
    for (const id of ['btn-pet-top', 'btn-pet-engine']) {
      const button = $(id);
      button.disabled = petSaving || (!petPrefs && !state.lastSnap?.config);
      button.setAttribute('aria-pressed', String(enabled));
      button.setAttribute('aria-label', hint);
      button.dataset.tip = hint;
    }
    $('btn-pet-engine').textContent = hint;
    if (state.tab === 'burn') renderBurnPetControls(petPrefs, petSaving, petReadFailed, savePet);
  }

  async function pollPets() {
    if (petReading || petSaving || state.tab !== 'burn') return;
    petReading = true;
    const version = petWriteVersion;
    try {
      const prefs = await apiFetch('/api/pets', { method: 'GET' }).then((response) => response.json());
      if (!prefs.ok) throw new Error(prefs.error);
      if (version === petWriteVersion) {
        petPrefs = prefs;
        petReadFailed = false;
      }
    } catch {
      if (version === petWriteVersion) petReadFailed = true;
    } finally {
      petReading = false;
      renderPet();
    }
  }

  function togglePet() {
    return savePet({ enabled: !petIsEnabled() });
  }

  async function savePet(change) {
    if (petSaving) return;
    petSaving = true;
    petWriteVersion += 1;
    renderPet();
    try {
      petPrefs = await postJson('/api/burn-pet', change);
      if (state.lastSnap?.config) state.lastSnap.config.burn_pet_enabled = petPrefs.enabled;
      petReadFailed = false;
    } catch {
      showToast(t('deck.pet_failed'));
    } finally {
      petSaving = false;
      renderPet();
    }
  }

  async function pollQuota(force = false) {
    if (quotaPending || (!force && Date.now() - quotaCheckedAt < 180000)) return;
    quotaPending = true;
    $('quota-refresh').disabled = true;
    renderQuotaStatus();
    try {
      state.quota = await apiFetch('/api/quota/live' + (force ? '?force=1' : ''), { method: 'GET' })
        .then((response) => response.json());
    } catch {
      state.quota = { available: false, reason: 'command_failed' };
    } finally {
      quotaCheckedAt = Date.now();
      quotaPending = false;
      $('quota-refresh').disabled = false;
      renderQuotaStatus();
    }
  }

  function renderQuotaStatus() {
    const result = state.quota;
    const preview = $('quota-teaser');
    const results = $('quota-results');
    const bucketText = (bucket) => {
      const hours = Math.max(0, (bucket.resetAt - Date.now()) / 3600000);
      if (!hours || bucket.runwayHours == null) return t('deck.runway_unknown');
      const runway = Math.max(0, bucket.runwayHours - (Date.now() - result.fetchedAt) / 3600000);
      return t(runway < hours ? 'deck.runway_risk' : 'deck.runway_ok', { hours: runway.toFixed(1) });
    };
    const fragment = document.createDocumentFragment();
    const line = (parent, tag, text, className) => {
      const element = document.createElement(tag);
      if (className) element.className = className;
      element.textContent = text;
      parent.append(element);
      return element;
    };
    if (result?.available && result.buckets?.length) {
      const lang = window.i18next?.language || 'en';
      const buckets = result.buckets;
      const soonest = [...buckets].sort((a, b) => a.remainingPct - b.remainingPct)[0];
      const name = (bucket) => [...new Set([bucket.familyLabel, bucket.label].filter(Boolean))].join(' · ');
      preview.textContent = `${name(soonest)} · ${soonest.remainingPct.toFixed(0)}% · ${bucketText(soonest)} →`;
      for (const bucket of buckets) {
        const row = line(fragment, 'div', '', 'quota-bucket');
        const cycle = bucket.cycleHours === 168 ? t('deck.weekly') : bucket.cycleHours === 5 ? t('deck.five_hour') : bucket.mode;
        line(row, 'strong', [name(bucket), cycle, `${bucket.remainingPct.toFixed(1)}%`].filter(Boolean).join(' · '));
        const meter = document.createElement('progress');
        meter.max = 100;
        meter.value = bucket.remainingPct;
        meter.setAttribute('aria-label', name(bucket));
        row.append(meter);
        line(row, 'div', bucket.resetAt == null ? t('deck.reset_unknown') : t('deck.reset', {
          time: new Date(bucket.resetAt).toLocaleString(lang),
          hours: Math.max(0, (bucket.resetAt - Date.now()) / 3600000).toFixed(1),
        }), 'usage-footnote');
        line(row, 'div', bucketText(bucket));
        if (bucket.dayRate && bucket.weekRate) {
          const rates = new Intl.NumberFormat(lang, { maximumFractionDigits: 1 });
          const usd = new Intl.NumberFormat(lang, { style: 'currency', currency: 'USD' });
          line(row, 'div', t('deck.pace', {
            day: rates.format(bucket.dayRate.tokensPerHour), week: rates.format(bucket.weekRate.tokensPerHour),
            dayCost: usd.format(bucket.dayRate.costUsdPerHour), weekCost: usd.format(bucket.weekRate.costUsdPerHour),
          }), 'usage-footnote');
        }
      }
      line(fragment, 'p', t('deck.wallet', { credits: result.credits ?? '—', resets: result.bankedResets }));
    } else {
      preview.textContent = t('deck.quota_heading') + ' →';
      const reasons = ['missing', 'auth', 'timeout', 'command_failed', 'schema'];
      const reason = reasons.includes(result?.reason) ? result.reason : 'command_failed';
      line(fragment, 'p', result ? t('deck.quota_' + reason) : t('deck.quota_loading'), 'usage-footnote');
    }
    const flags = result?.attribution;
    if (flags) {
      const wrap = line(fragment, 'div', '', 'quota-attribution');
      const pct = (turns) => Math.round(turns * 100 / flags.turns);
      line(wrap, 'strong', t('deck.attribution'));
      line(wrap, 'p', t('deck.attribution_ranges', {
        productive: `${pct(flags.turns - flags.flaggedMax)}–${pct(flags.turns - flags.flaggedMin)}%`,
        flagged: `${pct(flags.flaggedMin)}–${pct(flags.flaggedMax)}%`,
      }));
      const bar = line(wrap, 'div', '', 'quota-attribution-bar');
      for (const [className, size] of [
        ['quota-clean', flags.turns - flags.flaggedMax],
        ['quota-overlap', flags.flaggedMax - flags.flaggedMin],
        ['quota-flagged', flags.flaggedMin],
      ]) {
        const segment = line(bar, 'span', '', className);
        segment.style.flexGrow = String(size);
      }
      line(wrap, 'p', t('deck.attribution_detail', flags), 'usage-footnote');
    }
    results.replaceChildren(fragment);
  }

  function render() {
    renderPet();
    renderShareReceipt();
    if (state.lastSnap) renderSnapshot(state.lastSnap, state, triggerRollback, selectSession, toggleTxDiff);
    if (state.lastRadar) renderLiveRadar(state.lastRadar, state, sessionHandlers);
    if (state.tab === 'live' && state.liveView === 'sessions') {
      renderSessionsView(state.lastSessions, state, sessionHandlers);
    }
    if (state.lastUsage && state.tab === 'burn') {
      renderUsageReport(state.lastUsage, state);
    }
    if (state.lastAudit && state.tab === 'burn') {
      renderAuditPanel(state.lastAudit);
    }
  }

  function resizeVisibleCharts() {
    requestAnimationFrame(() => {
      resizeAllCharts();
      try {
        if (state.tab === 'live' && state.liveView === 'dashboard' && state.lastSnap) {
          renderHeroChart(state.lastSnap, state.heroTab);
          renderWaterfallChart(state.lastSnap.benchmark);
          renderFullContextChart(state.lastSnap);
        } else if (state.tab === 'burn' && state.lastUsage) {
          renderUsageChart(state.lastUsage, state.usageMetric);
        }
      } catch {
        // keep UI interactive
      }
    });
  }

  function detectInitialLang() {
    const qsLang = new URLSearchParams(location.search).get('lang');
    if (qsLang && SUPPORTED_LANGS.includes(qsLang)) return qsLang;
    const saved = localStorage.getItem('agy-hyper-lang');
    if (saved && SUPPORTED_LANGS.includes(saved)) return saved;
    const nav = (navigator.language || 'en').toLowerCase();
    if (nav.startsWith('zh')) return 'zh-CN';
    if (nav.startsWith('ja')) return 'ja';
    return 'en';
  }

  function applyStaticTranslations() {
    if (window.i18next?.language) document.documentElement.lang = window.i18next.language;
    document.querySelectorAll('[data-i18n]').forEach((el) => {
      el.textContent = t(el.dataset.i18n);
    });
    document.querySelectorAll('[data-i18n-aria]').forEach((el) => {
      el.setAttribute('aria-label', t(el.dataset.i18nAria));
    });
    document.querySelectorAll('[data-i18n-placeholder]').forEach((el) => {
      el.setAttribute('placeholder', t(el.dataset.i18nPlaceholder));
    });
  }

  function syncLangButtons() {
    const cur = window.i18next?.language || 'en';
    document.documentElement.lang = cur;
    document.querySelectorAll('.lang-btn[data-lang]').forEach((b) => {
      b.classList.toggle('active', b.dataset.lang === cur);
    });
  }

  async function initI18n() {
    const resources = {};
    if (window.__HYPER_LOCALES__ && typeof window.__HYPER_LOCALES__ === 'object') {
      for (const lng of SUPPORTED_LANGS) {
        resources[lng] = { translation: window.__HYPER_LOCALES__[lng] || {} };
      }
    } else {
      await Promise.all(
        SUPPORTED_LANGS.map(async (lng) => {
          try {
            const data = await apiFetch(`/locales/${lng}.json`, { method: 'GET' }).then((r) => r.json());
            resources[lng] = { translation: data };
          } catch {
            resources[lng] = { translation: {} };
          }
        })
      );
    }
    if (window.i18next) {
      await window.i18next.init({
        lng: detectInitialLang(),
        fallbackLng: 'en',
        resources,
        interpolation: { escapeValue: false },
      });
    }
    applyStaticTranslations();
    syncLangButtons();
  }

  function ackRadarItem(cid) {
    if (!cid) return;
    apiFetch('/api/radar/ack', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ conversation_id: cid }),
    }).catch(() => {});
  }

  function jumpToAgyConversation(cid, splitRight = false) {
    if (!cid) return;
    ackRadarItem(cid);
    state.selectedConvId = cid;
    try {
      if (window.sidecar?.ui?.toggleConversation) {
        const opts = splitRight ? { openSidePanel: true, split: 'right' } : { openSidePanel: true };
        window.sidecar.ui.toggleConversation(cid, opts);
        showToast(t('sessions.jumped_agy', { id: cid.slice(0, 8) }));
      }
    } catch {
      // fallback to telemetry selection when outside Antigravity host
    }
    poll(true);
    pollRadar(true);
  }

  const sessionHandlers = {
    onSelectGroup: (groupName) => {
      state.sessionsGroup = groupName || '';
      pollSessions(true);
    },
    onCopyId: async (sid) => {
      if (!sid) return;
      const ok = await copyTextReliable(sid);
      if (ok) showToast(t('sessions.copied_id', { id: sid.slice(0, 8) }));
    },
    onInspectAgy: (cid) => {
      if (!cid) return;
      ackRadarItem(cid);
      state.selectedConvId = cid;
      setDeckTab('live', 'dashboard');
      poll(true);
    },
    onJumpAgy: (cid, ev) => {
      const splitRight = Boolean(ev?.altKey || ev?.metaKey);
      jumpToAgyConversation(cid, splitRight);
    },
    onOpenCodex: async (uri, shortId, fullId = '') => {
      if (!uri) return;
      if (fullId) ackRadarItem(fullId);
      showToast(t('sessions.opened_codex', { id: shortId || '' }));
      const r = await apiFetch('/api/sessions/open', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ uri }),
      })
        .then((x) => x.json())
        .catch(() => ({ ok: false }));
      if (!r?.ok) {
        try {
          window.open(uri, '_blank', 'noopener,noreferrer');
        } catch {
          // ignore
        }
      }
      pollRadar(true);
    },
    onJumpRadarItem: (item, ev) => {
      if (!item?.id) return;
      if (item.client === 'codex') {
        const uri = item.open_url || `codex://threads/${item.id}`;
        sessionHandlers.onOpenCodex(uri, item.id.slice(0, 8), item.id);
      } else {
        const splitRight = Boolean(ev?.altKey || ev?.metaKey);
        jumpToAgyConversation(item.id, splitRight);
      }
    },
  };

  async function pollRadar(force = false) {
    if (radarInFlight && !force) return;
    radarInFlight = true;
    try {
      const rep = await apiFetch('/api/radar?recent=6', { method: 'GET' }).then((r) => r.json());
      if (rep && rep.ok !== false && !rep.error) {
        state.lastRadar = rep;
        if (rep.ui_language && rep.ui_language !== 'auto' && SUPPORTED_LANGS.includes(rep.ui_language) && window.i18next?.language !== rep.ui_language) {
          window.i18next.changeLanguage(rep.ui_language).then(() => {
            localStorage.setItem('agy-hyper-lang', rep.ui_language);
            applyStaticTranslations();
            syncLangButtons();
            render();
          });
        }
        renderLiveRadar(rep, state, sessionHandlers);
        const freq = rep.focus_request;
        if (freq && freq.seq > lastConsumedFocusSeq && freq.conversation_id) {
          lastConsumedFocusSeq = freq.seq;
          apiFetch('/api/radar/focus', {
            method: 'POST',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify({ consume_seq: freq.seq }),
          }).catch(() => {});
          if (freq.client === 'agy' && window.sidecar?.ui?.toggleConversation) {
            const opts = freq.split === 'right' ? { openSidePanel: true, split: 'right' } : { openSidePanel: true };
            window.sidecar.ui.toggleConversation(freq.conversation_id, opts);
            state.selectedConvId = freq.conversation_id;
            poll(true);
          }
        }
      }
    } catch {
      // keep previous radar state
    } finally {
      radarInFlight = false;
    }
  }

  async function pollSessions(force = false) {
    if (state.tab !== 'live' || state.liveView !== 'sessions') return;
    if (sessionsInFlight && !force) return;
    if (!force && state.lastSessions && Date.now() - lastSessionsFetchMs < 8000) {
      renderSessionsView(state.lastSessions, state, sessionHandlers);
      return;
    }
    const seq = ++sessionsSeq;
    sessionsInFlight = true;
    if (!state.lastSessions) {
      renderSessionsView(null, state, sessionHandlers);
    }
    try {
      const q = new URLSearchParams();
      if (state.sessionsQuery) q.set('q', state.sessionsQuery);
      q.set('client', state.sessionsClient);
      if (state.sessionsGroup) q.set('group', state.sessionsGroup);
      if (state.sessionsDays > 0) q.set('days', String(state.sessionsDays));
      q.set('sort', state.sessionsSort);
      q.set('limit', '150');
      const rep = await apiFetch(`/api/sessions?${q.toString()}`, { method: 'GET' }).then((r) => r.json());
      if (seq !== sessionsSeq) return;
      if (rep && rep.ok !== false && !rep.error) {
        state.lastSessions = rep;
        lastSessionsFetchMs = Date.now();
        renderSessionsView(rep, state, sessionHandlers);
      }
    } catch {
      // keep previous list intact
    } finally {
      if (seq === sessionsSeq) sessionsInFlight = false;
    }
  }

  const deckTabs = ['live', 'burn', 'rewind', 'engine'];
  const deckLinks = new Map([
    ['simple', 'live'], ['sessions', 'live'], ['pro', 'burn'], ['usage', 'burn'],
    ['security', 'rewind'], ['waterfall', 'live'], ['context', 'live'],
  ]);

  function setDeckTab(tab, liveView = state.liveView, persist = true) {
    if (!deckTabs.includes(tab)) return;
    state.tab = tab;
    state.liveView = liveView;
    if (persist) localStorage.setItem('agy-hyper-deck-tab', tab);
    const live = tab === 'live';
    $('live-controls').classList.toggle('hidden', !live);
    $('view-live').classList.toggle('hidden', !live || liveView !== 'dashboard');
    $('view-sessions').classList.toggle('hidden', !live || liveView !== 'sessions');
    $('view-tools').classList.toggle('hidden', live);
    $('quota-panel').classList.toggle('hidden', tab !== 'burn');
    deckTabs.slice(1).forEach((name) => $('view-' + name).classList.toggle('hidden', tab !== name));
    document.querySelectorAll('[data-deck-tab], [data-live-view]').forEach((button) => {
      const active = button.dataset.deckTab === tab || button.dataset.liveView === liveView;
      button.classList.toggle('active', active);
      button.setAttribute('aria-pressed', String(active));
    });
    if (state.tab === 'burn') {
      pollPets();
      pollUsage();
      pollAudit();
      if (!state.sharePreviewOpen) {
        state.sharePreviewOpen = true;
        syncSharePreviewButton();
        refreshSharePreview();
      }
    }
    if (live && liveView === 'sessions') pollSessions();
    if (live || tab === 'burn') { renderQuotaStatus(); pollQuota(); }
    render();
    resizeVisibleCharts();
  }

  function setHeroTab(tab) {
    state.heroTab = tab;
    document.querySelectorAll('.kpi-tab[data-herotab]').forEach((btn) => {
      const active = btn.dataset.herotab === tab;
      btn.classList.toggle('active', active);
      btn.setAttribute('aria-selected', String(active));
    });
    if (state.lastSnap) {
      try { renderHeroChart(state.lastSnap, tab); } catch { /* ignore */ }
    }
  }

  async function pollUsage(force = false) {
    if (state.tab !== 'burn') return;
    if (usageInFlight && !force) return;
    if (!force && state.lastUsage && state.lastUsage.window === state.usageWindow && Date.now() - lastUsageFetchMs < 15000) {
      renderUsageReport(state.lastUsage, state);
      return;
    }
    const seq = ++usageSeq;
    usageInFlight = true;
    try {
      const q = new URLSearchParams();
      q.set('window', state.usageWindow);
      q.set('tzOffsetMins', String(-new Date().getTimezoneOffset()));
      if (force) q.set('forceSync', '1');
      const rep = await apiFetch(`/api/usage?${q.toString()}`, { method: 'GET' }).then((r) => r.json());
      if (seq !== usageSeq) return;
      if (!rep.error) {
        state.lastUsage = rep;
        lastUsageFetchMs = Date.now();
        renderUsageReport(rep, state);
      }
    } catch {
      // keep previous usage view intact
    } finally {
      if (seq === usageSeq) usageInFlight = false;
    }
  }

  async function changeCurrency(code) {
    const r = await apiFetch('/api/currency', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ currency: code }),
    }).then((x) => x.json()).catch(() => ({ ok: false }));
    if (r.ok) {
      showToast(t('usage.toast_currency', { ccy: code }));
      lastUsageFetchMs = 0;
      poll(true);
      if (state.tab === 'burn') {
        pollUsage(true);
      }
    } else {
      showToast(t('usage.toast_currency_err', { err: r.error || 'error' }));
    }
  }

  async function syncLiveFx() {
    const btn = $('btn-sync-fx');
    if (!btn || btn.disabled) return;
    btn.disabled = true;
    const prev = btn.textContent;
    btn.textContent = t('usage.syncing_fx');
    try {
      const r = await apiFetch('/api/fx/sync', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: '{}',
      }).then((x) => x.json()).catch(() => ({ ok: false, error: 'network error' }));
      if (r.ok) {
        const ccy = state.lastUsage?.currency || state.lastSnap?.config?.display_currency || 'USD';
        const rate = r.rates?.[ccy] ?? 1;
        const detail = ccy === 'USD' ? r.provider : `1 USD = ${Number(rate).toFixed(2)} ${ccy}`;
        showToast(t('usage.toast_fx_ok', { detail }));
        lastUsageFetchMs = 0;
        poll(true);
        pollUsage(true);
      } else {
        showToast(t('usage.toast_fx_err', { err: r.error || 'offline' }));
      }
    } finally {
      btn.disabled = false;
      btn.textContent = prev;
    }
  }

  async function checkUpdateNow() {
    const btn = $('btn-check-update');
    if (!btn || btn.disabled) return;
    btn.disabled = true;
    btn.textContent = t('update.checking');
    try {
      const r = await apiFetch('/api/update/status?force=1', { method: 'GET' })
        .then((x) => x.json())
        .catch((e) => ({ ok: false, error: String(e?.message || e) }));
      if (r?.ok) {
        const { ok: _ok, ...nextUpdateState } = r;
        if (state.lastSnap) state.lastSnap.update_state = nextUpdateState;
        const latest = String(r.latest_version || '').replace(/^v/i, '');
        if (r.update_available && latest) {
          state.forceShowUpdate = true;
          state.updateBannerOpen = true;
          render();
          showToast(t('update.toast_available', { version: latest }));
        } else if (r.last_error) {
          render();
          showToast(t('update.toast_check_err', { err: r.last_error }));
        } else {
          render();
          showToast(t('update.toast_up_to_date', { version: r.current_version || '0.6.3' }));
        }
      } else {
        showToast(t('update.toast_check_err', { err: r?.error || 'error' }));
      }
    } finally {
      btn.disabled = false;
      btn.textContent = t('engine.btn_check_update');
    }
  }

  async function applyReleaseUpdateNow() {
    if (state.updateApplying) return;
    const latest = String(state.lastSnap?.update_state?.latest_version || '').replace(/^v/i, '') || 'latest';
    state.updateApplying = true;
    render();
    showToast(t('update.toast_applying', { version: latest }));
    try {
      const r = await apiFetch('/api/update/apply', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: '{}',
      })
        .then((x) => x.json())
        .catch((e) => ({ ok: false, error: String(e?.message || e) }));
      if (r?.ok) {
        const installed = String(r.result?.installed_version || latest).replace(/^v/i, '');
        state.updateApplying = false;
        state.updateBannerOpen = false;
        state.forceShowUpdate = false;
        if (state.lastSnap?.update_state) {
          state.lastSnap.update_state.update_available = false;
          state.lastSnap.update_state.current_version = installed;
        }
        render();
        showToast(t('update.toast_applied', { version: installed }));
        poll(true);
        if (r.restarting) {
          setTimeout(() => {
            try { location.reload(); } catch { /* ignore */ }
          }, 1200);
        }
      } else {
        state.updateApplying = false;
        render();
        showToast(t('update.toast_apply_err', { err: r?.error || 'error' }));
      }
    } catch (e) {
      state.updateApplying = false;
      render();
      showToast(t('update.toast_apply_err', { err: String(e?.message || e) }));
    }
  }

  async function dismissReleaseUpdateBanner() {
    const latest = String(state.lastSnap?.update_state?.latest_version || '').replace(/^v/i, '');
    state.updateBannerOpen = false;
    state.forceShowUpdate = false;
    if (state.lastSnap?.update_state && latest) {
      state.lastSnap.update_state.dismissed_version = latest;
    }
    render();
    const r = await apiFetch('/api/update/dismiss', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ version: latest }),
    })
      .then((x) => x.json())
      .catch(() => ({ ok: false }));
    if (r?.ok && state.lastSnap) {
      const { ok: _ok, ...nextUpdateState } = r;
      state.lastSnap.update_state = nextUpdateState;
      render();
    }
    if (latest) {
      showToast(t('update.toast_dismissed', { version: latest }));
    }
  }

  async function triggerRollback(txId, action = 'check') {
    const checks = state.rollbackChecks;
    if (checks.get(txId)?.pending) return;
    if (action === 'cancel') {
      checks.delete(txId);
      render();
      return;
    }
    if (action === 'force' && !checks.get(txId)?.requires_force) return;
    checks.set(txId, { pending: true });
    render();
    try {
      if (action === 'check') {
        const check = await postJson('/api/rollback', { tx_id: txId, preflight: true });
        if (!check.result?.preflight) throw new Error(t('deck.rewind_unavailable'));
        if (check.result.requires_force) {
          checks.set(txId, check.result);
          return;
        }
      }
      const out = await postJson('/api/rollback', { tx_id: txId, force: action === 'force' });
      const result = out.result || {};
      if (result.skipped_or_conflicts?.length) {
        showToast(t('shield.toast_conflict', { msg: result.skipped_or_conflicts[0] }));
      } else {
        const count = (result.restored_files || []).length + (result.removed_created_files || []).length;
        showToast(t('shield.toast_restored', { count, tx: txId }));
      }
      await poll(true);
    } catch (error) {
      showToast(t('shield.toast_rb_err', { err: error.message }));
    } finally {
      if (checks.get(txId)?.pending) checks.delete(txId);
      render();
    }
  }

  async function poll(force = false) {
    if (pollInFlight && !force) return;
    const seq = ++pollSeq;
    pollInFlight = true;
    try {
      const sp = new URLSearchParams(location.search);
      const q = new URLSearchParams();
      if (state.selectedConvId) q.set('conversationId', state.selectedConvId);
      if (sp.get('transcriptPath')) q.set('transcriptPath', sp.get('transcriptPath'));
      const url = q.toString() ? `/api/snapshot?${q.toString()}` : '/api/snapshot';
      const snap = await apiFetch(url, { method: 'GET' }).then((r) => r.json());
      if (seq !== pollSeq) return;
      if (!snap.error) {
        state.lastSnap = snap;
        render();
      }
    } catch {
      if (seq === pollSeq) {
        $('daemon-dot').classList.add('warn');
        $('daemon-label').textContent = t('app.reconnecting');
      }
    } finally {
      if (seq === pollSeq) pollInFlight = false;
    }
  }

  initCustomTooltips();
  initThemeSync(() => {
    render();
    if (state.sharePreviewOpen) refreshSharePreview();
  });

  document.querySelectorAll('.lang-btn[data-lang]').forEach((btn) => {
    btn.addEventListener('click', async () => {
      if (!window.i18next) return;
      const lng = btn.dataset.lang;
      await window.i18next.changeLanguage(lng);
      localStorage.setItem('agy-hyper-lang', lng);
      apiFetch('/api/ui-prefs', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ language: lng }),
      }).catch(() => {});
      applyStaticTranslations();
      syncLangButtons();
      syncSharePreviewButton();
      renderQuotaStatus();
      render();
    });
  });

  document.querySelectorAll('[data-deck-tab]').forEach((button) => {
    button.addEventListener('click', () => setDeckTab(button.dataset.deckTab));
  });
  document.querySelectorAll('[data-live-view]').forEach((button) => {
    button.addEventListener('click', () => setDeckTab('live', button.dataset.liveView));
  });
  $('quota-teaser').addEventListener('click', () => setDeckTab('burn'));
  $('quota-refresh').addEventListener('click', () => pollQuota(true));
  for (const id of ['btn-pet-top', 'btn-pet-engine']) $(id).addEventListener('click', togglePet);

  $('btn-radar-recent')?.addEventListener('click', () => {
    state.radarRecentOpen = !state.radarRecentOpen;
    if (state.lastRadar) renderLiveRadar(state.lastRadar, state, sessionHandlers);
  });

  $('btn-radar-namer')?.addEventListener('click', async () => {
    const btn = $('btn-radar-namer');
    if (btn?.dataset.busy === '1') return;
    if (btn) btn.dataset.busy = '1';
    try {
      const r = await apiFetch('/api/namer/sync', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ limit: 16 }),
      }).then((x) => x.json()).catch(() => ({ ok: false }));
      const count = Number(r?.queued ?? r?.renamed ?? 0);
      showToast(t('radar.sync_titles_toast', { count }));
      setTimeout(() => {
        pollRadar(true);
        if (state.tab === 'live' && state.liveView === 'sessions') pollSessions(true);
      }, 3200);
    } finally {
      setTimeout(() => {
        if (btn) delete btn.dataset.busy;
      }, 2000);
    }
  });

  $('btn-radar-sound')?.addEventListener('click', async () => {
    const nextVal = !(state.lastRadar?.sound_enabled !== false);
    const r = await apiFetch('/api/toggle', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ key: 'enable_radar_sound', value: nextVal }),
    }).then((x) => x.json()).catch(() => ({ ok: false }));
    if (r.ok) {
      if (state.lastRadar) state.lastRadar.sound_enabled = nextVal;
      if ($('tog-radar-sound')) $('tog-radar-sound').checked = nextVal;
      if (state.lastRadar) renderLiveRadar(state.lastRadar, state, sessionHandlers);
      showToast(t('engine.toast_toggle_ok', { key: 'enable_radar_sound', state: nextVal ? 'ON' : 'OFF' }));
    }
  });

  const sessInput = $('sessions-search-input');
  if (sessInput) {
    sessInput.addEventListener('compositionstart', () => {
      imeComposing = true;
    });
    sessInput.addEventListener('compositionend', () => {
      imeComposing = false;
      state.sessionsQuery = sessInput.value.trim();
      clearTimeout(searchDebounceTimer);
      searchDebounceTimer = setTimeout(() => pollSessions(true), 80);
    });
    sessInput.addEventListener('input', () => {
      if (imeComposing) return;
      const nextQ = sessInput.value.trim();
      if (nextQ === state.sessionsQuery) return;
      state.sessionsQuery = nextQ;
      $('btn-sessions-clear')?.classList.toggle('hidden', !nextQ);
      clearTimeout(searchDebounceTimer);
      searchDebounceTimer = setTimeout(() => pollSessions(true), 140);
    });
  }

  $('btn-sessions-clear')?.addEventListener('click', () => {
    if (sessInput) sessInput.value = '';
    state.sessionsQuery = '';
    $('btn-sessions-clear')?.classList.add('hidden');
    pollSessions(true);
    sessInput?.focus();
  });

  document.querySelectorAll('.sess-filter-btn[data-sclient]').forEach((btn) => {
    btn.addEventListener('click', () => {
      state.sessionsClient = btn.dataset.sclient || 'all';
      pollSessions(true);
    });
  });

  document.querySelectorAll('.sess-filter-btn[data-sdays]').forEach((btn) => {
    btn.addEventListener('click', () => {
      state.sessionsDays = Number(btn.dataset.sdays || 0);
      pollSessions(true);
    });
  });

  document.querySelectorAll('.sess-filter-btn[data-ssort]').forEach((btn) => {
    btn.addEventListener('click', () => {
      state.sessionsSort = btn.dataset.ssort || 'updated';
      pollSessions(true);
    });
  });
  document.querySelectorAll('.kpi-tab[data-herotab]').forEach((b) =>
    b.addEventListener('click', () => setHeroTab(b.dataset.herotab))
  );
  initCustomSelect('session-select', {
    options: [{ value: '', label: t('app.session_latest') }],
    value: '',
    align: 'left',
    onChange: (val) => selectSession(val),
  });
  $('btn-back-parent').addEventListener('click', () => {
    const rootId = state.lastSnap?.session_tree?.root_conversation_id || '';
    selectSession(rootId);
  });

  $('btn-open-usage')?.addEventListener('click', () => {
    setDeckTab('burn');
  });

  initCustomSelect('simple-currency-select', {
    options: CURRENCIES,
    value: 'USD',
    align: 'right',
    onChange: (val) => changeCurrency(val),
  });

  initCustomSelect('usage-currency-select', {
    options: CURRENCIES,
    value: 'USD',
    align: 'right',
    onChange: (val) => changeCurrency(val),
  });

  $('quota-alerts-strip')?.addEventListener('click', async (ev) => {
    const btn = ev.target.closest('[data-alert-copy-compact]');
    if (!btn) return;
    const ok = await copyTextReliable('/compact');
    showToast(ok ? t('pulse.copied_compact') : t('pulse.copy_fallback'));
  });

  $('btn-sync-fx')?.addEventListener('click', () => {
    syncLiveFx();
  });

  $('btn-export-audit-png')?.addEventListener('click', () => {
    exportAuditPng();
  });

  $('btn-export-audit')?.addEventListener('click', () => {
    exportAuditSvg();
  });

  $('btn-export-share-png').addEventListener('click', (e) => exportShareCard(e.currentTarget, 'png'));
  $('btn-export-share-svg').addEventListener('click', (e) => exportShareCard(e.currentTarget, 'svg'));
  $('btn-copy-share').addEventListener('click', (e) => exportShareCard(e.currentTarget, 'png', true));
  $('btn-reveal-share').addEventListener('click', async () => {
    try {
      await postJson('/api/reveal-file', { path: state.savedShare?.path });
    } catch (error) {
      showToast(t('usage.toast_audit_err', { err: error.message }));
    }
  });
  document.querySelectorAll('[data-card-lang]').forEach((button) => {
    button.addEventListener('click', () => {
      state.shareLang = button.dataset.cardLang;
      localStorage.setItem('agy-hyper-share-lang', state.shareLang);
      syncShareLanguage();
      state.sharePreviewOpen = true;
      syncSharePreviewButton();
      refreshSharePreview();
    });
  });

  $('btn-preview-share-card')?.addEventListener('click', () => {
    toggleSharePreview();
  });

  $('update-pill')?.addEventListener('click', () => {
    state.updateBannerOpen = !state.updateBannerOpen;
    render();
  });

  $('btn-update-now')?.addEventListener('click', () => {
    applyReleaseUpdateNow();
  });

  $('btn-update-notes')?.addEventListener('click', () => {
    const url =
      $('btn-update-notes')?.getAttribute('href') ||
      'https://github.com/BobbyCats/agy-hyper/releases/latest';
    copyTextReliable(url).then((ok) => {
      if (ok && !window.__AGY_HYPER_STANDALONE__) {
        showToast(t('update.toast_notes_copied'));
      }
    });
  });

  $('btn-update-dismiss')?.addEventListener('click', () => {
    dismissReleaseUpdateBanner();
  });

  $('btn-check-update')?.addEventListener('click', () => {
    checkUpdateNow();
  });

  document.querySelectorAll('.win-btn[data-uwin]').forEach((btn) => {
    btn.addEventListener('click', () => {
      state.usageWindow = btn.dataset.uwin;
      localStorage.setItem('agy-hyper-uwin', state.usageWindow);
      lastUsageFetchMs = 0;
      lastAuditFetchMs = 0;
      pollUsage(false);
      pollAudit(true);
      if (state.sharePreviewOpen) refreshSharePreview();
    });
  });

  document.querySelectorAll('.metric-btn[data-umetric]').forEach((btn) => {
    btn.addEventListener('click', () => {
      state.usageMetric = btn.dataset.umetric;
      localStorage.setItem('agy-hyper-umetric', state.usageMetric);
      if (state.lastUsage) renderUsageReport(state.lastUsage, state);
    });
  });

  document.querySelectorAll('.seg-btn[data-profile]').forEach((btn) => {
    btn.addEventListener('click', async () => {
      const profile = btn.dataset.profile;
      const r = await apiFetch('/api/profile', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ profile }),
      }).then((x) => x.json()).catch(() => ({ ok: false }));
      showToast(r.ok ? t('shield.toast_profile', { profile: profile.toUpperCase() }) : t('shield.toast_profile_err', { err: r.error || 'error' }));
      if (r.ok) poll(true);
    });
  });

  document.querySelectorAll('input[data-toggle]').forEach((inp) => {
    inp.addEventListener('change', async () => {
      const key = inp.dataset.toggle;
      const value = inp.checked;
      const r = await apiFetch('/api/toggle', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ key, value }),
      }).then((x) => x.json()).catch(() => ({ ok: false }));
      if (r.ok) {
        if (key === 'enable_update_check' && !value) {
          state.forceShowUpdate = false;
          state.updateBannerOpen = false;
        }
        showToast(t('engine.toast_toggle_ok', { key, state: value ? 'ON' : 'OFF' }));
        poll(true);
      } else {
        inp.checked = !value;
        showToast(t('engine.toast_toggle_err', { err: r.error || 'error' }));
      }
    });
  });

  $('btn-copy-compact').addEventListener('click', async () => {
    const btn = $('btn-copy-compact');
    const isPivot = btn.dataset.action === 'pivot';
    const errPart = btn.dataset.err ? ` (${btn.dataset.err})` : '';
    const textToCopy = isPivot
      ? t('pulse.pivot_prompt', { count: Number(btn.dataset.streak || 2), err: errPart })
      : '/compact';
    const ok = await copyTextReliable(textToCopy);
    if (ok) {
      showToast(isPivot ? t('pulse.copied_pivot') : t('pulse.copied_compact'));
      btn.dataset.copiedLock = '1';
      btn.textContent = t('pulse.copied_short');
      setTimeout(() => {
        delete btn.dataset.copiedLock;
        btn.textContent = btn.dataset.action === 'pivot' ? t('pulse.copy_pivot') : t('pulse.copy_compact');
      }, 1600);
    } else {
      showToast(t('pulse.copy_fallback'));
    }
  });

  const qs = new URLSearchParams(location.search);
  if (qs.get('conversationId')) state.selectedConvId = qs.get('conversationId');
  if (qs.get('q')) {
    state.sessionsQuery = qs.get('q');
    if (sessInput) sessInput.value = state.sessionsQuery;
  }
  function restoreDeckLink() {
    const hash = location.hash.startsWith('#view-') ? location.hash.slice(6) : '';
    const requested = hash || qs.get('tab') || qs.get('mode') ||
      localStorage.getItem('agy-hyper-deck-tab') || localStorage.getItem('agy-hyper-mode') ||
      localStorage.getItem('mode') || 'live';
    state.radarRecentOpen ||= requested === 'sessions';
    setDeckTab(deckLinks.get(requested) || (deckTabs.includes(requested) ? requested : 'live'),
      qs.get('tab') === 'sessions' ? 'sessions' : 'dashboard', false);
    if (requested === 'waterfall' || requested === 'context') {
      requestAnimationFrame(() => $('protab-' + requested)?.scrollIntoView());
    }
  }
  window.addEventListener('hashchange', restoreDeckLink);
  if (['context', 'latency', 'cache', 'saved'].includes(qs.get('hero'))) setHeroTab(qs.get('hero'));

  initI18n()
    .catch(() => {})
    .finally(() => {
      restoreDeckLink();
      syncShareLanguage();
      poll(true);
      pollRadar(true);
      setInterval(() => {
        poll(false);
        pollRadar(false);
      }, 2500);
      setInterval(() => {
        if (state.tab === 'burn') pollUsage(false);
        else if (state.tab === 'live' && state.liveView === 'sessions') pollSessions(false);
        if (state.tab === 'live' || state.tab === 'burn') pollQuota();
        if (state.tab === 'burn' && !quotaPending) renderQuotaStatus();
      }, 20000);
      setInterval(pollPets, 15000);
      setInterval(() => { if (state.lastSnap) renderWarmthMeter(state.lastSnap); }, 1000);
    });
})();
