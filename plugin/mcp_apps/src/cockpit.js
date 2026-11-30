/**
 * AGY Hyper — Session Action Strip MCP App
 * URI: ui://agy-hyper/cockpit.html (`aux_pane` + `global` entrypoints for `hyper_cockpit`)
 *
 * Focused strictly on high-signal live status + immediate SEP-1865 actions.
 * Full Usage Ledger, Execution Waterfall, and Burn Audit live exclusively in Sidecar Hyper Deck.
 */

import { App } from "@modelcontextprotocol/ext-apps/app-with-deps";
import {
  BRAND_LOGO_SVG,
  SPINNER_SVG,
  applyHostContext,
  copyToClipboard,
  createToastController,
  detectLocaleLang,
  escapeHtml,
  extractStructured,
  extractTextContent,
  fmtDurationSec,
  fmtRelTime,
  fmtTokens,
  openFileInAuxPane,
  parseUnifiedDiff,
  pathBasename,
  renderDiffSectionsHtml,
} from "./mcp-helpers.js";

const PROFILES = [
  { id: "observe", en: "Observe", zh: "观测" },
  { id: "safe", en: "Safe", zh: "稳健" },
  { id: "balanced", en: "Balanced", zh: "均衡" },
  { id: "hyper", en: "Hyper", zh: "狂暴" },
];

const HYPER_DECK_URI = "sidecar://agy-hyper/hyper_deck/";

const I18N = {
  en: {
    brand: "AGY Hyper",
    surfaceGlobal: "Global",
    surfacePane: "Action Strip",
    refresh: "Refresh",
    refreshing: "Syncing…",
    connecting: "Connecting session strip…",
    cancelled: "Cockpit query cancelled.",
    orchestratorBadge: "Orchestrator",
    orchestratorTip: "Intentional Orchestrator multi-model run active",
    contextLabel: "Context",
    cacheLabel: "Prompt Cache",
    cacheHitUnit: "hit",
    warm: "WARM",
    cooling: "COOLING",
    cold: "COLD",
    ttlEmpirical: "empirical",
    ttlDefault: "default",
    alertCodeZeroCache: "Quota Bleed",
    alertCode4xRisk: "4x Agent Risk",
    alertCodeBankedReset: "<20% Low Quota",
    alertCodeSplitDrop: "Split Drop",
    alertCodeOrchestrator: "Orchestrator",
    alertTitle_zero_cache_streak: "Cold cache streak ({streak} turns · 0 cache read)",
    alertDetail_zero_cache_streak: "{streak} consecutive turns ran with 0 cache_read_tokens ({uncached_k}k uncached input).",
    alertHint_zero_cache_streak: "Keep turns inside prompt-cache TTL, avoid mid-session model churn, or run /compact.",
    alertTitle_four_x_agent_risk: "Custom agent 4x quota multiplier risk",
    alertDetail_four_x_agent_risk: "Detected non-default agent invocation ({evidence}) which may incur a 4x quota multiplier in agy CLI v1.5.17+.",
    alertHint_four_x_agent_risk: "Prefer the default agent with AGENTS.md and skills to stay at 1x quota.",
    alertTitle_split_cache_drop: "Split-cache drop -{drop_pct}pp ({uncached_k_int}k uncached)",
    alertDetail_split_cache_drop: "{count} non-orchestrator model switch or cold subagent handoff(s) triggered {uncached_k}k uncached tokens.",
    alertHint_split_cache_drop: "Avoid mid-session cross-family model switches; keep one model family warm or use Orchestrator mode.",
    alertTitle_orchestrator_active: "Orchestrator mode active",
    alertDetail_orchestrator_active: "Intentional planner + Hydrogen executor delegation detected; excluded from split-cache alarms.",
    alertTitle_banked_reset_ready: "Low quota ({remaining_pct}% remaining)",
    alertDetail_banked_reset_ready: "Reported quota remaining is {remaining_pct_1dp}% (<20%). If your account holds a Banked Reset voucher, claim it via agy /usage; otherwise wait for scheduled refresh.",
    alertHint_banked_reset_ready: "Run /usage in agy CLI to check Banked Resets, or shift routine work to a lighter tier.",
    radarHeading: "Live Radar",
    radarWorking: "working",
    radarWaiting: "waiting",
    radarStalled: "stalled",
    radarError: "error",
    radarAllHealthy: "All sessions healthy",
    nudgeBtn: "Nudge",
    rescueBtn: "Rescue",
    attachBtn: "Attach Diag",
    copyBtn: "Copy",
    sendCompact: "Send /compact",
    stallNudge: "Stall Nudge",
    attachContext: "Attach Context",
    latestWalDiff: "Latest WAL Diff",
    hideWalDiff: "Hide WAL Diff",
    diffLoading: "Loading unified diff…",
    diffEmpty: "No line diff available.",
    rollbackBtn: "Rollback",
    confirmBtn: "Confirm",
    forceConfirmBtn: "Force (--force)",
    cancelBtn: "Cancel",
    rollingBack: "Rolling back…",
    rolledBack: "Rolled Back",
    openFileTip: "Open in side pane",
    deckHint: "Deep usage ledger, waterfall & burn audit:",
    deckOpenName: "Hyper Deck",
    copyUriBtn: "Copy Link",
    toastUriCopied: "Copied Hyper Deck sidecar link",
    toastProfileOk: "Profile switched to",
    toastProfileErr: "Profile switch failed",
    toastRefreshErr: "Refresh failed",
    toastCompactSent: "Sent /compact to conversation",
    toastNudgeSent: "Sent stall nudge to conversation",
    toastRescueSent: "Rescue prompt sent to conversation",
    toastMsgErr: "Failed to send message",
    toastCtxAttached: "Diagnostic context attached to next message",
    toastCtxErr: "Failed to attach context",
    toastCopied: "Copied prompt to clipboard",
    toastCopyFail: "Clipboard blocked in sandbox",
    toastRollbackOk: "Rolled back",
    toastRollbackErr: "Rollback failed",
    toastOpened: "Opened in side pane",
    toastPaneUnavailable: "Side pane file view unavailable here",
    healthHealthy: "Healthy",
    healthWarming: "Near Limit",
    healthRedline: "Redline",
    healthLoop: "Error Loop",
    healthCompacted: "Compacted",
    filesUnit: "f",
  },
  zh: {
    brand: "AGY Hyper",
    surfaceGlobal: "全局视图",
    surfacePane: "快捷操作条",
    refresh: "刷新",
    refreshing: "同步中…",
    connecting: "正在连接会话状态条…",
    cancelled: "驾驶舱数据查询已取消。",
    orchestratorBadge: "编排模式",
    orchestratorTip: "当前处于 Antigravity 多模型编排协作",
    contextLabel: "上下文",
    cacheLabel: "Prompt 缓存",
    cacheHitUnit: "命中",
    warm: "热缓存",
    cooling: "衰减期",
    cold: "已冷却",
    ttlEmpirical: "实测",
    ttlDefault: "默认",
    alertCodeZeroCache: "零缓存连击",
    alertCode4xRisk: "4× 额度风险",
    alertCodeBankedReset: "<20% 低额度提醒",
    alertCodeSplitDrop: "切换掉率",
    alertCodeOrchestrator: "编排协作",
    alertTitle_zero_cache_streak: "连续冷缓存（{streak} 轮 · 0 命中）",
    alertDetail_zero_cache_streak: "连续 {streak} 轮未命中 Prompt 缓存（累计 {uncached_k}k 未缓存输入）。",
    alertHint_zero_cache_streak: "尽量在缓存保鲜窗内继续对话，避免中途切模型；若持续无法预热请执行 /compact。",
    alertTitle_four_x_agent_risk: "自定义 Agent 触发 4× 额度消耗风险",
    alertDetail_four_x_agent_risk: "检测到非默认 Agent 调用（{evidence}），在 agy CLI v1.5.17+ 下可能按 4 倍额度计费。",
    alertHint_four_x_agent_risk: "建议优先使用默认 Agent 搭配 AGENTS.md 与 Skills，保持 1× 费率。",
    alertTitle_split_cache_drop: "跨模型/子代理缓存骤降 -{drop_pct}pp（{uncached_k_int}k 未命中）",
    alertDetail_split_cache_drop: "{count} 次非编排跨模型切换或冷子代理交接，额外产生了 {uncached_k}k 未缓存输入。",
    alertHint_split_cache_drop: "避免单会话中途跨模型族切换；建议固定模型族或开启官方编排模式（Orchestrator）。",
    alertTitle_orchestrator_active: "编排模式运行中",
    alertDetail_orchestrator_active: "检测到规划模型 + Hydrogen 执行模型的正常多模型编排，已排除出缓存分裂告警。",
    alertTitle_banked_reset_ready: "当前额度偏低（剩余 {remaining_pct}%）",
    alertDetail_banked_reset_ready: "系统报告剩余额度 {remaining_pct_1dp}%（低于 20% 阈值）。若账号有 Google 发放的储备重置券，可在 agy CLI（v1.5.20+）运行 /usage 手动回满；否则需等待周期自动刷新。",
    alertHint_banked_reset_ready: "可在终端运行 agy 后输入 /usage 查看储备重置，或将常规任务切至轻量档位。",
    radarHeading: "实时雷达",
    radarWorking: "运行中",
    radarWaiting: "待确认",
    radarStalled: "停滞",
    radarError: "异常",
    radarAllHealthy: "所有会话均健康",
    nudgeBtn: "轻推恢复",
    rescueBtn: "一键救援",
    attachBtn: "附加诊断",
    copyBtn: "复制",
    sendCompact: "发送 /compact",
    stallNudge: "停滞轻推",
    attachContext: "附加诊断上下文",
    latestWalDiff: "最近 WAL Diff",
    hideWalDiff: "收起 WAL Diff",
    diffLoading: "正在加载行级 Diff…",
    diffEmpty: "暂无可展示的行级改动。",
    rollbackBtn: "回滚",
    confirmBtn: "确认回滚",
    forceConfirmBtn: "强制回滚 (--force)",
    cancelBtn: "取消",
    rollingBack: "回滚中…",
    rolledBack: "已回滚",
    openFileTip: "在侧栏打开文件",
    deckHint: "完整用量账本、耗时瀑布与烧钱诊断请打开侧栏：",
    deckOpenName: "Hyper Deck",
    copyUriBtn: "复制入口",
    toastUriCopied: "已复制 Hyper Deck 侧栏地址",
    toastProfileOk: "已切换安全模式：",
    toastProfileErr: "切换模式失败",
    toastRefreshErr: "刷新失败",
    toastCompactSent: "已向对话发送 /compact",
    toastNudgeSent: "已发送停滞恢复轻推指令",
    toastRescueSent: "已将救援指令发送到对话",
    toastMsgErr: "发送消息失败",
    toastCtxAttached: "已将诊断摘要附加至下一条消息",
    toastCtxErr: "附加诊断上下文失败",
    toastCopied: "已复制指令到剪贴板",
    toastCopyFail: "沙箱环境限制了剪贴板访问",
    toastRollbackOk: "已原子回滚",
    toastRollbackErr: "回滚失败",
    toastOpened: "已在侧栏打开文件",
    toastPaneUnavailable: "当前视图不支持侧栏打开文件",
    healthHealthy: "健康流畅",
    healthWarming: "接近警戒线",
    healthRedline: "触顶红线",
    healthLoop: "连崩循环",
    healthCompacted: "已压缩",
    filesUnit: "文件",
  },
};

const state = {
  lang: "en",
  langManual: false,
  connected: false,
  loading: true,
  refreshing: false,
  cancelled: false,
  errorText: "",
  data: null,
  receivedAtMs: 0,
  switchingProfile: "",
  latestDiffOpen: false,
  diffState: null, // { tx_id, loading, error, data }
  collapsedFiles: new Set(),
  confirmRollbackTxId: "",
  preflightRequiresForce: false,
  rollingBackTxId: "",
  capabilities: {},
  receivedToolInput: false,
  receivedToolResult: false,
};

let rollbackInFlightLock = false;

const app = new App(
  { name: "AGY Hyper Session Strip", version: "0.6.2" },
  {},
  { autoResize: true }
);

const rootEl = document.getElementById("app");
const toastEl = document.getElementById("toast");
const showToast = createToastController(toastEl);

function t(key) {
  return I18N[state.lang]?.[key] ?? I18N.en[key] ?? key;
}

function hasMessageCap() {
  return Boolean(state.capabilities?.message);
}

function hasUpdateContextCap() {
  return Boolean(state.capabilities?.updateModelContext);
}

function hasServerToolsCap() {
  return Boolean(state.capabilities?.serverTools);
}

function applyCockpitPayload(sc) {
  if (!sc || typeof sc !== "object") return;
  state.data = sc;
  state.receivedAtMs = Date.now();
  state.loading = false;
  state.cancelled = false;
  state.errorText = "";
  render();
}

async function fetchCockpitData() {
  if (!hasServerToolsCap() || state.refreshing) return;
  state.refreshing = true;
  render();
  try {
    const res = await app.callServerTool({
      name: "hyper_app_cockpit_data",
      arguments: { usage_window: "7d", audit_days: 14 },
    });
    if (res?.isError) {
      throw new Error(extractTextContent(res) || t("toastRefreshErr"));
    }
    const sc = extractStructured(res);
    if (sc) applyCockpitPayload(sc);
  } catch (err) {
    const msg = String(err?.message || err || t("toastRefreshErr"));
    if (!state.data) state.errorText = msg;
    showToast(`${t("toastRefreshErr")}: ${msg}`);
  } finally {
    state.refreshing = false;
    state.loading = false;
    render();
  }
}

async function setProfile(profile) {
  if (!hasServerToolsCap() || !profile || state.switchingProfile) return;
  if (state.data?.profile === profile) return;
  state.switchingProfile = profile;
  render();
  try {
    const res = await app.callServerTool({
      name: "hyper_app_set_profile",
      arguments: { profile },
    });
    if (res?.isError) {
      throw new Error(extractTextContent(res) || t("toastProfileErr"));
    }
    const sc = extractStructured(res);
    const nextProfile = sc?.profile || profile;
    if (state.data) state.data.profile = nextProfile;
    showToast(`${t("toastProfileOk")} ${nextProfile}`);
  } catch (err) {
    showToast(`${t("toastProfileErr")}: ${String(err?.message || err)}`);
  } finally {
    state.switchingProfile = "";
    render();
  }
}

async function sendConversationMessage(text, okToast) {
  if (!hasMessageCap() || !text) return;
  try {
    const res = await app.sendMessage({
      role: "user",
      content: [{ type: "text", text }],
    });
    if (res?.isError) {
      throw new Error("Host rejected message");
    }
    showToast(okToast);
  } catch (err) {
    showToast(`${t("toastMsgErr")}: ${String(err?.message || err)}`);
  }
}

async function attachDiagnosticContext(text) {
  if (!hasUpdateContextCap() || !text) return;
  try {
    await app.updateModelContext({
      content: [{ type: "text", text }],
    });
    showToast(t("toastCtxAttached"));
  } catch (err) {
    showToast(`${t("toastCtxErr")}: ${String(err?.message || err)}`);
  }
}

function collectAttentionItems(d) {
  const radarItems = Array.isArray(d?.radar_summary?.attention_items)
    ? d.radar_summary.attention_items
    : [];
  const subs = Array.isArray(d?.subagents) ? d.subagents : [];
  const subById = new Map(subs.filter((s) => s?.id).map((s) => [String(s.id), s]));
  const seen = new Set();
  const list = [];

  for (const it of radarItems) {
    const id = String(it?.session_id || "");
    if (id) seen.add(id);
    const matchingSub = id ? subById.get(id) : null;
    list.push({
      kind: "radar",
      id,
      title: String(it?.title || id.slice(0, 12) || "session"),
      client: String(it?.client || "agy"),
      state: String(it?.state || "stalled").toLowerCase(),
      idle_secs: Number(it?.idle_secs || matchingSub?.idle_secs || 0),
      alert_reason: String(it?.alert_reason || it?.state || "needs attention"),
      rescue_prompt: String(matchingSub?.rescue_prompt || "").trim(),
    });
  }

  for (const sub of subs) {
    const subState = String(sub?.state || "").toLowerCase();
    const isLoop = Number(sub?.crash_loop_count || 0) > 0 || subState === "error_loop";
    const isStalled = Boolean(sub?.stalled) || subState === "stalled";
    if (!isLoop && !isStalled) continue;
    const id = String(sub?.id || "");
    if (id && seen.has(id)) continue;
    if (id) seen.add(id);
    list.push({
      kind: "subagent",
      id,
      title: `${sub?.role || "worker"} #${id.slice(0, 12)}`,
      client: "agy",
      state: isLoop ? "error" : "stalled",
      idle_secs: Number(sub?.idle_secs || 0),
      alert_reason: isLoop
        ? `crash loop ×${sub?.crash_loop_count || 1}`
        : `stalled (${fmtTokens(sub?.context_tokens || 0)})`,
      rescue_prompt: String(sub?.rescue_prompt || "").trim(),
    });
  }

  return list;
}

function buildItemNudgePrompt(item) {
  if (item?.rescue_prompt) return item.rescue_prompt;
  const label = item?.title || item?.id || "session";
  const st = String(item?.state || "stalled").toLowerCase();
  if (st.includes("err") || st.includes("loop")) {
    return `Inspect ${label} (${item?.alert_reason || "error state"}). Verify completed work, stop any stuck loop, and continue only the remaining work cleanly.`;
  }
  const idlePart = item?.idle_secs > 0 ? ` (idle ${fmtDurationSec(item.idle_secs)})` : "";
  return `Check stalled session ${label}${idlePart} — ${item?.alert_reason || "no progress"}. Resume or terminate it and summarize remaining steps.`;
}

function buildStallNudgePrompt(d) {
  const items = collectAttentionItems(d);
  if (items.length > 0) {
    return buildItemNudgePrompt(items[0]);
  }
  return "Check active subagents and background tasks for any stalled progress, summarize status, and continue the next concrete step.";
}

function buildHealthDiagText() {
  const d = state.data || {};
  const h = d.health || {};
  const alerts = Array.isArray(d.quota_alerts) ? d.quota_alerts : [];
  const lines = [
    "[AGY Hyper Session Snapshot]",
    `Profile: ${d.profile || "balanced"} | Model: ${h.active_model || "unknown"} | Health: ${h.level || "healthy"}${d.orchestrator_active ? " | Orchestrator: active" : ""}`,
    `Context: ${fmtTokens(h.context_tokens || 0)} / ${fmtTokens(h.context_limit || 0)} | Cache Hit: ${Number(h.cache_hit_pct || 0).toFixed(1)}% | Cache Age: ${Math.round(h.cache_age_secs || 0)}s / TTL ${Math.round(h.cache_ttl_secs || 300)}s (${h.cache_ttl_source || "default"})`,
  ];
  if (alerts.length) {
    lines.push(
      `Alerts: ${alerts.map((a) => `[${a.severity}] ${a.title}: ${a.detail}`).join(" ; ")}`
    );
  }
  return lines.join("\n");
}

function buildItemDiagText(item) {
  return [
    "[AGY Hyper Attention Diagnostic]",
    `Target: ${item.title} (${item.client}) | State: ${item.state} | Reason: ${item.alert_reason}`,
    `Suggested action: ${buildItemNudgePrompt(item)}`,
  ].join("\n");
}

async function toggleLatestTxDiff(txId) {
  if (!txId || !hasServerToolsCap()) return;
  if (state.latestDiffOpen && state.diffState?.tx_id === txId) {
    state.latestDiffOpen = false;
    state.confirmRollbackTxId = "";
    render();
    return;
  }
  state.latestDiffOpen = true;
  state.confirmRollbackTxId = "";
  if (state.diffState?.tx_id === txId && state.diffState.data) {
    render();
    return;
  }
  state.diffState = { tx_id: txId, loading: true, error: "", data: null };
  render();
  try {
    const res = await app.callServerTool({
      name: "hyper_app_tx_diff",
      arguments: { tx_id: txId },
    });
    if (res?.isError) throw new Error(extractTextContent(res) || "diff error");
    const sc = extractStructured(res) || {};
    state.diffState = {
      tx_id: txId,
      loading: false,
      error: "",
      data: {
        tx_id: sc.tx_id || txId,
        diff_text: String(sc.diff_text || ""),
        files: Array.isArray(sc.files) ? sc.files : [],
      },
    };
  } catch (err) {
    state.diffState = {
      tx_id: txId,
      loading: false,
      error: String(err?.message || err),
      data: null,
    };
  }
  render();
}

async function armTxRollback(txId) {
  if (!txId || !hasServerToolsCap() || rollbackInFlightLock) return;
  state.confirmRollbackTxId = txId;
  state.preflightRequiresForce = false;
  render();
  try {
    const res = await app.callServerTool({
      name: "hyper_app_tx_rollback",
      arguments: { tx_id: txId, preflight: true },
    });
    const sc = extractStructured(res);
    if (sc && sc.preflight === true) {
      state.preflightRequiresForce = Boolean(sc.requires_force || (sc.drift_count || 0) > 0);
      render();
    } else if (sc && sc.ok === true && Array.isArray(sc.restored_files)) {
      const tx = (state.data?.recent_txs || []).find((x) => x.tx_id === txId);
      if (tx) tx.rolled_back = true;
      state.confirmRollbackTxId = "";
      showToast(`${t("toastRollbackOk")} ${txId}`);
      render();
    }
  } catch {
    // Graceful fallback if preflight unsupported
  }
}

async function performTxRollback(txId) {
  if (!txId || !hasServerToolsCap() || rollbackInFlightLock || state.rollingBackTxId) return;
  rollbackInFlightLock = true;
  state.rollingBackTxId = txId;
  render();
  try {
    const args = state.preflightRequiresForce ? { tx_id: txId, force: true } : { tx_id: txId };
    const res = await app.callServerTool({
      name: "hyper_app_tx_rollback",
      arguments: args,
    });
    const sc = extractStructured(res);
    if (res?.isError && !sc) {
      throw new Error(extractTextContent(res) || t("toastRollbackErr"));
    }
    const ok = sc ? Boolean(sc.ok) : !res?.isError;
    if (ok) {
      const tx = (state.data?.recent_txs || []).find((x) => x.tx_id === txId);
      if (tx) tx.rolled_back = true;
      showToast(`${t("toastRollbackOk")} ${txId}`);
    } else {
      showToast(`${t("toastRollbackErr")}: ${sc?.message || ""}`);
    }
  } catch (err) {
    showToast(`${t("toastRollbackErr")}: ${String(err?.message || err)}`);
  } finally {
    rollbackInFlightLock = false;
    state.rollingBackTxId = "";
    state.confirmRollbackTxId = "";
    state.preflightRequiresForce = false;
    render();
  }
}

function computeWarmthSnapshot() {
  const h = state.data?.health || {};
  const ttl = Math.max(30, Number(h.cache_ttl_secs) || 300);
  const baseAge = Math.max(0, Number(h.cache_age_secs) || 0);
  const elapsedSinceFetch = state.receivedAtMs
    ? Math.max(0, Math.floor((Date.now() - state.receivedAtMs) / 1000))
    : 0;
  const liveAge = baseAge + elapsedSinceFetch;
  const remaining = Math.max(0, ttl - liveAge);
  const pct = Math.max(0, Math.min(100, Math.round((remaining / ttl) * 100)));
  const coolThreshold = Math.max(15, Math.floor(ttl * 0.5));
  const status = remaining === 0 ? "err" : remaining <= coolThreshold ? "warn" : "ok";
  const label = remaining === 0 ? t("cold") : remaining <= coolThreshold ? t("cooling") : t("warm");
  return { ttl, remaining, pct, status, label, source: h.cache_ttl_source || "default" };
}

function updateLiveWarmthDom() {
  if (!state.data) return;
  const w = computeWarmthSnapshot();
  const clockEl = document.getElementById("cp-warmth-clock");
  const pillEl = document.getElementById("cp-warmth-pill");
  const fillEl = document.getElementById("cp-warmth-fill");
  if (clockEl) clockEl.textContent = `${fmtDurationSec(w.remaining)} / ${fmtDurationSec(w.ttl)}`;
  if (pillEl) {
    pillEl.className = `status-pill ${w.status}`;
    pillEl.textContent = w.label;
  }
  if (fillEl) {
    fillEl.className = `meter-fill ${w.status}`;
    fillEl.style.width = `${w.remaining === 0 ? 3 : w.pct}%`;
  }
}

function mapHealthLevel(level) {
  const lv = String(level || "healthy").toLowerCase();
  if (lv.includes("red") || lv.includes("crit") || lv.includes("bleed")) {
    return { cls: "err", label: t("healthRedline") };
  }
  if (lv.includes("loop") || lv.includes("err")) {
    return { cls: "err", label: t("healthLoop") };
  }
  if (lv.includes("yellow") || lv.includes("amber") || lv.includes("warn") || lv.includes("warm") || lv.includes("watch")) {
    return { cls: "warn", label: t("healthWarming") };
  }
  if (lv.includes("compact")) {
    return { cls: "info", label: t("healthCompacted") };
  }
  return { cls: "ok", label: t("healthHealthy") };
}

function mapAlertBadge(code) {
  switch (String(code || "").toLowerCase()) {
    case "zero_cache_streak":
      return t("alertCodeZeroCache");
    case "four_x_agent_risk":
      return t("alertCode4xRisk");
    case "banked_reset_ready":
      return t("alertCodeBankedReset");
    case "split_cache_drop":
      return t("alertCodeSplitDrop");
    case "orchestrator_active":
      return t("alertCodeOrchestrator");
    default:
      return String(code || "Alert");
  }
}

function localizeQuotaAlert(al) {
  const code = String(al?.code || "").toLowerCase();
  const badgeText = mapAlertBadge(code);
  const p = al?.params && typeof al.params === "object" ? { ...al.params } : {};
  if (code === "zero_cache_streak") {
    if (p.streak == null && al?.metric_value != null) p.streak = Math.round(al.metric_value);
    if (p.uncached_k == null) {
      const m = /\(([\d.]+)k\s+uncached/i.exec(String(al?.detail || ""));
      if (m) p.uncached_k = m[1];
    }
  } else if (code === "split_cache_drop") {
    if (p.drop_pct == null && al?.metric_value != null) p.drop_pct = Number(al.metric_value).toFixed(1);
    if (p.uncached_k_int == null) {
      const m = /\(([\d.]+)k\s+uncached/i.exec(String(al?.title || ""));
      if (m) p.uncached_k_int = m[1];
    }
    if (p.count == null || p.uncached_k == null) {
      const m = /^(\d+)\s+.*triggered\s+([\d.]+)k/i.exec(String(al?.detail || ""));
      if (m) {
        if (p.count == null) p.count = m[1];
        if (p.uncached_k == null) p.uncached_k = m[2];
      }
    }
  } else if (code === "four_x_agent_risk" && p.evidence == null) {
    const m = /\(([^)]+)\)/.exec(String(al?.detail || ""));
    p.evidence = m ? m[1] : "custom agent";
  } else if (code === "banked_reset_ready") {
    const mv = al?.metric_value != null ? Number(al.metric_value) : null;
    if (p.remaining_pct == null && mv != null) p.remaining_pct = Math.round(mv);
    if (p.remaining_pct_1dp == null && mv != null) p.remaining_pct_1dp = mv.toFixed(1);
  }
  const fmt = (key, fallback) => {
    const dict = I18N[state.lang] || I18N.en;
    const tpl = dict[key];
    if (!tpl) return fallback || "";
    const out = tpl.replace(/\{(\w+)\}/g, (orig, k) => (p[k] != null ? String(p[k]) : orig));
    return /\{\w+\}/.test(out) ? fallback || "" : out;
  };
  return {
    badgeText,
    title: fmt(`alertTitle_${code}`, al?.title || badgeText),
    detail: fmt(`alertDetail_${code}`, al?.detail || ""),
    hint: al?.action_hint || code === "banked_reset_ready" ? fmt(`alertHint_${code}`, al?.action_hint || "") : "",
  };
}

function mapSeverityPillCls(severity, code) {
  const s = String(severity || "info").toLowerCase();
  if (s === "critical") return "err";
  if (s === "warning") return "warn";
  if (String(code || "") === "orchestrator_active") return "indigo";
  return "info";
}

function render() {
  const d = state.data;
  const h = d?.health || {};
  const healthBadge = mapHealthLevel(h.level);
  const surfaceTag = hasMessageCap() ? t("surfacePane") : t("surfaceGlobal");
  const currentProfile = String(d?.profile || "balanced").toLowerCase();
  const isOrchestrator = Boolean(d?.orchestrator_active);

  const profilePillsHtml = hasServerToolsCap()
    ? `<div class="profile-strip" role="radiogroup" aria-label="Safety Profile">
        ${PROFILES.map((p) => {
          const active = currentProfile === p.id;
          const lbl = state.lang === "zh" ? p.zh : p.en;
          return `<button type="button" class="profile-pill ${active ? "active" : ""}" data-profile="${p.id}" role="radio" aria-checked="${String(active)}" ${state.switchingProfile ? "disabled" : ""}>${escapeHtml(lbl)}</button>`;
        }).join("")}
      </div>`
    : "";

  const headerHtml = `
    <header class="cp-topbar">
      <div class="cp-brand">
        ${BRAND_LOGO_SVG}
        <span class="cp-brand-name">${escapeHtml(t("brand"))}</span>
        ${d?.version ? `<span class="mono-tag">v${escapeHtml(String(d.version).replace(/^v/i, ""))}</span>` : ""}
        <span class="status-pill ${healthBadge.cls}">${escapeHtml(healthBadge.label)}</span>
        ${
          isOrchestrator
            ? `<span class="status-pill indigo" data-orchestrator-badge="1" data-tip="${escapeHtml(t("orchestratorTip"))}" data-tip-pos="bottom">${escapeHtml(t("orchestratorBadge"))}</span>`
            : ""
        }
        <span class="mono-tag">${escapeHtml(surfaceTag)}</span>
      </div>
      <div class="cp-controls">
        ${profilePillsHtml}
        ${
          hasServerToolsCap()
            ? `<button type="button" class="btn-ghost btn-xs" data-refresh="1" ${state.refreshing ? "disabled" : ""} aria-label="${escapeHtml(t("refresh"))}">
                <svg class="${state.refreshing ? "spinning" : ""}" width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><polyline points="23 4 23 10 17 10"/><path d="M20.49 15a9 9 0 1 1-2.12-9.36L23 10"/></svg>
                <span>${escapeHtml(state.refreshing ? t("refreshing") : t("refresh"))}</span>
              </button>`
            : ""
        }
        <div class="lang-switch" role="group" aria-label="Language">
          <button type="button" class="lang-btn ${state.lang === "en" ? "active" : ""}" data-set-lang="en">EN</button>
          <button type="button" class="lang-btn ${state.lang === "zh" ? "active" : ""}" data-set-lang="zh">中</button>
        </div>
      </div>
    </header>`;

  if (state.loading && !d) {
    rootEl.innerHTML = `<div class="cockpit-shell">${headerHtml}<div class="panel"><div class="empty-state">${escapeHtml(t("connecting"))}</div></div></div>`;
    return;
  }

  if (state.cancelled && !d) {
    rootEl.innerHTML = `<div class="cockpit-shell">${headerHtml}<div class="panel"><div class="empty-state">${escapeHtml(t("cancelled"))}</div></div></div>`;
    return;
  }

  if (state.errorText && !d) {
    rootEl.innerHTML = `<div class="cockpit-shell">${headerHtml}<div class="panel"><div class="empty-state">${escapeHtml(state.errorText)}</div></div></div>`;
    return;
  }

  // 1) Compact Status Strip: Cache Warmth + Context + Quota Alerts (auto-hides when empty)
  const ctxTok = Number(h.context_tokens || 0);
  const ctxLim = Math.max(1, Number(h.context_limit || 200_000));
  const ctxPct = Math.max(0, Math.min(100, Math.round((ctxTok / ctxLim) * 100)));
  const ctxState = ctxPct >= 88 ? "err" : ctxPct >= 70 ? "warn" : "ok";
  const cacheHitPct = Number(h.cache_hit_pct ?? 0);
  const w = computeWarmthSnapshot();
  const ttlBadgeText = `${fmtDurationSec(w.ttl)} ${w.source === "empirical" ? t("ttlEmpirical") : t("ttlDefault")}`;
  const modelName = h.active_model || "—";

  const rawQuotaAlerts = Array.isArray(d?.quota_alerts) ? d.quota_alerts : [];
  // Keep healthy Orchestrator sessions calm: topbar already displays [Orchestrator] badge
  const quotaAlerts = rawQuotaAlerts.filter((al) => {
    const code = String(al?.code || "").toLowerCase();
    const sev = String(al?.severity || "info").toLowerCase();
    if (isOrchestrator && code === "orchestrator_active" && sev === "info") {
      return false;
    }
    return true;
  });
  const alertsHtml = quotaAlerts.length
    ? `<div class="alerts-drawer" data-quota-alerts="1" role="region" aria-label="Quota Alerts">
        ${quotaAlerts
          .map((al) => {
            const sev = String(al?.severity || "info").toLowerCase();
            const pillCls = mapSeverityPillCls(sev, al?.code);
            const loc = localizeQuotaAlert(al);
            const showCompactQuick = al?.code === "zero_cache_streak" && hasMessageCap();
            return `
              <div class="alert-row ${escapeHtml(sev)}" data-alert-code="${escapeHtml(al?.code || "")}">
                <div class="alert-copy">
                  <div class="alert-head">
                    <span class="status-pill ${pillCls}">${escapeHtml(loc.badgeText)}</span>
                    <span>${escapeHtml(loc.title)}</span>
                  </div>
                  ${loc.detail ? `<span class="alert-detail">${escapeHtml(loc.detail)}</span>` : ""}
                  ${loc.hint ? `<span class="alert-hint">${escapeHtml(loc.hint)}</span>` : ""}
                </div>
                ${
                  showCompactQuick
                    ? `<button type="button" class="btn-danger btn-xs" data-send-compact="1">${escapeHtml(t("sendCompact"))}</button>`
                    : ""
                }
              </div>`;
          })
          .join("")}
      </div>`
    : "";

  const statusStripHtml = `
    <section class="panel status-strip" aria-label="Session Status">
      <div class="gauge-grid">
        <div class="gauge-cell">
          <div class="gauge-row">
            <div class="gauge-left">
              <span class="gauge-label">${escapeHtml(t("cacheLabel"))}</span>
              <span id="cp-warmth-pill" class="status-pill ${w.status}">${escapeHtml(w.label)}</span>
              <span class="mono-tag">${escapeHtml(ttlBadgeText)}</span>
            </div>
            <span id="cp-warmth-clock" class="gauge-readout">${escapeHtml(fmtDurationSec(w.remaining))} / ${escapeHtml(fmtDurationSec(w.ttl))}</span>
          </div>
          <div class="meter-track" role="progressbar" aria-valuemin="0" aria-valuemax="${w.ttl}" aria-valuenow="${w.remaining}">
            <div id="cp-warmth-fill" class="meter-fill ${w.status}" style="width:${w.remaining === 0 ? 3 : w.pct}%"></div>
            <span class="meter-tick" style="left:50%"></span>
          </div>
          <div class="gauge-sub">
            <span>${cacheHitPct.toFixed(1)}% ${escapeHtml(t("cacheHitUnit"))}</span>
            <span class="gauge-model" data-tip="${escapeHtml(modelName)}" data-tip-align="right">${escapeHtml(modelName)}</span>
          </div>
        </div>

        <div class="gauge-cell">
          <div class="gauge-row">
            <div class="gauge-left">
              <span class="gauge-label">${escapeHtml(t("contextLabel"))}</span>
              <span class="status-pill ${ctxState}">${ctxPct}%</span>
            </div>
            <span class="gauge-readout">${escapeHtml(fmtTokens(ctxTok))} / ${escapeHtml(fmtTokens(ctxLim))}</span>
          </div>
          <div class="meter-track" role="progressbar" aria-valuemin="0" aria-valuemax="100" aria-valuenow="${ctxPct}">
            <div class="meter-fill ${ctxState}" style="width:${Math.max(2, ctxPct)}%"></div>
            <span class="meter-tick" style="left:70%"></span>
            <span class="meter-tick" style="left:88%"></span>
          </div>
          <div class="gauge-sub">
            <span>${escapeHtml(pathBasename(d?.workspace || "") || currentProfile)}</span>
            <span>${escapeHtml(currentProfile)}</span>
          </div>
        </div>
      </div>
      ${alertsHtml}
    </section>`;

  // 2) Live Radar Attention Strip (Normal Collapses / Abnormal Auto-Surfaces)
  const rs = d?.radar_summary || null;
  const attentionItems = collectAttentionItems(d);
  const subs = Array.isArray(d?.subagents) ? d.subagents : [];
  const workingCnt = Number(
    rs?.working ?? subs.filter((s) => ["active", "running", "working"].includes(String(s?.state || "").toLowerCase())).length
  );
  const waitingCnt = Number(rs?.waiting ?? 0);
  const stalledCnt = Number(
    rs?.stalled ?? attentionItems.filter((it) => it.state === "stalled").length
  );
  const errorCnt = Number(
    rs?.error ?? attentionItems.filter((it) => it.state === "error" || it.state === "error_loop").length
  );

  const countPills = [];
  if (workingCnt > 0) countPills.push(`<span class="status-pill ok">${workingCnt} ${escapeHtml(t("radarWorking"))}</span>`);
  if (waitingCnt > 0) countPills.push(`<span class="status-pill warn">${waitingCnt} ${escapeHtml(t("radarWaiting"))}</span>`);
  if (stalledCnt > 0) countPills.push(`<span class="status-pill warn">${stalledCnt} ${escapeHtml(t("radarStalled"))}</span>`);
  if (errorCnt > 0) countPills.push(`<span class="status-pill err">${errorCnt} ${escapeHtml(t("radarError"))}</span>`);
  if (!countPills.length) {
    countPills.push(`<span class="status-pill ok">${escapeHtml(t("radarAllHealthy"))}</span>`);
  }

  const attentionListHtml = attentionItems.length
    ? `<div class="attention-list" data-radar-attention="1">
        ${attentionItems
          .map((item, idx) => {
            const isErr = item.state.includes("err") || item.state.includes("loop");
            const btns = [];
            if (hasMessageCap()) {
              btns.push(
                `<button type="button" class="${isErr ? "btn-danger" : "btn-warn"} btn-xs" data-rescue-send="${idx}">${escapeHtml(isErr ? t("rescueBtn") : t("nudgeBtn"))}</button>`
              );
            }
            if (hasUpdateContextCap()) {
              btns.push(
                `<button type="button" class="btn-ghost btn-xs" data-rescue-attach="${idx}">${escapeHtml(t("attachBtn"))}</button>`
              );
            }
            btns.push(
              `<button type="button" class="btn-ghost btn-xs" data-rescue-copy="${idx}">${escapeHtml(t("copyBtn"))}</button>`
            );
            return `
              <div class="attention-card ${isErr ? "err" : ""}">
                <div class="attention-main">
                  <div class="attention-top">
                    <span class="mono-tag">${escapeHtml(item.client.toUpperCase())}</span>
                    <span class="status-pill ${isErr ? "err" : "warn"}">${escapeHtml(item.state)}</span>
                    ${item.idle_secs > 0 ? `<span class="mono-tag">${escapeHtml(fmtDurationSec(item.idle_secs))}</span>` : ""}
                    <span class="attention-title" data-tip="${escapeHtml(item.title)}" data-tip-align="left">${escapeHtml(item.title)}</span>
                  </div>
                  <span class="attention-reason" data-tip="${escapeHtml(item.alert_reason)}" data-tip-align="left">${escapeHtml(item.alert_reason)}</span>
                </div>
                <div class="attention-actions">${btns.join("")}</div>
              </div>`;
          })
          .join("")}
      </div>`
    : "";

  const radarStripCls = errorCnt > 0 ? "has-critical" : attentionItems.length > 0 ? "has-attention" : "";
  const radarStripHtml = `
    <section class="panel radar-strip ${radarStripCls}" aria-label="${escapeHtml(t("radarHeading"))}">
      <div class="radar-head">
        <span class="panel-title">${escapeHtml(t("radarHeading"))}</span>
        <div class="radar-counts">${countPills.join("")}</div>
      </div>
      ${attentionListHtml}
    </section>`;

  // 3) 1-Click SEP-1865 Action Bar + Latest WAL Diff Drawer + Sidecar Hyper Deck Pointer
  const txs = Array.isArray(d?.recent_txs) ? d.recent_txs : [];
  const latestTx = txs[0] || null;
  const actionButtons = [];
  if (hasMessageCap()) {
    actionButtons.push(
      `<button type="button" class="btn-accent btn-xs" data-send-compact="1">${escapeHtml(t("sendCompact"))}</button>`
    );
    actionButtons.push(
      `<button type="button" class="${attentionItems.length ? "btn-warn" : "btn-ghost"} btn-xs" data-stall-nudge="1">${escapeHtml(t("stallNudge"))}</button>`
    );
  }
  if (hasUpdateContextCap()) {
    actionButtons.push(
      `<button type="button" class="btn-ghost btn-xs" data-attach-health="1">${escapeHtml(t("attachContext"))}</button>`
    );
  }
  if (hasServerToolsCap() && latestTx?.tx_id) {
    actionButtons.push(
      `<button type="button" class="btn-ghost btn-xs" data-open-latest-diff="${escapeHtml(latestTx.tx_id)}">${escapeHtml(state.latestDiffOpen ? t("hideWalDiff") : t("latestWalDiff"))}</button>`
    );
  }

  let latestTxDrawerHtml = "";
  if (state.latestDiffOpen && latestTx && state.diffState) {
    const isRolling = state.rollingBackTxId === latestTx.tx_id;
    const isConfirming = state.confirmRollbackTxId === latestTx.tx_id;
    let rbCtrl = "";
    if (latestTx.rolled_back) {
      rbCtrl = `<span class="status-pill muted">${escapeHtml(t("rolledBack"))}</span>`;
    } else if (hasServerToolsCap()) {
      if (isRolling) {
        rbCtrl = `<button type="button" class="btn-danger btn-xs" disabled aria-busy="true">${SPINNER_SVG}<span>${escapeHtml(t("rollingBack"))}</span></button>`;
      } else if (isConfirming) {
        rbCtrl = `
          <button type="button" class="btn-ghost btn-xs" data-cancel-tx-rb="1">${escapeHtml(t("cancelBtn"))}</button>
          <button type="button" class="btn-danger solid btn-xs" data-confirm-tx-rb="${escapeHtml(latestTx.tx_id)}">${escapeHtml(state.preflightRequiresForce ? t("forceConfirmBtn") : t("confirmBtn"))}</button>`;
      } else {
        rbCtrl = `<button type="button" class="btn-danger btn-xs" data-arm-tx-rb="${escapeHtml(latestTx.tx_id)}">${escapeHtml(t("rollbackBtn"))}</button>`;
      }
    }

    let diffContent = "";
    if (state.diffState.loading) {
      diffContent = `<div class="empty-state">${escapeHtml(t("diffLoading"))}</div>`;
    } else if (state.diffState.error) {
      diffContent = `<div class="empty-state">${escapeHtml(state.diffState.error)}</div>`;
    } else {
      const secs = parseUnifiedDiff(state.diffState.data?.diff_text || "", state.diffState.data?.files || []);
      diffContent = renderDiffSectionsHtml(secs, state.collapsedFiles, t("diffEmpty"), t("openFileTip"));
    }

    latestTxDrawerHtml = `
      <div class="tx-drawer">
        <div class="tx-drawer-head">
          <div class="tx-drawer-meta">
            <span class="mono-tag">${escapeHtml(latestTx.tx_id)}</span>
            <span>${escapeHtml(latestTx.summary || latestTx.tx_id)}</span>
            <span>· ${escapeHtml(fmtRelTime(latestTx.created_at, state.lang))} · ${Number(latestTx.files_count ?? 0)}${escapeHtml(t("filesUnit"))}</span>
          </div>
          <div class="action-group">${rbCtrl}</div>
        </div>
        <div class="tx-drawer-body">${diffContent}</div>
      </div>`;
  }

  const actionCardHtml = `
    <section class="panel action-bar-card" aria-label="Quick Actions">
      ${actionButtons.length ? `<div class="action-bar"><div class="action-group">${actionButtons.join("")}</div></div>` : ""}
      ${latestTxDrawerHtml}
      <div class="deck-pointer">
        <div class="deck-pointer-copy">
          <span>${escapeHtml(t("deckHint"))}</span>
          <strong>${escapeHtml(t("deckOpenName"))}</strong>
          <code class="deck-uri">${escapeHtml(HYPER_DECK_URI)}</code>
        </div>
        <button type="button" class="btn-ghost btn-xs" data-copy-deck-uri="${escapeHtml(HYPER_DECK_URI)}">${escapeHtml(t("copyUriBtn"))}</button>
      </div>
    </section>`;

  rootEl.innerHTML = `
    <div class="cockpit-shell">
      ${headerHtml}
      ${statusStripHtml}
      ${radarStripHtml}
      ${actionCardHtml}
    </div>`;
}

// Delegated interactions
rootEl.addEventListener("click", async (ev) => {
  const langBtn = ev.target.closest("[data-set-lang]");
  if (langBtn) {
    state.lang = langBtn.getAttribute("data-set-lang") === "zh" ? "zh" : "en";
    state.langManual = true;
    render();
    return;
  }

  if (ev.target.closest("[data-refresh]")) {
    fetchCockpitData();
    return;
  }

  const profBtn = ev.target.closest("[data-profile]");
  if (profBtn) {
    setProfile(profBtn.getAttribute("data-profile") || "");
    return;
  }

  if (ev.target.closest("[data-send-compact]")) {
    sendConversationMessage("/compact", t("toastCompactSent"));
    return;
  }

  if (ev.target.closest("[data-stall-nudge]")) {
    sendConversationMessage(buildStallNudgePrompt(state.data), t("toastNudgeSent"));
    return;
  }

  if (ev.target.closest("[data-attach-health]")) {
    attachDiagnosticContext(buildHealthDiagText());
    return;
  }

  const rescueSendBtn = ev.target.closest("[data-rescue-send]");
  if (rescueSendBtn) {
    const idx = Number(rescueSendBtn.getAttribute("data-rescue-send"));
    const item = collectAttentionItems(state.data)[idx];
    if (item) {
      sendConversationMessage(buildItemNudgePrompt(item), t("toastRescueSent"));
    }
    return;
  }

  const rescueAttachBtn = ev.target.closest("[data-rescue-attach]");
  if (rescueAttachBtn) {
    const idx = Number(rescueAttachBtn.getAttribute("data-rescue-attach"));
    const item = collectAttentionItems(state.data)[idx];
    if (item) {
      attachDiagnosticContext(buildItemDiagText(item));
    }
    return;
  }

  const rescueCopyBtn = ev.target.closest("[data-rescue-copy]");
  if (rescueCopyBtn) {
    const idx = Number(rescueCopyBtn.getAttribute("data-rescue-copy"));
    const item = collectAttentionItems(state.data)[idx];
    if (item) {
      const ok = await copyToClipboard(buildItemNudgePrompt(item));
      showToast(ok ? t("toastCopied") : t("toastCopyFail"));
    }
    return;
  }

  const latestDiffBtn = ev.target.closest("[data-open-latest-diff]");
  if (latestDiffBtn) {
    toggleLatestTxDiff(latestDiffBtn.getAttribute("data-open-latest-diff") || "");
    return;
  }

  const armRb = ev.target.closest("[data-arm-tx-rb]");
  if (armRb) {
    armTxRollback(armRb.getAttribute("data-arm-tx-rb") || "");
    return;
  }

  if (ev.target.closest("[data-cancel-tx-rb]")) {
    if (!rollbackInFlightLock) {
      state.confirmRollbackTxId = "";
      state.preflightRequiresForce = false;
      render();
    }
    return;
  }

  const confirmRb = ev.target.closest("[data-confirm-tx-rb]");
  if (confirmRb) {
    performTxRollback(confirmRb.getAttribute("data-confirm-tx-rb") || "");
    return;
  }

  const copyDeckBtn = ev.target.closest("[data-copy-deck-uri]");
  if (copyDeckBtn) {
    const uri = copyDeckBtn.getAttribute("data-copy-deck-uri") || HYPER_DECK_URI;
    const ok = await copyToClipboard(uri);
    showToast(ok ? t("toastUriCopied") : t("toastCopyFail"));
    return;
  }

  const toggleFile = ev.target.closest("[data-toggle-file]");
  if (toggleFile) {
    const key = toggleFile.getAttribute("data-toggle-file") || "";
    if (state.collapsedFiles.has(key)) state.collapsedFiles.delete(key);
    else state.collapsedFiles.add(key);
    render();
    return;
  }

  const openFile = ev.target.closest("[data-open-file]");
  if (openFile) {
    const abs = openFile.getAttribute("data-open-file") || "";
    const out = await openFileInAuxPane(app, abs);
    if (out.status === "ok") showToast(`${t("toastOpened")}: ${pathBasename(abs)}`);
    else if (out.status === "unavailable") showToast(t("toastPaneUnavailable"));
  }
});

// Register all handlers BEFORE app.connect()
app.ontoolinput = () => {
  state.receivedToolInput = true;
  state.cancelled = false;
  if (!state.data) {
    state.loading = true;
    render();
  }
};

app.ontoolresult = (result) => {
  state.receivedToolResult = true;
  if (result?.isError) {
    state.loading = false;
    state.errorText = extractTextContent(result) || "Cockpit tool failed";
    render();
    return;
  }
  const sc = extractStructured(result);
  if (sc) {
    applyCockpitPayload(sc);
  } else if (hasServerToolsCap()) {
    fetchCockpitData();
  } else {
    state.loading = false;
    state.errorText = extractTextContent(result) || "No telemetry payload received.";
    render();
  }
};

app.ontoolcancelled = () => {
  state.loading = false;
  state.cancelled = true;
  render();
};

app.onhostcontextchanged = (ctx) => {
  applyHostContext(ctx);
  if (ctx?.locale && !state.langManual) {
    state.lang = detectLocaleLang(ctx.locale);
    render();
  }
};

async function boot() {
  render();
  try {
    await app.connect();
    state.connected = true;
    state.capabilities = app.getHostCapabilities() || {};
    const ctx = app.getHostContext();
    applyHostContext(ctx);
    if (ctx?.locale && !state.langManual) {
      state.lang = detectLocaleLang(ctx.locale);
    }
    render();

    setInterval(updateLiveWarmthDom, 1000);

    setTimeout(() => {
      if (!state.receivedToolResult && !state.receivedToolInput && !state.data && hasServerToolsCap()) {
        fetchCockpitData();
      }
    }, 800);
  } catch (err) {
    state.loading = false;
    state.errorText = String(err?.message || err || "Failed to connect to MCP Apps host");
    render();
  }
}

boot();
