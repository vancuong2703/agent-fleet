import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { buildServer } from '../../server/api.js';
import { Store } from '../../server/store.js';
import { TaskService } from '../../server/service.js';
import { Bus } from '../../server/bus.js';
import { usageDay } from '../../server/usage-recorder.js';
import type { UsageReport } from '../../shared/usage-report.js';

let root: string;
let store: Store;
let app: ReturnType<typeof buildServer>;
let service: TaskService;
const headers = { 'x-fleet-token': 'test-only' };
beforeEach(() => {
  root = mkdtempSync(path.join(tmpdir(), 'fleet-usage-report-api-'));
  vi.stubEnv('FLEET_DATA_DIR', root);
  store = new Store(path.join(root, 'fleet.db'));
  const cfg = { bin: null, maxParallel: 1, extraArgs: [] };
  service = new TaskService({ store, bus: new Bus(), config: { port: 4500, agents: { codex: cfg, agy: cfg, qodercli: cfg, opencode: cfg, dsh: cfg }, maxParallelTotal: 0, timeouts: { totalMin: 1, idleMin: 1 } } });
  app = buildServer({ store, service, bus: new Bus(), token: 'test-only' });
});
afterEach(async () => {
  await app.close();
  await service.close();
  store.close();
  vi.unstubAllEnvs();
  rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
});

test('endpoint is registered under normal token/cookie auth and defaults to 7 days', async () => {
  expect((await app.inject({ url: '/api/usage-report' })).statusCode).toBe(401);
  expect((await app.inject({ url: '/api/usage-report?token=test-only' })).statusCode).toBe(401);
  const response = await app.inject({ url: '/api/usage-report', headers });
  expect(response.statusCode).toBe(200);
  const result = response.json<UsageReport>();
  expect(result.days).toBe(7);
  expect(result.daily).toHaveLength(7);
  expect(result.totals).toMatchObject({ runs: 0, cost: { marketUsd: null, totalEntries: 0 } });
  expect((await app.inject({ url: '/api/usage-report?days=1', headers: { cookie: 'fleet_token=test-only' } })).statusCode).toBe(200);
});

test.each(['0', '366', '-1', '1.5', 'NaN', 'Infinity', '', 'abc', '7&days=8', 'true', '%20'])('rejects invalid days=%s', async days => {
  const response = await app.inject({ url: `/api/usage-report?days=${days}`, headers });
  expect(response.statusCode).toBe(400);
  expect(response.json()).toMatchObject({ error: 'bad_request' });
});
test.each([1, 365])('accepts the days boundary %s', async days => {
  const response = await app.inject({ url: `/api/usage-report?days=${days}`, headers });
  expect(response.statusCode).toBe(200);
  expect(response.json().daily).toHaveLength(days);
});

test('loads local price overrides on each request and leaves reported cost unchanged', async () => {
  const plan = store.createPlan({ name: 'Usage API', repoPath: root, baseBranch: 'main' });
  const task = store.createTask({ planId: plan.id, agent: 'opencode', title: 'Usage', branch: 'main', worktreePath: root, checkCmd: null });
  const run = store.createRun({ taskId: task.id, agent: 'opencode', model: 'other-model', brief: '', note: null });
  store.updateRun(run.id, { costUsd: 0 });
  store.addModelUsage({ runId: run.id, taskId: task.id, agent: 'opencode', model: 'route/free', provider: 'pool', day: usageDay(Date.now()), inputTokens: 1_000_000, cachedInputTokens: 500_000, outputTokens: 100_000, reasoningTokens: 50_000, tokenSource: 'reported', credits: null, billable: false, creditSource: null });
  const setPrices = async (output: number) => {
    const response = await app.inject({ method: 'PUT', url: '/api/model-prices', headers, payload: {
      currency: 'USD', credits: {}, models: {
        api: { input: 2, cachedInput: 1, output },
        free: { input: 0, cachedInput: 0, output: 0, billing: 'free', equivalentOf: 'api', aliases: ['route/free'] },
      },
    } });
    expect(response.statusCode).toBe(200);
  };
  await setPrices(4);
  const first = await app.inject({ url: '/api/usage-report?days=1', headers });
  expect(first.statusCode).toBe(200);
  expect(first.json<UsageReport>().totals.cost).toEqual({ marketUsd: 1.9, pricedEntries: 1, totalEntries: 1 });
  expect(first.json<UsageReport>().totals.tokens.total).toBe(1_100_000);
  await setPrices(8);
  expect((await app.inject({ url: '/api/usage-report?days=1', headers })).json<UsageReport>().totals.cost.marketUsd).toBe(2.3);
  expect(store.getRun(run.id)?.costUsd).toBe(0);
});

test.each(['{broken', JSON.stringify({ currency: 'USD', models: { api: { input: -1, cachedInput: 0, output: 0 } }, credits: {} })])('malformed stored prices return an error instead of an empty report', async content => {
  writeFileSync(path.join(root, 'model-prices.json'), content);
  const response = await app.inject({ url: '/api/usage-report', headers });
  expect(response.statusCode).toBe(500);
  expect(response.json()).toMatchObject({ error: 'internal_error' });
});
