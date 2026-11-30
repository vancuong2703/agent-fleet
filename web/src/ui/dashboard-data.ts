import type { Run, Task, TaskStatus } from '../../../shared/types.js';
import type { TaskFileCount } from '../../../shared/file-counts.js';
import { progressOf } from '../stuck.js';

/** Status strip order, kept from the old Jobs-today panel. */
export const SEGMENT_STATUSES: readonly TaskStatus[] = ['running', 'review', 'done', 'queued', 'waiting_capacity', 'failed', 'merged', 'interrupted'];

export interface TodaySummary {
  total: number;
  running: number;
  review: number;
  /** done + merged */
  done: number;
  /** failed + timeout */
  failed: number;
  /** Sum of changed files over tasks created today; null when no count is known yet. */
  files: number | null;
  segs: Array<{ status: TaskStatus; count: number }>;
}

export function summarizeToday(tasks: readonly Task[], counts: Record<string, TaskFileCount>, now = Date.now()): TodaySummary {
  const start = new Date(now).setHours(0, 0, 0, 0);
  const today = tasks.filter(task => task.createdAt >= start);
  const count = (statuses: readonly TaskStatus[]) => today.filter(task => statuses.includes(task.status)).length;
  let files: number | null = today.length ? null : 0;
  for (const task of today) {
    const entry = counts[task.id];
    if (entry) files = (files ?? 0) + entry.files;
  }
  return {
    total: today.length,
    running: count(['running']),
    review: count(['review']),
    done: count(['done', 'merged']),
    failed: count(['failed', 'timeout']),
    files,
    segs: SEGMENT_STATUSES.map(status => ({ status, count: count([status]) })),
  };
}

export function isFinished(task: Task): boolean {
  return task.finishedAt !== null && task.status !== 'running' && task.status !== 'queued' && task.status !== 'waiting_capacity';
}

/** Running first (oldest assigned first), then queued and waiting capacity. */
export function activeTasks(tasks: readonly Task[]): Task[] {
  const rank = (status: TaskStatus): number => status === 'running' ? 0 : status === 'queued' ? 1 : 2;
  return tasks
    .filter(task => task.status === 'running' || task.status === 'queued' || task.status === 'waiting_capacity')
    .sort((a, b) => rank(a.status) - rank(b.status) || a.createdAt - b.createdAt);
}

export function recentFinished(tasks: readonly Task[], limit = 6): Task[] {
  return tasks
    .filter(isFinished)
    .sort((a, b) => (b.finishedAt ?? 0) - (a.finishedAt ?? 0))
    .slice(0, limit);
}

export function failedLastDay(tasks: readonly Task[], now = Date.now()): Task[] {
  const since = now - 86_400_000;
  return tasks
    .filter(task => (task.status === 'failed' || task.status === 'timeout') && task.finishedAt !== null && task.finishedAt >= since)
    .sort((a, b) => (b.finishedAt ?? 0) - (a.finishedAt ?? 0));
}

export function reviewTasks(tasks: readonly Task[]): Task[] {
  return tasks.filter(task => task.status === 'review');
}

/** Running tasks whose latest run has been silent past the stall threshold. */
export function stalledRunning(
  tasks: readonly Task[],
  runsByTask: Record<string, readonly Run[]>,
  silentFor: (runId: string) => number | null | undefined,
): Task[] {
  return tasks.filter(task => {
    if (task.status !== 'running') return false;
    const run = latestRun(runsByTask[task.id]);
    return run !== null && progressOf(silentFor(run.id)).kind === 'stalled';
  });
}

/** Highest attempt wins; ties break on the later start. */
export function latestRun(runs: readonly Run[] | undefined): Run | null {
  if (!runs?.length) return null;
  return runs.reduce((best, run) =>
    run.attempt > best.attempt || (run.attempt === best.attempt && (run.startedAt ?? 0) > (best.startedAt ?? 0)) ? run : best,
  );
}

export function lastFinishedAt(tasks: readonly Task[]): number | null {
  let latest: number | null = null;
  for (const task of tasks) {
    if (isFinished(task) && (latest === null || task.finishedAt! > latest)) latest = task.finishedAt;
  }
  return latest;
}

/** `HH:MM` for the "last run finished at" line. */
export function hourMinute(value: number): string {
  const date = new Date(value);
  return `${String(date.getHours()).padStart(2, '0')}:${String(date.getMinutes()).padStart(2, '0')}`;
}