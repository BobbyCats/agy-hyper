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

const uiScanned = checkNativeBrowserChrome();
const pathScanned = checkPrivatePathLeaks();
const appSizes = checkBuiltMcpApps();
const cssScanned = checkMcpCssTokens();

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
