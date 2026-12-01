import { randomUUID, timingSafeEqual } from 'node:crypto';
import { existsSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import fastify, { type FastifyInstance } from 'fastify';
import fastifyStatic from '@fastify/static';
import websocket from '@fastify/websocket';
import type { AgentId, DepsMode, ForgetMissingEntry, GcEntry, ProbeResult, SyncResult, TaskStatus } from '../shared/types.js';
import { getAdapter, getAdapterConfig } from './adapters/index.js';
import type { Bus } from './bus.js';
import { loadConfig, readAppSettings, saveAppSettings } from './config.js';
import { isCorruptionError } from './db-maintenance.js';
import { agyCommandArgs, dshCommandArgs } from './command-permissions.js';
import { DASHBOARD_AGENTS, registerDashboardRoutes } from './dashboard.js';
import { buildFleetModelsStatus, buildFleetStatus } from './status.js';
import { Observability } from './observability.js';
import { ConnectionRegistry } from './connections.js';
import type { PtyManager, PtyResolver } from './pty.js';
import { FleetError, type TaskService } from './service.js';
import { computeStats } from './stats.js';
import type { Store } from './store.js';
import { FileCounts } from './file-counts.js';
import { validateRepository } from './repository-validation.js';
import { leaderGuide } from './leader-guide.js';
import type { DashboardAgent } from '../shared/dashboard.js';
import type { AgentModel, AgentModelList, ModelRates } from '../shared/model-data.js';
import type { AppSettings } from '../shared/settings.js';
import { summarizeTaskUsage } from '../shared/model-data.js';
import { parseNonNegativeDurationMinutes } from '../shared/run-diagnostics.js';
import { configuredModel, applyModelArg } from './adapters/metadata.js';
import { codexDefaultModel, dshDefaultModel, listAgentModels } from './model-list.js';
import { readModelPrefs, updateModelPref } from './model-catalog.js';
import { calibratedRates } from './calibration.js';
import { reasoningOptions, applyReasoningArg } from './reasoning.js';
import { usageDay } from './usage-recorder.js';
import { registerEvalRoutes } from './eval-api.js';
import { registerUsageReportRoutes } from './usage-report-api.js';
import { closeAgyWarmWorkers, isAgyWarmEligible, prewarmAgyWorker } from './agy-warm-worker.js';
import {
  checkSecondaryAgyAccount,
  ensureAgyDirectoriesAcl,
  listAgyAccounts,
  openAgyAccountManagerExecutable,
  readAgyAccountsRegistry,
  resolveAgyAccount,
  updateSecondaryAgyQuotaWindows,
} from './agy-accounts.js';
import { dataDir, files } from './paths.js';

const agentIds = ['codex', 'qodercli', 'agy', 'opencode', 'dsh', 'fake'];
const statuses = ['queued', 'running', 'waiting_capacity', 'review', 'done', 'failed', 'timeout', 'quota', 'interrupted', 'taken_over', 'merged', 'discarded'];
const text = { type: 'string' };
const nonempty = { type: 'string', minLength: 1 };
const agent = { type: 'string', enum: agentIds };
const accountSchema = { anyOf: [{ type: 'string', pattern: '^agy(?:[2-9]\\d*)?$' }, { type: 'null' }] };
const model = { type: 'string', minLength: 1, maxLength: 200, pattern: '^[A-Za-z0-9][A-Za-z0-9._:/#@+-]{0,199}$' };
const reasoningEffort = { anyOf: [{ type: 'string', enum: ['off', 'none', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max', 'ultra'] }, { type: 'null' }] };
const nonnegativeInteger = { type: 'integer', minimum: 0 };
const commandOptionsSchema = {
  commandPolicy: { type: 'string', enum: ['ask', 'check-only', 'auto'] },
  allowedCommands: { type: 'array', maxItems: 64, items: { type: 'string', minLength: 1, maxLength: 2_000, pattern: '^[^\\r\\n\\u0000]+$' } },
  allowedReadDirs: { type: 'array', maxItems: 64, items: { type: 'string', minLength: 1, maxLength: 2_000, pattern: '^[^\\r\\n\\u0000()[\\]]+$' } },
};
const objectSchema = (properties: Record<string, object>, required: string[] = []) => ({
  type: 'object', properties, required, additionalProperties: false,
});
// Check the original JSON before AJV can coerce a number into a model string.
async function validateModelBody(request: { body: unknown }): Promise<void> {
  const body = request.body as Record<string, unknown> | null;
  if (body && Object.hasOwn(body, 'model') && typeof body.model !== 'string') throw new FleetError('bad_request', 'Invalid model id');
}
async function validateModelPrefBody(request: { body: unknown }): Promise<void> {
  if (!request.body || typeof request.body !== 'object') return; // The schema reports the body shape.
  const body = request.body as Record<string, unknown>;
  for (const flag of ['pinned', 'hidden']) {
    if (Object.hasOwn(body, flag) && typeof body[flag] !== 'boolean') throw new FleetError('bad_request', 'Invalid model preference');
  }
  for (const key of ['rate', 'rates']) {
    const rates = body[key];
    if (rates === undefined || rates === null) continue;
    if (typeof rates !== 'object' || Array.isArray(rates) || Object.values(rates).some(value => typeof value !== 'number' || !Number.isFinite(value) || value < 0)) {
      throw new FleetError('bad_request', 'Invalid model rate');
    }
  }
}
async function validateSettingsBody(request: { body: unknown }): Promise<void> {
  if (!request.body || typeof request.body !== 'object' || Array.isArray(request.body)) return;
  const body = request.body as Record<string, unknown>;
  if (Object.hasOwn(body, 'checkOnStartup') && typeof body.checkOnStartup !== 'boolean') {
    throw new FleetError('bad_request', 'Invalid checkOnStartup setting');
  }
}
async function validateSyncOrGcBody(request: { body: unknown }): Promise<void> {
  if (request.body === undefined || request.body === null) {
    request.body = {};
    return;
  }
  if (typeof request.body === 'object' && !Array.isArray(request.body)) {
    const body = request.body as Record<string, unknown>;
    if (Object.hasOwn(body, 'apply') && typeof body.apply !== 'boolean') {
      throw new FleetError('bad_request', 'Invalid apply flag');
    }
  }
}
type IdParams = { Params: { id: string } };

/**
 * Resolves the command a task's terminal runs: the adapter's interactive form
 * for the task's agent, or a plain `cmd.exe` when the agent has no binary (or
 * is the test `fake` agent). `main.ts` feeds this into a `PtyManager`.
 */
export function createPtyResolver(store: Store): PtyResolver {
  return (taskId) => {
    const task = store.getTask(taskId);
    if (!task) throw new FleetError('not_found', `Task not found: ${taskId}`);
    const run = store.latestRun(taskId) ?? null;
    const config = loadConfig();
    const cfg = getAdapterConfig(task.agent, config);
    let bin = cfg.bin;
    if (task.agent === 'agy') {
      const resolved = resolveAgyAccount(run?.account ?? task.account, config);
      bin = resolved.bin;
      void ensureAgyDirectoriesAcl(resolved.windowsUser, [task.worktreePath, store.getPlan(task.planId)?.repoPath ?? '']);
    }
    if (task.agent === 'fake' || !bin) {
      return { cmd: 'cmd.exe', args: [], cwd: task.worktreePath };
    }
    const spec = getAdapter(task.agent).interactive({
      bin,
      cwd: task.worktreePath,
      sessionId: run?.sessionId ?? null,
      model: run?.model ?? null,
    });
    spec.args = applyReasoningArg(task.agent, applyModelArg(spec.args, run?.model ?? null), run?.reasoningEffort, run?.model ?? null);
    const args = task.agent === 'agy' && run
      ? agyCommandArgs(spec.args, run, task.checkCmd, task.worktreePath, store.getPlan(task.planId)!.repoPath, run.allowedReadDirs).args
      : task.agent === 'dsh' && run
        ? dshCommandArgs(spec.args, run).args
        : spec.args;
    return { cmd: spec.cmd, args, cwd: task.worktreePath };
  };
}

function dimension(value: string | undefined, fallback: number): number {
  const parsed = Number(value);
  return Number.isInteger(parsed) && parsed > 0 && parsed <= 5_000 ? parsed : fallback;
}

function cookieToken(cookie: string | undefined): string | undefined {
  const value = cookie?.split(';').map((part) => part.trim()).find((part) => part.startsWith('fleet_token='));
  if (!value) return undefined;
  try { return decodeURIComponent(value.slice('fleet_token='.length)); }
  catch { return undefined; }
}

export function buildServer(o: {
  service: TaskService; store: Store; bus: Bus; token: string; webDist?: string; ptyManager?: PtyManager;
  port?: number; shutdown?: () => Promise<void> | void; autoCheckOnStartup?: boolean;
}): FastifyInstance {
  const { service, store, bus } = o;
  const instanceId = randomUUID();
  const connections = new ConnectionRegistry({ historyPath: files.connectionHistory(), instanceId });
  const fileCounts = new FileCounts(store);
  const app = fastify({ ajv: { customOptions: { coerceTypes: true, removeAdditional: false } } });
  const observability = new Observability(store, bus);
  app.addHook('onClose', async () => {
    observability.close();
    closeAgyWarmWorkers();
  });
  const expectedToken = Buffer.from(o.token);
  const matches = (value: unknown): boolean => {
    if (typeof value !== 'string') return false;
    const candidate = Buffer.from(value);
    return candidate.length === expectedToken.length && timingSafeEqual(candidate, expectedToken);
  };
  const protectedPath = (pathname: string) => pathname === '/api' || pathname.startsWith('/api/') || pathname === '/ws' || pathname.startsWith('/ws/');

  // Let the websocket plugin mark upgrade requests before auth can reject them.
  app.register(websocket);
  app.after(() => {
    app.addHook('onRequest', async (request, reply) => {
      const url = new URL(request.raw.url ?? '/', 'http://127.0.0.1');
      if (request.method === 'GET' && url.pathname === '/api/health') return;
      const hosts = [`127.0.0.1:${o.port}`, `localhost:${o.port}`];
      if (o.port !== undefined && !hosts.includes(request.headers.host ?? '')) {
        return reply.code(403).send({ error: 'forbidden' });
      }
      const port = o.port ?? request.raw.socket.localPort ?? 80;
      if (request.headers.origin !== undefined && ![`http://127.0.0.1:${port}`, `http://localhost:${port}`].includes(request.headers.origin)) {
        return reply.code(403).send({ error: 'forbidden' });
      }
      if (!protectedPath(url.pathname)) return;
      const headerAuth = matches(request.headers['x-fleet-token']);
      const authenticated = headerAuth
        || matches(cookieToken(request.headers.cookie))
        || ((url.pathname === '/ws' || url.pathname.startsWith('/ws/')) && matches(url.searchParams.get('token')));
      if (!authenticated) return reply.code(401).send({ error: 'unauthorized', message: 'Invalid or missing fleet token' });
      if (
        headerAuth &&
        (request.headers['x-fleet-client-tool'] || request.headers['x-fleet-client-cmd']) &&
        !(request.method === 'DELETE' && url.pathname === '/api/connections/history')
      ) {
        connections.record(request.headers, url.pathname, request.method, store.listPlans());
      }
      if (request.method !== 'GET' && url.pathname.startsWith('/api/') && !headerAuth
        && !request.headers['content-type']?.startsWith('application/json')) {
        return reply.code(415).send({ error: 'unsupported_media_type' });
      }
    });
  });

  app.setErrorHandler((error, request, reply) => {
    if (error instanceof FleetError) {
      const statuses = { not_found: 404, bad_request: 400, agent_unavailable: 409, conflict: 409, invalid_state: 409 };
      return reply.code(statuses[error.code]).send({ error: error.code, message: error.message });
    }
    if (error instanceof Error && 'statusCode' in error && error.statusCode === 400) {
      return reply.code(400).send({ error: 'bad_request', message: error.message });
    }
    request.log.error(error);
    if (isCorruptionError(error)) {
      return reply.code(503).send({ error: 'db_corrupt', message: 'Cơ sở dữ liệu lịch sử bị hỏng. Tắt máy chủ rồi chạy `node server/main.js --repair-db` (tự sao lưu trước khi sửa).' });
    }
    return reply.code(500).send({ error: 'internal_error', message: 'Internal server error' });
  });

  const task = (id: string) => {
    const found = store.getTask(id);
    if (!found) throw new FleetError('not_found', `Task not found: ${id}`);
    return found;
  };

  // Register routes after the websocket plugin so upgrades use its lifecycle hooks.
  app.register(async (routes) => {
    const modelParams = objectSchema({ id: { type: 'string', enum: ['codex', 'qodercli', 'agy', 'opencode', 'dsh'] }, model }, ['id']);
    const modelsFor = async (id: DashboardAgent, refresh = false): Promise<AgentModelList> => {
      const cfg = getAdapterConfig(id, loadConfig());
      const list = await listAgentModels(id, cfg.bin ?? '', { refresh });
      const prefs = readModelPrefs(id);
      const defaultModel = configuredModel(cfg.extraArgs) ?? (id === 'codex' ? await codexDefaultModel() : id === 'dsh' ? await dshDefaultModel(cfg.bin ?? '') : null);
      const labels = new Map(list.ids.map(row => [row.id, row.label]));
      // Keep preferences and old selections editable after a model is removed.
      for (const key of [...prefs.pinned, ...prefs.hidden, ...Object.keys(prefs.rates), ...(defaultModel ? [defaultModel] : [])]) {
        if (!labels.has(key)) labels.set(key, key);
      }
      const now = Date.now();
      const usage = store.listModelUsage({ agent: id, sinceDay: usageDay(now - 6 * 86_400_000) });
      const models: AgentModel[] = [...labels].map(([model, label]) => {
        const rows = usage.filter(row => row.model === model);
        const known = rows.some(row => row.inputTokens !== null || row.outputTokens !== null);
        return {
          id: model, label, pinned: prefs.pinned.includes(model), hidden: prefs.hidden.includes(model),
          manualRates: Object.hasOwn(prefs.rates, model) ? prefs.rates[model]! : {},
          calibrated: calibratedRates(store, id, model, now),
          tokens7d: known ? rows.reduce((sum, row) => sum + (row.inputTokens ?? 0) + (row.outputTokens ?? 0), 0) : null,
        };
      });
      return { agent: id, defaultModel, verified: list.verified, fetchedAt: list.fetchedAt, models };
    };
    routes.get<{ Params: { id: DashboardAgent }; Querystring: { refresh?: string } }>('/api/agents/:id/models', {
      schema: { params: modelParams, querystring: objectSchema({ refresh: { type: 'string', enum: ['0', '1'] } }) },
    }, async request => modelsFor(request.params.id, request.query.refresh === '1'));
    routes.get<{ Params: { id: DashboardAgent }; Querystring: { model?: string } }>('/api/agents/:id/reasoning', {
      schema: {
        params: objectSchema({ id: { type: 'string', enum: ['codex', 'qodercli', 'agy', 'opencode', 'dsh'] } }, ['id']),
        querystring: objectSchema({ model: { anyOf: [model, { type: 'string', pattern: '^\\s*$' }] } }),
      },
    }, async request => {
      const cfg = getAdapterConfig(request.params.id, loadConfig());
      const requested = request.query.model?.trim() || null;
      const selected = requested ?? configuredModel(cfg.extraArgs) ?? (request.params.id === 'codex' ? await codexDefaultModel() : request.params.id === 'dsh' ? await dshDefaultModel(cfg.bin ?? '') : null);
      return reasoningOptions(request.params.id, cfg.bin ?? '', selected);
    });
    const rates = { anyOf: [objectSchema({ credit: { type: 'number', minimum: 0 }, pct5h: { type: 'number', minimum: 0 }, pctWeek: { type: 'number', minimum: 0 } }), { type: 'null' }] };
    routes.patch<{ Params: { id: DashboardAgent; model: string }; Body: { pinned?: boolean; hidden?: boolean; rate?: ModelRates | null; rates?: ModelRates | null } }>('/api/agents/:id/models/:model', {
      preValidation: validateModelPrefBody,
      schema: { params: { ...modelParams, required: ['id', 'model'] }, body: objectSchema({ pinned: { type: 'boolean' }, hidden: { type: 'boolean' }, rate: rates, rates }) },
    }, async request => {
      const { id, model } = request.params;
      const { rate, rates, ...patch } = request.body;
      updateModelPref(id, model, { ...patch, ...((rates !== undefined || rate !== undefined) ? { rates: rates !== undefined ? rates : rate } : {}) });
      const list = await modelsFor(id);
      return list.models.find(row => row.id === model) ?? { id: model, label: model, pinned: false, hidden: false, manualRates: {}, calibrated: [], tokens7d: null } satisfies AgentModel;
    });
    const dashboard = registerDashboardRoutes(routes, {
      store,
      ptyManager: o.ptyManager ?? {
        openTarget() { throw new FleetError('invalid_state', 'Terminal is unavailable in this server'); },
        async kill() {},
      },
      dashboard: {
        bus,
        refreshModels: (id, bin) => listAgentModels(id, bin, { refresh: id !== 'agy' }),
        onCheck: (id, check) => {
          if (id === 'codex' && check.quotaWindows?.length) {
            service.seedCodexSnapshot?.(check.quotaWindows, check.checkedAt);
          }
        },
      },
    });
    service.setOnQuotaObserved((agent, windows, at, account) => {
      if (agent === 'agy' && account && account !== 'agy') {
        updateSecondaryAgyQuotaWindows(account, windows, at);
        bus.emit({ type: 'dashboardUpdated', agent: 'agy' });
        return;
      }
      dashboard.updateQuotaWindows(agent, windows, at);
    });
    const removeWorktreeGuard = service.addWorktreeGuard(taskId => dashboard.closeForTask(taskId));
    let warmTimer: ReturnType<typeof setTimeout> | undefined;
    let agyPrewarmTimer: ReturnType<typeof setTimeout> | undefined;
    let startupCheckTimer: ReturnType<typeof setTimeout> | undefined;
    routes.addHook('onClose', async () => {
      if (warmTimer) clearTimeout(warmTimer);
      if (agyPrewarmTimer) clearTimeout(agyPrewarmTimer);
      if (startupCheckTimer) clearTimeout(startupCheckTimer);
      removeWorktreeGuard();
    });
    if (o.autoCheckOnStartup === true) {
      routes.addHook('onReady', async () => {
        warmTimer = setTimeout(() => {
          observability.start();
          void observability.warmInBackground();
        }, 200);
        warmTimer.unref();
        agyPrewarmTimer = setTimeout(() => {
          const agyBin = getAdapterConfig('agy', loadConfig()).bin;
          if (isAgyWarmEligible(agyBin)) {
            prewarmAgyWorker(agyBin, dataDir());
          }
        }, 400);
        agyPrewarmTimer.unref();
        startupCheckTimer = setTimeout(() => {
          void dashboard.runStartupCheck();
        }, 1_200);
        startupCheckTimer.unref();
      });
    }
    routes.get('/api/health', async () => ({ ok: true, service: 'agent-fleet', instanceId }));
    routes.get('/api/settings', async () => readAppSettings());
    routes.patch<{ Body: Partial<AppSettings> }>('/api/settings', {
      preValidation: validateSettingsBody,
      schema: { body: objectSchema({ checkOnStartup: { type: 'boolean' } }) },
    }, async (request) => saveAppSettings(request.body));
    routes.get<{ Querystring: { agent?: DashboardAgent; refresh?: string } }>('/api/status', {
      schema: {
        querystring: objectSchema({
          agent: { type: 'string', enum: [...DASHBOARD_AGENTS] },
          refresh: { type: 'string', enum: ['0', '1'] },
        }),
      },
    }, async (request) => {
      const target = request.query.agent;
      if (request.query.refresh === '1') {
        const cfg = loadConfig();
        const targets = target ? [target] : [...DASHBOARD_AGENTS];
        const checks: Promise<unknown>[] = targets
          .filter((id) => {
            const bin = getAdapterConfig(id, cfg).bin;
            return bin !== null && existsSync(bin);
          })
          .map((id) => dashboard.performCheck(id));
        if (!target || target === 'agy') {
          for (const sec of readAgyAccountsRegistry()) {
            if (sec.enabled && sec.agyInstalled && sec.binPath && existsSync(sec.binPath)) {
              checks.push(checkSecondaryAgyAccount(sec.id, cfg, dataDir()));
            }
          }
        }
        await Promise.allSettled(checks);
      }
      return buildFleetStatus({ store, dashboard, observability, agentFilter: target });
    });
    routes.get('/api/agy-accounts', async () => {
      const cfg = loadConfig();
      const primary = dashboard.snapshot().tools.find((tool) => tool.agent === 'agy')?.lastCheck ?? null;
      return listAgyAccounts(cfg, primary);
    });
    routes.post<{ Body?: { account?: string } }>('/api/agy-accounts/check', {
      preValidation: async (request) => {
        if (request.body === undefined || request.body === null) request.body = {};
      },
      schema: {
        body: objectSchema({
          account: { type: 'string', pattern: '^agy(?:[2-9]\\d*)?$' },
        }),
      },
    }, async (request) => {
      const cfg = loadConfig();
      const requested = request.body?.account;
      if (requested) {
        if (requested === 'agy') {
          await dashboard.performCheck('agy');
        } else {
          await checkSecondaryAgyAccount(requested, cfg, dataDir());
          bus.emit({ type: 'dashboardUpdated', agent: 'agy' });
        }
      } else {
        const checks: Promise<unknown>[] = [];
        const primaryBin = getAdapterConfig('agy', cfg).bin;
        if (primaryBin && existsSync(primaryBin)) {
          checks.push(dashboard.performCheck('agy'));
        }
        for (const sec of readAgyAccountsRegistry()) {
          if (sec.enabled && sec.agyInstalled && sec.binPath && existsSync(sec.binPath)) {
            checks.push(checkSecondaryAgyAccount(sec.id, cfg, dataDir()));
          }
        }
        await Promise.allSettled(checks);
        bus.emit({ type: 'dashboardUpdated', agent: 'agy' });
      }
      const primary = dashboard.snapshot().tools.find((tool) => tool.agent === 'agy')?.lastCheck ?? null;
      return listAgyAccounts(cfg, primary);
    });
    routes.post('/api/agy-accounts/open-manager', async () => {
      openAgyAccountManagerExecutable();
      return { ok: true };
    });
    routes.get<{ Querystring: { agent?: DashboardAgent; refresh?: string; all?: string } }>('/api/models', {
      schema: {
        querystring: objectSchema({
          agent: { type: 'string', enum: [...DASHBOARD_AGENTS] },
          refresh: { type: 'string', enum: ['0', '1'] },
          all: { type: 'string', enum: ['0', '1'] },
        }),
      },
    }, async (request) => buildFleetModelsStatus({
      dashboard,
      observability,
      modelsFor,
      agentFilter: request.query.agent,
      refresh: request.query.refresh === '1',
      includeAll: request.query.all === '1',
    }));
    registerEvalRoutes(routes, { store });
    registerUsageReportRoutes(routes, { store });
    routes.get('/api/connections', async () => connections.list());
    routes.get<{ Querystring: { limit?: number } }>('/api/connections/history', {
      schema: { querystring: objectSchema({ limit: { type: 'integer', minimum: 1, maximum: 200 } }) },
    }, async (request) => connections.history(request.query.limit));
    routes.get<{ Querystring: { days?: number } }>('/api/connections/daily', {
      schema: { querystring: objectSchema({ days: { type: 'integer', minimum: 1, maximum: 90 } }) },
    }, async (request) => connections.daily(request.query.days ?? 14));
    routes.delete('/api/connections/history', {
      schema: { querystring: objectSchema({}) },
    }, async () => {
      connections.clearHistory();
      return { ok: true };
    });
    routes.get('/api/leader-guide', async (request, reply) => {
      reply.header('Cache-Control', 'no-store');
      return leaderGuide(o.port ?? request.raw.socket.localPort ?? loadConfig().port, instanceId);
    });
    routes.post('/api/shutdown', async (_request, reply) => {
      reply.raw.once('finish', () => { setImmediate(() => { void o.shutdown?.(); }); });
      return reply.code(202).send({ ok: true });
    });
    routes.get('/api/plans', async () => store.listPlans());
    routes.get<IdParams>('/api/tasks/:id/model-usage', async request => {
      task(request.params.id);
      return store.listModelUsage({ taskId: request.params.id });
    });
    // Batched per-task totals for the Jobs list: one request instead of one per row.
    routes.get<{ Querystring: { taskIds: string } }>('/api/model-usage', {
      schema: { querystring: objectSchema({ taskIds: nonempty }, ['taskIds']) },
    }, async request => {
      const ids = [...new Set(request.query.taskIds.split(',').map(id => id.trim()).filter(Boolean))];
      if (ids.length === 0) throw new FleetError('bad_request', 'taskIds must not be empty');
      for (const id of ids) task(id);
      return [...summarizeTaskUsage(store.listModelUsage({ taskIds: ids })).values()];
    });
    routes.post<{ Body: { repoPath: string } }>('/api/repositories/validate', {
      schema: { body: objectSchema({ repoPath: { type: 'string', minLength: 1, maxLength: 32_767 } }, ['repoPath']) },
    }, async (request) => validateRepository(request.body.repoPath));
    routes.get<{ Querystring: { planId?: string; lite?: string } }>('/api/observability', {
      schema: {
        querystring: objectSchema({
          planId: nonempty,
          lite: { type: 'string', enum: ['0', '1', 'true', 'false'] },
        }),
      },
    }, async (request) => {
      if (request.query.planId !== undefined && !store.getPlan(request.query.planId)) {
        throw new FleetError('not_found', `Plan not found: ${request.query.planId}`);
      }
      // Start on the first dashboard request; CLI-only servers do no unused polling.
      observability.start();
      return observability.snapshotAsync(request.query.planId, {
        lite: request.query.lite === '1' || request.query.lite === 'true',
      });
    });
    routes.post<{ Body: Parameters<TaskService['createPlan']>[0] }>('/api/plans', {
      schema: { body: objectSchema({ name: nonempty, repoPath: nonempty, baseBranch: nonempty, depsMode: { type: 'string', enum: ['link', 'copy', 'install', 'none'] } }, ['name', 'repoPath']) },
    }, async (request) => service.createPlan(request.body));

    routes.post<{ Body: Parameters<TaskService['run']>[0] }>('/api/tasks', {
      preValidation: validateModelBody,
      schema: {
        body: objectSchema({
          planId: nonempty, agent, account: accountSchema, title: nonempty, brief: text, checkCmd: text,
          model, reasoningEffort, depsMode: { type: 'string', enum: ['link', 'copy', 'install', 'none'] },
          timeoutMin: { anyOf: [{ type: 'number', exclusiveMinimum: 0, maximum: 1440 }, { type: 'null' }] },
          retryOnQuota: { type: 'boolean' },
          retryOnCapacity: { type: 'boolean' },
          ...commandOptionsSchema,
        }, ['planId', 'agent', 'title', 'brief']),
      },
    }, async (request) => service.run(request.body));
    routes.get<{ Querystring: { planId?: string; status?: TaskStatus } }>('/api/tasks', {
      schema: { querystring: objectSchema({ planId: nonempty, status: { type: 'string', enum: statuses } }) },
    }, async (request) => store.listTasks(request.query));
    // Batched file counts for the Jobs list; static route wins over /api/tasks/:id.
    routes.get('/api/tasks/file-counts', async () => fileCounts.collect());
    routes.post<{ Body: { planId?: string; apply?: boolean } }>('/api/tasks/sync', {
      preValidation: validateSyncOrGcBody,
      schema: { body: objectSchema({ planId: nonempty, apply: { type: 'boolean' } }) },
    }, async (request): Promise<SyncResult[]> => service.syncMerged({
      ...(request.body.planId !== undefined ? { planId: request.body.planId } : {}),
      apply: request.body.apply === true,
    }));
    routes.post<{ Body: { planId?: string; olderThan?: string; apply?: boolean } }>('/api/tasks/gc', {
      preValidation: validateSyncOrGcBody,
      schema: { body: objectSchema({ planId: nonempty, olderThan: nonempty, apply: { type: 'boolean' } }) },
    }, async (request): Promise<GcEntry[]> => {
      const rawOlder = request.body.olderThan ?? '2d';
      const olderThanMin = parseNonNegativeDurationMinutes(rawOlder);
      if (olderThanMin === null) throw new FleetError('bad_request', `Invalid olderThan duration: ${rawOlder}`);
      return service.gcWorktrees({
        ...(request.body.planId !== undefined ? { planId: request.body.planId } : {}),
        olderThanMin,
        apply: request.body.apply === true,
      });
    });
    routes.post<{ Body: { planId?: string; apply?: boolean } }>('/api/tasks/forget-missing', {
      schema: { body: objectSchema({ planId: nonempty, apply: { type: 'boolean' } }) },
    }, async (request): Promise<ForgetMissingEntry[]> => service.forgetMissingWorktrees({
      ...(request.body?.planId !== undefined ? { planId: request.body.planId } : {}),
      apply: request.body?.apply === true,
    }));
    routes.get<IdParams>('/api/tasks/:id', async (request) => service.result(request.params.id));
    // Light read for pollers: no git or worktree access.
    routes.get<IdParams>('/api/tasks/:id/summary', async (request) => ({ task: task(request.params.id) }));
    routes.get('/api/runs', async () => store.listRuns());
    routes.get<IdParams>('/api/tasks/:id/runs', async (request) => {
      task(request.params.id);
      return store.listRuns({ taskId: request.params.id });
    });
    routes.get<IdParams & { Querystring: { afterSeq?: number; tail?: number } }>('/api/runs/:id/events', {
      schema: { querystring: objectSchema({ afterSeq: nonnegativeInteger, tail: nonnegativeInteger }) },
    }, async (request) => {
      if (!store.getRun(request.params.id)) throw new FleetError('not_found', `Run not found: ${request.params.id}`);
      return store.readEvents(request.params.id, request.query);
    });
    routes.get<IdParams>('/api/tasks/:id/diff', async (request) => {
      const found = task(request.params.id);
      if (found.status === 'merged' || found.status === 'discarded') return { files: found.filesSnapshot ?? [], patch: '' };
      const plan = store.getPlan(found.planId);
      if (!plan) throw new FleetError('not_found', `Plan not found: ${found.planId}`);
      // Each diff stages the worktree (`git add -A`); concurrent polls share one in-flight result.
      return fileCounts.diff(found, plan.baseBranch);
    });
    for (const action of ['retry', 'continue']) {
      routes.post<IdParams & { Body: Parameters<TaskService['retry']>[1] }>(`/api/tasks/:id/${action}`, {
        preValidation: validateModelBody,
        schema: {
          body: objectSchema({
            agent, account: accountSchema, note: text, model, reasoningEffort, resumeSession: { type: 'boolean' },
            timeoutMin: { anyOf: [{ type: 'number', exclusiveMinimum: 0, maximum: 1440 }, { type: 'null' }] },
            retryOnQuota: { type: 'boolean' },
            retryOnCapacity: { type: 'boolean' },
            ...commandOptionsSchema,
          }, ['note']),
        },
      }, async (request) => service.retry(request.params.id, request.body));
    }
    for (const [action, method] of [
      ['stop', 'stop'], ['takeover', 'takeOver'], ['done', 'markDone'], ['discard', 'discard'],
    ] as const) {
      routes.post<IdParams>(`/api/tasks/:id/${action}`, async (request, reply) => {
        await service[method](request.params.id);
        return reply.code(204).send();
      });
    }
    routes.post<IdParams & { Body?: { force?: unknown; allowDirtyUnrelated?: unknown } }>('/api/tasks/:id/merge', async (request) => {
      const body = request.body && typeof request.body === 'object' ? (request.body as { force?: unknown; allowDirtyUnrelated?: unknown }) : undefined;
      const force = body?.force;
      const allowDirtyUnrelated = body?.allowDirtyUnrelated;
      if (force !== undefined && typeof force !== 'boolean') throw new FleetError('bad_request', 'Invalid force flag');
      if (allowDirtyUnrelated !== undefined && typeof allowDirtyUnrelated !== 'boolean') throw new FleetError('bad_request', 'Invalid allowDirtyUnrelated flag');
      return service.merge(request.params.id, { force: force === true, allowDirtyUnrelated: allowDirtyUnrelated === true });
    });
    routes.post<{ Body: { ids: string[]; timeoutMs: number; any?: boolean } }>('/api/wait', {
      schema: { body: objectSchema({ ids: { type: 'array', items: nonempty }, timeoutMs: { ...nonnegativeInteger, maximum: 2_147_483_647 }, any: { type: 'boolean' } }, ['ids', 'timeoutMs']) },
    }, async (request) => service.wait(request.body.ids, request.body.timeoutMs, { any: request.body.any }));
    routes.post<{ Body: { repoPath: string; agent: AgentId; account?: string | null; model?: string; check?: string } }>('/api/probe', {
      preValidation: validateModelBody,
      schema: { body: objectSchema({ repoPath: nonempty, agent, account: accountSchema, model, check: { type: 'string', minLength: 1, maxLength: 2_000 } }, ['repoPath', 'agent']) },
    }, async (request): Promise<ProbeResult> => service.probe({
      repoPath: path.win32.resolve(request.body.repoPath),
      agent: request.body.agent,
      ...(request.body.account != null ? { account: request.body.account } : {}),
      ...(request.body.model !== undefined ? { model: request.body.model } : {}),
      ...(request.body.check !== undefined ? { check: request.body.check } : {}),
    }));

    routes.get('/api/agents', async () => {
      const config = loadConfig();
      const ids = Object.keys(config.agents) as Exclude<AgentId, 'fake'>[];
      return Promise.all(ids.map(async (id) => {
        const cfg = getAdapterConfig(id, config);
        return { id, ...await getAdapter(id).detect(cfg), maxParallel: cfg.maxParallel };
      }));
    });
    routes.get<{ Querystring: { repo?: string; sinceDays?: number } }>('/api/stats', {
      schema: { querystring: objectSchema({ repo: text, sinceDays: { type: 'number', minimum: 0 } }) },
    }, async (request) => computeStats(store.listTasks(), store.listRuns(), store.listPlans(), {
      repoPath: request.query.repo,
      sinceMs: request.query.sinceDays === undefined ? undefined : Date.now() - request.query.sinceDays * 86_400_000,
    }));

    routes.get<{ Querystring: { token?: string } }>('/auth', async (request, reply) => {
      if (!matches(request.query.token)) return reply.code(401).send({ error: 'unauthorized', message: 'Invalid or missing fleet token' });
      return reply.header('set-cookie', `fleet_token=${encodeURIComponent(o.token)}; Path=/; HttpOnly; SameSite=Strict`).redirect('/', 302);
    });
    routes.get('/ws', { websocket: true }, (socket) => {
      const off = bus.on((message) => {
        if (socket.readyState === 1) socket.send(JSON.stringify(message));
      });
      socket.once('close', off);
      socket.once('error', off);
    });

    // Terminal takeover: one PTY per task, reused across re-connects. The
    // upgrade is authenticated by the same hook (`?token=` or cookie).
    routes.get<{ Querystring: { taskId?: string; cols?: string; rows?: string } }>(
      '/ws/pty',
      { websocket: true },
      (socket, request) => {
        const manager = o.ptyManager;
        const taskId = request.query.taskId;
        if (!manager || !taskId) {
          socket.close(1008, 'Thiếu task hoặc terminal không khả dụng');
          return;
        }
        let session;
        try {
          const found = task(taskId);
          if (!['taken_over', 'review', 'done', 'failed', 'timeout', 'quota', 'interrupted'].includes(found.status)) {
            socket.close(1008, `Task ${taskId} is ${found.status}`);
            return;
          }
          session = manager.open(
            taskId,
            dimension(request.query.cols, 80),
            dimension(request.query.rows, 24),
          );
        } catch (error) {
          request.log.error(error);
          if (socket.readyState === 1) socket.send(JSON.stringify({ t: 'exit', code: 1 }));
          socket.close(1011, 'Không mở được terminal');
          return;
        }
        const offData = session.onData((data) => {
          if (socket.readyState === 1) socket.send(JSON.stringify({ t: 'out', d: data }));
        });
        const offExit = session.onExit((code) => {
          if (socket.readyState === 1) socket.send(JSON.stringify({ t: 'exit', code }));
          socket.close();
        });
        socket.on('message', (raw: Buffer) => {
          let message: { t?: string; d?: string; cols?: number; rows?: number };
          try {
            message = JSON.parse(raw.toString()) as typeof message;
          } catch {
            return;
          }
          if (message.t === 'in' && typeof message.d === 'string') session.write(message.d);
          else if (message.t === 'resize' && typeof message.cols === 'number' && typeof message.rows === 'number') {
            session.resize(message.cols, message.rows);
          }
        });
        const detach = (): void => {
          offData();
          offExit();
        };
        socket.once('close', detach);
        socket.once('error', detach);
      },
    );
  });

  const webDist = path.resolve(o.webDist ?? fileURLToPath(new URL('../web/dist/', import.meta.url)));
  if (existsSync(webDist)) {
    app.register(fastifyStatic, { root: webDist });
    app.setNotFoundHandler((request, reply) => {
      const pathname = new URL(request.raw.url ?? '/', 'http://127.0.0.1').pathname;
      if (request.method === 'GET' && !protectedPath(pathname) && existsSync(path.join(webDist, 'index.html'))) {
        return reply.sendFile('index.html');
      }
      return reply.code(404).send({ error: 'not_found', message: 'Route not found' });
    });
  }
  return app;
}
