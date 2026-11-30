import { execFile } from 'node:child_process';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { applyModelArg, isValidModelId } from '../../server/adapters/metadata.js';
import { listAgentModels } from '../../server/model-list.js';
import { readModelPrefs, updateModelPref } from '../../server/model-catalog.js';
import { buildServer } from '../../server/api.js';
import { Bus } from '../../server/bus.js';
import { getAdapter } from '../../server/adapters/index.js';
import type { FleetConfig } from '../../server/config.js';
import { TaskService } from '../../server/service.js';
import { Store } from '../../server/store.js';
import * as worktree from '../../server/worktree.js';
import type { DashboardAgent } from '../../shared/dashboard.js';

// These model-selection tests execute fake adapters, without real quota I/O.
vi.mock('../../server/quota-sampler.js', async () => ({
  ...await vi.importActual<typeof import('../../server/quota-sampler.js')>('../../server/quota-sampler.js'),
  readCodexRollout: () => null, agyQuotaSnapshot: async () => [],
}));
vi.mock('../../server/terminal-status.js', () => ({
  terminalStatus: async () => ({ command: 'stub quota', kind: 'status', ok: false, exitCode: null, stdout: '', stderr: '' }),
}));

vi.mock('node:child_process', async () => ({
  ...await vi.importActual<typeof import('node:child_process')>('node:child_process'), execFile: vi.fn(),
}));

let root: string;
beforeEach(async () => {
  root = await mkdtemp(path.join(os.tmpdir(), 'fleet-model-select-'));
  vi.stubEnv('FLEET_DATA_DIR', root);
  vi.stubEnv('CODEX_HOME', root);
  vi.stubEnv('DSH_HOME', root);
  vi.mocked(execFile).mockReset();
  cliOutput('', new Error('Stubbed CLI unavailable'));
});
afterEach(async () => {
  vi.restoreAllMocks();
  vi.unstubAllEnvs();
  await rm(root, { recursive: true, force: true });
});

function cliOutput(stdout: string, error: Error | null = null) {
  vi.mocked(execFile).mockImplementation(((...args: unknown[]) => {
    (args.at(-1) as Function)(error, stdout, '');
    return {};
  }) as typeof execFile);
}

test('applyModelArg replaces all flag forms', () => {
  const args = ['--model', 'a', '-m', 'b', '--model=c', '-c', 'model="d"', '--config', "model='e'", '-c', 'other=true', '--x'];
  expect(applyModelArg(args, 'z')).toEqual(['-c', 'other=true', '--x', '--model', 'z']);
  expect(args[0]).toBe('--model');
});
test('applyModelArg null keeps args', () => {
  const args = ['--model=a', '--x'];
  expect(applyModelArg(args, null)).toBe(args);
});

test('thinking survives create/retry/continue, resets with a different model, and reaches the CLI', async () => {
  const h = await harness();
  cliOutput('provider/sample\nprovider/sample#high\nprovider/sample#low\nprovider/second\nprovider/second#low');
  try {
    const response = await h.post('/api/tasks', { ...h.input, model: 'provider/sample', reasoningEffort: 'high' });
    expect(response.statusCode).toBe(200);
    const id = response.json().id;
    const prepare = () => {
      h.store.updateTask(id, { status: 'done', worktreePath: root });
      h.store.updateRun(h.store.latestRun(id)!.id, { status: 'done' });
    };
    expect(h.store.getRun(h.store.latestRun(id)!.id)?.reasoningEffort).toBe('high');
    prepare();
    const retry = await h.post(`/api/tasks/${id}/retry`, { note: 'retry' });
    expect(retry.json()).toMatchObject({ model: 'provider/sample', reasoningEffort: 'high' });
    prepare();
    const continued = await h.post(`/api/tasks/${id}/continue`, { note: 'continue' });
    expect(continued.json()).toMatchObject({ reasoningEffort: 'high' });
    prepare();
    expect((await h.post(`/api/tasks/${id}/retry`, { note: '', model: 'provider/second', reasoningEffort: 'high' })).statusCode).toBe(400);
    const changed = await h.post(`/api/tasks/${id}/retry`, { note: '', model: 'provider/second' });
    expect(changed.json()).toMatchObject({ model: 'provider/second', reasoningEffort: null });
    prepare();
    await h.post(`/api/tasks/${id}/retry`, { note: '', model: 'provider/sample', reasoningEffort: 'high' });
    h.config.maxParallelTotal = 1;
    h.service.recover();
    await vi.waitFor(() => expect(h.store.latestRun(id)?.status).toBe('done'));
    expect(h.headless.mock.calls.at(-1)![0].extraArgs).toEqual(['--model', 'provider/sample#high']);
    prepare();
    const cleared = await h.post(`/api/tasks/${id}/retry`, { note: '', reasoningEffort: null });
    expect(cleared.json().reasoningEffort).toBeNull();
  } finally { await h.close(); }
});

test.each(['qodercli', 'dsh'] as const)('%s reasoning API validates exact model capabilities and preserves off on retry', async agent => {
  const h = await harness(agent);
  const model = agent === 'qodercli' ? 'Qwen4-Max-Preview' : 'provider/model';
  cliOutput(agent === 'qodercli' ? model : JSON.stringify({ items: [{ id: model, reasoningLevels: ['off', 'low', 'high', 'max'], reasoningDefault: 'high' }] }));
  try {
    const options = await h.app.inject({ url: `/api/agents/${agent}/reasoning?model=${encodeURIComponent(model)}`, headers: h.headers });
    expect(options.statusCode).toBe(200);
    expect(options.json()).toMatchObject({ levels: agent === 'qodercli' ? ['off', 'low', 'high', 'xhigh'] : ['off', 'low', 'high', 'max'], current: agent === 'dsh' ? 'high' : null });
    expect((await h.post('/api/tasks', { ...h.input, model, reasoningEffort: 'medium' })).statusCode).toBe(400);
    const created = await h.post('/api/tasks', { ...h.input, model, reasoningEffort: 'off' });
    expect(created.statusCode).toBe(200);
    const id = created.json().id;
    h.store.updateTask(id, { status: 'done', worktreePath: root });
    h.store.updateRun(h.store.latestRun(id)!.id, { status: 'done' });
    const retry = await h.post(`/api/tasks/${id}/retry`, { note: 'retain thinking' });
    expect(retry.statusCode).toBe(200);
    expect(retry.json()).toMatchObject({ model, reasoningEffort: 'off' });
  } finally { await h.close(); }
});

test('DSH reasoning API accepts blank model and resolves default catalog model', async () => {
  const h = await harness('dsh');
  cliOutput(JSON.stringify({ items: [{ id: 'provider/default-dsh', reasoningLevels: ['low', 'high'], reasoningDefault: 'low' }] }));
  try {
    const blank = await h.app.inject({ url: '/api/agents/dsh/reasoning?model=', headers: h.headers });
    expect(blank.statusCode).toBe(200);
    expect(blank.json()).toMatchObject({ levels: ['low', 'high'], current: 'low' });

    const models = await h.app.inject({ url: '/api/agents/dsh/models', headers: h.headers });
    expect(models.statusCode).toBe(200);
    expect(models.json().defaultModel).toBe('provider/default-dsh');
  } finally { await h.close(); }
});

test.each(['low', 'high', 'xhigh'])('Qoder %s reaches the headless adapter without fixed-budget mode', async reasoningEffort => {
  const h = await harness('qodercli', ['--thinking', 'enabled', '--thinking-budget', '8000']);
  cliOutput('Qwen4-Max-Preview');
  try {
    const response = await h.post('/api/tasks', { ...h.input, model: 'Qwen4-Max-Preview', reasoningEffort });
    expect(response.statusCode).toBe(200);
    const id = response.json().id;
    h.store.updateTask(id, { worktreePath: root });
    h.config.agents.qodercli.bin = process.execPath;
    h.config.maxParallelTotal = 1;
    h.service.recover();
    await vi.waitFor(() => expect(h.headless).toHaveBeenCalled());
    expect(h.headless.mock.calls[0]![0].extraArgs).toEqual(['--model', 'Qwen4-Max-Preview', '--reasoning-effort', reasoningEffort]);
  } finally { await h.close(); }
});
test.each(['-rf', '--x', 'a b', 'a;b', '', 'a\nb', 'a\n', 'a\r', 'a"b', 'a'.repeat(201)])('isValidModelId rejects %j', id => {
  expect(isValidModelId(id)).toBe(false);
  expect(() => applyModelArg([], id)).toThrow();
});
test.each(['tokenharbor/deepseek-v4.1-flash-1017', 'provider/model#high', 'a@b+c:d', 'a'.repeat(200)])('isValidModelId accepts %s', id => {
  expect(isValidModelId(id)).toBe(true);
});
test.each([
  ['opencode', 'models', 'provider/model\n', 'provider/model', 'provider/model'],
  ['qodercli', '--list-models', '1. Qwen3.8-Flash\n', 'Qwen3.8-Flash', 'Qwen3.8-Flash'],
  ['agy', 'models', 'gemini-4-argon-medium\tGemini 4 Argon (Medium)\n', 'gemini-4-argon-medium', 'Gemini 4 Argon (Medium)'],
] as const)('listAgentModels parses stubbed %s listing and caches 24 hours', async (agent, flag, output, id, label) => {
  cliOutput(output);
  const first = await listAgentModels(agent, root, { now: 100 });
  expect(first).toEqual({ ids: [{ id, label }], verified: true, fetchedAt: 100 });
  expect(execFile).toHaveBeenCalledWith(root, [flag], expect.objectContaining({ timeout: 20_000, shell: false, windowsHide: true }), expect.any(Function));
  await listAgentModels(agent, root, { now: 86_400_099 });
  expect(execFile).toHaveBeenCalledTimes(1);
  await listAgentModels(agent, root, { now: 86_400_100 });
  expect(execFile).toHaveBeenCalledTimes(2);
  cliOutput('', new Error('timeout'));
  expect(await listAgentModels(agent, root, { refresh: true, now: 86_400_101 })).toEqual({ ...first, verified: false, fetchedAt: 86_400_100 });
});
test('listAgentModels fails closed on empty or malicious output, retaining stale ids as unverified', async () => {
  cliOutput('provider/old');
  await listAgentModels('opencode', root);
  cliOutput('--x\na;b\n');
  expect(await listAgentModels('opencode', root, { refresh: true })).toMatchObject({ verified: false, ids: [{ id: 'provider/old' }] });
});
test('Codex lists root config and observed usage without invoking a CLI', async () => {
  await writeFile(path.join(root, 'config.toml'), 'model = "custom/config"\n[profiles.test]\nmodel = "ignored"');
  const store = new Store(path.join(root, 'fleet.db'));
  try {
    const plan = store.createPlan({ name: 'Models', repoPath: root, baseBranch: 'main' });
    const task = store.createTask({ id: 't-model', planId: plan.id, agent: 'codex', title: 'Models', branch: 'main', worktreePath: root, checkCmd: null });
    const run = store.createRun({ taskId: task.id, agent: 'codex', brief: '', note: null });
    store.addModelUsage({ runId: run.id, taskId: task.id, agent: 'codex', model: 'observed/model', provider: null, day: '2026-11-09', inputTokens: 1, cachedInputTokens: null, outputTokens: null, reasoningTokens: null, tokenSource: 'reported', credits: null, billable: null, creditSource: null });
    expect(await listAgentModels('codex', root)).toMatchObject({ ids: [{ id: 'custom/config', label: 'custom/config' }, { id: 'observed/model', label: 'observed/model' }] });
    expect(execFile).not.toHaveBeenCalled();
  } finally { store.close(); }
});
test('PATCH pins/hides/unhides and persists across readModelPrefs; unrelated catalog fields untouched', async () => {
  const file = path.join(root, 'model-catalog.json');
  const original = { verifiedAt: '2026-11-09', models: { legacy: { multiplier: 2 } }, agents: { agy: { future: true } }, future: [1] };
  await writeFile(file, JSON.stringify(original));
  updateModelPref('agy', 'provider/model', { pinned: true, hidden: true, rates: { pct5h: 1.2 } });
  expect(readModelPrefs('agy')).toEqual({ pinned: ['provider/model'], hidden: ['provider/model'], rates: { 'provider/model': { pct5h: 1.2 } } });
  updateModelPref('agy', 'provider/model', { hidden: false, rates: null });
  expect(readModelPrefs('agy')).toEqual({ pinned: ['provider/model'], hidden: [], rates: {} });
  expect(JSON.parse(await readFile(file, 'utf8'))).toMatchObject(original);
});

async function harness(agent: DashboardAgent = 'opencode', extraArgs: string[] = []) {
  const cfg = { bin: root, maxParallel: 1, extraArgs };
  const config: FleetConfig = { port: 4500, agents: { codex: cfg, qodercli: cfg, agy: cfg, opencode: cfg, dsh: cfg }, maxParallelTotal: 0, timeouts: { totalMin: 1, idleMin: 1 } };
  await writeFile(path.join(root, 'fleet.config.json'), JSON.stringify(config));
  const store = new Store(path.join(root, 'fleet.db'));
  const bus = new Bus();
  const adapter = { ...getAdapter('fake'), id: agent, detect: vi.fn(async () => ({ ok: true })) };
  const headless = vi.spyOn(adapter, 'headless');
  const service = new TaskService({ store, bus, config, adapters: () => adapter });
  vi.spyOn(worktree, 'createWorktree').mockResolvedValue();
  const plan = store.createPlan({ name: 'Models', repoPath: root, baseBranch: 'main' });
  const app = buildServer({ service, store, bus, token: 'model-select-test' });
  const headers = { 'x-fleet-token': 'model-select-test' };
  const post = (url: string, payload: object) => app.inject({ method: 'POST', url, payload, headers });
  const input = { planId: plan.id, title: 'Model task', agent, brief: 'tiny test' };
  const close = async () => { await app.close(); await service.close(); store.close(); };
  return { app, headers, store, service, config, input, post, close, headless };
}

test.each(['-rf', '--x', 'a b', 'a;b', '', 42, null])('POST /api/tasks with invalid model %j returns 400 before side effects', async model => {
  const h = await harness();
  try {
    expect((await h.post('/api/tasks', { ...h.input, model })).statusCode).toBe(400);
    expect(execFile).not.toHaveBeenCalled();
    expect(worktree.createWorktree).not.toHaveBeenCalled();
    expect(h.store.listRuns()).toEqual([]);
  } finally { await h.close(); }
});
test('POST /api/tasks with model not in verified list returns 400', async () => {
  const h = await harness(); cliOutput('provider/new');
  try {
    expect((await h.post('/api/tasks', { ...h.input, model: 'provider/old' })).statusCode).toBe(400);
    expect(worktree.createWorktree).not.toHaveBeenCalled();
  } finally { await h.close(); }
});
test('POST /api/tasks with model while list unverified returns 200 and persists selection', async () => {
  const h = await harness(); cliOutput('', new Error('timeout'));
  try {
    const result = await h.post('/api/tasks', { ...h.input, model: 'provider/old' });
    expect(result.statusCode).toBe(200);
    expect(result.json()).toMatchObject({ verified: false });
    expect(h.store.latestRun(result.json().id)?.model).toBe('provider/old');
  } finally { await h.close(); }
});
test.each(['retry', 'continue'])('%s without model reuses previous run model even if no longer listed', async action => {
  const h = await harness(); cliOutput('provider/old');
  try {
    const first = await h.post('/api/tasks', { ...h.input, model: 'provider/old' });
    const id = first.json().id;
    h.store.updateTask(id, { status: 'done', worktreePath: root });
    h.store.updateRun(h.store.latestRun(id)!.id, { status: 'done' });
    cliOutput('provider/new');
    await h.app.inject({ url: '/api/agents/opencode/models?refresh=1', headers: h.headers });
    const retry = await h.post(`/api/tasks/${id}/${action}`, { note: 'again' });
    expect(retry.statusCode).toBe(200);
    expect(retry.json()).toMatchObject({ model: 'provider/old', verified: false });
    expect((await h.post(`/api/tasks/${id}/retry`, { note: 'bad', model: '-rf' })).statusCode).toBe(400);
    h.config.agents.opencode.bin = process.execPath;
    h.config.maxParallelTotal = 1;
    h.service.recover();
    await vi.waitFor(() => expect(h.store.latestRun(id)?.status).toBe('done'));
    expect(h.headless.mock.calls[0]![0].extraArgs).toEqual(['--model', 'provider/old']);
  } finally { await h.close(); }
});
test('retry on another agent without a model drops the previous agent model', async () => {
  const h = await harness(); cliOutput('provider/old');
  try {
    const id = (await h.post('/api/tasks', { ...h.input, model: 'provider/old' })).json().id;
    h.store.updateTask(id, { status: 'done', worktreePath: root });
    h.store.updateRun(h.store.latestRun(id)!.id, { status: 'done' });
    const retry = await h.post(`/api/tasks/${id}/retry`, { note: 'other tool', agent: 'fake' });
    expect(retry.statusCode).toBe(200);
    expect(retry.json().model).toBeNull();
  } finally { await h.close(); }
});
test('retry validates an explicit replacement and persists the new model', async () => {
  const h = await harness(); cliOutput('provider/old\nprovider/new');
  try {
    const first = await h.post('/api/tasks', { ...h.input, model: 'provider/old' });
    const id = first.json().id;
    expect(first.json().verified).toBe(true);
    h.store.updateTask(id, { status: 'done', worktreePath: root });
    h.store.updateRun(h.store.latestRun(id)!.id, { status: 'done' });
    expect((await h.post(`/api/tasks/${id}/retry`, { note: '', model: 'provider/missing' })).statusCode).toBe(400);
    const retry = await h.post(`/api/tasks/${id}/retry`, { note: '', model: 'provider/new' });
    expect(retry.statusCode).toBe(200);
    expect(retry.json()).toMatchObject({ model: 'provider/new', verified: true });
  } finally { await h.close(); }
});
test('model API refreshes, patches encoded ids, preserves hidden models and returns unknown usage', async () => {
  const h = await harness(); cliOutput('provider/model#high');
  try {
    const url = '/api/agents/opencode/models';
    const patch = await h.app.inject({ method: 'PATCH', url: `${url}/${encodeURIComponent('provider/model#high')}`, headers: h.headers, payload: { pinned: true, hidden: true, rate: { credit: 2 } } });
    expect(patch.statusCode).toBe(200);
    expect(patch.json()).toMatchObject({ pinned: true, hidden: true, manualRates: { credit: 2 }, calibrated: [], tokens7d: null });
    const list = await h.app.inject({ url, headers: h.headers });
    expect(list.json()).toMatchObject({ agent: 'opencode', verified: true, models: [patch.json()] });
    expect((await h.post('/api/tasks', { ...h.input, model: 'provider/model#high' })).statusCode).toBe(200);
    for (const payload of [{ pinned: 'yes' }, { rates: { credit: -1 } }, { rate: { credit: -1 } }, { rates: { bogus: 1 } }, { rates: { credit: null } }, { pinned: null }]) {
      expect((await h.app.inject({ method: 'PATCH', url: `${url}/valid`, headers: h.headers, payload })).statusCode).toBe(400);
    }
    for (const id of ['--x', 'a;b', 'a\n']) {
      expect((await h.app.inject({ method: 'PATCH', url: `${url}/${encodeURIComponent(id)}`, headers: h.headers, payload: { hidden: true } })).statusCode).toBe(400);
    }
    expect((await h.app.inject({ url: '/api/agents/unknown/models', headers: h.headers })).statusCode).toBe(400);
  } finally { await h.close(); }
});

test.each(['run', 'retry', 'continue'])('fleet %s forwards --model through the stubbed API client', async command => {
  const previousArgv = process.argv;
  const request = vi.fn(async () => ({ id: 't-cli', status: 'queued', agent: 'opencode', attempt: 1 }));
  vi.doMock('../../cli/client.js', async () => ({
    ...await vi.importActual<typeof import('../../cli/client.js')>('../../cli/client.js'),
    ensureServer: vi.fn(async () => 'http://127.0.0.1:4500'), apiRequest: request,
  }));
  vi.spyOn(console, 'log').mockImplementation(() => {});
  vi.resetModules();
  try {
    process.argv = ['node', 'fleet', command, ...(command === 'run' ? ['--plan', 'p-cli', '--agent', 'opencode', '--title', 'CLI model', '--brief-text', 'tiny'] : ['t-cli', '--note', 'again']), '--model', 'provider/new', '--json'];
    await import('../../cli/fleet.js');
    expect(request).toHaveBeenCalledWith('http://127.0.0.1:4500', command === 'run' ? '/api/tasks' : '/api/tasks/t-cli/retry', expect.objectContaining({ model: 'provider/new' }));
  } finally {
    process.argv = previousArgv;
    vi.doUnmock('../../cli/client.js');
    vi.resetModules();
  }
});
test.each(['codex', 'qodercli', 'opencode', 'agy'] as const)('execute passes --model from run.model to %s adapter args', async agent => {
  const h = await harness(agent, ['--model=old', '-m', 'older', '-c', 'model="oldest"', '--keep']);
  cliOutput('provider/new');
  try {
    if (agent === 'codex') await writeFile(path.join(root, 'config.toml'), 'model = "provider/new"');
    const response = await h.post('/api/tasks', { ...h.input, model: 'provider/new' });
    expect(response.statusCode).toBe(200);
    const task = response.json();
    h.store.updateTask(task.id, { worktreePath: root });
    h.config.agents[agent].bin = process.execPath;
    h.config.maxParallelTotal = 1;
    h.service.recover();
    await vi.waitFor(() => expect(h.headless).toHaveBeenCalled());
    const args = h.headless.mock.calls[0]![0].extraArgs;
    expect(args.slice(0, 3)).toEqual(['--keep', '--model', 'provider/new']);
    if (agent === 'agy') {
      expect(args[3]).toBe('--settings');
      // check-only (the AGY default) adds the read-only/worktree-safe default commands after the repo read rule.
      const allow = (JSON.parse(args[4]!) as { permissions: { allow: string[] } }).permissions.allow;
      expect(allow[0]).toBe(`read_file(${root.replaceAll('\\', '/')})`);
      expect(allow.slice(1).every((rule) => rule.startsWith('command(regex:'))).toBe(true);
    } else expect(args).toHaveLength(3);
    const events = h.store.readEvents(h.store.latestRun(task.id)!.id);
    expect(events.some(row => row.event.kind === 'model' && row.event.source === 'selected' && row.event.model === 'provider/new')).toBe(true);
    expect(events.some(row => row.event.kind === 'model' && row.event.source === 'configured')).toBe(false);
  } finally { await h.close(); }
});
