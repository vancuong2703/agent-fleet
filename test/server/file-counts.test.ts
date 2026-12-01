import { mkdirSync } from 'node:fs';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import type { FastifyInstance } from 'fastify';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import type { TaskFileCountsResponse } from '../../shared/file-counts.js';
import type { Task, TaskStatus } from '../../shared/types.js';
import { buildServer } from '../../server/api.js';
import { Bus } from '../../server/bus.js';
import type { FleetConfig } from '../../server/config.js';
import { git } from '../../server/git.js';
import { files } from '../../server/paths.js';
import { TaskService } from '../../server/service.js';
import { FileCounts, MAX_CACHE_ENTRIES, MAX_DIFFS_PER_COLLECT } from '../../server/file-counts.js';
import { Store } from '../../server/store.js';
import * as worktree from '../../server/worktree.js';
import { createWorktree } from '../../server/worktree.js';
import { makeTempRepo } from '../helpers/repo.js';

const token = '0123456789abcdef0123456789abcdef';
const headers = { 'x-fleet-token': token };
let root: string;
let repo: string;
let worktreeRoot: string;
let store: Store;
let service: TaskService;
let app: FastifyInstance;
let planId: string;
const worktrees: string[] = [];

beforeEach(async () => {
  root = await mkdtemp(path.join(os.tmpdir(), 'fleet file-counts-'));
  vi.stubEnv('FLEET_DATA_DIR', root);
  repo = await makeTempRepo();
  worktreeRoot = await mkdtemp(path.join(os.tmpdir(), 'fleet counts worktrees-'));
  const agent = { bin: null, maxParallel: 2, extraArgs: [] };
  const config: FleetConfig = {
    port: 4500,
    agents: { codex: { ...agent }, qodercli: { ...agent }, agy: { ...agent }, opencode: { ...agent }, dsh: { ...agent } },
    maxParallelTotal: 4,
    timeouts: { totalMin: 1, idleMin: 1 },
  };
  await writeFile(files.config(), JSON.stringify(config));
  store = new Store(files.db());
  const bus = new Bus();
  service = new TaskService({ store, bus, config });
  app = buildServer({ service, store, bus, token });
  planId = store.createPlan({ name: 'counts', repoPath: repo, baseBranch: 'main' }).id;
});

afterEach(async () => {
  await app.close();
  await service.close();
  store.close();
  for (const wt of worktrees.splice(0)) await git(repo, ['worktree', 'remove', '--force', wt]);
  await git(repo, ['worktree', 'prune']);
  await rm(root, { recursive: true, force: true });
  await rm(path.dirname(repo), { recursive: true, force: true });
  await rm(worktreeRoot, { recursive: true, force: true });
  vi.restoreAllMocks();
  vi.unstubAllEnvs();
});

function get() {
  return app.inject({ url: '/api/tasks/file-counts', headers });
}

function makeTask(worktreePath: string, status: TaskStatus): Task {
  const task = store.createTask({ planId, title: 'counts', agent: 'fake', branch: 'unused', worktreePath, checkCmd: null });
  return store.updateTask(task.id, { status });
}

/** An existing directory standing in for a worktree when `diffWorktree` is mocked. */
function dir(name: string): string {
  const full = path.join(worktreeRoot, name);
  mkdirSync(full, { recursive: true });
  return full;
}

async function makeWorktree(id: string): Promise<string> {
  const wt = path.join(worktreeRoot, id);
  await createWorktree({ repoPath: repo, baseBranch: 'main', branch: `fleet/counts/${id}`, path: wt });
  worktrees.push(wt);
  return wt;
}

test('summarizes a review worktree with text and binary files as live', async () => {
  expect((await app.inject({ url: '/api/tasks/file-counts' })).statusCode).toBe(401);
  const wt = await makeWorktree('live');
  await writeFile(path.join(wt, 'README.md'), 'Changed line\n');
  await writeFile(path.join(wt, 'notes.txt'), 'a\nb\n');
  await writeFile(path.join(wt, 'image.png'), Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x00, 0x01]));
  const task = makeTask(wt, 'review');
  const response = await get();
  expect(response.statusCode).toBe(200);
  expect(response.json<TaskFileCountsResponse>().counts[task.id]).toEqual({
    files: 3, binary: 1, added: 3, removed: 1, at: expect.any(Number), source: 'live',
  });
});

test('merged and discarded tasks report their filesSnapshot', async () => {
  const merged = store.createTask({
    planId, title: 'merged', agent: 'fake', branch: 'b1', worktreePath: 'gone', checkCmd: null,
    filesSnapshot: [{ path: 'a.txt', added: 5, removed: 2 }, { path: 'b.png', added: 0, removed: 0, binary: true }],
    filesSnapshotAt: 1_700_000_000_000,
  });
  store.updateTask(merged.id, { status: 'merged', finishedAt: 1_700_000_000_100 });
  const discarded = store.createTask({
    planId, title: 'discarded', agent: 'fake', branch: 'b2', worktreePath: 'gone', checkCmd: null,
    filesSnapshot: [{ path: 'c.txt', added: 1, removed: 1 }], filesSnapshotAt: null,
  });
  store.updateTask(discarded.id, { status: 'discarded', finishedAt: 1_700_000_000_200 });
  const response = await get();
  expect(response.statusCode).toBe(200);
  const counts = response.json<TaskFileCountsResponse>().counts;
  expect(counts[merged.id]).toEqual({ files: 2, binary: 1, added: 5, removed: 2, at: 1_700_000_000_000, source: 'snapshot' });
  // No filesSnapshotAt: fall back to finishedAt.
  expect(counts[discarded.id]).toEqual({ files: 1, binary: 0, added: 1, removed: 1, at: 1_700_000_000_200, source: 'snapshot' });
});

test('merged without snapshot and tasks with a deleted worktree are omitted, not fatal', async () => {
  makeTask('gone', 'merged');
  const wt = await makeWorktree('deleted');
  const deleted = makeTask(wt, 'review');
  await rm(wt, { recursive: true, force: true });
  const log = vi.spyOn(console, 'error').mockImplementation(() => {});
  const diff = vi.spyOn(worktree, 'diffWorktree');
  const response = await get();
  expect(response.statusCode).toBe(200);
  expect(response.json<TaskFileCountsResponse>().counts).toEqual({});
  // Marked once in the DB with one summary line, never diffed or logged per task.
  expect(store.getTask(deleted.id)?.worktreeMissingAt).toEqual(expect.any(Number));
  expect(diff).not.toHaveBeenCalled();
  expect(log).toHaveBeenCalledTimes(1);
  expect(log).toHaveBeenCalledWith(expect.stringContaining('1 task(s) have no worktree'));
  await get();
  await get();
  expect(diff).not.toHaveBeenCalled();
  expect(log).toHaveBeenCalledTimes(1);
});

test('a missing worktree that comes back is unmarked and counted again', async () => {
  const wt = dir('comes-back');
  const task = makeTask(wt, 'review');
  store.updateTask(task.id, { worktreeMissingAt: 123 });
  vi.spyOn(worktree, 'diffWorktree').mockResolvedValue({ files: [{ path: 'a.ts', added: 1, removed: 0 }], patch: '' });
  const counts = (await get()).json<TaskFileCountsResponse>().counts;
  expect(counts[task.id]).toMatchObject({ files: 1, source: 'live' });
  expect(store.getTask(task.id)?.worktreeMissingAt).toBeUndefined();
});

test('finished tasks are diffed at most once per 30 minutes; snapshots win when the worktree is gone', async () => {
  const done = makeTask(dir('done'), 'done');
  const failedGone = makeTask('C:/no/such/worktree', 'failed');
  store.updateTask(failedGone.id, { filesSnapshot: [{ path: 'x.ts', added: 2, removed: 1 }], filesSnapshotAt: 5 });
  const diff = vi.spyOn(worktree, 'diffWorktree').mockResolvedValue({ files: [], patch: '' });
  const now = vi.spyOn(Date, 'now');
  now.mockReturnValue(1_000_000);
  const first = (await get()).json<TaskFileCountsResponse>().counts;
  expect(first[failedGone.id]).toMatchObject({ files: 1, source: 'snapshot' });
  expect(diff).toHaveBeenCalledTimes(1);
  now.mockReturnValue(1_000_000 + 20 * 60_000);
  await get();
  expect(diff).toHaveBeenCalledTimes(1);
  now.mockReturnValue(1_000_000 + 31 * 60_000);
  await get();
  expect(diff).toHaveBeenCalledTimes(2);
  expect(done.id).toBeTruthy();
});

test('one collect starts a bounded number of diffs and the rest catch up on later polls', async () => {
  for (let i = 0; i < MAX_DIFFS_PER_COLLECT + 5; i++) makeTask(dir(`many-${i}`), 'review');
  const diff = vi.spyOn(worktree, 'diffWorktree').mockResolvedValue({ files: [], patch: '' });
  const first = (await get()).json<TaskFileCountsResponse>().counts;
  expect(diff).toHaveBeenCalledTimes(MAX_DIFFS_PER_COLLECT);
  expect(Object.keys(first)).toHaveLength(MAX_DIFFS_PER_COLLECT);
  const second = (await get()).json<TaskFileCountsResponse>().counts;
  expect(diff).toHaveBeenCalledTimes(MAX_DIFFS_PER_COLLECT + 5);
  expect(Object.keys(second)).toHaveLength(MAX_DIFFS_PER_COLLECT + 5);
});

test('the cache never grows beyond its cap', async () => {
  const counts = new FileCounts(store, () => {});
  const total = MAX_CACHE_ENTRIES + 40;
  for (let i = 0; i < total; i++) makeTask(dir(`cap-${i}`), 'running');
  vi.spyOn(worktree, 'diffWorktree').mockResolvedValue({ files: [], patch: '' });
  for (let i = 0; i * MAX_DIFFS_PER_COLLECT < total + MAX_DIFFS_PER_COLLECT; i++) await counts.collect();
  expect(counts.cacheSize).toBeLessThanOrEqual(MAX_CACHE_ENTRIES);
}, 120_000);

test('consecutive calls reuse the cache; a status change recomputes', async () => {
  const wt = await makeWorktree('cache');
  await writeFile(path.join(wt, 'a.txt'), 'hello\n');
  const task = makeTask(wt, 'review');
  const diff = vi.spyOn(worktree, 'diffWorktree');
  const first = (await get()).json<TaskFileCountsResponse>().counts[task.id];
  const second = (await get()).json<TaskFileCountsResponse>().counts[task.id];
  expect(diff).toHaveBeenCalledTimes(1);
  expect(second).toEqual(first);
  store.updateTask(task.id, { status: 'running' });
  const third = (await get()).json<TaskFileCountsResponse>().counts[task.id];
  expect(diff).toHaveBeenCalledTimes(2);
  expect(third).toMatchObject({ files: 1, source: 'live' });
});

test('a new run invalidates the cached count', async () => {
  const task = makeTask(dir('unused'), 'review');
  const diff = vi.spyOn(worktree, 'diffWorktree').mockResolvedValue({ files: [], patch: '' });
  await get();
  expect(diff).toHaveBeenCalledTimes(1);
  store.createRun({ taskId: task.id, agent: 'fake', brief: '', note: null });
  await get();
  expect(diff).toHaveBeenCalledTimes(2);
});

test('running counts expire after 10s; settled counts after 5 minutes', async () => {
  const running = makeTask(dir('unused-running'), 'running');
  const review = makeTask(dir('unused-review'), 'review');
  const diff = vi.spyOn(worktree, 'diffWorktree').mockResolvedValue({ files: [], patch: '' });
  const now = vi.spyOn(Date, 'now');
  const t0 = 1_000_000;
  now.mockReturnValue(t0);
  await get();
  expect(diff).toHaveBeenCalledTimes(2);
  now.mockReturnValue(t0 + 11_000);
  const second = (await get()).json<TaskFileCountsResponse>().counts;
  expect(diff).toHaveBeenCalledTimes(3);
  expect(second[running.id]!.at).toBe(t0 + 11_000);
  expect(second[review.id]!.at).toBe(t0);
  now.mockReturnValue(t0 + 6 * 60_000);
  await get();
  expect(diff).toHaveBeenCalledTimes(5);
});

test('at most two worktree diffs run at once', async () => {
  let active = 0;
  let peak = 0;
  const diff = vi.spyOn(worktree, 'diffWorktree').mockImplementation(async () => {
    active += 1;
    peak = Math.max(peak, active);
    await new Promise(resolve => setTimeout(resolve, 20));
    active -= 1;
    return { files: [], patch: '' };
  });
  for (let i = 0; i < 5; i++) makeTask(dir(`unused-${i}`), 'review');
  const response = await get();
  expect(response.statusCode).toBe(200);
  expect(Object.keys(response.json<TaskFileCountsResponse>().counts)).toHaveLength(5);
  expect(diff).toHaveBeenCalledTimes(5);
  expect(peak).toBe(2);
});

test('/api/tasks/file-counts passes includePatch: false while /api/tasks/:id/diff returns full patch', async () => {
  const wt = await makeWorktree('patch-free');
  await writeFile(path.join(wt, 'README.md'), 'Changed line\n');
  const task = makeTask(wt, 'review');
  const diffSpy = vi.spyOn(worktree, 'diffWorktree');

  const countsRes = await get();
  expect(countsRes.statusCode).toBe(200);
  expect(countsRes.json<TaskFileCountsResponse>().counts[task.id]).toMatchObject({
    files: 1, added: 1, removed: 1, source: 'live',
  });
  expect(diffSpy).toHaveBeenCalledTimes(1);
  expect(diffSpy).toHaveBeenCalledWith(wt, 'main', { includePatch: false });

  const fullRes = await app.inject({ url: `/api/tasks/${task.id}/diff`, headers });
  expect(fullRes.statusCode).toBe(200);
  const fullBody = fullRes.json<{ files: Array<{ path: string }>; patch: string }>();
  expect(fullBody.files).toHaveLength(1);
  expect(fullBody.patch).toContain('Changed line');
  expect(diffSpy).toHaveBeenCalledTimes(2);
  expect(diffSpy).toHaveBeenLastCalledWith(wt, 'main', { includePatch: true });
});

test('sidecar cache hydrates a new server with 0 diffWorktree calls and invalidates on status or run change', async () => {
  const wt = await makeWorktree('sidecar');
  await writeFile(path.join(wt, 'README.md'), 'Sidecar line\n');
  const task = makeTask(wt, 'review');

  const firstRes = await get();
  expect(firstRes.statusCode).toBe(200);
  const firstCount = firstRes.json<TaskFileCountsResponse>().counts[task.id];
  expect(firstCount).toMatchObject({ files: 1, added: 1, removed: 1, source: 'live' });

  const sidecarRaw = await readFile(path.join(root, 'file-counts-node-cache.json'), 'utf8');
  const sidecar = JSON.parse(sidecarRaw) as { version: number; entries: Record<string, { key: string; count: unknown; savedAt: number }> };
  expect(sidecar.version).toBe(1);
  expect(sidecar.entries[task.id]).toBeDefined();

  await app.close();
  await service.close();
  const bus2 = new Bus();
  service = new TaskService({ store, bus: bus2, config: JSON.parse(await readFile(files.config(), 'utf8')) as FleetConfig });
  app = buildServer({ service, store, bus: bus2, token });

  const diffSpy = vi.spyOn(worktree, 'diffWorktree');
  const warmRes = await get();
  expect(warmRes.statusCode).toBe(200);
  expect(diffSpy).toHaveBeenCalledTimes(0);
  expect(warmRes.json<TaskFileCountsResponse>().counts[task.id]).toEqual(firstCount);

  store.updateTask(task.id, { status: 'failed' });
  const afterStatus = await get();
  expect(afterStatus.statusCode).toBe(200);
  expect(diffSpy).toHaveBeenCalledTimes(1);

  store.createRun({ taskId: task.id, agent: 'fake', brief: '', note: null });
  const afterRun = await get();
  expect(afterRun.statusCode).toBe(200);
  expect(diffSpy).toHaveBeenCalledTimes(2);
});