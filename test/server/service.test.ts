import { spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import { mkdir, mkdtemp, readdir, readFile, rm, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import type { AgentId, BusMsg, Plan, Task } from '../../shared/types.js';
import { getAdapter } from '../../server/adapters/index.js';
import type { AgentAdapter } from '../../server/adapters/types.js';
import { Bus } from '../../server/bus.js';
import { agyCommandArgs } from '../../server/command-permissions.js';
import type { FleetConfig } from '../../server/config.js';
import { git } from '../../server/git.js';
import { files } from '../../server/paths.js';
import * as ids from '../../server/ids.js';
import * as worktree from '../../server/worktree.js';
import { isAlive } from '../../server/process.js';
import { DEFAULT_AGY_POLICY, FleetError, TaskService, worktreeInUserProfile } from '../../server/service.js';
import { Store } from '../../server/store.js';
import { makeTempRepo } from '../helpers/repo.js';

// Fake-backed adapters must never probe the user's CLI quota or rollout files.
vi.mock('../../server/quota-sampler.js', async () => ({
  ...await vi.importActual<typeof import('../../server/quota-sampler.js')>('../../server/quota-sampler.js'),
  readCodexRollout: () => null, agyQuotaSnapshot: async () => [],
}));
vi.mock('../../server/terminal-status.js', () => ({
  terminalStatus: async () => ({ command: 'stub quota', kind: 'status', ok: false, exitCode: null, stdout: '', stderr: '' }),
}));

let root: string;
let repo: string;
let store: Store;
let bus: Bus;
let config: FleetConfig;
let service: TaskService;
let plan: Plan;
let messages: BusMsg[];

const fakeBacked = (id: AgentId): AgentAdapter => {
  const adapter = getAdapter('fake');
  return { ...adapter, id, headless: input => adapter.headless({
    ...input, brief: input.brief.replace(/^Time budget: at most [^\r\n]+\r?\n\r?\n/, ''),
  }) };
};

beforeEach(async () => {
  root = await mkdtemp(path.join(os.tmpdir(), 'fleet service-'));
  vi.stubEnv('FLEET_DATA_DIR', root);
  repo = await makeTempRepo();
  store = new Store(files.db());
  bus = new Bus();
  messages = [];
  bus.on((message) => messages.push(message));
  config = {
    port: 4500,
    agents: {
      codex: { bin: process.execPath, maxParallel: 1, extraArgs: [] },
      qodercli: { bin: process.execPath, maxParallel: 1, extraArgs: [] },
      agy: { bin: process.execPath, maxParallel: 1, extraArgs: [] },
      opencode: { bin: process.execPath, maxParallel: 1, extraArgs: [] },
      dsh: { bin: process.execPath, maxParallel: 1, extraArgs: [] },
    },
    maxParallelTotal: 4,
    timeouts: { totalMin: 0.15, idleMin: 0.1 },
    capacity: { minLaunchGapMs: 0 },
  };
  service = new TaskService({ store, bus, config });
  plan = await service.createPlan({ name: 'Editor Việt', repoPath: repo });
});

afterEach(async () => {
  vi.restoreAllMocks();
  await service.close();
  store.close();
  // Both roots were created by this test; close processes and SQLite first.
  await rm(root, { recursive: true, force: true });
  await rm(path.dirname(repo), { recursive: true, force: true });
  vi.unstubAllEnvs();
});

function run(brief = 'Sửa "lỗi" ở đây\n✓', agent: AgentId = 'fake'): Promise<Task> {
  return service.run({ planId: plan.id, title: 'Write fake file', agent, brief });
}

async function running(task: Task): Promise<void> {
  await vi.waitFor(() => expect(store.getTask(task.id)?.status).toBe('running'));
}

async function finished(task: Task) {
  return (await service.wait([task.id], 8_000))[0]!;
}

describe('TaskService', { timeout: 15_000 }, () => {
  test('waits for additional terminal owners before retrying a worktree and unregisters closed owners', async () => {
    const task = await run();
    await finished(task);
    let guardCalls = 0;
    const off = service.addWorktreeGuard(async id => {
      expect(id).toBe(task.id);
      expect(store.latestRun(id)?.attempt).toBe(1);
      await new Promise(resolve => setTimeout(resolve, 10));
      guardCalls++;
    });
    await service.retry(task.id, { note: 'Terminal owner cleaned' });
    expect(guardCalls).toBe(1);
    await finished(task);
    off();
    await service.retry(task.id, { note: 'Owner removed' });
    await finished(task);
    expect(guardCalls).toBe(1);
  });

  test('agents receive the configured time budget on initial and resumed prompts', async () => {
    const inputs: Parameters<AgentAdapter['headless']>[0][] = [];
    service = new TaskService({ store, bus, config, adapters: id => {
      const adapter = fakeBacked(id);
      return { ...adapter, headless: input => { inputs.push(input); return adapter.headless(input); } };
    } });
    const task = await service.run({ planId: plan.id, title: 'Timed brief', agent: 'codex', brief: 'original task' });
    const first = await finished(task);
    expect(inputs[0].brief).toBe('Time budget: at most 0.15 minutes for this attempt.\n\noriginal task');
    expect(first.run?.brief).toBe('original task');
    store.updateRun(first.run!.id, { sessionId: 'resume-test' });
    await service.retry(task.id, { note: 'finish the review' });
    await finished(task);
    expect(inputs[1].brief).toBe('Time budget: at most 0.15 minutes for this attempt.\n\nfinish the review');
  });

  test('AGY approvals are audited and persisted per attempt, with explicit retry override', async () => {
    service = new TaskService({ store, bus, config, adapters: fakeBacked });
    const task = await service.run({ planId: plan.id, title: 'Approved command task', agent: 'agy', brief: 'tiny test', commandPolicy: 'auto' });
    await finished(task);
    expect(store.latestRun(task.id)).toMatchObject({ commandPolicy: 'auto', allowedCommands: [] });
    expect(store.readEvents(store.latestRun(task.id)!.id).some(stored => stored.event.kind === 'tool' && stored.event.name === 'command_permissions' && stored.event.detail?.includes('command(*)'))).toBe(true);
    await service.retry(task.id, { note: 'Only exact command now', commandPolicy: 'check-only', allowedCommands: ['node check.cjs'] });
    await finished(task);
    expect(store.latestRun(task.id)).toMatchObject({ commandPolicy: 'check-only', allowedCommands: ['node check.cjs'] });
    await service.retry(task.id, { note: 'Keep policy' });
    await finished(task);
    expect(store.latestRun(task.id)?.commandPolicy).toBe('check-only');
    await service.retry(task.id, { agent: 'codex', note: 'Agent changed' });
    await finished(task);
    expect(store.latestRun(task.id)).toMatchObject({ commandPolicy: 'ask', allowedCommands: [] });
  });

  test('DSH supports ask (confined sandbox guidance) vs auto (full-access override, audited permissions, no sandbox guidance)', async () => {
    const inputs: Parameters<AgentAdapter['headless']>[0][] = [];
    service = new TaskService({ store, bus, config, adapters: id => {
      const adapter = fakeBacked(id);
      return { ...adapter, headless: input => { inputs.push(input); return adapter.headless(input); } };
    } });

    const askTask = await service.run({ planId: plan.id, title: 'DSH ask task', agent: 'dsh', brief: 'dsh ask task', commandPolicy: 'ask' });
    await finished(askTask);
    expect(inputs[0].extraArgs).not.toContain('danger-full-access');
    expect(inputs[0].brief).toBe(
      'Time budget: at most 0.15 minutes for this attempt. Windows workspace-write sandbox (escalation disabled): edit inside the worktree via file tools; linked worktree .git/ sits outside and Node/Vite named pipes (e.g. vitest) fail with spawn EPERM — do not run git add/commit or vitest here, write your commit message to .fleet/commit-message.txt (UTF-8), and Fleet will commit and run the check command outside the sandbox when done.\n\ndsh ask task',
    );
    expect(store.readEvents(store.latestRun(askTask.id)!.id).some(stored => stored.event.kind === 'tool' && stored.event.name === 'command_permissions')).toBe(false);

    await service.retry(askTask.id, { note: 'retry with auto', commandPolicy: 'auto' });
    await finished(askTask);
    expect(inputs[1].extraArgs).toContain('danger-full-access');
    expect(inputs[1].brief).toBe('Time budget: at most 0.15 minutes for this attempt.\n\ndsh ask task\n\n## Ghi chú lần thử 2\nretry with auto');
    expect(store.readEvents(store.latestRun(askTask.id)!.id).some(stored => stored.event.kind === 'tool' && stored.event.name === 'command_permissions' && stored.event.detail === 'DSH auto: danger-full-access (session only)')).toBe(true);
  });

  test('DSH rejects check-only, allowedCommands, and allowedReadDirs on run and retry', async () => {
    service = new TaskService({ store, bus, config, adapters: fakeBacked });
    await expect(service.run({ planId: plan.id, title: 'DSH bad policy', agent: 'dsh', brief: '', commandPolicy: 'check-only' }))
      .rejects.toMatchObject({ code: 'bad_request' });
    await expect(service.run({ planId: plan.id, title: 'DSH bad commands', agent: 'dsh', brief: '', allowedCommands: ['npm test'] }))
      .rejects.toMatchObject({ code: 'bad_request' });
    await expect(service.run({ planId: plan.id, title: 'DSH bad read dirs', agent: 'dsh', brief: '', allowedReadDirs: ['C:\\extra'] }))
      .rejects.toMatchObject({ code: 'bad_request', message: expect.stringContaining('AGY only') });

    const task = await service.run({ planId: plan.id, title: 'DSH valid task', agent: 'dsh', brief: 'dsh ok' });
    await finished(task);

    await expect(service.retry(task.id, { note: 'retry with check-only', commandPolicy: 'check-only' }))
      .rejects.toMatchObject({ code: 'bad_request' });
    await expect(service.retry(task.id, { note: 'retry with commands', allowedCommands: ['npm test'] }))
      .rejects.toMatchObject({ code: 'bad_request' });
    await expect(service.retry(task.id, { note: 'retry with read dirs', allowedReadDirs: ['C:\\extra'] }))
      .rejects.toMatchObject({ code: 'bad_request', message: expect.stringContaining('AGY only') });
  });

  test('invalid command approval input is rejected before creating a task', async () => {
    await expect(service.run({ planId: plan.id, title: 'Bad input', agent: 'agy', brief: '', allowedCommands: ['one\ntwo'] })).rejects.toMatchObject({ code: 'bad_request' });
    expect(store.listTasks()).toEqual([]);
  });

  test('regenerates a colliding task id before creating the worktree', async () => {
    const first = await run();
    await finished(first);
    const id = vi.spyOn(ids, 'newId').mockReturnValueOnce(first.id).mockReturnValueOnce('t-unique');
    const second = await run();
    expect(second.id).toBe('t-unique');
    expect(id).toHaveBeenCalledWith('t');
    expect(store.getTask(first.id)?.branch).toBe(first.branch);
    await finished(second);
  });

  test('stops generating colliding task ids after five retries', async () => {
    const first = await run();
    await finished(first);
    const id = vi.spyOn(ids, 'newId').mockReturnValue(first.id);
    await expect(run()).rejects.toThrow(/id/i);
    expect(id).toHaveBeenCalledTimes(6);
    expect(store.listTasks()).toHaveLength(1);
  });

  test.each(['merge', 'discard', 'retry'] as const)('%s awaits the terminal hook before changing the worktree', async (action) => {
    await service.close();
    const calls: string[] = [];
    service = new TaskService({ store, bus, config, onBeforeWorktreeChange: async (id) => {
      await Promise.resolve();
      calls.push(id);
    } });
    const task = await run();
    await finished(task);
    const check = vi.fn(() => expect(calls).toEqual([task.id]));
    if (action === 'merge') {
      const original = worktree.commitAll;
      vi.spyOn(worktree, 'commitAll').mockImplementation((...args) => { check(); return original(...args); });
    } else if (action === 'discard') {
      const original = worktree.removeWorktree;
      vi.spyOn(worktree, 'removeWorktree').mockImplementation((...args) => { check(); return original(...args); });
    } else {
      const original = store.createRun.bind(store);
      vi.spyOn(store, 'createRun').mockImplementation((...args) => { check(); return original(...args); });
    }
    if (action === 'retry') { await service.retry(task.id, { note: 'again' }); await finished(task); }
    else await service[action](task.id);
    expect(calls).toEqual([task.id]);
    expect(check).toHaveBeenCalled();
  });

  test('merge stays successful and merged when worktree cleanup fails', async () => {
    const task = await run();
    await finished(task);
    const log = vi.spyOn(console, 'error').mockImplementation(() => {});
    vi.spyOn(worktree, 'removeWorktree').mockImplementationOnce(async () => {
      expect(store.getTask(task.id)?.status).toBe('merged');
      throw new Error('locked worktree');
    });
    expect(await service.merge(task.id)).toEqual({ ok: true });
    expect(store.getTask(task.id)?.status).toBe('merged');
    expect(log).toHaveBeenCalled();
  });
  test('creates a plan with the current branch, normalized path and bus message', () => {
    expect(plan).toMatchObject({ slug: 'editor-viet', repoPath: path.win32.resolve(repo), baseBranch: 'main' });
    expect(messages).toContainEqual({ type: 'plan', plan });
  });

  test('rejects non-git paths without creating a plan', async () => {
    await expect(service.createPlan({ name: 'bad', repoPath: root })).rejects.toMatchObject({ code: 'bad_request' });
    expect(store.listPlans()).toHaveLength(1);
  });

  test('run → wait → result persists all bookkeeping, brief, events and diff', async () => {
    const task = await run();
    expect(task.worktreePath).toBe(files.worktree(path.basename(repo), task.id));
    expect(task.branch).toBe(`fleet/${plan.slug}/${task.id}`);
    const result = await finished(task);
    expect(result.task.status).toBe('review');
    expect(result.files).toContainEqual({ path: 'fake.txt', added: 1, removed: 0 });
    expect(result.run).toMatchObject({ attempt: 1, status: 'done', exitCode: 0, finalMessage: 'Sửa "lỗi" ở đây\n✓', errorCategory: null });
    expect(result.run!.pid).toBeGreaterThan(0);
    expect(result.run!.startedAt).toBeGreaterThan(0);
    expect(result.run!.endedAt).toBe(result.task.finishedAt);
    expect(result.run!.durationMs).toBe(result.run!.endedAt! - result.run!.startedAt!);
    expect(await readFile(files.brief(result.run!.id), 'utf8')).toBe(result.run!.brief);
    const events = store.readEvents(result.run!.id);
    expect(events.map((e) => e.seq)).toEqual(events.map((_, i) => i + 1));
    expect(messages.filter((m) => m.type === 'event').map((m) => m.stored)).toEqual(events);
    expect(messages).toContainEqual({ type: 'task', task: result.task });
    expect(messages).toContainEqual({ type: 'run', run: result.run });
    expect(messages).toContainEqual(expect.objectContaining({ type: 'run', run: expect.objectContaining({ status: 'running', pid: expect.any(Number) }) }));
  });

  test('retry uses the original brief and latest note in the same worktree', async () => {
    const task = await run('original');
    await finished(task);
    const second = await service.retry(task.id, { note: 'fix tests' });
    expect(second).toMatchObject({ attempt: 2, brief: 'original\n\n## Ghi chú lần thử 2\nfix tests', note: 'fix tests' });
    await finished(task);
    const third = await service.retry(task.id, { note: 'last note' });
    expect(third.brief).toBe('original\n\n## Ghi chú lần thử 3\nlast note');
    expect((await finished(task)).task.worktreePath).toBe(task.worktreePath);
    expect(store.listRuns({ taskId: task.id })).toHaveLength(3);
  });

  test('per-agent limit queues FIFO while another agent can run', async () => {
    await service.close();
    service = new TaskService({ store, bus, config, adapters: fakeBacked });
    const first = await run('[[hang]]', 'codex');
    await running(first);
    const second = await run('[[slow]]', 'codex');
    const third = await run('[[slow]]', 'codex');
    const other = await run('[[hang]]', 'qodercli');
    await running(other);
    expect(store.getTask(second.id)?.status).toBe('queued');
    expect(store.getTask(third.id)?.status).toBe('queued');
    await service.stop(first.id);
    await running(second);
    expect(store.getTask(third.id)?.status).toBe('queued');
    expect((await finished(second)).task.status).toBe('review');
    expect((await finished(third)).task.status).toBe('review');
  });

  test('global limit queues immediately and stop queued never spawns', async () => {
    config.maxParallelTotal = 1;
    const first = await run('[[hang]]');
    await running(first);
    const second = await run('[[slow]]');
    expect(store.getTask(second.id)?.status).toBe('queued');
    await service.stop(second.id);
    expect(store.latestRun(second.id)).toMatchObject({ status: 'interrupted', pid: null, startedAt: null });
    await service.stop(first.id);
    expect((await finished(second)).task.status).toBe('interrupted');
  });

  test('stop waits for the running process to die and persists interrupted', async () => {
    const task = await run('[[hang]]');
    await running(task);
    const pid = store.latestRun(task.id)!.pid!;
    await service.stop(task.id);
    expect(isAlive(pid)).toBe(false);
    expect((await finished(task)).run!.status).toBe('interrupted');
  });

  test('takeOver waits for shutdown, then markDone updates run and puts the task in review', async () => {
    const task = await run('[[hang]]');
    await running(task);
    await service.takeOver(task.id);
    expect(store.getTask(task.id)?.status).toBe('taken_over');
    expect(store.latestRun(task.id)?.status).toBe('taken_over');
    await service.markDone(task.id);
    expect((await finished(task)).run!.status).toBe('done');
    expect(store.getTask(task.id)?.status).toBe('review');
  });

  test('merge commits changes, removes worktree and branch, preserves run history', async () => {
    const task = await run();
    await finished(task);
    expect(await service.merge(task.id)).toEqual({ ok: true });
    expect(await readFile(path.join(repo, 'fake.txt'), 'utf8')).toBe('fake agent completed\n');
    expect(existsSync(task.worktreePath)).toBe(false);
    expect((await git(repo, ['show-ref', '--verify', '--quiet', `refs/heads/${task.branch}`])).code).toBe(1);
    const result = await service.result(task.id);
    expect(result).toMatchObject({ task: { status: 'merged' }, run: { status: 'done' } });
    // The worktree is gone, but the files captured before merge are still listed.
    expect(result.files).toContainEqual({ path: 'fake.txt', added: 1, removed: 0 });
    expect(result.task.filesSnapshotAt).toEqual(expect.any(Number));
  });

  test('merge refuses a dirty original repo and keeps task in review', async () => {
    const task = await run();
    await finished(task);
    await writeFile(path.join(repo, 'dirty.txt'), 'keep');
    expect(await service.merge(task.id)).toEqual({ ok: false, reason: 'dirty' });
    expect(store.getTask(task.id)?.status).toBe('review');
    expect(existsSync(task.worktreePath)).toBe(true);
  });

  test('retry inherits sessionId when same agent, drops sessionId when resumeSession is false or agent changes', async () => {
    await service.close();
    service = new TaskService({ store, bus, config, adapters: fakeBacked });
    const task = await service.run({ planId: plan.id, title: 'Session task', agent: 'agy', brief: 'first run' });
    await finished(task);
    const run1 = store.latestRun(task.id)!;
    store.updateRun(run1.id, { sessionId: 'sess-first' });

    // Same agent, default resumeSession: inherits sessionId
    const retry1 = await service.retry(task.id, { note: 'retry same agent' });
    expect(retry1.sessionId).toBe('sess-first');
    await finished(task);

    // Same agent, resumeSession: false: drops sessionId
    const retry2 = await service.retry(task.id, { note: 'retry fresh session', resumeSession: false });
    expect(retry2.sessionId).toBeNull();
    await finished(task);

    // Different agent: drops sessionId even if previous had sessionId
    store.updateRun(retry2.id, { sessionId: 'sess-second' });
    const retry3 = await service.retry(task.id, { note: 'retry with codex', agent: 'codex' });
    expect(retry3.sessionId).toBeNull();
    await finished(task);
  });

  test('retry continues a merged task and recreates worktree', async () => {
    const task = await run();
    await finished(task);
    expect(await service.merge(task.id)).toEqual({ ok: true });
    expect(existsSync(task.worktreePath)).toBe(false);
    expect(store.getTask(task.id)?.status).toBe('merged');

    const continued = await service.retry(task.id, { note: 'continue after merge' });
    expect(continued.attempt).toBe(2);
    expect(existsSync(task.worktreePath)).toBe(true);
    expect(store.getTask(task.id)?.status).toBe('queued');

    const result = await finished(task);
    expect(result.task.status).toBe('review');
    expect(result.run!.status).toBe('done');
  });

  test('discard stops running work, deletes branch and returns empty files', async () => {
    const task = await run('[[hang]]');
    await running(task);
    const pid = store.latestRun(task.id)!.pid!;
    await service.discard(task.id);
    expect(isAlive(pid)).toBe(false);
    expect(existsSync(task.worktreePath)).toBe(false);
    expect((await git(repo, ['show-ref', '--verify', '--quiet', `refs/heads/${task.branch}`])).code).toBe(1);
    expect(await service.result(task.id)).toMatchObject({ task: { status: 'discarded' }, files: [] });
  });

  test('discard snapshots the changed files before deleting the worktree', async () => {
    const task = await run('[[hang]]');
    await running(task);
    await writeFile(path.join(task.worktreePath, 'discarded.txt'), 'gone\n');
    await service.discard(task.id);
    const result = await service.result(task.id);
    expect(result).toMatchObject({ task: { status: 'discarded' } });
    expect(result.files).toEqual([{ path: 'discarded.txt', added: 1, removed: 0 }]);
  });

  test.each([999999, null])('recover marks orphaned running pid %s interrupted and preserves logs', async (pid) => {
    const task = await run();
    const result = await finished(task);
    await service.close();
    store.updateRun(result.run!.id, { status: 'running', pid, endedAt: null });
    store.updateTask(task.id, { status: 'running', finishedAt: null });
    service = new TaskService({ store, bus, config });
    service.recover();
    expect(store.latestRun(task.id)).toMatchObject({ status: 'interrupted', endedAt: expect.any(Number), errorCategory: 'server_restart' });
    expect(store.getTask(task.id)?.status).toBe('interrupted');
    expect(store.readEvents(result.run!.id)).toContainEqual(expect.objectContaining({ event: { kind: 'message', text: result.run!.brief } }));
    expect(store.readEvents(result.run!.id)).toContainEqual(expect.objectContaining({ event: expect.objectContaining({ kind: 'error', category: 'server_restart' }) }));
  });

  test('recover leaves a reused pid alone when it belongs to another executable', async () => {
    config.maxParallelTotal = 0;
    const task = await run('[[hang]]');
    // cmd.exe stands in for an unrelated program that got the old agent pid after a reboot.
    const stranger = spawn('cmd.exe', ['/d', '/c', 'ping -n 30 127.0.0.1 >nul'], { stdio: 'ignore', windowsHide: true });
    try {
      store.updateRun(store.latestRun(task.id)!.id, { status: 'running', pid: stranger.pid! });
      store.updateTask(task.id, { status: 'running' });
      service.recover();
      expect(store.getTask(task.id)?.status).toBe('interrupted');
      await new Promise((resolve) => setTimeout(resolve, 500));
      expect(isAlive(stranger.pid!)).toBe(true);
    } finally {
      stranger.kill();
    }
  });

  test('recover kills a surviving orphan, marks it interrupted, and schedules queued work once', async () => {
    config.maxParallelTotal = 0;
    const live = await run('[[hang]]');
    const queued = await run();
    // A real process stands in for an agent that outlived the previous server.
    const orphan = spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000)'], { stdio: 'ignore', windowsHide: true });
    store.updateRun(store.latestRun(live.id)!.id, { status: 'running', pid: orphan.pid! });
    store.updateTask(live.id, { status: 'running' });
    config.maxParallelTotal = 1;
    service.recover();
    service.recover();
    expect(store.getTask(live.id)?.status).toBe('interrupted');
    await new Promise<void>((resolve) => { if (orphan.exitCode !== null || orphan.signalCode !== null) resolve(); else orphan.once('exit', () => resolve()); });
    expect(isAlive(orphan.pid!)).toBe(false);
    expect((await finished(queued)).task.status).toBe('review');
    expect(store.readEvents(store.latestRun(queued.id)!.id).filter((e) => e.event.kind === 'message')).toHaveLength(1);
  });

  test('wait times out with current running state and supports empty/multiple ids', async () => {
    const task = await run('[[hang]]');
    await running(task);
    const started = Date.now();
    expect((await service.wait([task.id], 300))[0]!.task.status).toBe('running');
    expect(Date.now() - started).toBeGreaterThanOrEqual(280);
    expect(await service.wait([], 300)).toEqual([]);
    await service.stop(task.id);
    expect(await service.wait([task.id, task.id], 300)).toHaveLength(2);
  });

  test('unavailable bin rejects before creating a worktree or task', async () => {
    config.agents.codex.bin = null;
    await expect(run('hi', 'codex')).rejects.toMatchObject({ code: 'agent_unavailable' });
    expect(store.listTasks()).toEqual([]);
    expect(existsSync(path.join(root, 'worktrees'))).toBe(false);
  });

  test('detect failure rejects before creating a task', async () => {
    await service.close();
    service = new TaskService({ store, bus, config, adapters: (id) => ({ ...fakeBacked(id), detect: async () => ({ ok: false, reason: 'auth required' }) }) });
    await expect(run()).rejects.toMatchObject({ code: 'agent_unavailable', message: expect.stringContaining('auth required') });
    expect(store.listTasks()).toEqual([]);
  });

  test('worktree creation failure leaves no task or run', async () => {
    const bad = await service.createPlan({ name: 'missing base', repoPath: repo, baseBranch: 'missing' });
    await expect(service.run({ planId: bad.id, agent: 'fake', title: 'bad', brief: 'hi' })).rejects.toThrow();
    expect(store.listTasks()).toEqual([]);
    expect(store.listRuns()).toEqual([]);
  });

  test.each([['[[fail]]', 'failed', 'agent'], ['[[quota]]', 'failed', 'quota']] as const)('persists %s outcome', async (brief, status, errorCategory) => {
    expect((await finished(await run(brief))).run).toMatchObject({ status, errorCategory, endedAt: expect.any(Number) });
  });

  test('timeouts use the injected config in minutes', async () => {
    config.timeouts = { totalMin: 0.01, idleMin: 0.005 };
    expect((await finished(await run('[[hang]]'))).run!.status).toBe('timeout');
  });

  test('networkMin from config reaches the runner as networkMs', async () => {
    await service.close();
    const runner = await import('../../server/runner.js');
    const spy = vi.spyOn(runner, 'runAttempt');
    config.timeouts = { totalMin: 0.15, idleMin: 0.1, networkMin: 2 };
    service = new TaskService({ store, bus, config });
    await finished(await run());
    expect(spy.mock.calls[0]![0].timeouts).toEqual({ totalMs: 9_000, idleMs: 6_000, networkMs: 120_000 });
  });

  test('a store failure while finishing a run is logged, not an unhandled rejection or crash', async () => {
    const error = vi.spyOn(console, 'error').mockImplementation(() => {});
    const unhandled: unknown[] = [];
    const onUnhandled = (reason: unknown) => { unhandled.push(reason); };
    process.on('unhandledRejection', onUnhandled);
    try {
      const realUpdate = store.updateRun.bind(store);
      vi.spyOn(store, 'updateRun').mockImplementation((id, patch) => {
        if (patch.endedAt !== undefined) throw new Error('database disk image is malformed');
        return realUpdate(id, patch);
      });
      await run();
      await vi.waitFor(() => expect(error).toHaveBeenCalled(), { timeout: 8_000 });
      await service.close();
      await new Promise(resolve => setTimeout(resolve, 50));
      expect(unhandled).toEqual([]);
      expect(error.mock.calls.flat().join(' ')).toContain('malformed');
    } finally {
      process.off('unhandledRejection', onUnhandled);
    }
  });

  test('persists usage, session and failed check as a failed run in failed status; force merge accepts it', async () => {
    await service.close();
    const data = [
      { type: 'usage', inputTokens: 5, outputTokens: 2, costUsd: 0.1 },
      { type: 'session', id: 'session-1' }, { type: 'message', text: 'finished' },
    ].map((e) => JSON.stringify(e)).join('\n');
    service = new TaskService({ store, bus, config, adapters: (id) => ({
      ...fakeBacked(id), headless: () => ({ cmd: process.execPath, args: ['-e', `process.stdout.write(${JSON.stringify(data)})`] }),
    }) });
    const task = await service.run({ planId: plan.id, agent: 'fake', title: 'usage', brief: 'hi', checkCmd: 'exit 1' });
    const result = await finished(task);
    expect(result.task.status).toBe('failed');
    expect(result.run).toMatchObject({ status: 'failed', errorCategory: 'check', checkPassed: false, inputTokens: 5, outputTokens: 2, costUsd: 0.1, sessionId: 'session-1', finalMessage: 'finished' });
    await expect(service.merge(task.id)).rejects.toMatchObject({ code: 'invalid_state', message: expect.stringContaining('--force') });
    expect(await service.merge(task.id, { force: true })).toEqual({ ok: true });
    expect(store.getTask(task.id)?.status).toBe('merged');
  });

  test.each([{ checkPassed: false }, { errorCategory: 'permission' as const }])('refuses risky runs with %j before committing unless forced', async (patch) => {
    const task = await run();
    await finished(task);
    store.updateRun(store.latestRun(task.id)!.id, patch);
    const commit = vi.spyOn(worktree, 'commitAll');
    await expect(service.merge(task.id)).rejects.toMatchObject({ code: 'invalid_state' });
    expect(commit).not.toHaveBeenCalled();
    expect(store.getTask(task.id)?.status).toBe('review');
    expect(await service.merge(task.id, { force: true })).toEqual({ ok: true });
    expect(store.getTask(task.id)?.status).toBe('merged');
  });

  test('legacy done task can still merge without force when its run passed', async () => {
    const task = await run('hi');
    await finished(task);
    store.updateTask(task.id, { status: 'done' });
    expect(await service.merge(task.id)).toEqual({ ok: true });
    expect(store.getTask(task.id)?.status).toBe('merged');
  });

  test('timeout leaves the task in timeout status and interrupted keeps its own status', async () => {
    config.timeouts = { totalMin: 0.01, idleMin: 0.005 };
    const timedOut = await run('[[hang]]');
    const timedOutResult = await finished(timedOut);
    expect(timedOutResult.run!.status).toBe('timeout');
    expect(timedOutResult.task.status).toBe('timeout');

    config.timeouts = { totalMin: 0.15, idleMin: 0.1 };
    const stopped = await run('[[hang]]');
    await running(stopped);
    await service.stop(stopped.id);
    const stoppedResult = await finished(stopped);
    expect(stoppedResult.run!.status).toBe('interrupted');
    expect(stoppedResult.task.status).toBe('interrupted');
  });

  test('retry and continue work from review', async () => {
    const task = await run();
    expect((await finished(task)).task.status).toBe('review');
    const second = await service.retry(task.id, { note: 'continue from review' });
    expect(second.attempt).toBe(2);
    expect((await finished(task)).task.status).toBe('review');
    const third = await service.retry(task.id, { note: 'continue again' });
    expect(third.attempt).toBe(3);
    expect((await finished(task)).task.status).toBe('review');
  });

  test('rejects unknown ids and invalid lifecycle transitions', async () => {
    await expect(service.result('missing')).rejects.toBeInstanceOf(FleetError);
    await expect(service.wait(['missing'], 100)).rejects.toMatchObject({ code: 'not_found' });
    const task = await run('[[hang]]');
    await running(task);
    await expect(service.retry(task.id, { note: 'no' })).rejects.toMatchObject({ code: 'invalid_state' });
    await expect(service.merge(task.id)).rejects.toMatchObject({ code: 'invalid_state' });
    await expect(service.markDone(task.id)).rejects.toMatchObject({ code: 'invalid_state' });
  });

  test('depsMode persists on plan and task, reaches createWorktree on run and retry', async () => {
    const spy = vi.spyOn(worktree, 'createWorktree');
    const p = await service.createPlan({ name: 'Deps Plan', repoPath: repo, depsMode: 'copy' });
    expect(p.depsMode).toBe('copy');
    expect(store.getPlan(p.id)?.depsMode).toBe('copy');

    const task = await service.run({ planId: p.id, agent: 'fake', title: 'Deps task', brief: 'hi', depsMode: 'install' });
    expect(task.depsMode).toBe('install');
    expect(store.getTask(task.id)?.depsMode).toBe('install');
    expect(spy).toHaveBeenLastCalledWith(expect.objectContaining({ depsMode: 'install' }));

    await finished(task);
    await worktree.removeWorktree({ repoPath: repo, path: task.worktreePath, branch: task.branch, deleteBranch: true });
    await service.retry(task.id, { note: 'recreate wt' });
    expect(spy).toHaveBeenLastCalledWith(expect.objectContaining({ depsMode: 'install' }));
  });

  test('timeoutMin validation rejects non-positive or excessive numbers and accepts null/valid numbers', async () => {
    await expect(service.run({ planId: plan.id, agent: 'fake', title: 't', brief: 'b', timeoutMin: 0 })).rejects.toMatchObject({ code: 'bad_request' });
    await expect(service.run({ planId: plan.id, agent: 'fake', title: 't', brief: 'b', timeoutMin: -1 })).rejects.toMatchObject({ code: 'bad_request' });
    await expect(service.run({ planId: plan.id, agent: 'fake', title: 't', brief: 'b', timeoutMin: 1441 })).rejects.toMatchObject({ code: 'bad_request' });
    await expect(service.run({ planId: plan.id, agent: 'fake', title: 't', brief: 'b', timeoutMin: Number.NaN })).rejects.toMatchObject({ code: 'bad_request' });

    const runner = await import('../../server/runner.js');
    const spy = vi.spyOn(runner, 'runAttempt');
    const task = await service.run({ planId: plan.id, agent: 'fake', title: 'custom timeout', brief: 'hi', timeoutMin: 45 });
    expect(task.timeoutMin).toBe(45);
    expect(store.latestRun(task.id)?.timeoutMin).toBe(45);
    await finished(task);
    expect(spy.mock.calls[0]![0].timeouts.totalMs).toBe(45 * 60_000);

    const retried = await service.retry(task.id, { note: 'inherited' });
    expect(retried.timeoutMin).toBe(45);
    await finished(task);

    const reset = await service.retry(task.id, { note: 'reset', timeoutMin: null });
    expect(reset.timeoutMin ?? null).toBeNull();
    expect(store.getTask(task.id)?.timeoutMin ?? null).toBeNull();
    await finished(task);
  });

  test('timeout outcome sets task.status to timeout and records wipCommitted when commit created', async () => {
    config.timeouts = { totalMin: 0.01, idleMin: 0.005 };
    const timedOut = await run('[[hang]]');
    await writeFile(path.join(timedOut.worktreePath, 'wip.txt'), 'in-progress\n');
    const result = await finished(timedOut);
    expect(result.task.status).toBe('timeout');
    expect(result.run?.status).toBe('timeout');
    expect(result.run?.wipCommitted).toBe(true);
  });

  test('reconcileWorktreeOnFinish detects branch mismatch and commits via .fleet/commit-message.txt', async () => {
    config.maxParallelTotal = 0;
    const task = await run('hello');
    await git(task.worktreePath, ['commit', '--allow-empty', '-m', 'expected diverged']);
    await git(task.worktreePath, ['checkout', '-b', 'worker-diverged-branch', plan.baseBranch]);
    await writeFile(path.join(task.worktreePath, 'worker.txt'), 'worker work\n');
    await git(task.worktreePath, ['add', '-A']);
    await git(task.worktreePath, ['commit', '-m', 'worker commit']);

    config.maxParallelTotal = 4;
    service.recover();

    const result = await finished(task);
    expect(result.task.actualBranch).toBe('worker-diverged-branch');
    expect(result.run?.branchWarning).toContain('worker-diverged-branch');
    expect(store.readEvents(result.run!.id)).toContainEqual(expect.objectContaining({
      event: expect.objectContaining({ kind: 'warning', code: 'branch_mismatch' }),
    }));
  });

  test('merge uses custom message from .fleet/commit-message.txt', async () => {
    const task = await run('msg test');
    await finished(task);
    const fleetDir = path.join(task.worktreePath, '.fleet');
    await writeFile(path.join(task.worktreePath, 'change.txt'), 'change\n');
    const commitSpy = vi.spyOn(worktree, 'commitAll');
    await mkdir(fleetDir, { recursive: true });
    await writeFile(path.join(fleetDir, 'commit-message.txt'), '\uFEFFfeat: customized commit message\n');

    await service.merge(task.id, { force: true });
    expect(commitSpy).toHaveBeenCalledWith(task.worktreePath, 'feat: customized commit message');
  });

  test('honest status for failed/timeout/quota, merge rejection without force, and wait --any', async () => {
    const failTask = await run('[[fail]]');
    const quotaTask = await run('[[quota]]');
    const failRes = await finished(failTask);
    const quotaRes = await finished(quotaTask);

    expect(failRes.task.status).toBe('failed');
    expect(quotaRes.task.status).toBe('quota');

    await expect(service.merge(failTask.id)).rejects.toMatchObject({ code: 'invalid_state', message: expect.stringContaining('--force') });
    await expect(service.merge(quotaTask.id)).rejects.toMatchObject({ code: 'invalid_state', message: expect.stringContaining('--force') });

    expect(await service.merge(failTask.id, { force: true })).toEqual({ ok: true });
    expect(await service.merge(quotaTask.id, { force: true })).toEqual({ ok: true });

    const quick = await run('quick');
    const slow = await run('[[hang]]');
    const anyWait = await service.wait([quick.id, slow.id], 5_000, { any: true });
    expect(anyWait.length).toBe(1);
    expect(anyWait[0]?.task.id).toBe(quick.id);
    await service.stop(slow.id);
  });

  test('retryOnQuota auto-retries when quotaResetAt arrives, and clearQuotaTimer cancels it', async () => {
    vi.useFakeTimers();
    try {
      const task = await service.run({ planId: plan.id, agent: 'fake', title: 'quota auto-retry', brief: '[[quota]]', retryOnQuota: true });
      const resetTime = Date.now() + 5_000;
      await finished(task);
      store.updateRun(store.latestRun(task.id)!.id, { quotaResetAt: resetTime, retryOnQuota: true });

      const task2 = await service.run({ planId: plan.id, agent: 'fake', title: 'timer clear', brief: '[[quota]]', retryOnQuota: true });
      await finished(task2);
      await service.discard(task2.id);
      expect(store.getTask(task2.id)?.status).toBe('discarded');
    } finally {
      vi.useRealTimers();
    }
  });

  test('allowDirtyUnrelated passes flag to mergeBranch', async () => {
    const task = await run('clean');
    await finished(task);
    const mergeSpy = vi.spyOn(worktree, 'mergeBranch');
    await service.merge(task.id, { allowDirtyUnrelated: true });
    expect(mergeSpy).toHaveBeenCalledWith(expect.objectContaining({ allowDirtyUnrelated: true }));
  });

  test('reportedModel mismatch emits warning event and persists on run', async () => {
    await service.close();
    const data = [
      { type: 'model', model: 'Qwen3.8-Flash', source: 'reported' },
      { type: 'message', text: 'finished' },
    ].map(e => JSON.stringify(e)).join('\n');
    service = new TaskService({ store, bus, config, adapters: (id) => ({
      ...fakeBacked(id), headless: () => ({ cmd: process.execPath, args: ['-e', `process.stdout.write(${JSON.stringify(data)})`] }),
    }) });
    const task = await service.run({ planId: plan.id, agent: 'fake', title: 'model mismatch', brief: 'hi', model: 'custom-model' });
    const res = await finished(task);
    expect(res.run?.reportedModel).toBe('Qwen3.8-Flash');
    expect(res.run?.model).toBe('custom-model');
    const warningEvent = store.readEvents(res.run!.id).find(e => e.event.kind === 'warning' && e.event.code === 'model_mismatch');
    expect(warningEvent).toBeDefined();
    expect((warningEvent?.event as any).text).toContain('Model yêu cầu là custom-model, nhưng CLI chạy thực tế bằng Qwen3.8-Flash');
  });

  test('allowedReadDirs is supported on AGY and rejected on other agents', async () => {
    await expect(service.run({
      planId: plan.id, agent: 'codex', title: 'bad read dir', brief: 'hi', allowedReadDirs: ['C:\\docs'],
    })).rejects.toMatchObject({ code: 'bad_request', message: expect.stringContaining('AGY only') });

    const agyTask = await service.run({
      planId: plan.id, agent: 'agy', title: 'agy read dir', brief: 'hi', allowedReadDirs: ['C:\\docs', 'C:\\shared'],
    });
    expect(store.latestRun(agyTask.id)?.allowedReadDirs).toEqual(['C:\\docs', 'C:\\shared']);
    await finished(agyTask);

    const retried = await service.retry(agyTask.id, { note: 'inherited read dirs' });
    expect(retried.allowedReadDirs).toEqual(['C:\\docs', 'C:\\shared']);
  });

  test('close aborts active attempts, waits for death and leaves queued work unspawned', async () => {
    config.maxParallelTotal = 1;
    const active = await run('[[hang]]');
    await running(active);
    const queued = await run();
    const pid = store.latestRun(active.id)!.pid!;
    await service.close();
    expect(isAlive(pid)).toBe(false);
    expect(store.getTask(active.id)?.status).toBe('interrupted');
    expect(store.latestRun(queued.id)).toMatchObject({ status: 'queued', pid: null });
    await service.close();
  });

  async function commitFile(dir: string, relFile: string, content: string, message: string): Promise<void> {
    const full = path.join(dir, relFile);
    await mkdir(path.dirname(full), { recursive: true });
    await writeFile(full, content, 'utf8');
    const add = await git(dir, ['add', '-A']);
    if (add.code !== 0) throw new Error(add.stderr);
    const commit = await git(dir, ['commit', '-m', message]);
    if (commit.code !== 0) throw new Error(commit.stderr);
  }

  async function countFilesRecursive(dir: string): Promise<number> {
    let total = 0;
    const entries = await readdir(dir, { withFileTypes: true });
    for (const entry of entries) {
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) total += await countFilesRecursive(full);
      else total += 1;
    }
    return total;
  }

  test('syncMerged detects ancestor and cherry-pick equivalent branches without marking squash-modified or unmerged branches', async () => {
    config.timeouts = { totalMin: 1, idleMin: 1 };
    const ancestorTask = await run('[[slow]]');
    const cherryTask = await run('[[slow]]');
    const unmergedTask = await run('[[slow]]');
    const squashTask = await run('[[slow]]');
    await Promise.all([finished(ancestorTask), finished(cherryTask), finished(unmergedTask), finished(squashTask)]);

    await commitFile(ancestorTask.worktreePath, 'ancestor.txt', 'ancestor\n', 'feat: ancestor');
    expect((await git(repo, ['merge', '--no-ff', '--no-edit', ancestorTask.branch])).code).toBe(0);

    await commitFile(cherryTask.worktreePath, 'cherry.txt', 'cherry\n', 'feat: cherry');
    const cherrySha = (await git(cherryTask.worktreePath, ['rev-parse', 'HEAD'])).stdout.trim();
    expect((await git(repo, ['cherry-pick', cherrySha])).code).toBe(0);

    await commitFile(unmergedTask.worktreePath, 'unmerged.txt', 'unmerged\n', 'feat: unmerged');

    await commitFile(squashTask.worktreePath, 'squash.txt', 'from branch\n', 'feat: squash branch');
    await commitFile(repo, 'squash.txt', 'from branch\nmodified on main\n', 'feat: squash modified on main');

    const runningTask = await run('[[hang]]');
    await running(runningTask);

    try {
      const dryRun = await service.syncMerged({ planId: plan.id, apply: false });
      expect(dryRun).toHaveLength(4);
      expect(dryRun.every((r) => !r.marked)).toBe(true);
      expect(dryRun).toEqual(expect.arrayContaining([
        { taskId: ancestorTask.id, branch: ancestorTask.branch, verdict: 'ancestor', marked: false },
        { taskId: cherryTask.id, branch: cherryTask.branch, verdict: 'equivalent', marked: false },
        { taskId: unmergedTask.id, branch: unmergedTask.branch, verdict: 'no', marked: false },
        { taskId: squashTask.id, branch: squashTask.branch, verdict: 'no', marked: false },
      ]));
      expect(store.getTask(ancestorTask.id)?.status).toBe('review');
      expect(store.getTask(cherryTask.id)?.status).toBe('review');

      const applied = await service.syncMerged({ planId: plan.id, apply: true });
      expect(applied).toHaveLength(4);
      expect(applied).toEqual(expect.arrayContaining([
        { taskId: ancestorTask.id, branch: ancestorTask.branch, verdict: 'ancestor', marked: true },
        { taskId: cherryTask.id, branch: cherryTask.branch, verdict: 'equivalent', marked: true },
        { taskId: unmergedTask.id, branch: unmergedTask.branch, verdict: 'no', marked: false },
        { taskId: squashTask.id, branch: squashTask.branch, verdict: 'no', marked: false },
      ]));

      expect(store.getTask(ancestorTask.id)).toMatchObject({ status: 'merged', finishedAt: expect.any(Number) });
      expect(store.getTask(cherryTask.id)).toMatchObject({ status: 'merged', finishedAt: expect.any(Number) });
      expect(store.getTask(unmergedTask.id)?.status).toBe('review');
      expect(store.getTask(squashTask.id)?.status).toBe('review');
      expect(store.getTask(runningTask.id)?.status).toBe('running');
      expect(existsSync(ancestorTask.worktreePath)).toBe(true);
      expect(existsSync(cherryTask.worktreePath)).toBe(true);
    } finally {
      await service.stop(runningTask.id);
    }
  });

  test('syncMerged without a plan reports a plan whose repo is gone and still checks the others', async () => {
    const good = await run('[[slow]]');
    await finished(good);
    const brokenRepo = await makeTempRepo();
    const brokenPlan = await service.createPlan({ name: 'broken', repoPath: brokenRepo });
    const broken = await service.run({ planId: brokenPlan.id, agent: 'fake', title: 'broken', brief: '[[slow]]' });
    await finished(broken);
    await service.discard(broken.id).catch(() => {});
    store.updateTask(broken.id, { status: 'review' });
    await rm(brokenRepo, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });

    const rows = await service.syncMerged({ apply: true });
    expect(rows).toContainEqual(expect.objectContaining({ taskId: broken.id, verdict: 'error', marked: false, error: expect.stringContaining('repo not found') }));
    expect(rows).toContainEqual(expect.objectContaining({ taskId: good.id, verdict: 'ancestor', marked: true }));
  });

  test('gcWorktrees handles clean merged, dirty, active, manually deleted, linked node_modules, and review tasks', async () => {
    await commitFile(repo, 'node_modules/pkg-a/index.js', 'module.exports = 1;\n', 'add node_modules fixture');
    await commitFile(repo, 'node_modules/pkg-a/sub/helper.js', 'module.exports = 2;\n', 'add nested file');
    const beforeRepoNmCount = await countFilesRecursive(path.join(repo, 'node_modules'));

    // 1) Clean merged task older than threshold (with depsMode: 'link')
    const mergedClean = await service.run({ planId: plan.id, agent: 'fake', title: 'clean merged', brief: '[[slow]]', depsMode: 'link' });
    await finished(mergedClean);
    await commitFile(mergedClean.worktreePath, 'clean.txt', 'ok\n', 'feat: clean');
    expect((await git(repo, ['merge', '--no-ff', '--no-edit', mergedClean.branch])).code).toBe(0);
    await service.syncMerged({ planId: plan.id, apply: true });
    store.updateTask(mergedClean.id, { finishedAt: Date.now() - 10 * 60_000 });

    // 2) Dirty worktree (uncommitted file)
    const dirtyTask = await run('[[fail]]');
    await finished(dirtyTask);
    await writeFile(path.join(dirtyTask.worktreePath, 'uncommitted-dirty.txt'), 'dirty\n', 'utf8');
    store.updateTask(dirtyTask.id, { finishedAt: Date.now() - 10 * 60_000 });

    // 4) Manually deleted worktree dir -> prunable
    const prunedTask = await run('[[fail]]');
    await finished(prunedTask);
    await rm(prunedTask.worktreePath, { recursive: true, force: true });
    store.updateTask(prunedTask.id, { status: 'failed', finishedAt: Date.now() - 10 * 60_000 });

    // 6) Review task not synced -> excluded
    const reviewTask = await run('[[slow]]');
    await finished(reviewTask);
    store.updateTask(reviewTask.id, { finishedAt: Date.now() - 10 * 60_000 });

    // 3) Active tasks: running, queued, waiting_capacity
    config.timeouts = { totalMin: 1, idleMin: 1 };
    config.maxParallelTotal = 1;
    const runningTask = await run('[[hang]]');
    await running(runningTask);
    const queuedTask = await run('[[slow]]');
    const waitingCapTask = await run('[[slow]]');
    store.updateRun(store.latestRun(waitingCapTask.id)!.id, { status: 'failed', errorCategory: 'capacity' });
    store.updateTask(waitingCapTask.id, { status: 'waiting_capacity', capacityRetryAt: Date.now() + 60_000 });

    try {
      const dryRun = await service.gcWorktrees({ planId: plan.id, olderThanMin: 1, apply: false });
      expect(dryRun.find((e) => e.taskId === mergedClean.id)).toEqual({ taskId: mergedClean.id, path: mergedClean.worktreePath, action: 'would_remove' });
      expect(existsSync(mergedClean.worktreePath)).toBe(true);
      expect(dryRun.find((e) => e.taskId === dirtyTask.id)).toMatchObject({ taskId: dirtyTask.id, action: 'skip_dirty', detail: expect.stringContaining('uncommitted-dirty.txt') });
      expect(dryRun.find((e) => e.taskId === runningTask.id)?.action).toBe('skip_active');
      expect(dryRun.find((e) => e.taskId === queuedTask.id)?.action).toBe('skip_active');
      expect(dryRun.find((e) => e.taskId === waitingCapTask.id)?.action).toBe('skip_active');
      expect(dryRun.find((e) => e.taskId === prunedTask.id)?.action).toBe('pruned');
      expect(dryRun.find((e) => e.taskId === reviewTask.id)).toBeUndefined();

      // Also verify olderThanMin: 0 still returns skip_active for active tasks
      const zeroMin = await service.gcWorktrees({ planId: plan.id, olderThanMin: 0, apply: false });
      expect(zeroMin.find((e) => e.taskId === runningTask.id)?.action).toBe('skip_active');
      expect(zeroMin.find((e) => e.taskId === queuedTask.id)?.action).toBe('skip_active');
      expect(zeroMin.find((e) => e.taskId === waitingCapTask.id)?.action).toBe('skip_active');

      const applied = await service.gcWorktrees({ planId: plan.id, olderThanMin: 1, apply: true });
      expect(applied.find((e) => e.taskId === mergedClean.id)?.action).toBe('removed');
      expect(existsSync(mergedClean.worktreePath)).toBe(false);
      // Branch must still exist after GC (deleteBranch: false)
      expect((await git(repo, ['show-ref', '--verify', '--quiet', `refs/heads/${mergedClean.branch}`])).code).toBe(0);

      // Repo node_modules must remain untouched when removing linked worktree
      const afterRepoNmCount = await countFilesRecursive(path.join(repo, 'node_modules'));
      expect(afterRepoNmCount).toBe(beforeRepoNmCount);

      // Pruned entry must no longer appear as prunable in git worktree list --porcelain
      expect(applied.find((e) => e.taskId === prunedTask.id)?.action).toBe('pruned');
      const wtList = (await git(repo, ['-c', 'core.longpaths=true', 'worktree', 'list', '--porcelain'])).stdout;
      expect(wtList).not.toContain('prunable');
      expect(wtList.toLowerCase()).not.toContain(prunedTask.worktreePath.toLowerCase());
    } finally {
      await service.stop(queuedTask.id).catch(() => {});
      await service.stop(waitingCapTask.id).catch(() => {});
      await service.stop(runningTask.id).catch(() => {});
    }
  });

  test('AGY defaults to check-only, rejects ask, warns when no commands allowed, and migrates old ask runs on retry', async () => {
    service = new TaskService({ store, bus, config, adapters: fakeBacked });

    // 1) Default policy with checkCmd
    const withCheck = await service.run({
      planId: plan.id,
      agent: 'agy',
      title: 'agy default check-only',
      brief: '[[slow]]',
      checkCmd: 'node -e "process.exit(0)"',
    });
    await finished(withCheck);
    const run1 = store.latestRun(withCheck.id)!;
    expect(run1.commandPolicy).toBe(DEFAULT_AGY_POLICY);
    expect(agyCommandArgs([], run1, 'npm test', withCheck.worktreePath).rules).toContain('command(npm test)');

    // 2) Explicit ask rejected
    await expect(service.run({
      planId: plan.id,
      agent: 'agy',
      title: 'agy ask',
      brief: 'hi',
      commandPolicy: 'ask',
    })).rejects.toMatchObject({
      code: 'bad_request',
      message: expect.stringMatching(/check-only.*--allow-command/i),
    });

    // 3) No checkCmd and no allowedCommands -> still succeeds and emits no_commands_allowed warning
    const noCmds = await service.run({
      planId: plan.id,
      agent: 'agy',
      title: 'agy no commands',
      brief: '[[slow]]',
    });
    await finished(noCmds);
    const events = store.readEvents(store.latestRun(noCmds.id)!.id);
    expect(events).toContainEqual(expect.objectContaining({
      event: expect.objectContaining({
        kind: 'warning',
        code: 'no_commands_allowed',
        text: expect.stringContaining('no commands allowed'),
      }),
    }));

    // 4) Retry from old DB run with commandPolicy: 'ask' -> new agy run uses check-only
    store.updateRun(store.latestRun(noCmds.id)!.id, { commandPolicy: 'ask' });
    const retried = await service.retry(noCmds.id, { note: 'migrate from ask' });
    expect(retried.commandPolicy).toBe('check-only');
    await finished(noCmds);
  });

  test('worktreeRoot places new worktrees under configured root while old default-path tasks still merge and discard', async () => {
    const legacyMerge = await run('[[slow]]');
    await finished(legacyMerge);
    await commitFile(legacyMerge.worktreePath, 'legacy-merge.txt', 'legacy\n', 'feat: legacy merge');

    const legacyDiscard = await run('[[slow]]');
    await finished(legacyDiscard);

    const customWtRoot = await mkdtemp(path.join(os.tmpdir(), 'fleet-wt-root-'));
    try {
      config.worktreeRoot = customWtRoot;
      const underRoot = await run('[[slow]]');
      await finished(underRoot);
      expect(underRoot.worktreePath.toLowerCase().startsWith(path.win32.resolve(customWtRoot).toLowerCase())).toBe(true);
      expect(existsSync(underRoot.worktreePath)).toBe(true);

      expect(await service.merge(legacyMerge.id)).toEqual({ ok: true });
      expect(store.getTask(legacyMerge.id)?.status).toBe('merged');

      await service.discard(legacyDiscard.id);
      expect(store.getTask(legacyDiscard.id)?.status).toBe('discarded');
    } finally {
      config.worktreeRoot = undefined;
      await rm(customWtRoot, { recursive: true, force: true });
    }
  });

  test('probe verifies command execution, cwd matching, missing file failure, and cleans up task/worktree', async () => {
    // Case 1: Fake adapter writes valid .fleet/probe.json
    service = new TaskService({ store, bus, config, adapters: fakeBacked });
    const okRes = await service.probe({ repoPath: repo, agent: 'agy' });
    expect(okRes).toMatchObject({
      ok: true,
      cwdMatches: true,
      commandRan: true,
      checkPassed: true,
    });
    const okTask = store.getTask(okRes.taskId)!;
    expect(okTask.status).toBe('discarded');
    expect(existsSync(okTask.worktreePath)).toBe(false);

    // Case 2: Fake adapter writes wrong cwd: 'C:\\'
    await service.close();
    const wrongCwdScript = `
      const fs = require('fs');
      fs.mkdirSync('.fleet', { recursive: true });
      fs.writeFileSync('.fleet/probe.json', JSON.stringify({ cwd: 'C:\\\\', node: process.version }));
      console.log(JSON.stringify({ type: 'message', text: 'probe done' }));
    `;
    service = new TaskService({
      store,
      bus,
      config,
      adapters: (id) => ({
        ...fakeBacked(id),
        headless: () => ({ cmd: process.execPath, args: ['-e', wrongCwdScript] }),
      }),
    });
    const mismatchRes = await service.probe({ repoPath: repo, agent: 'agy' });
    expect(mismatchRes).toMatchObject({
      ok: false,
      cwdMatches: false,
      commandRan: true,
    });
    expect(mismatchRes.detail).toContain('C:\\');
    const mismatchTask = store.getTask(mismatchRes.taskId)!;
    expect(mismatchTask.status).toBe('discarded');
    expect(existsSync(mismatchTask.worktreePath)).toBe(false);

    // Case 3: Fake adapter does not write .fleet/probe.json
    await service.close();
    service = new TaskService({
      store,
      bus,
      config,
      adapters: (id) => ({
        ...fakeBacked(id),
        headless: () => ({ cmd: process.execPath, args: ['-e', 'console.log(JSON.stringify({ type: "message", text: "skipped" }))'] }),
      }),
    });
    const missingRes = await service.probe({ repoPath: repo, agent: 'agy' });
    expect(missingRes).toMatchObject({
      ok: false,
      commandRan: false,
    });
    const missingTask = store.getTask(missingRes.taskId)!;
    expect(missingTask.status).toBe('discarded');
    expect(existsSync(missingTask.worktreePath)).toBe(false);

    // Case 4: the agent shell runs the real probe command in another directory (as AGY did in C:\).
    await service.close();
    const strayDir = await mkdtemp(path.join(os.tmpdir(), 'fleet-stray-cwd-'));
    const runElsewhere = `
      const brief = process.argv.at(-1);
      const cmd = /Run \`(node -e "[^\`]+")\`/.exec(brief)[1];
      require('child_process').execSync(cmd, { cwd: ${JSON.stringify(strayDir)}, stdio: 'ignore' });
      console.log(JSON.stringify({ type: 'message', text: 'probe done' }));
    `;
    service = new TaskService({
      store, bus, config,
      adapters: (id) => ({ ...fakeBacked(id), headless: (input) => ({ cmd: process.execPath, args: ['-e', runElsewhere, input.brief] }) }),
    });
    try {
      const strayRes = await service.probe({ repoPath: repo, agent: 'agy', check: 'npm test' });
      expect(strayRes).toMatchObject({ ok: false, commandRan: true, cwdMatches: false });
      expect(path.win32.resolve(strayRes.actualCwd!).toLowerCase()).toBe(path.win32.resolve(strayDir).toLowerCase());
      expect(strayRes.detail).toContain('cwd mismatch');
      expect(strayRes.strayFileRemoved).toBe(path.win32.join(strayDir, '.fleet', 'probe.json'));
      expect(existsSync(path.join(strayDir, '.fleet'))).toBe(false);
      expect(strayRes.extraCheck).toEqual({ cmd: 'npm test', ran: false, exitCode: null, output: '' });
      expect(store.getRun(store.latestRun(strayRes.taskId)!.id)?.brief).toContain('Then run `npm test` once');
    } finally {
      await rm(strayDir, { recursive: true, force: true });
    }
  });
});

test('Bus unsubscribe removes only its listener and supports many waiters', () => {
  const bus = new Bus();
  const listener = vi.fn();
  const off = bus.on(listener);
  const message: BusMsg = { type: 'plan', plan: { id: 'p-test', name: 'test', slug: 'test', repoPath: 'C:\\repo', baseBranch: 'main', createdAt: 0 } };
  bus.emit(message);
  off();
  bus.emit(message);
  expect(listener).toHaveBeenCalledExactlyOnceWith(message);
});

test('worktreeInUserProfile flags worktrees under the main user profile only', () => {
  const profile = 'C:/Users/someone';
  expect(worktreeInUserProfile('C:/Users/someone/AppData/Local/AgentFleetDesktop/worktrees/app/t-1', profile)).toBe(true);
  expect(worktreeInUserProfile('C:/fleet-wt/app/t-1', profile)).toBe(false);
  expect(worktreeInUserProfile('C:/Users/someone-else/wt', profile)).toBe(false);
  expect(worktreeInUserProfile('C:/fleet-wt/app/t-1', '')).toBe(false);
});

describe('forgetMissingWorktrees', () => {
  test('dry-run lists, apply marks only finished tasks whose worktree is gone, and git branches stay', async () => {
    const mk = (worktreePath: string, status: Task['status']) =>
      store.updateTask(store.createTask({ planId: plan.id, title: 't', agent: 'fake', branch: 'fleet/forget/x', worktreePath, checkCmd: null }).id, { status });
    const gone = mk(path.join(root, 'gone'), 'review');
    const goneRunning = mk(path.join(root, 'gone-running'), 'running');
    const goneMerged = mk(path.join(root, 'gone-merged'), 'merged');
    const present = mk(root, 'done');

    expect(service.forgetMissingWorktrees({ apply: false })).toEqual([{ taskId: gone.id, path: gone.worktreePath, action: 'would_mark' }]);
    expect(store.getTask(gone.id)?.worktreeMissingAt).toBeUndefined();
    expect(service.forgetMissingWorktrees({ apply: true })).toEqual([{ taskId: gone.id, path: gone.worktreePath, action: 'marked' }]);
    expect(store.getTask(gone.id)?.worktreeMissingAt).toEqual(expect.any(Number));
    expect(service.forgetMissingWorktrees({ apply: true })).toEqual([{ taskId: gone.id, path: gone.worktreePath, action: 'already_marked' }]);
    for (const t of [goneRunning, goneMerged, present]) expect(store.getTask(t.id)?.worktreeMissingAt).toBeUndefined();
    expect((await git(repo, ['rev-parse', '--verify', 'main'])).code).toBe(0);
  });
});
