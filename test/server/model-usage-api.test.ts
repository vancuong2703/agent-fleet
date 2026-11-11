import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { buildServer } from '../../server/api.js';
import { Store } from '../../server/store.js';
import { TaskService } from '../../server/service.js';
import { Bus } from '../../server/bus.js';
import { listAgentModels } from '../../server/model-list.js';
import type { AgentId } from '../../shared/types.js';

vi.mock('../../server/model-list.js', () => ({ listAgentModels: vi.fn(), codexDefaultModel: vi.fn(async () => null) }));
let root: string;
let store: Store;
let app: ReturnType<typeof buildServer>;
let service: TaskService;
const headers = { 'x-fleet-token': 'test-only' };
beforeEach(() => {
  root = mkdtempSync(path.join(tmpdir(), 'fleet-usage-api-'));
  vi.stubEnv('FLEET_DATA_DIR', root);
  store = new Store(path.join(root, 'fleet.db'));
  const cfg = { bin: null, maxParallel: 1, extraArgs: [] };
  service = new TaskService({ store, bus: new Bus(), config: { port: 4500, agents: { codex: cfg, agy: cfg, qodercli: cfg, opencode: cfg, dsh: cfg }, maxParallelTotal: 0, timeouts: { totalMin: 1, idleMin: 1 } } });
  app = buildServer({ store, service, bus: new Bus(), token: 'test-only' });
  vi.mocked(listAgentModels).mockResolvedValue({ ids: [{ id: 'a', label: 'A' }, { id: 'b', label: 'B' }, { id: 'missing', label: 'Missing' }], verified: true, fetchedAt: Date.now() });
});
afterEach(async () => {
  await app.close(); await service.close(); store.close();
  vi.unstubAllEnvs();
  rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
});
function row(agent: AgentId, model: string, day: string, tokens: number | null, taskId?: string) {
  if (!taskId) {
    const plan = store.createPlan({ name: 'API', repoPath: root, baseBranch: 'main' });
    taskId = store.createTask({ planId: plan.id, agent, title: 'API', branch: 'main', worktreePath: root, checkCmd: null }).id;
  }
  const run = store.createRun({ taskId, agent, brief: '', note: null });
  return store.addModelUsage({ runId: run.id, taskId, agent, model, provider: null, day, inputTokens: tokens, outputTokens: tokens === null ? null : tokens / 2, cachedInputTokens: 900, reasoningTokens: 800, tokenSource: 'measured', credits: 0.3, billable: true, creditSource: 'reported' });
}
const day = (daysAgo: number) => {
  const date = new Date(Date.now() - daysAgo * 86_400_000);
  return `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, '0')}-${String(date.getDate()).padStart(2, '0')}`;
};
test('GET /api/tasks/:id/model-usage returns rows from all task runs only', async () => {
  const first = row('qodercli', 'a', day(0), 10);
  const second = row('qodercli', 'b', day(0), 20, first.taskId);
  row('qodercli', 'a', day(0), 30);
  const response = await app.inject({ url: `/api/tasks/${first.taskId}/model-usage`, headers });
  expect(response.statusCode).toBe(200);
  expect(response.json()).toEqual([first, second]);
  expect((await app.inject({ url: '/api/tasks/missing/model-usage', headers })).statusCode).toBe(404);
  expect((await app.inject({ url: `/api/tasks/${first.taskId}/model-usage` })).statusCode).toBe(401);
});
test('GET /api/model-usage returns batched per-task totals and validates task ids', async () => {
  const first = row('qodercli', 'a', day(0), 10);
  row('qodercli', 'b', day(0), 20, first.taskId);
  const other = row('qodercli', 'a', day(0), 30);
  const response = await app.inject({ url: `/api/model-usage?taskIds=${first.taskId},${other.taskId}`, headers });
  expect(response.statusCode).toBe(200);
  expect(response.json()).toEqual([
    { taskId: first.taskId, totalTokens: 15 + 30, measured: true, model: 'b' },
    { taskId: other.taskId, totalTokens: 45, measured: true, model: 'a' },
  ]);
  expect((await app.inject({ url: '/api/model-usage?taskIds=', headers })).statusCode).toBe(400);
  expect((await app.inject({ url: '/api/model-usage?taskIds=missing', headers })).statusCode).toBe(404);
});

test('GET models fills calibrated and tokens7d without counting cached/reasoning twice', async () => {
  row('qodercli', 'a', day(0), 100);
  row('qodercli', 'a', day(6), 200);
  row('qodercli', 'a', day(8), 300);
  row('qodercli', 'b', day(0), null);
  row('opencode', 'a', day(0), 10_000);
  const response = await app.inject({ url: '/api/agents/qodercli/models', headers });
  expect(response.statusCode).toBe(200);
  expect(response.json().models).toMatchObject([
    { id: 'a', tokens7d: 450, calibrated: [{ unit: 'credit', per1M: expect.closeTo(1000), samples: 3, enough: true }] },
    { id: 'b', tokens7d: null }, { id: 'missing', tokens7d: null },
  ]);
});
