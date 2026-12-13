import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, test, vi } from 'vitest';
import { TaskActions } from '../../web/src/components/TaskActions.js';
import { JobCheck } from '../../web/src/ui/JobCheck.js';
import { Jobs, RunResultChip, Status, jobStatusFilters } from '../../web/src/ui/Jobs.js';
import { runClock } from '../../web/src/ui/model.js';

vi.mock('../../web/src/components/TerminalPanel.js', () => ({ TerminalPanel: () => null }));

import {
  addEvents,
  buildLogRows,
  eventText,
  FleetStore,
  formatClock,
  formatElapsed,
  groupByRepo,
  initialFleetState,
  mergeErrorMessage,
  mergeUsageRows,
  needsForceMerge,
  reduceFleet,
  runOutcomeChip,
  type RunsLoadState,
  taskActions,
  taskCounts,
  taskProgress,
} from '../../web/src/store.js';
import type {
  FleetEvent,
  Plan,
  Run,
  StoredEvent,
  Task,
  TaskStatus,
} from '../../shared/types.js';
import type { RunModelUsage } from '../../shared/model-data.js';
import { summarizeTaskUsage } from '../../shared/model-data.js';

function makePlan(id: string, over: Partial<Plan> = {}): Plan {
  return {
    id,
    name: `Plan ${id}`,
    slug: id,
    repoPath: 'C:\\repo',
    baseBranch: 'main',
    createdAt: 0,
    ...over,
  };
}

function makeTask(id: string, over: Partial<Task> = {}): Task {
  return {
    id,
    planId: 'p-1',
    title: `Task ${id}`,
    agent: 'fake',
    status: 'queued',
    branch: `fleet/plan/${id}`,
    worktreePath: `C:\\wt\\${id}`,
    checkCmd: null,
    createdAt: 0,
    finishedAt: null,
    ...over,
  };
}

function makeRun(id: string, over: Partial<Run> = {}): Run {
  return {
    id,
    taskId: 't-1',
    attempt: 1,
    agent: 'fake',
    model: null,
    brief: 'hi',
    note: null,
    status: 'queued',
    pid: null,
    exitCode: null,
    startedAt: null,
    endedAt: null,
    durationMs: null,
    checkPassed: null,
    inputTokens: null,
    outputTokens: null,
    costUsd: null,
    finalMessage: null,
    errorCategory: null,
    sessionId: null,
    ...over,
  };
}

function makeEvent(runId: string, seq: number, event: FleetEvent): StoredEvent {
  return { runId, seq, ts: seq * 1000, event };
}

function taskWith(status: TaskStatus, id = `t-${status}`): Task {
  return makeTask(id, { status });
}

test('log buffers retain recent events and evict old run buffers', () => {
  let state = addEvents(initialFleetState(), 'large', Array.from({length:4_100}, (_,index)=>makeEvent('large',index+1,{kind:'message',text:'event'})));
  expect(state.eventsByRun.large).toHaveLength(4_000);
  expect(state.eventsByRun.large![0]!.seq).toBe(101);
  for(let index=0;index<30;index++) state=addEvents(state,`r-${index}`,[makeEvent(`r-${index}`,1,{kind:'message',text:'latest'})]);
  expect(Object.keys(state.eventsByRun)).toHaveLength(30);
  expect(state.eventsByRun.large).toBeUndefined();
});

describe('reduceFleet', () => {
  test('starts empty', () => {
    const state = initialFleetState();
    expect(state.plans).toEqual([]);
    expect(state.tasks).toEqual([]);
    expect(state.runsByTask).toEqual({});
    expect(state.eventsByRun).toEqual({});
  });

  test('upserts plans by id instead of duplicating them', () => {
    let state = initialFleetState();
    state = reduceFleet(state, { type: 'plan', plan: makePlan('p-1', { name: 'A' }) });
    state = reduceFleet(state, { type: 'plan', plan: makePlan('p-1', { name: 'B' }) });

    expect(state.plans).toHaveLength(1);
    expect(state.plans[0]?.name).toBe('B');
  });

  test('upserts tasks by id so status changes replace the row', () => {
    let state = initialFleetState();
    state = reduceFleet(state, { type: 'task', task: makeTask('t-1', { status: 'queued' }) });
    state = reduceFleet(state, { type: 'task', task: makeTask('t-1', { status: 'running' }) });

    expect(state.tasks).toHaveLength(1);
    expect(state.tasks[0]?.status).toBe('running');
  });

  test('keeps runs per task ordered by attempt', () => {
    let state = initialFleetState();
    state = reduceFleet(state, {
      type: 'run',
      run: makeRun('r-2', { taskId: 't-1', attempt: 2 }),
    });
    state = reduceFleet(state, {
      type: 'run',
      run: makeRun('r-1', { taskId: 't-1', attempt: 1 }),
    });

    expect(state.runsByTask['t-1']?.map((run) => run.attempt)).toEqual([1, 2]);
  });

  test('appends events to their run without mutating the previous state', () => {
    const empty = initialFleetState();
    const first = reduceFleet(empty, {
      type: 'event',
      taskId: 't-1',
      stored: makeEvent('r-1', 1, { kind: 'message', text: 'a' }),
    });
    const second = reduceFleet(first, {
      type: 'event',
      taskId: 't-1',
      stored: makeEvent('r-1', 2, { kind: 'message', text: 'b' }),
    });

    expect(empty.eventsByRun).toEqual({});
    expect(first.eventsByRun['r-1']?.map((event) => event.seq)).toEqual([1]);
    expect(second.eventsByRun['r-1']?.map((event) => event.seq)).toEqual([1, 2]);
  });
});

describe('model usage rows', () => {
  function usageRow(over: Partial<RunModelUsage> = {}): RunModelUsage {
    return {
      runId: 'r-1', taskId: 't-1', agent: 'qodercli', model: 'qfmodel', provider: null, day: '2026-11-09',
      inputTokens: 100, cachedInputTokens: null, outputTokens: 40, reasoningTokens: null,
      tokenSource: 'reported', credits: null, billable: null, creditSource: null, updatedAt: 0, ...over,
    };
  }

  test('keeps per-model rows under their task and upserts by run and model', () => {
    let state = reduceFleet(initialFleetState(), { type: 'modelUsage', taskId: 't-1', row: usageRow() });
    state = reduceFleet(state, { type: 'modelUsage', taskId: 't-1', row: usageRow({ inputTokens: 250 }) });
    state = reduceFleet(state, { type: 'modelUsage', taskId: 't-1', row: usageRow({ model: 'Qwen3.8-Flash' }) });

    const rows = state.modelUsageByTask['t-1']!;
    expect(rows).toHaveLength(2);
    expect(rows.find((row) => row.model === 'qfmodel')!.inputTokens).toBe(250);
  });

  test('mergeUsageRows prefers the incoming row without duplicating', () => {
    const merged = mergeUsageRows([usageRow()], [usageRow({ outputTokens: 99 })]);
    expect(merged).toHaveLength(1);
    expect(merged[0]!.outputTokens).toBe(99);
  });
});

describe('review status', () => {
  test('renders the neutral "Chờ duyệt" badge', () => {
    const html = renderToStaticMarkup(createElement(Status, { task: taskWith('review') }));
    expect(html).toContain('Chờ duyệt');
    expect(html).toContain('badge plain');
    expect(html).not.toContain('badge warn');
    expect(html).not.toContain('badge bad');
  });

  test('renders localized badges for timeout and quota with bad tone', () => {
    const timeoutHtml = renderToStaticMarkup(createElement(Status, { task: taskWith('timeout') }));
    expect(timeoutHtml).toContain('Quá hạn');
    expect(timeoutHtml).toContain('badge bad');

    const quotaHtml = renderToStaticMarkup(createElement(Status, { task: taskWith('quota') }));
    expect(quotaHtml).toContain('Hết quota');
    expect(quotaHtml).toContain('badge bad');
  });

  test.each([
    [{ status: 'done', checkPassed: true }, '✓ Check đạt'],
    [{ status: 'failed', checkPassed: false, errorCategory: 'check' }, '✗ Check lỗi'],
    [{ status: 'failed', errorCategory: 'permission' }, '⚠ Lỗi agent'],
    [{ status: 'timeout' }, '⏱ Hết giờ'],
    [{ status: 'done', checkPassed: null }, 'Không có check'],
  ] as const)('shows the latest run outcome %j as %s', (over, text) => {
    expect(runOutcomeChip(makeRun('r-1', over), (_en, vi) => vi).text).toBe(text);
  });

  test('renders the outcome chip only next to a review task', () => {
    const review = renderToStaticMarkup(createElement(RunResultChip, {
      task: taskWith('review'), run: makeRun('r-1', { status: 'done', checkPassed: true }),
    }));
    expect(review).toContain('✓ Check đạt');
    expect(review).toContain('run-result ok');
    const merged = renderToStaticMarkup(createElement(RunResultChip, {
      task: taskWith('merged'), run: makeRun('r-1', { status: 'done', checkPassed: true }),
    }));
    expect(merged).toBe('');
  });

  test('renders waiting_capacity as "Chờ chỗ" with warn tone and retry details', () => {
    const retryAt = new Date(2026, 10, 23, 14, 25, 0).getTime();
    const withDetails = renderToStaticMarkup(createElement(Status, {
      task: makeTask('t-cap', {
        status: 'waiting_capacity',
        capacityRetryCount: 1,
        capacityMaxRetries: 3,
        capacityRetryAt: retryAt,
      }),
    }));
    expect(withDetails).toContain('Chờ chỗ (1/3 · 14:25)');
    expect(withDetails).toContain('badge warn');
    expect(withDetails).not.toContain('badge bad');
    expect(withDetails).not.toContain('Lỗi');

    const bare = renderToStaticMarkup(createElement(Status, { task: taskWith('waiting_capacity') }));
    expect(bare).toContain('Chờ chỗ');
    expect(bare).toContain('badge warn');
    expect(bare).not.toContain('badge bad');

    expect(runClock('waiting_capacity', null, null, retryAt, retryAt)).toBe('14:25');
    expect(runClock('waiting_capacity', null, null, retryAt)).toBeNull();
  });

  test('puts the review filter first after All and keeps legacy done separate', () => {
    expect(jobStatusFilters.map(filter => filter.id)).toEqual(['all', 'review', 'running', 'waiting', 'queued', 'done', 'failed']);
    expect(jobStatusFilters[1]!.match('review')).toBe(true);
    expect(jobStatusFilters[1]!.match('done')).toBe(false);
    expect(jobStatusFilters.find(filter => filter.id === 'done')!.match('done')).toBe(true);
    expect(jobStatusFilters.find(filter => filter.id === 'queued')!.match('waiting_capacity')).toBe(true);
    expect(jobStatusFilters.find(filter => filter.id === 'failed')!.match('waiting_capacity')).toBe(false);
  });

  test('renders waiting_capacity banner in Jobs detail panel and counts it under waiting', () => {
    const retryAt = new Date(2026, 10, 23, 14, 25, 9).getTime();
    const waitTask = makeTask('t-cap', {
      agent: 'agy',
      status: 'waiting_capacity',
      capacityRetryCount: 2,
      capacityMaxRetries: 3,
      capacityRetryAt: retryAt,
      capacityReason: '503 No capacity available',
    });
    const state = {
      ...initialFleetState(),
      plans: [makePlan('p-1')],
      tasks: [waitTask],
      runsByTask: {
        't-cap': [makeRun('r-1', { taskId: 't-cap', agent: 'agy', status: 'failed', errorCategory: 'capacity' })],
      },
    };
    const html = renderToStaticMarkup(createElement(Jobs, {
      state,
      selectedId: 't-cap',
      onSelect: () => {},
      onCreate: () => {},
      loaded: true,
      error: null,
      reload: () => {},
      loadEvents: () => {},
      logState: () => ({ loaded: true, error: null }),
      snapshot: null,
    }));
    expect(html).toContain('capacity-wait-banner');
    expect(html).toContain('Chờ chỗ (2/3) · Tự động thử lại lúc 14:25:09 — 503 No capacity available');
    expect(taskCounts([waitTask, taskWith('queued', 't-q')])).toEqual({
      running: 0,
      waiting: 2,
      failed: 0,
      review: 0,
      done: 0,
    });
  });
});

describe('summarizeTaskUsage', () => {
  const row = (over: Partial<RunModelUsage>): RunModelUsage => ({
    runId: 'r-1', taskId: 't-1', agent: 'qodercli', model: 'a', provider: null, day: '2026-11-09',
    inputTokens: 100, cachedInputTokens: null, outputTokens: 40, reasoningTokens: null,
    tokenSource: 'reported', credits: null, billable: null, creditSource: null, updatedAt: 0, ...over,
  });

  test('sums input and output per task and marks measured rows', () => {
    const summaries = summarizeTaskUsage([
      row({ model: 'a', inputTokens: 100, outputTokens: 40 }),
      row({ model: 'b', inputTokens: 300, outputTokens: 10, tokenSource: 'measured' }),
    ]);
    expect(summaries.get('t-1')).toEqual({ taskId: 't-1', totalTokens: 450, measured: true, model: 'b' });
  });

  test('returns null, never zero, when no row reports tokens', () => {
    const summaries = summarizeTaskUsage([row({ inputTokens: null, outputTokens: null })]);
    expect(summaries.get('t-1')).toEqual({ taskId: 't-1', totalTokens: null, measured: false, model: null });
  });
});

describe('addEvents', () => {
  test('merges by seq, keeps order and ignores duplicates', () => {
    const state = initialFleetState();
    const seeded = addEvents(state, 'r-1', [
      makeEvent('r-1', 2, { kind: 'message', text: 'two' }),
      makeEvent('r-1', 1, { kind: 'message', text: 'one' }),
    ]);
    const merged = addEvents(seeded, 'r-1', [
      makeEvent('r-1', 2, { kind: 'message', text: 'two' }),
      makeEvent('r-1', 3, { kind: 'raw', stream: 'stdout', text: 'three' }),
    ]);

    expect(merged.eventsByRun['r-1']?.map((event) => event.seq)).toEqual([1, 2, 3]);
    expect(merged.eventsByRun['r-1']).toHaveLength(3);
  });
});

describe('taskCounts', () => {
  test('counts running, waiting, failed and finished tasks', () => {
    const counts = taskCounts([
      taskWith('running', 't-a'),
      taskWith('running', 't-b'),
      taskWith('queued', 't-c'),
      taskWith('review', 't-r'),
      taskWith('done', 't-d'),
      taskWith('merged', 't-e'),
      taskWith('failed', 't-f'),
      taskWith('timeout', 't-g'),
      taskWith('taken_over', 't-h'),
      taskWith('interrupted', 't-i'),
      taskWith('discarded', 't-j'),
    ]);

    // The Lỗi chip covers the three statuses a person has to act on; taken_over
    // and discarded need no attention, so they are only ever visible under "all".
    // Review is its own bucket and must not inflate done or failed.
    expect(counts).toEqual({ running: 2, waiting: 1, failed: 3, review: 1, done: 2 });
  });
});

describe('taskProgress', () => {
  test('counts done and merged as finished', () => {
    const progress = taskProgress([
      taskWith('done', 't-a'),
      taskWith('merged', 't-b'),
      taskWith('running', 't-c'),
      taskWith('failed', 't-d'),
      taskWith('queued', 't-e'),
    ]);

    expect(progress).toEqual({ done: 2, total: 5 });
  });
});

describe('groupByRepo', () => {
  test('groups plans by repo and tasks by plan with progress', () => {
    const plans = [
      makePlan('p-1', { name: 'One', repoPath: 'C:\\work\\app', createdAt: 1 }),
      makePlan('p-2', { name: 'Two', repoPath: 'C:\\work\\app', createdAt: 2 }),
      makePlan('p-3', { name: 'Other', repoPath: 'C:\\work\\other', createdAt: 3 }),
    ];
    const tasks = [
      makeTask('t-1', { planId: 'p-1', status: 'done', createdAt: 1 }),
      makeTask('t-2', { planId: 'p-1', status: 'running', createdAt: 2 }),
      makeTask('t-3', { planId: 'p-2', status: 'merged', createdAt: 3 }),
    ];

    const groups = groupByRepo(plans, tasks);

    expect(groups.map((group) => group.name)).toEqual(['app', 'other']);
    expect(groups[0]?.plans.map((group) => group.plan.id)).toEqual(['p-1', 'p-2']);
    expect(groups[0]?.plans[0]).toMatchObject({ done: 1, total: 2 });
    expect(groups[0]?.plans[1]).toMatchObject({ done: 1, total: 1 });
    expect(groups[1]?.plans[0]?.tasks).toEqual([]);
  });
});

describe('formatClock', () => {
  test('formats local time as HH:MM:SS', () => {
    const ts = new Date(2026, 0, 2, 9, 5, 3).getTime();
    expect(formatClock(ts)).toBe('09:05:03');
  });
});

describe('formatElapsed', () => {
  test('formats seconds, minutes and hours', () => {
    expect(formatElapsed(0)).toBe('0s');
    expect(formatElapsed(4_000)).toBe('4s');
    expect(formatElapsed(65_000)).toBe('1m 05s');
    expect(formatElapsed(3_600_000)).toBe('1h 00m');
    expect(formatElapsed(3_725_000)).toBe('1h 02m');
  });

  test('never shows a negative duration', () => {
    expect(formatElapsed(-5)).toBe('0s');
  });
});

describe('buildLogRows', () => {
  test('groups consecutive raw events into one collapsible row', () => {
    const rows = buildLogRows([
      makeEvent('r-1', 1, { kind: 'message', text: 'hello' }),
      makeEvent('r-1', 2, { kind: 'raw', stream: 'stdout', text: 'x' }),
      makeEvent('r-1', 3, { kind: 'raw', stream: 'stdout', text: 'y' }),
      makeEvent('r-1', 4, { kind: 'command', cmd: 'npm test' }),
    ]);

    expect(rows).toHaveLength(3);
    expect(rows[0]).toMatchObject({ raw: false });
    expect(rows[0]?.events).toHaveLength(1);
    expect(rows[1]).toMatchObject({ raw: true });
    expect(rows[1]?.events.map((event) => event.seq)).toEqual([2, 3]);
    expect(rows[2]?.events[0]?.event.kind).toBe('command');
    expect(new Set(rows.map((row) => row.id)).size).toBe(3);
  });

  test('separates raw runs around normal events', () => {
    const rows = buildLogRows([
      makeEvent('r-1', 1, { kind: 'raw', stream: 'stdout', text: 'a' }),
      makeEvent('r-1', 2, { kind: 'message', text: 'm' }),
      makeEvent('r-1', 3, { kind: 'raw', stream: 'stderr', text: 'b' }),
    ]);

    expect(rows.map((row) => row.raw)).toEqual([true, false, true]);
  });
});

describe('eventText', () => {
  test('renders each event kind as one readable line', () => {
    expect(eventText({ kind: 'message', text: 'xin chào' })).toBe('xin chào');
    expect(eventText({ kind: 'command', cmd: 'npm test' })).toBe('npm test');
    expect(eventText({ kind: 'file_edit', path: 'src/a.ts' })).toBe('src/a.ts');
    expect(eventText({ kind: 'error', text: 'rate limit' })).toBe('rate limit');
    expect(eventText({ kind: 'raw', stream: 'stdout', text: 'noise' })).toBe('noise');
    expect(eventText({ kind: 'session', id: 'ses-1' })).toBe('ses-1');
    expect(eventText({ kind: 'status', status: 'running' })).toContain('running');
    expect(eventText({ kind: 'check', cmd: 'npm test', passed: true, output: '' })).toContain(
      'npm test',
    );
  });
});

describe('taskActions', () => {
  test.each(['queued', 'waiting_capacity', 'merged', 'discarded', 'running', 'taken_over', 'review', 'done', 'failed', 'timeout', 'interrupted'] as const)('terminal button visibility for %s', (status) => {
    const html = renderToStaticMarkup(createElement(TaskActions, { task: taskWith(status), baseBranch: 'main' }));
    const label = status === 'running' ? 'Tiếp quản terminal' : 'Mở terminal';
    expect(html.includes(label)).toBe(!['queued', 'waiting_capacity', 'merged', 'discarded'].includes(status));
  });
  test('maps each status to the actions the task supports', () => {
    expect(taskActions('running')).toEqual(['stop']);
    expect(taskActions('waiting_capacity')).toEqual(['stop', 'discard']);
    expect(taskActions('taken_over')).toEqual(['markDone']);
    expect(taskActions('review')).toEqual(['merge', 'discard']);
    expect(taskActions('done')).toEqual(['merge', 'discard']);
    expect(taskActions('failed')).toEqual(['merge', 'discard']);
    expect(taskActions('timeout')).toEqual(['merge', 'discard']);
    expect(taskActions('quota')).toEqual(['merge', 'discard']);
    expect(taskActions('interrupted')).toEqual(['discard']);
  });

  test('renders Stop, Retry and overflow Discard controls for waiting_capacity', () => {
    const html = renderToStaticMarkup(createElement(TaskActions, { task: taskWith('waiting_capacity'), baseBranch: 'main' }));
    expect(html).toContain('Dừng');
    expect(html).toContain('Thử lại');
    expect(html).toContain('Thao tác khác');
    expect(html).not.toContain('Mở terminal');
  });

  test('a review run with a failed check or agent error needs explicit force', () => {
    expect(needsForceMerge(makeRun('r-1', { status: 'done', checkPassed: false }))).toBe(true);
    expect(needsForceMerge(makeRun('r-1', { status: 'done', errorCategory: 'permission' }))).toBe(true);
    expect(needsForceMerge(makeRun('r-1', { status: 'timeout' }))).toBe(true);
    expect(needsForceMerge(makeRun('r-1', { status: 'done', checkPassed: true }))).toBe(false);
    expect(needsForceMerge(null)).toBe(false);
  });

  test('header distinguishes a passing fleet check from a blocked agent', () => {
    const html = renderToStaticMarkup(createElement(JobCheck, {
      run: makeRun('r-1', { status: 'failed', checkPassed: true, errorCategory: 'permission' }),
    }));
    expect(html).toContain('Kiểm tra: PASS');
    expect(html).toContain('role="alert"');
    expect(html).toContain('Agent bị từ chối quyền');
    expect(html).toContain('Mở terminal');
  });

  test('offers no actions while queued or once the task is final', () => {
    expect(taskActions('queued')).toEqual([]);
    expect(taskActions('merged')).toEqual([]);
    expect(taskActions('discarded')).toEqual([]);
  });
});

describe('mergeErrorMessage', () => {
  test('shows the stderr of a non-conflict merge error', () => {
    expect(mergeErrorMessage({ ok: false, reason: 'error', message: 'hook failed' }, 'main')).toBe('Merge lỗi: hook failed');
  });
  test('renders each failure reason in Vietnamese', () => {
    expect(mergeErrorMessage({ ok: false, reason: 'dirty' }, 'main')).toBe(
      'Repo gốc còn thay đổi chưa commit',
    );
    expect(
      mergeErrorMessage({ ok: false, reason: 'dirty', overlapping: ['a.ts', 'b.ts'] }, 'main'),
    ).toBe('Repo gốc còn file chưa commit trùng với thay đổi của task: a.ts, b.ts');
    expect(
      mergeErrorMessage({ ok: false, reason: 'dirty', files: ['c.ts'] }, 'main'),
    ).toBe('Repo gốc còn thay đổi chưa commit: c.ts');
    expect(mergeErrorMessage({ ok: false, reason: 'wrong_branch' }, 'main')).toBe(
      'Repo gốc không ở nhánh main',
    );
    expect(
      mergeErrorMessage({ ok: false, reason: 'conflict', files: ['README.md', 'a.ts'] }, 'main'),
    ).toBe('Xung đột: README.md, a.ts');
  });

  test('handles a conflict without a file list', () => {
    expect(mergeErrorMessage({ ok: false, reason: 'conflict' }, 'main')).toBe('Xung đột');
  });
});

describe('FleetStore and runsLoadState', () => {
  test('initialFleetState starts with runsLoadState refreshing: true', () => {
    const state = initialFleetState();
    expect(state.runsLoadState).toEqual({
      loaded: false,
      refreshing: true,
      error: null,
    });
  });

  test('bootstrap transitions runsLoadState to loaded on success and merges runs', async () => {
    const mockRuns = [
      makeRun('r-1', { taskId: 't-1', inputTokens: 50, outputTokens: 25 }),
    ];
    const mockTasks = [makeTask('t-1')];
    const mockPlans = [makePlan('p-1')];

    const mockApi = {
      listPlans: vi.fn().mockResolvedValue(mockPlans),
      listTasks: vi.fn().mockResolvedValue(mockTasks),
      listRuns: vi.fn().mockResolvedValue(mockRuns),
    };

    const store = new FleetStore({ api: mockApi });
    expect(store.runsLoadState).toEqual({ loaded: false, refreshing: true, error: null });

    const emitSpy = vi.fn();
    store.subscribe(emitSpy);

    const bootstrapPromise = store.bootstrap();
    // During hydration, refreshing is true
    expect(store.runsLoadState.refreshing).toBe(true);

    await bootstrapPromise;

    expect(store.runsLoadState).toEqual({ loaded: true, refreshing: false, error: null });
    expect(store.state.runsByTask['t-1']).toHaveLength(1);
    expect(store.state.runsByTask['t-1']![0]!.id).toBe('r-1');
    expect(emitSpy).toHaveBeenCalled();
  });

  test('bootstrap transitions runsLoadState to error when listRuns rejects', async () => {
    const mockApi = {
      listPlans: vi.fn().mockResolvedValue([]),
      listTasks: vi.fn().mockResolvedValue([]),
      listRuns: vi.fn().mockRejectedValue(new Error('503 Service Unavailable')),
    };

    const store = new FleetStore({ api: mockApi });
    await store.bootstrap();

    expect(store.runsLoadState).toEqual({
      loaded: false,
      refreshing: false,
      error: '503 Service Unavailable',
    });
    expect(store.error).toBe('503 Service Unavailable');
  });

  test('preserves and replays WebSocket frames received during hydration', async () => {
    let resolveRuns: (value: Run[]) => void;
    const runsPromise = new Promise<Run[]>((res) => {
      resolveRuns = res;
    });

    const mockApi = {
      listPlans: vi.fn().mockResolvedValue([]),
      listTasks: vi.fn().mockResolvedValue([makeTask('t-1', { status: 'queued' })]),
      listRuns: vi.fn().mockReturnValue(runsPromise),
    };

    const store = new FleetStore({ api: mockApi });
    const bootstrapPromise = store.bootstrap();

    expect(store.hydrating).toBe(true);

    // Simulate WebSocket push arriving while bootstrap is in flight
    const wsTaskUpdate = makeTask('t-1', { status: 'running' });
    store.handleMessage({ type: 'task', task: wsTaskUpdate });

    // Ensure it was buffered in pendingFrames
    expect(store.pendingFrames).toHaveLength(1);

    // Now resolve runs
    resolveRuns!([makeRun('r-1', { taskId: 't-1' })]);
    await bootstrapPromise;

    expect(store.hydrating).toBe(false);
    expect(store.pendingFrames).toHaveLength(0);

    // The task should have the status from the WS push ('running'), not the snapshot ('queued')
    expect(store.state.tasks.find((t) => t.id === 't-1')?.status).toBe('running');
    expect(store.state.runsByTask['t-1']).toHaveLength(1);
  });

  test('fills the log gap even if a new live line arrives before the snapshot finishes', async () => {
    const runId = 'r-1';
    const event = (seq: number) => makeEvent(runId, seq, { kind: 'message', text: `Line ${seq}` });
    let finishSnapshot!: (runs: Run[]) => void;
    const mockApi = {
      listPlans: vi.fn().mockResolvedValue([]),
      listTasks: vi.fn().mockResolvedValue([makeTask('t-1')]),
      listRuns: vi.fn(() => new Promise<Run[]>((resolve) => { finishSnapshot = resolve; })),
      events: vi.fn(async (_id: string, options: { afterSeq?: number }) =>
        options.afterSeq === undefined ? [event(1)] : [event(2), event(3)].filter((e) => e.seq > options.afterSeq!)),
    };
    const store = new FleetStore({ api: mockApi });
    await store.fetchEvents(runId);
    const reconnect = store.bootstrap();
    store.handleMessage({ type: 'event', taskId: 't-1', stored: event(3) });
    finishSnapshot([makeRun(runId)]);
    await reconnect;

    expect(mockApi.events).toHaveBeenLastCalledWith(runId, { afterSeq: 1, tail: 4_000 });
    expect(store.state.eventsByRun[runId]?.map((e) => e.seq)).toEqual([1, 2, 3]);
  });

  test('retryRuns retries loading all runs when called without taskId', async () => {
    let callCount = 0;
    const mockApi = {
      listPlans: vi.fn().mockResolvedValue([]),
      listTasks: vi.fn().mockResolvedValue([]),
      listRuns: vi.fn().mockImplementation(async () => {
        callCount++;
        if (callCount === 1) throw new Error('Initial network error');
        return [makeRun('r-1', { taskId: 't-1' })];
      }),
    };

    const store = new FleetStore({ api: mockApi });
    await store.bootstrap();

    expect(store.runsLoadState.error).toBe('Initial network error');
    expect(store.runsLoadState.loaded).toBe(false);

    // Retry loading all runs
    await store.retryRuns();

    expect(store.runsLoadState).toEqual({
      loaded: true,
      refreshing: false,
      error: null,
    });
    expect(store.state.runsByTask['t-1']).toHaveLength(1);
  });

  test('refresh triggers bootstrap', async () => {
    const mockApi = {
      listPlans: vi.fn().mockResolvedValue([makePlan('p-new')]),
      listTasks: vi.fn().mockResolvedValue([]),
      listRuns: vi.fn().mockResolvedValue([]),
    };

    const store = new FleetStore({ api: mockApi });
    await store.refresh();

    expect(store.state.plans).toHaveLength(1);
    expect(store.state.plans[0]!.id).toBe('p-new');
    expect(store.runsLoadState.loaded).toBe(true);
  });
});
