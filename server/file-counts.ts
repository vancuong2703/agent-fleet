import { existsSync, mkdirSync, readFileSync, renameSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { summarizeFiles, type TaskFileCount, type TaskFileCountsResponse } from '../shared/file-counts.js';
import type { DiffFile, Plan, Task, TaskStatus } from '../shared/types.js';
import { dataDir } from './paths.js';
import type { Store } from './store.js';
import { diffWorktree } from './worktree.js';

type WorktreeDiff = { files: DiffFile[]; patch: string };
type CacheEntry = { key: string; count: TaskFileCount | null; expiresAt: number };
type SidecarEntry = { key: string; count: TaskFileCount | null; savedAt: number };
type SettledResult = { key: string; count: TaskFileCount | null; at: number };

const RUNNING_TTL_MS = 10_000;
const SETTLED_TTL_MS = 5 * 60_000;
/** Finished tasks rarely change: one diff per half hour at most. */
const FINISHED_TTL_MS = 30 * 60_000;
const MAX_CONCURRENT_DIFFS = 2;
/** Fresh diffs started by one collect; the rest keep their last value until a later poll. */
export const MAX_DIFFS_PER_COLLECT = 12;
/** Hard cap on cached entries, whatever the number of tasks in the DB. */
export const MAX_CACHE_ENTRIES = 1_000;
const SIDECAR_VERSION = 1;
const SIDECAR_MAX_AGE_MS = 24 * 3_600_000;
const NON_SETTLED_STATUSES = new Set(['running', 'queued', 'waiting_capacity', 'taken_over', 'merged', 'discarded']);
const FINISHED_STATUSES: ReadonlySet<TaskStatus> = new Set<TaskStatus>(['done', 'failed', 'interrupted', 'timeout', 'quota']);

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

function ttlFor(status: TaskStatus): number {
  if (status === 'running' || status === 'queued') return RUNNING_TTL_MS;
  return FINISHED_STATUSES.has(status) ? FINISHED_TTL_MS : SETTLED_TTL_MS;
}

/** Diff priority: live work first, then tasks under review, then finished ones. */
function priority(status: TaskStatus): number {
  if (status === 'running' || status === 'queued' || status === 'taken_over') return 0;
  return FINISHED_STATUSES.has(status) ? 2 : 1;
}

/**
 * Per-task file-count cache behind `GET /api/tasks/file-counts`, shared with `GET /api/tasks/:id/diff`.
 *
 * Memory/IO bounds (2.7.78): tasks whose worktree is gone are marked once in the DB
 * (`worktreeMissingAt`) and never diffed or logged again; one collect starts at most
 * {@link MAX_DIFFS_PER_COLLECT} diffs; the cache never holds more than {@link MAX_CACHE_ENTRIES}.
 */
export class FileCounts {
  /** `count: null` caches a failed diff so polls do not re-run git and re-log. */
  private readonly cache = new Map<string, CacheEntry>();
  private readonly persistedEntries = new Map<string, SidecarEntry>();
  private readonly inFlight = new Map<string, Promise<WorktreeDiff>>();
  private readonly countInFlight = new Map<string, Promise<WorktreeDiff>>();
  /** `taskId:key` pairs whose diff failure was already logged. */
  private readonly loggedFailures = new Set<string>();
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

  /** Number of cached entries (for tests and diagnostics). */
  get cacheSize(): number {
    return this.cache.size;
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
    const latestRunByTask = this.store.latestRunIds();
    const counts: Record<string, TaskFileCount> = {};
    const settledResults = new Map<string, SettledResult>();
    const refresh: Array<{ task: Task; plan: Plan; key: string }> = [];
    let newlyMissing = 0;
    const now = Date.now();

    for (const task of tasks) {
      if (task.status === 'merged' || task.status === 'discarded') {
        if (task.filesSnapshot) counts[task.id] = summarizeFiles(task.filesSnapshot, 'snapshot', task.filesSnapshotAt ?? task.finishedAt ?? 0);
        this.cache.delete(task.id);
        continue;
      }
      const plan = plansById.get(task.planId);
      if (!plan) continue;
      const active = task.status === 'running' || task.status === 'queued';
      const gone = !existsSync(task.worktreePath);
      if (!active && gone) {
        // Gone for good (gc, manual delete): mark once, never diff or log it again.
        if (!task.worktreeMissingAt) {
          this.store.updateTask(task.id, { worktreeMissingAt: now });
          newlyMissing += 1;
        }
        if (task.filesSnapshot) counts[task.id] = summarizeFiles(task.filesSnapshot, 'snapshot', task.filesSnapshotAt ?? task.finishedAt ?? 0);
        this.cache.delete(task.id);
        this.persistedEntries.delete(task.id);
        continue;
      }
      if (task.worktreeMissingAt && !gone) this.store.updateTask(task.id, { worktreeMissingAt: null });

      const key = `${task.status}:${latestRunByTask.get(task.id) ?? ''}:${task.finishedAt ?? ''}`;
      const isSettled = !NON_SETTLED_STATUSES.has(task.status);
      const cached = this.cache.get(task.id);
      if (cached && cached.key === key) {
        if (cached.count) counts[task.id] = cached.count;
        if (isSettled) settledResults.set(task.id, { key, count: cached.count, at: cached.count?.at ?? now });
        if (now < cached.expiresAt) continue;
      } else if (cached?.count) {
        // Stale key: keep showing the last value until the refresh below lands.
        counts[task.id] = cached.count;
      }
      refresh.push({ task, plan, key });
    }

    refresh.sort((a, b) => priority(a.task.status) - priority(b.task.status));
    await Promise.all(refresh.slice(0, MAX_DIFFS_PER_COLLECT).map(async ({ task, plan, key }) => {
      const count = await this.refreshCount(task, plan, key);
      if (count) counts[task.id] = count; else delete counts[task.id];
      if (!NON_SETTLED_STATUSES.has(task.status)) settledResults.set(task.id, { key, count, at: count?.at ?? Date.now() });
    }));

    if (newlyMissing > 0) this.log(`file-counts: ${newlyMissing} task(s) have no worktree; marked and skipped from now on`);
    this.pruneCache(new Set(tasks.map(task => task.id)));
    this.syncSidecar(settledResults);
    return { counts };
  }

  private async refreshCount(task: Task, plan: Plan, key: string): Promise<TaskFileCount | null> {
    const ttl = ttlFor(task.status);
    try {
      const { files } = await this.countDiff(task, plan.baseBranch);
      const at = Date.now();
      const count = summarizeFiles(files, 'live', at);
      this.cache.set(task.id, { key, count, expiresAt: at + ttl });
      return count;
    } catch (error) {
      const logKey = `${task.id}:${key}`;
      if (!this.loggedFailures.has(logKey)) {
        if (this.loggedFailures.size >= MAX_CACHE_ENTRIES) this.loggedFailures.clear();
        this.loggedFailures.add(logKey);
        this.log(`file-counts: diff failed for task ${task.id}: ${error instanceof Error ? error.message : String(error)}`);
      }
      this.cache.set(task.id, { key, count: null, expiresAt: Date.now() + Math.max(ttl, SETTLED_TTL_MS) });
      return null;
    }
  }

  /** Drop entries of deleted tasks, then the oldest-expiring ones beyond the hard cap. */
  private pruneCache(liveIds: Set<string>): void {
    for (const id of this.cache.keys()) if (!liveIds.has(id)) this.cache.delete(id);
    if (this.cache.size <= MAX_CACHE_ENTRIES) return;
    const byExpiry = [...this.cache.entries()].sort((a, b) => a[1].expiresAt - b[1].expiresAt);
    for (const [id] of byExpiry.slice(0, this.cache.size - MAX_CACHE_ENTRIES)) this.cache.delete(id);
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
      if (this.cache.size >= MAX_CACHE_ENTRIES) break;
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
