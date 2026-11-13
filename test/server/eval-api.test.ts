import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { buildServer } from '../../server/api.js';
import { validateModelPrices } from '../../server/model-prices.js';
import { Store } from '../../server/store.js';
import { TaskService } from '../../server/service.js';
import { Bus } from '../../server/bus.js';
import type { AgentId, ErrorCategory, Plan, Run, RunStatus } from '../../shared/types.js';
import type { EvalResponse, ModelPrices } from '../../shared/eval.js';

let root: string;
let store: Store;
let app: ReturnType<typeof buildServer>;
let service: TaskService;
let plan: Plan;
const headers = { 'x-fleet-token': 'test-only' };
const json = (extra: Record<string, string> = {}) => ({ ...headers, 'content-type': 'application/json', ...extra });
const today = () => new Date().toISOString().slice(0, 10);

beforeEach(() => {
  root = mkdtempSync(path.join(tmpdir(), 'fleet-eval-api-'));
  vi.stubEnv('FLEET_DATA_DIR', root);
  store = new Store(path.join(root, 'fleet.db'));
  const cfg = { bin: null, maxParallel: 1, extraArgs: [] };
  service = new TaskService({ store, bus: new Bus(), config: { port: 4500, agents: { codex: cfg, agy: cfg, qodercli: cfg, opencode: cfg, dsh: cfg }, maxParallelTotal: 0, timeouts: { totalMin: 1, idleMin: 1 } } });
  app = buildServer({ store, service, bus: new Bus(), token: 'test-only' });
  plan = store.createPlan({ name: 'Eval', repoPath: root, baseBranch: 'main' });
});
afterEach(async () => {
  await app.close(); await service.close(); store.close();
  vi.unstubAllEnvs();
  rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
});

function makeRun(o: { agent?: AgentId; model?: string | null; status?: RunStatus; durationMs?: number | null; checkPassed?: boolean | null; errorCategory?: ErrorCategory | null; costUsd?: number | null; inputTokens?: number | null; outputTokens?: number | null; endedAt?: number } = {}) {
  const agent = o.agent ?? 'codex';
  const task = store.createTask({ planId: plan.id, agent, title: 'T', branch: 'main', worktreePath: root, checkCmd: null });
  const run = store.createRun({ taskId: task.id, agent, brief: '', note: null, model: o.model ?? null });
  const endedAt = o.endedAt ?? Date.now();
  const durationMs = o.durationMs === undefined ? 10_000 : o.durationMs;
  store.updateRun(run.id, {
    status: o.status ?? 'done', startedAt: durationMs === null ? null : endedAt - durationMs, endedAt,
    durationMs, checkPassed: o.checkPassed ?? null, errorCategory: o.errorCategory ?? null,
    costUsd: o.costUsd ?? null, inputTokens: o.inputTokens ?? null, outputTokens: o.outputTokens ?? null,
  });
  return { task, run: store.getRun(run.id)! };
}
function usage(run: Run, model: string, o: { provider?: string | null; day?: string; input?: number | null; cached?: number | null; output?: number | null; tokenSource?: 'reported' | 'measured'; credits?: number | null } = {}) {
  return store.addModelUsage({
    runId: run.id, taskId: run.taskId, agent: run.agent, model, provider: o.provider ?? null, day: o.day ?? today(),
    inputTokens: o.input === undefined ? 1000 : o.input, cachedInputTokens: o.cached === undefined ? 0 : o.cached,
    outputTokens: o.output === undefined ? 500 : o.output, reasoningTokens: null,
    tokenSource: o.tokenSource ?? 'reported', credits: o.credits ?? null, billable: null, creditSource: null,
  });
}
const prices: ModelPrices = {
  currency: 'USD',
  models: {
    'm-a': { input: 1, cachedInput: 0.5, output: 2 },
    'm-b': { input: 1, cachedInput: 1, output: 2 },
    'free-m': { input: 0, cachedInput: 0, output: 0, billing: 'free', equivalentOf: 'm-a' },
  },
  credits: { qodercli: { usdPerCredit: 0.01 } },
  rankWeights: { review: 0.5, success: 0.25, speed: 0.15, cost: 0.1 },
};
const putPrices = (value: object = prices) => app.inject({ method: 'PUT', url: '/api/model-prices', headers: json(), payload: value });
const getEval = async (query = ''): Promise<EvalResponse> => {
  const response = await app.inject({ url: `/api/eval${query}`, headers });
  expect(response.statusCode).toBe(200);
  return response.json() as EvalResponse;
};
const postReview = (taskId: string, payload: object, tool?: string) => app.inject({
  method: 'POST', url: `/api/tasks/${taskId}/review`, headers: json(tool ? { 'x-fleet-client-tool': tool } : {}), payload,
});

test('entered model prices override a CLI-reported zero or nonzero charge', async () => {
  for (const costUsd of [0, 9]) {
    const { run } = makeRun({ agent: 'opencode', model: 'free-m', costUsd });
    usage(run, 'free-m', { input: 1000000, cached: 500000, output: 100000 });
  }
  await putPrices({ ...prices, models: { ...prices.models, 'free-m': { input: .3, cachedInput: .0015, output: .6, billing: 'api', equivalentOf: 'm-a' } } });
  const row = (await getEval()).rows.find(row => row.model === 'free-m')!;
  expect(row.cost.usd).toBeCloseTo(.4215);
  expect(row.cost).toMatchObject({ basis: 'price', coverage: 2, totalRuns: 2 });
  const stored = store.listRuns();
  expect(stored.map(run => run.costUsd).sort()).toEqual([0, 9]);
});

test('unpriced usage never becomes free from a reported zero; incomplete usage keeps a labelled subtotal', async () => {
  const unknown = makeRun({ model: 'unpriced', costUsd: 0 }); usage(unknown.run, 'unpriced');
  const valid = makeRun({ model: 'm-a', costUsd: 0 }); usage(valid.run, 'm-a');
  const invalid = makeRun({ model: 'm-a', costUsd: 0 }); usage(invalid.run, 'm-a', { input: 100, cached: 1000 });
  await putPrices();
  const rows = (await getEval()).rows;
  expect(rows.find(row => row.model === 'unpriced')!.cost).toMatchObject({ usd: null, basis: 'none', coverage: 0 });
  const row = rows.find(row => row.model === 'm-a')!;
  expect(row.cost.usd).toBeCloseTo(.002);
  expect(row.cost).toMatchObject({ basis: 'price', coverage: 1, totalRuns: 2, perRunUsd: null });
  expect(row.warnings).toContain('Cost coverage is partial');
  expect(row.priceConfigured).toBe(true);
  await putPrices({ ...prices, rankWeights: { review: 0, success: 0, speed: 0, cost: 1 } });
  expect((await getEval()).rows.find(row => row.model === 'm-a')!.rankScore).toBeNull();
});

test('review POST validates run ownership, score, defects and verdict; CRUD works', async () => {
  const { task, run } = makeRun({ model: 'm-a' });
  const other = makeRun();
  expect((await postReview('t-missing', { verdict: 'pass' })).statusCode).toBe(404);
  expect((await postReview(task.id, { verdict: 'nope' })).statusCode).toBe(400);
  expect((await postReview(task.id, { verdict: 'pass', score: 11 })).statusCode).toBe(400);
  expect((await postReview(task.id, { verdict: 'pass', score: -1 })).statusCode).toBe(400);
  expect((await postReview(task.id, { verdict: 'pass', defects: 1.5 })).statusCode).toBe(400);
  expect((await postReview(task.id, { verdict: 'pass', defects: -1 })).statusCode).toBe(400);
  expect((await postReview(task.id, { verdict: 'pass', runId: other.run.id })).statusCode).toBe(400);
  const emptyTask = store.createTask({ planId: plan.id, agent: 'codex', title: 'E', branch: 'main', worktreePath: root, checkCmd: null });
  expect((await postReview(emptyTask.id, { verdict: 'pass' })).statusCode).toBe(400);
  const response = await postReview(task.id, { verdict: 'pass', score: 8, defects: 2, category: 'ui', note: 'ok' }, 'codex');
  expect(response.statusCode).toBe(200);
  const review = response.json();
  expect(review).toMatchObject({ taskId: task.id, runId: run.id, agent: 'codex', model: 'm-a', score: 8, defects: 2, verdict: 'pass', category: 'ui', reviewer: 'codex' });
  expect((await app.inject({ url: `/api/tasks/${task.id}/reviews`, headers })).json()).toEqual([review]);
  expect((await app.inject({ url: '/api/reviews?model=m-a', headers })).json()).toEqual([review]);
  expect((await app.inject({ url: '/api/reviews?model=other', headers })).json()).toEqual([]);
  expect((await app.inject({ method: 'DELETE', url: `/api/reviews/${review.id}`, headers })).json()).toEqual({ ok: true });
  expect((await app.inject({ method: 'DELETE', url: `/api/reviews/${review.id}`, headers })).statusCode).toBe(404);
});

test('regrade upserts per (runId, reviewer) and aggregation uses only the newest review per run', async () => {
  const { task, run } = makeRun({ model: 'm-a' });
  usage(run, 'm-a');
  await putPrices();
  const first = (await postReview(task.id, { verdict: 'partial', score: 4 }, 'codex')).json();
  const second = (await postReview(task.id, { verdict: 'pass', score: 9 }, 'codex')).json();
  expect(second.id).toBe(first.id);
  await postReview(task.id, { verdict: 'fail', score: 2 }, 'qodercli');
  expect((await app.inject({ url: `/api/tasks/${task.id}/reviews`, headers })).json()).toHaveLength(2);
  const row = (await getEval()).rows.find(r => r.model === 'm-a')!;
  expect(row.review.count).toBe(1);
  expect(row.review.scored).toBe(1);
  expect(row.review.avgScore).toBe(2); // newest review of the run wins, not an average of reviewers
  expect(row.review.fail).toBe(1);
  expect(row.tokens.input).toBe(1000); // reviews never multiply usage
});

test('bench scores validate web source/url/date and import is atomic', async () => {
  const base = { model: 'm-a', benchmark: 'SWE-bench Verified', score: 62.4, scale: '%', source: 'web', url: 'https://example.com', measuredAt: 1_700_000_000_000 };
  const post = (payload: object) => app.inject({ method: 'POST', url: '/api/bench-scores', headers: json(), payload });
  expect((await post({ ...base, url: null })).statusCode).toBe(400);
  expect((await post({ ...base, measuredAt: undefined })).statusCode).toBe(400);
  expect((await post({ ...base, url: 'javascript:alert(1)' })).statusCode).toBe(400);
  expect((await post({ ...base, url: 'ftp://example.com' })).statusCode).toBe(400);
  expect((await post({ ...base, score: 'high' })).statusCode).toBe(400);
  expect((await post({ ...base, source: 'local', url: null, measuredAt: undefined })).statusCode).toBe(200);
  const local = (await post({ model: 'm-a', benchmark: 'image-gen-slime', score: 7, source: 'local', taskId: 't-missing' })).statusCode;
  expect(local).toBe(400);
  const before = (await app.inject({ url: '/api/bench-scores?model=m-a', headers })).json();
  expect(before).toHaveLength(1);
  const importResponse = await app.inject({ method: 'POST', url: '/api/bench-scores/import', headers: json(), payload: [base, { ...base, url: 'not-a-url' }] });
  expect(importResponse.statusCode).toBe(400);
  expect((await app.inject({ url: '/api/bench-scores', headers })).json()).toHaveLength(1);
  expect((await app.inject({ method: 'POST', url: '/api/bench-scores/import', headers: json(), payload: { ...base } })).statusCode).toBe(400);
  const ok = await app.inject({ method: 'POST', url: '/api/bench-scores/import', headers: json(), payload: [base, { ...base, benchmark: 'LMArena', score: 1200, scale: 'elo' }] });
  expect(ok.statusCode).toBe(200);
  expect(ok.json()).toHaveLength(2);
  const all = (await app.inject({ url: '/api/bench-scores', headers })).json();
  expect(all).toHaveLength(3);
  expect((await app.inject({ method: 'DELETE', url: `/api/bench-scores/${all[0].id}`, headers })).json()).toEqual({ ok: true });
  expect((await app.inject({ method: 'DELETE', url: '/api/bench-scores/bs-missing', headers })).statusCode).toBe(404);
});

test('model prices persist atomically, reject invalid input and fail visibly on corruption', async () => {
  const defaults = (await app.inject({ url: '/api/model-prices', headers })).json();
  expect(defaults.currency).toBe('USD');
  expect(defaults.rankWeights).toEqual({ review: 0.5, success: 0.25, speed: 0.15, cost: 0.1 });
  expect((await putPrices()).statusCode).toBe(200);
  const file = path.join(root, 'model-prices.json');
  expect(JSON.parse(readFileSync(file, 'utf8'))).toEqual(prices);
  expect((await app.inject({ url: '/api/model-prices', headers })).json()).toEqual(prices);
  const invalid = await putPrices({ ...prices, models: { 'm-a': { input: -5, cachedInput: 0, output: 2 } } });
  expect(invalid.statusCode).toBe(400);
  expect(JSON.parse(readFileSync(file, 'utf8'))).toEqual(prices);
  expect((await putPrices({ ...prices, currency: 'EUR' })).statusCode).toBe(400);
  expect((await putPrices({ ...prices, rankWeights: { review: -1, success: 0, speed: 0, cost: 0 } })).statusCode).toBe(400);
  writeFileSync(file, '{broken json', 'utf8');
  expect((await app.inject({ url: '/api/model-prices', headers })).statusCode).toBe(500);
  expect(readFileSync(file, 'utf8')).toBe('{broken json'); // never overwritten by a failed read
});

test('aliases from different providers within one run retain separate identities', async () => {
  const { run } = makeRun({ model: 'm-a' });
  usage(run, 'm-a', { provider: 'p1', input: 100, output: 50 });
  usage(run, 'alias-name', { provider: 'p2', input: 200, output: 100 });
  await putPrices({ ...prices, models: { ...prices.models, 'm-a': { ...prices.models['m-a']!, aliases: ['alias-name'] } } });
  const response = await getEval();
  expect(response.rows).toHaveLength(2);
  expect(response.rows.map(row => row.provider).sort()).toEqual(['p1', 'p2']);
  expect(response.rows.reduce((sum, row) => sum + row.tokens.total!, 0)).toBe(450);
  expect(response.rows.every(row => row.speed.samples === 0)).toBe(true);
});

test('a selected-model review is not copied onto other models in the same run', async () => {
  const { task, run } = makeRun({ model: 'm-a' });
  usage(run, 'm-a'); usage(run, 'm-b');
  await postReview(task.id, { score: 8, defects: 2, verdict: 'partial' });
  const response = await getEval();
  expect(response.rows.find(row => row.model === 'm-a')!.review.count).toBe(1);
  expect(response.rows.find(row => row.model === 'm-b')!.review.count).toBe(0);
  expect(response.rows.reduce((sum, row) => sum + row.review.defects, 0)).toBe(2);
});

test('missing token counters never count as a speed sample', async () => {
  const { run } = makeRun();
  usage(run, 'm-a', { input: null, output: null, cached: null });
  const row = (await getEval()).rows[0];
  expect(row.speed).toEqual({ outTps: null, totalTps: null, samples: 0 });
});

test('a Qoder selected model with no reported identity remains provisional', async () => {
  const { run } = makeRun({ agent: 'qodercli', model: 'Qwen4-Max-Preview' });
  usage(run, 'Qwen4-Max-Preview');
  expect((await getEval()).rows[0].identityVerified).toBe(false);
  store.appendEvent(run.id, { kind: 'model', model: 'Qwen4-Max-Preview', source: 'reported' });
  expect((await getEval()).rows[0].identityVerified).toBe(true);
});

test('prices reject ambiguous aliases, equivalent cycles and disabled ranking weights', async () => {
  const ambiguous = { ...prices, models: {
    'm-a': { ...prices.models['m-a'], aliases: ['shared-alias'] },
    'm-b': { ...prices.models['m-b'], aliases: ['shared-alias'] },
  } };
  expect((await putPrices(ambiguous)).statusCode).toBe(400);
  expect((await putPrices({ ...prices, models: {
    'm-a': { ...prices.models['m-a'], equivalentOf: 'm-b' },
    'm-b': { ...prices.models['m-b'], equivalentOf: 'm-a' },
  } })).statusCode).toBe(400);
  expect((await putPrices({ ...prices, rankWeights: { review: 0, success: 0, speed: 0, cost: 0 } })).statusCode).toBe(400);
});

test('multi-model runs split tokens per model without double counting and give no speed samples', async () => {
  const { run } = makeRun({ inputTokens: 99_000, outputTokens: 99_000, costUsd: 9 });
  usage(run, 'm-a', { input: 1000, output: 500 });
  usage(run, 'm-b', { input: 2000, output: 800 });
  await putPrices();
  const response = await getEval();
  expect(response.rows).toHaveLength(2);
  const a = response.rows.find(r => r.model === 'm-a')!;
  const b = response.rows.find(r => r.model === 'm-b')!;
  expect(a.runs).toBe(1);
  expect(a.tokens).toEqual({ input: 1000, cached: 0, output: 500, total: 1500 });
  expect(b.tokens).toEqual({ input: 2000, cached: 0, output: 800, total: 2800 });
  expect(a.speed.samples).toBe(0);
  expect(a.speed.outTps).toBeNull();
  // run.costUsd is not attributable to a single model: price estimates are used instead
  expect(a.cost.basis).toBe('price');
  expect(a.cost.usd).toBeCloseTo((1000 * 1 + 500 * 2) / 1e6);
});

test('same model on different agents/providers stays separate; aliases merge into one row', async () => {
  const r1 = makeRun({ agent: 'codex', model: 'm-a' });
  const r2 = makeRun({ agent: 'opencode', model: 'm-a' });
  usage(r1.run, 'm-a', { provider: 'p1' });
  usage(r2.run, 'm-a', { provider: 'p2' });
  await putPrices();
  let response = await getEval();
  expect(response.rows).toHaveLength(2);
  expect(response.rows.map(r => r.id).sort()).toEqual([
    JSON.stringify(['codex', 'p1', 'm-a']), JSON.stringify(['opencode', 'p2', 'm-a']),
  ].sort());
  const r3 = makeRun({ agent: 'codex', model: 'alias-name' });
  usage(r3.run, 'alias-name', { provider: 'p1' });
  await putPrices({ ...prices, models: { ...prices.models, 'm-a': { ...prices.models['m-a']!, aliases: ['alias-name'] } } });
  response = await getEval();
  expect(response.rows).toHaveLength(2);
  const merged = response.rows.find(r => r.agent === 'codex')!;
  expect(merged.model).toBe('m-a');
  expect(merged.runs).toBe(2);
  expect(merged.tokens.input).toBe(2000);
});

test('speed uses only eligible single-model done runs and medians; failed runs still cost', async () => {
  const ok1 = makeRun({ model: 'm-a', durationMs: 10_000 });
  usage(ok1.run, 'm-a', { input: 1000, output: 500 }); // 50 out/s
  const ok2 = makeRun({ model: 'm-a', durationMs: 20_000 });
  usage(ok2.run, 'm-a', { input: 1000, output: 2000 }); // 100 out/s
  const fast = makeRun({ model: 'm-a', durationMs: 2_000 });
  usage(fast.run, 'm-a', { output: 900 }); // <5s: excluded
  const failed = makeRun({ model: 'm-a', status: 'failed', durationMs: 10_000 });
  usage(failed.run, 'm-a', { output: 700 });
  const checkFailed = makeRun({ model: 'm-a', checkPassed: false });
  usage(checkFailed.run, 'm-a', { output: 700 });
  await putPrices();
  const row = (await getEval()).rows.find(r => r.model === 'm-a')!;
  expect(row.speed.samples).toBe(2);
  expect(row.speed.outTps).toBe(75); // median of 50 and 100
  expect(row.speed.totalTps).toBe(150); // (1500/10s + 3000/20s) / 2
  expect(row.runs).toBe(5);
  expect(row.successRate).toBe(0.6); // ok1, ok2, fast succeed; failed and checkFailed do not
  expect(row.cost.coverage).toBe(5); // failed run spending is included
  expect(row.cost.usd).not.toBeNull();
});

test('quota/auth failures leave the success denominator; null tokens differ from zero', async () => {
  const ok = makeRun({ model: 'm-a' });
  usage(ok.run, 'm-a', { input: 0, output: 0 });
  const quota = makeRun({ model: 'm-a', status: 'failed', errorCategory: 'quota' });
  usage(quota.run, 'm-a', { input: 0, output: 0 });
  const noTokens = makeRun({ model: 'm-b' });
  usage(noTokens.run, 'm-b', { input: null, output: null, cached: null });
  await putPrices();
  const response = await getEval();
  const a = response.rows.find(r => r.model === 'm-a')!;
  expect(a.successRate).toBe(1);
  expect(a.tokens).toEqual({ input: 0, cached: 0, output: 0, total: 0 });
  expect(a.cost.usd).toBe(0);
  const b = response.rows.find(r => r.model === 'm-b')!;
  expect(b.tokens).toEqual({ input: null, cached: null, output: null, total: null });
  expect(b.cost.usd).toBeNull();
  expect(b.cost.coverage).toBe(0);
});

test('cost uses market rates before charges/credits, values free routes, and labels partial coverage', async () => {
  const reported = makeRun({ agent: 'codex', model: 'm-a', costUsd: 2 });
  usage(reported.run, 'm-a');
  const credited = makeRun({ agent: 'qodercli', model: 'm-b' });
  usage(credited.run, 'm-b', { credits: 10 });
  const free = makeRun({ agent: 'opencode', model: 'free-m' });
  usage(free.run, 'free-m', { input: 1000, cached: 0, output: 500 });
  const partial1 = makeRun({ agent: 'dsh', model: 'm-a' });
  usage(partial1.run, 'm-a');
  const partial2 = makeRun({ agent: 'dsh', model: 'm-a' });
  usage(partial2.run, 'm-a', { input: null, output: null }); // unknown tokens => unknown cost
  await putPrices();
  const response = await getEval();
  const byAgent = (agent: string, model: string) => response.rows.find(r => r.agent === agent && r.model === model)!;
  expect(byAgent('codex', 'm-a').cost).toMatchObject({ usd: .002, basis: 'price', coverage: 1, totalRuns: 1 });
  expect(byAgent('codex', 'm-a').cost.equivalentUsd).toBeCloseTo(0.002);
  expect(byAgent('qodercli', 'm-b').cost).toMatchObject({ usd: .002, basis: 'price' });
  const freeCost = byAgent('opencode', 'free-m').cost;
  expect(freeCost.usd).toBeCloseTo(.002);
  expect(freeCost.basis).toBe('price');
  expect(freeCost.equivalentUsd).toBeCloseTo((1000 * 1 + 500 * 2) / 1e6);
  const partial = byAgent('dsh', 'm-a').cost;
  expect(partial.usd).toBeCloseTo(.002);
  expect(partial.equivalentUsd).toBeNull();
  expect(partial.coverage).toBe(1);
  expect(partial.totalRuns).toBe(2);
  const unknown = makeRun({ agent: 'agy', model: 'no-price-model' });
  usage(unknown.run, 'no-price-model');
  const after = await getEval();
  expect(after.rows.find(r => r.model === 'no-price-model')!.cost).toMatchObject({ usd: null, basis: 'none', coverage: 0 });
});

test('ranking requires 3 finished runs, a scored review and verified identity; bench-only rows need all=1', async () => {
  for (let i = 0; i < 3; i++) {
    const { task, run } = makeRun({ agent: 'codex', model: 'm-a' });
    usage(run, 'm-a');
    if (i === 0) await postReview(task.id, { verdict: 'pass', score: 8 }, 'codex');
  }
  for (let i = 0; i < 3; i++) {
    const { task, run } = makeRun({ agent: 'opencode', model: 'm-b' });
    usage(run, 'm-b', { tokenSource: 'measured' }); // selected/measured model is not proof
    if (i === 0) await postReview(task.id, { verdict: 'pass', score: 9 }, 'codex');
  }
  const few = makeRun({ agent: 'agy', model: 'm-a' });
  usage(few.run, 'm-a');
  await postReview(few.task.id, { verdict: 'pass', score: 10 }, 'codex');
  await app.inject({ method: 'POST', url: '/api/bench-scores', headers: json(), payload: { model: 'bench-only', benchmark: 'LMArena', score: 1200, scale: 'elo', source: 'web', url: 'https://example.com', measuredAt: 1_700_000_000_000 } });
  await putPrices();
  const response = await getEval();
  expect(response.rows.some(r => r.model === 'bench-only')).toBe(false);
  const verified = response.rows.find(r => r.agent === 'codex' && r.model === 'm-a')!;
  expect(verified.identityVerified).toBe(true);
  expect(verified.provisional).toBe(false);
  expect(verified.rank).toBe(1);
  expect(verified.rankScore).not.toBeNull();
  const unverified = response.rows.find(r => r.agent === 'opencode')!;
  expect(unverified.identityVerified).toBe(false);
  expect(unverified.provisional).toBe(true);
  expect(unverified.rank).toBeNull();
  const fewRuns = response.rows.find(r => r.agent === 'agy')!;
  expect(fewRuns.provisional).toBe(true);
  expect(fewRuns.rank).toBeNull();
  const all = await getEval('?all=1');
  const benchOnly = all.rows.find(r => r.model === 'bench-only')!;
  expect(benchOnly.agent).toBeNull();
  expect(benchOnly.provider).toBeNull();
  expect(benchOnly.runs).toBe(0);
  expect(benchOnly.bench).toHaveLength(1);
  expect(benchOnly.rank).toBeNull();
});

test('qoder auto/qmodel placeholders are never identity-verified', async () => {
  for (const model of ['auto', 'qmodel_latest']) {
    const { run } = makeRun({ agent: 'qodercli', model });
    usage(run, model);
  }
  await putPrices();
  const response = await getEval();
  for (const row of response.rows) {
    expect(row.identityVerified).toBe(false);
    expect(row.provisional).toBe(true);
  }
});

test('category and days filters apply to rows and daily totals; detail returns reviews and daily', async () => {
  const recent = makeRun({ agent: 'codex', model: 'm-a' });
  usage(recent.run, 'm-a', { day: today() });
  await postReview(recent.task.id, { verdict: 'pass', score: 8, category: 'ui' }, 'codex');
  const old = makeRun({ agent: 'codex', model: 'm-a', endedAt: Date.now() - 40 * 86_400_000 });
  usage(old.run, 'm-a', { day: new Date(Date.now() - 40 * 86_400_000).toISOString().slice(0, 10) });
  await postReview(old.task.id, { verdict: 'fail', score: 3, category: 'code' }, 'codex');
  await putPrices();
  const response = await getEval('?days=30&category=ui');
  expect(response.categories).toEqual(['code', 'ui']);
  const row = response.rows.find(r => r.model === 'm-a')!;
  expect(row.runs).toBe(1);
  expect(row.tokens.input).toBe(1000);
  expect(row.review.count).toBe(1);
  expect((await getEval('?days=30')).rows.find(r => r.model === 'm-a')!.runs).toBe(1);
  expect((await getEval('?days=90')).rows.find(r => r.model === 'm-a')!.runs).toBe(2);
  const detailResponse = await app.inject({ url: '/api/eval/model?agent=codex&model=m-a&days=90', headers });
  expect(detailResponse.statusCode).toBe(200);
  const detail = detailResponse.json();
  expect(detail.row.runs).toBe(2);
  expect(detail.reviews).toHaveLength(2);
  expect(detail.daily).toHaveLength(2);
  expect(detail.daily[0].tokens.input).toBe(1000);
  expect(detail.daily[0].costUsd).toBeCloseTo((1000 * 1 + 500 * 2) / 1e6);
  expect((await app.inject({ url: '/api/eval/model?model=missing', headers })).statusCode).toBe(404);
  const benchDetail = await app.inject({ url: '/api/bench-scores', headers });
  expect(benchDetail.statusCode).toBe(200);
});

test('detail matches canonical model and bench-only identity with empty agent/provider', async () => {
  const { run } = makeRun({ agent: 'codex', model: 'alias-name' });
  usage(run, 'alias-name');
  await app.inject({ method: 'POST', url: '/api/bench-scores', headers: json(), payload: { model: 'bench-only', benchmark: 'LMArena', score: 1200, source: 'web', url: 'https://example.com', measuredAt: 1_700_000_000_000 } });
  await putPrices({ ...prices, models: { ...prices.models, 'm-a': { ...prices.models['m-a']!, aliases: ['alias-name'] } } });
  const detail = (await app.inject({ url: '/api/eval/model?agent=codex&model=alias-name', headers })).json();
  expect(detail.row.model).toBe('m-a');
  const benchOnly = (await app.inject({ url: '/api/eval/model?model=bench-only', headers })).json();
  expect(benchOnly.row.agent).toBeNull();
  expect(benchOnly.row.bench).toHaveLength(1);
  expect(benchOnly.daily).toEqual([]);
});

test('eval query validation bounds days and all', async () => {
  expect((await app.inject({ url: '/api/eval?days=0', headers })).statusCode).toBe(400);
  expect((await app.inject({ url: '/api/eval?days=366', headers })).statusCode).toBe(400);
  expect((await app.inject({ url: '/api/eval?days=abc', headers })).statusCode).toBe(400);
  expect((await app.inject({ url: '/api/eval?all=2', headers })).statusCode).toBe(400);
  expect((await app.inject({ url: '/api/eval?days=1&all=1', headers })).statusCode).toBe(200);
  expect((await app.inject({ url: '/api/eval', headers })).json().days).toBe(30);
  expect((await app.inject({ url: '/api/eval/model', headers })).statusCode).toBe(400);
});

test('agent-scoped aliases resolve codex:unknown without affecting dsh:unknown', async () => {
  const codexRun = makeRun({ agent: 'codex', model: 'unknown' });
  usage(codexRun.run, 'unknown', { input: 1000, cached: 0, output: 500 });
  const dshRun = makeRun({ agent: 'dsh', model: 'unknown' });
  usage(dshRun.run, 'unknown', { input: 1000, cached: 0, output: 500 });
  await putPrices({
    ...prices,
    models: {
      ...prices.models,
      'm-a': { ...prices.models['m-a']!, aliases: ['codex:unknown'] },
    },
  });
  const response = await getEval();
  const codexRow = response.rows.find(r => r.agent === 'codex')!;
  const dshRow = response.rows.find(r => r.agent === 'dsh')!;
  expect(codexRow.model).toBe('m-a');
  expect(codexRow.priceKey).toBe('m-a');
  expect(codexRow.cost).toMatchObject({ basis: 'price', coverage: 1 });
  expect(codexRow.cost.usd).toBeCloseTo(0.002);
  expect(dshRow.model).toBe('unknown');
  expect(dshRow.priceKey).toBe('unknown');
  expect(dshRow.cost).toMatchObject({ basis: 'none', usd: null });
});

test('userScore validates bounds, persists via PUT /api/model-prices, and appears on GET /api/eval rows', async () => {
  for (const valid of [0, 85.5, 100, null]) {
    const res = await putPrices({
      ...prices,
      models: { ...prices.models, 'm-a': { ...prices.models['m-a']!, userScore: valid } },
    });
    expect(res.statusCode).toBe(200);
  }
  for (const invalid of [-1, 100.1, '85']) {
    const res = await putPrices({
      ...prices,
      models: { ...prices.models, 'm-a': { ...prices.models['m-a']!, userScore: invalid } },
    });
    expect(res.statusCode).toBe(400);
  }
  expect(() => validateModelPrices({
    ...prices,
    models: { ...prices.models, 'm-a': { ...prices.models['m-a']!, userScore: Number.NaN } },
  })).toThrow(/userScore must be between 0 and 100 or null/);

  const saved = await putPrices({
    ...prices,
    models: { ...prices.models, 'm-a': { ...prices.models['m-a']!, userScore: 85.5 } },
  });
  expect(saved.statusCode).toBe(200);
  expect((await app.inject({ url: '/api/model-prices', headers })).json().models['m-a'].userScore).toBe(85.5);

  const r1 = makeRun({ agent: 'codex', model: 'm-a' });
  usage(r1.run, 'm-a');
  const r2 = makeRun({ agent: 'codex', model: 'm-b' });
  usage(r2.run, 'm-b');
  const evalRows = (await getEval()).rows;
  expect(evalRows.find(r => r.model === 'm-a')!.userScore).toBe(85.5);
  expect(evalRows.find(r => r.model === 'm-b')!.userScore).toBeNull();
});
