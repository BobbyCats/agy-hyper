#!/usr/bin/env node
/**
 * Zero-dependency Node.js smoke & SEP-1865 protocol verification suite
 * for AGY Hyper MCP Apps (`tx-diff.html` and `cockpit.html`).
 */

import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import vm from "node:vm";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const MAX_APP_BYTES = 1024 * 1024; // 1 MiB ceiling

function extractSingleTag(html, tag) {
  const re = new RegExp(`<${tag}[^>]*>([\\s\\S]*?)<\\/${tag}>`, "gi");
  const matches = [...html.matchAll(re)];
  assert.equal(matches.length, 1, `Expected exactly 1 <${tag}> block, found ${matches.length}`);
  return matches[0][1];
}

function verifyStaticHygiene(filename) {
  const filePath = path.join(__dirname, filename);
  assert.ok(fs.existsSync(filePath), `${filename} must exist`);
  const html = fs.readFileSync(filePath, "utf8");
  const bytes = Buffer.byteLength(html, "utf8");
  assert.ok(bytes > 1024, `${filename} looks unexpectedly small (${bytes}B)`);
  assert.ok(bytes < MAX_APP_BYTES, `${filename} exceeds 1 MiB (${bytes}B)`);
  assert.ok(/^<!DOCTYPE html>/i.test(html.trim()), `${filename} must start with <!DOCTYPE html>`);
  assert.ok(/<\/html>\s*$/i.test(html), `${filename} must end with </html>`);

  const css = extractSingleTag(html, "style");
  const js = extractSingleTag(html, "script");

  const htmlNoScript = html.replace(/<script[\s\S]*?<\/script>/gi, "");
  assert.ok(
    !/(?:src|href)\s*=\s*["']https?:\/\//i.test(htmlNoScript),
    `${filename} must not reference external http(s) src/href`
  );
  assert.ok(!/@import\s+/i.test(css), `${filename} CSS must not contain @import`);
  assert.ok(!/url\(\s*["']?https?:\/\//i.test(css), `${filename} CSS must not load remote url()`);
  assert.ok(!/\beval\s*\(/.test(js), `${filename} must not contain eval(`);
  assert.ok(!/\bnew\s+Function\s*\(/.test(js), `${filename} must not contain new Function(`);

  new vm.Script(js, { filename });

  return { html, css, js, bytes };
}

function verifySourceHygiene() {
  const srcDir = path.join(__dirname, "src");
  const usersRe = new RegExp("/" + "Users/|C:\\\\" + "Users\\\\", "i");
  for (const name of fs.readdirSync(srcDir)) {
    const raw = fs.readFileSync(path.join(srcDir, name), "utf8");
    const codeOnly = raw
      .replace(/\/\*[\s\S]*?\*\//g, "")
      .replace(/^\s*\/\/.*$/gm, "");
    assert.ok(
      !/\b(localStorage|sessionStorage|indexedDB|document\.cookie)\b/.test(codeOnly),
      `src/${name} must not rely on browser storage`
    );
    assert.ok(
      !/\b(fetch\s*\(|new\s+WebSocket\s*\()/.test(codeOnly),
      `src/${name} must not make direct fetch/WebSocket network calls`
    );
    assert.ok(
      !usersRe.test(raw),
      `src/${name} must not contain personal filesystem paths`
    );
    if (name.endsWith(".js") || name.endsWith(".html")) {
      assert.ok(
        !/(?<![A-Za-z0-9_-])title\s*=\s*["'`]/.test(codeOnly),
        `src/${name} must not use native HTML title= attributes`
      );
      assert.ok(
        !/<select[\s>]/i.test(codeOnly),
        `src/${name} must not use native <select> tags`
      );
    }
  }
}

/**
 * Minimal DOM + postMessage host harness to execute real bundled HTML scripts
 * and drive SEP-1865 JSON-RPC 2.0 handshakes, notifications, and clicks.
 */
function createDomAndHostHarness({ js, filename, hostCapabilities, hostContext, onHostRequest }) {
  const messageListeners = [];
  const sentToHost = [];
  const intervals = [];
  const timeouts = [];

  class FakeElement {
    constructor(tagName, id = "") {
      this.tagName = tagName.toUpperCase();
      this.id = id;
      this.attrs = new Map();
      this.classSet = new Set();
      this.styleProps = new Map();
      this._innerHTML = "";
      this.textContent = "";
      this.listeners = new Map();
      this.scrollHeight = 420;
      this.style = new Proxy(
        {},
        {
          set: (_t, prop, val) => {
            this.styleProps.set(String(prop), String(val));
            return true;
          },
          get: (_t, prop) => {
            if (prop === "setProperty") {
              return (k, v) => this.styleProps.set(k, String(v));
            }
            if (prop === "getPropertyValue") {
              return (k) => this.styleProps.get(k) || "";
            }
            return this.styleProps.get(String(prop)) || "";
          },
        }
      );
      this.classList = {
        add: (...c) => c.forEach((x) => this.classSet.add(x)),
        remove: (...c) => c.forEach((x) => this.classSet.delete(x)),
        contains: (c) => this.classSet.has(c),
        toggle: (c, force) => {
          const on = force === undefined ? !this.classSet.has(c) : Boolean(force);
          if (on) this.classSet.add(c);
          else this.classSet.delete(c);
        },
      };
    }
    set innerHTML(val) {
      this._innerHTML = String(val ?? "");
    }
    get innerHTML() {
      return this._innerHTML;
    }
    setAttribute(k, v) {
      this.attrs.set(k, String(v));
    }
    getAttribute(k) {
      return this.attrs.has(k) ? this.attrs.get(k) : null;
    }
    addEventListener(type, fn) {
      if (!this.listeners.has(type)) this.listeners.set(type, []);
      this.listeners.get(type).push(fn);
    }
    removeEventListener(type, fn) {
      const list = this.listeners.get(type);
      if (!list) return;
      const idx = list.indexOf(fn);
      if (idx !== -1) list.splice(idx, 1);
    }
    dispatchClick(attrName, attrValue) {
      const target = {
        closest(selector) {
          const m = selector.match(/^\[([a-z0-9-]+)\]$/i);
          if (m && m[1] === attrName) {
            return {
              getAttribute: (k) => (k === attrName ? String(attrValue) : null),
            };
          }
          return null;
        },
      };
      for (const fn of this.listeners.get("click") || []) {
        fn({ target });
      }
    }
    appendChild() {}
    remove() {}
    select() {}
    getBoundingClientRect() {
      return { width: 640, height: this.scrollHeight };
    }
  }

  const documentElement = new FakeElement("html");
  documentElement.scrollHeight = 1480;
  const head = new FakeElement("head");
  const body = new FakeElement("body");
  body.scrollHeight = 1480;
  const appEl = new FakeElement("div", "app");
  const toastEl = new FakeElement("div", "toast");
  toastEl.classList.add("hidden");

  const elementsById = new Map([
    ["app", appEl],
    ["toast", toastEl],
  ]);

  const hostParent = {
    postMessage(msg) {
      sentToHost.push(msg);
      if (msg && msg.jsonrpc === "2.0" && msg.id !== undefined && msg.method) {
        queueMicrotask(async () => {
          try {
            if (msg.method === "ui/initialize") {
              deliverFromHost({
                jsonrpc: "2.0",
                id: msg.id,
                result: {
                  protocolVersion: "2026-01-26",
                  hostInfo: { name: "antigravity-test-host", version: "1.0.0" },
                  hostCapabilities,
                  hostContext,
                },
              });
              return;
            }
            const reply = await onHostRequest(msg);
            if (reply && reply.error) {
              deliverFromHost({ jsonrpc: "2.0", id: msg.id, error: reply.error });
            } else {
              deliverFromHost({ jsonrpc: "2.0", id: msg.id, result: reply ?? {} });
            }
          } catch (err) {
            deliverFromHost({
              jsonrpc: "2.0",
              id: msg.id,
              error: { code: -32603, message: String(err?.message || err) },
            });
          }
        });
      }
    },
  };

  function deliverFromHost(data) {
    const ev = { data, source: hostParent, origin: "null" };
    for (const fn of [...messageListeners]) {
      fn(ev);
    }
  }

  const quietConsole = {
    log: () => {},
    debug: () => {},
    info: () => {},
    warn: (...a) => console.warn(...a),
    error: (...a) => console.error(...a),
  };

  const sandbox = {
    console: quietConsole,
    URL,
    Date,
    Math,
    JSON,
    Map,
    Set,
    WeakMap,
    WeakSet,
    Promise,
    Error,
    TypeError,
    RegExp,
    Array,
    Object,
    String,
    Number,
    Boolean,
    Symbol,
    Intl,
    Uint8Array,
    TextEncoder,
    TextDecoder,
    AbortController,
    AbortSignal,
    queueMicrotask,
    setTimeout: (fn, ms) => {
      const id = setTimeout(fn, ms);
      timeouts.push(id);
      return id;
    },
    clearTimeout: (id) => clearTimeout(id),
    setInterval: (fn, ms) => {
      const id = setInterval(fn, ms);
      intervals.push(id);
      return id;
    },
    clearInterval: (id) => clearInterval(id),
    requestAnimationFrame: (fn) => {
      const id = setTimeout(() => fn(Date.now()), 0);
      timeouts.push(id);
      return id;
    },
    ResizeObserver: class {
      observe() {}
      disconnect() {}
    },
    navigator: {
      language: hostContext?.locale || "en-US",
      clipboard: {
        writeText: async () => {},
      },
    },
    document: {
      documentElement,
      head,
      body,
      getElementById: (id) => elementsById.get(id) || null,
      createElement: (tag) => new FakeElement(tag),
      execCommand: () => true,
    },
  };

  sandbox.window = {
    parent: hostParent,
    innerWidth: 640,
    innerHeight: 600,
    addEventListener(type, fn) {
      if (type === "message") messageListeners.push(fn);
    },
    removeEventListener(type, fn) {
      if (type === "message") {
        const idx = messageListeners.indexOf(fn);
        if (idx !== -1) messageListeners.splice(idx, 1);
      }
    },
    document: sandbox.document,
    navigator: sandbox.navigator,
  };
  sandbox.self = sandbox.window;
  sandbox.globalThis = sandbox;

  // Enforce strict CSP runtime parity (forbid eval / new Function / wasm codegen)
  const ctx = vm.createContext(sandbox, {
    codeGeneration: { strings: false, wasm: false },
  });
  vm.runInContext(js, ctx, { filename });

  return {
    appEl,
    toastEl,
    documentElement,
    sentToHost,
    deliverFromHost,
    cleanup() {
      intervals.forEach((id) => clearInterval(id));
      timeouts.forEach((id) => clearTimeout(id));
    },
  };
}

const tick = (ms = 25) => new Promise((r) => setTimeout(r, ms));

async function testTxDiff(js) {
  let togglePaneRejectWith32601 = false;
  let rejectPreflight = false;
  let rollbackExecCount = 0;

  const h = createDomAndHostHarness({
    js,
    filename: "tx-diff.html",
    hostCapabilities: { serverTools: {} },
    hostContext: {
      theme: "dark",
      locale: "en-US",
      containerDimensions: { maxHeight: 800 },
      styles: {
        variables: {
          "--color-background-primary": "#0b0e14",
          "--color-text-primary": "#f1f5f9",
        },
      },
    },
    async onHostRequest(msg) {
      if (msg.method === "tools/call") {
        const { name, arguments: args } = msg.params;
        if (name === "hyper_app_tx_diff") {
          return {
            content: [{ type: "text", text: "diff" }],
            structuredContent: {
              tx_id: args.tx_id,
              diff_text: [
                "--- a/src/main.rs",
                "+++ b/src/main.rs",
                "@@ -10,3 +10,4 @@",
                " fn main() {",
                "-    old_call();",
                "+    new_call();",
                "+    audit_ok();",
                " }",
              ].join("\n"),
              files: [{ path: "src/main.rs", abs_path: "/workspace/src/main.rs", added: 2, removed: 1 }],
            },
          };
        }
        if (name === "hyper_app_tx_rollback") {
          if (args.preflight) {
            if (rejectPreflight) {
              return { error: { code: -32602, message: "preflight not supported" } };
            }
            return {
              content: [{ type: "text", text: "preflight" }],
              structuredContent: {
                preflight: true,
                tx_id: args.tx_id,
                files: [
                  {
                    path: "src/main.rs",
                    exists: true,
                    current_etag: "bbb",
                    expected_post_etag: "aaa",
                    drifted: true,
                  },
                ],
                drift_count: 1,
                requires_force: true,
                rewind_note: "Rewinds workspace files via AGY Hyper WAL (complements AGY Chat-Only Rewind).",
              },
            };
          }
          // Delay execution slightly to test strict in-flight double-click lock
          rollbackExecCount++;
          await tick(45);
          return {
            content: [{ type: "text", text: "rolled back" }],
            structuredContent: {
              ok: true,
              tx_id: args.tx_id,
              message: "Restored 1 file atomically.",
              restored_files: ["src/main.rs"],
            },
          };
        }
      }
      if (msg.method === "com.google.antigravity/toggle-aux-pane") {
        if (togglePaneRejectWith32601) {
          return { error: { code: -32601, message: "Method not found" } };
        }
        return { isError: false };
      }
      return {};
    },
  });

  try {
    await tick(30);
    assert.ok(h.sentToHost.some((m) => m.method === "ui/initialize"), "tx-diff must send ui/initialize");
    assert.ok(
      h.sentToHost.some((m) => m.method === "ui/notifications/initialized"),
      "tx-diff must send ui/notifications/initialized"
    );
    assert.equal(h.documentElement.getAttribute("data-theme"), "dark");
    assert.equal(h.documentElement.style.getPropertyValue("--color-background-primary"), "#0b0e14");

    h.deliverFromHost({
      jsonrpc: "2.0",
      method: "ui/notifications/tool-input",
      params: { arguments: { action: "list" } },
    });
    await tick(10);
    assert.ok(h.appEl.innerHTML.includes("Loading WAL transactions"), "tx-diff must render loading state");

    h.deliverFromHost({
      jsonrpc: "2.0",
      method: "ui/notifications/tool-result",
      params: {
        content: [{ type: "text", text: "2 transactions" }],
        structuredContent: {
          action: "list",
          workspace: "/workspace/demo-repo",
          transactions: [
            {
              tx_id: "tx-1001",
              created_at: new Date().toISOString(),
              source: "hyper_edit",
              summary: "Refactor main call",
              files: [{ path: "src/main.rs", abs_path: "/workspace/src/main.rs", added: 2, removed: 1 }],
              rolled_back: false,
            },
            {
              tx_id: "tx-1000",
              created_at: new Date(Date.now() - 120_000).toISOString(),
              source: "native",
              summary: "Update config",
              files: [{ path: "Cargo.toml", abs_path: "/workspace/Cargo.toml", added: 1, removed: 0 }],
              rolled_back: false,
            },
          ],
          selected_tx_id: "tx-1001",
        },
      },
    });
    await tick(40);

    const diffCall = h.sentToHost.find(
      (m) => m.method === "tools/call" && m.params?.name === "hyper_app_tx_diff"
    );
    assert.ok(diffCall, "tx-diff must auto-call hyper_app_tx_diff when diff not in initial payload");
    assert.equal(diffCall.params.arguments.tx_id, "tx-1001");
    assert.ok(h.appEl.innerHTML.includes("diff-row-add"), "tx-diff must render added diff lines");
    assert.ok(h.appEl.innerHTML.includes("diff-row-del"), "tx-diff must render deleted diff lines");
    assert.ok(!/title="/.test(h.appEl.innerHTML), "tx-diff rendered DOM must have 0 native title= attrs");

    const sizeMsg = h.sentToHost.find((m) => m.method === "ui/notifications/size-changed");
    assert.ok(sizeMsg, "tx-diff must emit ui/notifications/size-changed");
    assert.ok(sizeMsg.params.height <= 800, `size-changed height (${sizeMsg.params.height}) must be <= 800`);

    // Click file button -> com.google.antigravity/toggle-aux-pane
    h.appEl.dispatchClick("data-open-file", "/workspace/src/main.rs");
    await tick(20);
    const paneReq = h.sentToHost.find((m) => m.method === "com.google.antigravity/toggle-aux-pane");
    assert.ok(paneReq, "tx-diff must send com.google.antigravity/toggle-aux-pane on file click");
    assert.equal(paneReq.params.tabType, "fileView");
    assert.equal(paneReq.params.uri, "file:///workspace/src/main.rs");

    // Graceful -32601 ignore
    togglePaneRejectWith32601 = true;
    h.appEl.dispatchClick("data-open-file", "/workspace/src/main.rs");
    await tick(20);

    // Step 1: Danger-Valve Pre-Flight (preflight: true) -> renders drift warning + --force indicator
    h.appEl.dispatchClick("data-arm-rb", "tx-1001");
    await tick(30);
    const pfCall = h.sentToHost.find(
      (m) =>
        m.method === "tools/call" &&
        m.params?.name === "hyper_app_tx_rollback" &&
        m.params?.arguments?.preflight === true
    );
    assert.ok(pfCall, "Step 1 rollback must call hyper_app_tx_rollback with preflight: true");
    assert.ok(h.appEl.innerHTML.includes("data-confirm-rb"), "Pre-flight drawer must render confirm button");
    assert.ok(h.appEl.innerHTML.includes("--force"), "Pre-flight drawer must surface --force indicator on ETag drift");
    assert.ok(h.appEl.innerHTML.includes("Chat-Only Rewind"), "Pre-flight drawer must surface WAL rewind note");

    // Step 2: Rapid 4x clicks on confirm -> strict in-flight double-click lock allows ONLY 1 call
    h.appEl.dispatchClick("data-confirm-rb", "tx-1001");
    h.appEl.dispatchClick("data-confirm-rb", "tx-1001");
    h.appEl.dispatchClick("data-confirm-rb", "tx-1001");
    h.appEl.dispatchClick("data-confirm-rb", "tx-1001");
    assert.ok(h.appEl.innerHTML.includes('aria-busy="true"'), "In-flight rollback must lock button with pending/spinner state");
    await tick(80);
    assert.equal(rollbackExecCount, 1, "Strict in-flight lock must execute rollback exactly once on rapid clicks");

    const execCalls = h.sentToHost.filter(
      (m) =>
        m.method === "tools/call" &&
        m.params?.name === "hyper_app_tx_rollback" &&
        !m.params?.arguments?.preflight
    );
    assert.equal(execCalls.length, 1, "Only 1 non-preflight rollback RPC may be sent");
    assert.equal(execCalls[0].params.arguments.tx_id, "tx-1001");
    assert.equal(execCalls[0].params.arguments.force, true, "Drifted pre-flight must confirm with force: true");
    assert.ok(h.appEl.innerHTML.includes("Rolled Back"), "UI must update live to Rolled Back");
    assert.ok(h.appEl.innerHTML.includes("Restored 1 file atomically."), "UI must show rollback banner");

    // Fallback test: select tx-1000 when host rejects preflight -> still opens local fallback drawer
    rejectPreflight = true;
    h.appEl.dispatchClick("data-select-tx", "tx-1000");
    await tick(25);
    h.appEl.dispatchClick("data-arm-rb", "tx-1000");
    await tick(30);
    assert.ok(h.appEl.innerHTML.includes("data-confirm-rb"), "Unsupported preflight must gracefully fall back to confirmation drawer");

    // Direct hyper_tx preflight tool-result must render pre-flight drawer directly (not emptyTx)
    h.deliverFromHost({
      jsonrpc: "2.0",
      method: "ui/notifications/tool-result",
      params: {
        content: [{ type: "text", text: "Pre-flight tx-9999: 1 file(s), 1 drifted (requires_force=true)." }],
        structuredContent: {
          preflight: true,
          tx_id: "tx-9999",
          files: [{ path: "src/main.rs", exists: true, current_etag: "aaa", expected_post_etag: "bbb", drifted: true }],
          drift_count: 1,
          requires_force: true,
          rewind_note: "AGY Hyper WAL rewinds workspace files only.",
        },
      },
    });
    await tick(25);
    assert.ok(h.appEl.innerHTML.includes("tx-9999"), "Direct preflight result must select tx_id");
    assert.ok(h.appEl.innerHTML.includes("preflight-drawer"), "Direct preflight result must render preflight drawer");
    assert.ok(h.appEl.innerHTML.includes("--force"), "Direct drifted preflight must flag --force");

    // Live theme & locale switch via host-context-changed
    h.deliverFromHost({
      jsonrpc: "2.0",
      method: "ui/notifications/host-context-changed",
      params: { theme: "light", locale: "zh-CN" },
    });
    await tick(20);
    assert.equal(h.documentElement.getAttribute("data-theme"), "light");
    assert.ok(h.appEl.innerHTML.includes("WAL 事务 Diff 与回滚"), "tx-diff must switch locale to zh");

    h.deliverFromHost({
      jsonrpc: "2.0",
      method: "ui/notifications/tool-cancelled",
      params: { reason: "user" },
    });
    await tick(10);
    assert.ok(h.appEl.innerHTML.includes("事务查询已取消"));
  } finally {
    h.cleanup();
  }
}

function sampleCockpitAbnormal() {
  return {
    version: "0.6.2",
    profile: "balanced",
    workspace: "/workspace/agy-hyper",
    orchestrator_active: true,
    health: {
      level: "warming",
      context_tokens: 148200,
      context_limit: 200000,
      cache_hit_pct: 84.6,
      cache_ttl_secs: 300,
      cache_ttl_source: "empirical",
      cache_age_secs: 54,
      active_model: "gemini-pro-orchestrator",
    },
    quota_alerts: [
      {
        code: "zero_cache_streak",
        severity: "critical",
        title: "3 consecutive zero-cache turns",
        detail: "Prefix cache missed 3 turns in a row (~92k uncached tokens).",
        action_hint: "Run /compact or batch edits into a single turn.",
        metric_value: 3,
      },
      {
        code: "four_x_agent_risk",
        severity: "warning",
        title: "Custom agent 4x quota multiplier risk",
        detail: "Custom subagent invocation detected.",
        action_hint: "Prefer default agent + AGENTS.md/skills to stay at 1x quota.",
      },
      {
        code: "banked_reset_ready",
        severity: "info",
        title: "Banked quota reset eligible (<20%)",
        detail: "Remaining quota is 17% — banked reset available.",
        metric_value: 17,
      },
    ],
    radar_summary: {
      total: 4,
      working: 2,
      waiting: 1,
      stalled: 1,
      error: 0,
      attention_items: [
        {
          session_id: "sess-stall-01",
          title: "Auth Token Refresh Worker",
          client: "agy",
          state: "stalled",
          idle_secs: 185,
          alert_reason: "Silent for 3m05s during test step",
        },
      ],
    },
    subagents: [
      {
        id: "sub-loop-02",
        role: "builder",
        state: "error_loop",
        stalled: false,
        crash_loop_count: 4,
        context_tokens: 91500,
        rescue_prompt: "Stop crash-looping builder #sub-loop-02 after 4 failures.",
      },
    ],
    recent_txs: [
      {
        tx_id: "tx-204",
        created_at: new Date().toISOString(),
        source: "hyper_edit",
        summary: "Add MCP resources handler",
        files_count: 2,
        rolled_back: false,
      },
    ],
  };
}

function sampleCockpitHealthy() {
  return {
    version: "0.6.2",
    profile: "balanced",
    workspace: "/workspace/agy-hyper",
    orchestrator_active: false,
    health: {
      level: "green",
      context_tokens: 42000,
      context_limit: 200000,
      cache_hit_pct: 91.2,
      cache_ttl_secs: 300,
      cache_ttl_source: "empirical",
      cache_age_secs: 20,
      active_model: "gemini-4-hydrogen-low",
    },
    quota_alerts: [],
    radar_summary: {
      total: 2,
      working: 1,
      waiting: 0,
      stalled: 0,
      error: 0,
      attention_items: [],
    },
    subagents: [],
    recent_txs: [],
  };
}

async function testCockpitActionStrip(js) {
  const h = createDomAndHostHarness({
    js,
    filename: "cockpit.html",
    hostCapabilities: {
      serverTools: {},
      message: { text: {} },
      updateModelContext: { text: {} },
    },
    hostContext: {
      theme: "dark",
      locale: "en-US",
      styles: { variables: { "--color-background-primary": "#0a0d13" } },
    },
    onHostRequest(msg) {
      if (msg.method === "tools/call") {
        const { name, arguments: args } = msg.params;
        if (name === "hyper_app_set_profile") {
          return {
            content: [{ type: "text", text: "ok" }],
            structuredContent: { ok: true, profile: args.profile },
          };
        }
        if (name === "hyper_app_cockpit_data") {
          return {
            content: [{ type: "text", text: "ok" }],
            structuredContent: sampleCockpitHealthy(),
          };
        }
        if (name === "hyper_app_tx_diff") {
          return {
            content: [{ type: "text", text: "diff" }],
            structuredContent: {
              tx_id: args.tx_id,
              diff_text: "--- a/src/mcp.rs\n+++ b/src/mcp.rs\n@@ -1,1 +1,2 @@\n pub fn mcp() {}\n+pub fn resources() {}",
              files: [{ path: "src/mcp.rs", abs_path: "/workspace/src/mcp.rs", added: 1, removed: 0 }],
            },
          };
        }
        if (name === "hyper_app_tx_rollback") {
          if (args.preflight) {
            return {
              content: [{ type: "text", text: "preflight" }],
              structuredContent: {
                preflight: true,
                tx_id: args.tx_id,
                files: [{ path: "src/mcp.rs", exists: true, drifted: false }],
                drift_count: 0,
                requires_force: false,
                rewind_note: "Rewinds workspace files via WAL.",
              },
            };
          }
          return {
            content: [{ type: "text", text: "ok" }],
            structuredContent: { ok: true, tx_id: args.tx_id, message: "Restored", restored_files: ["src/mcp.rs"] },
          };
        }
      }
      return {};
    },
  });

  try {
    await tick(30);
    assert.ok(h.sentToHost.some((m) => m.method === "ui/initialize"));
    assert.ok(h.sentToHost.some((m) => m.method === "ui/notifications/initialized"));

    h.deliverFromHost({
      jsonrpc: "2.0",
      method: "ui/notifications/tool-result",
      params: {
        content: [{ type: "text", text: "cockpit summary" }],
        structuredContent: sampleCockpitAbnormal(),
      },
    });
    await tick(25);

    // Verify focused Session Action Strip (no duplicated deep analytics SVG chart)
    assert.ok(!h.appEl.innerHTML.includes("usage-svg"), "Session Action Strip must NOT duplicate Hyper Deck usage chart");
    assert.ok(!/title="/.test(h.appEl.innerHTML), "cockpit rendered DOM must have 0 native title= attrs");
    assert.ok(h.appEl.innerHTML.includes("data-orchestrator-badge"), "Must render Orchestrator badge when orchestrator_active");
    assert.ok(h.appEl.innerHTML.includes("data-quota-alerts"), "Must auto-surface quota_alerts drawer when alerts exist");
    assert.ok(h.appEl.innerHTML.includes("zero_cache_streak"), "Must render zero_cache_streak alert");
    assert.ok(h.appEl.innerHTML.includes("four_x_agent_risk"), "Must render four_x_agent_risk alert");
    assert.ok(h.appEl.innerHTML.includes("banked_reset_ready"), "Must render banked_reset_ready alert");
    assert.ok(h.appEl.innerHTML.includes("data-radar-attention"), "Must surface radar_summary.attention_items");
    assert.ok(h.appEl.innerHTML.includes("Auth Token Refresh Worker"), "Must render radar attention session title");
    assert.ok(h.appEl.innerHTML.includes("sidecar://agy-hyper/hyper_deck/"), "Must point explicitly to Sidecar Hyper Deck");
    assert.ok(h.appEl.innerHTML.includes("data-send-compact"), "Action bar must expose Send /compact");
    assert.ok(h.appEl.innerHTML.includes("data-stall-nudge"), "Action bar must expose Stall Nudge");

    // Profile switch -> hyper_app_set_profile
    h.appEl.dispatchClick("data-profile", "hyper");
    await tick(25);
    const profCall = h.sentToHost.find(
      (m) => m.method === "tools/call" && m.params?.name === "hyper_app_set_profile"
    );
    assert.ok(profCall, "cockpit must call hyper_app_set_profile");
    assert.equal(profCall.params.arguments.profile, "hyper");

    // 1-click Send /compact -> ui/message
    h.appEl.dispatchClick("data-send-compact", "1");
    await tick(20);
    const compactMsg = h.sentToHost.find(
      (m) => m.method === "ui/message" && m.params?.content?.[0]?.text === "/compact"
    );
    assert.ok(compactMsg, "Send /compact must send ui/message with /compact");

    // 1-click Stall Nudge -> ui/message targeting top attention item
    h.appEl.dispatchClick("data-stall-nudge", "1");
    await tick(20);
    const nudgeMsg = h.sentToHost.find(
      (m) => m.method === "ui/message" && m.params?.content?.[0]?.text?.includes("Auth Token Refresh Worker")
    );
    assert.ok(nudgeMsg, "Stall Nudge must send ui/message targeting stalled radar session");

    // 1-click Subagent Rescue (index 1 in merged attention list)
    h.appEl.dispatchClick("data-rescue-send", "1");
    await tick(20);
    const rescueMsg = h.sentToHost.find(
      (m) => m.method === "ui/message" && m.params?.content?.[0]?.text?.includes("sub-loop-02")
    );
    assert.ok(rescueMsg, "Attention rescue must send ui/message with rescue prompt");

    // Attach diagnostic context -> ui/update-model-context
    h.appEl.dispatchClick("data-attach-health", "1");
    await tick(20);
    const ctxMsg = h.sentToHost.find((m) => m.method === "ui/update-model-context");
    assert.ok(ctxMsg, "Attach Context must send ui/update-model-context");
    assert.ok(ctxMsg.params.content[0].text.includes("Orchestrator: active"));

    // Latest WAL Diff drawer + rollback
    h.appEl.dispatchClick("data-open-latest-diff", "tx-204");
    await tick(25);
    assert.ok(h.appEl.innerHTML.includes("pub fn resources()"), "Action bar must open latest WAL diff");
    h.appEl.dispatchClick("data-arm-tx-rb", "tx-204");
    await tick(20);
    h.appEl.dispatchClick("data-confirm-tx-rb", "tx-204");
    await tick(25);
    assert.ok(h.appEl.innerHTML.includes("Rolled Back"), "Latest WAL rollback must update state live");

    // Normal Collapses test: refresh loads healthy snapshot -> alerts, orchestrator, and attention list collapse
    h.appEl.dispatchClick("data-refresh", "1");
    await tick(30);
    assert.ok(!h.appEl.innerHTML.includes("data-quota-alerts"), "Healthy snapshot must hide quota alerts drawer");
    assert.ok(!h.appEl.innerHTML.includes("data-orchestrator-badge"), "Inactive orchestrator must hide badge");
    assert.ok(!h.appEl.innerHTML.includes("data-radar-attention"), "Healthy radar must collapse attention drawer quietly");

    // Healthy Orchestrator session: header badge shows, redundant info orchestrator_active alert stays collapsed
    h.deliverFromHost({
      jsonrpc: "2.0",
      method: "ui/notifications/tool-result",
      params: {
        content: [{ type: "text", text: "ok" }],
        structuredContent: {
          ...sampleCockpitHealthy(),
          orchestrator_active: true,
          quota_alerts: [
            {
              code: "orchestrator_active",
              severity: "info",
              title: "Orchestrator mode active",
              detail: "Intentional planner + executor delegation.",
            },
          ],
        },
      },
    });
    await tick(20);
    assert.ok(h.appEl.innerHTML.includes("data-orchestrator-badge"), "Healthy orchestrator must show header badge");
    assert.ok(!h.appEl.innerHTML.includes("data-quota-alerts"), "Healthy orchestrator info-only alert must keep alerts drawer collapsed");
  } finally {
    h.cleanup();
  }
}

async function testCockpitGlobalSurface(js) {
  const h = createDomAndHostHarness({
    js,
    filename: "cockpit.html",
    hostCapabilities: { serverTools: {} }, // Global view: NO message, NO updateModelContext
    hostContext: { theme: "light", locale: "zh-CN" },
    onHostRequest() {
      return {};
    },
  });

  try {
    await tick(30);
    h.deliverFromHost({
      jsonrpc: "2.0",
      method: "ui/notifications/tool-result",
      params: {
        content: [{ type: "text", text: "cockpit" }],
        structuredContent: sampleCockpitAbnormal(),
      },
    });
    await tick(25);

    assert.equal(h.documentElement.getAttribute("data-theme"), "light");
    assert.ok(h.appEl.innerHTML.includes("全局视图"), "global view should auto-detect zh locale");
    assert.ok(!h.appEl.innerHTML.includes("data-send-compact"), "global view must hide Send /compact");
    assert.ok(!h.appEl.innerHTML.includes("data-stall-nudge"), "global view must hide Stall Nudge");
    assert.ok(!h.appEl.innerHTML.includes("data-attach-health"), "global view must hide Attach Context");
    assert.ok(!h.appEl.innerHTML.includes("data-rescue-send"), "global view must hide 1-Click Rescue");
    assert.ok(!h.appEl.innerHTML.includes("data-rescue-attach"), "global view must hide Attach Diag");
    assert.ok(h.appEl.innerHTML.includes("data-rescue-copy"), "global view should keep Copy fallback button");
  } finally {
    h.cleanup();
  }
}

async function main() {
  verifySourceHygiene();
  const tx = verifyStaticHygiene("tx-diff.html");
  const cp = verifyStaticHygiene("cockpit.html");

  await testTxDiff(tx.js);
  await testCockpitActionStrip(cp.js);
  await testCockpitGlobalSurface(cp.js);

  console.log("PASS: static hygiene, CSP compliance, zero eval/Function, and JS syntax checks");
  console.log(`  tx-diff.html : ${(tx.bytes / 1024).toFixed(1)} KiB`);
  console.log(`  cockpit.html : ${(cp.bytes / 1024).toFixed(1)} KiB`);
  console.log("PASS: tx-diff.html SEP-1865 handshake, auto-diff, pre-flight drift/--force, in-flight double-click lock, fallback, theme/locale");
  console.log("PASS: cockpit.html Session Action Strip (quota_alerts, orchestrator_active, radar_summary, normal collapses, 1-click actions, Hyper Deck link)");
  console.log("PASS: cockpit.html global view capability gating (conversation-only buttons hidden, zh-CN locale auto-detected)");
}

main().catch((err) => {
  console.error("VERIFY FAILED:", err);
  process.exit(1);
});
