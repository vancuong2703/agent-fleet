/** P0-B expanded reference capture: lifecycle, recovery, AGY policy, eval/review, model prefs, terminal WS, DB maintenance. */
import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { closeSync, existsSync, openSync, writeSync } from 'node:fs';
import { mkdir, mkdtemp, readFile, stat, writeFile } from 'node:fs/promises';
import type { EventEmitter } from 'node:events';
import { createRequire } from 'node:module';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { setTimeout as delay } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';
import { buildServer } from '../server/api.js';
import { getAdapter } from '../server/adapters/index.js';
import { Bus } from '../server/bus.js';
import { agyCommandArgs, validateCommandOptions } from '../server/command-permissions.js';
import type { FleetConfig } from '../server/config.js';
import { checkDatabase, repairDatabase } from '../server/db-maintenance.js';
import { git } from '../server/git.js';
import { PtyManager, type PtySession, type PtyTarget } from '../server/pty.js';
import { TaskService } from '../server/service.js';
import { Store } from '../server/store.js';
import type { AgentId, Plan, Run, Task } from '../shared/types.js';
import { normalizer, resolveRustCoreBin, startRustCoreProcess, type ContractBackend } from './renew-contract.mjs';
import { prepareRustV2Fixtures, readAgySeenArgs } from './renew-contract-v2-rust.mjs';

const root = path.resolve(import.meta.dirname, '..');
export const contractV2File = path.join(root, 'test/fixtures/renew/contract-v2.json');

type WsClient = EventEmitter & { send(data: string): void; close(): void; terminate(): void };
const WebSocket = createRequire(import.meta.url)('ws') as new (
  url: string,
  options?: { headers?: Record<string, string> },
) => WsClient;

const stripAnsi = (value: string) =>
  value
    .replace(/\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)/g, '')
    .replace(/\x1b\[[0-9;?]*[ -/]*[@-~]/g, '')
    .replace(/\x1b[@-_]/g, '');

class FixturePtyManager extends PtyManager {
  private readonly targetSpec: PtyTarget;

  constructor(spec: PtyTarget) {
    super(() => spec);
    this.targetSpec = spec;
  }

  override open(taskId: string, cols = 80, rows = 24): PtySession {
    return super.open(taskId, cols, rows);
  }

  override openTarget(sessionId: string, target: PtyTarget): PtySession {
    return super.openTarget(sessionId, { ...this.targetSpec, cwd: target.cwd });
  }
}

export function normalizerV2(paths: Record<string, string>) {
  const base = normalizer(paths);
  const extraIds = new Map<string, string>();
  const extraCounters = new Map<string, number>();

  const aliasExtraId = (value: string): string => {
    const match = /^(rv|bs|term|rev|b)-(.+)$/.exec(value);
    if (!match) return value;
    if (!extraIds.has(value)) {
      const prefix = match[1]!;
      const next = (extraCounters.get(prefix) ?? 0) + 1;
      extraCounters.set(prefix, next);
      extraIds.set(value, `${prefix}-${next}`);
    }
    return extraIds.get(value)!;
  };

  return function normalize(value: unknown, key = ''): unknown {
    if (value === null || value === undefined) return value;
    if (Array.isArray(value)) return value.map((item) => normalize(item));
    if (typeof value === 'object') {
      return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, normalize(v, k)]));
    }
    if (['lastActivityAt', 'fetchedAt', 'measuredAt', 'generatedAt'].includes(key)) return 1_700_000_000_000;
    if (key === 'avgDurationMs') return 100;
    if (key === 'day' && typeof value === 'string' && /^\d{4}-\d{2}-\d{2}$/.test(value)) return '2026-11-10';
    if (key === 'backupPath' && typeof value === 'string' && value.length > 0) {
      return '<backup-db>';
    }
    if (key === 'tokPerSec' && typeof value === 'number') {
      return Math.round(value * 100) / 100;
    }
    if (typeof value === 'string') {
      const aliased = aliasExtraId(value);
      let normalized = base(aliased, key) as string;
      for (const [original, label] of extraIds) {
        normalized = normalized.replaceAll(original, label);
      }
      return normalized;
    }
    return base(value, key);
  };
}

function corruptRunsIndexDropEntries(dbPath: string): void {
  const db = new DatabaseSync(dbPath);
  const rootPage = Number((db.prepare("SELECT rootpage FROM sqlite_master WHERE name = 'idx_runs_taskId'").get() as { rootpage: number }).rootpage);
  const pageSize = Number((db.prepare('PRAGMA page_size').get() as { page_size: number }).page_size);
  db.close();
  const fd = openSync(dbPath, 'r+');
  try {
    writeSync(fd, Buffer.from([0, 0]), 0, 2, (rootPage - 1) * pageSize + 3);
  } finally {
    closeSync(fd);
  }
}

async function resolveRustCliBin(): Promise<string> {
  const override = process.env.FLEET_RUST_CLI_BIN?.trim();
  if (override) {
    assert(existsSync(override), `FLEET_RUST_CLI_BIN points to missing binary: ${override}`);
    return override;
  }
  const candidates: string[] = [];
  const coreOverride = process.env.FLEET_RUST_CORE_BIN?.trim();
  if (coreOverride) {
    candidates.push(path.join(path.dirname(coreOverride), 'fleet.exe'));
  }
  try {
    const coreBin = await resolveRustCoreBin();
    candidates.push(path.join(path.dirname(coreBin), 'fleet.exe'));
  } catch {
    // Fall back to standard target directories below.
  }
  candidates.push(
    path.join(root, '.tmp/rust-target/debug/fleet.exe'),
    path.join(root, '.tmp/rust-target/release/fleet.exe'),
    path.join(root, 'native-slint/target/debug/fleet.exe'),
    path.join(root, 'native-slint/target/release/fleet.exe'),
  );
  let best: { file: string; mtimeMs: number } | null = null;
  for (const candidate of candidates) {
    if (!existsSync(candidate)) continue;
    const info = await stat(candidate);
    if (!best || info.mtimeMs > best.mtimeMs) best = { file: candidate, mtimeMs: info.mtimeMs };
  }
  assert(
    best,
    `Rust fleet.exe not found (${candidates.join(', ')}). Build it with: $env:CARGO_TARGET_DIR=".tmp\\rust-target"; cargo build --manifest-path native-slint/Cargo.toml --locked --offline --bin fleet`,
  );
  return best.file;
}

async function runRustFleetDb(
  bin: string,
  args: string[],
  env: NodeJS.ProcessEnv,
  cwd: string,
): Promise<{ code: number; json: any; stdout: string; stderr: string }> {
  return await new Promise((resolve, reject) => {
    execFile(bin, args, { env, cwd, shell: false, windowsHide: true, encoding: 'utf8', timeout: 15_000 }, (error, stdout, stderr) => {
      if (error && typeof error.code !== 'number') return reject(error);
      const out = String(stdout ?? '');
      const err = String(stderr ?? '');
      const code = typeof error?.code === 'number' ? error.code : 0;
      try {
        resolve({ code, json: JSON.parse(out), stdout: out, stderr: err });
      } catch (parseErr) {
        reject(new Error(`fleet.exe ${args.join(' ')} exited ${code} with non-JSON output: ${(parseErr as Error).message}\nstdout:\n${out}\nstderr:\n${err}`));
      }
    });
  });
}

async function waitForOutput(
  ws: WsClient,
  needle: string,
  timeoutMs = 10_000,
): Promise<string> {
  let clean = '';
  return await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error(`Timed out waiting for PTY output containing "${needle}"; got "${clean}"`)), timeoutMs);
    const onMessage = (raw: unknown) => {
      try {
        const frame = JSON.parse(String(raw)) as { t?: string; d?: string };
        if (frame.t === 'out' && typeof frame.d === 'string') {
          clean += stripAnsi(frame.d);
          if (clean.includes(needle)) {
            clearTimeout(timer);
            ws.off('message', onMessage);
            resolve(clean);
          }
        }
      } catch {
        // Ignore unparseable test frames.
      }
    };
    ws.on('message', onMessage);
    ws.once('error', (err) => { clearTimeout(timer); reject(err); });
  });
}

export async function captureNodeContractV2() {
  return captureContractV2('node');
}

export async function captureContractV2(backend: ContractBackend = 'node') {
  await mkdir(path.join(root, '.tmp'), { recursive: true });
  const directory = await mkdtemp(path.join(root, '.tmp', `renew contract v2 ${backend} tiếng Việt `));
  const repo = path.join(directory, 'repo v2 có dấu cách');
  await mkdir(repo);
  const previousDirectory = process.env.FLEET_DATA_DIR;
  const previousCodexHome = process.env.CODEX_HOME;
  process.env.FLEET_DATA_DIR = directory;
  process.env.CODEX_HOME = directory;

  const token = 'v2token-0123456789abcdef0123456789abcdef';
  const rustFixtures = backend === 'rust' ? await prepareRustV2Fixtures(root, directory) : null;
  const agentCfg = { bin: null as string | null, maxParallel: 2, extraArgs: [] as string[] };
  const config: FleetConfig = {
    port: 4500,
    agents: {
      codex: { ...agentCfg, bin: rustFixtures ? rustFixtures.codexBin : process.execPath },
      qodercli: { ...agentCfg },
      agy: { ...agentCfg, bin: rustFixtures ? rustFixtures.agyBin : process.execPath },
      opencode: { ...agentCfg },
      dsh: { ...agentCfg },
    },
    maxParallelTotal: 2,
    timeouts: { totalMin: 1, idleMin: 1, networkMin: 0 },
  };
  await writeFile(path.join(directory, 'fleet.config.json'), JSON.stringify(config));
  await writeFile(path.join(directory, 'token'), token);
  await writeFile(path.join(directory, 'config.toml'), 'model = "custom/v2-model"\n');

  const ptyEchoScript = path.join(root, 'test/fixtures/renew/pty-echo.mjs');
  const agySeenArgs: string[][] = [];
  const fakeScript = path.join(root, 'test/fixtures/renew-agent.mjs');

  let nodePtyManager: FixturePtyManager | null = null;
  let nodeStore: Store | null = null;
  let nodeService: TaskService | null = null;
  let nodeApp: ReturnType<typeof buildServer> | null = null;
  const rustState: { stop: ((tok: string) => Promise<number>) | null } = { stop: null };
  let base = '';

  const startRust = async () => {
    const proc = await startRustCoreProcess({
      directory,
      port: 0,
      fakeAgentScript: rustFixtures!.fakeScript,
      env: {
        CODEX_HOME: directory,
        FLEET_V2_SHIM_VERSION: process.version,
        FLEET_V2_AGY_ARGS_LOG: rustFixtures!.agyArgsLog,
        FLEET_V2_PTY_ECHO_SCRIPT: ptyEchoScript,
      },
    });
    base = proc.base;
    rustState.stop = proc.stop;
  };

  if (backend === 'node') {
    nodePtyManager = new FixturePtyManager({
      cmd: process.execPath,
      args: [ptyEchoScript],
      cwd: repo,
    });
    nodeStore = new Store(path.join(directory, 'fleet.db'));
    const bus = new Bus();
    nodeService = new TaskService({
      store: nodeStore,
      bus,
      config,
      adapters: (id: AgentId) => {
        if (id === 'agy') {
          const realAgy = getAdapter('agy');
          return {
            ...realAgy,
            detect: async () => ({ ok: true, version: 'fixture-agy' }),
            headless: (input) => {
              agySeenArgs.push(realAgy.headless(input).args);
              return { cmd: process.execPath, args: [fakeScript], stdin: input.brief };
            },
          };
        }
        if (id !== 'fake') {
          return {
            ...getAdapter(id),
            detect: async () => ({ ok: id === 'codex', ...(id === 'codex' ? { version: 'fixture-1.0' } : { reason: 'not configured in fixture' }) }),
          };
        }
        return {
          ...getAdapter('fake'),
          headless: (input) =>
            input.brief.startsWith('[[hang]]')
              ? { cmd: process.execPath, args: ['-e', 'setInterval(() => {}, 1000)'] }
              : { cmd: process.execPath, args: [fakeScript], stdin: input.brief },
        };
      },
    });
    nodeApp = buildServer({ service: nodeService, store: nodeStore, bus, token, ptyManager: nodePtyManager });
  }

  const sockets = new Set<WsClient>();
  const trackWs = (ws: WsClient) => {
    sockets.add(ws);
    ws.once('close', () => sockets.delete(ws));
    return ws;
  };
  const normalize = normalizerV2({
    [repo]: '<repo>',
    [directory]: '<profile>',
    [repo.replaceAll('\\', '/')]: '<repo-posix>',
    [directory.replaceAll('\\', '/')]: '<profile-posix>',
    [ptyEchoScript]: '<pty-echo>',
    [process.version]: '<runtime-version>',
  });

  try {
    for (const args of [
      ['init', '-b', 'main'],
      ['config', '--local', 'user.name', 'Renew V2'],
      ['config', '--local', 'user.email', 'renew-v2@example.invalid'],
      ['config', '--local', 'core.autocrlf', 'false'],
    ]) {
      assert.equal((await git(repo, args)).code, 0, `Fixture git ${args[0]}`);
    }
    await writeFile(path.join(repo, 'README.md'), 'Renew v2 baseline\n');
    assert.equal((await git(repo, ['add', 'README.md'])).code, 0);
    assert.equal((await git(repo, ['commit', '-m', 'Init v2'])).code, 0);

    if (backend === 'node') {
      base = await nodeApp!.listen({ host: '127.0.0.1', port: 0 });
      config.port = Number(new URL(base).port);
      await writeFile(path.join(directory, 'fleet.config.json'), JSON.stringify(config));
    } else {
      await startRust();
    }

    const http = async (
      method: 'GET' | 'POST' | 'PUT' | 'PATCH' | 'DELETE',
      route: string,
      body?: unknown,
      extraHeaders: Record<string, string> = {},
    ) => {
      const headers: Record<string, string> = { 'x-fleet-token': token, ...extraHeaders };
      if (body !== undefined) headers['content-type'] = 'application/json';
      const response = await fetch(`${base}${route}`, {
        method,
        headers,
        ...(body === undefined ? {} : { body: JSON.stringify(body) }),
        signal: AbortSignal.timeout(15_000),
      });
      const text = await response.text();
      return { status: response.status, body: response.status === 204 || !text ? null : JSON.parse(text) };
    };

    const waitTaskStatus = async (taskId: string, expected: string[], timeoutMs = 10_000): Promise<Task> => {
      const deadline = Date.now() + timeoutMs;
      while (Date.now() < deadline) {
        const res = await http('GET', `/api/tasks/${taskId}`);
        const task = (res.body as { task: Task }).task;
        if (expected.includes(task.status)) return task;
        await delay(25);
      }
      throw new Error(`Timed out waiting for task ${taskId} to reach ${expected.join('|')}`);
    };

    const planRes = await http('POST', '/api/plans', { name: 'Renew V2 Plan', repoPath: repo, baseBranch: 'main' });
    assert.equal(planRes.status, 200);
    const plan = planRes.body as Plan;

    // 1. AGY commandPolicy / allowedCommands validation & settings compilation
    validateCommandOptions({ commandPolicy: 'check-only', allowedCommands: ['npx tsc --noEmit'] });
    const agyAsk = agyCommandArgs([], { commandPolicy: 'ask' }, null, 'C:\\worktree', 'C:\\main repo');
    const agyCheckOnly = agyCommandArgs([], { commandPolicy: 'check-only', allowedCommands: ['npx tsc --noEmit', 'npx vitest run'] }, 'npx tsc --noEmit', 'C:\\worktree');
    const agyAuto = agyCommandArgs([], { commandPolicy: 'auto' }, null, 'C:\\worktree');
    const badPolicy = await http('POST', '/api/tasks', { planId: plan.id, agent: 'agy', title: 'Bad policy', brief: 'x', commandPolicy: 'bogus' });
    const badAllowed = await http('POST', '/api/tasks', { planId: plan.id, agent: 'agy', title: 'Bad cmds', brief: 'x', commandPolicy: 'check-only', allowedCommands: ['line1\nline2'] });
    const acceptedCheckOnly = await http('POST', '/api/tasks', { planId: plan.id, agent: 'agy', title: 'Policy agy', brief: 'ok', commandPolicy: 'check-only', allowedCommands: ['node -v'] });
    assert.equal(acceptedCheckOnly.status, 200);
    await waitTaskStatus((acceptedCheckOnly.body as Task).id, ['review', 'failed']);
    const acceptedDetail = await http('GET', `/api/tasks/${(acceptedCheckOnly.body as Task).id}`);

    // 2. Stop, Takeover -> WS /ws/pty -> Done -> Discard
    const hangStop = await http('POST', '/api/tasks', { planId: plan.id, agent: 'fake', title: 'Hang stop', brief: '[[hang]]' });
    const hangStopId = (hangStop.body as Task).id;
    await waitTaskStatus(hangStopId, ['running']);
    const stopped = await http('POST', `/api/tasks/${hangStopId}/stop`, {});
    assert.equal(stopped.status, 204);
    const afterStop = await http('GET', `/api/tasks/${hangStopId}`);

    const hangTake = await http('POST', '/api/tasks', { planId: plan.id, agent: 'fake', title: 'Hang takeover', brief: '[[hang]]' });
    const hangTakeId = (hangTake.body as Task).id;
    await waitTaskStatus(hangTakeId, ['running']);
    const took = await http('POST', `/api/tasks/${hangTakeId}/takeover`, {});
    assert.equal(took.status, 204);

    const ptyWs = trackWs(new WebSocket(`${base.replace('http:', 'ws:')}/ws/pty?taskId=${hangTakeId}&cols=80&rows=24`, {
      headers: { 'x-fleet-token': token },
    }));
    const ptyReadyPromise = waitForOutput(ptyWs, 'PTY-READY');
    await new Promise<void>((resolve, reject) => { ptyWs.once('open', resolve); ptyWs.once('error', reject); });
    if (backend === 'rust') {
      ptyWs.send(JSON.stringify({ t: 'in', d: 'echo PTY-READY\r' }));
    }
    const ptyReadyOut = await ptyReadyPromise;
    const ptyEchoPromise = waitForOutput(ptyWs, 'ECHO:ping-pty');
    ptyWs.send(JSON.stringify({ t: 'in', d: backend === 'rust' ? 'echo ECHO:ping-pty\r' : 'ping-pty\r' }));
    const ptyEchoOut = await ptyEchoPromise;
    if (backend === 'rust') {
      ptyWs.send(JSON.stringify({ t: 'in', d: 'exit\r' }));
      await delay(100);
    }
    ptyWs.terminate();
    if (nodePtyManager) await nodePtyManager.kill(hangTakeId);

    const doneRes = await http('POST', `/api/tasks/${hangTakeId}/done`, {});
    assert.equal(doneRes.status, 204);
    const afterDone = await http('GET', `/api/tasks/${hangTakeId}`);
    const discardRes = await http('POST', `/api/tasks/${hangTakeId}/discard`, {});
    assert.equal(discardRes.status, 204);
    const afterDiscard = await http('GET', `/api/tasks/${hangTakeId}`);

    const deniedPtyClose = await new Promise<{ code: number; reason: string }>((resolve) => {
      const s = trackWs(new WebSocket(`${base.replace('http:', 'ws:')}/ws/pty?taskId=${hangTakeId}`, { headers: { 'x-fleet-token': token } }));
      s.once('close', (code, reason) => resolve({ code, reason: reason.toString() }));
    });

    // 3. Recovery after crash: orphaned running task -> interrupted, queued task -> runs once
    config.maxParallelTotal = 0;
    if (backend === 'rust') {
      await writeFile(path.join(directory, 'fleet.config.json'), JSON.stringify(config));
    }
    const orphanSeed = await http('POST', '/api/tasks', { planId: plan.id, agent: 'fake', title: 'Crash orphan', brief: 'initial brief' });
    const orphanId = (orphanSeed.body as Task).id;
    const queuedRes = await http('POST', '/api/tasks', { planId: plan.id, agent: 'fake', title: 'Queued behind crash', brief: 'run once after recovery' });
    const queuedId = (queuedRes.body as Task).id;

    let orphanRunId = '';
    if (backend === 'node') {
      const orphanRun = nodeStore!.latestRun(orphanId)!;
      orphanRunId = orphanRun.id;
      nodeStore!.updateRun(orphanRun.id, { status: 'running', pid: 999_999, startedAt: 1_700_000_000_000 });
      nodeStore!.updateTask(orphanId, { status: 'running' });
      nodeStore!.appendEvent(orphanRun.id, { kind: 'message', text: 'preserved crash log line' });
      config.maxParallelTotal = 2;
      nodeService!.recover();
      nodeService!.recover();
    } else {
      assert.equal(await rustState.stop!(token), 0);
      rustState.stop = null;
      const tmpStore = new Store(path.join(directory, 'fleet.db'));
      try {
        const orphanRun = tmpStore.latestRun(orphanId)!;
        orphanRunId = orphanRun.id;
        tmpStore.updateRun(orphanRun.id, { status: 'running', pid: 999_999, startedAt: 1_700_000_000_000 });
        tmpStore.updateTask(orphanId, { status: 'running' });
        tmpStore.appendEvent(orphanRun.id, { kind: 'message', text: 'preserved crash log line' });
      } finally {
        tmpStore.close();
      }
      config.maxParallelTotal = 2;
      await writeFile(path.join(directory, 'fleet.config.json'), JSON.stringify(config));
      await startRust();
    }

    const recoveredOrphan = await http('GET', `/api/tasks/${orphanId}`);
    const recoveredOrphanRuns = await http('GET', `/api/tasks/${orphanId}/runs`);
    const recoveredQueued = await waitTaskStatus(queuedId, ['review', 'failed']);
    const orphanEvents = await http('GET', `/api/runs/${orphanRunId}/events`);
    assert.equal((recoveredOrphan.body as { task: Task }).task.status, 'interrupted');
    assert.equal((recoveredOrphanRuns.body as Run[]).length, 1);

    // 4. Eval, Review, Bench, Model Prices, Usage Report (preserving null vs 0)
    const evalTaskRes = await http('POST', '/api/tasks', { planId: plan.id, agent: 'fake', title: 'Eval target', brief: 'eval fixture' });
    const evalTask = evalTaskRes.body as Task;
    await waitTaskStatus(evalTask.id, ['review', 'failed']);

    const unpricedTaskRes = await http('POST', '/api/tasks', { planId: plan.id, agent: 'fake', title: 'Unpriced target', brief: 'unpriced fixture' });
    const unpricedTask = unpricedTaskRes.body as Task;
    await waitTaskStatus(unpricedTask.id, ['review', 'failed']);

    const todayDay = new Date().toISOString().slice(0, 10);
    // Set deterministic run duration & model usage so tokPerSec & price checks stay reproducible.
    const seedEvalRuns = (targetStore: Store) => {
      const evalRun = targetStore.latestRun(evalTask.id)!;
      targetStore.updateRun(evalRun.id, { status: 'done', model: 'm-priced', durationMs: 2000, costUsd: 0 });
      targetStore.addModelUsage({
        runId: evalRun.id, taskId: evalTask.id, agent: 'fake', model: 'm-priced', provider: 'p-test',
        day: todayDay, inputTokens: 1000, cachedInputTokens: 200, outputTokens: 500,
        reasoningTokens: null, tokenSource: 'reported', credits: null, billable: null, creditSource: null,
      });
      const unpricedRun = targetStore.latestRun(unpricedTask.id)!;
      targetStore.updateRun(unpricedRun.id, { status: 'done', model: 'm-unpriced', durationMs: 1000, costUsd: 0 });
      targetStore.addModelUsage({
        runId: unpricedRun.id, taskId: unpricedTask.id, agent: 'fake', model: 'm-unpriced', provider: 'p-test',
        day: todayDay, inputTokens: 100, cachedInputTokens: 0, outputTokens: 50,
        reasoningTokens: null, tokenSource: 'reported', credits: null, billable: null, creditSource: null,
      });
    };
    if (backend === 'node') {
      seedEvalRuns(nodeStore!);
    } else {
      assert.equal(await rustState.stop!(token), 0);
      rustState.stop = null;
      const tmpStore = new Store(path.join(directory, 'fleet.db'));
      try {
        seedEvalRuns(tmpStore);
      } finally {
        tmpStore.close();
      }
      await startRust();
    }

    const putPrices = await http('PUT', '/api/model-prices', {
      currency: 'USD',
      models: {
        'm-priced': { input: 1, cachedInput: 0.5, output: 2 },
        'm-free': { input: 0, cachedInput: 0, output: 0, billing: 'free' },
      },
      credits: { qodercli: { usdPerCredit: 0.01 } },
      rankWeights: { review: 0.5, success: 0.25, speed: 0.15, cost: 0.1 },
    });
    const badPrice = await http('PUT', '/api/model-prices', { currency: 'USD', models: { x: { input: -1, cachedInput: 0, output: 1 } } });
    const getPrices = await http('GET', '/api/model-prices');

    const badReview = await http('POST', `/api/tasks/${evalTask.id}/review`, { verdict: 'pass', score: 99 });
    const reviewCreate = await http('POST', `/api/tasks/${evalTask.id}/review`, { verdict: 'partial', score: 6, defects: 2, category: 'ui', note: 'nháp' }, { 'x-fleet-client-tool': 'codex' });
    const reviewUpsert = await http('POST', `/api/tasks/${evalTask.id}/review`, { verdict: 'pass', score: 9, defects: 0, category: 'ui', note: 'đạt' }, { 'x-fleet-client-tool': 'codex' });
    const taskReviews = await http('GET', `/api/tasks/${evalTask.id}/reviews`);
    const allReviews = await http('GET', '/api/reviews?model=m-priced');
    const reviewToDelete = await http('POST', `/api/tasks/${evalTask.id}/review`, { verdict: 'fail', score: 3 }, { 'x-fleet-client-tool': 'opencode' });
    const reviewDeleted = await http('DELETE', `/api/reviews/${(reviewToDelete.body as { id: string }).id}`);

    const benchInvalidImport = await http('POST', '/api/bench-scores/import', [
      { model: 'm-priced', benchmark: 'SWE', score: 70, source: 'local' },
      { model: 'm-priced', benchmark: 'SWE-web', score: 80, source: 'web', url: 'ftp://bad.invalid', measuredAt: 1_700_000_000_000 },
    ]);
    const benchImport = await http('POST', '/api/bench-scores/import', [
      { model: 'm-priced', benchmark: 'SWE-verified', score: 72.5, scale: '%', source: 'web', url: 'https://example.com/bench', measuredAt: 1_700_000_000_000 },
      { model: 'm-priced', benchmark: 'Local-eval', score: 8.5, scale: '/10', source: 'local', taskId: evalTask.id },
    ]);
    const benchList = await http('GET', '/api/bench-scores?model=m-priced');
    const evalSummary = await http('GET', '/api/eval?days=30');
    const evalDetail = await http('GET', `/api/eval/model?model=m-priced&agent=fake&provider=p-test&days=30`);
    const usageReport = await http('GET', '/api/usage-report?days=30');

    // 5. Agents, Models, Reasoning, Model Prefs & desktop-settings schema
    const agentsRes = await http('GET', '/api/agents');
    const codexModels = await http('GET', '/api/agents/codex/models');
    const codexPatch = await http('PATCH', `/api/agents/codex/models/${encodeURIComponent('custom/v2-model')}`, {
      pinned: true, hidden: false, rate: { credit: 1.5 },
    });
    const badModelPatch = await http('PATCH', `/api/agents/codex/models/${encodeURIComponent('custom/v2-model')}`, { pinned: 'yes' });
    const qoderReasoning = await http('GET', '/api/agents/qodercli/reasoning?model=Qwen4-Max-Preview');
    const desktopSettingsContract = {
      theme: 'dark',
      layout: { sidebarWidth: 320, inspectorWidth: 420, terminalHeight: 380 },
      appearance: { style: 'warm', font: 'system', size: 'standard', motion: 'reduced' },
    };

    // 6. Terminal sessions + WS /ws/terminal attach, resize, detach, replay, delete
    const termCreate = await http('POST', '/api/terminal-sessions', { agent: 'codex', planId: plan.id });
    assert.equal(termCreate.status, 200);
    const termSession = termCreate.body as { id: string; agent: string; cwd: string };
    const dashboardSnap = await http('GET', '/api/dashboard');

    const termWs1 = trackWs(new WebSocket(`${base.replace('http:', 'ws:')}/ws/terminal?sessionId=${encodeURIComponent(termSession.id)}&cols=80&rows=24`, {
      headers: { 'x-fleet-token': token },
    }));
    const readyTerm1 = waitForOutput(termWs1, 'PTY-READY');
    await new Promise<void>((resolve, reject) => { termWs1.once('open', resolve); termWs1.once('error', reject); });
    await readyTerm1;
    termWs1.send(JSON.stringify({ t: 'resize', cols: 100, rows: 30 }));
    const echoTerm1Promise = waitForOutput(termWs1, 'ECHO:hello-session');
    termWs1.send(JSON.stringify({ t: 'in', d: 'hello-session\r' }));
    await echoTerm1Promise;
    // Detach socket without deleting session -> session remains alive and replays on reconnect
    termWs1.close();
    await delay(60);

    const termWs2 = trackWs(new WebSocket(`${base.replace('http:', 'ws:')}/ws/terminal?sessionId=${encodeURIComponent(termSession.id)}&cols=100&rows=30`, {
      headers: { 'x-fleet-token': token },
    }));
    const replayTerm2 = waitForOutput(termWs2, 'ECHO:hello-session');
    await new Promise<void>((resolve, reject) => { termWs2.once('open', resolve); termWs2.once('error', reject); });
    const replayedText = await replayTerm2;
    termWs2.close();
    await delay(40);

    const termDelete = await http('DELETE', `/api/terminal-sessions/${encodeURIComponent(termSession.id)}`);
    const termDeleteMissing = await http('DELETE', `/api/terminal-sessions/${encodeURIComponent(termSession.id)}`);
    assert.equal(termDelete.status, 204);
    assert.equal(termDeleteMissing.status, 404);

    // 7. Database maintenance (check, corrupt index, check failure, repair preserving rows)
    const maintDir = path.join(directory, 'db-maint');
    const maintDb = path.join(maintDir, 'fleet.db');
    const maintBackups = path.join(maintDir, 'backups');
    await mkdir(maintDir, { recursive: true });
    {
      const maintStore = new Store(maintDb);
      const maintPlan = maintStore.createPlan({ name: 'Maint Plan', repoPath: repo, baseBranch: 'main' });
      const maintTask = maintStore.createTask({ planId: maintPlan.id, title: 'Maint Task', agent: 'fake', branch: 'b', worktreePath: repo, checkCmd: null });
      for (let i = 0; i < 30; i++) {
        maintStore.createRun({ taskId: maintTask.id, agent: 'fake', brief: `maint ${i}`, note: null, commandPolicy: 'ask', allowedCommands: [] });
      }
      maintStore.close();
      const tmpDb = new DatabaseSync(maintDb);
      tmpDb.exec('PRAGMA wal_checkpoint(TRUNCATE)');
      tmpDb.close();
    }
    let dbMaintenanceSection: unknown;
    if (backend === 'node') {
      const dbCheckHealthy = checkDatabase(maintDb);
      corruptRunsIndexDropEntries(maintDb);
      const dbCheckCorrupt = checkDatabase(maintDb);
      const dbRepair = repairDatabase(maintDb, maintBackups);
      const dbCheckAfterRepair = checkDatabase(maintDb);
      dbMaintenanceSection = {
        dbCheckHealthy,
        dbCheckCorrupt: { ok: dbCheckCorrupt.ok, hasRunsIndexError: dbCheckCorrupt.errors.join('\n').includes('idx_runs_taskId') },
        dbRepair,
        dbCheckAfterRepair,
      };
    } else {
      const fleetCliBin = await resolveRustCliBin();
      // Keep db repair isolated from any server running on default port 4500 or env URL.
      await writeFile(path.join(maintDir, 'fleet.config.json'), JSON.stringify({ port: 0 }));
      const maintEnv: NodeJS.ProcessEnv = { ...process.env, FLEET_DATA_DIR: maintDir };
      delete maintEnv.FLEET_SERVER_URL;
      delete maintEnv.FLEET_SERVER_INSTANCE;
      delete maintEnv.FLEET_TOKEN_FILE;

      const healthyRes = await runRustFleetDb(fleetCliBin, ['db', 'check', '--json'], maintEnv, maintDir);
      assert.equal(healthyRes.code, 0, `Expected healthy fleet db check exit 0, got ${healthyRes.code}: ${healthyRes.stderr}`);
      const dbCheckHealthy = healthyRes.json as { ok: boolean; errors: string[] };

      corruptRunsIndexDropEntries(maintDb);
      const corruptRes = await runRustFleetDb(fleetCliBin, ['db', 'check', '--json'], maintEnv, maintDir);
      assert.equal(corruptRes.code, 1, `Expected corrupt fleet db check exit 1, got ${corruptRes.code}: ${corruptRes.stderr}`);
      const dbCheckCorrupt = corruptRes.json as { ok: boolean; errors: string[] };

      const repairRes = await runRustFleetDb(fleetCliBin, ['db', 'repair', '--yes', '--json'], maintEnv, maintDir);
      assert.equal(repairRes.code, 0, `Expected fleet db repair exit 0, got ${repairRes.code}: ${repairRes.stderr}`);
      const dbRepair = repairRes.json;

      const afterRes = await runRustFleetDb(fleetCliBin, ['db', 'check', '--json'], maintEnv, maintDir);
      assert.equal(afterRes.code, 0, `Expected post-repair fleet db check exit 0, got ${afterRes.code}: ${afterRes.stderr}`);
      const dbCheckAfterRepair = afterRes.json;

      dbMaintenanceSection = {
        dbCheckHealthy,
        dbCheckCorrupt: { ok: dbCheckCorrupt.ok, hasRunsIndexError: dbCheckCorrupt.errors.join('\n').includes('idx_runs_taskId') },
        dbRepair,
        dbCheckAfterRepair,
      };
    }

    const effectiveAgyArgs = backend === 'rust' ? await readAgySeenArgs(rustFixtures!.agyArgsLog) : agySeenArgs;
    if (backend === 'rust' && rustState.stop) {
      assert.equal(await rustState.stop(token), 0);
      rustState.stop = null;
    }

    const contract = normalize({
      formatVersion: 2,
      commandPermissions: {
        agyAsk,
        agyCheckOnly,
        agyAuto,
        badPolicy,
        badAllowed,
        acceptedRun: {
          taskId: (acceptedCheckOnly.body as Task).id,
          commandPolicy: (acceptedDetail.body as { run: Run | null }).run?.commandPolicy,
          allowedCommands: (acceptedDetail.body as { run: Run | null }).run?.allowedCommands,
        },
        agySeenArgs: effectiveAgyArgs,
      },
      lifecycleAndTakeover: {
        takeTaskId: hangTakeId,
        stoppedStatus: stopped.status,
        afterStopTaskStatus: (afterStop.body as { task: Task }).task.status,
        afterStopRunStatus: (afterStop.body as { run: Run | null }).run?.status,
        tookStatus: took.status,
        ptyReadySeen: ptyReadyOut.includes('PTY-READY'),
        ptyEchoSeen: ptyEchoOut.includes('ECHO:ping-pty'),
        doneStatus: doneRes.status,
        afterDoneTaskStatus: (afterDone.body as { task: Task }).task.status,
        afterDoneRunStatus: (afterDone.body as { run: Run | null }).run?.status,
        discardStatus: discardRes.status,
        afterDiscardTaskStatus: (afterDiscard.body as { task: Task }).task.status,
        deniedPtyClose,
      },
      recovery: {
        recoveredOrphanTaskStatus: (recoveredOrphan.body as { task: Task }).task.status,
        recoveredOrphanRunCount: (recoveredOrphanRuns.body as Run[]).length,
        recoveredOrphanLatestRunStatus: (recoveredOrphanRuns.body as Run[])[0]?.status,
        preservedCrashLogPresent: JSON.stringify(orphanEvents.body).includes('preserved crash log line'),
        queuedAfterRecoverStatus: recoveredQueued.status,
      },
      evalReviewBenchPrices: {
        putPrices,
        badPrice,
        getPrices,
        badReview,
        reviewCreate,
        reviewUpsert,
        taskReviews,
        allReviews,
        reviewDeleted,
        benchInvalidImport,
        benchImport,
        benchList,
        evalSummary,
        evalDetail,
        usageReport,
      },
      agentsModelsSettings: {
        agents: agentsRes,
        codexModels,
        codexPatch,
        badModelPatch,
        qoderReasoning,
        desktopSettingsContract,
      },
      terminalSessions: {
        created: termCreate,
        dashboardTerminalCount: (dashboardSnap.body as { terminalSessions: unknown[] }).terminalSessions.length,
        replayedReadyAndEcho: replayedText.includes('PTY-READY') && replayedText.includes('ECHO:hello-session'),
        termDeleteStatus: termDelete.status,
        termDeleteMissingStatus: termDeleteMissing.status,
      },
      ...(dbMaintenanceSection ? { dbMaintenance: dbMaintenanceSection } : {}),
    });

    assert(!JSON.stringify(contract).includes(token), 'Never persist local credentials');
    return { contract, directory };
  } finally {
    for (const s of sockets) s.terminate();
    if (rustState.stop) await rustState.stop(token);
    nodePtyManager?.killAll();
    if (nodeService) await nodeService.close();
    if (nodeApp) {
      nodeApp.server.closeAllConnections?.();
      await nodeApp.close();
    }
    nodeStore?.close();
    if (previousDirectory === undefined) delete process.env.FLEET_DATA_DIR;
    else process.env.FLEET_DATA_DIR = previousDirectory;
    if (previousCodexHome === undefined) delete process.env.CODEX_HOME;
    else process.env.CODEX_HOME = previousCodexHome;
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  const writeRef = process.argv.includes('--write-reference') || process.argv.includes('--update-reference');
  const backendArg = process.argv.find((arg) => arg.startsWith('--backend='))?.slice('--backend='.length);
  const targets: ContractBackend[] = writeRef
    ? ['node']
    : backendArg === 'node' || backendArg === 'rust'
      ? [backendArg]
      : ['node', 'rust'];
  const reference = writeRef ? null : JSON.parse(await readFile(contractV2File, 'utf8'));
  const outputs: string[] = [];
  for (const target of targets) {
    const { contract, directory } = await captureContractV2(target);
    const output = path.join(directory, 'contract-v2.json');
    await writeFile(output, JSON.stringify(contract, null, 2) + '\n');
    if (writeRef) {
      if (!process.argv.includes('--update-reference')) {
        assert(!existsSync(contractV2File), 'Reference already exists; pass --update-reference after review instead of overwriting blindly');
      }
      await mkdir(path.dirname(contractV2File), { recursive: true });
      await writeFile(contractV2File, JSON.stringify(contract, null, 2) + '\n');
    } else if (target === 'node') {
      assert.deepEqual(contract, reference, 'Node contract v2 drifted from the reviewed renewal baseline');
    } else {
      assert.deepEqual(contract, reference, 'Rust contract v2 drifted from the reviewed renewal baseline');
    }
    outputs.push(`${target}:${path.relative(root, output)}`);
  }
  console.log(`RENEW CONTRACT V2 OK (${targets.join(',')}): lifecycle, recovery, AGY policy, eval/review, models, terminal WS, DB maintenance; capture ${outputs.join(', ')}`);
}
