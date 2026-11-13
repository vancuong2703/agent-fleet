import { afterEach, beforeEach, describe, expect, test } from 'vitest';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';

import { Store } from '../../server/store.js';
import { files } from '../../server/paths.js';
import { backfillModelUsage } from '../../server/usage-backfill.js';
import type { AgentId } from '../../shared/types.js';

let savedDataDir: string | undefined;
let dir: string;
let stores: Store[];

beforeEach(() => {
  savedDataDir = process.env.FLEET_DATA_DIR;
  dir = mkdtempSync(path.join(tmpdir(), 'fleet-backfill-'));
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

/** A run as it looked before the migration: exists in the DB, log already written. */
function legacyRun(agent: AgentId, model: string | null = null) {
  const store = makeStore();
  const plan = store.createPlan({
    name: 'plan backfill',
    repoPath: path.win32.join(dir, 'repo'),
    baseBranch: 'main',
  });
  const task = store.createTask({
    planId: plan.id,
    title: 'old run',
    agent,
    branch: 'fleet/plan/t-old',
    worktreePath: path.win32.join(dir, 'worktrees', 't-old'),
    checkCmd: null,
  });
  const run = store.createRun({ taskId: task.id, agent, brief: 'brief', note: null, model });
  return { store, task, run };
}

function localDay(ts: number): string {
  const date = new Date(ts);
  return `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, '0')}-${String(
    date.getDate(),
  ).padStart(2, '0')}`;
}

describe('backfillModelUsage', () => {
  test('backfill creates rows from logged usage events', () => {
    const { store, task, run } = legacyRun('qodercli');
    const first = store.appendEvent(run.id, {
      kind: 'usage',
      model: 'qfmodel',
      provider: 'qoder',
      inputTokens: 10,
      outputTokens: 2,
      credits: 0.2,
      billable: true,
      usageScope: 'delta',
      usageId: 'm1',
    });
    store.appendEvent(run.id, {
      kind: 'usage',
      model: 'qfmodel',
      inputTokens: 5,
      outputTokens: 1,
      credits: 0.1,
      billable: true,
      usageScope: 'delta',
      usageId: 'm2',
    });
    store.appendEvent(run.id, {
      kind: 'usage',
      model: 'Qwen3.8-Flash',
      inputTokens: 3,
      outputTokens: 4,
      credits: 0.4,
      billable: true,
      usageScope: 'delta',
      usageId: 'm3',
    });

    expect(backfillModelUsage(store)).toEqual({ runs: 1, rows: 2 });

    const rows = store.listModelUsage({ runId: run.id });
    expect(rows).toHaveLength(2);
    expect(rows[0]).toMatchObject({
      runId: run.id,
      taskId: task.id,
      agent: 'qodercli',
      model: 'qfmodel',
      provider: 'qoder',
      day: localDay(first.ts),
      inputTokens: 15,
      cachedInputTokens: null,
      outputTokens: 3,
      reasoningTokens: null,
      tokenSource: 'reported',
      billable: true,
      creditSource: 'reported',
    });
    expect(rows[0]!.credits).toBeCloseTo(0.3, 10);
    expect(rows[1]).toMatchObject({
      model: 'Qwen3.8-Flash',
      provider: null,
      inputTokens: 3,
      outputTokens: 4,
      tokenSource: 'reported',
    });
    expect(rows[1]!.credits).toBeCloseTo(0.4, 10);
  });

  test('backfill is idempotent (second call adds 0 rows)', () => {
    const { store, run } = legacyRun('codex');
    store.appendEvent(run.id, {
      kind: 'usage',
      model: 'gpt-5',
      inputTokens: 7,
      outputTokens: 2,
      usageScope: 'delta',
    });

    expect(backfillModelUsage(store)).toEqual({ runs: 1, rows: 1 });
    expect(backfillModelUsage(store)).toEqual({ runs: 0, rows: 0 });

    const rows = store.listModelUsage({ runId: run.id });
    expect(rows).toHaveLength(1);
    expect(rows[0]).toMatchObject({ inputTokens: 7, outputTokens: 2 });
  });

  test('qoder old run without tokens keeps null tokens but keeps credits', () => {
    const { store, run } = legacyRun('qodercli');
    store.appendEvent(run.id, {
      kind: 'usage',
      model: 'qfmodel',
      credits: 0.42,
      billable: true,
      usageScope: 'delta',
      usageId: 'm1',
    });

    expect(backfillModelUsage(store)).toEqual({ runs: 1, rows: 1 });

    const row = store.listModelUsage({ runId: run.id })[0]!;
    expect(row).toMatchObject({
      model: 'qfmodel',
      inputTokens: null,
      cachedInputTokens: null,
      outputTokens: null,
      reasoningTokens: null,
      billable: true,
      creditSource: 'reported',
    });
    expect(row.credits).toBe(0.42);
  });

  test('cumulative/result events are not double counted', () => {
    const { store, run } = legacyRun('qodercli');
    store.appendEvent(run.id, {
      kind: 'usage',
      model: 'qfmodel',
      inputTokens: 10,
      outputTokens: 2,
      credits: 0.2,
      billable: true,
      usageScope: 'delta',
      usageId: 'm1',
    });
    store.appendEvent(run.id, {
      kind: 'usage',
      credits: 0.9,
      usageScope: 'cumulative',
      usageId: 'result',
    });
    store.appendEvent(run.id, {
      kind: 'usage',
      model: 'qfmodel',
      inputTokens: 99,
      outputTokens: 9,
      credits: 0.9,
      usageScope: 'cumulative',
      usageId: 'result-model',
    });

    expect(backfillModelUsage(store)).toEqual({ runs: 1, rows: 1 });

    const row = store.listModelUsage({ runId: run.id })[0]!;
    expect(row).toMatchObject({ inputTokens: 10, outputTokens: 2 });
    expect(row.credits).toBeCloseTo(0.2, 10);
  });

  test('usage events without a model are not attributed', () => {
    const { store, run } = legacyRun('codex');
    store.appendEvent(run.id, {
      kind: 'usage',
      inputTokens: 50,
      outputTokens: 5,
      usageScope: 'delta',
    });

    expect(backfillModelUsage(store)).toEqual({ runs: 0, rows: 0 });
    expect(store.listModelUsage({ runId: run.id })).toEqual([]);
  });

  test('Store runs the backfill once per database via user_version', () => {
    const { store, run } = legacyRun('codex');
    store.appendEvent(run.id, { kind: 'usage', model: 'gpt-5', inputTokens: 7, usageScope: 'delta' });
    store.close();
    // The first open already set user_version, so a reopen must not import the new log line.
    const reopened = makeStore();
    expect(reopened.listModelUsage({ runId: run.id })).toEqual([]);
  });
});