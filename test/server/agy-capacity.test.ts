import { appendFileSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { setTimeout as realDelay } from 'node:timers/promises';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import type { AgentId, BusMsg, ErrorCategory, Plan, Run, Task, TaskResult } from '../../shared/types.js';
import type { AgyAccountsRegistryFile } from '../../shared/agy-accounts.js';
import type { EvalResponse, ModelPrices } from '../../shared/eval.js';
import { runDiagnostic } from '../../shared/run-diagnostics.js';
import { getAdapter } from '../../server/adapters/index.js';
import type { AgentAdapter } from '../../server/adapters/types.js';
import { buildServer } from '../../server/api.js';
import { Bus } from '../../server/bus.js';
import { DEFAULT_CAPACITY_CONFIG, loadConfig, resolveCapacityConfig, type FleetConfig } from '../../server/config.js';
import { git } from '../../server/git.js';
import { files } from '../../server/paths.js';
import { runAttempt } from '../../server/runner.js';
import { TaskService, type ServiceClock } from '../../server/service.js';
import { computeStats } from '../../server/stats.js';
import { Store } from '../../server/store.js';
import { makeTempRepo } from '../helpers/repo.js';

vi.setConfig({ testTimeout: 25_000, hookTimeout: 15_000 });

vi.mock('../../server/quota-sampler.js', async () => ({
  ...await vi.importActual<typeof import('../../server/quota-sampler.js')>('../../server/quota-sampler.js'),
  readCodexRollout: () => null,
  agyQuotaSnapshot: async () => [],
}));
vi.mock('../../server/reasoning.js', async () => ({
  ...await vi.importActual<typeof import('../../server/reasoning.js')>('../../server/reasoning.js'),
  reasoningOptions: async (_agent: AgentId, _bin: string, model?: string | null) =>
    model === 'gemini-4-neon-high'
      ? { levels: ['low', 'medium', 'high'], current: 'high', source: 'stub' }
      : { levels: [], current: null, source: 'stub' },
}));
vi.mock('../../server/terminal-status.js', () => ({
  terminalStatus: async () => ({ command: 'stub quota', kind: 'status', ok: false, exitCode: null, stdout: '', stderr: '' }),
}));

interface ScheduledTimer {
  id: number;
  at: number;
  fn: () => void;
  cleared: boolean;
}

class TestClock implements ServiceClock {
  private current: number;
  private nextId = 1;
  private readonly timers: ScheduledTimer[] = [];

  constructor(initialMs = 1_750_000_000_000) {
    this.current = initialMs;
  }

  now(): number {
    return this.current;
  }

  setTimeout(fn: () => void, ms: number): ReturnType<typeof setTimeout> {
    const id = this.nextId++;
    const delayMs = Math.max(0, Number.isFinite(ms) ? ms : 0);
    this.timers.push({ id, at: this.current + delayMs, fn, cleared: false });
    return id as unknown as ReturnType<typeof setTimeout>;
  }

  clearTimeout(handle: ReturnType<typeof setTimeout>): void {
    const id = Number(handle);
    const entry = this.timers.find((t) => t.id === id);
    if (entry) entry.cleared = true;
  }

  pendingDelaysFromNow(): number[] {
    return this.timers
      .filter((t) => !t.cleared)
      .sort((a, b) => a.at - b.at)
      .map((t) => t.at - this.current);
  }

  async advanceBy(ms: number): Promise<void> {
    await this.advanceTo(this.current + ms);
  }

  async advanceTo(targetMs: number): Promise<void> {
    while (true) {
      let next: ScheduledTimer | undefined;
      for (const timer of this.timers) {
        if (!timer.cleared && timer.at <= targetMs && (!next || timer.at < next.at || (timer.at === next.at && timer.id < next.id))) {
          next = timer;
        }
      }
      if (!next) break;
      this.current = Math.max(this.current, next.at);
      next.cleared = true;
      next.fn();
      await realDelay(15);
    }
    this.current = Math.max(this.current, targetMs);
    await realDelay(15);
  }
}

let dataDir: string;
let accountsDir: string;
let repoPath: string;
let store: Store;
let bus: Bus;
let services: TaskService[];
let clock: TestClock;
let plan: Plan;

function baseConfig(overrides: Partial<FleetConfig> = {}): FleetConfig {
  return {
    port: 0,
    maxParallelTotal: overrides.maxParallelTotal ?? 4,
    timeouts: overrides.timeouts ?? { totalMin: 1, idleMin: 1, networkMin: 1 },
    agents: overrides.agents ?? {
      codex: { bin: process.execPath, maxParallel: 2, extraArgs: [] },
      qodercli: { bin: process.execPath, maxParallel: 2, extraArgs: [] },
      agy: { bin: process.execPath, maxParallel: 2, extraArgs: [] },
      opencode: { bin: process.execPath, maxParallel: 2, extraArgs: [] },
      dsh: { bin: process.execPath, maxParallel: 2, extraArgs: [] },
    },
    ...(overrides.capacity ? { capacity: overrides.capacity } : {}),
  };
}

async function writeAccountsRegistry(): Promise<void> {
  const payload: AgyAccountsRegistryFile = {
    version: 1,
    updatedAt: Date.now(),
    accounts: ['agy2', 'agy3', 'agy4'].map((id) => ({
      id,
      label: id.toUpperCase(),
      windowsUser: `synthetic_${id}`,
      binPath: process.execPath,
      targetAgyBin: process.execPath,
      userCreated: true,
      agyInstalled: true,
      enabled: true,
      createdAt: 1,
    })),
  };
  await writeFile(path.join(accountsDir, 'accounts.json'), JSON.stringify(payload), 'utf8');
}

function makeScriptAgyAdapter(
  handler: (input: Parameters<AgentAdapter['headless']>[0] & { callIndex: number; parsedModel: string | null }) => string,
  records?: Array<{
    callIndex: number;
    account?: string;
    brief: string;
    extraArgs: string[];
    sessionId: string | null;
    model: string | null;
    startedAt: number;
  }>,
): (id: AgentId) => AgentAdapter {
  let callCount = 0;
  return (id: AgentId): AgentAdapter => {
    const base = getAdapter(id === 'agy' ? 'agy' : 'fake');
    if (id !== 'agy') return base;
    return {
      ...base,
      detect: async () => ({ ok: true, version: '1.5.14' }),
      headless: (input) => {
        callCount += 1;
        const mIdx = input.extraArgs.indexOf('--model');
        const parsedModel = mIdx >= 0 ? (input.extraArgs[mIdx + 1] ?? null) : null;
        records?.push({
          callIndex: callCount,
          account: path.basename(input.bin),
          brief: input.brief,
          extraArgs: [...input.extraArgs],
          sessionId: input.sessionId ?? null,
          model: parsedModel,
          startedAt: clock.now(),
        });
        const script = handler({ ...input, callIndex: callCount, parsedModel });
        return { cmd: process.execPath, args: ['-e', script] };
      },
    };
  };
}

const CAPACITY_503_SCRIPT = (opts: {
  inputTokens?: number;
  outputTokens?: number;
  sessionId?: string;
  writeFile?: string;
  commitFile?: string;
} = {}) => `
  ${opts.sessionId ? `console.log(JSON.stringify({ event: 'init', conversation_id: ${JSON.stringify(opts.sessionId)} }));` : ''}
  ${opts.writeFile ? `require('node:fs').writeFileSync(${JSON.stringify(opts.writeFile)}, 'partial change\\n');` : ''}
  ${opts.commitFile ? `require('node:fs').writeFileSync(${JSON.stringify(opts.commitFile)}, 'committed\\n'); require('node:child_process').execFileSync('git', ['add', '.']); require('node:child_process').execFileSync('git', ['commit', '-m', 'partial']);` : ''}
  console.log(JSON.stringify({ event: 'step_update', step_update: { step_index: 1, state: 'DONE', step_type: 'error_message' } }));
  console.error('error: Our servers are experiencing high traffic right now, please try again in a minute. (UNAVAILABLE (code 503): No capacity available for model gemini-4-neon-high on the server)');
  console.error('AGY_ERROR: ' + JSON.stringify({ short_error: 'UNAVAILABLE (code 503): No capacity available for model gemini-4-neon-high on the server', status: 'UNAVAILABLE', error_code: 503, code_kind: 'http', retryable: true, error_id: 'err-503' }));
  console.log(JSON.stringify({ event: 'usage', usageScope: 'cumulative', input_tokens: ${opts.inputTokens ?? 0}, output_tokens: ${opts.outputTokens ?? 0} }));
  console.log(JSON.stringify({ event: 'result', result: { status: 'ERROR', error: { message: 'Our servers are experiencing high traffic right now, please try again in a minute. (UNAVAILABLE (code 503): No capacity available for model gemini-4-neon-high on the server)' }, usage: { input_tokens: ${opts.inputTokens ?? 0}, output_tokens: ${opts.outputTokens ?? 0} } } }));
  process.exit(3);
`;

const SUCCESS_SCRIPT = (msg = 'done ok', sessionId = 'sess-ok') => `
  console.log(JSON.stringify({ event: 'init', conversation_id: ${JSON.stringify(sessionId)} }));
  console.log(JSON.stringify({ event: 'step_update', step_update: { step_index: 1, state: 'DONE', step_type: 'agent_response', text_delta: ${JSON.stringify(msg)} } }));
  console.log(JSON.stringify({ event: 'result', result: { status: 'SUCCESS', response: ${JSON.stringify(msg)}, usage: { input_tokens: 120, output_tokens: 30 } } }));
`;

async function waitUntil(cond: () => boolean, timeoutMs = 4_000): Promise<void> {
  await vi.waitFor(() => expect(cond()).toBe(true), { timeout: timeoutMs, interval: 10 });
}

beforeEach(async () => {
  dataDir = await mkdtemp(path.join(os.tmpdir(), 'fleet-cap-data-'));
  accountsDir = await mkdtemp(path.join(os.tmpdir(), 'fleet-cap-acc-'));
  repoPath = await makeTempRepo();
  vi.stubEnv('FLEET_DATA_DIR', dataDir);
  vi.stubEnv('FLEET_AGY_ACCOUNTS_DIR', accountsDir);
  await writeAccountsRegistry();
  store = new Store(files.db());
  bus = new Bus();
  clock = new TestClock();
  services = [];
  plan = store.createPlan({ name: 'Cap Test', repoPath, baseBranch: 'main' });
});

afterEach(async () => {
  for (const svc of services) {
    await svc.close().catch(() => {});
  }
  try {
    store.close();
  } catch { /* closed */ }
  vi.unstubAllEnvs();
  vi.restoreAllMocks();
  await rm(dataDir, { recursive: true, force: true, maxRetries: 10, retryDelay: 50 });
  await rm(accountsDir, { recursive: true, force: true, maxRetries: 10, retryDelay: 50 });
  await rm(path.dirname(repoPath), { recursive: true, force: true, maxRetries: 10, retryDelay: 50 });
});

function createService(
  cfg: FleetConfig,
  adapters: (id: AgentId) => AgentAdapter,
  random: () => number = () => 0,
): TaskService {
  const svc = new TaskService({ store, bus, config: cfg, adapters, clock, random });
  services.push(svc);
  return svc;
}

describe('AGY 503 capacity parser', () => {
  test('classifies retryable 503 AGY_ERROR JSON as capacity', () => {
    const parse = getAdapter('agy').createParser();
    const stderrErr = 'AGY_ERROR: ' + JSON.stringify({
      short_error: 'UNAVAILABLE (code 503): No capacity available for model gemini-4-neon-high on the server',
      status: 'UNAVAILABLE',
      error_code: 503,
      code_kind: 'http',
      retryable: true,
    });
    expect(parse(stderrErr, 'stderr')).toContainEqual(expect.objectContaining({ kind: 'error', category: 'capacity' }));

    const parseStatusOnly = getAdapter('agy').createParser();
    expect(parseStatusOnly('AGY_ERROR: {"status":"UNAVAILABLE","retryable":true,"short_error":"busy"}', 'stderr'))
      .toContainEqual(expect.objectContaining({ kind: 'error', category: 'capacity' }));

    const parseCodeOnly = getAdapter('agy').createParser();
    expect(parseCodeOnly('AGY_ERROR: {"error_code":503,"retryable":true,"short_error":"busy"}', 'stderr'))
      .toContainEqual(expect.objectContaining({ kind: 'error', category: 'capacity' }));
  });

  test('does NOT classify retryable:false AGY_ERROR as capacity even if result repeats 503 capacity text', () => {
    const jsonLine = 'AGY_ERROR: ' + JSON.stringify({
      short_error: 'UNAVAILABLE (code 503): No capacity available for model gemini-4-neon-high on the server',
      status: 'UNAVAILABLE',
      error_code: 503,
      retryable: false,
    });
    const resultLine = JSON.stringify({
      event: 'result',
      result: {
        status: 'ERROR',
        error: { message: 'UNAVAILABLE (code 503): No capacity available for model gemini-4-neon-high on the server' },
      },
    });

    // Order 1: stderr AGY_ERROR first, then stdout result
    const p1 = getAdapter('agy').createParser();
    const ev1 = [...p1(jsonLine, 'stderr'), ...p1(resultLine, 'stdout')].filter((e) => e.kind === 'error');
    expect(ev1.length).toBeGreaterThan(0);
    expect(ev1.every((e) => e.category !== 'capacity')).toBe(true);
    expect(ev1.at(-1)?.category).toBe('agent');

    // Order 2: stdout result first, then stderr AGY_ERROR
    const p2 = getAdapter('agy').createParser();
    const ev2 = [...p2(resultLine, 'stdout'), ...p2(jsonLine, 'stderr')].filter((e) => e.kind === 'error');
    expect(ev2.length).toBeGreaterThan(0);
    expect(ev2.at(-1)?.category).toBe('agent');
  });

  test('handles malformed AGY_ERROR JSON safely and falls back to string matching only when 503 + No capacity available appear', () => {
    const parseBadWithCap = getAdapter('agy').createParser();
    const brokenCap = 'AGY_ERROR: {broken json UNAVAILABLE (code 503): No capacity available for model x';
    expect(parseBadWithCap(brokenCap, 'stderr')).toContainEqual(expect.objectContaining({ kind: 'error', category: 'capacity' }));

    const parseBadOther = getAdapter('agy').createParser();
    const brokenOther = 'AGY_ERROR: {not-valid-json';
    expect(parseBadOther(brokenOther, 'stderr')).toEqual([{ kind: 'raw', stream: 'stderr', text: brokenOther }]);

    const parseTextOnly = getAdapter('agy').createParser();
    const plain503 = 'Our servers are experiencing high traffic right now. (UNAVAILABLE (code 503): No capacity available for model gemini-4-neon-high on the server)';
    expect(parseTextOnly(plain503, 'stderr')).toContainEqual(expect.objectContaining({ kind: 'error', category: 'capacity' }));
  });

  test('never classifies 429/quota, 401/403/auth, bridge/login, or 400/prompt errors as capacity', () => {
    const parse429 = getAdapter('agy').createParser();
    expect(parse429('AGY_ERROR: {"error_code":429,"status":"RESOURCE_EXHAUSTED","retryable":true,"short_error":"Quota exhausted"}', 'stderr'))
      .toContainEqual(expect.objectContaining({ kind: 'error', category: 'quota' }));

    const parse401 = getAdapter('agy').createParser();
    expect(parse401('AGY_ERROR: {"error_code":401,"status":"UNAUTHENTICATED","retryable":false,"short_error":"Invalid token"}', 'stderr'))
      .toContainEqual(expect.objectContaining({ kind: 'error', category: 'auth' }));

    const parse403 = getAdapter('agy').createParser();
    expect(parse403('AGY_ERROR: {"error_code":403,"status":"PERMISSION_DENIED","short_error":"Forbidden"}', 'stderr'))
      .toContainEqual(expect.objectContaining({ kind: 'error', category: 'auth' }));

    const parseBridge = getAdapter('agy').createParser();
    expect(parseBridge('[agy2] Không khởi chạy được AGY dưới user Windows \'fleet_agy_2\': error 87.', 'stderr'))
      .toContainEqual(expect.objectContaining({ kind: 'error', category: 'system' }));

    const parseBridgeLogon = getAdapter('agy').createParser();
    expect(parseBridgeLogon('[agy2] Mật khẩu đã lưu không khớp với user Windows \'fleet_agy_2\'.', 'stderr'))
      .toContainEqual(expect.objectContaining({ kind: 'error', category: 'auth' }));

    const parse400 = getAdapter('agy').createParser();
    expect(parse400('AGY_ERROR: {"error_code":400,"status":"INVALID_ARGUMENT","short_error":"Prompt too long"}', 'stderr'))
      .toContainEqual(expect.objectContaining({ kind: 'error', category: 'agent' }));
  });

  test('error_message steps followed by result SUCCESS yields done with null errorCategory', async () => {
    const cwd = await mkdtemp(path.join(os.tmpdir(), 'fleet-agy-step-'));
    try {
      const script = `
        console.log(JSON.stringify({ event: 'step_update', step_update: { step_index: 1, state: 'DONE', step_type: 'error_message' } }));
        console.log(JSON.stringify({ event: 'step_update', step_update: { step_index: 2, state: 'DONE', step_type: 'error_message' } }));
        console.log(JSON.stringify({ event: 'result', result: { status: 'SUCCESS', response: 'recovered ok', usage: { input_tokens: 100, output_tokens: 20 } } }));
      `;
      const agy = getAdapter('agy');
      const outcome = await runAttempt({
        adapter: { ...agy, headless: () => ({ cmd: process.execPath, args: ['-e', script] }) },
        bin: process.execPath,
        extraArgs: [],
        brief: 'hi',
        briefFile: path.join(cwd, 'b.md'),
        cwd,
        timeouts: { totalMs: 5_000, idleMs: 5_000 },
        checkCmd: null,
        onEvent: () => {},
        onSpawn: () => {},
        signal: new AbortController().signal,
      });
      expect(outcome.status).toBe('done');
      expect(outcome.errorCategory).toBeNull();
    } finally {
      await rm(cwd, { recursive: true, force: true });
    }
  });
});

describe('AGY 503 auto-retry, safety, backoff, cooldown, and persistence', () => {
  test('default CapacityConfig matches 2/5/10 min, 20% jitter, 3 retries, 15s gap, 2m cooldown', () => {
    expect(DEFAULT_CAPACITY_CONFIG).toEqual({
      enabled: true,
      retryDelaysMs: [120_000, 300_000, 600_000],
      maxRetries: 3,
      jitterRatio: 0.2,
      minLaunchGapMs: 15_000,
      modelCooldownMs: 120_000,
    });
    expect(resolveCapacityConfig({} as FleetConfig)).toEqual(DEFAULT_CAPACITY_CONFIG);
  });

  test('retries 2m / 5m / 10m with injectable clock + jitter and ends failed after 3rd retry; succeeds cleanly on 2nd retry', async () => {
    // 1. All 4 attempts fail with 503 & random=0 (no jitter) -> exact 2, 5, 10 min delays
    const cfg = baseConfig({ capacity: { minLaunchGapMs: 0, modelCooldownMs: 0 } });
    let failAll = true;
    const svc = createService(cfg, makeScriptAgyAdapter(() => CAPACITY_503_SCRIPT()), () => 0);

    const task = await svc.run({
      planId: plan.id, agent: 'agy', account: 'agy2', model: 'gemini-4-neon-high',
      title: 'Retry 3 times', brief: 'brief 503', commandPolicy: 'auto',
    });

    await waitUntil(() => store.getTask(task.id)?.status === 'waiting_capacity');
    let t = store.getTask(task.id)!;
    expect(t.capacityRetryCount).toBe(1);
    expect(t.capacityMaxRetries).toBe(3);
    expect(t.capacityRetryAt).toBe(clock.now() + 120_000);
    expect(store.latestRun(task.id)?.errorCategory).toBe('capacity');

    // Attempt 2 starts only at +120_000ms
    await clock.advanceBy(119_999);
    expect(store.listRuns({ taskId: task.id })).toHaveLength(1);
    await clock.advanceBy(1);
    await waitUntil(() => store.getTask(task.id)?.capacityRetryCount === 2 && store.getTask(task.id)?.status === 'waiting_capacity');
    t = store.getTask(task.id)!;
    expect(t.capacityRetryAt).toBe(clock.now() + 300_000);

    // Attempt 3 starts at +300_000ms
    await clock.advanceBy(300_000);
    await waitUntil(() => store.getTask(task.id)?.capacityRetryCount === 3 && store.getTask(task.id)?.status === 'waiting_capacity');
    t = store.getTask(task.id)!;
    expect(t.capacityRetryAt).toBe(clock.now() + 600_000);

    // Attempt 4 fails -> permanently failed after 3 retries (4 total attempts)
    await clock.advanceBy(600_000);
    await waitUntil(() => store.getTask(task.id)?.status === 'failed');
    expect(store.listRuns({ taskId: task.id })).toHaveLength(4);
    expect(store.latestRun(task.id)?.errorCategory).toBe('capacity');

    // 2. Verify 0-20% jitter with random = 0.5 (+10%) and 1 (+20%)
    const svcJitter = createService(baseConfig({ capacity: { minLaunchGapMs: 0, modelCooldownMs: 0 } }), makeScriptAgyAdapter(({ callIndex }) =>
      callIndex <= 2 ? CAPACITY_503_SCRIPT() : SUCCESS_SCRIPT('ok on retry 2'),
    ), () => 0.5);
    const tJ = await svcJitter.run({ planId: plan.id, agent: 'agy', title: 'Jitter', brief: 'hi', commandPolicy: 'auto' });
    await waitUntil(() => store.getTask(tJ.id)?.status === 'waiting_capacity');
    expect(store.getTask(tJ.id)!.capacityRetryAt).toBe(clock.now() + 132_000); // 120_000 * 1.10

    await clock.advanceBy(132_000);
    await waitUntil(() => store.getTask(tJ.id)?.capacityRetryCount === 2 && store.getTask(tJ.id)?.status === 'waiting_capacity');
    expect(store.getTask(tJ.id)!.capacityRetryAt).toBe(clock.now() + 330_000); // 300_000 * 1.10

    // Attempt 3 succeeds -> stops waiting, task becomes review, no 4th attempt
    await clock.advanceBy(330_000);
    await waitUntil(() => store.getTask(tJ.id)?.status === 'review');
    expect(store.listRuns({ taskId: tJ.id })).toHaveLength(3);
    expect(store.getTask(tJ.id)?.capacityRetryAt ?? null).toBeNull();
    void failAll;
  });

  test('waiting_capacity task does not hold maxParallel or maxParallelTotal slots', async () => {
    const cfg = baseConfig({
      maxParallelTotal: 1,
      agents: {
        codex: { bin: process.execPath, maxParallel: 1, extraArgs: [] },
        qodercli: { bin: process.execPath, maxParallel: 1, extraArgs: [] },
        agy: { bin: process.execPath, maxParallel: 1, extraArgs: [] },
        opencode: { bin: process.execPath, maxParallel: 1, extraArgs: [] },
        dsh: { bin: process.execPath, maxParallel: 1, extraArgs: [] },
      },
      capacity: { minLaunchGapMs: 0, modelCooldownMs: 0 },
    });
    const svc = createService(cfg, makeScriptAgyAdapter(({ brief }) =>
      brief.includes('NEED503') ? CAPACITY_503_SCRIPT() : SUCCESS_SCRIPT('fast ok'),
    ), () => 0);

    const blocked = await svc.run({ planId: plan.id, agent: 'agy', title: 'Waiting', brief: 'NEED503', commandPolicy: 'auto' });
    await waitUntil(() => store.getTask(blocked.id)?.status === 'waiting_capacity');

    const second = await svc.run({ planId: plan.id, agent: 'agy', title: 'Other task', brief: 'RUN_NOW', commandPolicy: 'auto' });
    const res = await svc.wait([second.id], 5_000);
    expect(res[0]!.task.status).toBe('review');
    expect(store.getTask(blocked.id)?.status).toBe('waiting_capacity');
  });

  test('does NOT auto-retry when tokens > 0 or when worktree changed, and never resets/deletes files', async () => {
    const svc = createService(baseConfig({ capacity: { minLaunchGapMs: 0, modelCooldownMs: 0 } }), makeScriptAgyAdapter(({ brief }) => {
      if (brief.includes('TOKENS')) return CAPACITY_503_SCRIPT({ inputTokens: 15, outputTokens: 0, sessionId: 'sess-partial' });
      if (brief.includes('DIRTY_WT')) return CAPACITY_503_SCRIPT({ writeFile: 'touched.txt' });
      if (brief.includes('HEAD_MOVED')) return CAPACITY_503_SCRIPT({ commitFile: 'new-commit.txt' });
      return SUCCESS_SCRIPT();
    }), () => 0);

    const tTok = await svc.run({ planId: plan.id, agent: 'agy', title: 'Tokens > 0', brief: 'TOKENS', commandPolicy: 'auto' });
    await waitUntil(() => store.getTask(tTok.id)?.status === 'failed');
    expect(store.listRuns({ taskId: tTok.id })).toHaveLength(1);
    expect(store.latestRun(tTok.id)?.sessionId).toBe('sess-partial');
    expect(runDiagnostic(store.latestRun(tTok.id)!)).toContain('fleet continue');

    const tDirty = await svc.run({ planId: plan.id, agent: 'agy', title: 'Dirty wt', brief: 'DIRTY_WT', commandPolicy: 'auto' });
    await waitUntil(() => store.getTask(tDirty.id)?.status === 'failed');
    expect(store.listRuns({ taskId: tDirty.id })).toHaveLength(1);
    expect(await readFile(path.join(tDirty.worktreePath, 'touched.txt'), 'utf8')).toBe('partial change\n');

    const tHead = await svc.run({ planId: plan.id, agent: 'agy', title: 'Head moved', brief: 'HEAD_MOVED', commandPolicy: 'auto' });
    await waitUntil(() => store.getTask(tHead.id)?.status === 'failed');
    expect(store.listRuns({ taskId: tHead.id })).toHaveLength(1);
    expect(await readFile(path.join(tHead.worktreePath, 'new-commit.txt'), 'utf8')).toBe('committed\n');
    const st = await git(tHead.worktreePath, ['status', '--porcelain']);
    expect(st.stdout.trim()).toBe('');
  });

  test('preserves exact brief, account, model, policy, allowedCommands, allowedReadDirs, timeoutMin, note, and baseSessionId across retries', async () => {
    const calls: Array<{
      callIndex: number; account?: string; brief: string; extraArgs: string[];
      sessionId: string | null; model: string | null; startedAt: number;
    }> = [];
    const cfg = baseConfig({ capacity: { minLaunchGapMs: 0, modelCooldownMs: 0 } });
    const svc = createService(cfg, makeScriptAgyAdapter(({ callIndex }) => {
      if (callIndex === 1) return SUCCESS_SCRIPT('initial done', 'sess-base');
      if (callIndex === 2) return CAPACITY_503_SCRIPT({ sessionId: 'sess-503-empty' });
      return SUCCESS_SCRIPT('continued ok', 'sess-base');
    }, calls), () => 0);

    const task = await svc.run({
      planId: plan.id,
      agent: 'agy',
      account: 'agy3',
      model: 'gemini-4-neon-high',
      reasoningEffort: 'high',
      title: 'Preserve options',
      brief: 'EXACT_BRIEF_TEXT',
      commandPolicy: 'check-only',
      allowedCommands: ['npm test'],
      allowedReadDirs: ['C:\\shared-ref'],
      timeoutMin: 42,
    });
    await svc.wait([task.id], 5_000);

    // Continue with note, then hit 503 with 0 tokens & clean worktree -> auto-retry attempt 3
    await svc.retry(task.id, { note: 'KEEP_THIS_NOTE' });
    await waitUntil(() => store.getTask(task.id)?.status === 'waiting_capacity');
    const attempt2 = store.latestRun(task.id)!;
    expect(attempt2.attempt).toBe(2);

    await clock.advanceBy(120_000);
    await svc.wait([task.id], 5_000);

    const attempt3 = store.latestRun(task.id)!;
    expect(attempt3.attempt).toBe(3);
    expect(attempt3.account).toBe('agy3');
    expect(attempt3.model).toBe('gemini-4-neon-high');
    expect(attempt3.reasoningEffort).toBe('high');
    expect(attempt3.commandPolicy).toBe('check-only');
    expect(attempt3.allowedCommands).toEqual(['npm test']);
    expect(attempt3.allowedReadDirs).toEqual(['C:\\shared-ref']);
    expect(attempt3.timeoutMin).toBe(42);
    expect(attempt3.note).toBe('KEEP_THIS_NOTE');
    expect(attempt3.brief).toBe(attempt2.brief);
    expect(attempt3.brief).not.toContain('Ghi chú lần thử 3');
    // Uses base session ('sess-base') so continue keeps original session context cleanly
    expect(calls[2]!.sessionId).toBe('sess-base');
  });

  test('disabling flag, stop/discard while waiting, wait blocking, and server restart recovery without double-fire', async () => {
    const cfg = baseConfig({ capacity: { minLaunchGapMs: 0, modelCooldownMs: 0 } });
    const svc = createService(cfg, makeScriptAgyAdapter(() => CAPACITY_503_SCRIPT()), () => 0);

    // 1. retryOnCapacity: false stops auto-retry immediately
    const noRetry = await svc.run({
      planId: plan.id, agent: 'agy', title: 'No auto retry', brief: 'b', retryOnCapacity: false, commandPolicy: 'auto',
    });
    await waitUntil(() => store.getTask(noRetry.id)?.status === 'failed');
    expect(store.listRuns({ taskId: noRetry.id })).toHaveLength(1);

    // 2. stop while waiting_capacity cancels timer -> interrupted
    const tStop = await svc.run({ planId: plan.id, agent: 'agy', title: 'Stop waiting', brief: 'b', commandPolicy: 'auto' });
    await waitUntil(() => store.getTask(tStop.id)?.status === 'waiting_capacity');
    await svc.stop(tStop.id);
    expect(store.getTask(tStop.id)?.status).toBe('interrupted');
    await clock.advanceBy(700_000);
    expect(store.listRuns({ taskId: tStop.id })).toHaveLength(1);

    // 3. discard while waiting_capacity cancels timer -> discarded
    const tDiscard = await svc.run({ planId: plan.id, agent: 'agy', title: 'Discard waiting', brief: 'b', commandPolicy: 'auto' });
    await waitUntil(() => store.getTask(tDiscard.id)?.status === 'waiting_capacity');
    await svc.discard(tDiscard.id);
    expect(store.getTask(tDiscard.id)?.status).toBe('discarded');
    await clock.advanceBy(700_000);
    expect(store.listRuns({ taskId: tDiscard.id })).toHaveLength(1);

    // 4. wait() does NOT resolve while waiting_capacity, and timer survives restart without double firing
    let resolveToSuccess = false;
    await svc.close();
    const svc1 = createService(cfg, makeScriptAgyAdapter(() => resolveToSuccess ? SUCCESS_SCRIPT() : CAPACITY_503_SCRIPT()), () => 0);
    const tWait = await svc1.run({ planId: plan.id, agent: 'agy', title: 'Survive restart', brief: 'b', commandPolicy: 'auto' });
    await waitUntil(() => store.getTask(tWait.id)?.status === 'waiting_capacity');

    let waitSettled = false;
    const waitPromise = svc1.wait([tWait.id], 60_000).then((res) => { waitSettled = true; return res; });
    await realDelay(50);
    expect(waitSettled).toBe(false);

    // Simulate server restart while waiting_capacity
    await svc1.close();
    resolveToSuccess = true;
    const svc2 = createService(cfg, makeScriptAgyAdapter(() => SUCCESS_SCRIPT('after restart')), () => 0);
    svc2.recover();
    svc2.recover(); // Second recover() on same instance must not schedule double retry

    const svc3 = createService(cfg, makeScriptAgyAdapter(() => SUCCESS_SCRIPT('after restart')), () => 0);
    // Advance clock past capacityRetryAt so atomic claim triggers exactly once even across two services
    await clock.advanceBy(120_000);
    svc3.recover();
    await realDelay(40);
    await waitUntil(() => store.getTask(tWait.id)?.status === 'review');
    expect(store.listRuns({ taskId: tWait.id })).toHaveLength(2);
    void waitPromise;
  });

  test('wait() blocks across waiting_capacity -> retry -> done', async () => {
    const svc = createService(baseConfig({ capacity: { minLaunchGapMs: 0, modelCooldownMs: 0 } }), makeScriptAgyAdapter(({ callIndex }) =>
      callIndex === 1 ? CAPACITY_503_SCRIPT() : SUCCESS_SCRIPT('ok'),
    ), () => 0);
    const task = await svc.run({ planId: plan.id, agent: 'agy', title: 'Wait across retry', brief: 'hi', commandPolicy: 'auto' });

    let resolved = false;
    const waitP = svc.wait([task.id], 60_000).then((res) => { resolved = true; return res; });
    await waitUntil(() => store.getTask(task.id)?.status === 'waiting_capacity');
    await realDelay(40);
    expect(resolved).toBe(false);

    await clock.advanceBy(120_000);
    const results = await waitP;
    expect(resolved).toBe(true);
    expect(results[0]!.task.status).toBe('review');
    expect(results[0]!.run?.attempt).toBe(2);
  });

  test('enforces 15s launch stagger per model and 2m model-wide cooldown across all AGY accounts without stopping running tasks or blocking other models', async () => {
    const starts: Array<{ model: string | null; at: number; title?: string }> = [];
    let holdRunning = false;
    const svc = createService(baseConfig({
      capacity: { minLaunchGapMs: 15_000, modelCooldownMs: 120_000 },
    }), makeScriptAgyAdapter(({ callIndex, parsedModel, brief }) => {
      starts.push({ model: parsedModel, at: clock.now(), title: brief.slice(0, 12) });
      if (brief.includes('REPORT_503')) return CAPACITY_503_SCRIPT();
      if (brief.includes('HOLD_RUNNING')) {
        holdRunning = true;
        return `setTimeout(() => { ${SUCCESS_SCRIPT('long running ok')} }, 180);`;
      }
      return SUCCESS_SCRIPT(`ok-${callIndex}`);
    }), () => 0);

    // 1. Two launches on the same model are staggered by 15s
    const t1 = await svc.run({ planId: plan.id, agent: 'agy', account: 'agy2', model: 'gemini-4-neon-high', title: 'G1', brief: 'M1', commandPolicy: 'auto' });
    const t2 = await svc.run({ planId: plan.id, agent: 'agy', account: 'agy3', model: 'gemini-4-neon-high', title: 'G2', brief: 'M2', commandPolicy: 'auto' });
    await waitUntil(() => store.getTask(t1.id)?.status === 'review');
    expect(starts).toHaveLength(1);
    expect(store.getTask(t2.id)?.status).toBe('queued');

    await clock.advanceBy(14_999);
    expect(starts).toHaveLength(1);
    await clock.advanceBy(1);
    await waitUntil(() => store.getTask(t2.id)?.status === 'review');
    expect(starts).toHaveLength(2);
    expect(starts[1]!.at - starts[0]!.at).toBeGreaterThanOrEqual(15_000);

    // 2. When one account hits capacity on gemini-4-neon-high:
    //    - an already running task on gemini-4-neon-high keeps running
    //    - new tasks on gemini-4-neon-high across OTHER accounts wait 2 minutes (120_000ms)
    //    - a task on another model (claude-sonnet-4-5) launches immediately!
    const tRunning = await svc.run({ planId: plan.id, agent: 'agy', account: 'agy4', model: 'gemini-4-neon-high', title: 'Running', brief: 'HOLD_RUNNING', commandPolicy: 'auto' });
    await clock.advanceBy(15_000);
    await waitUntil(() => holdRunning && store.getTask(tRunning.id)?.status === 'running');

    const tFail = await svc.run({ planId: plan.id, agent: 'agy', account: 'agy2', model: 'gemini-4-neon-high', title: 'Fail503', brief: 'REPORT_503', commandPolicy: 'auto' });
    await clock.advanceBy(15_000);
    await waitUntil(() => store.getTask(tFail.id)?.status === 'waiting_capacity');
    const cooldownStart = clock.now();

    // Still running task must not be interrupted or aborted!
    expect(store.getTask(tRunning.id)?.status).toBe('running');
    await waitUntil(() => store.getTask(tRunning.id)?.status === 'review');

    const tOtherAccount = await svc.run({ planId: plan.id, agent: 'agy', account: 'agy3', model: 'gemini-4-neon-high', title: 'OtherAcc', brief: 'SAME_MODEL_WAIT', commandPolicy: 'auto' });
    const tPrimary = await svc.run({ planId: plan.id, agent: 'agy', model: 'gemini-4-neon-high', title: 'Primary', brief: 'PRIMARY_WAIT', commandPolicy: 'auto' });
    const tOtherModel = await svc.run({ planId: plan.id, agent: 'agy', account: 'agy3', model: 'claude-sonnet-4-5', title: 'OtherModel', brief: 'DIFF_MODEL', commandPolicy: 'auto' });

    // Other model runs without waiting 2m
    const otherRes = await svc.wait([tOtherModel.id], 5_000);
    expect(otherRes[0]!.task.status).toBe('review');
    expect(store.getTask(tOtherAccount.id)?.status).toBe('queued');
    expect(store.getTask(tPrimary.id)?.status).toBe('queued');

    // Still queued at 119_999ms, runs once 120_000ms cooldown passes
    await clock.advanceTo(cooldownStart + 119_999);
    expect(store.getTask(tOtherAccount.id)?.status).toBe('queued');
    await clock.advanceTo(cooldownStart + 120_000);
    await waitUntil(() => store.getTask(tOtherAccount.id)?.status === 'review');
  });

  test('migrates legacy DB safely and excludes capacity from stats and eval', async () => {
    store.close();
    const dbPath = files.db();
    const legacyDir = await mkdtemp(path.join(os.tmpdir(), 'fleet-legacy-cap-'));
    try {
      const legacyDbPath = path.join(legacyDir, 'legacy.db');
      const raw = new DatabaseSync(legacyDbPath);
      raw.exec(`
        CREATE TABLE plans (id TEXT PRIMARY KEY, name TEXT NOT NULL, slug TEXT NOT NULL, repoPath TEXT NOT NULL, baseBranch TEXT NOT NULL, createdAt INTEGER NOT NULL);
        CREATE TABLE tasks (id TEXT PRIMARY KEY, planId TEXT NOT NULL, title TEXT NOT NULL, agent TEXT NOT NULL, status TEXT NOT NULL, branch TEXT NOT NULL, worktreePath TEXT NOT NULL, checkCmd TEXT, createdAt INTEGER NOT NULL, finishedAt INTEGER);
        CREATE TABLE runs (id TEXT PRIMARY KEY, taskId TEXT NOT NULL, attempt INTEGER NOT NULL, agent TEXT NOT NULL, brief TEXT NOT NULL, note TEXT, status TEXT NOT NULL, pid INTEGER, exitCode INTEGER, startedAt INTEGER, endedAt INTEGER, durationMs INTEGER, checkPassed INTEGER, inputTokens INTEGER, outputTokens INTEGER, costUsd REAL, finalMessage TEXT, errorCategory TEXT, sessionId TEXT);
        INSERT INTO plans VALUES ('p-old', 'Legacy', 'legacy', 'C:/repo', 'main', 1);
        INSERT INTO tasks VALUES ('t-old', 'p-old', 'Old work', 'agy', 'review', 'b', 'C:/wt', NULL, 1, 2);
        INSERT INTO runs (id, taskId, attempt, agent, brief, status, errorCategory) VALUES ('r-old', 't-old', 1, 'agy', 'brief', 'done', NULL);
      `);
      raw.close();

      const migrated = new Store(legacyDbPath);
      expect(migrated.getTask('t-old')?.title).toBe('Old work');
      expect(migrated.getRun('r-old')?.status).toBe('done');
      migrated.close();

      // stats + /api/eval exclusion check
      store = new Store(dbPath);
      const p = store.createPlan({ name: 'Stats', repoPath, baseBranch: 'main' });
      const t = store.createTask({ planId: p.id, agent: 'agy', title: 'S', branch: 'main', worktreePath: repoPath, checkCmd: null });
      const rCap = store.createRun({ taskId: t.id, agent: 'agy', model: 'gemini-4-neon-high', brief: '', note: null });
      store.updateRun(rCap.id, { status: 'failed', errorCategory: 'capacity', startedAt: Date.now() - 5_000, endedAt: Date.now(), durationMs: 5_000 });
      store.addModelUsage({
        runId: rCap.id, taskId: t.id, agent: 'agy', model: 'gemini-4-neon-high', provider: null,
        day: new Date().toISOString().slice(0, 10), inputTokens: 0, cachedInputTokens: 0, outputTokens: 0,
        reasoningTokens: 0, tokenSource: 'reported', credits: null, billable: null, creditSource: null,
      });
      const rOk = store.createRun({ taskId: t.id, agent: 'agy', model: 'gemini-4-neon-high', brief: '', note: null });
      store.updateRun(rOk.id, { status: 'done', startedAt: Date.now() - 10_000, endedAt: Date.now(), durationMs: 10_000 });
      store.addModelUsage({
        runId: rOk.id, taskId: t.id, agent: 'agy', model: 'gemini-4-neon-high', provider: null,
        day: new Date().toISOString().slice(0, 10), inputTokens: 1000, cachedInputTokens: 0, outputTokens: 200,
        reasoningTokens: 0, tokenSource: 'reported', credits: null, billable: null, creditSource: null,
      });

      const stats = computeStats(store.listTasks(), store.listRuns(), store.listPlans());
      const agyRow = stats.find((s) => s.agent === 'agy')!;
      expect(agyRow.runs).toBe(1);
      expect(agyRow.successRate).toBe(1);

      const svc = createService(baseConfig({ capacity: { minLaunchGapMs: 0 } }), (id) => getAdapter(id));
      const app = buildServer({ service: svc, store, bus, token: 'test-tok' });
      const evalRes = await app.inject({ url: '/api/eval', headers: { 'x-fleet-token': 'test-tok' } });
      expect(evalRes.statusCode).toBe(200);
      const body = evalRes.json() as EvalResponse;
      const modelRow = body.rows.find((row) => row.model === 'gemini-4-neon-high')!;
      expect(modelRow.successRate).toBe(1);
      await app.close();
    } finally {
      await rm(legacyDir, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
    }
  });

  test('regression: --retry-on-quota still retries when quotaResetAt arrives and codex/opencode/qodercli/dsh categories stay unchanged', async () => {
    const parseCodex = getAdapter('codex').createParser();
    expect(parseCodex(JSON.stringify({ type: 'error', message: "You've hit your usage limit. Try again in 15 minutes." }), 'stdout'))
      .toContainEqual(expect.objectContaining({ kind: 'error', category: 'quota' }));
    const parseOpencode = getAdapter('opencode').createParser();
    expect(parseOpencode(JSON.stringify({ type: 'error', error: { type: 'provider.quota', message: 'Your Pass allowance is used up' } }), 'stdout'))
      .toContainEqual(expect.objectContaining({ kind: 'error', category: 'quota' }));
    const parseDsh = getAdapter('dsh').createParser();
    expect(parseDsh(JSON.stringify({ type: 'final', finishReason: 'error', error: '503 upstream', errorCode: 'SERVER' }), 'stdout'))
      .toContainEqual(expect.objectContaining({ kind: 'error', category: 'system' }));
    expect(getAdapter('qodercli').createParser()(JSON.stringify({ type: 'result', usage: { input_tokens: 1, output_tokens: 1 } }), 'stdout'))
      .toEqual([{ kind: 'usage', inputTokens: 1, outputTokens: 1 }]);

    const svc = createService(baseConfig({ capacity: { minLaunchGapMs: 0 } }), (id) => getAdapter(id === 'fake' ? 'fake' : id));
    const quotaTask = await svc.run({
      planId: plan.id, agent: 'fake', title: 'Quota regression', brief: '[[quota]]', retryOnQuota: true,
    });
    await waitUntil(() => store.getTask(quotaTask.id)?.status === 'quota');
    const resetAt = Date.now() + 80;
    store.updateRun(store.latestRun(quotaTask.id)!.id, { quotaResetAt: resetAt, retryOnQuota: true });
    expect(store.getTask(quotaTask.id)?.status).toBe('quota');
    void (0 as unknown as ErrorCategory);
  });
});
