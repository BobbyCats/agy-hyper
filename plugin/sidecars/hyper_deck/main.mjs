/**
 * AGY Hyper Deck — Antigravity Native Sidecar + Standalone HTTP Bridge.
 * Zero npm dependencies. Connects directly to the Rust daemon over Unix Domain Socket (<0.5ms)
 * and gracefully falls back to `agy-hyper snapshot` CLI if the daemon is cold.
 */
import { execFile, spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, renameSync, unlinkSync, writeFileSync } from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import { homedir, tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { randomUUID } from 'node:crypto';
import { burnPetRequests, petPreferences, resolvePetAtlas, scanPetPacks } from './burn-pets.mjs';
import { createLiveQuota } from './live-quota.mjs';
import { MAX_PNG_BYTES, revealShareFile, saveShareFile, shareLanguage } from './share-files.mjs';

const __dirname = dirname(fileURLToPath(import.meta.url));
const LOCALE_CODES = ['en', 'zh-CN', 'ja'];
const STATIC_FILES = {
  '/styles.css': ['styles.css', 'text/css; charset=utf-8'],
  '/app.js': ['app.js', 'application/javascript; charset=utf-8'],
  '/modules/api.js': ['modules/api.js', 'application/javascript; charset=utf-8'],
  '/modules/charts.js': ['modules/charts.js', 'application/javascript; charset=utf-8'],
  '/modules/render-burn.js': ['modules/render-burn.js', 'application/javascript; charset=utf-8'],
  '/modules/render-radar.js': ['modules/render-radar.js', 'application/javascript; charset=utf-8'],
  '/modules/render.js': ['modules/render.js', 'application/javascript; charset=utf-8'],
  '/echarts-core.min.js': ['vendor/echarts-core.min.js', 'application/javascript; charset=utf-8'],
  '/i18next.min.js': ['vendor/i18next.min.js', 'application/javascript; charset=utf-8'],
  '/vendor/echarts-core.min.js': ['vendor/echarts-core.min.js', 'application/javascript; charset=utf-8'],
  '/vendor/i18next.min.js': ['vendor/i18next.min.js', 'application/javascript; charset=utf-8'],
  '/locales/en.json': ['locales/en.json', 'application/json; charset=utf-8'],
  '/locales/zh-CN.json': ['locales/zh-CN.json', 'application/json; charset=utf-8'],
  '/locales/ja.json': ['locales/ja.json', 'application/json; charset=utf-8'],
};
const NO_CACHE_HEADERS = { 'Cache-Control': 'no-store' };

function resolveDataDir() {
  if (process.env.AGY_HYPER_DATA_DIR) return process.env.AGY_HYPER_DATA_DIR;
  // Canonical single state directory shared across Antigravity hooks, MCP, Sidecar & CLI.
  return join(homedir(), '.gemini', 'antigravity', 'agy-hyper');
}

function resolveRunDir() {
  return join(resolveDataDir(), 'run');
}

function resolveSocketPath() {
  return join(resolveRunDir(), 'agy-hyper-v1.sock');
}

function writeSidecarPid() {
  try {
    const runDir = resolveRunDir();
    mkdirSync(runDir, { recursive: true });
    const pidFile = join(runDir, 'sidecar.pid');
    writeFileSync(pidFile, `${process.pid}\n`, 'utf8');
    const cleanup = () => {
      try {
        if (existsSync(pidFile) && readFileSync(pidFile, 'utf8').trim() === String(process.pid)) {
          unlinkSync(pidFile);
        }
      } catch {
        // ignore cleanup race
      }
    };
    process.on('exit', cleanup);
    process.on('SIGTERM', () => { cleanup(); process.exit(0); });
    process.on('SIGINT', () => { cleanup(); process.exit(0); });
  } catch {
    // non-fatal
  }
}

/**
 * Render index.html with styles.css, i18n locale bundles, and modular app scripts inlined on GET /.
 * Guarantees zero missing assets, zero CORS module-graph failures inside sandboxed gateways, and instant boot.
 */
const APP_SCRIPTS = [
  'modules/api.js',
  'modules/charts.js',
  'modules/render-burn.js',
  'modules/render-radar.js',
  'modules/render.js',
  'app.js',
];

function renderIndexHtml() {
  let html = readFileSync(join(__dirname, 'index.html'), 'utf8');
  try {
    const css = readFileSync(join(__dirname, 'styles.css'), 'utf8').replace(/<\/style/gi, '<\\/style');
    html = html.replace(
      '<link rel="stylesheet" href="/styles.css">',
      () => `<style id="hyper-inline-styles">\n${css}\n</style>`
    );
  } catch {
    // fallback to external stylesheet
  }

  try {
    const locales = {};
    for (const code of LOCALE_CODES) {
      const p = join(__dirname, 'locales', `${code}.json`);
      if (existsSync(p)) {
        locales[code] = JSON.parse(readFileSync(p, 'utf8'));
      }
    }
    const safeJson = JSON.stringify(locales).replace(/<\//g, '<\\/');
    html = html.replace(
      '<!-- INLINE_LOCALES -->',
      () => `<script>window.__HYPER_LOCALES__ = ${safeJson};</script>`
    );
  } catch {
    // fallback to runtime fetch
  }

  try {
    const inlined = APP_SCRIPTS.map((rel) => {
      const src = readFileSync(join(__dirname, rel), 'utf8').replace(/<\/script/gi, '<\\/script');
      return `<script data-module="${rel}">\n${src}\n</script>`;
    }).join('\n');
    html = html.replace('<!-- INLINE_APP_SCRIPTS -->', () => inlined);
  } catch {
    const tags = APP_SCRIPTS.map((rel) => `<script src="/${rel}"></script>`).join('\n');
    html = html.replace('<!-- INLINE_APP_SCRIPTS -->', () => tags);
  }
  return html;
}

function resolveHyperBin() {
  const candidates = [
    process.env.AGY_HYPER_BIN,
    join(__dirname, '..', '..', 'bin', process.platform === 'win32' ? 'agy-hyper.exe' : 'agy-hyper'),
    join(__dirname, '..', '..', '..', 'target', 'release', process.platform === 'win32' ? 'agy-hyper.exe' : 'agy-hyper'),
    join(__dirname, '..', '..', '..', 'target', 'debug', process.platform === 'win32' ? 'agy-hyper.exe' : 'agy-hyper'),
    join(homedir(), '.local', 'bin', 'agy-hyper'),
  ].filter(Boolean);
  for (const c of candidates) {
    if (existsSync(c)) return c;
  }
  return 'agy-hyper';
}

function callDaemon(reqObj, timeoutMs = 1500) {
  return new Promise((resolve, reject) => {
    let client;
    let authPrefix = '';
    if (process.platform === 'win32') {
      const runDir = resolveRunDir();
      const addrFile = join(runDir, 'agy-hyper-v1.addr');
      const tokenFile = join(runDir, 'agy-hyper-v1.token');
      if (!existsSync(addrFile) || !existsSync(tokenFile)) {
        return reject(new Error('daemon loopback endpoint absent'));
      }
      const [host, portStr] = readFileSync(addrFile, 'utf8').trim().split(':');
      const port = Number(portStr);
      if (!host || !Number.isFinite(port)) {
        return reject(new Error('invalid daemon loopback address'));
      }
      authPrefix = `${readFileSync(tokenFile, 'utf8').trim()}\n`;
      client = net.createConnection({ host, port });
    } else {
      const sock = resolveSocketPath();
      if (!existsSync(sock)) {
        return reject(new Error('daemon socket absent'));
      }
      client = net.createConnection(sock);
    }

    client.setEncoding('utf8');
    let buf = '';
    let settled = false;
    const timer = setTimeout(() => {
      if (!settled) {
        settled = true;
        client.destroy();
        reject(new Error('daemon rpc timeout'));
      }
    }, timeoutMs);

    client.on('connect', () => {
      client.write(`${authPrefix}${JSON.stringify(reqObj)}\n`);
    });
    client.on('data', (chunk) => {
      buf += chunk;
      const nl = buf.indexOf('\n');
      if (nl !== -1 && !settled) {
        settled = true;
        clearTimeout(timer);
        client.end();
        try {
          resolve(JSON.parse(buf.slice(0, nl)));
        } catch (err) {
          reject(err);
        }
      }
    });
    client.on('error', (err) => {
      if (!settled) {
        settled = true;
        clearTimeout(timer);
        reject(err);
      }
    });
  });
}

function runCliJson(args) {
  return new Promise((resolve, reject) => {
    execFile(resolveHyperBin(), args, { timeout: 4000, maxBuffer: 4 * 1024 * 1024 }, (err, stdout, stderr) => {
      if (err) return reject(new Error(stderr || err.message));
      try {
        resolve(JSON.parse(stdout));
      } catch (e) {
        reject(e);
      }
    });
  });
}

const UPDATE_REPO = 'BobbyCats/agy-hyper';
const UPDATE_TTL_MS = 6 * 3600 * 1000;
let updateCheckInFlight = null;

function resolveUpdateStatePath() {
  return join(resolveDataDir(), 'update_state.json');
}

function readInstalledVersion() {
  try {
    const pkgPath = join(__dirname, '..', '..', 'plugin.json');
    if (existsSync(pkgPath)) {
      const parsed = JSON.parse(readFileSync(pkgPath, 'utf8'));
      const ver = String(parsed?.version || '').trim().replace(/^v/i, '');
      if (/^\d+\.\d+\.\d+/.test(ver)) return ver;
    }
  } catch {
    // fallback to built-in version
  }
  return '0.6.4';
}

function parseSemverStrict(raw) {
  const clean = String(raw || '').trim().replace(/^v/i, '');
  const m = /^(\d+)\.(\d+)\.(\d+)(?:\+[0-9A-Za-z.-]+)?$/.exec(clean);
  if (!m) return null;
  return [Number(m[1]), Number(m[2]), Number(m[3])];
}

function isNewerSemver(currentVersion, latestVersion) {
  const cand = parseSemverStrict(latestVersion);
  if (!cand) return false;
  const curClean = String(currentVersion || '').trim().replace(/^v/i, '').split('+')[0] || '';
  const dashIdx = curClean.indexOf('-');
  const curBase = dashIdx === -1 ? curClean : curClean.slice(0, dashIdx);
  const curHasPrerelease = dashIdx !== -1 && curClean.slice(dashIdx + 1).length > 0;
  const cur = parseSemverStrict(curBase);
  if (!cur) return false;
  if (cand[0] !== cur[0]) return cand[0] > cur[0];
  if (cand[1] !== cur[1]) return cand[1] > cur[1];
  if (cand[2] !== cur[2]) return cand[2] > cur[2];
  return curHasPrerelease;
}

function readUpdateState() {
  const currentVersion = readInstalledVersion();
  const base = {
    checked_at_ms: 0,
    current_version: currentVersion,
    latest_version: null,
    update_available: false,
    release_url: null,
    published_at: null,
    dismissed_version: null,
    last_error: null,
  };
  try {
    const p = resolveUpdateStatePath();
    if (!existsSync(p)) return base;
    const raw = JSON.parse(readFileSync(p, 'utf8'));
    const latest = raw?.latest_version ? String(raw.latest_version).trim().replace(/^v/i, '') : null;
    const dismissed = raw?.dismissed_version ? String(raw.dismissed_version).trim().replace(/^v/i, '') : null;
    return {
      checked_at_ms: Math.max(0, Math.trunc(Number(raw?.checked_at_ms) || 0)),
      current_version: currentVersion,
      latest_version: latest,
      update_available: Boolean(latest && isNewerSemver(currentVersion, latest)),
      release_url: raw?.release_url
        ? String(raw.release_url)
        : latest
          ? `https://github.com/${UPDATE_REPO}/releases/tag/v${latest}`
          : null,
      published_at: raw?.published_at ? String(raw.published_at) : null,
      dismissed_version: dismissed,
      last_error: raw?.last_error ? String(raw.last_error) : null,
    };
  } catch {
    return base;
  }
}

function writeUpdateStateAtomic(nextState) {
  const dir = resolveDataDir();
  mkdirSync(dir, { recursive: true });
  const target = resolveUpdateStatePath();
  const payload = JSON.stringify(nextState, null, 2);
  const tmp = join(dir, `.update_state.${process.pid}.${Date.now()}.tmp`);
  try {
    writeFileSync(tmp, payload, { mode: 0o600 });
    renameSync(tmp, target);
  } catch {
    try {
      if (existsSync(tmp)) unlinkSync(tmp);
    } catch {
      // ignore
    }
    writeFileSync(target, payload, { mode: 0o600 });
  }
  return nextState;
}

function isUpdateCheckEnabled() {
  if (process.env.AGY_HYPER_NO_UPDATE_CHECK) return false;
  try {
    const cfgPath = join(resolveDataDir(), 'config.json');
    if (existsSync(cfgPath)) {
      const cfg = JSON.parse(readFileSync(cfgPath, 'utf8'));
      if (cfg && cfg.enable_update_check === false) return false;
    }
  } catch {
    // default enabled
  }
  return true;
}

async function fetchReleaseRedirectTag(method, timeoutMs = 3500) {
  const ctrl = new AbortController();
  const timer = setTimeout(() => ctrl.abort(), timeoutMs);
  try {
    const res = await fetch(`https://github.com/${UPDATE_REPO}/releases/latest`, {
      method,
      redirect: 'manual',
      headers: { 'User-Agent': 'agy-hyper-deck' },
      signal: ctrl.signal,
    });
    const loc = res.headers.get('location') || '';
    const m = /\/releases\/tag\/v?([0-9]+\.[0-9]+\.[0-9]+)(?=$|[/?#])/i.exec(loc);
    if (!m) return null;
    const latestVersion = m[1];
    const releaseUrl = loc.startsWith('http')
      ? loc
      : `https://github.com${loc.startsWith('/') ? '' : '/'}${loc}`;
    return { latestVersion, releaseUrl, publishedAt: null };
  } finally {
    clearTimeout(timer);
  }
}

async function checkReleaseUpdate(force = false) {
  if (process.env.AGY_HYPER_NO_UPDATE_CHECK) {
    return readUpdateState();
  }
  const prev = readUpdateState();
  if (!force) {
    if (!isUpdateCheckEnabled()) return prev;
    if (prev.checked_at_ms > 0 && Date.now() - prev.checked_at_ms < UPDATE_TTL_MS) {
      return prev;
    }
  }
  if (updateCheckInFlight) return updateCheckInFlight;

  updateCheckInFlight = (async () => {
    let resolved = null;
    let lastErr = null;

    for (const method of ['HEAD', 'GET']) {
      try {
        resolved = await fetchReleaseRedirectTag(method, 3500);
        if (resolved?.latestVersion) break;
      } catch (e) {
        lastErr = String(e?.message || e);
      }
    }

    if (!resolved?.latestVersion) {
      try {
        const apiPayload = await fetchJsonWithTimeout(
          `https://api.github.com/repos/${UPDATE_REPO}/releases/latest`,
          3500
        );
        const rawTag = String(apiPayload?.tag_name || '').trim().replace(/^v/i, '');
        if (parseSemverStrict(rawTag) && !apiPayload?.prerelease && !apiPayload?.draft) {
          resolved = {
            latestVersion: rawTag,
            releaseUrl:
              apiPayload?.html_url || `https://github.com/${UPDATE_REPO}/releases/tag/v${rawTag}`,
            publishedAt: apiPayload?.published_at ? String(apiPayload.published_at) : null,
          };
        }
      } catch (e) {
        lastErr = String(e?.message || e);
      }
    }

    const latestDisk = readUpdateState();
    const currentVersion = readInstalledVersion();
    const now = Date.now();

    if (resolved?.latestVersion) {
      const latestVersion = resolved.latestVersion;
      const next = {
        checked_at_ms: now,
        current_version: currentVersion,
        latest_version: latestVersion,
        update_available: isNewerSemver(currentVersion, latestVersion),
        release_url:
          resolved.releaseUrl || `https://github.com/${UPDATE_REPO}/releases/tag/v${latestVersion}`,
        published_at: resolved.publishedAt || latestDisk.published_at || null,
        dismissed_version: latestDisk.dismissed_version || null,
        last_error: null,
      };
      return writeUpdateStateAtomic(next);
    }

    const fallbackState = {
      ...latestDisk,
      checked_at_ms: now,
      current_version: currentVersion,
      last_error: lastErr || 'unable to resolve latest release tag',
    };
    return writeUpdateStateAtomic(fallbackState);
  })().finally(() => {
    updateCheckInFlight = null;
  });

  return updateCheckInFlight;
}

function dismissReleaseUpdate(version) {
  const cur = readUpdateState();
  const raw = String(version ?? '').trim();
  let ver = null;
  if (raw && !/^(clear|none)$/i.test(raw)) {
    ver = raw.replace(/^v/i, '').trim() || null;
  } else if (!raw && cur.latest_version) {
    ver = String(cur.latest_version).trim().replace(/^v/i, '') || null;
  }
  return writeUpdateStateAtomic({
    ...cur,
    dismissed_version: ver,
  });
}

function execHyperUpdate(args) {
  return new Promise((resolve, reject) => {
    execFile(
      resolveHyperBin(),
      args,
      { timeout: 90000, maxBuffer: 4 * 1024 * 1024 },
      (err, stdout, stderr) => {
        if (err) {
          const detail = String(stderr || stdout || err.message || err).trim();
          return reject(new Error(detail || 'update command failed'));
        }
        resolve({ stdout: String(stdout || ''), stderr: String(stderr || '') });
      }
    );
  });
}

async function applyReleaseUpdate(isSidecarMode = false) {
  let out;
  try {
    out = await execHyperUpdate(['update', '--json']);
  } catch (err) {
    const msg = String(err?.message || err);
    if (msg.includes('--json') || msg.includes('unexpected argument')) {
      out = await execHyperUpdate(['update']);
    } else {
      return { ok: false, error: msg };
    }
  }

  let result = null;
  const trimmed = out.stdout.trim();
  if (trimmed) {
    try {
      result = JSON.parse(trimmed);
    } catch {
      result = { message: trimmed };
    }
  } else {
    result = { installed_version: readInstalledVersion() };
  }

  if (result && (result.ok === false || result.error)) {
    return { ok: false, error: String(result.error || 'update failed'), result };
  }

  const installedVersion = String(
    result?.installed_version || result?.version || readInstalledVersion()
  )
    .trim()
    .replace(/^v/i, '');
  const curState = readUpdateState();
  writeUpdateStateAtomic({
    ...curState,
    checked_at_ms: Date.now(),
    current_version: installedVersion || curState.current_version,
    update_available: Boolean(
      curState.latest_version && isNewerSemver(installedVersion || curState.current_version, curState.latest_version)
    ),
    last_error: null,
  });

  if (isSidecarMode) {
    const t = setTimeout(() => process.exit(0), 600);
    if (typeof t.unref === 'function') t.unref();
  }
  return { ok: true, restarting: Boolean(isSidecarMode), result };
}

function scheduleUpdateRadar() {
  if (process.env.AGY_HYPER_NO_UPDATE_CHECK) return;
  const runBg = () => {
    if (!isUpdateCheckEnabled()) return;
    checkReleaseUpdate(false).catch(() => {});
  };
  const initTimer = setTimeout(runBg, 3500);
  if (typeof initTimer.unref === 'function') initTimer.unref();
  const loopTimer = setInterval(runBg, UPDATE_TTL_MS);
  if (typeof loopTimer.unref === 'function') loopTimer.unref();
}

async function getSnapshot(conversationId, transcriptPath) {
  const t0 = performance.now();
  try {
    const resp = await callDaemon({
      op: 'snapshot',
      conversation_id: conversationId || null,
      transcript_path: transcriptPath || null,
    });
    if (resp && resp.status === 'ok') {
      const snap = {
        ...resp.data,
        transport: 'uds-daemon',
        rpc_rtt_ms: Math.round((performance.now() - t0) * 100) / 100,
      };
      if (!snap.update_state) snap.update_state = readUpdateState();
      return snap;
    }
  } catch {
    // Fall back to direct CLI snapshot (also auto-spawns daemon if available)
  }
  const args = ['snapshot'];
  if (conversationId) args.push('--conversation-id', conversationId);
  if (transcriptPath) args.push('--transcript-path', transcriptPath);
  const data = await runCliJson(args);
  const snap = {
    ...data,
    transport: 'cli-fallback',
    rpc_rtt_ms: Math.round((performance.now() - t0) * 100) / 100,
  };
  if (!snap.update_state) snap.update_state = readUpdateState();
  return snap;
}

async function setProfile(profile) {
  try {
    const resp = await callDaemon({ op: 'set_profile', profile });
    if (resp?.status === 'ok') return { ok: true, config: resp.data };
    if (resp?.status === 'err') return { ok: false, error: resp.message };
  } catch {
    // fallback CLI
  }
  await new Promise((res, rej) => {
    execFile(resolveHyperBin(), ['config', 'profile', String(profile)], { timeout: 3000 }, (err, _o, e) => {
      if (err) rej(new Error(e || err.message));
      else res();
    });
  });
  return { ok: true };
}

async function setToggle(key, value) {
  try {
    const resp = await callDaemon({ op: 'set_toggle', key, value: Boolean(value) });
    if (resp?.status === 'ok') return { ok: true, config: resp.data };
    if (resp?.status === 'err') return { ok: false, error: resp.message };
  } catch {
    // fallback CLI
  }
  await new Promise((res, rej) => {
    execFile(resolveHyperBin(), ['config', 'toggle', String(key), value ? 'true' : 'false'], { timeout: 3000 }, (err, _o, e) => {
      if (err) rej(new Error(e || err.message));
      else res();
    });
  });
  return { ok: true };
}

async function rollbackTx(txId, force = false, preflight = false) {
  try {
    const resp = await callDaemon({ op: 'rollback_tx', tx_id: txId, force: Boolean(force), preflight }, 4000);
    if (resp?.status === 'ok') return { ok: true, result: resp.data };
    if (resp?.status === 'err') return { ok: false, error: resp.message };
  } catch {
    // fallback CLI
  }
  const args = ['tx', 'rollback', String(txId)];
  if (preflight) args.push('--preflight');
  else if (force) args.push('--force');
  const result = await runCliJson(args);
  return { ok: true, result };
}

async function getTxDiff(txId, maxLines = 240) {
  const id = String(txId || '').trim();
  if (!id) return { ok: false, error: 'missing tx_id' };
  const cap = Number.isFinite(Number(maxLines)) ? Math.trunc(Number(maxLines)) : 240;
  try {
    const resp = await callDaemon({ op: 'inspect_tx_diff', tx_id: id, max_lines: cap }, 3000);
    if (resp?.status === 'ok') return { ok: true, diff: resp.data };
    if (resp?.status === 'err') return { ok: false, error: resp.message };
  } catch {
    // fallback CLI
  }
  const diff = await runCliJson(['tx', 'diff', id, '--max-lines', String(cap), '--json']);
  return { ok: true, diff };
}

async function getAuditReport(days = 14, maxSessions = 80, tzOffsetMins = 0) {
  const d = Number.isFinite(Number(days)) ? Math.max(1, Math.min(90, Math.trunc(Number(days)))) : 14;
  const s = Number.isFinite(Number(maxSessions)) ? Math.max(5, Math.min(200, Math.trunc(Number(maxSessions)))) : 80;
  const tz = Number.isFinite(Number(tzOffsetMins)) ? Math.trunc(Number(tzOffsetMins)) : 0;
  try {
    const resp = await callDaemon({ op: 'audit_report', days: d, max_sessions: s, tz_offset_mins: tz }, 8000);
    if (resp?.status === 'ok') return resp.data;
    if (resp?.status === 'err') return { error: resp.message };
  } catch {
    // fallback CLI
  }
  return await runCliJson(['audit', '--days', String(d), '--sessions', String(s), '--tz-offset-mins', String(tz), '--json']);
}

async function getAuditSvg(days = 14, theme = 'dark', tzOffsetMins = 0, share = false) {
  const d = Number.isFinite(Number(days)) ? Math.max(1, Math.min(90, Math.trunc(Number(days)))) : 14;
  const th = String(theme || 'dark').toLowerCase() === 'light' ? 'light' : 'dark';
  const tz = Number.isFinite(Number(tzOffsetMins)) ? Math.trunc(Number(tzOffsetMins)) : 0;
  if (share) {
    const card = await getAuditShareCard(d, th, tz, false);
    if (card?.ok && card.svg) return card.svg;
    throw new Error(card?.error || 'share card SVG unavailable');
  }
  const tmpSvg = join(tmpdir(), `agy-hyper-audit-${process.pid}-${Date.now()}.svg`);
  try {
    await new Promise((resolve, reject) => {
      execFile(
        resolveHyperBin(),
        ['audit', '--days', String(d), '--sessions', '80', '--theme', th, '--tz-offset-mins', String(tz), '--svg', tmpSvg, '--json'],
        { timeout: 10000, maxBuffer: 4 * 1024 * 1024 },
        (err, _out, stderr) => {
          if (err) reject(new Error(stderr || err.message));
          else resolve();
        }
      );
    });
    return readFileSync(tmpSvg, 'utf8');
  } finally {
    try {
      if (existsSync(tmpSvg)) unlinkSync(tmpSvg);
    } catch {
      // ignore
    }
  }
}

async function getAuditShareCard(days = 14, theme = 'dark', tzOffsetMins = 0, includePng = false, language = 'en') {
  const lang = shareLanguage(language);
  const d = Number.isFinite(Number(days)) ? Math.max(1, Math.min(90, Math.trunc(Number(days)))) : 14;
  const th = String(theme || 'dark').toLowerCase() === 'light' ? 'light' : 'dark';
  const tz = Number.isFinite(Number(tzOffsetMins)) ? Math.trunc(Number(tzOffsetMins)) : 0;
  const wantPng = Boolean(includePng);

  try {
    const resp = await callDaemon(
      {
        op: 'audit_share_card',
        days: d,
        max_sessions: 80,
        tz_offset_mins: tz,
        theme: th,
        include_png: wantPng,
        lang,
      },
      12000
    );
    if (resp?.status === 'ok' && resp.data?.svg && (lang === 'en' || resp.data.lang === lang)) {
      return { ok: true, ...resp.data };
    }
  } catch {
    // fall back to CLI share-card export
  }

  const stamp = `${process.pid}-${randomUUID()}`;
  const tmpSvg = join(tmpdir(), `agy-hyper-share-${stamp}.svg`);
  const tmpPng = join(tmpdir(), `agy-hyper-share-${stamp}.png`);
  try {
    const args = [
      'audit',
      '--days',
      String(d),
      '--sessions',
      '80',
      '--theme',
      th,
      '--tz-offset-mins',
      String(tz),
      ...(lang === 'en' ? [] : ['--share-lang', lang]),
      '--share-svg',
      tmpSvg,
      '--json',
    ];
    if (wantPng) {
      args.push('--share-png', tmpPng);
    }
    const stdout = await new Promise((resolve, reject) => {
      execFile(
        resolveHyperBin(),
        args,
        { timeout: 15000, maxBuffer: 6 * 1024 * 1024 },
        (err, out, stderr) => {
          if (err) reject(new Error(stderr || err.message));
          else resolve(out || '');
        }
      );
    });
    let verdict = 'HEALTHY';
    try {
      const parsed = JSON.parse(stdout);
      if (parsed?.verdict) verdict = String(parsed.verdict);
    } catch {
      // ignore non-json stdout
    }
    const svg = existsSync(tmpSvg) ? readFileSync(tmpSvg, 'utf8') : '';
    if (!svg.trim().startsWith('<svg')) {
      return { ok: false, error: 'share card SVG generation failed' };
    }
    const pngBase64 = wantPng && existsSync(tmpPng) ? readFileSync(tmpPng).toString('base64') : null;
    return {
      ok: true,
      svg,
      png_base64: pngBase64,
      svg_width: 920,
      svg_height: 500,
      png_width: 1920,
      png_height: 1080,
      theme: th,
      lang,
      verdict,
      redacted: true,
    };
  } catch (err) {
    return { ok: false, error: String(err?.message || err) };
  } finally {
    for (const p of [tmpSvg, tmpPng]) {
      try {
        if (existsSync(p)) unlinkSync(p);
      } catch {
        // ignore
      }
    }
  }
}

const SUPPORTED_FX_CODES = ['CNY', 'JPY', 'EUR', 'GBP', 'HKD', 'SGD', 'KRW'];

async function getUsageSummary(windowName = '7d', currency = '', tzOffsetMins = 0, forceSync = false) {
  const win = String(windowName || '7d');
  const tz = Number.isFinite(Number(tzOffsetMins)) ? Math.trunc(Number(tzOffsetMins)) : 0;
  try {
    const resp = await callDaemon(
      {
        op: 'usage_summary',
        window: win,
        currency: currency || null,
        tz_offset_mins: tz,
        force_sync: Boolean(forceSync),
      },
      4500
    );
    if (resp?.status === 'ok') return resp.data;
    if (resp?.status === 'err') return { error: resp.message };
  } catch {
    // fallback CLI
  }
  const args = ['usage', '--json', '--window', win, '--tz-offset-mins', String(tz)];
  if (currency) args.push('--currency', String(currency));
  if (forceSync) args.push('--force-sync');
  return await runCliJson(args);
}

async function getSessions(params = {}) {
  const query = String(params.q ?? params.query ?? '').trim();
  const client = String(params.client || 'all').trim().toLowerCase();
  const group = String(params.group || '').trim();
  const days = Number.isFinite(Number(params.days)) ? Math.max(0, Math.min(3650, Math.trunc(Number(params.days)))) : 0;
  const sort = String(params.sort || 'updated').trim().toLowerCase() === 'created' ? 'created' : 'updated';
  const limit = Number.isFinite(Number(params.limit)) ? Math.max(1, Math.min(500, Math.trunc(Number(params.limit)))) : 150;

  try {
    const resp = await callDaemon(
      {
        op: 'search_sessions',
        query,
        client,
        group,
        days,
        sort,
        limit,
      },
      5000
    );
    if (resp?.status === 'ok') return resp.data;
    if (resp?.status === 'err') return { ok: false, error: resp.message };
  } catch {
    // fallback CLI
  }
  const args = [
    'sessions',
    '--json',
    '--query',
    query,
    '--client',
    client,
    '--group',
    group,
    '--days',
    String(days),
    '--sort',
    sort,
    '--limit',
    String(limit),
  ];
  return await runCliJson(args);
}

function petAtlasResponse(id) {
  const atlas = resolvePetAtlas(id);
  if (atlas) {
    try {
      return { status: 200, body: readFileSync(atlas.path), contentType: atlas.contentType };
    } catch { /* The pack may have been removed during lookup. */ }
  }
  return { status: 404, body: 'Pet atlas unavailable', contentType: 'text/plain; charset=utf-8' };
}

function isPidAlive(pid) {
  if (!Number.isInteger(pid) || pid <= 0) return false;
  try {
    process.kill(pid, 0);
    return true;
  } catch (err) {
    return err?.code === 'EPERM';
  }
}

function getCompanionStatus() {
  const supported = process.platform === 'darwin';
  if (!supported) return { supported: false, running: false };
  try {
    const pidPath = join(resolveRunDir(), 'menubar.pid');
    if (existsSync(pidPath)) {
      const pid = Number.parseInt(readFileSync(pidPath, 'utf8').trim(), 10);
      if (isPidAlive(pid)) return { supported: true, running: true };
    }
  } catch {
    // fall through to pgrep
  }
  try {
    const res = spawnSync('pgrep', ['-x', 'agy-hyper-bar'], { encoding: 'utf8', timeout: 800 });
    if (res.status === 0 && String(res.stdout || '').trim()) {
      return { supported: true, running: true };
    }
  } catch {
    // ignore
  }
  return { supported: true, running: false };
}

function startMacosCompanion() {
  return new Promise((resolve) => {
    if (process.platform !== 'darwin') return resolve(false);
    execFile(resolveHyperBin(), ['menubar', 'start'], { timeout: 3000 }, (err) => {
      resolve(!err);
    });
  });
}

function getPets() {
  let config = {};
  try {
    config = JSON.parse(readFileSync(join(resolveDataDir(), 'config.json'), 'utf8')) ?? {};
  } catch (error) {
    if (error.code !== 'ENOENT' && !(error instanceof SyntaxError)) {
      return { ok: false, error: 'Pet preferences unavailable', companion: getCompanionStatus() };
    }
  }
  return { ...petPreferences(config, scanPetPacks()), companion: getCompanionStatus() };
}

async function setBurnPet(body) {
  try {
    const startCompanion = Boolean(body?.start_companion);
    if (body && typeof body === 'object' && !Array.isArray(body) && Object.keys(body).length === 1 && startCompanion) {
      if (process.platform !== 'darwin') {
        return { ok: false, error: 'Burn Pet floating overlay is macOS only', companion: getCompanionStatus() };
      }
      await startMacosCompanion();
      return getPets();
    }
    const sanitized = body && typeof body === 'object' && !Array.isArray(body) ? { ...body } : body;
    if (sanitized && typeof sanitized === 'object') delete sanitized.start_companion;
    if (process.platform !== 'darwin' && sanitized?.enabled === true) {
      return { ok: false, error: 'Burn Pet floating overlay is macOS only', companion: getCompanionStatus() };
    }
    const requests = burnPetRequests(sanitized);
    let config;
    for (const request of requests) {
      const response = await callDaemon(request);
      if (response?.status !== 'ok') {
        return { ok: false, error: response?.message || 'Pet preferences unavailable', companion: getCompanionStatus() };
      }
      config = response.data;
    }
    if ((sanitized?.enabled === true || startCompanion) && process.platform === 'darwin' && !getCompanionStatus().running) {
      await startMacosCompanion();
    }
    const base = config ? petPreferences(config, scanPetPacks()) : getPets();
    return { ...base, companion: getCompanionStatus() };
  } catch (error) {
    return { ok: false, error: error.message, companion: getCompanionStatus() };
  }
}

async function getRadar(recentLimit = 6) {
  const recent = Number.isFinite(Number(recentLimit)) ? Math.max(1, Math.min(24, Math.trunc(Number(recentLimit)))) : 6;
  try {
    const resp = await callDaemon({ op: 'session_radar', recent_limit: recent }, 3000);
    if (resp?.status === 'ok') return resp.data;
    if (resp?.status === 'err') return { ok: false, error: resp.message };
  } catch {
    // fallback CLI
  }
  return await runCliJson(['radar', '--json', '--recent', String(recent)]);
}

async function ackRadarSession(conversationId = '') {
  const cid = String(conversationId || '').trim();
  if (!cid) return { ok: false, error: 'missing conversation_id' };
  try {
    const resp = await callDaemon({ op: 'radar_ack', conversation_id: cid }, 1500);
    if (resp?.status === 'ok') return resp.data;
  } catch {
    // ignore
  }
  return { ok: true };
}

async function syncNamerTitles(body = {}) {
  const cid = String(body.conversation_id || body.conversationId || '').trim();
  const force = Boolean(body.force);
  const limit = Number.isFinite(Number(body.limit)) ? Math.max(1, Math.min(48, Math.trunc(Number(body.limit)))) : 16;
  const req = cid
    ? { op: 'namer_sync', conversation_id: cid, force, limit }
    : { op: 'namer_sync', force, limit };
  try {
    const resp = await callDaemon(req, cid ? 22000 : 2500);
    if (resp?.status === 'ok') return resp.data;
    if (resp?.status === 'err') return { ok: false, error: resp.message };
  } catch {
    // fallback CLI
  }
  if (cid) {
    const args = ['namer', 'run', cid, '--json'];
    if (force) args.push('--force');
    return await runCliJson(args);
  }
  return await runCliJson(['namer', 'sync', '--limit', String(limit), '--json']);
}

async function handleRadarFocus(body = {}) {
  const consumeSeq = Number(body.consume_seq ?? body.consumeSeq ?? 0);
  if (Number.isFinite(consumeSeq) && consumeSeq > 0) {
    try {
      const resp = await callDaemon({ op: 'radar_focus', consume_seq: Math.trunc(consumeSeq) }, 1500);
      if (resp?.status === 'ok') return resp.data;
    } catch {
      // ignore
    }
    return { ok: true };
  }
  const client = String(body.client || 'agy').trim().toLowerCase();
  const cid = String(body.conversation_id || body.conversationId || '').trim();
  const split = body.split ? String(body.split).trim() : null;
  if (!cid) return { ok: false, error: 'missing conversation_id' };
  try {
    const resp = await callDaemon({ op: 'radar_focus', client, conversation_id: cid, split }, 1500);
    if (resp?.status === 'ok') return resp.data;
  } catch {
    // ignore
  }
  return { ok: false, error: 'daemon unavailable' };
}

function openExternalSessionUri(rawUri) {
  const uri = String(rawUri || '').trim();
  if (!/^codex:\/\/threads\/[A-Za-z0-9_-]{4,96}$/.test(uri)) {
    return { ok: false, error: 'unsupported session URI' };
  }
  const cmdArgs =
    process.platform === 'darwin'
      ? ['open', ['-g', uri]]
      : process.platform === 'win32'
        ? ['cmd', ['/c', 'start', '', uri]]
        : ['xdg-open', [uri]];
  try {
    const r = spawnSync(cmdArgs[0], cmdArgs[1], { timeout: 2500, windowsHide: true });
    if (!r.error && r.status === 0) {
      return { ok: true, uri };
    }
    return { ok: false, error: String(r.stderr || r.error?.message || 'open failed').trim() };
  } catch (e) {
    return { ok: false, error: String(e?.message || e) };
  }
}

async function setCurrency(currency) {
  const code = String(currency || 'USD').trim().toUpperCase();
  try {
    const resp = await callDaemon({ op: 'set_currency', currency: code });
    if (resp?.status === 'ok') return { ok: true, config: resp.data };
    if (resp?.status === 'err') return { ok: false, error: resp.message };
  } catch {
    // fallback CLI
  }
  await new Promise((res, rej) => {
    execFile(resolveHyperBin(), ['config', 'currency', code], { timeout: 3000 }, (err, _o, e) => {
      if (err) rej(new Error(e || err.message));
      else res();
    });
  });
  return { ok: true };
}

async function setUiPrefs(body = {}) {
  let lastData = null;
  if (typeof body.burn_pet_enabled === 'boolean') {
    return setToggle('burn_pet_enabled', body.burn_pet_enabled);
  }
  if (typeof body.language === 'string' && body.language.trim()) {
    try {
      const resp = await callDaemon({ op: 'set_language', language: body.language.trim() });
      if (resp?.status === 'ok') lastData = resp.data;
    } catch {
      // ignore
    }
  }
  if (typeof body.glyph_style === 'string' && body.glyph_style.trim()) {
    try {
      const resp = await callDaemon({ op: 'set_glyph_style', style: body.glyph_style.trim() });
      if (resp?.status === 'ok') lastData = resp.data;
    } catch {
      // ignore
    }
  }
  return { ok: true, config: lastData };
}

async function fetchJsonWithTimeout(url, timeoutMs = 4500) {
  const ctrl = new AbortController();
  const timer = setTimeout(() => ctrl.abort(), timeoutMs);
  try {
    const res = await fetch(url, {
      method: 'GET',
      headers: { Accept: 'application/json' },
      signal: ctrl.signal,
    });
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    return await res.json();
  } finally {
    clearTimeout(timer);
  }
}

async function syncLiveFxRates() {
  const providers = [
    {
      name: 'frankfurter',
      url: `https://api.frankfurter.dev/v1/latest?base=USD&symbols=${SUPPORTED_FX_CODES.join(',')}`,
    },
    {
      name: 'open-er-api',
      url: 'https://open.er-api.com/v6/latest/USD',
    },
  ];

  let rawRates = null;
  let providerName = '';
  let lastErr = 'network unavailable';

  for (const p of providers) {
    try {
      const payload = await fetchJsonWithTimeout(p.url, 4500);
      if (payload && typeof payload.rates === 'object' && payload.rates) {
        rawRates = payload.rates;
        providerName = p.name;
        break;
      }
    } catch (e) {
      lastErr = String(e?.message || e);
    }
  }

  if (!rawRates) {
    return { ok: false, error: `FX sync failed (${lastErr})` };
  }

  const rates = { USD: 1.0 };
  let validCount = 0;
  for (const code of SUPPORTED_FX_CODES) {
    const val = Number(rawRates[code]);
    if (Number.isFinite(val) && val > 0 && val < 1_000_000) {
      rates[code] = Math.round(val * 10000) / 10000;
      validCount += 1;
    }
  }
  if (validCount === 0) {
    return { ok: false, error: 'FX provider returned no usable rates' };
  }

  try {
    const resp = await callDaemon({ op: 'update_fx_rates', rates, source: 'live' }, 3000);
    if (resp?.status === 'ok') {
      return { ok: true, provider: providerName, rates, config: resp.data };
    }
    if (resp?.status === 'err') return { ok: false, error: resp.message };
  } catch {
    // fallback: persist via config.json atomic write when daemon is cold
  }

  try {
    const cfgPath = join(resolveDataDir(), 'config.json');
    let cur = {};
    if (existsSync(cfgPath)) {
      cur = JSON.parse(readFileSync(cfgPath, 'utf8'));
    }
    cur.fx_rates = { ...(cur.fx_rates || {}), ...rates };
    cur.fx_source = 'live';
    cur.fx_updated_at_ms = Date.now();
    mkdirSync(resolveDataDir(), { recursive: true });
    writeFileSync(cfgPath, JSON.stringify(cur, null, 2), { mode: 0o600 });
    return { ok: true, provider: providerName, rates, config: cur };
  } catch (e) {
    return { ok: false, error: String(e?.message || e) };
  }
}

function writeNativeClipboard(text) {
  const s = String(text ?? '');
  if (!s || s.length > 512) {
    return { ok: false, error: 'clipboard text must be 1..512 chars' };
  }
  const candidates =
    process.platform === 'darwin'
      ? [['pbcopy', []]]
      : process.platform === 'win32'
        ? [['clip', []]]
        : [
            ['wl-copy', []],
            ['xclip', ['-selection', 'clipboard']],
            ['xsel', ['--clipboard', '--input']],
          ];
  for (const [cmd, args] of candidates) {
    try {
      const r = spawnSync(cmd, args, { input: s, encoding: 'utf8', timeout: 1500, windowsHide: true });
      if (!r.error && r.status === 0) {
        return { ok: true, method: cmd };
      }
    } catch {
      // try next clipboard backend
    }
  }
  return { ok: false, error: 'no native clipboard utility available' };
}

async function startSidecarNative() {
  const { SidecarApp, Response } = await import('sidecar_sdk');
  const app = new SidecarApp();
  writeSidecarPid();

  app.page('/', () => new Response(renderIndexHtml(), {
    contentType: 'text/html; charset=utf-8',
    headers: NO_CACHE_HEADERS,
  }));

  for (const [route, [file, contentType]] of Object.entries(STATIC_FILES)) {
    app.api(route, () => new Response(readFileSync(join(__dirname, file), 'utf8'), {
      contentType,
      headers: NO_CACHE_HEADERS,
    }), 'GET');
  }

  app.api('/api/snapshot', async (data) => {
    const conv = data?.conversationId || app.config?.conversationId || '';
    try {
      return await getSnapshot(conv, data?.transcriptPath || '');
    } catch (e) {
      return { error: String(e?.message || e) };
    }
  }, 'GET');

  app.api('/api/profile', async (data) => {
    try {
      return await setProfile(data?.profile || 'balanced');
    } catch (e) {
      return { ok: false, error: String(e?.message || e) };
    }
  }, 'POST');

  app.api('/api/toggle', async (data) => {
    try {
      return await setToggle(data?.key || '', Boolean(data?.value));
    } catch (e) {
      return { ok: false, error: String(e?.message || e) };
    }
  }, 'POST');

  app.api('/api/rollback', async (data) => {
    try {
      return await rollbackTx(data?.tx_id || '', Boolean(data?.force), data?.preflight === true);
    } catch (e) {
      return { ok: false, error: String(e?.message || e) };
    }
  }, 'POST');

  app.api('/api/tx/diff', async (data) => {
    try {
      return await getTxDiff(data?.txId || data?.tx_id || '', data?.maxLines ?? 240);
    } catch (e) {
      return { ok: false, error: String(e?.message || e) };
    }
  }, 'GET');

  app.api('/api/audit', async (data) => {
    try {
      return await getAuditReport(data?.days ?? 14, data?.sessions ?? 80, data?.tzOffsetMins ?? 0);
    } catch (e) {
      return { error: String(e?.message || e) };
    }
  }, 'GET');

  app.api('/api/audit/svg', async (data) => {
    try {
      const share = data?.share === '1' || data?.share === 'true' || data?.share === true;
      const svg = await getAuditSvg(data?.days ?? 14, data?.theme || 'dark', data?.tzOffsetMins ?? 0, share);
      return new Response(svg, {
        contentType: 'image/svg+xml; charset=utf-8',
        headers: NO_CACHE_HEADERS,
      });
    } catch (e) {
      return { ok: false, error: String(e?.message || e) };
    }
  }, 'GET');

  for (const [route, handler] of Object.entries(shareFileRoutes)) {
    app.api(route, (data) => shareFileResponse(handler, data), 'POST');
  }

  app.api('/api/quota/live', (data) => getLiveQuota(String(data?.force) === '1'), 'GET');

  app.api('/api/audit/share-card', async (data) => {
    try {
      const wantPng = data?.includePng === '1' || data?.includePng === 'true' || data?.includePng === true || data?.format === 'png';
      const card = await getAuditShareCard(data?.days ?? 14, data?.theme || 'dark', data?.tzOffsetMins ?? 0, wantPng, data?.lang);
      if (data?.format === 'svg' && card?.ok && card.svg) {
        return new Response(card.svg, {
          contentType: 'image/svg+xml; charset=utf-8',
          headers: NO_CACHE_HEADERS,
        });
      }
      return card;
    } catch (e) {
      return { ok: false, error: String(e?.message || e) };
    }
  }, 'GET');

  app.api('/api/usage', async (data) => {
    try {
      return await getUsageSummary(
        data?.window || '7d',
        data?.currency || '',
        data?.tzOffsetMins ?? 0,
        data?.forceSync === '1' || data?.forceSync === true
      );
    } catch (e) {
      return { error: String(e?.message || e) };
    }
  }, 'GET');

  app.api('/api/sessions', async (data) => {
    try {
      return await getSessions(data || {});
    } catch (e) {
      return { ok: false, error: String(e?.message || e) };
    }
  }, 'GET');

  app.api('/api/pets', getPets, 'GET');
  app.api('/api/burn-pet', getPets, 'GET');
  app.api('/api/pet-atlas', (data) => {
    const { body, status, contentType } = petAtlasResponse(data?.id);
    return new Response(body, { status, contentType, headers: NO_CACHE_HEADERS });
  }, 'GET');
  app.api('/api/burn-pet', setBurnPet, 'POST');

  app.api('/api/radar', async (data) => {
    try {
      return await getRadar(data?.recent ?? 6);
    } catch (e) {
      return { ok: false, error: String(e?.message || e) };
    }
  }, 'GET');

  app.api('/api/radar/ack', async (data) => {
    return await ackRadarSession(data?.conversation_id || data?.conversationId || '');
  }, 'POST');

  app.api('/api/radar/focus', async (data) => {
    return await handleRadarFocus(data || {});
  }, 'POST');

  app.api('/api/namer/sync', async (data) => {
    return await syncNamerTitles(data || {});
  }, 'POST');

  app.api('/api/sessions/open', async (data) => {
    return openExternalSessionUri(data?.uri || data?.url || '');
  }, 'POST');

  app.api('/api/currency', async (data) => {
    try {
      return await setCurrency(data?.currency || 'USD');
    } catch (e) {
      return { ok: false, error: String(e?.message || e) };
    }
  }, 'POST');

  app.api('/api/ui-prefs', async (data) => {
    return await setUiPrefs(data || {});
  }, 'POST');

  app.api('/api/fx/sync', async () => {
    try {
      return await syncLiveFxRates();
    } catch (e) {
      return { ok: false, error: String(e?.message || e) };
    }
  }, 'POST');

  app.api('/api/clipboard', async (data) => {
    return writeNativeClipboard(data?.text || '');
  }, 'POST');

  app.api('/api/update/status', async (data) => {
    try {
      const force = data?.force === '1' || data?.force === 'true' || data?.force === true;
      const st = force ? await checkReleaseUpdate(true) : readUpdateState();
      return { ok: true, ...st };
    } catch (e) {
      return { ok: false, error: String(e?.message || e) };
    }
  }, 'GET');

  app.api('/api/update/dismiss', async (data) => {
    try {
      const st = dismissReleaseUpdate(data?.version || '');
      return { ok: true, ...st };
    } catch (e) {
      return { ok: false, error: String(e?.message || e) };
    }
  }, 'POST');

  app.api('/api/update/apply', async () => {
    try {
      return await applyReleaseUpdate(true);
    } catch (e) {
      return { ok: false, error: String(e?.message || e) };
    }
  }, 'POST');

  scheduleUpdateRadar();
  app.run();
}

const fetchLiveQuota = createLiveQuota(getUsageSummary, getAuditReport);

function detectQuotaFamily(bucket) {
  const hay = `${bucket?.familyLabel || ''} ${bucket?.label || ''} ${bucket?.id || ''}`;
  if (/gemini/i.test(hay)) return 'gemini';
  if (/claude|gpt|opus|sonnet/i.test(hay)) return 'claude-gpt';
  return null;
}

function syncLiveQuotaToDaemon(result) {
  if (!result?.available || !Array.isArray(result.buckets) || result.buckets.length === 0) return;
  const family_remaining_pct = {};
  for (const bucket of result.buckets) {
    if (bucket?.disabled) continue;
    const pct = bucket?.remainingPct;
    if (typeof pct !== 'number' || !Number.isFinite(pct)) continue;
    const fam = detectQuotaFamily(bucket);
    if (!fam) continue;
    if (family_remaining_pct[fam] === undefined || pct < family_remaining_pct[fam]) {
      family_remaining_pct[fam] = pct;
    }
  }
  const familyValues = Object.values(family_remaining_pct);
  const remaining_pct = familyValues.length > 0
    ? Math.min(...familyValues)
    : Math.min(...result.buckets
        .filter((b) => !b?.disabled && typeof b?.remainingPct === 'number' && Number.isFinite(b.remainingPct))
        .map((b) => b.remainingPct));
  if (!Number.isFinite(remaining_pct)) return;
  callDaemon({ op: 'report_live_quota', remaining_pct, family_remaining_pct }, 1200).catch(() => {});
}

async function getLiveQuota(force = false) {
  const result = await fetchLiveQuota(force);
  syncLiveQuotaToDaemon(result);
  return result;
}

const shareFileRoutes = Object.assign(Object.create(null), {
  '/api/audit/share-card/save': (body) => saveShareFile(body, getAuditShareCard),
  '/api/reveal-file': revealShareFile,
});

async function shareFileResponse(handler, body) {
  try {
    return await handler(body || {});
  } catch (error) {
    return { ok: false, error: String(error?.message || error) };
  }
}

async function readBody(req, maxBytes = 65536) {
  const chunks = [];
  let size = 0;
  for await (const chunk of req) {
    size += chunk.length;
    if (size <= maxBytes) chunks.push(chunk);
  }
  if (size > maxBytes) return null;
  try {
    return JSON.parse(Buffer.concat(chunks).toString() || '{}') || {};
  } catch {
    return {};
  }
}

function startStandaloneHttp() {
  const port = Number(process.env.AGY_HYPER_STANDALONE_PORT || 47821);
  const server = http.createServer(async (req, res) => {
    const url = new URL(req.url || '/', `http://127.0.0.1:${port}`);
    const pathname = url.pathname;

    if (pathname === '/' || pathname === '/index.html') {
      res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8', ...NO_CACHE_HEADERS });
      res.end(renderIndexHtml());
      return;
    }
    if (pathname === '/preload.js') {
      // Safe no-op stub when opened outside Antigravity
      res.writeHead(200, { 'Content-Type': 'application/javascript; charset=utf-8', ...NO_CACHE_HEADERS });
      res.end('window.__AGY_HYPER_STANDALONE__ = true;\n');
      return;
    }
    if (STATIC_FILES[pathname]) {
      const [file, contentType] = STATIC_FILES[pathname];
      res.writeHead(200, { 'Content-Type': contentType, ...NO_CACHE_HEADERS });
      res.end(readFileSync(join(__dirname, file), 'utf8'));
      return;
    }

    const sendJson = (status, obj) => {
      res.writeHead(status, { 'Content-Type': 'application/json; charset=utf-8', ...NO_CACHE_HEADERS });
      res.end(JSON.stringify(obj));
    };

    try {
      if (req.method === 'POST' && shareFileRoutes[pathname]) {
        if (req.headers['sec-fetch-site'] === 'cross-site' || !/^application\/json(?:$|;)/i.test(req.headers['content-type'] || '')) {
          return sendJson(403, { ok: false, error: 'Local JSON request required' });
        }
        const max = pathname.endsWith('/save') ? Math.ceil(MAX_PNG_BYTES / 3) * 4 + 4096 : 65536;
        const body = await readBody(req, max);
        if (body === null) return sendJson(413, { ok: false, error: 'Request too large' });
        const result = await shareFileResponse(shareFileRoutes[pathname], body);
        return sendJson(result.ok ? 200 : 400, result);
      }
      if (pathname === '/api/quota/live' && req.method === 'GET') {
        if (req.headers['sec-fetch-site'] === 'cross-site') {
          return sendJson(403, { available: false, reason: 'command_failed' });
        }
        return sendJson(200, await getLiveQuota(url.searchParams.get('force') === '1'));
      }
      if (pathname === '/api/snapshot' && req.method === 'GET') {
        const snap = await getSnapshot(
          url.searchParams.get('conversationId') || '',
          url.searchParams.get('transcriptPath') || ''
        );
        return sendJson(200, snap);
      }
      if (pathname === '/api/profile' && req.method === 'POST') {
        const body = await readBody(req);
        return sendJson(200, await setProfile(body.profile || 'safe'));
      }
      if (pathname === '/api/toggle' && req.method === 'POST') {
        const body = await readBody(req);
        return sendJson(200, await setToggle(body.key || '', Boolean(body.value)));
      }
      if (pathname === '/api/rollback' && req.method === 'POST') {
        const body = await readBody(req);
        return sendJson(200, await rollbackTx(body.tx_id || '', Boolean(body.force), body.preflight === true));
      }
      if (pathname === '/api/tx/diff' && req.method === 'GET') {
        return sendJson(
          200,
          await getTxDiff(url.searchParams.get('txId') || '', url.searchParams.get('maxLines') || '240')
        );
      }
      if (pathname === '/api/audit' && req.method === 'GET') {
        return sendJson(
          200,
          await getAuditReport(
            url.searchParams.get('days') || '14',
            url.searchParams.get('sessions') || '80',
            url.searchParams.get('tzOffsetMins') || '0'
          )
        );
      }
      if (pathname === '/api/audit/svg' && req.method === 'GET') {
        const share = url.searchParams.get('share') === '1' || url.searchParams.get('share') === 'true';
        const svg = await getAuditSvg(
          url.searchParams.get('days') || '14',
          url.searchParams.get('theme') || 'dark',
          url.searchParams.get('tzOffsetMins') || '0',
          share
        );
        res.writeHead(200, { 'Content-Type': 'image/svg+xml; charset=utf-8', ...NO_CACHE_HEADERS });
        res.end(svg);
        return;
      }
      if (pathname === '/api/audit/share-card' && req.method === 'GET') {
        const fmt = url.searchParams.get('format') || 'json';
        const wantPng = url.searchParams.get('includePng') === '1' || url.searchParams.get('includePng') === 'true' || fmt === 'png';
        const card = await getAuditShareCard(
          url.searchParams.get('days') || '14',
          url.searchParams.get('theme') || 'dark',
          url.searchParams.get('tzOffsetMins') || '0',
          wantPng,
          url.searchParams.get('lang')
        );
        if (fmt === 'svg' && card?.ok && card.svg) {
          res.writeHead(200, { 'Content-Type': 'image/svg+xml; charset=utf-8', ...NO_CACHE_HEADERS });
          res.end(card.svg);
          return;
        }
        return sendJson(card?.ok ? 200 : 500, card);
      }
      if (pathname === '/api/usage' && req.method === 'GET') {
        const rep = await getUsageSummary(
          url.searchParams.get('window') || '7d',
          url.searchParams.get('currency') || '',
          url.searchParams.get('tzOffsetMins') || '0',
          url.searchParams.get('forceSync') === '1'
        );
        return sendJson(200, rep);
      }
      if (pathname === '/api/sessions' && req.method === 'GET') {
        const rep = await getSessions({
          q: url.searchParams.get('q') ?? url.searchParams.get('query') ?? '',
          client: url.searchParams.get('client') || 'all',
          group: url.searchParams.get('group') || '',
          days: url.searchParams.get('days') || '0',
          sort: url.searchParams.get('sort') || 'updated',
          limit: url.searchParams.get('limit') || '150',
        });
        return sendJson(200, rep);
      }
      if ((pathname === '/api/pets' || pathname === '/api/burn-pet') && req.method === 'GET') {
        return sendJson(200, getPets());
      }
      if (pathname === '/api/pet-atlas' && req.method === 'GET') {
        const { status, body, contentType } = petAtlasResponse(url.searchParams.get('id'));
        res.writeHead(status, { 'Content-Type': contentType, ...NO_CACHE_HEADERS });
        return res.end(body);
      }
      if (pathname === '/api/burn-pet' && req.method === 'POST') {
        if (req.headers['sec-fetch-site'] === 'cross-site' ||
            !/^application\/json(?:$|;)/i.test(req.headers['content-type'] || '')) {
          return sendJson(403, { ok: false, error: 'Local JSON request required' });
        }
        const result = await setBurnPet(await readBody(req, 65536));
        return sendJson(result.ok ? 200 : 400, result);
      }
      if (pathname === '/api/radar' && req.method === 'GET') {
        return sendJson(200, await getRadar(url.searchParams.get('recent') || '6'));
      }
      if (pathname === '/api/radar/ack' && req.method === 'POST') {
        const body = await readBody(req);
        return sendJson(200, await ackRadarSession(body.conversation_id || body.conversationId || ''));
      }
      if (pathname === '/api/radar/focus' && req.method === 'POST') {
        const body = await readBody(req);
        return sendJson(200, await handleRadarFocus(body));
      }
      if (pathname === '/api/namer/sync' && req.method === 'POST') {
        const body = await readBody(req);
        return sendJson(200, await syncNamerTitles(body));
      }
      if (pathname === '/api/sessions/open' && req.method === 'POST') {
        const body = await readBody(req);
        return sendJson(200, openExternalSessionUri(body.uri || body.url || ''));
      }
      if (pathname === '/api/currency' && req.method === 'POST') {
        const body = await readBody(req);
        return sendJson(200, await setCurrency(body.currency || 'USD'));
      }
      if (pathname === '/api/ui-prefs' && req.method === 'POST') {
        const body = await readBody(req);
        return sendJson(200, await setUiPrefs(body));
      }
      if (pathname === '/api/fx/sync' && req.method === 'POST') {
        return sendJson(200, await syncLiveFxRates());
      }
      if (pathname === '/api/clipboard' && req.method === 'POST') {
        const body = await readBody(req);
        return sendJson(200, writeNativeClipboard(body.text || ''));
      }
      if (pathname === '/api/update/status' && req.method === 'GET') {
        const force = url.searchParams.get('force') === '1' || url.searchParams.get('force') === 'true';
        const st = force ? await checkReleaseUpdate(true) : readUpdateState();
        return sendJson(200, { ok: true, ...st });
      }
      if (pathname === '/api/update/dismiss' && req.method === 'POST') {
        const body = await readBody(req);
        const st = dismissReleaseUpdate(body.version || '');
        return sendJson(200, { ok: true, ...st });
      }
      if (pathname === '/api/update/apply' && req.method === 'POST') {
        return sendJson(200, await applyReleaseUpdate(false));
      }
      sendJson(404, { error: 'not found' });
    } catch (err) {
      sendJson(500, { ok: false, error: String(err?.message || err) });
    }
  });

  scheduleUpdateRadar();
  server.listen(port, '127.0.0.1', () => {
    console.log(`[agy-hyper-deck] standalone cockpit listening on http://127.0.0.1:${port}`);
  });
}

if (process.env.AGY_HYPER_STANDALONE_PORT) {
  startStandaloneHttp();
} else {
  startSidecarNative().catch(() => {
    startStandaloneHttp();
  });
}
