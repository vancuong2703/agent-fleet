import { afterEach, beforeEach, describe, expect, test } from 'vitest';
import { appendFileSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';

import { Store } from '../../server/store.js';
import { files } from '../../server/paths.js';
import type { Task } from '../../shared/types.js';
import type { ModelUsageDelta, QuotaSample } from '../../shared/model-data.js';
import { DatabaseSync } from 'node:sqlite';

let savedDataDir: string | undefined;
let dir: string;
let stores: Store[];

beforeEach(() => {
  savedDataDir = process.env.FLEET_DATA_DIR;
  dir = mkdtempSync(path.join(tmpdir(), 'fleet-task4-'));
  process.env.FLEET_DATA_DIR = dir;
  stores = [];
});

afterEach(() => {
  for (const store of stores) {
    try {
      store.close();
    } catch {
      /* already closed */
    }
  }
  if (savedDataDir === undefined) delete process.env.FLEET_DATA_DIR;
  else process.env.FLEET_DATA_DIR = savedDataDir;
  rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
});

function makeStore(): Store {
  const store = new Store(files.db());
  stores.push(store);
  return store;
}

test('streamed history preserves UTF-8 across chunks and skips torn JSON without loading arrays', () => {
  const store = makeStore();
  const runId = 'r-streamed';
  const events = [
    { runId, seq: 1, ts: 1, event: { kind: 'raw', stream: 'stdout', text: 'x'.repeat(65500) + 'Tiếng Việt 😀'.repeat(100) } },
    { runId, seq: 2, ts: 2, event: { kind: 'usage', inputTokens: 12 } },
  ];
  appendFileSync(files.log(runId), events.map(row => JSON.stringify(row)).join('\n') + '\n{"torn":');
  expect([...store.iterateEvents(runId)]).toEqual(events);
  expect([...store.iterateEvents('missing')]).toEqual([]);
  const partial = store.iterateEvents(runId);
  expect(partial.next().value).toEqual(events[0]); partial.return(undefined);
});

function newPlan(store: Store, name = 'Plan 1 – Việt') {
  return store.createPlan({
    name,
    repoPath: path.win32.join(dir, 'repo'),
    baseBranch: 'main',
  });
}

function newTask(store: Store, planId: string, checkCmd: string | null = null): Task {
  return store.createTask({
    planId,
    title: 'Sửa lỗi "đăng nhập"',
    agent: 'fake',
    branch: 'fleet/plan-1/t-1a2b',
    worktreePath: path.win32.join(dir, 'worktrees', 'repo', 't-1a2b'),
    checkCmd,
  });
}

test('upgrades a pre-policy database without losing history and persists new run permissions', () => {
  const initial = makeStore();
  const plan = newPlan(initial);
  const task = newTask(initial, plan.id);
  const oldRun = initial.createRun({ taskId: task.id, agent: 'agy', brief: 'old brief', note: null });
  initial.close();
  const legacy = new DatabaseSync(files.db());
  legacy.exec('ALTER TABLE runs DROP COLUMN commandPolicy; ALTER TABLE runs DROP COLUMN allowedCommands;');
  legacy.close();
  const reopened = makeStore();
  expect(reopened.getRun(oldRun.id)).toMatchObject({ brief: 'old brief', commandPolicy: 'ask', allowedCommands: [] });
  const approved = reopened.createRun({ taskId: task.id, agent: 'agy', brief: 'new brief', note: null, commandPolicy: 'check-only', allowedCommands: ['node check.cjs'] });
  expect(reopened.getRun(approved.id)).toMatchObject({ commandPolicy: 'check-only', allowedCommands: ['node check.cjs'] });
});

describe('plans', () => {
  test('createPlan fills id, slug and createdAt and round-trips', () => {
    const store = makeStore();
    const before = Date.now();
    const plan = store.createPlan({
      name: 'Plan 2 – Editor Việt',
      repoPath: 'C:\\repo with space',
      baseBranch: 'main',
    });

    expect(plan.id).toMatch(/^p-[0-9a-z]{6}$/);
    expect(plan.slug).toBe('plan-2-editor-viet');
    expect(plan.createdAt).toBeGreaterThanOrEqual(before);
    expect(store.getPlan(plan.id)).toEqual(plan);
    expect(store.listPlans()).toEqual([plan]);
    expect(store.getPlan('p-nope')).toBeUndefined();
  });

  test('listPlans returns every plan', () => {
    const store = makeStore();
    const a = newPlan(store, 'Alpha');
    const b = newPlan(store, 'Beta');

    expect(store.listPlans().map((p) => p.id).sort()).toEqual([a.id, b.id].sort());
  });
});

describe('tasks', () => {
  test('createTask defaults to queued with null finishedAt and round-trips null checkCmd', () => {
    const store = makeStore();
    const plan = newPlan(store);
    const task = newTask(store, plan.id);

    expect(task.id).toMatch(/^t-[0-9a-z]{6}$/);
    expect(task.status).toBe('queued');
    expect(task.finishedAt).toBeNull();
    expect(task.checkCmd).toBeNull();
    expect(store.getTask(task.id)).toEqual(task);
    expect(store.getTask('t-nope')).toBeUndefined();
  });

  test('createTask accepts an explicit id and a check command', () => {
    const store = makeStore();
    const plan = newPlan(store);
    const task = store.createTask({
      id: 't-7k2f',
      planId: plan.id,
      title: 'Toolbar',
      agent: 'codex',
      branch: 'fleet/plan-1/t-7k2f',
      worktreePath: 'C:\\wt\\t-7k2f',
      checkCmd: 'npm test',
    });

    expect(task.id).toBe('t-7k2f');
    expect(task.checkCmd).toBe('npm test');
    expect(store.getTask('t-7k2f')).toEqual(task);
  });

  test('listTasks filters by planId and by status', () => {
    const store = makeStore();
    const planA = newPlan(store, 'Alpha');
    const planB = newPlan(store, 'Beta');
    const a1 = newTask(store, planA.id);
    const a2 = newTask(store, planA.id);
    const b1 = newTask(store, planB.id);
    store.updateTask(a1.id, { status: 'done', finishedAt: 123 });

    expect(store.listTasks().map((t) => t.id).sort()).toEqual([a1.id, a2.id, b1.id].sort());
    expect(store.listTasks({ planId: planA.id }).map((t) => t.id).sort()).toEqual(
      [a1.id, a2.id].sort(),
    );
    expect(store.listTasks({ status: 'done' }).map((t) => t.id)).toEqual([a1.id]);
    expect(store.listTasks({ planId: planB.id, status: 'queued' }).map((t) => t.id)).toEqual([
      b1.id,
    ]);
    expect(store.listTasks({ planId: planA.id, status: 'merged' })).toEqual([]);
  });

  test('updateTask persists a partial patch and returns the updated row', () => {
    const store = makeStore();
    const plan = newPlan(store);
    const task = newTask(store, plan.id);

    const updated = store.updateTask(task.id, {
      status: 'taken_over',
      finishedAt: 456,
      checkCmd: 'npm run check',
    });

    expect(updated.status).toBe('taken_over');
    expect(updated.finishedAt).toBe(456);
    expect(updated.checkCmd).toBe('npm run check');
    expect(updated.title).toBe(task.title);
    expect(store.getTask(task.id)).toEqual(updated);
  });

  test('updateTask throws for an unknown task', () => {
    const store = makeStore();
    expect(() => store.updateTask('t-nope', { status: 'done' })).toThrow();
  });
});

describe('runs', () => {
  test('createRun starts queued with nulls and attempt 1', () => {
    const store = makeStore();
    const task = newTask(store, newPlan(store).id);

    const run = store.createRun({
      taskId: task.id,
      agent: 'fake',
      brief: 'Làm việc này',
      note: null,
    });

    expect(run.id).toMatch(/^r-[0-9a-z]{6}$/);
    expect(run.attempt).toBe(1);
    expect(run.status).toBe('queued');
    expect(run.note).toBeNull();
    expect(run.pid).toBeNull();
    expect(run.exitCode).toBeNull();
    expect(run.startedAt).toBeNull();
    expect(run.endedAt).toBeNull();
    expect(run.durationMs).toBeNull();
    expect(run.checkPassed).toBeNull();
    expect(run.inputTokens).toBeNull();
    expect(run.outputTokens).toBeNull();
    expect(run.costUsd).toBeNull();
    expect(run.finalMessage).toBeNull();
    expect(run.errorCategory).toBeNull();
    expect(run.sessionId).toBeNull();
    expect(store.getRun(run.id)).toEqual(run);
  });

  test('createRun twice yields attempts 1 and 2; latestRun returns attempt 2', () => {
    const store = makeStore();
    const task = newTask(store, newPlan(store).id);

    const first = store.createRun({ taskId: task.id, agent: 'fake', brief: 'one', note: null });
    const second = store.createRun({
      taskId: task.id,
      agent: 'codex',
      brief: 'two',
      note: 'thử lại',
    });

    expect(first.attempt).toBe(1);
    expect(second.attempt).toBe(2);
    expect(second.note).toBe('thử lại');
    expect(store.latestRun(task.id)?.id).toBe(second.id);
    expect(store.listRuns({ taskId: task.id }).map((r) => r.attempt)).toEqual([1, 2]);
  });

  test('attempt numbering is per task', () => {
    const store = makeStore();
    const plan = newPlan(store);
    const taskA = newTask(store, plan.id);
    const taskB = newTask(store, plan.id);

    store.createRun({ taskId: taskA.id, agent: 'fake', brief: 'a1', note: null });
    store.createRun({ taskId: taskA.id, agent: 'fake', brief: 'a2', note: null });
    const b1 = store.createRun({ taskId: taskB.id, agent: 'fake', brief: 'b1', note: null });

    expect(b1.attempt).toBe(1);
  });

  test('latestRun is undefined when a task has no runs', () => {
    const store = makeStore();
    const task = newTask(store, newPlan(store).id);
    expect(store.latestRun(task.id)).toBeUndefined();
  });

  test('updateRun round-trips checkPassed false and other nullable fields', () => {
    const store = makeStore();
    const task = newTask(store, newPlan(store).id);
    const run = store.createRun({ taskId: task.id, agent: 'fake', brief: 'brief', note: null });

    const updated = store.updateRun(run.id, {
      status: 'done',
      pid: null,
      exitCode: 0,
      startedAt: 1000,
      endedAt: 2500,
      durationMs: 1500,
      checkPassed: false,
      inputTokens: 12,
      outputTokens: 34,
      costUsd: 0.0125,
      finalMessage: 'Xong rồi — ✓',
      errorCategory: null,
      sessionId: 'ses-123',
    });

    expect(updated.checkPassed).toBe(false);
    expect(updated.status).toBe('done');
    expect(updated.exitCode).toBe(0);
    expect(updated.durationMs).toBe(1500);
    expect(updated.costUsd).toBeCloseTo(0.0125);
    expect(updated.finalMessage).toBe('Xong rồi — ✓');
    expect(updated.sessionId).toBe('ses-123');
    expect(store.getRun(run.id)).toEqual(updated);
  });

  test('updateRun stores true/false booleans and null checkPassed', () => {
    const store = makeStore();
    const task = newTask(store, newPlan(store).id);
    const run = store.createRun({ taskId: task.id, agent: 'fake', brief: 'b', note: null });

    expect(store.updateRun(run.id, { checkPassed: true }).checkPassed).toBe(true);
    expect(store.updateRun(run.id, { checkPassed: false }).checkPassed).toBe(false);
    expect(store.updateRun(run.id, { checkPassed: null }).checkPassed).toBeNull();
  });

  test('listRuns filters by taskId and status', () => {
    const store = makeStore();
    const plan = newPlan(store);
    const taskA = newTask(store, plan.id);
    const taskB = newTask(store, plan.id);
    const a1 = store.createRun({ taskId: taskA.id, agent: 'fake', brief: '1', note: null });
    const a2 = store.createRun({ taskId: taskA.id, agent: 'fake', brief: '2', note: null });
    const b1 = store.createRun({ taskId: taskB.id, agent: 'fake', brief: '3', note: null });
    store.updateRun(a2.id, { status: 'done' });

    expect(store.listRuns().map((r) => r.id).sort()).toEqual([a1.id, a2.id, b1.id].sort());
    expect(store.listRuns({ taskId: taskA.id }).map((r) => r.id)).toEqual([a1.id, a2.id]);
    expect(store.listRuns({ status: 'done' }).map((r) => r.id)).toEqual([a2.id]);
    expect(store.listRuns({ taskId: taskB.id, status: 'done' })).toEqual([]);
  });

  test('updateRun throws for an unknown run', () => {
    const store = makeStore();
    expect(() => store.updateRun('r-nope', { status: 'done' })).toThrow();
  });
});

describe('model data', () => {
  function usage(store: Store): ModelUsageDelta {
    const task = newTask(store, newPlan(store).id);
    const run = store.createRun({ taskId: task.id, agent: 'codex', brief: 'brief', note: null });
    return {
      runId: run.id, taskId: task.id, agent: 'codex', model: 'test-model', provider: null,
      day: '2026-11-09', inputTokens: null, cachedInputTokens: null, outputTokens: null,
      reasoningTokens: null, tokenSource: 'reported', credits: null, billable: null, creditSource: null,
    };
  }

  test('createRun with model persists it; without model returns null', () => {
    const store = makeStore();
    const task = newTask(store, newPlan(store).id);
    const selected = store.createRun({ taskId: task.id, agent: 'codex', brief: 'brief', note: null, model: 'test-model' });
    const defaulted = store.createRun({ taskId: task.id, agent: 'codex', brief: 'brief', note: null });
    const explicitNull = store.createRun({ taskId: task.id, agent: 'codex', brief: 'brief', note: null, model: null });
    expect(selected.model).toBe('test-model');
    expect(defaulted.model).toBeNull();
    expect(explicitNull.model).toBeNull();
    store.close();
    const reopened = makeStore();
    expect(reopened.getRun(selected.id)).toEqual(selected);
    expect(reopened.getRun(defaulted.id)).toEqual(defaulted);
  });

  test('addModelUsage upserts by (runId, model)', () => {
    const store = makeStore();
    const delta = usage(store);
    const before = Date.now();
    const first = store.addModelUsage({ ...delta, inputTokens: 10, cachedInputTokens: 2, reasoningTokens: 1 });
    expect(first).toEqual({ ...delta, inputTokens: 10, cachedInputTokens: 2, reasoningTokens: 1, updatedAt: expect.any(Number) });
    expect(first.updatedAt).toBeGreaterThanOrEqual(before);
    const second = store.addModelUsage({ ...delta, inputTokens: 5, cachedInputTokens: 3, outputTokens: 3, reasoningTokens: 2 });
    expect(second).toMatchObject({ inputTokens: 15, cachedInputTokens: 5, outputTokens: 3, reasoningTokens: 3 });
    expect(second.updatedAt).toBeGreaterThanOrEqual(first.updatedAt);
    expect(store.listModelUsage({})).toEqual([second]);

    const otherModel = store.addModelUsage({ ...delta, model: 'other-model', day: '2026-11-10' });
    const otherRun = store.addModelUsage({ ...usage(store), agent: 'agy', provider: 'test-provider', day: '2026-11-10' });
    expect(store.listModelUsage({})).toHaveLength(3);
    expect(store.listModelUsage({ runId: delta.runId })).toEqual([second, otherModel]);
    expect(store.listModelUsage({ taskId: delta.taskId })).toEqual([second, otherModel]);
    expect(store.listModelUsage({ agent: 'agy' })).toEqual([otherRun]);
    expect(store.listModelUsage({ sinceDay: '2026-11-10' })).toEqual([otherModel, otherRun]);
    expect(store.listModelUsage({ taskId: delta.taskId, agent: 'codex', sinceDay: '2026-11-10' })).toEqual([otherModel]);
    expect(store.listModelUsage({ runId: delta.runId, agent: 'agy' })).toEqual([]);
    store.close();
    expect(makeStore().listModelUsage({})).toEqual([second, otherModel, otherRun]);
  });

  test('addModelUsage keeps null when every delta is null', () => {
    const store = makeStore();
    const delta = usage(store);
    store.addModelUsage(delta);
    const second = store.addModelUsage(delta);
    expect(second).toMatchObject({ inputTokens: null, cachedInputTokens: null, outputTokens: null, reasoningTokens: null, credits: null, billable: null });
    store.addModelUsage({ ...delta, inputTokens: 0, outputTokens: 4 });
    expect(store.addModelUsage(delta)).toMatchObject({ inputTokens: 0, cachedInputTokens: null, outputTokens: 4, reasoningTokens: null, credits: null });
  });

  test('addModelUsage keeps first day', () => {
    const store = makeStore();
    const delta = usage(store);
    store.addModelUsage({ ...delta, day: '2026-11-09', inputTokens: 10 });
    store.addModelUsage({ ...delta, day: '2026-11-10', inputTokens: 5 });
    expect(store.listModelUsage({ runId: delta.runId })[0]).toMatchObject({ day: '2026-11-09', inputTokens: 15 });
    expect(store.listModelUsage({ sinceDay: '2026-11-10' })).toEqual([]);
  });

  test('addModelUsage sums credits; billable last-write-wins', () => {
    const store = makeStore();
    const delta = { ...usage(store), agent: 'qodercli' as const };
    store.addModelUsage({ ...delta, credits: 1.25, billable: true, creditSource: 'reported' });
    expect(store.addModelUsage({ ...delta, credits: 0.5, billable: false, creditSource: 'converted' }))
      .toMatchObject({ credits: 1.75, billable: false, creditSource: 'converted' });
    // A token-only delta must not erase what earlier deltas established.
    expect(store.addModelUsage(delta)).toMatchObject({ credits: 1.75, billable: false, creditSource: 'converted' });
    const last = store.addModelUsage({ ...delta, credits: 0, billable: true, creditSource: 'reported' });
    expect(last).toMatchObject({ credits: 1.75, billable: true, creditSource: 'reported' });
    expect(store.listModelUsage({})).toEqual([last]);
  });

  test('opening an old database migrates', () => {
    const legacyPath = path.join(dir, 'legacy.sqlite');
    const legacy = new DatabaseSync(legacyPath);
    legacy.exec(`CREATE TABLE runs (
      id TEXT PRIMARY KEY, taskId TEXT NOT NULL, attempt INTEGER NOT NULL, agent TEXT NOT NULL,
      brief TEXT NOT NULL, note TEXT, status TEXT NOT NULL, pid INTEGER, exitCode INTEGER,
      startedAt INTEGER, endedAt INTEGER, durationMs INTEGER, checkPassed INTEGER,
      inputTokens INTEGER, outputTokens INTEGER, costUsd REAL, finalMessage TEXT,
      errorCategory TEXT, sessionId TEXT
    );
    INSERT INTO runs (id, taskId, attempt, agent, brief, status, inputTokens)
    VALUES ('r-legacy', 't-legacy', 1, 'codex', 'old brief', 'done', 12);`);
    legacy.close();
    const store = new Store(legacyPath);
    stores.push(store);
    expect(store.listModelUsage({})).toEqual([]);
    expect(store.listQuotaSamples({ agent: 'codex', sinceMs: 0 })).toEqual([]);
    expect(store.getRun('r-legacy')).toMatchObject({ model: null, brief: 'old brief', inputTokens: 12 });
    const selected = store.createRun({ taskId: 't-legacy', agent: 'codex', brief: 'new brief', note: null, model: 'test-model' });
    expect(store.getRun(selected.id)).toMatchObject({ model: 'test-model', attempt: 2 });
    store.close();
    const reopened = new Store(legacyPath);
    stores.push(reopened);
    expect(reopened.getRun(selected.id)).toEqual(selected);
  });

  test('quota samples round-trip and filter by agent and sinceMs', () => {
    const store = makeStore();
    const delta = usage(store);
    const sample: Omit<QuotaSample, 'id'> = {
      runId: delta.runId, agent: 'codex', model: delta.model, group: 'test-group', window: '5h',
      beforeUsedPct: 10, afterUsedPct: 12.5, deltaPct: 2.5, tokens: 100,
      beforeAt: 100, afterAt: 200, resetAt: null, excluded: false, reason: null,
    };
    const old = store.addQuotaSample({ ...sample, beforeAt: 50, afterAt: 99 });
    const boundary = store.addQuotaSample(sample);
    const excluded = store.addQuotaSample({ ...sample, window: 'week', beforeAt: 200, afterAt: 300, resetAt: 250, excluded: true, reason: 'reset' });
    const other = store.addQuotaSample({ ...sample, agent: 'agy' });
    expect(new Set([old.id, boundary.id, excluded.id, other.id]).size).toBe(4);
    expect(boundary.id).toEqual(expect.any(String));
    expect(boundary.id.length).toBeGreaterThan(0);
    expect(boundary).toEqual({ ...sample, id: boundary.id });
    expect(store.listQuotaSamples({ agent: 'codex', sinceMs: 200 })).toEqual([boundary, excluded]);
    expect(store.listQuotaSamples({ agent: 'codex', sinceMs: 301 })).toEqual([]);
    expect(store.listQuotaSamples({ agent: 'agy', sinceMs: 0 })).toEqual([other]);
    store.close();
    expect(makeStore().listQuotaSamples({ agent: 'codex', sinceMs: 0 })).toEqual([old, boundary, excluded]);
  });
});

describe('events', () => {
  test('appendEvent assigns per-run seq starting at 1 and writes one JSON line each', () => {
    const store = makeStore();
    const task = newTask(store, newPlan(store).id);
    const runA = store.createRun({ taskId: task.id, agent: 'fake', brief: 'a', note: null });
    const runB = store.createRun({ taskId: task.id, agent: 'fake', brief: 'b', note: null });

    const before = Date.now();
    const first = store.appendEvent(runA.id, { kind: 'message', text: 'xin chào' });
    const second = store.appendEvent(runA.id, { kind: 'error', text: 'hỏng', category: 'agent' });
    const third = store.appendEvent(runA.id, { kind: 'status', status: 'running' });
    const other = store.appendEvent(runB.id, { kind: 'message', text: 'khác' });

    expect(first.seq).toBe(1);
    expect(second.seq).toBe(2);
    expect(third.seq).toBe(3);
    expect(other.seq).toBe(1);
    expect(first.runId).toBe(runA.id);
    expect(first.ts).toBeGreaterThanOrEqual(before);
    expect(first.event).toEqual({ kind: 'message', text: 'xin chào' });

    expect(store.readEvents(runA.id).map((e) => e.seq)).toEqual([1, 2, 3]);
    expect(store.readEvents(runB.id).map((e) => e.seq)).toEqual([1]);
  });

  test('readEvents supports afterSeq and tail', () => {
    const store = makeStore();
    const task = newTask(store, newPlan(store).id);
    const run = store.createRun({ taskId: task.id, agent: 'fake', brief: 'b', note: null });
    store.appendEvent(run.id, { kind: 'message', text: 'one' });
    store.appendEvent(run.id, { kind: 'message', text: 'two' });
    store.appendEvent(run.id, { kind: 'message', text: 'three' });

    expect(store.readEvents(run.id, { afterSeq: 1 }).map((e) => e.seq)).toEqual([2, 3]);
    expect(store.readEvents(run.id, { tail: 1 }).map((e) => e.seq)).toEqual([3]);
    expect(store.readEvents(run.id, { afterSeq: 1, tail: 1 }).map((e) => e.seq)).toEqual([3]);
    expect(store.readEvents(run.id, { afterSeq: 99 })).toEqual([]);
    expect(store.readEvents(run.id, { tail: 0 })).toEqual([]);
  });

  test('readEvents tail over a multi-chunk log with multibyte text and a torn last line equals a full read', () => {
    const store = makeStore();
    const task = newTask(store, newPlan(store).id);
    const run = store.createRun({ taskId: task.id, agent: 'fake', brief: 'b', note: null });
    for (let i = 0; i < 1500; i++) store.appendEvent(run.id, { kind: 'message', text: `dòng ${i} ✓ ${'é'.repeat(i % 40)}` });
    appendFileSync(files.log(run.id), '{"runId":"torn","seq":99');
    const all = store.readEvents(run.id);
    expect(all).toHaveLength(1500);
    for (const tail of [1, 2, 50, 700, 1500, 4000]) {
      expect(store.readEvents(run.id, { tail })).toEqual(all.slice(-tail));
    }
    expect(store.readEvents(run.id, { afterSeq: 1490, tail: 3 })).toEqual(all.slice(-3));
    expect(store.readEvents(run.id, { afterSeq: 1495, tail: 100 }).map(e => e.seq)).toEqual([1496, 1497, 1498, 1499, 1500]);
    expect(store.readEvents(run.id, { afterSeq: 5, tail: 2 }).map(e => e.seq)).toEqual([1499, 1500]);
  });

  test('readEvents returns [] when the run has no log file', () => {
    const store = makeStore();
    expect(store.readEvents('r-missing')).toEqual([]);
  });

  test('events with Vietnamese text round-trip byte-for-byte', () => {
    const store = makeStore();
    const task = newTask(store, newPlan(store).id);
    const run = store.createRun({ taskId: task.id, agent: 'fake', brief: 'b', note: null });
    const text = 'Sửa "lỗi" ở \'đây\'\nDòng 2 — ✓ 🚀';

    store.appendEvent(run.id, { kind: 'message', text });
    store.appendEvent(run.id, {
      kind: 'check',
      cmd: 'npm test',
      passed: false,
      output: 'LỖI: không tìm thấy tệp',
    });

    const events = store.readEvents(run.id);
    expect(events).toHaveLength(2);
    expect(events[0]!.event).toEqual({ kind: 'message', text });
    expect(events[1]!.event).toEqual({
      kind: 'check',
      cmd: 'npm test',
      passed: false,
      output: 'LỖI: không tìm thấy tệp',
    });
  });

  test('event seq continues from the log file after a new Store opens it', () => {
    const first = makeStore();
    const task = newTask(first, newPlan(first).id);
    const run = first.createRun({ taskId: task.id, agent: 'fake', brief: 'b', note: null });
    first.appendEvent(run.id, { kind: 'message', text: 'one' });
    first.appendEvent(run.id, { kind: 'message', text: 'two' });

    const second = makeStore();
    const third = second.appendEvent(run.id, { kind: 'message', text: 'three' });

    expect(third.seq).toBe(3);
    expect(second.readEvents(run.id).map((e) => e.seq)).toEqual([1, 2, 3]);
  });
});

describe('persistence', () => {
  test('a second Store on the same file sees data written by the first', () => {
    const first = makeStore();
    const plan = newPlan(first);
    const task = newTask(first, plan.id, 'npm test');
    const run = first.createRun({ taskId: task.id, agent: 'fake', brief: 'brief', note: null });
    first.updateTask(task.id, { status: 'running' });
    first.updateRun(run.id, { status: 'running', pid: 4321, startedAt: 99 });
    first.appendEvent(run.id, { kind: 'message', text: 'đang chạy' });

    const second = makeStore();

    expect(second.getPlan(plan.id)).toEqual(first.getPlan(plan.id));
    expect(second.getTask(task.id)).toEqual(first.getTask(task.id));
    expect(second.getRun(run.id)).toEqual(first.getRun(run.id));
    expect(second.readEvents(run.id)).toEqual(first.readEvents(run.id));
  });

  test('WAL journal mode is enabled', () => {
    const store = makeStore();
    expect(store.journalMode()).toBe('wal');
  });
});
