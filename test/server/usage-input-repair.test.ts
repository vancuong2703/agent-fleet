import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { Store } from '../../server/store.js';
import type { AgentId } from '../../shared/types.js';

let root: string;
let store: Store;
beforeEach(() => {
  root = mkdtempSync(path.join(tmpdir(), 'fleet-input-repair-'));
  vi.stubEnv('FLEET_DATA_DIR', root);
  store = new Store(path.join(root, 'fleet.db'));
});
afterEach(() => { store.close(); vi.unstubAllEnvs(); rmSync(root, { recursive: true, force: true, maxRetries: 5 }); });

function seed(agent: AgentId, input = 300, cache = 900, logInput = input) {
  const plan = store.createPlan({ name: 'Repair', repoPath: root, baseBranch: 'main' });
  const task = store.createTask({ planId: plan.id, agent, title: 'Historical input', branch: 'main', worktreePath: root, checkCmd: null });
  const run = store.createRun({ taskId: task.id, agent, model: 'model', brief: '', note: null });
  store.updateRun(run.id, { status: 'done', inputTokens: input, outputTokens: 20, costUsd: 0 });
  store.appendEvent(run.id, { kind: 'usage', model: 'model', inputTokens: logInput, cachedInputTokens: cache, outputTokens: 20, usageId: 'step-1', usageScope: 'delta' });
  store.addModelUsage({ runId: run.id, taskId: task.id, agent, model: 'model', provider: null, day: '2026-11-13', inputTokens: input, cachedInputTokens: cache, outputTokens: 20, reasoningTokens: null, tokenSource: 'reported', credits: null, billable: false, creditSource: null });
  return run;
}
function reopenLegacy() {
  store.close();
  const db = new DatabaseSync(path.join(root, 'fleet.db'));
  db.exec('PRAGMA user_version = 1'); db.close();
  store = new Store(path.join(root, 'fleet.db'));
}

test.each(['agy', 'dsh', 'opencode'] as const)('repairs proven legacy %s input from matching logs exactly once', agent => {
  const run = seed(agent);
  reopenLegacy();
  expect(store.listModelUsage({ runId: run.id })[0]).toMatchObject({ inputTokens: 1200, cachedInputTokens: 900, outputTokens: 20 });
  expect(store.getRun(run.id)).toMatchObject({ inputTokens: 1200, outputTokens: 20, costUsd: 0 });
  reopenLegacy(); // Even forcing the migration again must never add cache twice.
  expect(store.listModelUsage({ runId: run.id })[0].inputTokens).toBe(1200);
});

test('leaves normalized OpenCode, unmatched history, active runs and other agents untouched', () => {
  const normalized = seed('opencode', 1200, 900);
  const mismatch = seed('agy', 300, 900, 299);
  const active = seed('dsh'); store.updateRun(active.id, { status: 'running' });
  const codex = seed('codex');
  reopenLegacy();
  expect(store.getRun(normalized.id)?.inputTokens).toBe(1200);
  expect(store.getRun(mismatch.id)?.inputTokens).toBe(300);
  expect(store.getRun(active.id)?.inputTokens).toBe(300);
  expect(store.getRun(codex.id)?.inputTokens).toBe(300);
});

test('respects normalized markers, deduplicates steps and skips cumulative summaries', () => {
  const run = seed('agy');
  store.appendEvent(run.id, { kind: 'usage', model: 'model', inputTokens: 300, cachedInputTokens: 900, outputTokens: 20, usageId: 'step-1', usageScope: 'delta' });
  store.appendEvent(run.id, { kind: 'usage', model: 'model', inputTokens: 300, cachedInputTokens: 900, outputTokens: 20, usageScope: 'cumulative' });
  const marked = seed('dsh', 1200, 900);
  // Use a second, distinct model so only its marker can suppress a correction.
  store.appendEvent(marked.id, { kind: 'usage', model: 'second', inputTokens: 1200, cachedInputTokens: 900, outputTokens: 20, inputIncludesCache: true });
  store.addModelUsage({ ...store.listModelUsage({ runId: marked.id })[0], model: 'second' });
  reopenLegacy();
  expect(store.getRun(run.id)?.inputTokens).toBe(1200);
  expect(store.listModelUsage({ runId: marked.id }).find(row => row.model === 'second')?.inputTokens).toBe(1200);
});
