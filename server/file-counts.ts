import { mkdirSync, readFileSync, renameSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { summarizeFiles, type TaskFileCount, type TaskFileCountsResponse } from '../shared/file-counts.js';
import type { DiffFile, Plan, Run, Task } from '../shared/types.js';
import { dataDir } from './paths.js';
import type { Store } from './store.js';
import { diffWorktree } from './worktree.js';

type WorktreeDiff = { files: DiffFile[]; patch: string };
type CacheEntry = { key: string; count: TaskFileCount | null; expiresAt: number };
type SidecarEntry = { key: string; count: TaskFileCount | null; savedAt: number };
type SettledResult = { key: string; count: TaskFileCount | null; at: number };

const RUNNING_TTL_MS = 10_000;
const SETTLED_TTL_MS = 5 * 60_000;
const MAX_CONCURRENT_DIFFS = 2;
const SIDECAR_VERSION = 1;
const SIDECAR_MAX_AGE_MS = 24 * 3_600_000;
const NON_SETTLED_STATUSES = new Set(['running', 'queued', 'waiting_capacity', 'taken_over', 'merged', 'discarded']);

function isTaskFileCount(value: unknown): value is TaskFileCount {
  if (!value || typeof value !== 'object') return false;
  const count = value as Partial<TaskFileCount>;
  return typeof count.files === 'number'
    && typeof count.binary === 'number'
    && typeof count.added === 'number'
    && typeof count.removed === 'number'
    && typeof count.at === 'number'
    && (count.source === 'live' || count.source === 'snapshot');
}

function sameCount(a: TaskFileCount | null, b: TaskFileCount | null): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  return a.files === b.files && a.binary === b.binary && a.added === b.added
    && a.removed === b.removed && a.source === b.source && a.at === b.at;
}

function isNewerRun(candidate: Run, current: Run): boolean {
  if (candidate.attempt !== current.attempt) return candidate.attempt > current.attempt;
  return (candidate.startedAt ?? -1) >= (current.startedAt ?? -1);
}

/** Per-task file-count cache behind `GET /api/tasks/file-counts`, shared with `GET /api/tasks/:id/diff`. */
export class FileCounts {
  /** `count: null` caches a failed diff (e.g. an old task whose worktree is gone) so polls do not re-run git and re-log. */
  private readonly cache = new Map<string, CacheEntry>();
  private readonly persistedEntries = new Map<string, SidecarEntry>();
  private readonly inFlight = new Map<string, Promise<WorktreeDiff>>();
  private readonly countInFlight = new Map<string, Promise<WorktreeDiff>>();
  private collectInFlight: Promise<TaskFileCountsResponse> | null = null;
  private activeDiffs = 0;
  private readonly waiting: Array<() => void> = [];
  private readonly cacheFile: string;

  constructor(private readonly store: Store, private readonly log: (message: string) => void = (message) => { console.error(message); }) {
    this.cacheFile = path.join(dataDir(), 'file-counts-node-cache.json');
    this.loadSidecar();
  }

  /** One in-flight full diff per task; at most two `diffWorktree` calls run at once. */
  diff(task: Task, baseBranch: string): Promise<WorktreeDiff> {
    const running = this.inFlight.get(task.id);
    if (running) return running;
    const started = this.limitedDiff(task.worktreePath, baseBranch, true).finally(() => { this.inFlight.delete(task.id); });
    this.inFlight.set(task.id, started);
    return started;
  }

  collect(): Promise<TaskFileCountsResponse> {
    if (this.collectInFlight) return this.collectInFlight;
    const running = this.runCollect().finally(() => { this.collectInFlight = null; });
    this.collectInFlight = running;
    return running;
  }

  /** Reuse an active full diff if one is running; otherwise fetch numstat-only without overwriting `inFlight`. */
  private countDiff(task: Task, baseBranch: string): Promise<WorktreeDiff> {
    const fullRunning = this.inFlight.get(task.id);
    if (fullRunning) return fullRunning;
    const running = this.countInFlight.get(task.id);
    if (running) return running;
    const started = this.limitedDiff(task.worktreePath, baseBranch, false).finally(() => {
      this.countInFlight.delete(task.id);
    });
    this.countInFlight.set(task.id, started);
    return started;
  }

  private async runCollect(): Promise<TaskFileCountsResponse> {
    const tasks = this.store.listTasks();
    const plansById = new Map(this.store.listPlans().map(p => [p.id, p]));
    const latestRunByTask = new Map<string, Run>();
    for (const run of this.store.listRuns()) {
      const prev = latestRunByTask.get(run.taskId);
      if (!prev || isNewerRun(run, prev)) latestRunByTask.set(run.taskId, run);
    }
    const counts: Record<string, TaskFileCount> = {};
    const settledResults = new Map<string, SettledResult>();
    await Promise.all(tasks.map(async (task) => {
      const plan = plansById.get(task.planId);
      const latestRunId = latestRunByTask.get(task.id)?.id ?? '';
      const result = await this.countFor(task, plan, latestRunId);
      if (result.count) counts[task.id] = result.count;
      if (result.settledEntry) settledResults.set(task.id, result.settledEntry);
    }));
    const ids = new Set(tasks.map(task => task.id));
    for (const id of this.cache.keys()) if (!ids.has(id)) this.cache.delete(id);
    this.syncSidecar(settledResults);
    return { counts };
  }

  private async countFor(
    task: Task,
    plan: Plan | undefined,
    latestRunId: string,
  ): Promise<{ count: TaskFileCount | null; settledEntry: SettledResult | null }> {
    if (task.status === 'merged' || task.status === 'discarded') {
      if (!task.filesSnapshot) return { count: null, settledEntry: null };
      return {
        count: summarizeFiles(task.filesSnapshot, 'snapshot', task.filesSnapshotAt ?? task.finishedAt ?? 0),
        settledEntry: null,
      };
    }
    if (!plan) return { count: null, settledEntry: null };
    const key = `${task.status}:${latestRunId}:${task.finishedAt ?? ''}`;
    const isSettled = !NON_SETTLED_STATUSES.has(task.status);
    const cached = this.cache.get(task.id);
    if (cached && cached.key === key && Date.now() < cached.expiresAt) {
      return {
        count: cached.count,
        settledEntry: isSettled ? { key, count: cached.count, at: cached.count?.at ?? Date.now() } : null,
      };
    }
    const ttl = task.status === 'running' || task.status === 'queued' ? RUNNING_TTL_MS : SETTLED_TTL_MS;
    try {
      const { files } = await this.countDiff(task, plan.baseBranch);
      const at = Date.now();
      const count = summarizeFiles(files, 'live', at);
      this.cache.set(task.id, { key, count, expiresAt: at + ttl });
      return { count, settledEntry: isSettled ? { key, count, at } : null };
    } catch (error) {
      this.log(`file-counts: diff failed for task ${task.id}: ${error instanceof Error ? error.message : String(error)}`);
      const at = Date.now();
      this.cache.set(task.id, { key, count: null, expiresAt: at + ttl });
      return { count: null, settledEntry: isSettled ? { key, count: null, at } : null };
    }
  }

  private loadSidecar(): void {
    let raw: unknown;
    try {
      raw = JSON.parse(readFileSync(this.cacheFile, 'utf8'));
    } catch {
      return;
    }
    if (!raw || typeof raw !== 'object') return;
    const payload = raw as { version?: unknown; entries?: unknown };
    if (payload.version !== SIDECAR_VERSION || !payload.entries || typeof payload.entries !== 'object') return;
    const now = Date.now();
    for (const [taskId, entryRaw] of Object.entries(payload.entries as Record<string, unknown>)) {
      if (!entryRaw || typeof entryRaw !== 'object') continue;
      const entry = entryRaw as { key?: unknown; count?: unknown; savedAt?: unknown };
      if (typeof entry.key !== 'string' || typeof entry.savedAt !== 'number' || !Number.isFinite(entry.savedAt)) continue;
      if (entry.count !== null && !isTaskFileCount(entry.count)) continue;
      if (now - entry.savedAt >= SIDECAR_MAX_AGE_MS) continue;
      this.cache.set(taskId, { key: entry.key, count: entry.count, expiresAt: now + SETTLED_TTL_MS });
      this.persistedEntries.set(taskId, { key: entry.key, count: entry.count, savedAt: entry.savedAt });
    }
  }

  private syncSidecar(settledResults: Map<string, SettledResult>): void {
    let dirty = false;
    for (const id of this.persistedEntries.keys()) {
      if (!settledResults.has(id)) {
        this.persistedEntries.delete(id);
        dirty = true;
      }
    }
    for (const [id, next] of settledResults) {
      const prev = this.persistedEntries.get(id);
      if (!prev || prev.key !== next.key || !sameCount(prev.count, next.count)) {
        this.persistedEntries.set(id, { key: next.key, count: next.count, savedAt: next.at });
        dirty = true;
      }
    }
    if (dirty) this.saveSidecar();
  }

  private saveSidecar(): void {
    try {
      mkdirSync(path.dirname(this.cacheFile), { recursive: true });
      const entries: Record<string, SidecarEntry> = {};
      for (const [id, entry] of this.persistedEntries) entries[id] = entry;
      const tmp = `${this.cacheFile}.tmp`;
      writeFileSync(tmp, JSON.stringify({ version: SIDECAR_VERSION, entries }), 'utf8');
      renameSync(tmp, this.cacheFile);
    } catch {
      // Ignore best-effort sidecar IO errors.
    }
  }

  private async limitedDiff(worktreePath: string, baseBranch: string, includePatch: boolean): Promise<WorktreeDiff> {
    if (this.activeDiffs >= MAX_CONCURRENT_DIFFS) {
      // A releaser hands its slot over directly, so the count already includes us.
      await new Promise<void>((resolve) => { this.waiting.push(resolve); });
    } else {
      this.activeDiffs += 1;
    }
    try {
      return await diffWorktree(worktreePath, baseBranch, { includePatch });
    } finally {
      const next = this.waiting.shift();
      if (next) next();
      else this.activeDiffs -= 1;
    }
  }
}