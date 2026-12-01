import { execFile } from 'node:child_process';
import { delimiter, join } from 'node:path';
import { homedir } from 'node:os';
import { promisify } from 'node:util';

const exec = promisify(execFile);
const TTL_MS = 180000;
const HOUR_MS = 3600000;

async function exhaustibleCommand(command) {
  const path = [process.env.PATH, '/opt/homebrew/bin', '/usr/local/bin', join(homedir(), '.local', 'bin')]
    .filter(Boolean).join(delimiter);
  let output;
  try {
    const execution = exec('agy', ['-p', command, '--output-format', 'json'], {
      env: { ...process.env, PATH: path },
      timeout: 15000,
      killSignal: 'SIGKILL',
      maxBuffer: 512 * 1024,
      windowsHide: true,
    });
    execution.child.stdin?.end();
    ({ stdout: output } = await execution);
  } catch (error) {
    if (error.code === 'ENOENT') throw new Error('missing');
    if (/authentication required|waiting for authentication/i.test([error.stderr, error.stdout].join(' '))) {
      throw new Error('auth');
    }
    throw new Error(error.killed ? 'timeout' : 'command_failed');
  }
  try {
    return JSON.parse(output);
  } catch {
    throw new Error('schema');
  }
}

const number = (value) => typeof value === 'number' && Number.isFinite(value) ? value : null;
const knownFailure = new Set(['missing', 'auth', 'timeout', 'command_failed', 'schema']);

export function parseOfficialQuota(usage, credits) {
  const usageData = usage?.command?.data && typeof usage.command.data === 'object' ? usage.command.data : usage;
  const creditsData = credits?.command?.data && typeof credits.command.data === 'object' ? credits.command.data : credits;
  const groups = Array.isArray(usageData?.groups) ? usageData.groups : [];
  const disabledBuckets = [];
  const quota = groups.flatMap((group) => (Array.isArray(group?.buckets) ? group.buckets : []).flatMap((bucket) => {
    const familyLabel = typeof group.name === 'string' ? group.name : '';
    const label = typeof bucket?.name === 'string' ? bucket.name : familyLabel;
    const mode = typeof bucket?.window === 'string' ? bucket.window : '';
    const cycle = [mode, bucket?.id, label].join(' ');
    const cycleHours = /(?:^|[^0-9])5[ _-]*(?:h|hour)|18(?:000|000000)/i.test(cycle) ? 5
      : /week|(?:^|[^0-9])7[ _-]*(?:d|day)|604800/i.test(cycle) ? 168 : null;
    if (bucket?.disabled) {
      if (label) disabledBuckets.push({ id: bucket.id, label, familyLabel, mode, cycleHours });
      return [];
    }
    const fraction = number(bucket?.remaining_fraction);
    const parsedReset = typeof bucket?.reset_time === 'string' ? Date.parse(bucket.reset_time) : NaN;
    const resetAt = Number.isFinite(parsedReset) ? parsedReset : null;
    if (fraction === null || fraction < 0 || fraction > 1 || !label) return [];
    return [{ id: bucket.id, label, familyLabel, mode, remainingPct: fraction * 100, resetAt, cycleHours }];
  }));

  if (quota.length === 0) throw new Error('schema');
  const banked = usageData?.banked_resets;
  const bankedResets = Array.isArray(banked)
    ? banked.reduce((sum, row) => sum + (number(row?.claimable_count) ?? 1), 0)
    : number(banked?.claimable_count) ?? number(banked) ?? 0;
  return { quota, disabledBuckets, credits: number(creditsData?.remaining_credits), bankedResets };
}

function family(label) {
  if (/gemini/i.test(label)) return 'gemini';
  if (/claude|gpt|opus|sonnet/i.test(label)) return 'claude-gpt';
  return null;
}

function rates(report, group, hours) {
  if (!group || !Array.isArray(report?.models)) return null;
  const rows = report.models.filter((row) => row.attributed && family(row.model) === group);
  return {
    tokensPerHour: rows.reduce((total, row) => total + (number(row.total_tokens) ?? 0), 0) / hours,
    costUsdPerHour: rows.reduce((total, row) => total + (number(row.estimated_cost_usd) ?? 0), 0) / hours,
  };
}

function withRunway(bucket, now, day, week) {
  const group = family(bucket.familyLabel) || family(bucket.label);
  const dayRate = rates(day, group, 24);
  const weekRate = rates(week, group, 168);
  const hoursToReset = bucket.resetAt == null ? null : (bucket.resetAt - now) / HOUR_MS;
  let runwayHours = null;
  // Calibrate the consumed quota against cycle age and adjust for current local pace.
  // An observed change within the same five-hour cycle supersedes this estimate.
  if (bucket.remainingPct === 0 && hoursToReset > 0) runwayHours = 0;
  else if (bucket.cycleHours && hoursToReset > 0 && bucket.cycleHours - hoursToReset >= 0.25 &&
      bucket.remainingPct < 100 && dayRate?.tokensPerHour > 0 && weekRate?.tokensPerHour > 0) {
    const quotaPctPerHour = (100 - bucket.remainingPct) / (bucket.cycleHours - hoursToReset);
    runwayHours = bucket.remainingPct / (quotaPctPerHour * dayRate.tokensPerHour / weekRate.tokensPerHour);
  }
  return { ...bucket, runwayHours, dayRate, weekRate };
}

function auditAttribution(audit) {
  if (!audit?.total_turns) return null;
  const turns = audit.total_turns;
  const cold = number(audit.cache_break_turns) ?? 0;
  const switches = number(audit.split_cache?.model_switch_count) ?? 0;
  const blind = number(audit.blanket_read_turns) ?? 0;
  return {
    turns, cold, switches, blind,
    flaggedMin: Math.min(turns, Math.max(cold, switches, blind)),
    flaggedMax: Math.min(turns, cold + switches + blind),
  };
}

export function createLiveQuota(getUsageSummary, getAuditReport, query = exhaustibleCommand, now = Date.now) {
  let cache;
  let inFlight;
  let previous = new Map();
  return function getLiveQuota(force = false) {
    if (inFlight) return inFlight;
    if (!force && cache && now() - cache.fetchedAt < TTL_MS) return Promise.resolve(cache);
    inFlight = (async () => {
      const [usage, credits, day, week, audit] = await Promise.allSettled([
        query('/usage'), query('/credits'), getUsageSummary('24h'), getUsageSummary('7d'), getAuditReport(1),
      ]);
      const fetchedAt = now();
      const attribution = auditAttribution(audit.value);
      try {
        if (usage.status === 'rejected') throw usage.reason;
        const result = parseOfficialQuota(usage.value, credits.value);
        const next = new Map();
        const buckets = result.quota.map((bucket) => {
          const withEstimate = withRunway(bucket, fetchedAt, day.value, week.value);
          const key = JSON.stringify([bucket.id || bucket.familyLabel, bucket.label, bucket.mode, bucket.resetAt]);
          const observed = previous.get(key);
          next.set(key, { ...bucket, fetchedAt });
          const delta = observed ? observed.remainingPct - bucket.remainingPct : 0;
          const elapsed = observed ? (fetchedAt - observed.fetchedAt) / HOUR_MS : 0;
          if (bucket.cycleHours === 5 && bucket.resetAt > fetchedAt && delta > 0 && elapsed > 0) {
            withEstimate.runwayHours = bucket.remainingPct * elapsed / delta;
          }
          return withEstimate;
        });
        previous = next;
        return {
          available: true,
          fetchedAt,
          buckets,
          disabledBuckets: result.disabledBuckets,
          credits: result.credits,
          bankedResets: result.bankedResets,
          attribution,
        };
      } catch (error) {
        const reason = knownFailure.has(error?.message) ? error.message : 'command_failed';
        return { available: false, reason, fetchedAt, attribution };
      }
    })().then((result) => (cache = result)).finally(() => { inFlight = null; });
    return inFlight;
  };
}
