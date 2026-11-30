import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import fastify, { type FastifyInstance } from 'fastify';
import websocket from '@fastify/websocket';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';

import type { DashboardCheck, DashboardSnapshot } from '../../shared/dashboard.js';
import type { FleetAgentModelsStatus, FleetStatusResponse } from '../../shared/status.js';
import { buildServer } from '../../server/api.js';
import { Bus } from '../../server/bus.js';
import type { FleetConfig } from '../../server/config.js';
import { registerDashboardRoutes, type DashboardProbe } from '../../server/dashboard.js';
import { updateModelPref } from '../../server/model-catalog.js';
import { files } from '../../server/paths.js';
import { TaskService } from '../../server/service.js';
import { Store } from '../../server/store.js';

const token = '0123456789abcdef0123456789abcdef';
const headers = { 'x-fleet-token': token };

let root: string;
let store: Store;
let bus: Bus;
let service: TaskService;
let app: FastifyInstance | null;
let extraApps: FastifyInstance[];

function baseConfig(patch: Partial<FleetConfig> = {}): FleetConfig {
  const agent = { bin: null, maxParallel: 2, extraArgs: [] as string[] };
  return {
    port: 4500,
    agents: {
      codex: { ...agent },
      qodercli: { ...agent },
      agy: { ...agent },
      opencode: { ...agent },
      dsh: { ...agent },
    },
    maxParallelTotal: 4,
    timeouts: { totalMin: 1, idleMin: 1 },
    ...patch,
  };
}

function cachedCheck(overrides: Partial<DashboardCheck> = {}): DashboardCheck {
  return {
    checkedAt: Date.now(),
    status: 'ready',
    version: '1.0.0',
    account: { state: 'authenticated', label: 'user', source: 'cli', reason: null },
    quota: { remaining: 80, unit: 'percent', resetAt: null, source: 'cli', reason: null },
    credits: { remaining: null, unit: null, resetAt: null, source: 'cli', reason: null },
    probes: [],
    ...overrides,
  };
}

beforeEach(async () => {
  root = await mkdtemp(path.join(os.tmpdir(), 'fleet-status-startup-'));
  vi.stubEnv('FLEET_DATA_DIR', root);
  vi.stubEnv('CODEX_HOME', root);
  vi.stubEnv('DSH_HOME', root);
  await writeFile(files.config(), JSON.stringify(baseConfig()), 'utf8');
  store = new Store(files.db());
  bus = new Bus();
  service = new TaskService({ store, bus, config: baseConfig() });
  app = buildServer({ service, store, bus, token });
  extraApps = [];
});

afterEach(async () => {
  await service.close();
  if (app) await app.close();
  for (const extra of extraApps.splice(0)) await extra.close();
  store.close();
  await rm(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
  vi.unstubAllEnvs();
});

describe('/api/settings', () => {
  test('reads default checkOnStartup=true, persists PATCH changes, and rejects invalid payloads', async () => {
    const initial = await app!.inject({ method: 'GET', url: '/api/settings', headers });
    expect(initial.statusCode).toBe(200);
    expect(initial.json()).toEqual({ checkOnStartup: true });

    const invalid = await app!.inject({
      method: 'PATCH',
      url: '/api/settings',
      headers,
      payload: { checkOnStartup: 'false' },
    });
    expect(invalid.statusCode).toBe(400);

    const updated = await app!.inject({
      method: 'PATCH',
      url: '/api/settings',
      headers,
      payload: { checkOnStartup: false },
    });
    expect(updated.statusCode).toBe(200);
    expect(updated.json()).toEqual({ checkOnStartup: false });

    const saved = JSON.parse(await readFile(files.config(), 'utf8')) as { settings?: { checkOnStartup?: boolean }; port?: number };
    expect(saved.port).toBe(4500);
    expect(saved.settings).toEqual({ checkOnStartup: false });

    const reloaded = await app!.inject({ method: 'GET', url: '/api/settings', headers });
    expect(reloaded.json()).toEqual({ checkOnStartup: false });
  });
});

describe('runStartupCheck', () => {
  test('probes installed agents once in parallel, skips bin=null, and emits dashboardUpdated', async () => {
    const preSaved = {
      version: 1,
      checks: {
        qodercli: cachedCheck({ version: 'qoder-cached', quota: { remaining: 50, unit: 'credits', resetAt: null, source: 'cache', reason: null } }),
      },
    };
    await writeFile(path.join(root, 'dashboard-checks.json'), JSON.stringify(preSaved), 'utf8');

    const cfg = baseConfig();
    cfg.agents.codex.bin = process.execPath;
    cfg.agents.agy.bin = process.execPath;

    const probe: DashboardProbe = vi.fn(async (agent) => [
      { command: `${agent} --version`, kind: 'version' as const, ok: true, exitCode: 0, stdout: `${agent} 1.2.3`, stderr: '' },
    ]);
    const refreshModels = vi.fn(async () => ({ ids: [], verified: true, fetchedAt: 1 }));
    const events: string[] = [];
    const localBus = new Bus();
    localBus.on((msg) => {
      if (msg.type === 'dashboardUpdated') events.push(msg.agent ?? '*');
    });

    const dashApp = fastify();
    await dashApp.register(websocket);
    let controller!: ReturnType<typeof registerDashboardRoutes>;
    await dashApp.register(async (routes) => {
      controller = registerDashboardRoutes(routes, {
        store,
        dashboard: { config: cfg, directory: root, probe, bus: localBus, refreshModels },
      });
    });
    await dashApp.ready();
    extraApps.push(dashApp);

    const first = await controller.runStartupCheck();
    const second = await controller.runStartupCheck();

    expect(first.state).toBe('done');
    expect(first.checkedAgents.sort()).toEqual(['agy', 'codex']);
    expect(first.refreshedModels.sort()).toEqual(['agy', 'codex']);
    expect(second).toEqual(first);
    expect(probe).toHaveBeenCalledTimes(2);
    expect(refreshModels).toHaveBeenCalledTimes(2);
    expect(events).toContain('*');
    expect(events).toContain('codex');
    expect(events).toContain('agy');

    const snap = (await dashApp.inject({ method: 'GET', url: '/api/dashboard' })).json() as DashboardSnapshot;
    expect(snap.startupCheck?.state).toBe('done');
    expect(snap.tools.find((t) => t.agent === 'qodercli')?.lastCheck?.version).toBe('qoder-cached');
  });
});

describe('/api/status and /api/models', () => {
  test('returns provisional %->token conversion from the very first sample, manual override, session tokens, and recommendations', async () => {
    const cfg = baseConfig();
    cfg.agents.codex.bin = process.execPath;
    cfg.agents.agy.bin = process.execPath;
    await writeFile(files.config(), JSON.stringify(cfg), 'utf8');

    const now = Date.now();
    await writeFile(
      path.join(root, 'dashboard-checks.json'),
      JSON.stringify({
        version: 1,
        checks: {
          codex: cachedCheck({
            plan: { name: 'ChatGPT Plus', tier: 'plus', source: 'codex app-server' },
            currentModel: { id: 'gpt-5.3-codex', label: 'gpt-5.3-codex', effort: 'high' },
            quotaWindows: [
              { group: 'Codex', window: '5h', remainingPct: 70, unit: 'percent', resetAt: null },
              { group: 'Codex', window: 'week', remainingPct: 15, unit: 'percent', resetAt: null },
            ],
          }),
          agy: cachedCheck({
            plan: { name: 'Google AI Pro', tier: 'pro', source: 'agy' },
            currentModel: { id: 'gemini-4-neon-medium', label: 'Gemini 4 Neon (Medium)' },
            quotaWindows: [
              { group: 'GEMINI MODELS', window: '5h', remainingPct: 0, unit: 'percent', resetAt: null },
              { group: 'GEMINI MODELS', window: 'week', remainingPct: 80, unit: 'percent', resetAt: null },
            ],
          }),
        },
      }),
      'utf8',
    );

    const plan = store.createPlan({ name: 'Status Plan', repoPath: 'C:\\repo', baseBranch: 'main' });
    const task = store.createTask({
      planId: plan.id,
      title: 'First codex run',
      agent: 'codex',
      branch: 'fleet/t-1',
      worktreePath: 'C:\\wt\\1',
      checkCmd: null,
    });
    const run = store.createRun({
      taskId: task.id,
      agent: 'codex',
      model: 'gpt-5.3-codex',
      brief: 'hi',
      note: null,
      commandPolicy: 'ask',
      allowedCommands: [],
    });
    store.updateRun(run.id, { status: 'done', startedAt: now + 100, endedAt: now + 5000, inputTokens: 80_000, outputTokens: 20_000 });
    store.addModelUsage({
      runId: run.id,
      taskId: task.id,
      agent: 'codex',
      model: 'gpt-5.3-codex',
      provider: 'openai',
      day: '2026-11-22',
      inputTokens: 80_000,
      cachedInputTokens: 10_000,
      outputTokens: 20_000,
      reasoningTokens: 5_000,
      tokenSource: 'reported',
      credits: null,
      billable: null,
      creditSource: null,
    });
    // Only 1 sample -> provisional rate should already be active: 100k tokens / 2% = 50k tokens per 1%.
    store.addQuotaSample({
      runId: run.id,
      agent: 'codex',
      model: 'gpt-5.3-codex',
      group: 'Codex',
      window: '5h',
      beforeUsedPct: 28,
      afterUsedPct: 30,
      deltaPct: 2,
      tokens: 100_000,
      beforeAt: now + 100,
      afterAt: now + 5000,
      resetAt: null,
      excluded: false,
      reason: null,
    });
    // Manual override on AGY Gemini model: 4%/1M -> 250_000 tokens/1%.
    updateModelPref('agy', 'gemini-4-neon-medium', { rates: { pctWeek: 4 }, pinned: true });
    updateModelPref('codex', 'gpt-5.3-codex', { pinned: true });
    updateModelPref('codex', 'gpt-hidden-test', { hidden: true });

    await app!.close();
    app = buildServer({ service, store, bus, token });

    const statusRes = await app.inject({ method: 'GET', url: '/api/status', headers });
    expect(statusRes.statusCode).toBe(200);
    const status = statusRes.json() as FleetStatusResponse;

    expect(status.session.totalTokens).toBe(100_000);
    expect(status.session.runCount).toBe(1);
    expect(status.session.tokensPerRun).toBe(100_000);

    const codex = status.agents.find((a) => a.agent === 'codex')!;
    expect(codex.plan?.tier).toBe('plus');
    expect(codex.recommendation).toBe('low'); // 15% week < 20%
    const codex5h = codex.windows.find((w) => w.window === '5h')!;
    expect(codex5h).toMatchObject({
      remainingPct: 70,
      tokensPerPct: 50_000,
      estimatedRemainingTokens: 3_500_000,
      rateSource: 'provisional',
      samples: 1,
    });

    const agy = status.agents.find((a) => a.agent === 'agy')!;
    expect(agy.recommendation).toBe('exhausted'); // 5h === 0%
    const agyWeek = agy.windows.find((w) => w.window === 'week')!;
    expect(agyWeek).toMatchObject({
      remainingPct: 80,
      tokensPerPct: 250_000,
      estimatedRemainingTokens: 20_000_000,
      rateSource: 'manual',
    });

    const filtered = await app.inject({ method: 'GET', url: '/api/status?agent=codex', headers });
    expect((filtered.json() as FleetStatusResponse).agents).toHaveLength(1);

    const modelsVisible = await app.inject({ method: 'GET', url: '/api/models?agent=codex', headers });
    expect(modelsVisible.statusCode).toBe(200);
    const codexModels = (modelsVisible.json() as FleetAgentModelsStatus[])[0]!;
    expect(codexModels.models.some((m) => m.id === 'gpt-hidden-test')).toBe(false);
    const codexRow = codexModels.models.find((m) => m.id === 'gpt-5.3-codex')!;
    expect(codexRow).toMatchObject({
      pinned: true,
      tokensPerPct5h: 50_000,
      rateSource5h: 'provisional',
      estimatedRemaining5h: 3_500_000,
      sessionTokens: 100_000,
    });

    const modelsAll = await app.inject({ method: 'GET', url: '/api/models?agent=codex&all=1', headers });
    const codexAll = (modelsAll.json() as FleetAgentModelsStatus[])[0]!;
    expect(codexAll.models.some((m) => m.id === 'gpt-hidden-test')).toBe(true);
  });
});
