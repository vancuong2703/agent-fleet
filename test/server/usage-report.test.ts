import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { Store } from '../../server/store.js';
import { computeUsageReport } from '../../server/usage-report.js';
import { usageDay } from '../../server/usage-recorder.js';
import type { ModelPrices } from '../../shared/eval.js';
import type { RunModelUsage } from '../../shared/model-data.js';
import type { AgentId, Run } from '../../shared/types.js';

let root: string;
let store: Store;
let planId: string;
const now = new Date(2026, 10, 13, 12).getTime();
const prices: ModelPrices = {
  currency: 'USD', credits: { codex: { usdPerCredit: 999 } },
  rankWeights: { review: .5, success: .25, speed: .15, cost: .1 },
  models: {
    api: { input: 2, cachedInput: 1, output: 4, aliases: ['provider/api'] },
    free: { input: 0, cachedInput: 0, output: 0, billing: 'free', equivalentOf: 'api' },
    equal: { input: 2, cachedInput: 2, output: 4 },
  },
};
const emptyTokens = { input: null, cached: null, output: null, total: null, uncachedInput: null };
const report = (days = 3) => computeUsageReport(store, prices, days, now);

beforeEach(() => {
  root = mkdtempSync(path.join(tmpdir(), 'fleet-usage-report-'));
  vi.stubEnv('FLEET_DATA_DIR', root);
  store = new Store(path.join(root, 'fleet.db'));
  planId = store.createPlan({ name: 'Usage', repoPath: root, baseBranch: 'main' }).id;
});
afterEach(() => {
  store.close();
  vi.unstubAllEnvs();
  rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
});
function run(patch: Partial<Run> = {}, agent: AgentId = 'codex'): Run {
  const task = store.createTask({ planId, agent, title: 'Usage', branch: 'main', worktreePath: root, checkCmd: null });
  const created = store.createRun({ taskId: task.id, agent, model: 'selected-only', brief: '', note: null });
  return store.updateRun(created.id, { startedAt: now - 10_000, endedAt: now, status: 'done', inputTokens: 999_999, outputTokens: 999_999, costUsd: 123, ...patch });
}
function usage(r: Run, model: string, patch: Partial<RunModelUsage> = {}) {
  return store.addModelUsage({
    runId: r.id, taskId: r.taskId, agent: r.agent, model, provider: null, day: '2026-11-13',
    inputTokens: 1000, cachedInputTokens: 500, outputTokens: 100, reasoningTokens: 90,
    tokenSource: 'reported', credits: 99, billable: false, creditSource: 'reported', ...patch,
  });
}

test('empty reports fill every local calendar day with null metrics and zero coverage', () => {
  const result = report();
  expect(result).toMatchObject({ days: 3, generatedAt: now, byAgent: [], byModel: [] });
  expect(result.daily.map(d => d.day)).toEqual(['2026-11-11', '2026-11-12', '2026-11-13']);
  for (const metrics of [result.totals, ...result.daily]) {
    expect(metrics).toMatchObject({ tokens: emptyTokens, cost: { marketUsd: null, pricedEntries: 0, totalEntries: 0 }, runs: 0 });
  }
});

test('multiple models use usage identity, retain routes/providers, and count distinct runs', () => {
  const a = run();
  usage(a, 'api', { provider: 'p1' });
  usage(a, 'provider/api', { provider: 'p1', day: '2026-11-12' });
  usage(a, 'free', { provider: 'p1' });
  const b = run({}, 'opencode');
  usage(b, 'api', { provider: 'p1' });
  const c = run();
  usage(c, 'api', { provider: 'p2' });
  const result = report();
  expect(result.totals).toEqual({
    tokens: { input: 5000, cached: 2500, output: 500, total: 5500, uncachedInput: 2500 },
    cost: { marketUsd: .0095, pricedEntries: 5, totalEntries: 5 }, runs: 3,
  });
  expect(result.byAgent.find(a => a.agent === 'codex')?.runs).toBe(2);
  expect(result.byModel).toHaveLength(4);
  expect(result.byModel.find(m => m.agent === 'codex' && m.model === 'api' && m.provider === 'p1'))
    .toMatchObject({ runs: 1, tokens: { input: 2000 }, cost: { pricedEntries: 2, totalEntries: 2 } });
  expect(result.byModel.some(m => m.model === 'selected-only')).toBe(false);
  expect(result.daily.map(d => d.runs)).toEqual([0, 1, 3]);
  expect(store.getRun(a.id)?.costUsd).toBe(123);
});

test('usage day controls inclusion even when run timestamps are missing or outside range', () => {
  usage(run({ startedAt: null, endedAt: null }), 'api');
  usage(run({ startedAt: 0, endedAt: 0 }), 'free', { day: '2026-11-11' });
  usage(run(), 'api', { day: '2026-11-10' });
  usage(run(), 'api', { day: '2026-11-14' });
  expect(report().totals).toMatchObject({ runs: 2, tokens: { input: 2000 }, cost: { pricedEntries: 2, totalEntries: 2 } });
  expect(report(1).totals.runs).toBe(1);
});

test('out-of-range usage, including future rows, prevents run totals fallback', () => {
  usage(run({ model: 'equal' }), 'api', { day: '2026-11-10' });
  usage(run({ model: 'equal' }), 'api', { day: '2026-11-14' });
  expect(report().totals).toEqual({ tokens: emptyTokens, cost: { marketUsd: null, pricedEntries: 0, totalEntries: 0 }, runs: 0 });
});

test('fallback uses endedAt then startedAt, skips untimed/future runs and preserves unknown cache', () => {
  run({ model: 'equal', inputTokens: 1000, outputTokens: 100, endedAt: new Date(2026, 10, 11, 0).getTime() });
  run({ model: 'api', inputTokens: 1000, outputTokens: 100, endedAt: null, startedAt: new Date(2026, 10, 12, 23, 59).getTime() });
  run({ model: null, inputTokens: null, outputTokens: null });
  run({ endedAt: null, startedAt: null });
  run({ endedAt: now + 1000 });
  run({ endedAt: new Date(2026, 10, 10, 23, 59).getTime() });
  const result = report();
  expect(result.totals).toEqual({ tokens: { input: 2000, cached: null, output: 200, total: 2200, uncachedInput: null }, cost: { marketUsd: .0024, pricedEntries: 1, totalEntries: 3 }, runs: 3, incompleteInputEntries: 3 });
  expect(result.byModel.find(m => m.model === 'unknown')).toMatchObject({ provider: null, tokens: emptyTokens });
  expect(result.daily.map(d => d.runs)).toEqual([1, 1, 1]);
});

test('prices each entry before summing; partial cache cannot borrow a breakdown from another run', () => {
  usage(run(), 'api');
  usage(run(), 'api', { cachedInputTokens: null });
  usage(run(), 'missing', { inputTokens: null, cachedInputTokens: null, outputTokens: 5 });
  const result = report();
  expect(result.totals.cost).toEqual({ marketUsd: .0019, pricedEntries: 1, totalEntries: 3 });
  expect(result.byModel.find(m => m.model === 'api')?.cost).toEqual({ marketUsd: .0019, pricedEntries: 1, totalEntries: 2 });
  expect(result.totals.tokens).toEqual({ input: 2000, cached: 500, output: 205, total: 2200, uncachedInput: 500 });
});

test('known zero differs from unknown entries and empty days', () => {
  usage(run(), 'api', { inputTokens: 0, cachedInputTokens: null, outputTokens: 0 });
  usage(run(), 'missing', { inputTokens: null, cachedInputTokens: null, outputTokens: null });
  const result = report();
  expect(result.totals).toMatchObject({ tokens: { input: 0, cached: null, output: 0, total: 0 }, cost: { marketUsd: 0, pricedEntries: 1, totalEntries: 2 } });
  expect(result.daily[0].cost.marketUsd).toBeNull();
  expect(result.byModel.find(m => m.model === 'missing')?.cost.marketUsd).toBeNull();
});

test('uncached input is split per entry and incomplete history cannot borrow cache', () => {
  usage(run(), 'api', { inputTokens: 1000, cachedInputTokens: 800 });
  usage(run(), 'api', { inputTokens: 100, cachedInputTokens: 900 });
  usage(run(), 'api', { inputTokens: 300, cachedInputTokens: null });
  const result = report();
  expect(result.totals.tokens).toMatchObject({ input: 1400, cached: 1700, uncachedInput: 200 });
  expect(result.totals.incompleteInputEntries).toBe(2);
  expect(result.totals.cost.pricedEntries).toBe(1);
  expect(result.byAgent[0].tokens.uncachedInput).toBe(200);
  expect(result.daily.at(-1)?.tokens.uncachedInput).toBe(200);
});

test('reviews and benchmarks never multiply usage or inject models', () => {
  const r = run();
  usage(r, 'api');
  for (const reviewer of ['user', 'codex', 'opencode']) store.upsertTaskReview({
    runId: r.id, taskId: r.taskId, agent: r.agent, model: 'api', provider: null,
    score: 9, defects: 0, verdict: 'pass', category: null, note: null, reviewer,
  });
  for (const model of ['api', 'api', 'unused']) store.addBenchScore({
    model, agent: null, provider: null, benchmark: 'Test', score: 9, scale: null,
    source: 'local', url: null, evaluator: null, taskId: null, note: null, measuredAt: now,
  });
  expect(report().totals).toMatchObject({ runs: 1, tokens: { input: 1000, output: 100, total: 1100 }, cost: { totalEntries: 1 } });
  expect(report().byModel).toHaveLength(1);
});

test('calendar range crosses month/year boundaries without using UTC day slicing', () => {
  const boundary = new Date(2027, 0, 1, 0, 5).getTime();
  usage(run(), 'api', { day: usageDay(boundary) });
  expect(computeUsageReport(store, prices, 3, boundary).daily.map(d => d.day)).toEqual(['2026-12-30', '2026-12-31', '2027-01-01']);
  expect(computeUsageReport(store, prices, 3, boundary).totals.runs).toBe(1);
});

test.each([
  { month: 2, day: 9, expected: ['2026-03-07', '2026-03-08', '2026-03-09'] },
  { month: 10, day: 2, expected: ['2026-10-31', '2026-11-01', '2026-11-02'] },
])('calendar days survive a daylight saving transition ending $month/$day', ({ month, day, expected }) => {
  vi.stubEnv('TZ', 'America/New_York');
  const end = new Date(2026, month, day, 0, 5);
  expect(computeUsageReport(store, prices, 3, end.getTime()).daily.map(d => d.day))
    .toEqual(expected);
});

test('fallback near local midnight uses local attribution rather than UTC', () => {
  vi.stubEnv('TZ', 'Asia/Ho_Chi_Minh');
  const end = new Date(2026, 10, 13, 0, 5).getTime();
  run({ model: 'equal', inputTokens: 0, outputTokens: 0, endedAt: new Date(2026, 10, 13, 0, 1).getTime() });
  run({ model: 'equal', inputTokens: 0, outputTokens: 0, endedAt: new Date(2026, 10, 12, 23, 59).getTime() });
  expect(computeUsageReport(store, prices, 1, end).totals.runs).toBe(1);
});

test('daily entries include sorted per-day byAgent and byModel breakdowns for active days', () => {
  const r1 = run({}, 'opencode');
  usage(r1, 'api', { provider: 'p1', day: '2026-11-13' });
  const r2 = run({}, 'codex');
  usage(r2, 'free', { provider: 'p1', day: '2026-11-13' });
  usage(r2, 'api', { provider: 'p2', day: '2026-11-13' });
  usage(r2, 'provider/api', { provider: 'p1', day: '2026-11-12' });

  const result = report();
  const [d11, d12, d13] = result.daily;

  expect(d11.byAgent).toBeUndefined();
  expect(d11.byModel).toBeUndefined();

  expect(d12.byAgent).toHaveLength(1);
  expect(d12.byAgent?.[0]).toMatchObject({ agent: 'codex', runs: 1, tokens: { input: 1000, cached: 500, output: 100, uncachedInput: 500 } });
  expect(d12.byModel).toHaveLength(1);
  expect(d12.byModel?.[0]).toMatchObject({ agent: 'codex', model: 'api', provider: 'p1', runs: 1 });

  expect(d13.byAgent?.map(a => a.agent)).toEqual(['codex', 'opencode']);
  expect(d13.byAgent?.find(a => a.agent === 'codex')).toMatchObject({ runs: 1, tokens: { input: 2000, cached: 1000, output: 200, uncachedInput: 1000 } });
  expect(d13.byModel).toHaveLength(3);
  expect(d13.byModel?.map(m => `${m.agent}:${m.provider}:${m.model}`)).toEqual([
    'codex:p1:free',
    'codex:p2:api',
    'opencode:p1:api',
  ]);
});
