import type {
  AgentId,
  DepsMode,
  DiffFile,
  MergeResult,
  Plan,
  Run,
  StoredEvent,
  Task,
  TaskResult,
  TaskStatus,
} from '../../shared/types.js';
import type { RepositoryValidation } from '../../shared/repository.js';
import type { LeaderGuide } from '../../shared/leader-guide.js';
import type { AgentModel, AgentModelList, ModelRates, RunModelUsage, TaskUsageSummary } from '../../shared/model-data.js';
import type { TaskFileCountsResponse } from '../../shared/file-counts.js';
import type { UsageReport } from '../../shared/usage-report.js';
import type {
  BenchInput,
  BenchScore,
  EvalDetail,
  EvalFilters,
  EvalResponse,
  ModelPrices,
  TaskReview,
} from '../../shared/eval.js';
export type { RepositoryValidation } from '../../shared/repository.js';
import type {
  ConnectedClient,
  ConnectionDailyStat,
  ConnectionHistoryEntry,
} from '../../shared/connections.js';
export type {
  ConnectedClient,
  ConnectedToolId,
  ConnectionDailyStat,
  ConnectionDailyToolStat,
  ConnectionHistoryEntry,
} from '../../shared/connections.js';
import type { DashboardAgent } from '../../shared/dashboard.js';
import type { AgyAccountInfo } from '../../shared/agy-accounts.js';
export type { AgyAccountInfo } from '../../shared/agy-accounts.js';
import type { AppSettings } from '../../shared/settings.js';
import type { FleetAgentModelsStatus, FleetStatusResponse } from '../../shared/status.js';

/** `GET /api/agents` row. */
export interface AgentInfo {
  id: AgentId;
  ok: boolean;
  version?: string;
  reason?: string;
  maxParallel: number;
}

/** One row of `GET /api/stats`. Mirrors `server/stats.ts` `AgentStats`. */
export interface AgentStats {
  agent: AgentId;
  runs: number;
  successRate: number | null;
  avgDurationMs: number | null;
  retryRate: number | null;
  mergeRate: number | null;
  costUsd: number | null;
}

/** Result of `POST /api/tasks/:id/merge`. */
export type { MergeResult } from '../../shared/types.js';

/** `GET /api/tasks/:id/diff`. */
export interface DiffResult {
  files: DiffFile[];
  patch: string;
}

function query(params: Record<string, string | number | undefined> | undefined): string {
  if (!params) return '';
  const search = new URLSearchParams();
  for (const [key, value] of Object.entries(params)) {
    if (value !== undefined) search.set(key, String(value));
  }
  const serialized = search.toString();
  return serialized.length > 0 ? `?${serialized}` : '';
}

/**
 * HTTP failure that keeps the status and the server's machine-readable `error`
 * code. A `db_corrupt` 503 can come from any route and carries a readable
 * `message`; the screens show it instead of the raw status line.
 */
export class ApiError extends Error {
  constructor(message: string, readonly status: number, readonly code: string | null, readonly detail: string | null) {
    super(message);
    this.name = 'ApiError';
  }
}

function parseErrorBody(text: string): { code: string | null; message: string | null } {
  try {
    const body = JSON.parse(text) as { error?: unknown; message?: unknown };
    return { code: typeof body.error === 'string' ? body.error : null, message: typeof body.message === 'string' ? body.message : null };
  } catch {
    return { code: null, message: null };
  }
}

async function request<T>(path: string, init?: RequestInit): Promise<T> {
  const response = await fetch(path, { credentials: 'same-origin', ...init });
  const text = await response.text();
  if (!response.ok) {
    const detail = text.trim().length > 0 ? `: ${text}` : '';
    const parsed = response.status === 503 ? parseErrorBody(text) : { code: null, message: null };
    throw new ApiError(`${response.status} ${response.statusText} ${path}${detail}`, response.status, parsed.code, parsed.message);
  }
  return (text.length > 0 ? JSON.parse(text) : undefined) as T;
}

function jsonInit(method: string, body?: unknown): RequestInit {
  return {
    method,
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(body ?? {}),
  };
}

/**
 * Thin typed client for the Task 9 HTTP API. The token travels in the
 * `fleet_token` HttpOnly cookie, so every call is same-origin with credentials
 * and never builds an auth header.
 */
export const api = {
  leaderGuide: (): Promise<LeaderGuide> => request('/api/leader-guide'),
  connections: (): Promise<ConnectedClient[]> => request('/api/connections'),
  connectionsHistory: (limit?: number): Promise<ConnectionHistoryEntry[]> =>
    request(`/api/connections/history${query(limit === undefined ? undefined : { limit })}`),
  connectionsDaily: (days?: number): Promise<ConnectionDailyStat[]> =>
    request(`/api/connections/daily${query(days === undefined ? undefined : { days })}`),
  clearConnectionsHistory: (): Promise<{ ok: boolean }> =>
    request('/api/connections/history', jsonInit('DELETE')),
  health: (): Promise<{ ok: boolean }> => request('/api/health'),

  plans: (): Promise<Plan[]> => request('/api/plans'),
  validateRepository: (repoPath: string): Promise<RepositoryValidation> =>
    request('/api/repositories/validate', jsonInit('POST', { repoPath })),
  createPlan: (body: {
    name: string;
    repoPath: string;
    baseBranch?: string;
    depsMode?: DepsMode;
  }): Promise<Plan> => request('/api/plans', jsonInit('POST', body)),

  tasks: (filter?: { planId?: string; status?: TaskStatus }): Promise<Task[]> =>
    request(`/api/tasks${query(filter)}`),
  createTask: (body: {
    planId: string;
    agent: AgentId;
    account?: string | null;
    title: string;
    brief: string;
    checkCmd?: string;
    commandPolicy?: 'ask' | 'check-only' | 'auto';
    allowedCommands?: string[];
    model?: string;
    reasoningEffort?: string | null;
    depsMode?: DepsMode;
    timeoutMin?: number;
    allowedReadDirs?: string[];
    retryOnQuota?: boolean;
    retryOnCapacity?: boolean;
  }): Promise<Task> => request('/api/tasks', jsonInit('POST', body)),
  task: (id: string): Promise<TaskResult> => request(`/api/tasks/${id}`),
  runs: (id: string): Promise<Run[]> => request(`/api/tasks/${id}/runs`),
  /** Per-(run, model) usage rows for every run of a task. */
  taskModelUsage: (id: string): Promise<RunModelUsage[]> => request(`/api/tasks/${id}/model-usage`),
  /** Batched per-task token totals for the Jobs list. */
  usageSummaries: (taskIds: string[]): Promise<TaskUsageSummary[]> =>
    request(`/api/model-usage?taskIds=${encodeURIComponent(taskIds.join(','))}`),
  /** Batched per-task changed-file summaries for the Jobs list; older servers answer 404. */
  taskFileCounts: (): Promise<TaskFileCountsResponse> => request('/api/tasks/file-counts'),
  /** IN / Cache / OUT split, per-day series and market cost over a calendar-day window (1..365). */
  usageReport: (days: number): Promise<UsageReport> => request(`/api/usage-report${query({ days })}`),
  /** Model catalogue of one CLI; `refresh` bypasses the server's 24h cache. */
  agentModels: (agent: AgentId, refresh = false): Promise<AgentModelList> =>
    request(`/api/agents/${agent}/models${refresh ? '?refresh=1' : ''}`),
  /** Pin, hide or set the manual rate of one model. */
  patchAgentModel: (agent: AgentId, model: string, patch: { pinned?: boolean; hidden?: boolean; rates?: ModelRates | null }): Promise<AgentModel> =>
    request(`/api/agents/${agent}/models/${encodeURIComponent(model)}`, jsonInit('PATCH', patch)),
  /** Every run of every task in one read; older servers answer 404 and the caller falls back to `runs`. */
  allRuns: (): Promise<Run[]> => request('/api/runs'),
  events: (
    runId: string,
    options?: { afterSeq?: number; tail?: number },
  ): Promise<StoredEvent[]> => request(`/api/runs/${runId}/events${query(options)}`),
  diff: (id: string): Promise<DiffResult> => request(`/api/tasks/${id}/diff`),

  wait: (ids: string[], timeoutMs: number, options?: { any?: boolean } | boolean): Promise<TaskResult[]> => {
    const any = typeof options === 'boolean' ? options : options?.any;
    return request('/api/wait', jsonInit('POST', { ids, timeoutMs, ...(typeof any === 'boolean' ? { any } : {}) }));
  },
  retry: (id: string, body: {
    agent?: AgentId;
    account?: string | null;
    note: string;
    commandPolicy?: 'ask' | 'check-only' | 'auto';
    allowedCommands?: string[];
    resumeSession?: boolean;
    model?: string;
    reasoningEffort?: string | null;
    timeoutMin?: number;
    allowedReadDirs?: string[];
    retryOnQuota?: boolean;
    retryOnCapacity?: boolean;
  }): Promise<Run> =>
    request(`/api/tasks/${id}/retry`, jsonInit('POST', body)),
  stop: (id: string): Promise<void> => request(`/api/tasks/${id}/stop`, jsonInit('POST')),
  takeover: (id: string): Promise<void> =>
    request(`/api/tasks/${id}/takeover`, jsonInit('POST')),
  markDone: (id: string): Promise<void> =>
    request(`/api/tasks/${id}/done`, jsonInit('POST')),
  merge: (id: string, options?: { force?: boolean; allowDirtyUnrelated?: boolean }): Promise<MergeResult> =>
    request(
      `/api/tasks/${id}/merge`,
      jsonInit('POST', {
        ...(options?.force ? { force: true } : {}),
        ...(options?.allowDirtyUnrelated ? { allowDirtyUnrelated: true } : {}),
      }),
    ),
  discard: (id: string): Promise<void> =>
    request(`/api/tasks/${id}/discard`, jsonInit('POST')),

  agents: (): Promise<AgentInfo[]> => request('/api/agents'),
  stats: (filter?: {
    repo?: string;
    sinceDays?: number;
  }): Promise<AgentStats[]> => request(`/api/stats${query(filter)}`),

  /** Ranked evaluation table. `all=1` adds models that only have web bench scores. */
  eval: (filter?: EvalFilters): Promise<EvalResponse> =>
    request(`/api/eval${query(filter ? { days: filter.days, category: filter.category, all: filter.all } : undefined)}`),
  /** One model's reviews and daily usage/cost. */
  evalModel: (params: { agent?: string; provider?: string; model: string; days?: number; category?: string }): Promise<EvalDetail> =>
    request(`/api/eval/model${query(params)}`),
  /** Bench scores, optionally for one canonical model. */
  benchScores: (model?: string): Promise<BenchScore[]> => request(`/api/bench-scores${query({ model })}`),
  addBenchScore: (body: BenchInput): Promise<BenchScore> => request('/api/bench-scores', jsonInit('POST', body)),
  reviews: (model?: string): Promise<TaskReview[]> => request(`/api/reviews${query({ model })}`),
  taskReview: (taskId: string, body: { score?: number | null; defects?: number; verdict: 'pass' | 'partial' | 'fail'; category?: string | null; note?: string | null; runId?: string }): Promise<TaskReview> =>
    request(`/api/tasks/${taskId}/review`, jsonInit('POST', body)),

  /** Full pricing/alias/rank-weight file kept by the leader. */
  modelPrices: (): Promise<ModelPrices> => request('/api/model-prices'),
  saveModelPrices: (prices: ModelPrices): Promise<ModelPrices> => request('/api/model-prices', jsonInit('PUT', prices)),

  /** App settings (e.g. startup check toggle). */
  settings: (): Promise<AppSettings> => request('/api/settings'),
  updateSettings: (patch: Partial<AppSettings>): Promise<AppSettings> =>
    request('/api/settings', jsonInit('PATCH', patch)),

  /** Unified fleet CLI status and model catalogue status. */
  fleetStatus: (opts?: { agent?: DashboardAgent; refresh?: boolean }): Promise<FleetStatusResponse> =>
    request(`/api/status${query(opts ? { agent: opts.agent, refresh: opts.refresh ? 1 : undefined } : undefined)}`),
  fleetModels: (opts?: { agent?: DashboardAgent; refresh?: boolean; all?: boolean }): Promise<FleetAgentModelsStatus[]> =>
    request(`/api/models${query(opts ? { agent: opts.agent, refresh: opts.refresh ? 1 : undefined, all: opts.all ? 1 : undefined } : undefined)}`),

  /** Discovered AGY accounts, live check, and desktop account manager launcher. */
  agyAccounts: (): Promise<AgyAccountInfo[]> => request('/api/agy-accounts'),
  checkAgyAccounts: (account?: string): Promise<AgyAccountInfo[]> =>
    request('/api/agy-accounts/check', jsonInit('POST', account ? { account } : {})),
  openAgyAccountManager: (): Promise<{ ok: boolean }> =>
    request('/api/agy-accounts/open-manager', jsonInit('POST', {})),
};

export type Api = typeof api;
