import { describe, expect, test } from 'vitest';
import type { Run, Task, TaskStatus } from '../../shared/types.js';
import type { TaskFileCount } from '../../shared/file-counts.js';
import {
  activeTasks,
  failedLastDay,
  hourMinute,
  isFinished,
  lastFinishedAt,
  latestRun,
  recentFinished,
  reviewTasks,
  stalledRunning,
  summarizeToday,
} from '../../web/src/ui/dashboard-data.js';

const NOW = new Date(2026, 10, 11, 12, 0, 0).getTime();
const TODAY_START = new Date(2026, 10, 11, 0, 0, 0).getTime();

function task(id: string, status: TaskStatus, opts: Partial<Task> = {}): Task {
  return {
    id,
    planId: 'p',
    title: `Task ${id}`,
    agent: 'codex',
    status,
    branch: `fleet/${id}`,
    worktreePath: `C:\\wt\\${id}`,
    checkCmd: null,
    createdAt: TODAY_START + 3_600_000,
    finishedAt: null,
    ...opts,
  };
}

function fileCount(files: number): TaskFileCount {
  return { files, binary: 0, added: files * 2, removed: files, at: NOW, source: 'live' };
}

function run(taskId: string, attempt: number, opts: Partial<Run> = {}): Run {
  return {
    id: `r-${taskId}-${attempt}`,
    taskId,
    attempt,
    agent: 'codex',
    model: null,
    brief: '',
    note: null,
    status: 'done',
    pid: null,
    exitCode: 0,
    startedAt: TODAY_START,
    endedAt: TODAY_START + 1000,
    durationMs: 1000,
    checkPassed: true,
    inputTokens: null,
    outputTokens: null,
    costUsd: null,
    finalMessage: null,
    errorCategory: null,
    sessionId: null,
    ...opts,
  };
}

describe('summarizeToday', () => {
  test('counts each status bucket and merges done/merged and failed/timeout', () => {
    const tasks = [
      task('a', 'running'),
      task('b', 'review'),
      task('c', 'done'),
      task('d', 'merged'),
      task('e', 'failed'),
      task('f', 'timeout'),
      task('g', 'queued'),
      task('h', 'interrupted'),
    ];
    const summary = summarizeToday(tasks, {}, NOW);
    expect(summary.total).toBe(8);
    expect(summary.running).toBe(1);
    expect(summary.review).toBe(1);
    expect(summary.done).toBe(2);
    expect(summary.failed).toBe(2);
    expect(summary.segs.find(seg => seg.status === 'queued')?.count).toBe(1);
    expect(summary.segs.find(seg => seg.status === 'interrupted')?.count).toBe(1);
  });

  test('ignores tasks created before today', () => {
    const tasks = [
      task('today', 'done'),
      task('yesterday', 'done', { createdAt: TODAY_START - 1000 }),
    ];
    const summary = summarizeToday(tasks, {}, NOW);
    expect(summary.total).toBe(1);
    expect(summary.done).toBe(1);
  });

  test('sums changed files only for tasks created today', () => {
    const tasks = [
      task('a', 'done'),
      task('b', 'review'),
      task('old', 'done', { createdAt: TODAY_START - 86_400_000 }),
    ];
    const counts = { a: fileCount(3), b: fileCount(4), old: fileCount(99) };
    expect(summarizeToday(tasks, counts, NOW).files).toBe(7);
  });

  test('files is null when today has tasks but no counts, 0 when no tasks today', () => {
    expect(summarizeToday([task('a', 'running')], {}, NOW).files).toBeNull();
    expect(summarizeToday([], {}, NOW).files).toBe(0);
  });
});

describe('recentFinished', () => {
  test('returns the 6 most recently finished tasks, newest first', () => {
    const tasks = Array.from({ length: 9 }, (_, i) =>
      task(`t${i}`, 'done', { finishedAt: TODAY_START + i * 1000 }),
    );
    const recent = recentFinished(tasks);
    expect(recent.map(t => t.id)).toEqual(['t8', 't7', 't6', 't5', 't4', 't3']);
  });

  test('skips running, queued and never-finished tasks', () => {
    const tasks = [
      task('run', 'running', { finishedAt: NOW }),
      task('queue', 'queued', { finishedAt: NOW }),
      task('null', 'done', { finishedAt: null }),
      task('ok', 'merged', { finishedAt: TODAY_START + 5 }),
    ];
    expect(recentFinished(tasks).map(t => t.id)).toEqual(['ok']);
  });

  test('honours a custom limit', () => {
    const tasks = Array.from({ length: 4 }, (_, i) => task(`t${i}`, 'done', { finishedAt: TODAY_START + i }));
    expect(recentFinished(tasks, 2)).toHaveLength(2);
  });
});

describe('failedLastDay', () => {
  test('includes failed and timeout finished within 24h, newest first', () => {
    const tasks = [
      task('recent-fail', 'failed', { finishedAt: NOW - 3_600_000 }),
      task('recent-timeout', 'timeout', { finishedAt: NOW - 7_200_000 }),
      task('old-fail', 'failed', { finishedAt: NOW - 25 * 3_600_000 }),
      task('done', 'done', { finishedAt: NOW - 1000 }),
      task('running', 'failed', { finishedAt: null }),
    ];
    expect(failedLastDay(tasks, NOW).map(t => t.id)).toEqual(['recent-fail', 'recent-timeout']);
  });
});

describe('reviewTasks', () => {
  test('selects only review tasks', () => {
    const tasks = [task('a', 'review'), task('b', 'done'), task('c', 'review')];
    expect(reviewTasks(tasks).map(t => t.id)).toEqual(['a', 'c']);
  });
});

describe('activeTasks', () => {
  test('puts running before queued, oldest first within each group', () => {
    const tasks = [
      task('q1', 'queued', { createdAt: TODAY_START + 1 }),
      task('r2', 'running', { createdAt: TODAY_START + 20 }),
      task('r1', 'running', { createdAt: TODAY_START + 10 }),
      task('done', 'done'),
    ];
    expect(activeTasks(tasks).map(t => t.id)).toEqual(['r1', 'r2', 'q1']);
  });
});

describe('stalledRunning', () => {
  test('flags running tasks whose latest run is silent past the threshold', () => {
    const tasks = [task('a', 'running'), task('b', 'running'), task('c', 'queued')];
    const runsByTask = { a: [run('a', 1)], b: [run('b', 1)], c: [run('c', 1)] };
    const silent: Record<string, number | null> = { 'r-a-1': 3 * 60_000, 'r-b-1': 10_000, 'r-c-1': 9 * 60_000 };
    expect(stalledRunning(tasks, runsByTask, id => silent[id]).map(t => t.id)).toEqual(['a']);
  });

  test('unknown silence or missing runs never count as stalled', () => {
    const tasks = [task('a', 'running'), task('b', 'running')];
    const runsByTask = { a: [run('a', 1)] };
    expect(stalledRunning(tasks, runsByTask, () => null)).toEqual([]);
    expect(stalledRunning(tasks, runsByTask, () => undefined)).toEqual([]);
  });
});

describe('latestRun', () => {
  test('returns null for empty or missing runs', () => {
    expect(latestRun(undefined)).toBeNull();
    expect(latestRun([])).toBeNull();
  });

  test('picks the highest attempt', () => {
    const runs = [run('t', 1), run('t', 3), run('t', 2)];
    expect(latestRun(runs)?.attempt).toBe(3);
  });
});

describe('lastFinishedAt', () => {
  test('returns the newest finishedAt among finished tasks', () => {
    const tasks = [
      task('a', 'done', { finishedAt: TODAY_START + 100 }),
      task('b', 'merged', { finishedAt: TODAY_START + 500 }),
      task('c', 'running', { finishedAt: null }),
    ];
    expect(lastFinishedAt(tasks)).toBe(TODAY_START + 500);
  });

  test('returns null when nothing has finished', () => {
    expect(lastFinishedAt([task('a', 'running')])).toBeNull();
  });
});

describe('isFinished / hourMinute', () => {
  test('isFinished needs a finishedAt and a non-live status', () => {
    expect(isFinished(task('a', 'done', { finishedAt: NOW }))).toBe(true);
    expect(isFinished(task('b', 'running', { finishedAt: NOW }))).toBe(false);
    expect(isFinished(task('c', 'done', { finishedAt: null }))).toBe(false);
  });

  test('hourMinute formats local HH:MM', () => {
    expect(hourMinute(new Date(2026, 10, 11, 9, 5).getTime())).toBe('09:05');
  });
});