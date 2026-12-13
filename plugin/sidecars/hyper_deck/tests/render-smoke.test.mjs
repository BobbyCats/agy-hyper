import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import vm from 'node:vm';

const __dirname = dirname(fileURLToPath(import.meta.url));
const DECK_DIR = join(__dirname, '..');

function createClassList(initial = '') {
  const tokens = new Set(String(initial).split(/\s+/).filter(Boolean));
  return {
    add: (...cls) => cls.filter(Boolean).forEach((c) => tokens.add(c)),
    remove: (...cls) => cls.forEach((c) => tokens.delete(c)),
    toggle: (cls, force) => {
      if (force === true) {
        tokens.add(cls);
        return true;
      }
      if (force === false) {
        tokens.delete(cls);
        return false;
      }
      if (tokens.has(cls)) {
        tokens.delete(cls);
        return false;
      }
      tokens.add(cls);
      return true;
    },
    contains: (cls) => tokens.has(cls),
    toString: () => [...tokens].join(' '),
  };
}

function createElement(tag = 'div', id = '') {
  let _className = '';
  const attrs = new Map();
  const children = [];
  const classList = {
    _set: new Set(),
    add(...cls) {
      for (const c of cls) if (c) this._set.add(c);
      _className = [...this._set].join(' ');
    },
    remove(...cls) {
      for (const c of cls) this._set.delete(c);
      _className = [...this._set].join(' ');
    },
    toggle(cls, force) {
      if (force === true) this._set.add(cls);
      else if (force === false) this._set.delete(cls);
      else if (this._set.has(cls)) this._set.delete(cls);
      else this._set.add(cls);
      _className = [...this._set].join(' ');
      return this._set.has(cls);
    },
    contains(cls) {
      return this._set.has(cls);
    },
  };

  const el = {
    tagName: String(tag).toUpperCase(),
    id,
    dataset: {},
    style: {},
    children,
    innerHTML: '',
    textContent: '',
    checked: false,
    disabled: false,
    value: '',
    href: '',
    attributes: attrs,
    classList,
    get className() {
      return _className;
    },
    set className(val) {
      _className = String(val ?? '');
      classList._set = new Set(_className.split(/\s+/).filter(Boolean));
    },
    setAttribute(name, val) {
      attrs.set(String(name), String(val));
      if (name.startsWith('data-')) {
        const key = name
          .slice(5)
          .replace(/-([a-z])/g, (_, ch) => ch.toUpperCase());
        el.dataset[key] = String(val);
      }
    },
    getAttribute(name) {
      return attrs.has(String(name)) ? attrs.get(String(name)) : null;
    },
    removeAttribute(name) {
      attrs.delete(String(name));
      if (name.startsWith('data-')) {
        const key = name
          .slice(5)
          .replace(/-([a-z])/g, (_, ch) => ch.toUpperCase());
        delete el.dataset[key];
      }
    },
    querySelector() {
      return createElement('span');
    },
    querySelectorAll() {
      return [];
    },
    replaceChildren(...nodes) {
      children.length = 0;
      children.push(...nodes);
    },
    appendChild(node) {
      children.push(node);
      return node;
    },
    append(...nodes) {
      children.push(...nodes);
    },
    addEventListener() {},
    closest() {
      return null;
    },
    contains(target) {
      return target === el || children.includes(target);
    },
    focus() {},
    getBoundingClientRect() {
      return { top: 0, left: 0, right: 100, bottom: 24, width: 100, height: 24 };
    },
  };
  return el;
}

function createDomSandbox() {
  const byId = new Map();
  const rootEl = createElement('html');
  rootEl.classList = createClassList('');
  const storage = new Map();

  const document = {
    documentElement: rootEl,
    body: createElement('body'),
    getElementById(id) {
      if (!byId.has(id)) byId.set(id, createElement('div', id));
      return byId.get(id);
    },
    createElement(tag) {
      return createElement(tag);
    },
    createDocumentFragment() {
      const frag = createElement('fragment');
      frag.replaceChildren = (...nodes) => {
        frag.children.length = 0;
        frag.children.push(...nodes);
      };
      return frag;
    },
    querySelector() {
      return null;
    },
    querySelectorAll() {
      return [];
    },
    addEventListener() {},
  };

  const windowObj = {
    innerWidth: 1280,
    innerHeight: 800,
    location: { search: '' },
    document,
    localStorage: {
      getItem: (k) => (storage.has(k) ? storage.get(k) : null),
      setItem: (k, v) => storage.set(k, String(v)),
    },
    matchMedia: () => ({ matches: false, addEventListener() {} }),
    addEventListener() {},
    requestAnimationFrame(cb) {
      if (typeof cb === 'function') cb();
    },
    i18next: {
      isInitialized: true,
      language: 'zh-CN',
      t: (key, opts = {}) => {
        const vals = Object.entries(opts)
          .filter(([k]) => k !== 'defaultValue')
          .map(([k, v]) => `${k}=${v}`)
          .join(',');
        return vals ? `${key}:${vals}` : key;
      },
    },
    echarts: null,
  };
  windowObj.window = windowObj;
  windowObj.globalThis = windowObj;

  const context = vm.createContext({
    window: windowObj,
    document,
    localStorage: windowObj.localStorage,
    requestAnimationFrame: windowObj.requestAnimationFrame,
    URLSearchParams,
    console,
    Math,
    Date,
    Number,
    String,
    Boolean,
    Array,
    Object,
    JSON,
    Map,
    Set,
    RegExp,
    Error,
    encodeURIComponent,
    decodeURIComponent,
    setTimeout,
    clearTimeout,
  });

  const scripts = [
    'modules/api.js',
    'modules/charts.js',
    'modules/render-burn.js',
    'modules/render-radar.js',
    'modules/render.js',
  ];
  for (const rel of scripts) {
    const code = readFileSync(join(DECK_DIR, rel), 'utf8');
    vm.runInContext(code, context, { filename: rel });
  }

  return { windowObj, document, byId };
}

test('split render modules bind all cross-module exports and render snapshot/burn/radar without ReferenceError', () => {
  const { windowObj, byId } = createDomSandbox();
  const hd = windowObj.HyperDeck;

  assert.ok(hd?.api, 'HyperDeck.api initialized');
  assert.ok(hd?.charts, 'HyperDeck.charts initialized');
  assert.ok(hd?.renderBurn, 'HyperDeck.renderBurn initialized');
  assert.ok(hd?.renderRadar, 'HyperDeck.renderRadar initialized');
  assert.ok(hd?.render, 'HyperDeck.render initialized');

  for (const fn of [
    'renderBurnPetControls',
    'renderAuditPanel',
    'renderLiveRadar',
    'renderSessionsView',
    'renderSnapshot',
    'renderUsageReport',
    'renderWarmthMeter',
  ]) {
    assert.equal(typeof hd.render[fn], 'function', `HyperDeck.render.${fn} must be exported`);
  }

  const state = {
    tab: 'live',
    liveView: 'dashboard',
    heroTab: 'ctx',
    selectedConvId: 'conv-main',
    usageWindow: '7d',
    usageMetric: 'cost',
    sessionsClient: 'all',
    sessionsDays: 7,
    sessionsSort: 'updated',
    sessionsQuery: '',
    sessionsGroup: '',
    radarRecentOpen: false,
    updateBannerOpen: false,
    forceShowUpdate: false,
    updateApplying: false,
    completedOpen: new Set(),
    openDiffs: new Map(),
    rollbackChecks: new Map(),
    dismissedAlerts: new Set(),
    visibleAlert: '',
    expandedAlert: '',
  };

  const snap = {
    version: '0.6.4',
    transport: 'uds-daemon',
    rpc_rtt_ms: 0.25,
    orchestrator_active: true,
    config: {
      profile: 'hyper',
      display_currency: 'USD',
      block_secret_files: true,
      enable_mcp_read: true,
      enable_mcp_edit: true,
      enable_mcp_check: true,
      prewarm_tier2: true,
      allow_custom_argv_checks: false,
      enable_ui_pill: true,
      enable_watchdog_notify: true,
      session_naming: { enabled: true },
      enable_radar_sound: true,
      enable_update_check: true,
    },
    engine: {
      version: '0.6.4',
      pid: 12345,
      rss_mb: 26.4,
      uptime_secs: 120,
      ast_cache_hits: 9,
      ast_cache_misses: 1,
      ast_cache_entries: 4,
      pack_cache_hits: 8,
      pack_cache_misses: 2,
      prewarm_cached: 3,
      blocked_security_events: 0,
      tool_calls: { hyper_pack: 4, hyper_search: 6 },
      active_workspaces: [['/repo', 12]],
    },
    pulse: {
      conversation_id: 'conv-main',
      health: 'green',
      total_tokens: 32000,
      cache_hit_ratio: 0.94,
    },
    benchmark: {
      conversation_id: 'conv-main',
      median_turn_ms: 1400,
      p90_turn_ms: 2800,
      median_llm_ms: 950,
      effective_tps: 64.2,
      cache_hit_ratio: 0.92,
      hyper_tool_calls: 10,
      total_tool_calls: 12,
      context_breakdown: {
        categories: [
          { key: 'file_reads', bytes: 8000, share_pct: 40 },
          { key: 'command_outputs', bytes: 12000, share_pct: 60 },
        ],
      },
    },
    session_usage: {
      tree_tokens: 12000,
      session_tokens: 8000,
      attributed_tokens: 8000,
      estimated_cost: 0.12,
      cache_saved: 0.05,
      currency: 'USD',
      subagents_cost: 0.02,
      subagent_count: 1,
      pricing_available: true,
    },
    session_tree: {
      main_conversation_id: 'conv-main',
      subagents: [],
    },
    recent_sessions: [
      { conversation_id: 'conv-main', title: 'Main', updated_at_ms: Date.now() - 5000 },
    ],
    transactions: [],
    recent_events: [],
    write_collisions: [],
    quota_alerts: [
      {
        code: 'banked_reset_ready',
        severity: 'info',
        session_id: 'conv-main',
        metric_value: 42.5,
        params: { remaining_pct: 43, remaining_pct_1dp: '42.5', credits: 100 },
      },
    ],
    update_state: {
      current_version: '0.6.4',
      latest_version: '0.6.4',
      update_available: false,
    },
    warmth: { level: 'cool', score: 15 },
  };

  hd.render.renderSnapshot(snap, state, () => {}, () => {}, () => {});
  assert.equal(byId.get('daemon-label').textContent, 'app.daemon_online:rtt=0.25');
  assert.equal(byId.get('version-pill').textContent, 'v0.6.4');

  hd.render.renderUsageReport(
    {
      currency: 'USD',
      window: '7d',
      attributed_tokens: 18000,
      unattributed_tokens: 0,
      attributed_ratio: 1,
      estimated_cost: 0.34,
      cache_saved: 0.19,
      total_tokens: 18000,
      cache_hit_ratio: 0.88,
      active_sessions: 2,
      total_turns: 14,
      fx_source: 'live',
      fx_rate: 1,
      models: [
        { model: 'gemini-4-neon', total_tokens: 18000, estimated_cost: 0.34, cache_hit_ratio: 0.88, attributed: true, priced: true },
      ],
      daily: [{ label: '12-13', tokens: 18000, cost: 0.34 }],
    },
    state
  );

  hd.render.renderAuditPanel({
    verdict: 'WATCH',
    verdict_reason: 'retry backoff detected',
    sessions_analyzed: 3,
    pre_edit_delta_p50_tokens: 45000,
    first_edit_p50_tokens: 60000,
    transport_error_count: 2,
    eof_reset_count: 1,
    total_retry_backoff_ms: 4200,
    blanket_read_turns: 1,
    uncached_input_cost: 0.08,
    currency: 'USD',
    top_quota_drain: { model_family: 'gemini', share_pct: 65 },
    model_ttl_cliffs: [
      { model_family: 'gemini', effective_ttl_secs: 180, source: 'empirical', total_samples: 12 },
    ],
    split_cache: { headline_cache_drop_pct: 12, transitions: [] },
  });
  assert.ok(byId.get('audit-kpi-pills').innerHTML.includes('audit_transport_resets'));

  hd.render.renderLiveRadar(
    {
      ok: true,
      waiting_count: 1,
      stalled_count: 0,
      unread_count: 0,
      running_count: 1,
      glyph_style: 'waveform',
      sound_enabled: true,
      attention_items: [
        { id: 's1', client: 'agy', state: 'waiting', title: 'Main', updated_at_ms: Date.now() - 1000 },
      ],
      recent_items: [],
    },
    state,
    {}
  );

  hd.render.renderSessionsView(
    {
      total_matches: 1,
      agy_matches: 1,
      codex_matches: 0,
      elapsed_ms: 1.4,
      groups: [{ group: 'agy-hyper', count: 1 }],
      items: [
        { id: 's1', client: 'agy', group: 'agy-hyper', title: 'Main', snippet: 'ok', updated_at_ms: Date.now() - 1000 },
      ],
    },
    state,
    {}
  );

  hd.render.renderBurnPetControls(
    { enabled: true, active_id: 'builtin:ember', selected_id: '', packs: [], size: 'md', sfw: false },
    false,
    false,
    () => {}
  );

  hd.render.renderWarmthMeter(snap);
});
