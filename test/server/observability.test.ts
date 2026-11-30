import { existsSync, mkdtempSync, readFileSync, rmSync, utimesSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { afterEach, describe, expect, test, vi } from 'vitest';
import type { RunModelUsage } from '../../shared/model-data.js';
import type { ProcessResourceSample, RunObservation } from '../../shared/observability.js';
import type { Run, StoredEvent, Task } from '../../shared/types.js';
import { Bus } from '../../server/bus.js';
import { ModelUsageLedger } from '../../server/model-usage.js';
import { Observability, attributeProcesses, parseNativeSample, summarizeUsage } from '../../server/observability.js';
import { files } from '../../server/paths.js';
import { Store } from '../../server/store.js';

const directories: string[] = [];
const observers: Observability[] = [];
afterEach(() => {
  observers.splice(0).forEach((observer) => observer.close());
  vi.useRealTimers();
  for (const directory of directories.splice(0)) {
    const resolved = path.resolve(directory);
    if (path.dirname(resolved) !== path.resolve(os.tmpdir()) || !path.basename(resolved).startsWith('fleet-observability-')) {
      throw new Error(`Unexpected cleanup target: ${resolved}`);
    }
    rmSync(resolved, { recursive: true, force: true });
  }
});

function temporary(): string {
  const directory = mkdtempSync(path.join(os.tmpdir(), 'fleet-observability-'));
  directories.push(directory);
  return directory;
}

function processSample(pid: number, parentPid: number, cpuTimeMs = 100): ProcessResourceSample {
  return { pid, parentPid, name: 'agent.exe', cpuTimeMs, cpuPercent: 2, memoryBytes: 1_000, startedAt: 1_000 };
}

function native(now = Date.now(), processes = [processSample(11, 1)]): Record<string, unknown> {
  return { sampledAt: now, scope: 'desktop-process-tree', cpuPercent: 2, memoryBytes: 5_000,
    peakMemoryBytes: 6_000, cpuTimeMs: 100, processCount: processes.length, gpu: null, processes };
}

function run(patch: Partial<Run> = {}): Run {
  return { id: 'r-one', taskId: 't-one', attempt: 1, agent: 'codex', model: null, brief: 'do it', note: null,
    status: 'running', pid: 11, exitCode: null, startedAt: Date.now() - 1_000, endedAt: null,
    durationMs: null, checkPassed: null, inputTokens: null, outputTokens: null, costUsd: null,
    finalMessage: null, errorCategory: null, sessionId: null, ...patch };
}

function task(): Task {
  return { id: 't-one', planId: 'p-one', title: 'Work', agent: 'codex', status: 'running', branch: 'main',
    worktreePath: 'C:\\worktree', checkCmd: null, createdAt: Date.now(), finishedAt: null };
}

function setup(runs = [run()], events: StoredEvent[] = [], directory = temporary()) {
  const bus = new Bus();
  const store = {
    listTasks: () => [task()], listRuns: () => runs,
    listPlans: () => [{ id: 'p-one' }], readEvents: (id: string) => events.filter((event) => event.runId === id),
  } as unknown as Store;
  const observer = new Observability(store, bus, directory);
  observers.push(observer);
  return { observer, bus, directory, runs };
}

describe('native resource validation', () => {
  test('preserves private RAM and app/agent split without replacing legacy working set', () => {
    const sample = { ...native(10_000), privateMemoryBytes: 3_000, appMemoryBytes: 2_000, agentMemoryBytes: 1_000,
      processes: [{ ...processSample(11, 1), privateMemoryBytes: 300 }] };
    expect(parseNativeSample(sample, 10_001)).toMatchObject({ memoryBytes: 5_000,
      privateMemoryBytes: 3_000, appMemoryBytes: 2_000, agentMemoryBytes: 1_000,
      processes: [{ privateMemoryBytes: 300 }] });
  });
  test.each(['privateMemoryBytes', 'appMemoryBytes', 'agentMemoryBytes'])('rejects malformed optional RAM field %s', field => {
    for (const value of [-1, null, '123', Number.NaN]) {
      expect(parseNativeSample({ ...native(10_000), [field]: value }, 10_001)).toBeNull();
    }
  });
  test('legacy samples keep the split unknown and reject malformed process private RAM', () => {
    expect(parseNativeSample(native(10_000), 10_001)?.appMemoryBytes).toBeUndefined();
    expect(parseNativeSample({ ...native(10_000), processes: [{ ...processSample(11, 1), privateMemoryBytes: -1 }] }, 10_001)).toBeNull();
  });
  test('accepts a fresh native sample and preserves optional process birth time', () => {
    expect(parseNativeSample(native(10_000), 10_001)?.processes[0]?.startedAt).toBe(1_000);
  });
  test('preserves native desktop and whole-system GPU scopes and accepts legacy GPU samples', () => {
    const gpu = { name: 'NVIDIA GPU', utilizationPercent: 34, memoryBytes: 1_024 };
    expect(parseNativeSample({ ...native(10_000), gpu: { ...gpu, scope: 'system' } }, 10_001)?.gpu)
      .toEqual({ ...gpu, scope: 'system' });
    expect(parseNativeSample({ ...native(10_000), gpu: { ...gpu, scope: 'desktop-process-tree' } }, 10_001)?.gpu)
      .toEqual({ ...gpu, scope: 'desktop-process-tree' });
    expect(parseNativeSample({ ...native(10_000), gpu }, 10_001)?.gpu).toEqual(gpu);
    expect(parseNativeSample({ ...native(10_000), gpu: { ...gpu, scope: 'app' } }, 10_001)).toBeNull();
  });
  test.each([
    { sampledAt: 1 }, { sampledAt: 40_000 }, { cpuPercent: 101 }, { memoryBytes: -1 },
    { cpuTimeMs: Number.NaN }, { processes: [processSample(11, 1), processSample(11, 1)] },
    { processes: [{ ...processSample(11, 1), parentPid: '1' }] },
    { gpu: { name: 'GPU', utilizationPercent: 110, memoryBytes: 0 } },
  ])('rejects stale, invalid or duplicated telemetry: %j', (patch) => {
    expect(parseNativeSample({ ...native(20_000), ...patch }, 20_001)).toBeNull();
  });
});

test('exposes the three largest processes by private RAM in the current resource sample', () => {
  const { observer, directory } = setup();
  const processes = [100, 400, 200, 300].map((bytes, index) => ({ ...processSample(index + 10, 1), privateMemoryBytes: bytes }));
  writeFileSync(path.join(directory, 'resources.json'), JSON.stringify({ ...native(Date.now(), processes),
    privateMemoryBytes: 1_000, appMemoryBytes: 700, agentMemoryBytes: 300 }));
  const sample = observer.snapshot().resource;
  expect(sample).toMatchObject({ memoryBytes: 5_000, privateMemoryBytes: 1_000, appMemoryBytes: 700, agentMemoryBytes: 300 });
  expect(sample.topProcesses?.map(process => process.pid)).toEqual([11, 13, 12]);
});

test('attributes descendants to the nearest run and tolerates parent cycles', () => {
  const grouped = attributeProcesses([
    processSample(11, 1), processSample(12, 11), processSample(13, 12),
    processSample(14, 13), processSample(15, 99), processSample(90, 91), processSample(91, 90),
  ], [{ id: 'outer', pid: 11 }, { id: 'inner', pid: 13 }]);
  expect(grouped.get('outer')?.map((entry) => entry.pid)).toEqual([11, 12]);
  expect(grouped.get('inner')?.map((entry) => entry.pid)).toEqual([13, 14]);
  expect([...grouped.values()].flat()).toHaveLength(4);
});

test('usage totals preserve unknown values, zero charges, and coverage', () => {
  const observation = (patch: Partial<RunObservation>): RunObservation => ({
    taskId: 't-one', runId: 'r-one', agent: 'codex', status: 'done', model: null, modelSource: 'unknown',
    models: [], currentActivity: '', lastEventAt: null, silentForMs: null, inputTokens: null, outputTokens: null,
    costUsd: null, credits: null, reportedCredits: null, usageByModel: [], resources: null, ...patch,
  });
  const summary = summarizeUsage('p-one', [task()], [observation({ inputTokens: 12, outputTokens: 4, costUsd: 0 }),
    observation({ runId: 'r-two', credits: 2.5 }), observation({ runId: 'r-three' })]);
  expect(summary.inputTokens).toBe(12);
  expect(summary.costUsd).toBe(0);
  expect(summary.credits).toBe(2.5);
  expect(summary.coverage).toEqual({ tokenRuns: 1, costRuns: 1, creditRuns: 1, totalRuns: 3 });
  expect(summary.resources.peakMemoryBytes).toBeNull();
  expect(summarizeUsage(null, [], []).inputTokens).toBeNull();
});

test('falls back to server-only metrics for missing/stale desktop data and exposes system RAM separately', () => {
  const { observer, directory } = setup();
  writeFileSync(path.join(directory, 'resources.json'), JSON.stringify(native(Date.now() - 30_000)));
  const snapshot = observer.snapshot();
  expect(snapshot.resource.scope).toBe('server-only');
  expect(snapshot.resource.memoryBytes).toBeGreaterThan(0);
  expect(snapshot.resource.processCount).toBe(1);
  expect(snapshot.system.totalMemoryBytes).toBeGreaterThan(0);
  expect(snapshot.app.desktop).toBe(false);
  expect(snapshot.usage.inputTokens).toBeNull();
  expect(snapshot.usage.credits).toBeNull();
});

test('uses persisted run totals without double-counting historical usage; aggregates live credits and model', () => {
  const initialEvents: StoredEvent[] = [
    { runId: 'r-one', seq: 1, ts: Date.now(), event: { kind: 'usage', inputTokens: 100, outputTokens: 10, costUsd: 0.2 } },
  ];
  const { observer, bus } = setup([run({ inputTokens: 100, outputTokens: 10, costUsd: 0.2 })], initialEvents);
  observer.start();
  const model = { runId: 'r-one', seq: 2, ts: Date.now(), event: { kind: 'model', model: 'small-model', source: 'reported' } } as unknown as StoredEvent;
  const credit = { runId: 'r-one', seq: 3, ts: Date.now(), event: { kind: 'usage', credits: 1.5 } } as unknown as StoredEvent;
  bus.emit({ type: 'event', taskId: 't-one', stored: model });
  bus.emit({ type: 'event', taskId: 't-one', stored: credit });
  bus.emit({ type: 'event', taskId: 't-one', stored: credit });
  bus.emit({ type: 'event', taskId: 't-one', stored: { runId: 'r-one', seq: 4, ts: Date.now(), event: { kind: 'command', cmd: 'npm test' } } });
  const snapshot = observer.snapshot();
  expect(snapshot.usage.inputTokens).toBe(100);
  expect(snapshot.usage.costUsd).toBe(0.2);
  expect(snapshot.usage.credits).toBe(1.5);
  expect(snapshot.activeJobs[0]).toMatchObject({ model: 'small-model', modelSource: 'reported', currentActivity: 'Chạy: npm test' });
});

test('samples native process trees once per timestamp and persists per-run CPU without double-counting on restart', () => {
  vi.useFakeTimers();
  const { observer, directory } = setup();
  writeFileSync(path.join(directory, 'resources.json'), JSON.stringify(native(Date.now(), [processSample(11, 1, 100), processSample(12, 11, 20)])));
  observer.start();
  expect(observer.snapshot().runs[0]?.resources).toMatchObject({ samples: 1, observedCpuTimeMs: 120, peakMemoryBytes: 2_000 });
  vi.advanceTimersByTime(5_000);
  // The unchanged native timestamp is deduplicated even when polled again.
  expect(observer.snapshot().runs[0]?.resources?.samples).toBe(1);
  writeFileSync(path.join(directory, 'resources.json'), JSON.stringify(native(Date.now(), [processSample(11, 1, 150), processSample(12, 11, 30)])));
  vi.advanceTimersByTime(5_000);
  expect(observer.snapshot().runs[0]?.resources).toMatchObject({ samples: 2, observedCpuTimeMs: 180 });
  observer.close();
  const saved = JSON.parse(readFileSync(path.join(directory, 'observability.json'), 'utf8'));
  expect(saved.runs[0].observedCpuTimeMs).toBe(180);
  const restarted = setup([run()], [], directory).observer;
  writeFileSync(path.join(directory, 'resources.json'), JSON.stringify(native(Date.now(), [processSample(11, 1, 170), processSample(12, 11, 40)])));
  expect(restarted.snapshot().runs[0]?.resources?.observedCpuTimeMs).toBe(210);
});

test('bounds history and stops the sampler on close', () => {
  vi.useFakeTimers();
  const { observer } = setup();
  observer.start();
  vi.advanceTimersByTime(700_000);
  expect(observer.snapshot().history.length).toBeLessThanOrEqual(120);
  observer.close();
  expect(vi.getTimerCount()).toBe(0);
});

test('reads configured models without guessing provider defaults', () => {
  const { observer, directory } = setup();
  writeFileSync(path.join(directory, 'fleet.config.json'), JSON.stringify({ agents: { codex: { extraArgs: ['--model=small-model'] } } }));
  expect(observer.snapshot().runs[0]).toMatchObject({ model: 'small-model', modelSource: 'configured' });
});

test('does not assign the current configured model to a finished run', () => {
  const { observer, directory } = setup([run({ status: 'done' })]);
  writeFileSync(path.join(directory, 'fleet.config.json'), JSON.stringify({ agents: { codex: { extraArgs: ['--model=small-model'] } } }));
  expect(observer.snapshot().runs[0]).toMatchObject({ model: null, modelSource: 'unknown', models: [] });
});

test('reports every model, the unattributed residual and nominal reportedCredits', () => {
  const events: StoredEvent[] = [
    { runId: 'r-one', seq: 1, ts: 1, event: { kind: 'model', model: 'Qwen3.8-Flash', source: 'reported' } },
    { runId: 'r-one', seq: 2, ts: 2, event: { kind: 'model', model: 'qfmodel', source: 'reported' } },
    { runId: 'r-one', seq: 3, ts: 3, event: { kind: 'usage', model: 'qfmodel', credits: 0, reportedCredits: 2, billable: false, usageId: 'm1' } },
    { runId: 'r-one', seq: 4, ts: 4, event: { kind: 'usage', credits: 0, usageScope: 'cumulative', usageId: 'result' } },
  ];
  const { observer } = setup([run({ agent: 'qodercli' })], events);
  const snapshot = observer.snapshot();
  const run0 = snapshot.runs[0]!;
  expect(run0.model).toBe('Qwen3.8-Flash');
  expect(run0.models.map((model) => model.name).sort()).toEqual(['Qwen3.8-Flash', 'qfmodel']);
  expect(run0.credits).toBe(0);
  expect(run0.reportedCredits).toBe(2);
  expect(snapshot.usage.reportedCredits).toBe(2);
  expect(snapshot.usage.credits).toBe(0);
  expect(snapshot.usageByModel.find((row) => row.model === 'qfmodel')).toMatchObject({ credits: 0, reportedCredits: 2 });
  expect(snapshot.usageByTool).toHaveLength(1);
});

test('cumulative totals and attributionOnly never inflate a run; conflicting attribution moves to residual', () => {
  const events: StoredEvent[] = [
    { runId: 'r-one', seq: 1, ts: 1, event: { kind: 'usage', model: 'alpha', inputTokens: 10, usageId: 'd1' } },
    { runId: 'r-one', seq: 2, ts: 2, event: { kind: 'usage', model: 'alpha', inputTokens: 10, usageId: 'd1' } },
    { runId: 'r-one', seq: 3, ts: 3, event: { kind: 'usage', model: 'beta', inputTokens: 300, attributionOnly: true } },
    { runId: 'r-one', seq: 4, ts: 4, event: { kind: 'usage', inputTokens: 24, usageScope: 'cumulative', usageId: 'final' } },
  ];
  const { observer } = setup([run()], events);
  const run0 = observer.snapshot().runs[0]!;
  expect(run0.inputTokens).toBe(24);
  const attributed = run0.usageByModel.filter((row) => row.model !== null);
  expect(attributed.every((row) => row.inputTokens === null)).toBe(true);
  expect(run0.usageByModel.find((row) => row.model === null)).toMatchObject({ inputTokens: 24 });
});

test('seeds missing model metadata from historical raw JSON exactly once', () => {
  const init = JSON.stringify({ type: 'system', subtype: 'init', model: 'Qwen3.8-Flash', session_id: 's1' });
  const assistant = JSON.stringify({ type: 'assistant', message: { id: 'm1', model: 'qfmodel', usage: { credits: 0.25, billable: true }, content: [] } });
  const events: StoredEvent[] = [
    { runId: 'r-one', seq: 1, ts: 1, event: { kind: 'raw', stream: 'stdout', text: init } },
    { runId: 'r-one', seq: 2, ts: 2, event: { kind: 'raw', stream: 'stdout', text: assistant } },
  ];
  const { observer } = setup([run({ agent: 'qodercli' })], events);
  const run0 = observer.snapshot().runs[0]!;
  expect(run0.model).toBe('Qwen3.8-Flash');
  expect(run0.models.map((model) => model.name).sort()).toEqual(['Qwen3.8-Flash', 'qfmodel']);
  expect(run0.credits).toBe(0.25);
});

test('normalized events win over historical raw JSON without double counting', () => {
  const assistant = JSON.stringify({ type: 'assistant', message: { id: 'raw', model: 'rawmodel', usage: { credits: 9, billable: true }, content: [] } });
  const events: StoredEvent[] = [
    { runId: 'r-one', seq: 1, ts: 1, event: { kind: 'model', model: 'normalized', source: 'reported' } },
    { runId: 'r-one', seq: 2, ts: 2, event: { kind: 'usage', credits: 1, usageId: 'n1' } },
    { runId: 'r-one', seq: 3, ts: 3, event: { kind: 'raw', stream: 'stdout', text: assistant } },
  ];
  const { observer } = setup([run({ agent: 'qodercli' })], events);
  const run0 = observer.snapshot().runs[0]!;
  expect(run0.credits).toBe(1);
  expect(run0.models.map((model) => model.name)).toEqual(['normalized']);
});

describe('session usage summary', () => {
  test('filters session runs by startedAt or active status and preserves null when no tokens exist', () => {
    const startedAt = 10_000;
    const runs: Run[] = [
      run({ id: 'r-old-done', status: 'done', startedAt: 5_000, endedAt: 8_000, inputTokens: 999, outputTokens: 111 }),
      run({ id: 'r-old-active', status: 'running', startedAt: 5_000, endedAt: null }),
      run({ id: 'r-new-done', status: 'done', startedAt: 11_000, endedAt: 12_000 }),
      run({ id: 'r-ended-in-session', status: 'done', startedAt: null, endedAt: 10_500 }),
    ];
    const bus = new Bus();
    const store = {
      listTasks: () => [task()],
      listRuns: () => runs,
      listPlans: () => [{ id: 'p-one' }],
      readEvents: () => [],
    } as unknown as Store;
    const observer = new Observability(store, bus, temporary(), startedAt);
    observers.push(observer);

    const session = observer.snapshot().session!;
    expect(session).toMatchObject({
      startedAt,
      runCount: 3,
      activeRunCount: 1,
      completedRunCount: 2,
      inputTokens: null,
      cachedInputTokens: null,
      outputTokens: null,
      reasoningTokens: null,
      totalTokens: null,
      tokensPerRun: null,
    });
    expect(session.byAgent).toEqual([
      {
        agent: 'codex',
        runCount: 3,
        activeRunCount: 1,
        inputTokens: null,
        cachedInputTokens: null,
        outputTokens: null,
        reasoningTokens: null,
        totalTokens: null,
      },
    ]);
    expect(session.byModel).toEqual([
      {
        agent: 'codex',
        model: 'unknown',
        runCount: 3,
        inputTokens: null,
        cachedInputTokens: null,
        outputTokens: null,
        reasoningTokens: null,
        totalTokens: null,
      },
    ]);
  });

  test('aggregates IN/Cache/OUT/Reasoning and tokensPerRun from listModelUsage with RunObservation fallback', () => {
    const startedAt = 10_000;
    const runs: Run[] = [
      run({ id: 'r-codex', agent: 'codex', status: 'done', startedAt: 11_000, endedAt: 12_000 }),
      run({ id: 'r-qoder', agent: 'qodercli', status: 'running', startedAt: 12_000, endedAt: null }),
      run({ id: 'r-agy-empty', agent: 'agy', status: 'queued', startedAt: 13_000, endedAt: null }),
    ];
    const events: StoredEvent[] = [
      { runId: 'r-qoder', seq: 1, ts: 12_100, event: { kind: 'model', model: 'Qwen3.8-Flash', source: 'reported' } },
      { runId: 'r-qoder', seq: 2, ts: 12_200, event: { kind: 'usage', inputTokens: 300, outputTokens: 150, usageId: 'u1' } },
    ];
    const modelRows: Record<string, RunModelUsage[]> = {
      'r-codex': [
        {
          runId: 'r-codex', taskId: 't-one', agent: 'codex', model: 'gpt-5', provider: 'openai', day: '2026-11-21',
          inputTokens: 1_000, cachedInputTokens: 400, outputTokens: 200, reasoningTokens: 50,
          tokenSource: 'reported', credits: null, billable: null, creditSource: null, updatedAt: 11_500,
        },
        {
          runId: 'r-codex', taskId: 't-one', agent: 'codex', model: 'gpt-5', provider: 'openai', day: '2026-11-21',
          inputTokens: 500, cachedInputTokens: null, outputTokens: 100, reasoningTokens: 25,
          tokenSource: 'reported', credits: null, billable: null, creditSource: null, updatedAt: 11_600,
        },
      ],
    };
    const bus = new Bus();
    const store = {
      listTasks: () => [task()],
      listRuns: () => runs,
      listPlans: () => [{ id: 'p-one' }],
      readEvents: (id: string) => events.filter((event) => event.runId === id),
      listModelUsage: ({ runId }: { runId?: string }) => (runId ? modelRows[runId] ?? [] : []),
    } as unknown as Store;
    const observer = new Observability(store, bus, temporary(), startedAt);
    observers.push(observer);

    const session = observer.snapshot().session!;
    expect(session).toMatchObject({
      startedAt,
      runCount: 3,
      activeRunCount: 2,
      completedRunCount: 1,
      inputTokens: 1_800,
      cachedInputTokens: 400,
      outputTokens: 450,
      reasoningTokens: 75,
      totalTokens: 2_250,
      tokensPerRun: 1_125,
    });
    expect(session.byAgent).toEqual([
      {
        agent: 'codex',
        runCount: 1,
        activeRunCount: 0,
        inputTokens: 1_500,
        cachedInputTokens: 400,
        outputTokens: 300,
        reasoningTokens: 75,
        totalTokens: 1_800,
      },
      {
        agent: 'qodercli',
        runCount: 1,
        activeRunCount: 1,
        inputTokens: 300,
        cachedInputTokens: null,
        outputTokens: 150,
        reasoningTokens: null,
        totalTokens: 450,
      },
      {
        agent: 'agy',
        runCount: 1,
        activeRunCount: 1,
        inputTokens: null,
        cachedInputTokens: null,
        outputTokens: null,
        reasoningTokens: null,
        totalTokens: null,
      },
    ]);
    expect(session.byModel).toEqual([
      {
        agent: 'codex',
        model: 'gpt-5',
        runCount: 1,
        inputTokens: 1_500,
        cachedInputTokens: 400,
        outputTokens: 300,
        reasoningTokens: 75,
        totalTokens: 1_800,
      },
      {
        agent: 'qodercli',
        model: 'Qwen3.8-Flash',
        runCount: 1,
        inputTokens: 300,
        cachedInputTokens: null,
        outputTokens: 150,
        reasoningTokens: null,
        totalTokens: 450,
      },
      {
        agent: 'agy',
        model: 'unknown',
        runCount: 1,
        inputTokens: null,
        cachedInputTokens: null,
        outputTokens: null,
        reasoningTokens: null,
        totalTokens: null,
      },
    ]);
  });

  test('falls back cleanly when store lacks listModelUsage method', () => {
    const { observer } = setup([run({ inputTokens: 60, outputTokens: 40 })]);
    const session = observer.snapshot().session!;
    expect(session).toMatchObject({
      runCount: 1,
      activeRunCount: 1,
      completedRunCount: 0,
      inputTokens: 60,
      cachedInputTokens: null,
      outputTokens: 40,
      reasoningTokens: null,
      totalTokens: 100,
      tokensPerRun: 100,
    });
    expect(session.byModel).toEqual([
      {
        agent: 'codex',
        model: 'unknown',
        runCount: 1,
        inputTokens: 60,
        cachedInputTokens: null,
        outputTokens: 40,
        reasoningTokens: null,
        totalTokens: 100,
      },
    ]);
  });
});

describe('ModelUsageLedger serialization', () => {
  test('round-trips identities, allocations, and aggregate cleanly and rejects invalid JSON', () => {
    const ledger = new ModelUsageLedger();
    ledger.addModel('configured-default', 'configured', 'openai');
    ledger.addUsage({ kind: 'usage', model: 'gpt-5', provider: 'openai', inputTokens: 120, outputTokens: 30, costUsd: 0.05, usageId: 'u1' });
    ledger.addUsage({ kind: 'usage', model: 'qfmodel', credits: 2, billable: false, usageId: 'u2' });
    ledger.addUsage({ kind: 'usage', inputTokens: 200, outputTokens: 50, usageScope: 'cumulative', usageId: 'final' });

    const restored = ModelUsageLedger.fromJSON(JSON.parse(JSON.stringify(ledger.toJSON())));
    expect(restored).not.toBeNull();
    expect(restored!.models()).toEqual(ledger.models());
    expect(restored!.primary()).toEqual(ledger.primary());
    expect(restored!.totals()).toEqual(ledger.totals());
    expect(restored!.rows('codex')).toEqual(ledger.rows('codex'));

    const validJson = ledger.toJSON();
    expect(ModelUsageLedger.fromJSON(null)).toBeNull();
    expect(ModelUsageLedger.fromJSON([])).toBeNull();
    expect(ModelUsageLedger.fromJSON({ ...validJson, aggregate: { ...validJson.aggregate, inputTokens: -1 } })).toBeNull();
    expect(ModelUsageLedger.fromJSON({ ...validJson, aggregate: { ...validJson.aggregate, outputTokens: Number.NaN } })).toBeNull();
    expect(ModelUsageLedger.fromJSON({ ...validJson, aggregate: { ...validJson.aggregate, costUsd: '1' } })).toBeNull();
    expect(ModelUsageLedger.fromJSON({ ...validJson, identities: [{ name: '', source: 'reported', provider: null, generic: false }] })).toBeNull();
    expect(ModelUsageLedger.fromJSON({ ...validJson, identities: [{ name: 'm', source: 'unknown', provider: null, generic: false }] })).toBeNull();
    expect(ModelUsageLedger.fromJSON({ ...validJson, allocations: [{ model: 123, provider: null, counters: validJson.aggregate }] })).toBeNull();
  });
});

describe('fast-path observability and run cache', () => {
  function withDataDir<T>(dir: string, fn: () => T): T {
    const previous = process.env.FLEET_DATA_DIR;
    process.env.FLEET_DATA_DIR = dir;
    try {
      return fn();
    } finally {
      if (previous === undefined) delete process.env.FLEET_DATA_DIR;
      else process.env.FLEET_DATA_DIR = previous;
    }
  }

  test('ensureRunInfo reads logs in 1 pass without creating logs/ directory for missing log files', () => {
    const dir = temporary();
    withDataDir(dir, () => {
      const realStore = new Store(files.db());
      try {
        expect(realStore.readEvents('r-missing')).toEqual([]);
        expect([...realStore.iterateEvents('r-missing')]).toEqual([]);
        expect(existsSync(path.join(dir, 'logs'))).toBe(false);

        const init = JSON.stringify({ type: 'system', subtype: 'init', model: 'Qwen3.8-Flash', session_id: 's1' });
        const assistant = JSON.stringify({ type: 'assistant', message: { id: 'm1', model: 'qfmodel', usage: { credits: 0.5, billable: true }, content: [] } });
        const events: StoredEvent[] = [
          { runId: 'r-norm', seq: 1, ts: 10, event: { kind: 'model', model: 'gpt-5', source: 'reported' } },
          { runId: 'r-norm', seq: 2, ts: 20, event: { kind: 'usage', inputTokens: 100, outputTokens: 20, usageId: 'u1' } },
          { runId: 'r-norm', seq: 3, ts: 30, event: { kind: 'command', cmd: 'npm test', exitCode: 0 } },
          { runId: 'r-raw', seq: 1, ts: 10, event: { kind: 'raw', stream: 'stdout', text: init } },
          { runId: 'r-raw', seq: 2, ts: 20, event: { kind: 'raw', stream: 'stdout', text: assistant } },
        ];
        const runs: Run[] = [
          run({ id: 'r-norm', agent: 'codex', status: 'done' }),
          run({ id: 'r-raw', agent: 'qodercli', status: 'done' }),
          run({ id: 'r-missing', agent: 'codex', status: 'done' }),
        ];
        const iterateSpy = vi.fn(function* (id: string) {
          for (const entry of events) {
            if (entry.runId === id) yield entry;
          }
        });
        const mockedStore = {
          listTasks: () => [task()],
          listRuns: () => runs,
          listPlans: () => [{ id: 'p-one' }],
          iterateEvents: iterateSpy,
          readEvents: (id: string) => events.filter((event) => event.runId === id),
        } as unknown as Store;

        const observer = new Observability(mockedStore, new Bus(), dir);
        observers.push(observer);
        const snap = observer.snapshot();

        expect(existsSync(path.join(dir, 'logs'))).toBe(false);
        expect(iterateSpy).toHaveBeenCalledTimes(3);
        expect(snap.runs.find((item) => item.runId === 'r-norm')).toMatchObject({
          model: 'gpt-5',
          inputTokens: 100,
          outputTokens: 20,
          currentActivity: 'Đã chạy: npm test',
        });
        expect(snap.runs.find((item) => item.runId === 'r-raw')).toMatchObject({
          model: 'Qwen3.8-Flash',
          credits: 0.5,
        });
        expect(snap.runs.find((item) => item.runId === 'r-raw')?.models.map((m) => m.name).sort()).toEqual(['Qwen3.8-Flash', 'qfmodel']);

        // Second snapshot uses in-memory cache without re-reading events.
        observer.snapshot();
        expect(iterateSpy).toHaveBeenCalledTimes(3);
      } finally {
        realStore.close();
      }
    });
  });

  test('runCache avoids JSONL reads on restart for settled runs, invalidates on log change, and skips active runs', () => {
    const dir = temporary();
    withDataDir(dir, () => {
      const store = new Store(files.db());
      try {
        const plan = store.createPlan({ name: 'P', repoPath: 'C:\\repo', baseBranch: 'main' });
        const t = store.createTask({ planId: plan.id, title: 'T', agent: 'qodercli', branch: 'b', worktreePath: 'C:\\wt', checkCmd: null });
        const rDone = store.createRun({ taskId: t.id, agent: 'qodercli', brief: 'done', note: null });
        store.updateRun(rDone.id, { status: 'done', startedAt: 1_000, endedAt: 2_000 });
        store.appendEvent(rDone.id, { kind: 'model', model: 'Qwen3.8-Flash', source: 'reported' });
        store.appendEvent(rDone.id, { kind: 'usage', inputTokens: 50, outputTokens: 25, credits: 0.5, usageId: 'u1' });
        store.appendEvent(rDone.id, { kind: 'message', text: 'completed' });

        const rRunning = store.createRun({ taskId: t.id, agent: 'codex', brief: 'running', note: null });
        store.updateRun(rRunning.id, { status: 'running', startedAt: 1_500 });
        store.appendEvent(rRunning.id, { kind: 'message', text: 'working' });

        const rQueued = store.createRun({ taskId: t.id, agent: 'codex', brief: 'queued', note: null });
        store.appendEvent(rQueued.id, { kind: 'message', text: 'waiting' });

        const rTakenOver = store.createRun({ taskId: t.id, agent: 'codex', brief: 'taken', note: null });
        store.updateRun(rTakenOver.id, { status: 'taken_over', startedAt: 1_600 });
        store.appendEvent(rTakenOver.id, { kind: 'message', text: 'manual' });

        const observer1 = new Observability(store, new Bus(), dir);
        const snap1 = observer1.snapshot();
        observer1.close();

        const cacheFile = path.join(dir, 'observability-node-run-cache.json');
        expect(existsSync(cacheFile)).toBe(true);
        const cached = JSON.parse(readFileSync(cacheFile, 'utf8')) as { version: number; runs: Record<string, unknown> };
        expect(cached.version).toBe(1);
        expect(Object.keys(cached.runs)).toEqual([rDone.id]);

        // Restart when only settled run exists: 0 JSONL reads.
        const iterateSpy = vi.spyOn(store, 'iterateEvents');
        const readSpy = vi.spyOn(store, 'readEvents');
        vi.spyOn(store, 'listRuns').mockReturnValue([store.getRun(rDone.id)!]);

        const observer2 = new Observability(store, new Bus(), dir);
        observers.push(observer2);
        const snap2 = observer2.snapshot();

        expect(iterateSpy).not.toHaveBeenCalled();
        expect(readSpy).not.toHaveBeenCalled();
        expect(snap2.runs[0]).toMatchObject({
          runId: rDone.id,
          model: 'Qwen3.8-Flash',
          inputTokens: 50,
          outputTokens: 25,
          credits: 0.5,
          currentActivity: 'completed',
        });
        expect(snap2.runs[0]?.usageByModel).toEqual(snap1.runs.find((item) => item.runId === rDone.id)?.usageByModel);

        // Append to log (size & mtime change) -> cache invalidates and re-reads once.
        store.appendEvent(rDone.id, { kind: 'message', text: 'appended' });
        iterateSpy.mockClear();
        const observer3 = new Observability(store, new Bus(), dir);
        observers.push(observer3);
        const snap3 = observer3.snapshot();
        expect(iterateSpy).toHaveBeenCalledTimes(1);
        expect(snap3.runs[0]?.currentActivity).toBe('appended');
        observer3.close();

        // Touch mtime without changing size -> cache invalidates as well.
        const logFile = files.logReadOnly(rDone.id);
        const bumped = new Date(Date.now() + 30_000);
        utimesSync(logFile, bumped, bumped);
        iterateSpy.mockClear();
        const observer4 = new Observability(store, new Bus(), dir);
        observers.push(observer4);
        observer4.snapshot();
        expect(iterateSpy).toHaveBeenCalledTimes(1);
      } finally {
        vi.restoreAllMocks();
        store.close();
      }
    });
  });

  test('sessionSummary never reads JSONL logs for historical settled runs before startedAt', () => {
    const startedAt = 10_000;
    const runs: Run[] = [
      run({ id: 'r-old-done', status: 'done', startedAt: 5_000, endedAt: 8_000, inputTokens: 500, outputTokens: 100 }),
      run({ id: 'r-session-db', agent: 'codex', status: 'done', startedAt: 11_000, endedAt: 12_000 }),
      run({ id: 'r-session-live', agent: 'qodercli', status: 'running', startedAt: 12_500, endedAt: null }),
    ];
    const events: StoredEvent[] = [
      { runId: 'r-old-done', seq: 1, ts: 6_000, event: { kind: 'message', text: 'old' } },
      { runId: 'r-session-live', seq: 1, ts: 12_600, event: { kind: 'model', model: 'Qwen3.8-Flash', source: 'reported' } },
      { runId: 'r-session-live', seq: 2, ts: 12_700, event: { kind: 'usage', inputTokens: 100, outputTokens: 50, usageId: 'u1' } },
    ];
    const modelRows: Record<string, RunModelUsage[]> = {
      'r-session-db': [
        {
          runId: 'r-session-db', taskId: 't-one', agent: 'codex', model: 'gpt-5', provider: 'openai', day: '2026-11-22',
          inputTokens: 400, cachedInputTokens: 100, outputTokens: 50, reasoningTokens: 10,
          tokenSource: 'reported', credits: null, billable: null, creditSource: null, updatedAt: 11_500,
        },
      ],
    };
    const iterateSpy = vi.fn(function* (id: string) {
      for (const entry of events) {
        if (entry.runId === id) yield entry;
      }
    });
    const store = {
      listTasks: () => [task()],
      listRuns: () => runs,
      listPlans: () => [{ id: 'p-one' }],
      iterateEvents: iterateSpy,
      readEvents: (id: string) => events.filter((event) => event.runId === id),
      listModelUsage: ({ runId }: { runId?: string }) => (runId ? modelRows[runId] ?? [] : []),
    } as unknown as Store;

    const observer = new Observability(store, new Bus(), temporary(), startedAt);
    observers.push(observer);

    const summary = observer.sessionSummary(15_000);
    expect(iterateSpy).toHaveBeenCalledTimes(1);
    expect(iterateSpy).toHaveBeenCalledWith('r-session-live');
    expect(iterateSpy).not.toHaveBeenCalledWith('r-old-done');
    expect(iterateSpy).not.toHaveBeenCalledWith('r-session-db');

    const fullSession = observer.snapshot().session!;
    expect(summary).toMatchObject({
      startedAt,
      runCount: fullSession.runCount,
      activeRunCount: fullSession.activeRunCount,
      completedRunCount: fullSession.completedRunCount,
      inputTokens: fullSession.inputTokens,
      cachedInputTokens: fullSession.cachedInputTokens,
      outputTokens: fullSession.outputTokens,
      reasoningTokens: fullSession.reasoningTokens,
      totalTokens: fullSession.totalTokens,
      tokensPerRun: fullSession.tokensPerRun,
      byAgent: fullSession.byAgent,
      byModel: fullSession.byModel,
    });
  });

  test('snapshotAsync matches snapshot and warmInBackground coalesces and stops on close', async () => {
    const now = 50_000;
    const runs: Run[] = Array.from({ length: 10 }, (_, index) =>
      run({
        id: `r-${index + 1}`,
        agent: index % 2 === 0 ? 'codex' : 'qodercli',
        status: 'done',
        startedAt: now - 5_000,
        endedAt: now - 1_000,
      }),
    );
    const events: StoredEvent[] = runs.flatMap((entry, index) => [
      { runId: entry.id, seq: 1, ts: now - 3_000, event: { kind: 'model', model: index % 2 === 0 ? 'gpt-5' : 'Qwen3.8-Flash', source: 'reported' } },
      { runId: entry.id, seq: 2, ts: now - 2_000, event: { kind: 'usage', inputTokens: 100 + index, outputTokens: 20 + index, usageId: `u-${index}` } },
    ]);

    const makeStore = () => ({
      listTasks: () => [task()],
      listRuns: () => runs,
      listPlans: () => [{ id: 'p-one' }],
      readEvents: (id: string) => events.filter((event) => event.runId === id),
    } as unknown as Store);

    const syncObs = new Observability(makeStore(), new Bus(), temporary(), now - 10_000);
    const asyncObs = new Observability(makeStore(), new Bus(), temporary(), now - 10_000);
    observers.push(syncObs, asyncObs);

    const syncSnap = syncObs.snapshot();
    const asyncSnap = await asyncObs.snapshotAsync();
    expect(asyncSnap.usage).toEqual(syncSnap.usage);
    expect(asyncSnap.plans).toEqual(syncSnap.plans);
    expect(asyncSnap.runs).toEqual(syncSnap.runs);
    expect(asyncSnap.usageByTool).toEqual(syncSnap.usageByTool);
    expect(asyncSnap.usageByModel).toEqual(syncSnap.usageByModel);
    expect(asyncSnap.session).toMatchObject({
      runCount: syncSnap.session?.runCount,
      totalTokens: syncSnap.session?.totalTokens,
      byAgent: syncSnap.session?.byAgent,
      byModel: syncSnap.session?.byModel,
    });

    const iterateSpy = vi.fn(function* (id: string) {
      for (const event of events) {
        if (event.runId === id) yield event;
      }
    });
    const warmStore = {
      listTasks: () => [task()],
      listRuns: () => runs,
      listPlans: () => [{ id: 'p-one' }],
      iterateEvents: iterateSpy,
      readEvents: (id: string) => events.filter((event) => event.runId === id),
    } as unknown as Store;
    const warmObs = new Observability(warmStore, new Bus(), temporary(), now - 10_000);
    observers.push(warmObs);

    const p1 = warmObs.warmInBackground();
    const p2 = warmObs.warmInBackground();
    expect(p1).toBe(p2);
    // Closing before the next setImmediate tick stops background warming after the first batch of 8.
    warmObs.close();
    await p1;
    expect(iterateSpy).toHaveBeenCalledTimes(8);
  });

  test('lite snapshot preserves resource, activeJobs, and session while omitting heavy fields and skipping warmRuns', async () => {
    const startedAt = 10_000;
    const runs: Run[] = [
      run({ id: 'r-old-done', agent: 'codex', status: 'done', startedAt: 5_000, endedAt: 8_000, inputTokens: 500, outputTokens: 100 }),
      run({ id: 'r-session-done', agent: 'codex', status: 'done', startedAt: 11_000, endedAt: 12_000, inputTokens: 200, outputTokens: 40 }),
      run({ id: 'r-live', agent: 'qodercli', status: 'running', startedAt: 12_500, endedAt: null }),
    ];
    const events: StoredEvent[] = [
      { runId: 'r-old-done', seq: 1, ts: 6_000, event: { kind: 'message', text: 'old' } },
      { runId: 'r-session-done', seq: 1, ts: 11_200, event: { kind: 'model', model: 'gpt-5', source: 'reported' } },
      { runId: 'r-session-done', seq: 2, ts: 11_500, event: { kind: 'usage', inputTokens: 200, outputTokens: 40, usageId: 'u-done' } },
      { runId: 'r-live', seq: 1, ts: 12_600, event: { kind: 'model', model: 'Qwen3.8-Flash', source: 'reported' } },
      { runId: 'r-live', seq: 2, ts: 12_700, event: { kind: 'usage', inputTokens: 100, outputTokens: 50, usageId: 'u-live' } },
    ];
    const iterateSpy = vi.fn(function* (id: string) {
      for (const entry of events) {
        if (entry.runId === id) yield entry;
      }
    });
    const store = {
      listTasks: () => [task()],
      listRuns: () => runs,
      listPlans: () => [{ id: 'p-one' }],
      iterateEvents: iterateSpy,
      readEvents: (id: string) => events.filter((event) => event.runId === id),
    } as unknown as Store;

    const observer = new Observability(store, new Bus(), temporary(), startedAt);
    observers.push(observer);

    const liteAsync = await observer.snapshotAsync(undefined, { lite: true });
    expect(iterateSpy).not.toHaveBeenCalledWith('r-old-done');
    expect(liteAsync.resource.scope).toBe('server-only');
    expect(liteAsync.system.totalMemoryBytes).toBeGreaterThan(0);
    expect(liteAsync.app.version).toBeTruthy();
    expect(liteAsync.notes.length).toBeGreaterThan(0);
    expect(liteAsync.activeJobs).toHaveLength(1);
    expect(liteAsync.activeJobs[0]).toMatchObject({ runId: 'r-live', model: 'Qwen3.8-Flash', inputTokens: 100 });
    expect(liteAsync.runs).toEqual(liteAsync.activeJobs);
    expect(liteAsync.history).toEqual([]);
    expect(liteAsync.plans).toEqual([]);
    expect(liteAsync.usageByTool).toEqual([]);
    expect(liteAsync.usageByModel).toEqual([]);
    expect(liteAsync.usage).toEqual(summarizeUsage(null, [], []));
    expect(liteAsync.session).toMatchObject({
      startedAt,
      runCount: 2,
      activeRunCount: 1,
      completedRunCount: 1,
      inputTokens: 300,
      outputTokens: 90,
      totalTokens: 390,
    });

    const liteSync = observer.snapshot(undefined, { lite: true });
    expect(liteSync.history).toEqual([]);
    expect(liteSync.plans).toEqual([]);
    expect(liteSync.activeJobs).toHaveLength(1);
    expect(liteSync.session?.totalTokens).toBe(390);
    expect(iterateSpy).not.toHaveBeenCalledWith('r-old-done');
  });
});

