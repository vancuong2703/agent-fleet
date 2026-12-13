import { existsSync, readFileSync, renameSync, statSync, writeFileSync } from 'node:fs';
import { availableParallelism, freemem, totalmem } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import type {
  ModelIdentity,
  ObservabilitySnapshot,
  ProcessResourceSample,
  ResourceSample,
  RunObservation,
  RunResourceSummary,
  SessionAgentUsage,
  SessionModelUsage,
  SessionUsageSummary,
  UsageSummary,
} from '../shared/observability.js';
import type { AgentId, FleetEvent, Run, StoredEvent, Task } from '../shared/types.js';
import { getAdapter } from './adapters/index.js';
import { configuredModel, withMetadata } from './adapters/metadata.js';
import type { Bus } from './bus.js';
import {
  ModelUsageLedger,
  type SerializedModelUsageLedger,
  isGenericModel,
  usageByModel as collectUsageByModel,
  usageByTool as collectUsageByTool,
} from './model-usage.js';
import { dataDir, files } from './paths.js';
import type { Store } from './store.js';

const SAMPLE_INTERVAL_MS = 5_000;
const HISTORY_LIMIT = 120;
const SUMMARY_LIMIT = 5_000;
const MAX_TELEMETRY_BYTES = 2_000_000;

export interface NativeResourceSample extends ResourceSample {
  scope: 'desktop-process-tree';
  processes: ProcessResourceSample[];
}

const record = (value: unknown): Record<string, unknown> | null =>
  value !== null && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : null;
const nonnegative = (value: unknown): value is number => typeof value === 'number' && Number.isFinite(value) && value >= 0;
const percent = (value: unknown): value is number | null => value === null || (nonnegative(value) && value <= 100);
const integer = (value: unknown): value is number => nonnegative(value) && Number.isSafeInteger(value);

/** Treat native telemetry as untrusted local input and reject stale/torn samples. */
export function parseNativeSample(value: unknown, now: number): NativeResourceSample | null {
  const source = record(value);
  if (!source || source.scope !== 'desktop-process-tree' || !nonnegative(source.sampledAt)
    || source.sampledAt < now - 15_000 || source.sampledAt > now + 5_000
    || !percent(source.cpuPercent) || !nonnegative(source.memoryBytes) || !nonnegative(source.peakMemoryBytes)
    || !nonnegative(source.cpuTimeMs) || !integer(source.processCount) || source.processCount > 10_000
    || !Array.isArray(source.processes) || source.processes.length > 10_000) return null;
  for (const field of ['privateMemoryBytes', 'appMemoryBytes', 'agentMemoryBytes']) {
    if (source[field] !== undefined && !nonnegative(source[field])) return null;
  }

  const processes: ProcessResourceSample[] = [];
  const pids = new Set<number>();
  for (const value of source.processes) {
    const entry = record(value);
    if (!entry || !integer(entry.pid) || entry.pid === 0 || pids.has(entry.pid) || !integer(entry.parentPid)
      || typeof entry.name !== 'string' || entry.name.length > 256
      || !nonnegative(entry.cpuTimeMs) || !percent(entry.cpuPercent) || !nonnegative(entry.memoryBytes)
      || (entry.privateMemoryBytes !== undefined && !nonnegative(entry.privateMemoryBytes))
      || (entry.startedAt !== undefined && !nonnegative(entry.startedAt))) return null;
    pids.add(entry.pid);
    processes.push({ pid: entry.pid, parentPid: entry.parentPid, name: entry.name, cpuTimeMs: entry.cpuTimeMs,
      cpuPercent: entry.cpuPercent, memoryBytes: entry.memoryBytes,
      ...(entry.privateMemoryBytes === undefined ? {} : { privateMemoryBytes: entry.privateMemoryBytes as number }),
      ...(entry.startedAt === undefined ? {} : { startedAt: entry.startedAt as number }) });
  }
  let gpu: ResourceSample['gpu'] = null;
  if (source.gpu !== null && source.gpu !== undefined) {
    const rawGpu = record(source.gpu);
    if (!rawGpu || typeof rawGpu.name !== 'string' || rawGpu.name.length > 256 || !percent(rawGpu.utilizationPercent)
      || (rawGpu.memoryBytes !== null && !nonnegative(rawGpu.memoryBytes))
      || (rawGpu.scope !== undefined && rawGpu.scope !== 'system' && rawGpu.scope !== 'desktop-process-tree')) return null;
    gpu = { name: rawGpu.name, utilizationPercent: rawGpu.utilizationPercent, memoryBytes: rawGpu.memoryBytes as number | null,
      ...(rawGpu.scope === undefined ? {} : { scope: rawGpu.scope as 'desktop-process-tree' | 'system' }) };
  }
  return { sampledAt: source.sampledAt, scope: 'desktop-process-tree', cpuPercent: source.cpuPercent,
    memoryBytes: source.memoryBytes, peakMemoryBytes: source.peakMemoryBytes, cpuTimeMs: source.cpuTimeMs,
    ...(source.privateMemoryBytes === undefined ? {} : { privateMemoryBytes: source.privateMemoryBytes as number }),
    ...(source.appMemoryBytes === undefined ? {} : { appMemoryBytes: source.appMemoryBytes as number }),
    ...(source.agentMemoryBytes === undefined ? {} : { agentMemoryBytes: source.agentMemoryBytes as number }),
    processCount: source.processCount, gpu, processes };
}

/** A child belongs to the closest measured run ancestor, never two runs. */
export function attributeProcesses(processes: ProcessResourceSample[], runs: Pick<Run, 'id' | 'pid'>[]): Map<string, ProcessResourceSample[]> {
  const parents = new Map(processes.map((entry) => [entry.pid, entry.parentPid]));
  const owners = new Map(runs.filter((run) => run.pid !== null).map((run) => [run.pid!, run.id]));
  const groups = new Map<string, ProcessResourceSample[]>();
  for (const process of processes) {
    let pid: number | undefined = process.pid;
    const visited = new Set<number>();
    while (pid !== undefined && pid > 0 && !visited.has(pid)) {
      visited.add(pid);
      const owner = owners.get(pid);
      if (owner !== undefined) {
        const entries = groups.get(owner) ?? [];
        entries.push(process);
        groups.set(owner, entries);
        break;
      }
      pid = parents.get(pid);
    }
  }
  return groups;
}

interface RunInfo {
  lastSeq: number;
  activity: string;
  lastEventAt: number | null;
  ledger: ModelUsageLedger;
  /** Historical raw JSON is parsed at most once per run to seed missing metadata. */
  rawSeeded: boolean;
  hasModel: boolean;
  hasUsage: boolean;
}

function emptyInfo(): RunInfo {
  return { lastSeq: 0, activity: 'Chờ agent', lastEventAt: null, ledger: new ModelUsageLedger(), rawSeeded: false, hasModel: false, hasUsage: false };
}

function trackModel(info: RunInfo, event: Extract<FleetEvent, { kind: 'model' }>): void {
  info.ledger.addModel(event.model, event.source === 'configured' ? 'configured' : 'reported', event.provider ?? null);
}

function applyEvent(info: RunInfo, stored: StoredEvent): void {
  if (stored.seq <= info.lastSeq) return;
  info.lastSeq = stored.seq;
  const event = stored.event;
  info.lastEventAt = stored.ts;
  if (event.kind === 'model') { info.hasModel = true; trackModel(info, event); }
  else if (event.kind === 'usage') { info.hasUsage = true; info.ledger.addUsage(event); }
  switch (event.kind) {
    case 'message': info.activity = String(event.text ?? '').slice(0, 300); break;
    case 'command': info.activity = `${event.exitCode === undefined ? 'Chạy' : 'Đã chạy'}: ${String(event.cmd ?? '')}`.slice(0, 300); break;
    case 'file_edit': info.activity = `Sửa tệp: ${String(event.path ?? '')}`.slice(0, 300); break;
    case 'tool': info.activity = `${String(event.name ?? '')} ${String(event.detail ?? '')}`.trim().slice(0, 300); break;
    case 'check': info.activity = `Kiểm tra ${event.passed ? 'PASS' : 'FAIL'}: ${String(event.cmd ?? '')}`.slice(0, 300); break;
    case 'error': info.activity = String(event.text ?? '').slice(0, 300); break;
  }
}

const sumKnown = (values: (number | null)[]): number | null => {
  const known = values.filter((value): value is number => value !== null);
  return known.length > 0 ? known.reduce((sum, value) => sum + value, 0) : null;
};

export function summarizeUsage(planId: string | null, tasks: Task[], observations: RunObservation[]): UsageSummary {
  const measured = observations.flatMap((run) => run.resources ? [run.resources] : []);
  return {
    planId, taskCount: tasks.length, runCount: observations.length,
    completedRuns: observations.filter((run) => !isActiveStatus(run.status)).length,
    inputTokens: sumKnown(observations.map((run) => run.inputTokens)),
    outputTokens: sumKnown(observations.map((run) => run.outputTokens)),
    costUsd: sumKnown(observations.map((run) => run.costUsd)), credits: sumKnown(observations.map((run) => run.credits)),
    reportedCredits: sumKnown(observations.map((run) => run.reportedCredits)),
    coverage: {
      tokenRuns: observations.filter((run) => run.inputTokens !== null || run.outputTokens !== null).length,
      costRuns: observations.filter((run) => run.costUsd !== null).length,
      creditRuns: observations.filter((run) => run.credits !== null).length, totalRuns: observations.length,
    },
    resources: {
      measuredRuns: measured.length,
      peakMemoryBytes: measured.length ? Math.max(...measured.map((run) => run.peakMemoryBytes)) : null,
      observedCpuTimeMs: sumKnown(measured.map((run) => run.observedCpuTimeMs)),
    },
  };
}

const ACTIVE_STATUSES = ['running', 'queued', 'taken_over'] as const;
const isActiveStatus = (status: Run['status']): boolean => (ACTIVE_STATUSES as readonly string[]).includes(status);

interface LogFingerprint {
  exists: boolean;
  size: number;
  mtimeMs: number;
}

function logFingerprint(runId: string): LogFingerprint {
  try {
    const st = statSync(files.logReadOnly(runId));
    return { exists: true, size: st.size, mtimeMs: st.mtimeMs };
  } catch {
    return { exists: false, size: 0, mtimeMs: 0 };
  }
}

interface CachedRunEntry {
  size: number;
  mtimeMs: number;
  lastSeq: number;
  activity: string;
  lastEventAt: number | null;
  hasModel: boolean;
  hasUsage: boolean;
  ledger: SerializedModelUsageLedger;
}

interface RunCachePersistence {
  version: 1;
  runs: Record<string, CachedRunEntry>;
}

interface SessionTokenBucket {
  inputTokens: number | null;
  cachedInputTokens: number | null;
  outputTokens: number | null;
  reasoningTokens: number | null;
}

const emptyTokenBucket = (): SessionTokenBucket => ({
  inputTokens: null,
  cachedInputTokens: null,
  outputTokens: null,
  reasoningTokens: null,
});

const addNullable = (current: number | null, delta: number | null): number | null =>
  delta === null ? current : (current ?? 0) + delta;

function addTokens(bucket: SessionTokenBucket, delta: Partial<SessionTokenBucket>): void {
  if (delta.inputTokens !== undefined) bucket.inputTokens = addNullable(bucket.inputTokens, delta.inputTokens);
  if (delta.cachedInputTokens !== undefined) bucket.cachedInputTokens = addNullable(bucket.cachedInputTokens, delta.cachedInputTokens);
  if (delta.outputTokens !== undefined) bucket.outputTokens = addNullable(bucket.outputTokens, delta.outputTokens);
  if (delta.reasoningTokens !== undefined) bucket.reasoningTokens = addNullable(bucket.reasoningTokens, delta.reasoningTokens);
}

const computeTotalTokens = (inputTokens: number | null, outputTokens: number | null): number | null =>
  inputTokens !== null || outputTokens !== null ? (inputTokens ?? 0) + (outputTokens ?? 0) : null;

interface PersistedRun extends RunResourceSummary { processCpu: Record<string, number> }
interface Persistence { version: 1; history: ResourceSample[]; runs: PersistedRun[] }

/** One sampler per server, with bounded history and incremental event aggregation. */
export class Observability {
  private readonly directory: string;
  private readonly startedAt: number;
  private readonly summaries = new Map<string, PersistedRun>();
  private readonly info = new Map<string, RunInfo>();
  private readonly runCache = new Map<string, CachedRunEntry>();
  private runCacheDirty = false;
  private closed = false;
  private warming: Promise<void> | null = null;
  private history: ResourceSample[] = [];
  private latest: ResourceSample | null = null;
  private timer: ReturnType<typeof setInterval> | undefined;
  private off: (() => void) | undefined;
  private lastPersistAt = 0;
  private previousCpu = process.cpuUsage();
  private previousCpuAt = Date.now();
  private peakServerMemory = 0;
  private configuredModels = new Map<string, string>();
  private readonly version: string;

  constructor(private readonly store: Store, private readonly bus: Bus, directory?: string, startedAt?: number) {
    this.directory = directory ?? dataDir();
    this.startedAt = startedAt ?? Date.now();
    try { this.version = String(JSON.parse(readFileSync(fileURLToPath(new URL('../package.json', import.meta.url)), 'utf8')).version); }
    catch { this.version = '2.7.79'; }
    this.restore();
  }

  start(): void {
    if (this.timer) return;
    this.off = this.bus.on((message) => {
      if (message.type !== 'event') return;
      const info = this.ensureInfo(message.stored.runId);
      applyEvent(info, message.stored);
    });
    this.sample();
    this.timer = setInterval(() => this.sample(), SAMPLE_INTERVAL_MS);
    this.timer.unref();
  }

  close(): void {
    this.closed = true;
    clearInterval(this.timer);
    this.timer = undefined;
    this.off?.();
    this.off = undefined;
    this.persist();
  }

  private buildNotes(resource: ResourceSample): string[] {
    return [
      resource.scope === 'desktop-process-tree' ? 'CPU/RAM bao gồm cửa sổ desktop, server và các tiến trình con đang đo.' : 'CPU/RAM hiện chỉ đo server Node; mở app desktop để đo cả cây tiến trình.',
      'Token, USD và credit chỉ cộng số liệu agent báo; thiếu dữ liệu được giữ là chưa rõ. Không quy đổi credit thuê bao từ USD/token.',
      'Tài nguyên theo run được lấy mẫu mỗi 5 giây; tiến trình tồn tại ngắn giữa hai mẫu có thể không được ghi nhận. RAM là working set, không phải tổng RAM tiêu thụ theo thời gian.',
      ...(resource.gpu === null ? ['GPU chưa có nguồn đo khả dụng; không suy diễn mức sử dụng GPU từ CPU hoặc agent.'] : []),
      ...(resource.gpu?.scope === 'system' ? ['GPU là mức sử dụng toàn thiết bị trên máy, bao gồm các ứng dụng khác; không quy cho Fleet hoặc một run cụ thể.'] : []),
      ...(resource.gpu?.scope === 'desktop-process-tree' ? ['GPU desktop lấy từ bộ đếm Windows của các tiến trình Fleet: phần trăm là engine bận nhất, không cộng các engine; bộ nhớ là dedicated GPU memory của các tiến trình được đo.'] : []),
    ];
  }

  snapshot(planId?: string, options?: { lite?: boolean }): ObservabilitySnapshot {
    const now = Date.now();
    if (!this.latest || now - this.latest.sampledAt >= SAMPLE_INTERVAL_MS) this.sample();
    const resource = this.latest!;
    const app = {
      version: this.version,
      platform: process.platform,
      nodeVersion: process.versions.node,
      uptimeMs: Math.floor(process.uptime() * 1_000),
      desktop: resource.scope === 'desktop-process-tree',
    };
    const system = {
      totalMemoryBytes: totalmem(),
      usedMemoryBytes: totalmem() - freemem(),
      logicalCpuCount: availableParallelism(),
    };
    const notes = this.buildNotes(resource);
    const allRuns = this.store.listRuns();

    if (options?.lite) {
      const taskIds = planId !== undefined
        ? new Set(this.store.listTasks().filter((task) => task.planId === planId).map((task) => task.id))
        : null;
      const activeRunCandidates = allRuns.filter((run) => isActiveStatus(run.status));
      let refreshedConfig = false;
      if (activeRunCandidates.length > 0) {
        this.refreshConfiguredModels();
        refreshedConfig = true;
      }
      const allActiveObservations = activeRunCandidates.map((run) => this.observeRun(run, now));
      const activeById = new Map(allActiveObservations.map((obs) => [obs.runId, obs]));
      const activeRuns = taskIds ? allActiveObservations.filter((run) => taskIds.has(run.taskId)) : allActiveObservations;
      const session = this.summarizeSessionRuns(allRuns, now, (run) => {
        const cached = activeById.get(run.id);
        if (cached) return cached;
        if (!refreshedConfig) {
          this.refreshConfiguredModels();
          refreshedConfig = true;
        }
        return this.observeRun(run, now);
      });
      if (this.runCacheDirty) this.persistRunCache();
      return {
        sampledAt: now,
        app,
        resource,
        history: [],
        system,
        usage: summarizeUsage(planId ?? null, [], []),
        plans: [],
        runs: activeRuns,
        activeJobs: activeRuns,
        usageByTool: [],
        usageByModel: [],
        session,
        notes,
      };
    }

    const allTasks = this.store.listTasks();
    this.refreshConfiguredModels();
    const allObservations = allRuns.map((run) => this.observeRun(run, now));
    const tasks = allTasks.filter((task) => planId === undefined || task.planId === planId);
    const taskIds = new Set(tasks.map((task) => task.id));
    const runs = allObservations.filter((run) => taskIds.has(run.taskId));
    const plans = this.store.listPlans().map((plan) => {
      const planTasks = allTasks.filter((task) => task.planId === plan.id);
      const ids = new Set(planTasks.map((task) => task.id));
      return summarizeUsage(plan.id, planTasks, allObservations.filter((run) => ids.has(run.taskId)));
    });
    const result: ObservabilitySnapshot = {
      sampledAt: now,
      app,
      resource,
      history: this.history.slice(),
      system,
      usage: summarizeUsage(planId ?? null, tasks, runs),
      plans,
      runs,
      activeJobs: runs.filter((run) => isActiveStatus(run.status)),
      usageByTool: collectUsageByTool(runs),
      usageByModel: collectUsageByModel(runs),
      session: this.computeSessionUsage(allRuns, allObservations, now),
      notes,
    };
    if (this.runCacheDirty) this.persistRunCache();
    return result;
  }

  async snapshotAsync(planId?: string, options?: { lite?: boolean }): Promise<ObservabilitySnapshot> {
    if (!options?.lite) {
      await this.warmRuns(this.store.listRuns());
      if (this.runCacheDirty) this.persistRunCache();
    }
    return this.snapshot(planId, options);
  }

  warmInBackground(): Promise<void> {
    if (this.closed) return Promise.resolve();
    if (this.warming) return this.warming;
    let current: Promise<void> | null = null;
    current = this.warmRuns(this.store.listRuns()).finally(() => {
      if (this.warming === current) this.warming = null;
    });
    this.warming = current;
    return current;
  }

  sessionSummary(now = Date.now()): SessionUsageSummary {
    let refreshedConfig = false;
    return this.summarizeSessionRuns(this.store.listRuns(), now, (run) => {
      if (!refreshedConfig) {
        this.refreshConfiguredModels();
        refreshedConfig = true;
      }
      return this.observeRun(run, now);
    });
  }

  private async warmRuns(runs: Run[]): Promise<void> {
    let diskScans = 0;
    for (const run of runs) {
      if (this.closed) return;
      if (this.info.has(run.id)) continue;
      const { scannedFromDisk } = this.ensureRunInfoWithOrigin(run);
      if (scannedFromDisk) {
        diskScans++;
        if (diskScans % 8 === 0) {
          await new Promise<void>((resolve) => setImmediate(resolve));
          if (this.closed) return;
        }
      }
    }
    if (!this.closed && this.runCacheDirty) this.persistRunCache();
  }

  private computeSessionUsage(allRuns: Run[], allObservations: RunObservation[], now: number): SessionUsageSummary {
    const observationByRun = new Map(allObservations.map((obs) => [obs.runId, obs]));
    return this.summarizeSessionRuns(allRuns, now, (run) => observationByRun.get(run.id));
  }

  private summarizeSessionRuns(
    allRuns: Run[],
    now: number,
    getObservation: (run: Run) => RunObservation | undefined,
  ): SessionUsageSummary {
    const sessionRuns = allRuns.filter((run) => {
      const ts = run.startedAt ?? run.endedAt;
      return (ts !== null && ts >= this.startedAt) || isActiveStatus(run.status);
    });
    const total = emptyTokenBucket();
    const byAgentMap = new Map<AgentId, SessionTokenBucket & { agent: AgentId; runCount: number; activeRunCount: number }>();
    const byModelMap = new Map<string, SessionTokenBucket & { agent: AgentId; model: string; runCount: number }>();
    let activeRunCount = 0;
    let tokenRuns = 0;

    const ensureAgent = (agent: AgentId) => {
      let entry = byAgentMap.get(agent);
      if (!entry) {
        entry = { ...emptyTokenBucket(), agent, runCount: 0, activeRunCount: 0 };
        byAgentMap.set(agent, entry);
      }
      return entry;
    };

    const ensureModel = (agent: AgentId, model: string) => {
      const key = `${agent}\0${model}`;
      let entry = byModelMap.get(key);
      if (!entry) {
        entry = { ...emptyTokenBucket(), agent, model, runCount: 0 };
        byModelMap.set(key, entry);
      }
      return { key, entry };
    };

    for (const run of sessionRuns) {
      const active = isActiveStatus(run.status);
      if (active) activeRunCount++;
      const agentEntry = ensureAgent(run.agent);
      agentEntry.runCount++;
      if (active) agentEntry.activeRunCount++;

      const usageRows = typeof this.store.listModelUsage === 'function'
        ? this.store.listModelUsage({ runId: run.id })
        : [];
      if (usageRows.length > 0) {
        const seenModels = new Set<string>();
        let runHasTokens = false;
        for (const row of usageRows) {
          addTokens(total, row);
          addTokens(agentEntry, row);
          const { key, entry: modelEntry } = ensureModel(row.agent, row.model);
          if (!seenModels.has(key)) {
            seenModels.add(key);
            modelEntry.runCount++;
          }
          addTokens(modelEntry, row);
          if (row.inputTokens !== null || row.outputTokens !== null) runHasTokens = true;
        }
        if (runHasTokens) tokenRuns++;
        continue;
      }

      const obs = getObservation(run);
      if (!obs) continue;
      addTokens(total, { inputTokens: obs.inputTokens, outputTokens: obs.outputTokens });
      addTokens(agentEntry, { inputTokens: obs.inputTokens, outputTokens: obs.outputTokens });
      const { entry: modelEntry } = ensureModel(run.agent, obs.model ?? 'unknown');
      modelEntry.runCount++;
      addTokens(modelEntry, { inputTokens: obs.inputTokens, outputTokens: obs.outputTokens });
      if (obs.inputTokens !== null || obs.outputTokens !== null) tokenRuns++;
    }

    const totalTokens = computeTotalTokens(total.inputTokens, total.outputTokens);
    const tokensPerRun = tokenRuns > 0 && totalTokens !== null ? Math.round(totalTokens / tokenRuns) : null;
    const byAgent: SessionAgentUsage[] = [...byAgentMap.values()]
      .map((entry) => ({ ...entry, totalTokens: computeTotalTokens(entry.inputTokens, entry.outputTokens) }))
      .sort((a, b) => (b.totalTokens ?? -1) - (a.totalTokens ?? -1) || a.agent.localeCompare(b.agent));
    const byModel: SessionModelUsage[] = [...byModelMap.values()]
      .map((entry) => ({ ...entry, totalTokens: computeTotalTokens(entry.inputTokens, entry.outputTokens) }))
      .sort((a, b) => (b.totalTokens ?? -1) - (a.totalTokens ?? -1) || a.model.localeCompare(b.model) || a.agent.localeCompare(b.agent));

    return {
      startedAt: this.startedAt,
      uptimeMs: Math.max(0, now - this.startedAt),
      runCount: sessionRuns.length,
      activeRunCount,
      completedRunCount: sessionRuns.length - activeRunCount,
      ...total,
      totalTokens,
      tokensPerRun,
      byAgent,
      byModel,
    };
  }

  private ensureInfo(runId: string): RunInfo {
    let info = this.info.get(runId);
    if (info) return info;
    info = emptyInfo();
    this.info.set(runId, info);
    for (const event of this.historyEvents(runId)) applyEvent(info, event);
    return info;
  }

  private historyEvents(runId: string): Iterable<StoredEvent> {
    return this.store.iterateEvents?.(runId) ?? this.store.readEvents(runId);
  }

  private applyRawMetadata(
    info: RunInfo,
    agent: AgentId,
    rawEntries: ReadonlyArray<{ text: string; stream: 'stdout' | 'stderr' }>,
  ): void {
    const hadModel = info.hasModel;
    const hadUsage = info.hasUsage;
    if (hadModel && hadUsage) return;
    const parse = withMetadata(getAdapter(agent).createParser(), agent);
    for (const raw of rawEntries) {
      for (const event of parse(raw.text, raw.stream)) {
        if (event.kind === 'model' && !hadModel) {
          trackModel(info, event);
          info.hasModel = true;
        } else if (event.kind === 'usage' && !hadUsage) {
          info.ledger.addUsage(event);
          info.hasUsage = true;
        }
      }
    }
  }

  private seedRawOnce(info: RunInfo, run: Run): void {
    const rawEntries: Array<{ text: string; stream: 'stdout' | 'stderr' }> = [];
    for (const entry of this.historyEvents(run.id)) {
      if (entry.event.kind === 'raw') {
        rawEntries.push({ text: entry.event.text, stream: entry.event.stream });
      }
    }
    if (rawEntries.length > 0) {
      this.applyRawMetadata(info, run.agent, rawEntries);
    }
  }

  /**
   * Build or return cached RunInfo in a single pass over historyEvents,
   * falling back to persisted runCache for settled runs when the JSONL
   * fingerprint is unchanged.
   */
  private ensureRunInfo(run: Run): RunInfo {
    return this.ensureRunInfoWithOrigin(run).info;
  }

  private ensureRunInfoWithOrigin(run: Run): { info: RunInfo; scannedFromDisk: boolean } {
    const existing = this.info.get(run.id);
    if (existing) {
      if (existing.rawSeeded) return { info: existing, scannedFromDisk: false };
      existing.rawSeeded = true;
      let scanned = false;
      if (!existing.hasModel || !existing.hasUsage) {
        this.seedRawOnce(existing, run);
        scanned = true;
      }
      return { info: existing, scannedFromDisk: scanned };
    }

    const settled = !isActiveStatus(run.status);
    const fp = settled ? logFingerprint(run.id) : { exists: false, size: 0, mtimeMs: 0 };
    if (settled && fp.exists) {
      const cached = this.runCache.get(run.id);
      if (cached && cached.size === fp.size && cached.mtimeMs === fp.mtimeMs) {
        const ledger = ModelUsageLedger.fromJSON(cached.ledger);
        if (ledger) {
          const info: RunInfo = {
            lastSeq: cached.lastSeq,
            activity: cached.activity,
            lastEventAt: cached.lastEventAt,
            ledger,
            rawSeeded: true,
            hasModel: cached.hasModel,
            hasUsage: cached.hasUsage,
          };
          this.info.set(run.id, info);
          return { info, scannedFromDisk: false };
        }
      }
    }

    const info = emptyInfo();
    this.info.set(run.id, info);
    let rawEntries: Array<{ text: string; stream: 'stdout' | 'stderr' }> = [];
    for (const entry of this.historyEvents(run.id)) {
      applyEvent(info, entry);
      if ((!info.hasModel || !info.hasUsage) && entry.event.kind === 'raw') {
        rawEntries.push({ text: entry.event.text, stream: entry.event.stream });
      } else if (info.hasModel && info.hasUsage && rawEntries.length > 0) {
        rawEntries = [];
      }
    }
    if ((!info.hasModel || !info.hasUsage) && rawEntries.length > 0) {
      this.applyRawMetadata(info, run.agent, rawEntries);
    }
    info.rawSeeded = true;

    if (settled && fp.exists) {
      this.cacheRun(run.id, fp, info);
    }
    return { info, scannedFromDisk: true };
  }

  private cacheRun(runId: string, fp: LogFingerprint, info: RunInfo): void {
    const entry: CachedRunEntry = {
      size: fp.size,
      mtimeMs: fp.mtimeMs,
      lastSeq: info.lastSeq,
      activity: info.activity,
      lastEventAt: info.lastEventAt,
      hasModel: info.hasModel,
      hasUsage: info.hasUsage,
      ledger: info.ledger.toJSON(),
    };
    this.runCache.delete(runId);
    this.runCache.set(runId, entry);
    while (this.runCache.size > SUMMARY_LIMIT) {
      this.runCache.delete(this.runCache.keys().next().value!);
    }
    this.runCacheDirty = true;
  }

  private refreshConfiguredModels(): void {
    this.configuredModels.clear();
    try {
      const config = JSON.parse(readFileSync(path.join(this.directory, 'fleet.config.json'), 'utf8')) as {
        agents?: Record<string, { extraArgs?: unknown }>;
      };
      for (const [agent, entry] of Object.entries(config.agents ?? {})) {
        const args = entry.extraArgs;
        if (!Array.isArray(args)) continue;
        const model = configuredModel(args.filter((value): value is string => typeof value === 'string'));
        if (model !== null) this.configuredModels.set(agent, model);
      }
    } catch { /* No configured model is not an error. */ }
  }

  private observeRun(run: Run, now: number): RunObservation {
    const info = this.ensureRunInfo(run);
    // Current config is not evidence of which model an old finished run used.
    const reportedModels = info.ledger.models();
    const configured = reportedModels.length === 0 && ['queued', 'running'].includes(run.status) ? this.configuredModels.get(run.agent) ?? null : null;
    const models: ModelIdentity[] = configured
      ? [...reportedModels, { name: configured, provider: null, source: 'configured', generic: isGenericModel(configured) }]
      : reportedModels;
    const primary = info.ledger.primary();
    const totals = info.ledger.totals({ inputTokens: run.inputTokens, outputTokens: run.outputTokens, costUsd: run.costUsd });
    const summary = this.summaries.get(run.id);
    const { processCpu: _private, ...resources } = summary ?? { processCpu: {} };
    return {
      taskId: run.taskId, runId: run.id, agent: run.agent, status: run.status,
      model: primary?.name ?? configured, modelSource: primary ? primary.source : configured ? 'configured' : 'unknown',
      models,
      currentActivity: info.activity, lastEventAt: info.lastEventAt,
      silentForMs: run.status === 'running' ? Math.max(0, now - (info.lastEventAt ?? run.startedAt ?? now)) : null,
      inputTokens: totals.inputTokens, outputTokens: totals.outputTokens, costUsd: totals.costUsd,
      credits: totals.credits, reportedCredits: totals.reportedCredits,
      usageByModel: info.ledger.rows(run.agent, totals),
      resources: summary ? resources as RunResourceSummary : null,
    };
  }

  private sample(): void {
    const now = Date.now();
    let native: NativeResourceSample | null = null;
    try {
      const file = path.join(this.directory, 'resources.json');
      if (existsSync(file) && statSync(file).size <= MAX_TELEMETRY_BYTES) native = parseNativeSample(JSON.parse(readFileSync(file, 'utf8')), now);
    } catch { /* Atomic replacement or an unavailable desktop falls back to server metrics. */ }
    const currentCpu = process.cpuUsage();
    const elapsedMs = now - this.previousCpuAt;
    const cpuDeltaMs = (currentCpu.user + currentCpu.system - this.previousCpu.user - this.previousCpu.system) / 1_000;
    const memoryBytes = process.memoryUsage().rss;
    this.peakServerMemory = Math.max(this.peakServerMemory, memoryBytes);
    const sample: ResourceSample = native ? (({ processes, ...sample }) => ({ ...sample,
      topProcesses: [...processes].sort((a, b) => (b.privateMemoryBytes ?? b.memoryBytes) - (a.privateMemoryBytes ?? a.memoryBytes)).slice(0, 3),
    }))(native) : {
      sampledAt: now, scope: 'server-only', cpuPercent: elapsedMs > 0 ? Math.min(100, Math.max(0, cpuDeltaMs / elapsedMs / availableParallelism() * 100)) : null,
      memoryBytes, peakMemoryBytes: this.peakServerMemory, cpuTimeMs: (currentCpu.user + currentCpu.system) / 1_000,
      processCount: 1, gpu: null,
    };
    this.previousCpu = currentCpu;
    this.previousCpuAt = now;
    const newSample = this.latest?.scope !== sample.scope || this.latest.sampledAt !== sample.sampledAt;
    this.latest = sample;
    if (newSample) {
      this.history = [...this.history, sample].filter((entry) => entry.sampledAt >= now - HISTORY_LIMIT * SAMPLE_INTERVAL_MS).slice(-HISTORY_LIMIT);
      if (native) this.measureRuns(native);
    }
    if (now - this.lastPersistAt >= 30_000) this.persist();
  }

  private measureRuns(sample: NativeResourceSample): void {
    const activeRuns = this.store.listRuns().filter((run) => ['running', 'taken_over'].includes(run.status) && run.pid !== null);
    const activeIds = new Set(activeRuns.map((run) => run.id));
    for (const [runId, summary] of this.summaries) {
      if (!activeIds.has(runId)) summary.processCpu = {};
    }
    const groups = attributeProcesses(sample.processes, activeRuns);
    for (const [runId, processes] of groups) {
      const summary = this.summaries.get(runId) ?? {
        runId, samples: 0, firstSampledAt: sample.sampledAt, lastSampledAt: 0,
        peakMemoryBytes: 0, peakCpuPercent: null, observedCpuTimeMs: 0, processCpu: {},
      };
      if (summary.lastSampledAt >= sample.sampledAt) continue;
      summary.samples++;
      summary.lastSampledAt = sample.sampledAt;
      summary.peakMemoryBytes = Math.max(summary.peakMemoryBytes, processes.reduce((sum, process) => sum + process.memoryBytes, 0));
      const knownCpu = processes.map((process) => process.cpuPercent).filter((value): value is number => value !== null);
      if (knownCpu.length) summary.peakCpuPercent = Math.max(summary.peakCpuPercent ?? 0, Math.min(100, knownCpu.reduce((sum, value) => sum + value, 0)));
      let knownProcessCount = Object.keys(summary.processCpu).length;
      for (const process of processes) {
        const key = `${process.pid}:${process.startedAt ?? process.name}`;
        if (!(key in summary.processCpu)) {
          if (knownProcessCount >= 2_000) continue;
          knownProcessCount++;
        }
        const previous = summary.processCpu[key] ?? 0;
        summary.observedCpuTimeMs += Math.max(0, process.cpuTimeMs - previous);
        summary.processCpu[key] = Math.max(previous, process.cpuTimeMs);
      }
      this.summaries.set(runId, summary);
    }
    while (this.summaries.size > SUMMARY_LIMIT) this.summaries.delete(this.summaries.keys().next().value!);
  }

  private restore(): void {
    this.restoreSummaries();
    this.restoreRunCache();
  }

  private restoreSummaries(): void {
    try {
      const file = path.join(this.directory, 'observability.json');
      if (!existsSync(file) || statSync(file).size > 10_000_000) return;
      const saved = JSON.parse(readFileSync(file, 'utf8')) as Persistence;
      if (saved.version !== 1 || !Array.isArray(saved.runs)) return;
      // History restarts with the server; lifetime run summaries remain available.
      for (const summary of saved.runs.slice(-SUMMARY_LIMIT)) {
        if (typeof summary.runId !== 'string' || !integer(summary.samples) || !nonnegative(summary.peakMemoryBytes)
          || !nonnegative(summary.observedCpuTimeMs) || !nonnegative(summary.firstSampledAt) || !nonnegative(summary.lastSampledAt)
          || !percent(summary.peakCpuPercent) || !record(summary.processCpu)) continue;
        const entries = Object.entries(summary.processCpu);
        if (entries.length > 10_000 || entries.some(([key, value]) => key.length > 512 || !nonnegative(value))) continue;
        this.summaries.set(summary.runId, summary);
      }
    } catch { /* A corrupt optional metrics file must never prevent startup. */ }
  }

  private restoreRunCache(): void {
    try {
      const file = path.join(this.directory, 'observability-node-run-cache.json');
      if (!existsSync(file) || statSync(file).size > 25_000_000) return;
      const saved = JSON.parse(readFileSync(file, 'utf8')) as RunCachePersistence;
      const runs = saved && saved.version === 1 ? record(saved.runs) : null;
      if (!runs) return;
      for (const [runId, rawEntry] of Object.entries(runs).slice(-SUMMARY_LIMIT)) {
        const entry = record(rawEntry);
        if (
          !entry
          || !nonnegative(entry.size)
          || !nonnegative(entry.mtimeMs)
          || !integer(entry.lastSeq)
          || typeof entry.activity !== 'string'
          || (entry.lastEventAt !== null && !nonnegative(entry.lastEventAt))
          || typeof entry.hasModel !== 'boolean'
          || typeof entry.hasUsage !== 'boolean'
          || !ModelUsageLedger.fromJSON(entry.ledger)
        ) {
          continue;
        }
        this.runCache.set(runId, {
          size: entry.size,
          mtimeMs: entry.mtimeMs,
          lastSeq: entry.lastSeq,
          activity: entry.activity.slice(0, 300),
          lastEventAt: entry.lastEventAt,
          hasModel: entry.hasModel,
          hasUsage: entry.hasUsage,
          ledger: entry.ledger as SerializedModelUsageLedger,
        });
      }
    } catch { /* A corrupt optional run cache must never prevent startup. */ }
  }

  private persist(): void {
    try {
      const file = path.join(this.directory, 'observability.json');
      const saved: Persistence = { version: 1, history: [], runs: [...this.summaries.values()] };
      const temporary = `${file}.${process.pid}.tmp`;
      writeFileSync(temporary, JSON.stringify(saved), 'utf8');
      renameSync(temporary, file);
      this.lastPersistAt = Date.now();
    } catch { /* Disk-full/read-only metrics storage does not interrupt an agent run. */ }
    if (this.runCacheDirty) this.persistRunCache();
  }

  private persistRunCache(): void {
    if (!this.runCacheDirty) return;
    try {
      const file = path.join(this.directory, 'observability-node-run-cache.json');
      const saved: RunCachePersistence = { version: 1, runs: Object.fromEntries(this.runCache) };
      const temporary = `${file}.${process.pid}.tmp`;
      writeFileSync(temporary, JSON.stringify(saved), 'utf8');
      renameSync(temporary, file);
      this.runCacheDirty = false;
    } catch { /* Disk-full/read-only metrics storage does not interrupt an agent run. */ }
  }
}
