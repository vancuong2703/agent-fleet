import { summarizeFiles, type TaskFileCount, type TaskFileCountsResponse } from '../shared/file-counts.js';
import type { DiffFile, Task } from '../shared/types.js';
import type { Store } from './store.js';
import { diffWorktree } from './worktree.js';

type WorktreeDiff = { files: DiffFile[]; patch: string };

const RUNNING_TTL_MS = 10_000;
const SETTLED_TTL_MS = 5 * 60_000;
const MAX_CONCURRENT_DIFFS = 2;

/** Per-task file-count cache behind `GET /api/tasks/file-counts`, shared with `GET /api/tasks/:id/diff`. */
export class FileCounts {
  /** `count: null` caches a failed diff (e.g. an old task whose worktree is gone) so polls do not re-run git and re-log. */
  private readonly cache = new Map<string, { key: string; count: TaskFileCount | null; expiresAt: number }>();
  private readonly inFlight = new Map<string, Promise<WorktreeDiff>>();
  private activeDiffs = 0;
  private readonly waiting: Array<() => void> = [];

  constructor(private readonly store: Store, private readonly log: (message: string) => void = (message) => { console.error(message); }) {}

  /** One in-flight diff per task; at most two `diffWorktree` calls run at once. */
  diff(task: Task, baseBranch: string): Promise<WorktreeDiff> {
    const running = this.inFlight.get(task.id);
    if (running) return running;
    const started = this.limitedDiff(task.worktreePath, baseBranch).finally(() => { this.inFlight.delete(task.id); });
    this.inFlight.set(task.id, started);
    return started;
  }

  async collect(): Promise<TaskFileCountsResponse> {
    const tasks = this.store.listTasks();
    const counts: Record<string, TaskFileCount> = {};
    await Promise.all(tasks.map(async (task) => {
      const count = await this.countFor(task);
      if (count) counts[task.id] = count;
    }));
    const ids = new Set(tasks.map(task => task.id));
    for (const id of this.cache.keys()) if (!ids.has(id)) this.cache.delete(id);
    return { counts };
  }

  private async countFor(task: Task): Promise<TaskFileCount | null> {
    if (task.status === 'merged' || task.status === 'discarded') {
      if (!task.filesSnapshot) return null;
      return summarizeFiles(task.filesSnapshot, 'snapshot', task.filesSnapshotAt ?? task.finishedAt ?? 0);
    }
    const plan = this.store.getPlan(task.planId);
    if (!plan) return null;
    const key = `${task.status}:${this.store.latestRun(task.id)?.id ?? ''}:${task.finishedAt ?? ''}`;
    const cached = this.cache.get(task.id);
    if (cached && cached.key === key && Date.now() < cached.expiresAt) return cached.count;
    try {
      const { files } = await this.diff(task, plan.baseBranch);
      const at = Date.now();
      const count = summarizeFiles(files, 'live', at);
      const ttl = task.status === 'running' || task.status === 'queued' ? RUNNING_TTL_MS : SETTLED_TTL_MS;
      this.cache.set(task.id, { key, count, expiresAt: at + ttl });
      return count;
    } catch (error) {
      this.log(`file-counts: diff failed for task ${task.id}: ${error instanceof Error ? error.message : String(error)}`);
      const ttl = task.status === 'running' || task.status === 'queued' ? RUNNING_TTL_MS : SETTLED_TTL_MS;
      this.cache.set(task.id, { key, count: null, expiresAt: Date.now() + ttl });
      return null;
    }
  }

  private async limitedDiff(worktreePath: string, baseBranch: string): Promise<WorktreeDiff> {
    if (this.activeDiffs >= MAX_CONCURRENT_DIFFS) {
      // A releaser hands its slot over directly, so the count already includes us.
      await new Promise<void>((resolve) => { this.waiting.push(resolve); });
    } else {
      this.activeDiffs += 1;
    }
    try {
      return await diffWorktree(worktreePath, baseBranch);
    } finally {
      const next = this.waiting.shift();
      if (next) next();
      else this.activeDiffs -= 1;
    }
  }
}