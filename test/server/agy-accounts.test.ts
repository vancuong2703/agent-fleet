import { existsSync } from 'node:fs';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import type { AgyAccountInfo, AgyAccountsRegistryFile } from '../../shared/agy-accounts.js';
import type { FleetStatusResponse } from '../../shared/status.js';
import type { AgentId } from '../../shared/types.js';
import type { Run, Task, TaskResult } from '../../shared/types.js';
import { getAdapter } from '../../server/adapters/index.js';
import { buildServer } from '../../server/api.js';
import { Bus } from '../../server/bus.js';
import type { FleetConfig } from '../../server/config.js';
import { registerDashboardRoutes } from '../../server/dashboard.js';
import { files } from '../../server/paths.js';
import { TaskService } from '../../server/service.js';
import { Store } from '../../server/store.js';
import { updateSecondaryAgyQuotaWindows } from '../../server/agy-accounts.js';
import { makeTempRepo } from '../helpers/repo.js';

const TOKEN = 'test-token-agy-accounts';

let dataDirPath: string;
let accountsDirPath: string;
let repoPath: string;
let store: Store | null = null;
let service: TaskService | null = null;
let app: ReturnType<typeof buildServer> | null = null;

function writeConfig(agyBin: string | null, extra: Partial<FleetConfig> = {}): Promise<void> {
  const cfg: FleetConfig = {
    port: 0,
    maxParallelTotal: extra.maxParallelTotal ?? 4,
    timeouts: { totalMin: 10, idleMin: 5, networkMin: 2 },
    agents: {
      codex: { bin: null, maxParallel: 1, extraArgs: [] },
      qodercli: { bin: null, maxParallel: 1, extraArgs: [] },
      agy: { bin: agyBin, maxParallel: extra.agents?.agy?.maxParallel ?? 1, extraArgs: [] },
      opencode: { bin: null, maxParallel: 1, extraArgs: [] },
      dsh: { bin: null, maxParallel: 1, extraArgs: [] },
    },
    capacity: extra.capacity ?? { minLaunchGapMs: 0 },
  };
  return writeFile(path.join(dataDirPath, 'fleet.config.json'), JSON.stringify(cfg), 'utf8');
}

async function createFakeAgyShim(name: string, markerFile: string, options: { sleepMs?: number; sessionId?: string } = {}): Promise<string> {
  const scriptPath = path.join(dataDirPath, `${name}.mjs`);
  const script = `
import { appendFileSync } from 'node:fs';
const args = process.argv.slice(2);
if (args.includes('--version')) {
  console.log('1.2.3');
  process.exit(0);
}
if (args[0] === 'models') {
  console.log('gemini-2.5-pro\\tGemini 2.5 Pro');
  process.exit(0);
}
if (args.includes('/usage')) {
  console.log(JSON.stringify({
    status: 'SUCCESS',
    command: {
      name: 'usage',
      data: {
        groups: [
          {
            name: 'Gemini Models',
            buckets: [
              { window: '5h', remaining_fraction: 0.92 },
              { window: 'weekly', remaining_fraction: 0.85 },
            ],
          },
        ],
      },
    },
  }));
  process.exit(0);
}
if (args.includes('/credits')) {
  console.log(JSON.stringify({
    status: 'SUCCESS',
    command: {
      name: 'credits',
      data: { remaining_credits: 500 },
    },
  }));
  process.exit(0);
}
appendFileSync(${JSON.stringify(markerFile)}, ${JSON.stringify(name)} + '\\n', 'utf8');
${options.sleepMs ? `await new Promise((r) => setTimeout(r, ${options.sleepMs}));` : ''}
${options.sessionId ? `console.log(JSON.stringify({ event: 'init', conversation_id: ${JSON.stringify(options.sessionId)} }));` : ''}
console.log(JSON.stringify({ event: 'result', result: { status: 'SUCCESS', response: 'ok from ' + ${JSON.stringify(name)} } }));
`;
  await writeFile(scriptPath, script, 'utf8');
  return scriptPath;
}

async function writeRegistry(accounts: AgyAccountsRegistryFile['accounts']): Promise<void> {
  const payload: AgyAccountsRegistryFile = {
    version: 1,
    updatedAt: Date.now(),
    accounts,
  };
  await writeFile(path.join(accountsDirPath, 'accounts.json'), JSON.stringify(payload), 'utf8');
}

function testAdapters(id: AgentId) {
  const base = getAdapter(id);
  if (id !== 'agy') return base;
  return {
    ...base,
    detect: async (cfg: { bin: string | null }) => (
      cfg.bin && existsSync(cfg.bin) ? { ok: true, version: '1.2.3' } : { ok: false, reason: 'AGY missing' }
    ),
    headless: (input: Parameters<typeof base.headless>[0]) => {
      const spec = base.headless(input);
      return { ...spec, cmd: process.execPath, args: [input.bin, ...spec.args] };
    },
  };
}

async function setupApp(configOverrides: Partial<FleetConfig> = {}, primaryBin: string | null = null) {
  await writeConfig(primaryBin, configOverrides);
  const cfg = JSON.parse(await readFile(path.join(dataDirPath, 'fleet.config.json'), 'utf8')) as FleetConfig;
  store = new Store(files.db());
  const bus = new Bus();
  service = new TaskService({ store, bus, config: cfg, adapters: testAdapters });
  app = buildServer({ service, store, bus, token: TOKEN });
  await app.ready();
  return { cfg, bus };
}

async function req<T>(method: 'GET' | 'POST', url: string, body?: unknown): Promise<{ status: number; body: T }> {
  const response = await app!.inject({
    method,
    url,
    headers: {
      'x-fleet-token': TOKEN,
      ...(body !== undefined ? { 'content-type': 'application/json' } : {}),
    },
    ...(body !== undefined ? { payload: JSON.stringify(body) } : {}),
  });
  return { status: response.statusCode, body: response.json() as T };
}

beforeEach(async () => {
  dataDirPath = await mkdtemp(path.join(os.tmpdir(), 'fleet-agy-data-'));
  accountsDirPath = await mkdtemp(path.join(os.tmpdir(), 'fleet-agy-reg-'));
  repoPath = await makeTempRepo();
  vi.stubEnv('FLEET_DATA_DIR', dataDirPath);
  vi.stubEnv('FLEET_AGY_ACCOUNTS_DIR', accountsDirPath);
}, 15_000);

afterEach(async () => {
  await service?.close();
  await app?.close();
  store?.close();
  service = null;
  app = null;
  store = null;
  vi.unstubAllEnvs();
  for (const [dir, prefix] of [
    [dataDirPath, 'fleet-agy-data-'],
    [accountsDirPath, 'fleet-agy-reg-'],
    [path.dirname(repoPath), 'agent-fleet repo-'],
  ]) {
    const resolved = path.resolve(dir);
    if (path.dirname(resolved) !== path.resolve(os.tmpdir()) || !path.basename(resolved).startsWith(prefix)) {
      throw new Error(`Unexpected cleanup path: ${resolved}`);
    }
  }
  await rm(dataDirPath, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
  await rm(accountsDirPath, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
  await rm(path.dirname(repoPath), { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
}, 15_000);

describe('AGY multi-account backend', { timeout: 25_000 }, () => {
  test('hermetic discovery detects agy2 on disk in /api/agy-accounts, /api/status, and runStartupCheck', async () => {
    const marker = path.join(dataDirPath, 'marker.txt');
    const primaryBin = await createFakeAgyShim('agy1', marker);
    const secondaryBin = await createFakeAgyShim('agy2', marker);
    const { cfg, bus } = await setupApp({}, primaryBin);

    const beforeStatus = await req<FleetStatusResponse>('GET', '/api/status');
    expect(beforeStatus.status).toBe(200);
    expect(Object.hasOwn(beforeStatus.body, 'agyAccounts')).toBe(false);

    await writeRegistry([
      {
        id: 'agy2',
        label: 'Account Two',
        windowsUser: 'agy2_synthetic',
        binPath: secondaryBin,
        targetAgyBin: primaryBin,
        userCreated: true,
        agyInstalled: true,
        enabled: true,
        createdAt: Date.now(),
      },
    ]);

    const accountsRes = await req<AgyAccountInfo[]>('GET', '/api/agy-accounts');
    expect(accountsRes.status).toBe(200);
    expect(accountsRes.body.map((a) => ({ id: a.id, isPrimary: a.isPrimary, installed: a.installed }))).toEqual([
      { id: 'agy', isPrimary: true, installed: true },
      { id: 'agy2', isPrimary: false, installed: true },
    ]);

    const statusRes = await req<FleetStatusResponse>('GET', '/api/status');
    expect(statusRes.status).toBe(200);
    expect(statusRes.body.agyAccounts?.map((a) => a.id)).toEqual(['agy', 'agy2']);

    // Verify runStartupCheck checks secondary accounts as well without touching real AppData.
    const fastifyMod = await import('fastify');
    const mini = fastifyMod.default();
    const controller = registerDashboardRoutes(mini, {
      store: store!,
      dashboard: {
        config: cfg,
        directory: dataDirPath,
        bus,
        probe: async (_agent, bin) => [
          { command: `${path.basename(bin)} --version`, kind: 'version', ok: true, exitCode: 0, stdout: '1.2.3', stderr: '' },
          { command: `${path.basename(bin)} /status`, kind: 'status', ok: true, exitCode: 0, stdout: 'Plan: Pro\nCLAUDE AND GPT MODELS: 80% left\n', stderr: '' },
        ],
      },
    });
    await controller.runStartupCheck();
    await mini.close();

    const afterStartup = await req<AgyAccountInfo[]>('GET', '/api/agy-accounts');
    const agy2 = afterStartup.body.find((a) => a.id === 'agy2');
    expect(agy2?.lastCheck?.status).toBe('ready');
    expect(agy2?.lastCheck?.version).toBe('1.2.3');

    // Updating secondary quota windows does not overwrite primary.
    updateSecondaryAgyQuotaWindows('agy2', [{ group: 'CLAUDE AND GPT MODELS', window: '5h', remainingPct: 42, unit: 'percent', resetAt: null }], Date.now() + 1000);
    const afterQuota = await req<AgyAccountInfo[]>('GET', '/api/agy-accounts');
    expect(afterQuota.body.find((a) => a.id === 'agy2')?.lastCheck?.quota.remaining).toBe(42);
    expect(afterQuota.body.find((a) => a.id === 'agy')?.lastCheck).toBeNull();
  });

  test('explicit POST /api/tasks runs agy2 binary when account is agy2, and omits account when default agy', async () => {
    const marker = path.join(dataDirPath, 'exec-marker.txt');
    const primaryBin = await createFakeAgyShim('agy1', marker, { sessionId: 'sess-primary' });
    const secondaryBin = await createFakeAgyShim('agy2', marker, { sessionId: 'sess-secondary' });
    await setupApp({}, primaryBin);

    await writeRegistry([
      {
        id: 'agy2',
        label: 'Account Two',
        windowsUser: 'agy2_synthetic',
        binPath: secondaryBin,
        targetAgyBin: primaryBin,
        userCreated: true,
        agyInstalled: true,
        enabled: true,
        createdAt: Date.now(),
      },
    ]);

    const planRes = await req<{ id: string }>('POST', '/api/plans', { name: 'Multi', repoPath, baseBranch: 'main' });
    expect(planRes.status).toBe(200);
    const planId = planRes.body.id;

    const t2Res = await req<Task>('POST', '/api/tasks', {
      planId,
      agent: 'agy',
      account: 'agy2',
      title: 'Run on agy2',
      brief: 'hi agy2',
    });
    expect(t2Res.status).toBe(200);
    expect(t2Res.body.account).toBe('agy2');

    const t1Res = await req<Task>('POST', '/api/tasks', {
      planId,
      agent: 'agy',
      title: 'Run on primary',
      brief: 'hi agy1',
    });
    expect(t1Res.status).toBe(200);
    expect(Object.hasOwn(t1Res.body, 'account')).toBe(false);

    const waitRes = await req<TaskResult[]>('POST', '/api/wait', {
      ids: [t2Res.body.id, t1Res.body.id],
      timeoutMs: 15_000,
    });
    expect(waitRes.status).toBe(200);
    expect(waitRes.body.map((r) => r.task.status)).toEqual(['review', 'review']);

    const executed = (await readFile(marker, 'utf8')).trim().split(/\r?\n/);
    expect(executed).toEqual(expect.arrayContaining(['agy2', 'agy1']));
    expect(existsSync(path.join(dataDirPath, 'fleet.db'))).toBe(true);
  });

  test('rejects account on non-AGY agent (400), unknown account (400), and uninstalled account (409)', async () => {
    const marker = path.join(dataDirPath, 'reject-marker.txt');
    const primaryBin = await createFakeAgyShim('agy1', marker);
    await setupApp({}, primaryBin);

    await writeRegistry([
      {
        id: 'agy2',
        label: 'Uninstalled',
        windowsUser: 'agy2_synthetic',
        binPath: path.join(dataDirPath, 'missing-agy2.cmd'),
        targetAgyBin: primaryBin,
        userCreated: true,
        agyInstalled: false,
        enabled: true,
        createdAt: Date.now(),
      },
    ]);

    const planRes = await req<{ id: string }>('POST', '/api/plans', { name: 'Reject', repoPath, baseBranch: 'main' });
    const planId = planRes.body.id;

    const nonAgy = await req<{ error: string }>('POST', '/api/tasks', {
      planId,
      agent: 'fake',
      account: 'agy2',
      title: 'Bad non-agy',
      brief: 'hi',
    });
    expect(nonAgy.status).toBe(400);

    const unknown = await req<{ error: string }>('POST', '/api/tasks', {
      planId,
      agent: 'agy',
      account: 'agy9',
      title: 'Bad unknown',
      brief: 'hi',
    });
    expect(unknown.status).toBe(400);

    const uninstalled = await req<{ error: string }>('POST', '/api/tasks', {
      planId,
      agent: 'agy',
      account: 'agy2',
      title: 'Uninstalled',
      brief: 'hi',
    });
    expect(uninstalled.status).toBe(409);
  });

  test('parallel scheduling runs agy and agy2 concurrently when maxParallel=1 and maxParallelTotal>=2', async () => {
    const marker = path.join(dataDirPath, 'parallel-marker.txt');
    const primaryBin = await createFakeAgyShim('agy1', marker, { sleepMs: 400 });
    const secondaryBin = await createFakeAgyShim('agy2', marker, { sleepMs: 400 });
    await setupApp({ maxParallelTotal: 2, agents: { codex: { bin: null, maxParallel: 1, extraArgs: [] }, qodercli: { bin: null, maxParallel: 1, extraArgs: [] }, agy: { bin: primaryBin, maxParallel: 1, extraArgs: [] }, opencode: { bin: null, maxParallel: 1, extraArgs: [] }, dsh: { bin: null, maxParallel: 1, extraArgs: [] } } }, primaryBin);

    await writeRegistry([
      {
        id: 'agy2',
        label: 'Account Two',
        windowsUser: 'agy2_synthetic',
        binPath: secondaryBin,
        targetAgyBin: primaryBin,
        userCreated: true,
        agyInstalled: true,
        enabled: true,
        createdAt: Date.now(),
      },
    ]);

    const planRes = await req<{ id: string }>('POST', '/api/plans', { name: 'Parallel', repoPath, baseBranch: 'main' });
    const planId = planRes.body.id;

    const t1 = await req<Task>('POST', '/api/tasks', { planId, agent: 'agy', title: 'P1', brief: 'b1' });
    const t2 = await req<Task>('POST', '/api/tasks', { planId, agent: 'agy', account: 'agy2', title: 'P2', brief: 'b2' });
    expect(t1.status).toBe(200);
    expect(t2.status).toBe(200);

    // Poll briefly to observe both running simultaneously.
    let sawBothRunning = false;
    const deadline = Date.now() + 5_000;
    while (Date.now() < deadline) {
      const runs = (await req<Run[]>('GET', '/api/runs')).body;
      const running = runs.filter((r) => r.status === 'running');
      if (running.length === 2) {
        sawBothRunning = true;
        break;
      }
      if (runs.every((r) => r.status === 'done' || r.status === 'failed')) break;
      await delay(40);
    }
    expect(sawBothRunning).toBe(true);

    const waitRes = await req<TaskResult[]>('POST', '/api/wait', { ids: [t1.body.id, t2.body.id], timeoutMs: 15_000 });
    expect(waitRes.body.map((r) => r.task.status)).toEqual(['review', 'review']);
  });

  test('retry switching agy2 -> agy clears sessionId and removes account from task, while same-account retry preserves sessionId', async () => {
    const marker = path.join(dataDirPath, 'retry-marker.txt');
    const primaryBin = await createFakeAgyShim('agy1', marker, { sessionId: 'sess-agy1' });
    const secondaryBin = await createFakeAgyShim('agy2', marker, { sessionId: 'sess-agy2' });
    await setupApp({}, primaryBin);

    await writeRegistry([
      {
        id: 'agy2',
        label: 'Account Two',
        windowsUser: 'agy2_synthetic',
        binPath: secondaryBin,
        targetAgyBin: primaryBin,
        userCreated: true,
        agyInstalled: true,
        enabled: true,
        createdAt: Date.now(),
      },
    ]);

    const planRes = await req<{ id: string }>('POST', '/api/plans', { name: 'Retry', repoPath, baseBranch: 'main' });
    const planId = planRes.body.id;

    const created = await req<Task>('POST', '/api/tasks', {
      planId,
      agent: 'agy',
      account: 'agy2',
      title: 'Switch account',
      brief: 'first attempt',
    });
    expect(created.status).toBe(200);
    await req<TaskResult[]>('POST', '/api/wait', { ids: [created.body.id], timeoutMs: 15_000 });

    // Retry without account inherits agy2 and keeps sessionId.
    const sameRetry = await req<Run>('POST', `/api/tasks/${created.body.id}/retry`, { note: 'keep agy2' });
    expect(sameRetry.status).toBe(200);
    expect(sameRetry.body.account).toBe('agy2');
    expect(sameRetry.body.sessionId).toBe('sess-agy2');
    await req<TaskResult[]>('POST', '/api/wait', { ids: [created.body.id], timeoutMs: 15_000 });

    // Retry switching to primary 'agy' clears sessionId and removes task.account.
    const switchRetry = await req<Run>('POST', `/api/tasks/${created.body.id}/retry`, {
      agent: 'agy',
      account: 'agy',
      note: 'switch to primary',
    });
    expect(switchRetry.status).toBe(200);
    expect(Object.hasOwn(switchRetry.body, 'account')).toBe(false);
    expect(switchRetry.body.sessionId).toBeNull();
    await req<TaskResult[]>('POST', '/api/wait', { ids: [created.body.id], timeoutMs: 15_000 });

    const finalTask = await req<TaskResult>('GET', `/api/tasks/${created.body.id}`);
    expect(Object.hasOwn(finalTask.body.task, 'account')).toBe(false);
  });

  test('POST /api/agy-accounts/check checks single account and rejects invalid accounts', async () => {
    const marker = path.join(dataDirPath, 'check-marker.txt');
    const primaryBin = await createFakeAgyShim('agy1', marker);
    const secondaryBin = await createFakeAgyShim('agy2', marker);
    await setupApp({}, primaryBin);

    await writeRegistry([
      {
        id: 'agy2',
        label: 'Account Two',
        windowsUser: 'agy2_synthetic',
        binPath: secondaryBin,
        targetAgyBin: primaryBin,
        userCreated: true,
        agyInstalled: true,
        enabled: true,
        createdAt: Date.now(),
      },
    ]);

    const badCheck = await req<{ error: string }>('POST', '/api/agy-accounts/check', { account: 'agy9' });
    expect(badCheck.status).toBe(400);

    const checkSingle = await req<AgyAccountInfo[]>('POST', '/api/agy-accounts/check', { account: 'agy2' });
    expect(checkSingle.status).toBe(200);
    const singleAgy2 = checkSingle.body.find((a) => a.id === 'agy2');
    expect(singleAgy2?.lastCheck?.status).toBe('ready');
    expect(singleAgy2?.lastCheck?.version).toBe('1.2.3');
    expect(singleAgy2?.lastCheck?.quota?.remaining).toBe(85);
    expect(singleAgy2?.lastCheck?.credits?.remaining).toBe(500);

    const checkAll = await req<AgyAccountInfo[]>('POST', '/api/agy-accounts/check', {});
    expect(checkAll.status).toBe(200);
    expect(checkAll.body.find((a) => a.id === 'agy2')?.lastCheck).not.toBeNull();
    expect(existsSync(path.join(dataDirPath, 'agy-account-checks.json'))).toBe(true);
  });

  test('POST /api/agy-accounts/check kills stalling unauthenticated probes early and returns needs-login', async () => {
    const marker = path.join(dataDirPath, 'unauth-marker.txt');
    const primaryBin = await createFakeAgyShim('agy1', marker);
    const unauthBin = path.join(dataDirPath, 'agy2-unauth.mjs');
    await writeFile(unauthBin, `
const args = process.argv.slice(2);
if (args.includes('--version')) { console.log('1.5.14'); process.exit(0); }
if (args[0] === 'models') { console.log('gemini-2.5-pro\\tGemini 2.5 Pro'); process.exit(0); }
process.stderr.write('Authentication required. Please visit the URL to log in:\\nWaiting for authentication (timeout 60s)...\\n');
setTimeout(() => {}, 15000);
`, 'utf8');
    await setupApp({}, primaryBin);
    await writeRegistry([
      {
        id: 'agy2',
        label: 'Account Two Unauth',
        windowsUser: 'agy2_synthetic',
        binPath: unauthBin,
        targetAgyBin: primaryBin,
        userCreated: true,
        agyInstalled: true,
        enabled: true,
        createdAt: Date.now(),
      },
    ]);

    const started = Date.now();
    const res = await req<AgyAccountInfo[]>('POST', '/api/agy-accounts/check', { account: 'agy2' });
    const elapsedMs = Date.now() - started;
    expect(res.status).toBe(200);
    expect(elapsedMs).toBeLessThan(6000);
    const acc = res.body.find((a) => a.id === 'agy2');
    expect(acc?.lastCheck?.status).toBe('needs-login');
  });
});
