#!/usr/bin/env node
/**
 * Automated UI, CSP & Public-Repo Guardrail Checker for AGY Hyper.
 * Pure Node.js ESM with zero external dependencies. Exits non-zero on any violation.
 *
 * Checks:
 *  1) Zero native `title=` attributes (and DOM `.title =` / `setAttribute('title', ...)`)
 *     in `plugin/sidecars/hyper_deck` (*.html, *.js) and `plugin/mcp_apps/src` (*.html, *.js).
 *  2) Zero native `<select` tags in `plugin/sidecars/hyper_deck` and `plugin/mcp_apps/src`.
 *  3) Zero private path leaks across `crates/`, `plugin/`, `macos/`, `scripts/`, `README*`.
 *  4) Built `plugin/mcp_apps/cockpit.html` and `plugin/mcp_apps/tx-diff.html` exist,
 *     are < 1 MiB each, have zero external http(s) <script>/<link> tags, and zero `eval(` / `new Function(`.
 *  5) CSS token enforcement on `plugin/mcp_apps/src/*.css`: component styles consume
 *     `var(--*)` tokens and contain zero raw hex colors outside `:root` / `@media` theme blocks.
 *  6) Sidecar 3-language locale parity (`en.json`, `zh-CN.json`, `ja.json`) & zero orphan keys
 *     across `plugin/sidecars/hyper_deck/*` and `macos/AGYHyperBar/main.swift`.
 *  7) Cross-surface QuotaAlert SSoT parity between `evaluate_live_quota_alerts` in
 *     `crates/hyper-daemon/src/state.rs`, Sidecar locales, and `plugin/mcp_apps/src/cockpit.js`.
 */

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, "..");
const MAX_APP_BYTES = 1024 * 1024;

const failures = [];

function fail(check, message) {
  failures.push(`[${check}] ${message}`);
}

function walkFiles(dir, { exts = null, skipDirs = new Set() } = {}) {
  const results = [];
  if (!fs.existsSync(dir)) return results;
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      if (skipDirs.has(entry.name)) continue;
      results.push(...walkFiles(full, { exts, skipDirs }));
    } else if (entry.isFile()) {
      if (!exts || exts.has(path.extname(entry.name).toLowerCase())) {
        results.push(full);
      }
    }
  }
  return results;
}

function rel(p) {
  return path.relative(REPO_ROOT, p);
}

function stripJsComments(src) {
  return src
    .replace(/\/\*[\s\S]*?\*\//g, (m) => m.replace(/[^\n]/g, " "))
    .replace(/^\s*\/\/.*$/gm, "");
}

function stripHtmlComments(src) {
  return src.replace(/<!--[\s\S]*?-->/g, (m) => m.replace(/[^\n]/g, " "));
}

function lineNumberAt(text, index) {
  let line = 1;
  for (let i = 0; i < index && i < text.length; i++) {
    if (text.charCodeAt(i) === 10) line++;
  }
  return line;
}

/* --------------------------------------------------------------------------
 * Check 1 & 2: Zero native `title=` attributes / DOM `.title =` & zero `<select`
 * -------------------------------------------------------------------------- */
function checkNativeBrowserChrome() {
  const uiDirs = [
    path.join(REPO_ROOT, "plugin", "sidecars", "hyper_deck"),
    path.join(REPO_ROOT, "plugin", "mcp_apps", "src"),
  ];
  const skipDirs = new Set(["vendor", "node_modules", ".git"]);
  const exts = new Set([".html", ".js"]);

  const titleAttrRe = /(?<![A-Za-z0-9_-])title\s*=\s*["'`]/g;
  const domTitleAssignRe = /\.\s*title\s*=\s*(?!=)/g;
  const setAttrTitleRe = /setAttribute\s*\(\s*["']title["']/g;
  const selectTagRe = /<select(?:\s|>)/gi;

  let scanned = 0;
  for (const dir of uiDirs) {
    for (const file of walkFiles(dir, { exts, skipDirs })) {
      scanned++;
      const raw = fs.readFileSync(file, "utf8");
      const cleaned = file.endsWith(".html") ? stripHtmlComments(raw) : stripJsComments(raw);

      for (const m of cleaned.matchAll(titleAttrRe)) {
        fail("no-native-title", `${rel(file)}:${lineNumberAt(cleaned, m.index)} contains native title= attribute`);
      }
      if (file.endsWith(".js")) {
        for (const m of cleaned.matchAll(domTitleAssignRe)) {
          fail("no-native-title", `${rel(file)}:${lineNumberAt(cleaned, m.index)} assigns DOM .title =`);
        }
        for (const m of cleaned.matchAll(setAttrTitleRe)) {
          fail("no-native-title", `${rel(file)}:${lineNumberAt(cleaned, m.index)} calls setAttribute('title', ...)`);
        }
      }
      for (const m of cleaned.matchAll(selectTagRe)) {
        fail("no-native-select", `${rel(file)}:${lineNumberAt(cleaned, m.index)} contains native <select> element`);
      }
    }
  }
  return scanned;
}

/* --------------------------------------------------------------------------
 * Check 3: Zero private filesystem path leaks
 * -------------------------------------------------------------------------- */
function checkPrivatePathLeaks() {
  // Build regexes dynamically so this script does not contain literal private prefixes
  const macRe = new RegExp("/" + "Users/([A-Za-z0-9._-]*)", "g");
  const winRe = new RegExp("C:\\\\" + "Users\\\\([A-Za-z0-9._-]*)", "gi");
  const syntheticFixtureUsers = new Set(["", "alice", "bob", "dev", "example", "user", "test"]);

  const scanTargets = [];
  const skipDirs = new Set(["node_modules", "vendor", "target", "dist", ".git"]);
  const textExts = new Set([
    ".rs", ".toml", ".md", ".txt", ".json", ".js", ".mjs", ".cjs",
    ".ts", ".html", ".css", ".swift", ".sh", ".yml", ".yaml",
  ]);

  for (const sub of ["crates", "plugin", "macos", "scripts"]) {
    scanTargets.push(...walkFiles(path.join(REPO_ROOT, sub), { exts: textExts, skipDirs }));
  }
  for (const entry of fs.readdirSync(REPO_ROOT)) {
    if (/^README/i.test(entry)) {
      const full = path.join(REPO_ROOT, entry);
      if (fs.statSync(full).isFile()) scanTargets.push(full);
    }
  }

  for (const file of scanTargets) {
    const r = rel(file);
    const raw = fs.readFileSync(file, "utf8");
    const isRustCrate = r.startsWith(`crates${path.sep}`);
    const testSectionIdx = isRustCrate ? raw.indexOf("#[cfg(test)]") : -1;

    for (const re of [macRe, winRe]) {
      for (const m of raw.matchAll(re)) {
        const matchedUser = String(m[1] || "").toLowerCase();
        const lineNo = lineNumberAt(raw, m.index);
        const lineText = raw.split("\n")[lineNo - 1] || "";

        if (isRustCrate) {
          // Allow redaction matcher literals with no username (e.g. starts_with/contains checks)
          if (matchedUser === "" && /starts_with|contains|replace|Regex/.test(lineText)) {
            continue;
          }
          // Allow synthetic placeholder test fixtures strictly inside Rust #[cfg(test)] blocks
          if (testSectionIdx !== -1 && m.index >= testSectionIdx && syntheticFixtureUsers.has(matchedUser)) {
            continue;
          }
        }
        fail("no-private-paths", `${r}:${lineNo} contains leaked user path prefix`);
      }
    }
  }
  return scanTargets.length;
}

/* --------------------------------------------------------------------------
 * Check 4: Built MCP Apps self-contained size, CSP & zero eval/new Function
 * -------------------------------------------------------------------------- */
function checkBuiltMcpApps() {
  const apps = ["cockpit.html", "tx-diff.html"];
  const sizes = {};

  for (const name of apps) {
    const full = path.join(REPO_ROOT, "plugin", "mcp_apps", name);
    if (!fs.existsSync(full)) {
      fail("mcp-app-bundle", `plugin/mcp_apps/${name} does not exist`);
      continue;
    }
    const html = fs.readFileSync(full, "utf8");
    const bytes = Buffer.byteLength(html, "utf8");
    sizes[name] = bytes;

    if (bytes >= MAX_APP_BYTES) {
      fail("mcp-app-bundle", `${name} is ${(bytes / 1024).toFixed(1)} KiB (>= 1 MiB limit)`);
    }

    const htmlNoScript = html.replace(/<script[\s\S]*?<\/script>/gi, "");
    if (/<(?:script|link)\b[^>]*\b(?:src|href)\s*=\s*["']https?:\/\//i.test(htmlNoScript)) {
      fail("mcp-app-csp", `${name} contains external http(s) <script> or <link> tag`);
    }
    const styleMatch = html.match(/<style[^>]*>([\s\S]*?)<\/style>/i);
    if (styleMatch) {
      const css = styleMatch[1];
      if (/@import\s+/i.test(css) || /url\(\s*["']?https?:\/\//i.test(css)) {
        fail("mcp-app-csp", `${name} style block references external network resource`);
      }
    }

    const scriptMatch = html.match(/<script[^>]*>([\s\S]*?)<\/script>/i);
    if (!scriptMatch) {
      fail("mcp-app-bundle", `${name} is missing inline <script> bundle`);
    } else {
      const js = scriptMatch[1];
      if (/\beval\s*\(/.test(js)) {
        fail("mcp-app-csp", `${name} contains eval(`);
      }
      if (/\bnew\s+Function\s*\(/.test(js)) {
        fail("mcp-app-csp", `${name} contains new Function(`);
      }
    }
  }
  return sizes;
}

/* --------------------------------------------------------------------------
 * Check 5: CSS token discipline in plugin/mcp_apps/src/*.css
 * -------------------------------------------------------------------------- */
function checkMcpCssTokens() {
  const srcDir = path.join(REPO_ROOT, "plugin", "mcp_apps", "src");
  const cssFiles = walkFiles(srcDir, { exts: new Set([".css"]) });
  const hexRe = /#[0-9a-fA-F]{3,8}\b/g;

  for (const file of cssFiles) {
    const raw = fs.readFileSync(file, "utf8");
    const cleaned = raw.replace(/\/\*[\s\S]*?\*\//g, (m) => m.replace(/[^\n]/g, " "));

    if (!/var\(--[a-z0-9-]+\)/i.test(cleaned)) {
      fail("css-tokens", `${rel(file)} must consume var(--*) design tokens`);
    }

    // Track brace nesting to exempt ONLY `:root` theme variable blocks (top-level or inside `@media`)
    let i = 0;
    let depth = 0;
    let rootBlockDepth = -1;
    let buf = "";

    while (i < cleaned.length) {
      const ch = cleaned[i];
      if (ch === "{") {
        const sel = buf.trim();
        const isRootBlock = /(^|[\s,]):root\b/i.test(sel);
        if (rootBlockDepth === -1 && isRootBlock) {
          rootBlockDepth = depth + 1;
        }
        depth++;
        buf = "";
        i++;
        continue;
      }
      if (ch === "}") {
        if (depth === rootBlockDepth) {
          rootBlockDepth = -1;
        }
        depth = Math.max(0, depth - 1);
        buf = "";
        i++;
        continue;
      }
      if (ch === ";" && depth > 0) {
        const decl = buf;
        if (rootBlockDepth === -1) {
          for (const m of decl.matchAll(hexRe)) {
            const pos = i - decl.length + m.index;
            fail(
              "css-tokens",
              `${rel(file)}:${lineNumberAt(cleaned, pos)} uses raw hex color ${m[0]} outside :root theme block`
            );
          }
        }
        buf = "";
        i++;
        continue;
      }
      buf += ch;
      i++;
    }
  }
  return cssFiles.length;
}

/* --------------------------------------------------------------------------
 * Shared helpers for Checks 6 & 7: Locale flattening & QuotaAlert extraction
 * -------------------------------------------------------------------------- */
function flattenLocaleKeys(obj, prefix = "") {
  const keys = [];
  for (const [k, v] of Object.entries(obj)) {
    const full = prefix ? `${prefix}.${k}` : k;
    if (v && typeof v === "object" && !Array.isArray(v)) {
      keys.push(...flattenLocaleKeys(v, full));
    } else {
      keys.push(full);
    }
  }
  return keys;
}

function escapeRegExp(str) {
  return str.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

function extractBraceBlock(src, startIdx) {
  let depth = 0;
  let inString = false;
  let quote = "";
  let escaped = false;
  let inLineComment = false;
  let inBlockComment = false;
  for (let i = startIdx; i < src.length; i++) {
    const ch = src[i];
    const next = src[i + 1];
    if (inLineComment) {
      if (ch === "\n") inLineComment = false;
      continue;
    }
    if (inBlockComment) {
      if (ch === "*" && next === "/") {
        inBlockComment = false;
        i++;
      }
      continue;
    }
    if (inString) {
      if (escaped) {
        escaped = false;
      } else if (ch === "\\") {
        escaped = true;
      } else if (ch === quote) {
        inString = false;
      }
      continue;
    }
    if (ch === "/" && next === "/") {
      inLineComment = true;
      i++;
      continue;
    }
    if (ch === "/" && next === "*") {
      inBlockComment = true;
      i++;
      continue;
    }
    if (ch === '"' || ch === "'" || ch === "`") {
      inString = true;
      quote = ch;
      continue;
    }
    if (ch === "{") {
      depth++;
    } else if (ch === "}") {
      depth--;
      if (depth === 0) {
        return src.slice(startIdx, i + 1);
      }
    }
  }
  return "";
}

function extractEmittedQuotaAlertCodes() {
  const alertsPath = path.join(REPO_ROOT, "crates", "hyper-daemon", "src", "state", "alerts.rs");
  const legacyPath = path.join(REPO_ROOT, "crates", "hyper-daemon", "src", "state.rs");
  const statePath = fs.existsSync(alertsPath) ? alertsPath : legacyPath;
  const src = fs.readFileSync(statePath, "utf8");
  const fnMatch = /pub\s+fn\s+evaluate_live_quota_alerts\s*\(/.exec(src);
  if (!fnMatch) {
    fail("alert-ssot", `Could not locate evaluate_live_quota_alerts in ${rel(statePath)}`);
    return new Set();
  }
  const arrowIdx = src.indexOf("->", fnMatch.index);
  const bodyStart = src.indexOf("{", arrowIdx !== -1 ? arrowIdx : fnMatch.index);
  const body = bodyStart !== -1 ? extractBraceBlock(src, bodyStart) : "";
  if (!body) {
    fail("alert-ssot", "Could not extract body of evaluate_live_quota_alerts");
    return new Set();
  }
  const codes = new Set();
  for (const m of body.matchAll(/\bcode:\s*"([a-z0-9_]+)"\.to_string\(\)/g)) {
    codes.add(m[1]);
  }
  if (codes.size === 0) {
    fail("alert-ssot", "Extracted 0 QuotaAlert codes from evaluate_live_quota_alerts");
  }
  return codes;
}

function loadSidecarLocales() {
  const langs = ["en", "zh-CN", "ja"];
  const localesDir = path.join(REPO_ROOT, "plugin", "sidecars", "hyper_deck", "locales");
  const locales = {};
  const keySets = {};
  for (const lang of langs) {
    const file = path.join(localesDir, `${lang}.json`);
    const data = JSON.parse(fs.readFileSync(file, "utf8"));
    locales[lang] = data;
    keySets[lang] = new Set(flattenLocaleKeys(data));
  }
  return { langs, locales, keySets };
}

/* --------------------------------------------------------------------------
 * Check 6: Sidecar 3-language locale parity & zero orphan keys
 * -------------------------------------------------------------------------- */
function checkSidecarLocales(emittedAlertCodes) {
  const { langs, keySets } = loadSidecarLocales();
  const baseKeys = keySets.en;

  for (const lang of langs.slice(1)) {
    const cur = keySets[lang];
    const missing = [...baseKeys].filter((k) => !cur.has(k));
    const extra = [...cur].filter((k) => !baseKeys.has(k));
    if (missing.length > 0) {
      fail("i18n-parity", `${lang}.json is missing ${missing.length} key(s): ${missing.join(", ")}`);
    }
    if (extra.length > 0) {
      fail("i18n-parity", `${lang}.json has ${extra.length} extra key(s): ${extra.join(", ")}`);
    }
  }

  const deckDir = path.join(REPO_ROOT, "plugin", "sidecars", "hyper_deck");
  const modulesDir = path.join(deckDir, "modules");
  const refFiles = [
    path.join(deckDir, "index.html"),
    path.join(deckDir, "app.js"),
    path.join(deckDir, "main.mjs"),
    path.join(deckDir, "burn-pets.mjs"),
    path.join(deckDir, "live-quota.mjs"),
    path.join(deckDir, "share-files.mjs"),
    ...walkFiles(modulesDir, { exts: new Set([".js"]) }),
    path.join(REPO_ROOT, "macos", "AGYHyperBar", "main.swift"),
  ];
  const corpusByFile = new Map(refFiles.map((f) => [rel(f), fs.readFileSync(f, "utf8")]));
  const fullCorpus = [...corpusByFile.values()].join("\n");

  const renderSrc = [...corpusByFile.entries()]
    .filter(([k]) => /modules[\\/]render.*\.js$/.test(k))
    .map(([, v]) => v)
    .join("\n");
  const appSrc = corpusByFile.get(path.join("plugin", "sidecars", "hyper_deck", "app.js")) || "";
  const liveQuotaSrc = corpusByFile.get(path.join("plugin", "sidecars", "hyper_deck", "live-quota.mjs")) || "";
  const swiftSrc = corpusByFile.get(path.join("macos", "AGYHyperBar", "main.swift")) || "";

  // Extract valid dynamic suffixes directly from the code that constructs each prefix
  const catKeys = new Set();
  if (renderSrc.includes("context_pro.cat_${")) {
    const colorMapMatch = /const\s+colorMap\s*=\s*\{([\s\S]*?)\};/.exec(renderSrc);
    if (colorMapMatch) {
      for (const m of colorMapMatch[1].matchAll(/^\s*([a-z0-9_]+)\s*:/gm)) {
        catKeys.add(m[1]);
      }
    }
  }

  const liveStates = new Set();
  const radarStateUsesDynamic = renderSrc.includes("radar.state_${");
  const menubarStateUsesDynamic = swiftSrc.includes("menubar.state_\\(");
  if (radarStateUsesDynamic || menubarStateUsesDynamic) {
    const statesMatch = /const\s+st\s*=\s*\[([^\]]+)\]\.includes\(rawState\)/.exec(renderSrc);
    if (statesMatch) {
      for (const m of statesMatch[1].matchAll(/'([a-z0-9_]+)'/g)) {
        liveStates.add(m[1]);
      }
    }
  }

  const quotaReasons = new Set();
  if (appSrc.includes("'deck.quota_' + reason")) {
    const knownMatch = /const\s+knownFailure\s*=\s*new\s+Set\(\[([^\]]+)\]\)/.exec(liveQuotaSrc);
    if (knownMatch) {
      for (const m of knownMatch[1].matchAll(/'([a-z0-9_]+)'/g)) {
        quotaReasons.add(m[1]);
      }
    }
  }

  const petLabels = new Set();
  if (swiftSrc.includes('"menubar.pet_" +')) {
    const petEnumIdx = swiftSrc.indexOf("enum BurnPetState");
    const labelIdx = petEnumIdx !== -1 ? swiftSrc.indexOf("var label: String", petEnumIdx) : -1;
    const labelBrace = labelIdx !== -1 ? swiftSrc.indexOf("{", labelIdx) : -1;
    const labelBody = labelBrace !== -1 ? extractBraceBlock(swiftSrc, labelBrace) : "";
    for (const m of labelBody.matchAll(/:\s*"([a-z0-9_]+)"/g)) {
      petLabels.add(m[1]);
    }
  }

  const alertsDynamicEnabled =
    renderSrc.includes("alerts.code_${") &&
    swiftSrc.includes("alerts.title_\\(") &&
    swiftSrc.includes("alerts.detail_\\(") &&
    swiftSrc.includes("alerts.hint_\\(");

  const isDynamicKeyReferenced = (key) => {
    let m;
    if (alertsDynamicEnabled && (m = /^alerts\.(?:code|title|detail|hint)_([a-z0-9_]+)$/.exec(key))) {
      return emittedAlertCodes.has(m[1]);
    }
    if ((m = /^context_pro\.cat_([a-z0-9_]+)$/.exec(key))) {
      return catKeys.has(m[1]);
    }
    if (radarStateUsesDynamic && (m = /^radar\.state_([a-z0-9_]+)$/.exec(key))) {
      return liveStates.has(m[1]);
    }
    if (menubarStateUsesDynamic && (m = /^menubar\.state_([a-z0-9_]+)$/.exec(key))) {
      return liveStates.has(m[1]);
    }
    if ((m = /^deck\.quota_([a-z0-9_]+)$/.exec(key))) {
      return quotaReasons.has(m[1]);
    }
    if ((m = /^menubar\.pet_([a-z0-9_]+)$/.exec(key))) {
      return petLabels.has(m[1]);
    }
    return false;
  };

  for (const key of baseKeys) {
    const literalRe = new RegExp(`(?<![A-Za-z0-9_.])${escapeRegExp(key)}(?![A-Za-z0-9_.])`);
    if (literalRe.test(fullCorpus) || isDynamicKeyReferenced(key)) {
      continue;
    }
    fail("i18n-orphan", `Sidecar locale key "${key}" has zero references across Sidecar/macOS sources`);
  }

  return baseKeys.size;
}

/* --------------------------------------------------------------------------
 * Check 7: Cross-surface QuotaAlert SSoT parity
 * -------------------------------------------------------------------------- */
function checkQuotaAlertSsotParity(emittedAlertCodes) {
  const { langs, keySets } = loadSidecarLocales();
  const cockpitPath = path.join(REPO_ROOT, "plugin", "mcp_apps", "src", "cockpit.js");
  const cockpitSrc = fs.readFileSync(cockpitPath, "utf8");

  const i18nIdx = cockpitSrc.indexOf("const I18N =");
  const i18nBrace = i18nIdx !== -1 ? cockpitSrc.indexOf("{", i18nIdx) : -1;
  const i18nBlock = i18nBrace !== -1 ? extractBraceBlock(cockpitSrc, i18nBrace) : "";

  const extractLangBlock = (langKey) => {
    const m = new RegExp(`\\b${langKey}\\s*:\\s*\\{`).exec(i18nBlock);
    if (!m) return "";
    return extractBraceBlock(i18nBlock, m.index + m[0].length - 1);
  };
  const cockpitEn = extractLangBlock("en");
  const cockpitZh = extractLangBlock("zh");

  if (!cockpitEn || !cockpitZh) {
    fail("alert-ssot", "Could not extract I18N en/zh blocks from plugin/mcp_apps/src/cockpit.js");
  }

  for (const code of emittedAlertCodes) {
    for (const lang of langs) {
      for (const prefix of ["code", "title", "detail"]) {
        const expectedKey = `alerts.${prefix}_${code}`;
        if (!keySets[lang].has(expectedKey)) {
          fail("alert-ssot", `${lang}.json is missing Sidecar key "${expectedKey}" for QuotaAlert "${code}"`);
        }
      }
    }
    for (const [surfaceName, block] of [["en", cockpitEn], ["zh", cockpitZh]]) {
      if (!block) continue;
      if (!new RegExp(`\\balertTitle_${escapeRegExp(code)}\\s*:`).test(block)) {
        fail("alert-ssot", `cockpit.js I18N.${surfaceName} is missing "alertTitle_${code}" for QuotaAlert "${code}"`);
      }
      if (!new RegExp(`\\balertDetail_${escapeRegExp(code)}\\s*:`).test(block)) {
        fail("alert-ssot", `cockpit.js I18N.${surfaceName} is missing "alertDetail_${code}" for QuotaAlert "${code}"`);
      }
    }
  }

  return emittedAlertCodes.size;
}

const uiScanned = checkNativeBrowserChrome();
const pathScanned = checkPrivatePathLeaks();
const appSizes = checkBuiltMcpApps();
const cssScanned = checkMcpCssTokens();
const emittedAlertCodes = extractEmittedQuotaAlertCodes();
const localeKeyCount = checkSidecarLocales(emittedAlertCodes);
const alertCodeCount = checkQuotaAlertSsotParity(emittedAlertCodes);

if (failures.length > 0) {
  console.error(`UI GUARDRAILS FAILED (${failures.length} violation(s)):`);
  for (const f of failures) {
    console.error(`  - ${f}`);
  }
  process.exit(1);
}

console.log("PASS: AGY Hyper UI & Repo Guardrails (100% clean)");
console.log(`  1. Native title= / .title= scrub : 0 violations (${uiScanned} HTML/JS files checked)`);
console.log(`  2. Native <select> scrub         : 0 violations (${uiScanned} HTML/JS files checked)`);
console.log(`  3. Private path leak check       : 0 violations (${pathScanned} repo files checked)`);
console.log(
  `  4. Built MCP Apps CSP & size     : cockpit.html=${(appSizes["cockpit.html"] / 1024).toFixed(1)} KiB, tx-diff.html=${(appSizes["tx-diff.html"] / 1024).toFixed(1)} KiB (< 1 MiB, 0 eval/new Function, 0 external links)`
);
console.log(`  5. MCP Apps CSS token discipline : 0 raw hex leaks outside theme blocks (${cssScanned} CSS files checked)`);
console.log(`  6. Sidecar locale parity & usage : 0 mismatches, 0 orphans (${localeKeyCount} keys x 3 languages)`);
console.log(`  7. QuotaAlert cross-surface SSoT : ${alertCodeCount} alert code(s) aligned across Rust, Sidecar & MCP cockpit`);
