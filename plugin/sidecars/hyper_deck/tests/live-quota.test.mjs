import assert from 'node:assert/strict';
import test from 'node:test';
import { createLiveQuota, parseOfficialQuota } from '../live-quota.mjs';

const hour = 3600000;
const now = Date.UTC(2026, 10, 30, 12);
const window = (id, name, remaining_fraction, resetHours) => ({
  id,
  name,
  window: name,
  remaining_fraction,
  reset_time: new Date(now + resetHours * hour).toISOString(),
});
const usage = {
  groups: [
    { name: 'Gemini', buckets: [
      window('gemini-weekly', 'Weekly', 0.24, 16),
      window('gemini-5h', '5 hours', 0, 2),
    ] },
    { name: 'Claude / GPT', buckets: [window('claude-gpt-weekly', 'Weekly', 1, 2)] },
  ],
};
const credits = { remaining_credits: 42 };

test('accepts shipped CLI field names, zero quota and an omitted reset wallet', () => {
  const actual = parseOfficialQuota(usage, credits);
  assert.equal(actual.credits, 42);
  assert.equal(actual.bankedResets, 0);
  assert.deepEqual(actual.quota.map(({ remainingPct, cycleHours }) => [remainingPct, cycleHours]),
    [[24, 168], [0, 5], [100, 168]]);
  assert.throws(() => parseOfficialQuota({ groups: [{ name: 'unsupported' }] }, credits), /schema/);
});

test('unwraps authenticated CLI command.data and preserves a zero credit balance', () => {
  const usageEnvelope = {
    conversation_id: '',
    status: 'SUCCESS',
    response: 'Quota report',
    command: { name: 'usage', data: { ...usage, banked_resets: [{ claimable_count: 2 }] } },
  };
  const creditsEnvelope = {
    conversation_id: '',
    status: 'SUCCESS',
    response: 'Remaining credits\t0\n',
    command: { name: 'credits', data: { remaining_credits: 0 } },
  };
  const result = parseOfficialQuota(usageEnvelope, creditsEnvelope);
  assert.deepEqual(result.quota, parseOfficialQuota(usage, credits).quota);
  assert.equal(result.credits, 0);
  assert.equal(result.bankedResets, 2);
});

test('shares parallel work, refreshes at TTL, and preserves overlapping audit signals', async () => {
  let ms = now;
  const calls = [];
  const local = (windowName) => ({
    models: [{ attributed: true, model: 'gemini-pro', total_tokens: windowName === '24h' ? 2400 : 8400,
      estimated_cost_usd: windowName === '24h' ? 2.4 : 8.4 }],
  });
  const audit = () => ({ total_turns: 10, cache_break_turns: 3, blanket_read_turns: 4,
    split_cache: { model_switch_count: 2 } });
  const query = async (name) => {
    calls.push(name);
    return name === '/usage' ? usage : credits;
  };
  const fetch = createLiveQuota(local, audit, query, () => ms);
  const first = fetch();
  assert.equal(first, fetch(true));
  const response = await first;
  assert.equal(response.available, true);
  assert.equal(response.buckets[1].runwayHours, 0);
  assert.equal(response.buckets[0].dayRate.tokensPerHour, 100);
  assert.equal(response.buckets[0].weekRate.tokensPerHour, 50);
  assert.equal(response.buckets[0].runwayHours, 24);
  assert.equal(response.attribution.flaggedMin, 4);
  assert.equal(response.attribution.flaggedMax, 9);
  ms += 179999;
  assert.equal(await fetch(), response);
  assert.deepEqual(calls, ['/usage', '/credits']);
  ms += 1;
  await fetch();
  await fetch(true);
  assert.equal(calls.length, 6);
});

test('preserves disabled 5-hour buckets for clarity alongside 0% weekly caps', async () => {
  const pausedUsage = {
    groups: [
      {
        name: 'Claude / GPT',
        buckets: [
          { id: 'claude-weekly', name: 'Weekly Limit Remaining', window: 'Weekly', remaining_fraction: 0, reset_time: new Date(now + 10 * hour).toISOString() },
          { id: 'claude-5h', name: 'Five Hour Limit Remaining', window: '5 hours', disabled: true },
        ],
      },
    ],
  };
  const parsed = parseOfficialQuota(pausedUsage, credits);
  assert.equal(parsed.quota.length, 1);
  assert.equal(parsed.quota[0].remainingPct, 0);
  assert.equal(parsed.disabledBuckets.length, 1);
  assert.equal(parsed.disabledBuckets[0].cycleHours, 5);
  assert.equal(parsed.disabledBuckets[0].familyLabel, 'Claude / GPT');
  const fetch = createLiveQuota(async () => null, async () => null, async (name) => (name === '/usage' ? pausedUsage : credits), () => now);
  const res = await fetch();
  assert.equal(res.available, true);
  assert.equal(res.disabledBuckets.length, 1);
  assert.equal(res.disabledBuckets[0].cycleHours, 5);
});

test('unavailable quota keeps local audit without forwarding upstream errors', async () => {
  const fetch = createLiveQuota(async () => null, async () => ({ total_turns: 1 }), async () => {
    throw new Error('auth');
  });
  const response = await fetch();
  assert.equal(response.available, false);
  assert.equal(response.reason, 'auth');
  assert.equal(response.attribution.turns, 1);
});
