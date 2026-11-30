import type { DashboardAgent, DashboardCheck, DashboardSnapshot, DashboardTool, QuotaWindow } from '../shared/dashboard.js';
import type { AgentModelList, QuotaTokenRate, QuotaWindowEstimate } from '../shared/model-data.js';
import type {
  AgentRecommendation,
  FleetAgentModelsStatus,
  FleetAgentStatus,
  FleetAgyAccountStatus,
  FleetModelStatusRow,
  FleetStatusResponse,
} from '../shared/status.js';
import { DSH_UNKNOWN_MODEL, readHeadlessModel } from './adapters/dsh.js';
import { getAdapterConfig } from './adapters/index.js';
import { configuredModel } from './adapters/metadata.js';
import { listAgyAccounts, readAgyAccountsRegistry } from './agy-accounts.js';
import { calibratedRates, estimateRemainingTokens, groupCalibratedRates, quotaConversionRate } from './calibration.js';
import { loadConfig, type FleetConfig } from './config.js';
import { DASHBOARD_AGENTS } from './dashboard.js';
import { readModelPrefs } from './model-catalog.js';
import { codexDefaultModel } from './model-list.js';
import type { Observability } from './observability.js';
import { agyQuotaGroup } from './service.js';
import type { Store } from './store.js';

const THIRTY_DAYS_MS = 30 * 86_400_000;

async function resolveDefaultModel(agent: DashboardAgent, extraArgs: string[]): Promise<string | null> {
  const fromConfig = configuredModel(extraArgs);
  if (fromConfig) return fromConfig;
  if (agent === 'codex') return codexDefaultModel();
  if (agent === 'dsh') {
    const model = readHeadlessModel();
    return model === DSH_UNKNOWN_MODEL ? null : model;
  }
  return null;
}

function resolveReferenceModel(
  store: Store,
  agent: 'codex' | 'agy',
  group: string,
  currentModelId: string | null,
  defaultModel: string | null,
  now: number,
): string | null {
  if (agent === 'codex') return currentModelId ?? defaultModel;
  if (currentModelId && agyQuotaGroup(currentModelId) === group) return currentModelId;

  const samples = store.listQuotaSamples({ agent, sinceMs: now - THIRTY_DAYS_MS });
  for (let i = samples.length - 1; i >= 0; i -= 1) {
    const sample = samples[i]!;
    if (!sample.excluded && (sample.group === group || agyQuotaGroup(sample.model) === group)) {
      return sample.model;
    }
  }
  const usageRows = store.listModelUsage({ agent });
  let latestModel: string | null = null;
  let latestAt = -1;
  for (const row of usageRows) {
    if (row.model === 'unknown') continue;
    if (agyQuotaGroup(row.model) === group && row.updatedAt > latestAt) {
      latestAt = row.updatedAt;
      latestModel = row.model;
    }
  }
  return latestModel ?? currentModelId ?? defaultModel;
}

function resolveRate(
  store: Store,
  agent: 'codex' | 'agy',
  group: string,
  model: string | null,
  unit: 'pct5h' | 'pctWeek',
  now: number,
): QuotaTokenRate | null {
  if (model) {
    const prefs = readModelPrefs(agent);
    const manual = Object.hasOwn(prefs.rates, model) ? prefs.rates[model]! : {};
    const rate = quotaConversionRate(manual, calibratedRates(store, agent, model, now), unit);
    if (rate) return rate;
  }
  return quotaConversionRate({}, groupCalibratedRates(store, agent, group, now), unit);
}

function buildWindowEstimates(
  store: Store,
  tool: DashboardTool,
  defaultModel: string | null,
  now: number,
): QuotaWindowEstimate[] {
  if (tool.agent !== 'codex' && tool.agent !== 'agy') return [];
  const check = tool.lastCheck;
  if (!check?.quotaWindows?.length) return [];

  const currentModelId = check.currentModel?.id ?? null;
  const estimates: QuotaWindowEstimate[] = [];
  for (const row of check.quotaWindows) {
    if (row.window !== '5h' && row.window !== 'week') continue;
    const unit = row.window === '5h' ? 'pct5h' : 'pctWeek';
    const model = resolveReferenceModel(store, tool.agent, row.group, currentModelId, defaultModel, now);
    const rate = resolveRate(store, tool.agent, row.group, model, unit, now);
    const remainingPct = typeof row.remainingPct === 'number' && Number.isFinite(row.remainingPct) ? row.remainingPct : null;
    estimates.push({
      group: row.group,
      window: row.window,
      remainingPct,
      resetAt: row.resetAt ?? null,
      model,
      tokensPerPct: rate?.tokensPerPct ?? null,
      estimatedRemainingTokens: estimateRemainingTokens(remainingPct, rate),
      rateSource: rate?.source ?? null,
      samples: rate?.samples ?? 0,
    });
  }
  return estimates;
}

function summarizeQuota(check: DashboardCheck | null): FleetAgentStatus['quotaSummary'] {
  if (!check) return { remaining: null, unit: null, label: null, resetAt: null };
  const percent = (check.quotaWindows ?? []).filter(
    (row) => row.unit === 'percent' && typeof row.remainingPct === 'number' && Number.isFinite(row.remainingPct),
  );
  if (percent.length > 0) {
    const lowest = percent.reduce((best, row) => (row.remainingPct! < best.remainingPct! ? row : best));
    const groups = new Set((check.quotaWindows ?? []).map((row) => row.group));
    const label = groups.size > 1 ? `${lowest.group} · ${lowest.window}` : lowest.window;
    return { remaining: lowest.remainingPct!, unit: 'percent', label, resetAt: lowest.resetAt ?? null };
  }
  const pools = (check.keyPools ?? [])
    .filter((pool) => typeof pool.remainingPct === 'number' && Number.isFinite(pool.remainingPct))
    .sort((a, b) => a.remainingPct! - b.remainingPct!);
  if (pools.length > 0) {
    const worst = pools[0]!;
    return { remaining: worst.remainingPct!, unit: 'percent', label: worst.name, resetAt: worst.resetAt ?? null };
  }
  if (typeof check.credits.remaining === 'number' && Number.isFinite(check.credits.remaining)) {
    return { remaining: check.credits.remaining, unit: check.credits.unit ?? 'credits', label: 'credits', resetAt: check.credits.resetAt ?? null };
  }
  if (typeof check.quota.remaining === 'number' && Number.isFinite(check.quota.remaining)) {
    return { remaining: check.quota.remaining, unit: check.quota.unit, label: check.quota.source || null, resetAt: check.quota.resetAt ?? null };
  }
  return { remaining: null, unit: null, label: null, resetAt: null };
}

function recommendAgent(tool: DashboardTool): AgentRecommendation {
  if (!tool.installed) return 'unavailable';
  const check = tool.lastCheck;
  if (!check) return 'unchecked';
  if (check.status === 'needs-login') return 'needs-login';
  if (check.status === 'error') return 'error';
  if (check.status === 'unavailable') return 'unavailable';
  if (check.details?.some((d) => d.label === 'Trạng thái hạn mức' && /chạm giới hạn/i.test(d.value))) {
    return 'exhausted';
  }
  const pools = check.keyPools ?? [];
  if (pools.some((pool) => pool.total > 0 && pool.ok === 0)) return 'exhausted';
  const pcts = [
    ...(check.quotaWindows ?? [])
      .filter((row) => row.unit === 'percent' && typeof row.remainingPct === 'number' && Number.isFinite(row.remainingPct))
      .map((row) => row.remainingPct!),
    ...pools
      .filter((pool) => typeof pool.remainingPct === 'number' && Number.isFinite(pool.remainingPct))
      .map((pool) => pool.remainingPct!),
  ];
  if (pcts.some((pct) => pct <= 0)) return 'exhausted';
  if (pcts.length === 0 && check.credits.unit === 'credits' && typeof check.credits.remaining === 'number' && check.credits.remaining <= 0) {
    return 'exhausted';
  }
  if (pcts.some((pct) => pct < 20)) return 'low';
  return 'available';
}

export interface BuildFleetStatusOptions {
  store: Store;
  dashboard: { snapshot(): DashboardSnapshot };
  observability: Observability;
  agentFilter?: DashboardAgent;
  now?: number;
  config?: FleetConfig;
}

export async function buildFleetStatus(options: BuildFleetStatusOptions): Promise<FleetStatusResponse> {
  const now = options.now ?? Date.now();
  const cfg = options.config ?? loadConfig();
  const snap = options.dashboard.snapshot();
  const session = options.observability.sessionSummary(now);
  const tools = options.agentFilter
    ? snap.tools.filter((tool) => tool.agent === options.agentFilter)
    : snap.tools;

  const agents: FleetAgentStatus[] = await Promise.all(tools.map(async (tool) => {
    const adapterCfg = getAdapterConfig(tool.agent, cfg);
    const defaultModel = await resolveDefaultModel(tool.agent, adapterCfg.extraArgs);
    const check = tool.lastCheck;
    return {
      agent: tool.agent,
      title: tool.title,
      installed: tool.installed,
      status: check ? check.status : 'unchecked',
      version: check?.version ?? null,
      checkedAt: check?.checkedAt ?? null,
      plan: check?.plan ?? null,
      account: {
        state: check?.account.state ?? 'unknown',
        label: check?.account.label ?? null,
      },
      defaultModel,
      currentModel: check?.currentModel ?? null,
      quotaSummary: summarizeQuota(check),
      windows: buildWindowEstimates(options.store, tool, defaultModel, now),
      credits: check?.credits ?? null,
      keyPools: check?.keyPools ?? [],
      recommendation: recommendAgent(tool),
      details: check?.details ?? [],
    };
  }));

  const registry = readAgyAccountsRegistry();
  let agyAccounts: FleetAgyAccountStatus[] | undefined;
  if (registry.length > 0 && (!options.agentFilter || options.agentFilter === 'agy')) {
    const primaryAgyTool = snap.tools.find((tool) => tool.agent === 'agy') ?? null;
    const agyDefaultModel = await resolveDefaultModel('agy', getAdapterConfig('agy', cfg).extraArgs);
    agyAccounts = listAgyAccounts(cfg, primaryAgyTool?.lastCheck ?? null).map((account) => {
      const check = account.lastCheck;
      const pseudoTool: DashboardTool = {
        agent: 'agy',
        title: account.label,
        configuredBin: account.binPath,
        installed: account.installed,
        lastCheck: check,
        suggestions: [],
      };
      return {
        id: account.id,
        label: account.label,
        isPrimary: account.isPrimary,
        installed: account.installed,
        status: check ? check.status : 'unchecked',
        version: check?.version ?? null,
        checkedAt: check?.checkedAt ?? null,
        plan: check?.plan ?? null,
        currentModel: check?.currentModel ?? null,
        quotaSummary: summarizeQuota(check),
        windows: buildWindowEstimates(options.store, pseudoTool, agyDefaultModel, now),
        recommendation: recommendAgent(pseudoTool),
      };
    });
  }

  return {
    generatedAt: now,
    startupCheck: snap.startupCheck ?? {
      state: 'idle',
      startedAt: null,
      finishedAt: null,
      checkedAgents: [],
      refreshedModels: [],
    },
    session,
    agents,
    ...(agyAccounts ? { agyAccounts } : {}),
  };
}

function windowRemainingPct(
  agent: DashboardAgent,
  modelId: string,
  windows: readonly QuotaWindow[] | undefined,
  target: '5h' | 'week',
): number | null {
  if (!windows?.length || (agent !== 'codex' && agent !== 'agy')) return null;
  const rows = windows.filter((row) => row.window === target && row.unit === 'percent' && typeof row.remainingPct === 'number' && Number.isFinite(row.remainingPct));
  if (!rows.length) return null;
  if (agent === 'codex') {
    return (rows.find((row) => row.group === 'Codex') ?? rows[0])?.remainingPct ?? null;
  }
  const group = agyQuotaGroup(modelId);
  const direct = rows.find((row) => row.group === group);
  if (direct) return direct.remainingPct ?? null;
  if (group === 'GEMINI 4 ARGON') {
    return rows.find((row) => row.group === 'GEMINI MODELS')?.remainingPct ?? null;
  }
  return null;
}

export interface BuildFleetModelsStatusOptions {
  dashboard: { snapshot(): DashboardSnapshot };
  observability: Observability;
  modelsFor: (agent: DashboardAgent, refresh: boolean) => Promise<AgentModelList>;
  agentFilter?: DashboardAgent;
  refresh?: boolean;
  includeAll?: boolean;
}

export async function buildFleetModelsStatus(options: BuildFleetModelsStatusOptions): Promise<FleetAgentModelsStatus[]> {
  const now = Date.now();
  const snap = options.dashboard.snapshot();
  const sessionByModel = options.observability.sessionSummary(now).byModel;
  const agents = options.agentFilter ? [options.agentFilter] : [...DASHBOARD_AGENTS];

  return Promise.all(agents.map(async (agent) => {
    const tool = snap.tools.find((entry) => entry.agent === agent);
    const check = tool?.lastCheck ?? null;
    const list = await options.modelsFor(agent, Boolean(options.refresh));
    const currentId = check?.currentModel?.id ?? null;
    const filtered = options.includeAll
      ? list.models
      : list.models.filter((model) => !model.hidden || model.id === list.defaultModel || model.id === currentId);

    const models: FleetModelStatusRow[] = filtered.map((model) => {
      const hasQuotaRates = agent === 'codex' || agent === 'agy';
      const rate5h = hasQuotaRates ? quotaConversionRate(model.manualRates, model.calibrated, 'pct5h') : null;
      const rateWeek = hasQuotaRates ? quotaConversionRate(model.manualRates, model.calibrated, 'pctWeek') : null;
      const pct5h = windowRemainingPct(agent, model.id, check?.quotaWindows, '5h');
      const pctWeek = windowRemainingPct(agent, model.id, check?.quotaWindows, 'week');
      const sessionEntry = sessionByModel.find((row) => row.agent === agent && row.model === model.id);
      return {
        id: model.id,
        label: model.label,
        pinned: model.pinned,
        hidden: model.hidden,
        manualRates: model.manualRates,
        calibrated: model.calibrated,
        tokens7d: model.tokens7d,
        tokensPerPct5h: rate5h?.tokensPerPct ?? null,
        tokensPerPctWeek: rateWeek?.tokensPerPct ?? null,
        rateSource5h: rate5h?.source ?? null,
        rateSourceWeek: rateWeek?.source ?? null,
        estimatedRemaining5h: estimateRemainingTokens(pct5h, rate5h),
        estimatedRemainingWeek: estimateRemainingTokens(pctWeek, rateWeek),
        sessionTokens: sessionEntry?.totalTokens ?? null,
      };
    });

    return {
      agent,
      title: tool?.title ?? agent,
      installed: tool?.installed ?? false,
      status: check ? check.status : 'unchecked',
      plan: check?.plan ?? null,
      defaultModel: list.defaultModel,
      currentModel: check?.currentModel ?? null,
      verified: list.verified,
      fetchedAt: list.fetchedAt,
      models,
    };
  }));
}
