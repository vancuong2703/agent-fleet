import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import type { AgentId, BusMsg, FleetEvent } from '../../shared/types.js';
import type { QuotaWindow } from '../../shared/dashboard.js';
import { Store } from '../../server/store.js';
import { Bus } from '../../server/bus.js';
import { TaskService } from '../../server/service.js';
import { createUsageRecorder } from '../../server/usage-recorder.js';
import { updateModelPref } from '../../server/model-catalog.js';
import { runAttempt } from '../../server/runner.js';
import { getAdapter } from '../../server/adapters/index.js';
import { agyQuotaSnapshot, readCodexRollout } from '../../server/quota-sampler.js';
import { terminalStatus } from '../../server/terminal-status.js';
import type { FleetConfig } from '../../server/config.js';

vi.mock('../../server/runner.js', () => ({ runAttempt: vi.fn() }));
vi.mock('../../server/terminal-status.js', () => ({ terminalStatus: vi.fn() }));
vi.mock('../../server/quota-sampler.js', async () => ({
  ...await vi.importActual<typeof import('../../server/quota-sampler.js')>('../../server/quota-sampler.js'),
  agyQuotaSnapshot: vi.fn(), readCodexRollout: vi.fn(),
}));

let root: string;
let store: Store;
let service: TaskService | undefined;
const at = new Date(2026, 10, 9, 23, 59).getTime();

beforeEach(() => {
  root = mkdtempSync(path.join(tmpdir(), 'fleet-recorder-'));
  vi.stubEnv('FLEET_DATA_DIR', root);
  vi.resetAllMocks();
  store = new Store(path.join(root, 'fleet.db'));
  vi.mocked(readCodexRollout).mockReturnValue(null);
  vi.mocked(agyQuotaSnapshot).mockResolvedValue([]);
  vi.mocked(terminalStatus).mockResolvedValue({ command: 'status', kind: 'status', ok: true, exitCode: 0, stdout: '', stderr: '' });
});
afterEach(async () => {
  await service?.close(); service = undefined;
  store.close();
  vi.restoreAllMocks(); vi.unstubAllEnvs();
  rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
});

function seed(agent: AgentId = 'qodercli') {
  const plan = store.createPlan({ name: 'Usage', repoPath: root, baseBranch: 'main' });
  const task = store.createTask({ planId: plan.id, agent, title: 'Usage', branch: 'main', worktreePath: root, checkCmd: null });
  const run = store.createRun({ taskId: task.id, agent, brief: 'small brief', note: null });
  return { task, run };
}
function recorder() {
  const { run } = seed();
  const onRow = vi.fn();
  return { ...createUsageRecorder(store, { runId: run.id, taskId: run.taskId, agent: run.agent }, onRow), run, onRow };
}

test('recorder sums delta events per model and ignores cumulative', () => {
  const r = recorder();
  r.record({ kind: 'usage', model: 'a', inputTokens: 10, outputTokens: 3, cachedInputTokens: 2, reasoningTokens: 1, credits: 0.2, billable: true }, at);
  r.record({ kind: 'usage', model: 'a', inputTokens: 5, credits: 0.1 }, at + 120_000);
  r.record({ kind: 'usage', model: 'b', outputTokens: 7 }, at);
  r.record({ kind: 'usage', inputTokens: 2 }, at);
  r.record({ kind: 'usage', model: 'a', inputTokens: 500, usageScope: 'cumulative' }, at);
  r.record({ kind: 'message', text: 'hello' }, at);
  expect(store.listModelUsage({ runId: r.run.id })).toMatchObject([
    { model: 'a', day: '2026-11-09', inputTokens: 15, outputTokens: 3, cachedInputTokens: 2, reasoningTokens: 1, credits: expect.closeTo(0.3), creditSource: 'reported' },
    { model: 'b', inputTokens: null, outputTokens: 7 },
    { model: 'unknown', inputTokens: 2, outputTokens: null },
  ]);
  expect(r.onRow).toHaveBeenCalledTimes(4);
});

test.each([true, false])('reported tokens replace measured for same run+model (measured first: %s)', measuredFirst => {
  const r = recorder();
  const measured: FleetEvent = { kind: 'usage', model: 'a', inputTokens: 50, outputTokens: 20, cachedInputTokens: 4, tokenSource: 'measured', attributionOnly: true };
  const reported: FleetEvent = { kind: 'usage', model: 'a', inputTokens: 100, outputTokens: 30, tokenSource: 'reported' };
  for (const event of measuredFirst ? [measured, reported] : [reported, measured]) r.record(event, at);
  r.record({ ...measured, credits: 0.5 }, at);
  r.record({ ...reported, inputTokens: 10, outputTokens: 5 }, at);
  expect(store.listModelUsage({ runId: r.run.id })[0]).toMatchObject({ inputTokens: 110, outputTokens: 35, cachedInputTokens: null, tokenSource: 'reported', credits: 0.5 });
});

test('zero reports and credit-only reports do not suppress measured tokens or repeated meter increments', () => {
  const r = recorder();
  r.record({ kind: 'usage', model: 'a', inputTokens: 0, outputTokens: 0 }, at);
  r.record({ kind: 'usage', model: 'a', credits: 0.2 }, at);
  const measured: FleetEvent = { kind: 'usage', model: 'a', outputTokens: 4, usageId: 'same:measured', tokenSource: 'measured' };
  r.record(measured, at); r.record(measured, at);
  expect(store.listModelUsage({})[0]).toMatchObject({ inputTokens: null, outputTokens: 8, tokenSource: 'measured', credits: 0.2 });
});

test('reported usage ids are deduplicated without dropping distinct models', () => {
  const r = recorder();
  const event: FleetEvent = { kind: 'usage', model: 'a', inputTokens: 8, credits: 0.2, usageId: 'one' };
  r.record(event, at); r.record(event, at); r.record({ ...event, model: 'b' }, at);
  expect(store.listModelUsage({}).map(row => row.inputTokens)).toEqual([8, 8]);
});

test('finalize converts qoder credits only when rate available and is idempotent', () => {
  const r = recorder();
  updateModelPref('qodercli', 'a', { rates: { credit: 2 } });
  for (const model of ['a', 'b', 'c']) r.record({ kind: 'usage', model, inputTokens: 100_000, outputTokens: 50_000, tokenSource: 'measured', ...(model === 'c' ? { credits: 0 } : {}) }, at);
  r.finalize(); r.finalize();
  expect(store.listModelUsage({})).toMatchObject([
    { model: 'a', credits: 0.3, creditSource: 'converted' },
    { model: 'b', credits: null, creditSource: null },
    { model: 'c', credits: 0, creditSource: 'reported' },
  ]);
});

test('store replacement clears missing token fields and preserves first day and credits', () => {
  const r = recorder();
  r.record({ kind: 'usage', model: 'a', inputTokens: 4, cachedInputTokens: 2, credits: 0.4, tokenSource: 'measured' }, at);
  const row = store.replaceModelUsageTokens(r.run.id, 'a', { inputTokens: null, outputTokens: 10, cachedInputTokens: null, reasoningTokens: null, tokenSource: 'reported' });
  expect(row).toMatchObject({ day: '2026-11-09', inputTokens: null, cachedInputTokens: null, outputTokens: 10, credits: 0.4, tokenSource: 'reported' });
});

async function execute(agent: AgentId, status: 'done' | 'failed' | 'interrupted' | 'timeout' = 'done') {
  const seeded = seed(agent);
  const messages: BusMsg[] = [];
  const bus = new Bus(); bus.on(message => messages.push(message));
  const cfg = { bin: 'stub-cli', maxParallel: 4, extraArgs: [] };
  const config: FleetConfig = { port: 4500, agents: { codex: cfg, agy: cfg, qodercli: cfg, opencode: cfg }, maxParallelTotal: 4, timeouts: { totalMin: 1, idleMin: 1 } };
  vi.mocked(runAttempt).mockImplementation(async options => {
    options.onSpawn(123);
    options.onEvent({ kind: 'session', id: 'session-fixture' });
    options.onEvent({ kind: 'usage', model: agent === 'agy' ? 'gemini-flash' : 'a', inputTokens: 100, outputTokens: 50 });
    return { status, sessionId: 'session-fixture', exitCode: 0, finalMessage: 'OK', errorCategory: null, inputTokens: 100, outputTokens: 50, costUsd: null, checkPassed: null };
  });
  service = new TaskService({ store, bus, config });
  service.recover();
  await vi.waitFor(() => expect(store.getRun(seeded.run.id)?.status).toBe(status));
  return { ...seeded, messages };
}

test.each(['interrupted', 'timeout'] as const)('%s run writes usage rows but no quota samples', async status => {
  const { run } = await execute('codex', status);
  expect(store.listModelUsage({ runId: run.id })[0]).toMatchObject({ inputTokens: 100 });
  expect(store.listQuotaSamples({ agent: 'codex', sinceMs: 0 })).toEqual([]);
  expect(readCodexRollout).not.toHaveBeenCalled();
});

test('recovered and taken_over runs retain recorded usage without quota samples', async () => {
  const r = recorder();
  r.record({ kind: 'usage', model: 'a', inputTokens: 100 }, at);
  store.updateRun(r.run.id, { status: 'running', startedAt: at });
  store.updateTask(r.run.taskId, { status: 'running' });
  const cfg = { bin: 'stub-cli', maxParallel: 1, extraArgs: [] };
  service = new TaskService({ store, bus: new Bus(), config: { port: 4500, agents: { codex: cfg, agy: cfg, qodercli: cfg, opencode: cfg }, maxParallelTotal: 1, timeouts: { totalMin: 1, idleMin: 1 } } });
  await service.takeOver(r.run.taskId);
  expect(store.getRun(r.run.id)?.status).toBe('taken_over');
  service.recover();
  expect(store.listModelUsage({})[0]?.inputTokens).toBe(100);
  expect(store.listQuotaSamples({ agent: 'qodercli', sinceMs: 0 })).toEqual([]);
});

test.each(['done', 'failed'] as const)('codex %s run end reads rollout and stores samples', async status => {
  const actual = await vi.importActual<typeof import('../../server/quota-sampler.js')>('../../server/quota-sampler.js');
  writeFileSync(path.join(root, 'rollout-sample-session-fixture.jsonl'), readFileSync(new URL('../../server/adapters/__fixtures__/codex/rollout-sample.jsonl', import.meta.url)));
  vi.mocked(readCodexRollout).mockImplementation(id => actual.readCodexRollout(id, root));
  const { run } = await execute('codex', status);
  expect(readCodexRollout).toHaveBeenCalledWith('session-fixture');
  expect(store.listQuotaSamples({ agent: 'codex', sinceMs: 0 })).toMatchObject([
    { runId: run.id, model: 'a', window: '5h', tokens: 150, deltaPct: 7 },
    { runId: run.id, window: 'week', deltaPct: 2.5 },
  ]);
  expect(terminalStatus).not.toHaveBeenCalled();
});

test('codex missing rollout falls back to codex PTY status without calling AGY snapshot', async () => {
  vi.mocked(terminalStatus).mockResolvedValueOnce({ command: 'status', kind: 'status', ok: true, exitCode: 0, stdout: '5h limit: 60% left\nWeekly limit: 40% left', stderr: '' });
  await execute('codex');
  expect(terminalStatus).toHaveBeenCalledWith('codex', 'stub-cli', root);
  expect(agyQuotaSnapshot).not.toHaveBeenCalled();
  // A lone end snapshot has no before value: it must not fabricate a delta.
  expect(store.listQuotaSamples({ agent: 'codex', sinceMs: 0 })).toEqual([]);
});

test('codex fallback uses a recent previous PTY snapshot as its baseline', async () => {
  vi.mocked(terminalStatus)
    .mockResolvedValueOnce({ command: 'status', kind: 'status', ok: true, exitCode: 0, stdout: '5h limit: 60% left', stderr: '' })
    .mockResolvedValueOnce({ command: 'status', kind: 'status', ok: true, exitCode: 0, stdout: '5h limit: 57% left', stderr: '' });
  await execute('codex');
  const second = seed('codex');
  service!.recover();
  await vi.waitFor(() => expect(store.getRun(second.run.id)?.status).toBe('done'));
  expect(store.listQuotaSamples({ agent: 'codex', sinceMs: 0 })).toMatchObject([{ runId: second.run.id, window: '5h', deltaPct: 3 }]);
});

test('AGY snapshots at spawn and end and samples only the model quota group', async () => {
  const windows = (remainingPct: number): QuotaWindow[] => ['GEMINI MODELS', 'CLAUDE AND GPT MODELS'].map(group => ({ group, window: '5h', remainingPct, unit: 'percent' }));
  vi.mocked(agyQuotaSnapshot).mockResolvedValueOnce(windows(80)).mockResolvedValueOnce(windows(77));
  await execute('agy');
  expect(agyQuotaSnapshot).toHaveBeenCalledTimes(2);
  expect(store.listQuotaSamples({ agent: 'agy', sinceMs: 0 })).toMatchObject([{ model: 'gemini-flash', group: 'GEMINI MODELS', deltaPct: 3, tokens: 150 }]);
});

test('AGY PTY failure warns and skips samples without failing the run', async () => {
  const warning = vi.spyOn(console, 'warn').mockImplementation(() => {});
  vi.mocked(agyQuotaSnapshot).mockRejectedValue(new Error('unavailable'));
  const { run } = await execute('agy');
  expect(store.getRun(run.id)?.status).toBe('done');
  expect(store.listQuotaSamples({ agent: 'agy', sinceMs: 0 })).toEqual([]);
  expect(warning).toHaveBeenCalled();
});

test('quota delta is divided by tokens of overlapping runs of the same agent', async () => {
  const other = seed('agy');
  store.updateRun(other.run.id, { status: 'done', startedAt: Date.now() - 1_000, endedAt: Date.now() + 60_000 });
  createUsageRecorder(store, { runId: other.run.id, taskId: other.task.id, agent: 'agy' }, () => {})
    .record({ kind: 'usage', model: 'gemini-flash', inputTokens: 450 }, at);
  vi.mocked(agyQuotaSnapshot)
    .mockResolvedValueOnce([{ group: 'GEMINI MODELS', window: '5h', remainingPct: 80, unit: 'percent' }])
    .mockResolvedValueOnce([{ group: 'GEMINI MODELS', window: '5h', remainingPct: 76, unit: 'percent' }]);
  const { run } = await execute('agy');
  expect(store.listQuotaSamples({ agent: 'agy', sinceMs: 0 })).toMatchObject([{ runId: run.id, tokens: 150, deltaPct: 1 }]);
});

test('recovery preserves orphan usage rows and never creates quota samples', async () => {
  const { run } = await execute('codex', 'interrupted');
  store.updateRun(run.id, { status: 'running' });
  store.updateTask(run.taskId, { status: 'running' });
  await service!.close();
  // A new server has no in-memory active attempts, as after a restart.
  const cfg = { bin: 'stub-cli', maxParallel: 1, extraArgs: [] };
  service = new TaskService({ store, bus: new Bus(), config: { port: 4500, agents: { codex: cfg, agy: cfg, qodercli: cfg, opencode: cfg }, maxParallelTotal: 1, timeouts: { totalMin: 1, idleMin: 1 } } });
  store.updateRun(run.id, { pid: null });
  service.recover();
  expect(store.getRun(run.id)?.status).toBe('interrupted');
  expect(store.listModelUsage({ runId: run.id })[0]?.inputTokens).toBe(100);
  expect(store.listQuotaSamples({ agent: 'codex', sinceMs: 0 })).toEqual([]);
});

test('modelUsage bus message emitted on row change', async () => {
  const { run, task, messages } = await execute('qodercli');
  expect(messages).toContainEqual({ type: 'modelUsage', taskId: task.id, row: expect.objectContaining({ runId: run.id, model: 'a', inputTokens: 100 }) });
});

test.each(['qodercli', 'opencode'] as const)('runner meters raw stdout only for %s and preserves run totals', async agent => {
  const actual = await vi.importActual<typeof import('../../server/runner.js')>('../../server/runner.js');
  const events: FleetEvent[] = [];
  const line = JSON.stringify({ type: 'assistant', message: { id: 'one', model: 'a', content: [{ type: 'text', text: 'hello world' }] } });
  const outcome = await actual.runAttempt({
    adapter: { ...getAdapter('qodercli'), id: agent, headless: () => ({ cmd: process.execPath, args: ['-e', `console.log(${JSON.stringify(line)}); console.error(${JSON.stringify(line)})`] }) },
    bin: process.execPath, extraArgs: [], brief: 'tiny brief', briefFile: path.join(root, 'brief.md'), cwd: root,
    checkCmd: null, timeouts: { totalMs: 10_000, idleMs: 5_000 }, signal: new AbortController().signal,
    onSpawn: () => {}, onEvent: event => events.push(event),
  });
  expect(outcome).toMatchObject({ status: 'done', inputTokens: null, outputTokens: null });
  const measured = events.filter(event => event.kind === 'usage' && event.tokenSource === 'measured');
  expect(measured).toHaveLength(agent === 'qodercli' ? 1 : 0);
  if (agent === 'qodercli') expect(measured[0]).toMatchObject({ model: 'a', attributionOnly: true, outputTokens: expect.any(Number) });
});

test('runner keeps Qoder result totals out of model rows after reported tokens replace measurements', async () => {
  const actual = await vi.importActual<typeof import('../../server/runner.js')>('../../server/runner.js');
  const r = recorder();
  const lines = [
    { type: 'assistant', message: { id: 'one', model: 'a', content: [{ type: 'text', text: 'hello world' }] } },
    { type: 'assistant', message: { id: 'two', model: 'a', usage: { input_tokens: 70, output_tokens: 30, credits: 0.2 }, content: [{ type: 'text', text: 'a reported reply' }] } },
    { type: 'result', usage: { input_tokens: 1000, output_tokens: 300 }, total_credits: 0.2, result: 'OK' },
  ];
  const outcome = await actual.runAttempt({
    adapter: { ...getAdapter('qodercli'), headless: () => ({ cmd: process.execPath, args: ['-e', `for (const line of ${JSON.stringify(lines)}) console.log(JSON.stringify(line))`] }) },
    bin: process.execPath, extraArgs: [], brief: 'tiny brief', briefFile: path.join(root, 'brief.md'), cwd: root,
    checkCmd: null, timeouts: { totalMs: 10_000, idleMs: 5_000 }, signal: new AbortController().signal,
    onSpawn: () => {}, onEvent: event => r.record(event, at),
  });
  expect(outcome).toMatchObject({ status: 'done', inputTokens: 1000, outputTokens: 300 });
  expect(store.listModelUsage({})).toMatchObject([{ model: 'a', inputTokens: 70, outputTokens: 30, tokenSource: 'reported', credits: 0.2 }]);
});

test('runner attributes Codex usage to the configured or selected model flag', async () => {
  const actual = await vi.importActual<typeof import('../../server/runner.js')>('../../server/runner.js');
  const events: FleetEvent[] = [];
  const line = JSON.stringify({ type: 'turn.completed', usage: { input_tokens: 40, output_tokens: 5 } });
  const outcome = await actual.runAttempt({
    adapter: { ...getAdapter('codex'), headless: () => ({ cmd: process.execPath, args: ['-e', `console.log(${JSON.stringify(line)})`] }) },
    bin: process.execPath, extraArgs: ['--model', 'chosen'], brief: 'tiny brief', briefFile: path.join(root, 'brief.md'), cwd: root,
    checkCmd: null, timeouts: { totalMs: 10_000, idleMs: 5_000 }, signal: new AbortController().signal,
    onSpawn: () => {}, onEvent: event => events.push(event),
  });
  expect(outcome).toMatchObject({ status: 'done', inputTokens: 40, outputTokens: 5 });
  expect(events).toContainEqual(expect.objectContaining({ kind: 'usage', model: 'chosen', inputTokens: 40 }));
});
