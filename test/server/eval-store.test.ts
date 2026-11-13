import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { Store } from '../../server/store.js';
import type { BenchScore, TaskReview } from '../../shared/eval.js';

let root: string;
let store: Store;
beforeEach(() => {
  root = mkdtempSync(path.join(tmpdir(), 'fleet-eval-store-'));
  vi.stubEnv('FLEET_DATA_DIR', root);
});
afterEach(() => {
  store?.close();
  vi.unstubAllEnvs();
  rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
});

const review = (runId: string, reviewer: string, patch: Partial<TaskReview> = {}): Omit<TaskReview, 'id' | 'createdAt'> => ({
  taskId: 't-1', runId, agent: 'codex', model: 'gpt-6', provider: null, score: 8, defects: 1,
  verdict: 'pass', category: 'code', note: null, reviewer, ...patch,
});
const bench = (patch: Partial<BenchScore> = {}): Omit<BenchScore, 'id'> => ({
  model: 'gpt-6', agent: null, provider: null, benchmark: 'SWE-bench Verified', score: 62.4, scale: '%',
  source: 'web', url: 'https://example.com/bench', evaluator: null, taskId: null, note: null, measuredAt: 1_700_000_000_000, ...patch,
});

test('migration adds review/bench tables to an existing database without losing history', () => {
  const dbPath = path.join(root, 'fleet.db');
  const old = new DatabaseSync(dbPath);
  old.exec(`
    CREATE TABLE plans (id TEXT PRIMARY KEY, name TEXT NOT NULL, slug TEXT NOT NULL, repoPath TEXT NOT NULL, baseBranch TEXT NOT NULL, createdAt INTEGER NOT NULL);
    CREATE TABLE tasks (id TEXT PRIMARY KEY, planId TEXT NOT NULL, title TEXT NOT NULL, agent TEXT NOT NULL, status TEXT NOT NULL, branch TEXT NOT NULL, worktreePath TEXT NOT NULL, checkCmd TEXT, createdAt INTEGER NOT NULL, finishedAt INTEGER);
    CREATE TABLE runs (id TEXT PRIMARY KEY, taskId TEXT NOT NULL, attempt INTEGER NOT NULL, agent TEXT NOT NULL, brief TEXT NOT NULL, note TEXT, status TEXT NOT NULL, pid INTEGER, exitCode INTEGER, startedAt INTEGER, endedAt INTEGER, durationMs INTEGER, checkPassed INTEGER, inputTokens INTEGER, outputTokens INTEGER, costUsd REAL, finalMessage TEXT, errorCategory TEXT, sessionId TEXT);
    INSERT INTO plans VALUES ('p-old', 'Old', 'old', 'C:/repo', 'main', 1);
    INSERT INTO tasks VALUES ('t-old', 'p-old', 'Old task', 'codex', 'done', 'b', 'C:/wt', NULL, 1, 2);
    INSERT INTO runs (id, taskId, attempt, agent, brief, status) VALUES ('r-old', 't-old', 1, 'codex', 'brief', 'done');
  `);
  old.close();
  store = new Store(dbPath);
  expect(store.getTask('t-old')?.title).toBe('Old task');
  expect(store.getRun('r-old')?.status).toBe('done');
  const created = store.upsertTaskReview(review('r-old', 'codex'));
  expect(created.id).toMatch(/^rv-/);
  expect(store.listTaskReviews({ taskId: 't-1' })).toHaveLength(1);
  expect(store.addBenchScore(bench()).id).toMatch(/^bs-/);
  store.close();
  store = new Store(dbPath);
  expect(store.listTaskReviews()).toHaveLength(1);
  expect(store.listBenchScores()).toHaveLength(1);
});

test('review upsert keeps one row per (runId, reviewer) and preserves the id', () => {
  store = new Store(path.join(root, 'fleet.db'));
  const first = store.upsertTaskReview(review('r-1', 'codex'));
  const regraded = store.upsertTaskReview(review('r-1', 'codex', { score: 4, verdict: 'partial', defects: 3 }));
  expect(regraded.id).toBe(first.id);
  expect(regraded.score).toBe(4);
  expect(regraded.verdict).toBe('partial');
  expect(store.listTaskReviews()).toHaveLength(1);
  store.upsertTaskReview(review('r-1', 'user', { score: null }));
  expect(store.listTaskReviews()).toHaveLength(2);
  expect(store.listTaskReviews({ runId: 'r-1' }).map(r => r.reviewer).sort()).toEqual(['codex', 'user']);
  expect(store.deleteTaskReview(first.id)).toBe(true);
  expect(store.deleteTaskReview(first.id)).toBe(false);
  expect(store.getTaskReview(first.id)).toBeUndefined();
});

test('bench import is atomic: a bad item rolls back the whole batch', () => {
  store = new Store(path.join(root, 'fleet.db'));
  store.addBenchScore(bench({ benchmark: 'existing' }));
  const bad = { ...bench(), model: undefined } as unknown as Omit<BenchScore, 'id'>;
  expect(() => store.addBenchScores([bench({ benchmark: 'new-a' }), bad])).toThrow();
  expect(store.listBenchScores().map(b => b.benchmark)).toEqual(['existing']);
  const created = store.addBenchScores([bench({ benchmark: 'new-a' }), bench({ benchmark: 'new-b' })]);
  expect(created).toHaveLength(2);
  expect(store.listBenchScores({ model: 'gpt-6' })).toHaveLength(3);
  expect(store.deleteBenchScore(created[0]!.id)).toBe(true);
  expect(store.deleteBenchScore('bs-missing')).toBe(false);
});