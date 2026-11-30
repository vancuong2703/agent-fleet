import { copyFileSync, mkdirSync, readFileSync, renameSync, unlinkSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import type {
  ConnectedClient,
  ConnectedToolId,
  ConnectionDailyStat,
  ConnectionDailyToolStat,
  ConnectionHistoryEntry,
} from '../shared/connections.js';
import type { Plan } from '../shared/types.js';
import { isAlive } from './process.js';
import { usageDay } from './usage-recorder.js';

const MAX_CONNECTIONS = 50;
const MAX_HISTORY = 200;
const MAX_DAILY_DAYS = 90;
const MAX_DAILY_PROJECTS = 15;
const MAX_DAILY_SEEN_IDS = 500;
const SESSION_IDLE_MS = 30 * 60_000;

const KNOWN_TOOLS: ReadonlySet<ConnectedToolId> = new Set([
  'agy',
  'codex',
  'qodercli',
  'opencode',
  'dsh',
  'claude',
  'powershell',
  'unknown',
]);

const DEFAULT_TOOL_NAMES: Record<ConnectedToolId, string> = {
  agy: 'Antigravity CLI',
  codex: 'Codex CLI',
  qodercli: 'Qoder CLI',
  opencode: 'OpenCode',
  dsh: 'DeepSeek Harness',
  claude: 'Claude Code',
  powershell: 'PowerShell / Terminal',
  unknown: 'Fleet CLI',
};

interface PersistedDailyTool {
  toolName: string;
  sessions: number;
  requests: number;
}

interface PersistedDailyBucket {
  sessions: number;
  requests: number;
  firstSeenAt: number | null;
  lastSeenAt: number | null;
  tools: Record<string, PersistedDailyTool>;
  projects: string[];
  seenEntryIds: string[];
}

interface ConnectionHistoryFile {
  version: 1;
  entries: ConnectionHistoryEntry[];
  daily?: Record<string, PersistedDailyBucket>;
}

export interface ConnectionRegistryOptions {
  historyPath?: string;
  instanceId?: string;
  now?: () => number;
  isProcessAlive?: (pid: number) => boolean;
}

function getHeader(
  headers: Record<string, string | string[] | undefined>,
  name: string,
): string | undefined {
  const value = headers[name.toLowerCase()];
  if (Array.isArray(value)) return value[0];
  return typeof value === 'string' ? value : undefined;
}

function safeDecode(value: string | undefined): string | null {
  if (!value) return null;
  try {
    return decodeURIComponent(value);
  } catch {
    return value;
  }
}

function parsePositiveInt(value: string | undefined): number | null {
  if (!value) return null;
  const num = Number(value.trim());
  return Number.isInteger(num) && num > 0 ? num : null;
}

function normalizeToolId(raw: string | undefined): ConnectedToolId {
  if (!raw) return 'unknown';
  const lower = raw.trim().toLowerCase();
  return KNOWN_TOOLS.has(lower as ConnectedToolId) ? (lower as ConnectedToolId) : 'unknown';
}

function trimTrailingSlashes(norm: string): string {
  if (norm === '/' || /^[A-Za-z]:\/$/.test(norm)) return norm;
  const trimmed = norm.replace(/\/+$/, '');
  if (/^[A-Za-z]:$/.test(trimmed) && norm.includes('/')) {
    return `${trimmed}/`;
  }
  return trimmed || '/';
}

function normalizePathSlashes(raw: string): string {
  return trimTrailingSlashes(raw.trim().replace(/\\/g, '/'));
}

function normalizeCwdKey(raw: string | null | undefined): string {
  if (!raw) return 'global';
  const clean = raw.trim();
  if (!clean) return 'global';
  return normalizePathSlashes(clean).toLowerCase();
}

function pathBasename(normPath: string): string | null {
  if (!normPath || normPath === '/' || /^[A-Za-z]:\/?$/.test(normPath)) {
    return null;
  }
  const idx = normPath.lastIndexOf('/');
  const base = idx >= 0 ? normPath.slice(idx + 1) : normPath;
  return base && !/^[A-Za-z]:$/.test(base) ? base : null;
}

/**
 * Resolves a human-friendly project name from a working directory and known plans.
 * Matches direct plan repo roots, nested subdirs, worktree paths, or falls back to
 * the directory basename (returning `null` for empty strings or bare drive roots).
 */
export function resolveProjectName(
  cwd: string | null,
  plans: readonly Pick<Plan, 'name' | 'repoPath'>[],
): string | null {
  if (!cwd) return null;
  const clean = cwd.trim();
  if (!clean) return null;

  const normCwd = normalizePathSlashes(clean);
  const normCwdLower = normCwd.toLowerCase();

  for (const plan of plans) {
    const rawRepo = plan.repoPath.trim();
    if (!rawRepo) continue;
    const normPlan = normalizePathSlashes(rawRepo);
    const planLower = normPlan.toLowerCase();
    const prefix = planLower.endsWith('/') ? planLower : `${planLower}/`;
    if (normCwdLower === planLower || normCwdLower.startsWith(prefix)) {
      return pathBasename(normPlan) ?? (plan.name.trim() || null);
    }
  }

  const segments = normCwd.split('/');
  const wtIndex = segments.findIndex((segment) => segment.toLowerCase() === 'worktrees');
  if (wtIndex >= 0 && wtIndex + 1 < segments.length) {
    const repoSegment = segments[wtIndex + 1];
    if (repoSegment) {
      for (const plan of plans) {
        const rawRepo = plan.repoPath.trim();
        if (!rawRepo) continue;
        const planBase = pathBasename(normalizePathSlashes(rawRepo));
        if (planBase && planBase.toLowerCase() === repoSegment.toLowerCase()) {
          return planBase;
        }
      }
      return repoSegment;
    }
  }

  return pathBasename(normCwd);
}

function calendarDayOffset(baseMs: number, offsetDays: number): string {
  const date = new Date(baseMs);
  date.setHours(12, 0, 0, 0);
  date.setDate(date.getDate() + offsetDays);
  return usageDay(date.getTime());
}

function isValidDayKey(day: string): boolean {
  return /^\d{4}-\d{2}-\d{2}$/.test(day);
}

function sortHistory(entries: ConnectionHistoryEntry[]): void {
  entries.sort((a, b) =>
    b.lastSeenAt - a.lastSeenAt
    || b.connectedAt - a.connectedAt
    || b.id.localeCompare(a.id),
  );
}

function sanitizeHistoryEntry(raw: unknown): ConnectionHistoryEntry | null {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null;
  const item = raw as Record<string, unknown>;
  if (typeof item.id !== 'string' || !item.id) return null;
  if (typeof item.connectedAt !== 'number' || !Number.isFinite(item.connectedAt)) return null;
  if (typeof item.lastSeenAt !== 'number' || !Number.isFinite(item.lastSeenAt)) return null;
  const toolId = normalizeToolId(typeof item.toolId === 'string' ? item.toolId : undefined);
  const toolName = typeof item.toolName === 'string' && item.toolName.trim()
    ? item.toolName.trim()
    : DEFAULT_TOOL_NAMES[toolId];
  const pid = typeof item.pid === 'number' && Number.isInteger(item.pid) && item.pid > 0 ? item.pid : null;
  const projectName = typeof item.projectName === 'string' && item.projectName.trim() ? item.projectName : null;
  const cwd = typeof item.cwd === 'string' && item.cwd.length > 0 ? item.cwd : null;
  const lastCommand = typeof item.lastCommand === 'string' ? item.lastCommand : '';
  const requestCount = typeof item.requestCount === 'number' && Number.isFinite(item.requestCount) && item.requestCount > 0
    ? Math.floor(item.requestCount)
    : 1;
  const instanceId = typeof item.instanceId === 'string' && item.instanceId.length > 0 ? item.instanceId : null;
  return {
    id: item.id,
    toolId,
    toolName,
    pid,
    projectName,
    cwd,
    lastCommand,
    connectedAt: item.connectedAt,
    lastSeenAt: item.lastSeenAt,
    requestCount,
    instanceId,
  };
}

function sanitizeDailyBucket(raw: unknown): PersistedDailyBucket | null {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null;
  const item = raw as Record<string, unknown>;
  const sessions = typeof item.sessions === 'number' && Number.isFinite(item.sessions) && item.sessions >= 0
    ? Math.floor(item.sessions)
    : 0;
  const requests = typeof item.requests === 'number' && Number.isFinite(item.requests) && item.requests >= 0
    ? Math.floor(item.requests)
    : 0;
  const firstSeenAt = typeof item.firstSeenAt === 'number' && Number.isFinite(item.firstSeenAt) ? item.firstSeenAt : null;
  const lastSeenAt = typeof item.lastSeenAt === 'number' && Number.isFinite(item.lastSeenAt) ? item.lastSeenAt : null;

  const tools: Record<string, PersistedDailyTool> = {};
  if (item.tools && typeof item.tools === 'object' && !Array.isArray(item.tools)) {
    for (const [key, val] of Object.entries(item.tools as Record<string, unknown>)) {
      if (!val || typeof val !== 'object' || Array.isArray(val)) continue;
      const tool = val as Record<string, unknown>;
      const toolId = normalizeToolId(key);
      const toolName = typeof tool.toolName === 'string' && tool.toolName.trim()
        ? tool.toolName.trim()
        : DEFAULT_TOOL_NAMES[toolId];
      const toolSessions = typeof tool.sessions === 'number' && Number.isFinite(tool.sessions) && tool.sessions >= 0
        ? Math.floor(tool.sessions)
        : 0;
      const toolRequests = typeof tool.requests === 'number' && Number.isFinite(tool.requests) && tool.requests >= 0
        ? Math.floor(tool.requests)
        : 0;
      tools[toolId] = { toolName, sessions: toolSessions, requests: toolRequests };
    }
  }

  const projects = Array.isArray(item.projects)
    ? [...new Set(item.projects.filter((p): p is string => typeof p === 'string' && p.trim().length > 0))].slice(0, MAX_DAILY_PROJECTS)
    : [];
  const seenEntryIds = Array.isArray(item.seenEntryIds)
    ? [...new Set(item.seenEntryIds.filter((id): id is string => typeof id === 'string' && id.length > 0))].slice(-MAX_DAILY_SEEN_IDS)
    : [];

  return { sessions, requests, firstSeenAt, lastSeenAt, tools, projects, seenEntryIds };
}

export class ConnectionRegistry {
  private readonly clients = new Map<string, ConnectedClient>();
  private readonly historyEntries: ConnectionHistoryEntry[] = [];
  private readonly sessionKeyById = new Map<string, string>();
  private readonly dailyBuckets = new Map<string, PersistedDailyBucket>();
  private readonly historyPath?: string;
  private readonly instanceId: string;
  private readonly now: () => number;
  private readonly isProcessAlive: (pid: number) => boolean;
  private seq = 0;

  constructor(options: ConnectionRegistryOptions = {}) {
    this.historyPath = options.historyPath;
    this.instanceId = options.instanceId ?? 'default';
    this.now = options.now ?? Date.now;
    this.isProcessAlive = options.isProcessAlive ?? isAlive;
    this.load();
  }

  record(
    headers: Record<string, string | string[] | undefined>,
    pathname: string,
    method: string,
    plans: readonly Pick<Plan, 'name' | 'repoPath'>[] = [],
  ): ConnectedClient | null {
    const rawTool = getHeader(headers, 'x-fleet-client-tool');
    const rawCmd = getHeader(headers, 'x-fleet-client-cmd');
    if (!rawTool && !rawCmd) {
      return null;
    }

    const toolId = normalizeToolId(rawTool);
    const rawName = getHeader(headers, 'x-fleet-client-name');
    const toolName = rawName?.trim() || DEFAULT_TOOL_NAMES[toolId] || DEFAULT_TOOL_NAMES.unknown;
    const pid = parsePositiveInt(getHeader(headers, 'x-fleet-client-pid'));
    const cwd = safeDecode(getHeader(headers, 'x-fleet-client-cwd'));
    const decodedCmd = safeDecode(rawCmd);
    const lastCommand = decodedCmd && decodedCmd.trim().length > 0 ? decodedCmd : `${method} ${pathname}`;
    const sessionKey = getHeader(headers, 'x-fleet-client-session')?.trim() || null;
    const projectName = resolveProjectName(cwd, plans);
    const now = this.now();

    const id = `${toolId}:${cwd ?? 'global'}`;
    const existing = this.clients.get(id);
    const client: ConnectedClient = {
      id,
      toolId,
      toolName,
      pid: pid ?? existing?.pid ?? null,
      projectName: projectName ?? existing?.projectName ?? null,
      cwd,
      lastCommand,
      connectedAt: existing?.connectedAt ?? now,
      lastSeenAt: now,
      requestCount: (existing?.requestCount ?? 0) + 1,
    };

    this.clients.set(id, client);
    this.pruneClients();

    const entry = this.upsertHistoryEntry({
      toolId,
      toolName,
      pid,
      projectName,
      cwd,
      lastCommand,
      sessionKey,
      now,
    });
    this.recordDaily(entry, now);
    this.pruneDaily(now);
    this.persist();

    return client;
  }

  list(): ConnectedClient[] {
    return [...this.clients.values()].sort((a, b) => b.lastSeenAt - a.lastSeenAt || a.id.localeCompare(b.id));
  }

  history(limit = MAX_HISTORY): ConnectionHistoryEntry[] {
    const bounded = Math.max(0, Math.min(MAX_HISTORY, Math.floor(limit)));
    return this.historyEntries.slice(0, bounded).map((entry) => ({ ...entry }));
  }

  daily(days = 14): ConnectionDailyStat[] {
    const count = Math.max(1, Math.min(MAX_DAILY_DAYS, Math.floor(days)));
    const now = this.now();
    const out: ConnectionDailyStat[] = [];
    for (let offset = -(count - 1); offset <= 0; offset += 1) {
      const day = calendarDayOffset(now, offset);
      const bucket = this.dailyBuckets.get(day);
      if (!bucket) {
        out.push({
          day,
          sessions: 0,
          requests: 0,
          firstSeenAt: null,
          lastSeenAt: null,
          tools: [],
          projects: [],
        });
        continue;
      }
      const tools: ConnectionDailyToolStat[] = Object.entries(bucket.tools)
        .map(([toolId, stat]) => ({
          toolId: normalizeToolId(toolId),
          toolName: stat.toolName,
          sessions: stat.sessions,
          requests: stat.requests,
        }))
        .sort((a, b) => b.requests - a.requests || a.toolId.localeCompare(b.toolId));
      out.push({
        day,
        sessions: bucket.sessions,
        requests: bucket.requests,
        firstSeenAt: bucket.firstSeenAt,
        lastSeenAt: bucket.lastSeenAt,
        tools,
        projects: [...bucket.projects],
      });
    }
    return out;
  }

  clear(): void {
    this.clients.clear();
  }

  clearHistory(): void {
    this.clients.clear();
    this.historyEntries.length = 0;
    this.sessionKeyById.clear();
    this.dailyBuckets.clear();
    this.persist();
  }

  private upsertHistoryEntry(input: {
    toolId: ConnectedToolId;
    toolName: string;
    pid: number | null;
    projectName: string | null;
    cwd: string | null;
    lastCommand: string;
    sessionKey: string | null;
    now: number;
  }): ConnectionHistoryEntry {
    const { toolId, toolName, pid, projectName, cwd, lastCommand, sessionKey, now } = input;
    const normKey = normalizeCwdKey(cwd);

    const candidate = this.historyEntries.find((entry) => {
      if (entry.toolId !== toolId) return false;
      if (normalizeCwdKey(entry.cwd) !== normKey) return false;
      if (sessionKey !== null) {
        return this.sessionKeyById.get(entry.id) === sessionKey;
      }
      return !this.sessionKeyById.has(entry.id);
    });

    let activeEntry: ConnectionHistoryEntry | null = null;
    if (candidate) {
      const sameInstance = candidate.instanceId === this.instanceId;
      const withinIdle = now - candidate.lastSeenAt <= SESSION_IDLE_MS;
      const pidMatchesOrDead =
        pid === null ||
        candidate.pid === null ||
        candidate.pid === pid ||
        !this.isProcessAlive(candidate.pid);

      if (sameInstance && withinIdle && pidMatchesOrDead) {
        candidate.pid = pid ?? candidate.pid;
        candidate.cwd = cwd ?? candidate.cwd;
        candidate.projectName = projectName ?? candidate.projectName ?? null;
        candidate.toolName = toolName;
        candidate.lastCommand = lastCommand;
        candidate.lastSeenAt = now;
        candidate.requestCount += 1;
        activeEntry = candidate;
      }
    }

    if (!activeEntry) {
      this.seq += 1;
      const entryId = `ch-${now}-${this.seq}`;
      if (sessionKey !== null) {
        this.sessionKeyById.set(entryId, sessionKey);
      }
      activeEntry = {
        id: entryId,
        toolId,
        toolName,
        pid,
        projectName,
        cwd,
        lastCommand,
        connectedAt: now,
        lastSeenAt: now,
        requestCount: 1,
        instanceId: this.instanceId,
      };
      this.historyEntries.push(activeEntry);
    }

    sortHistory(this.historyEntries);
    if (this.historyEntries.length > MAX_HISTORY) {
      this.historyEntries.length = MAX_HISTORY;
    }

    const validIds = new Set(this.historyEntries.map((entry) => entry.id));
    for (const key of this.sessionKeyById.keys()) {
      if (!validIds.has(key)) this.sessionKeyById.delete(key);
    }

    return activeEntry;
  }

  private recordDaily(entry: ConnectionHistoryEntry, now: number): void {
    const day = usageDay(now);
    const bucket = this.ensureDailyBucket(day);
    const isNewSessionToday = !bucket.seenEntryIds.includes(entry.id);
    if (isNewSessionToday) {
      bucket.sessions += 1;
      if (bucket.seenEntryIds.length >= MAX_DAILY_SEEN_IDS) {
        bucket.seenEntryIds.shift();
      }
      bucket.seenEntryIds.push(entry.id);
    }
    bucket.requests += 1;
    bucket.firstSeenAt = bucket.firstSeenAt === null ? now : Math.min(bucket.firstSeenAt, now);
    bucket.lastSeenAt = bucket.lastSeenAt === null ? now : Math.max(bucket.lastSeenAt, now);

    const existingTool = bucket.tools[entry.toolId] ?? {
      toolName: entry.toolName,
      sessions: 0,
      requests: 0,
    };
    existingTool.toolName = entry.toolName;
    if (isNewSessionToday) {
      existingTool.sessions += 1;
    }
    existingTool.requests += 1;
    bucket.tools[entry.toolId] = existingTool;

    if (
      entry.projectName &&
      !bucket.projects.includes(entry.projectName) &&
      bucket.projects.length < MAX_DAILY_PROJECTS
    ) {
      bucket.projects.push(entry.projectName);
    }
  }

  private ensureDailyBucket(day: string): PersistedDailyBucket {
    let bucket = this.dailyBuckets.get(day);
    if (!bucket) {
      bucket = {
        sessions: 0,
        requests: 0,
        firstSeenAt: null,
        lastSeenAt: null,
        tools: {},
        projects: [],
        seenEntryIds: [],
      };
      this.dailyBuckets.set(day, bucket);
    }
    return bucket;
  }

  private pruneDaily(now: number): void {
    const cutoff = calendarDayOffset(now, -(MAX_DAILY_DAYS - 1));
    for (const day of this.dailyBuckets.keys()) {
      if (day < cutoff) {
        this.dailyBuckets.delete(day);
      }
    }
  }

  private pruneClients(): void {
    if (this.clients.size <= MAX_CONNECTIONS) return;
    const sorted = [...this.clients.entries()].sort((a, b) => a[1].lastSeenAt - b[1].lastSeenAt);
    const toRemove = sorted.slice(0, this.clients.size - MAX_CONNECTIONS);
    for (const [key] of toRemove) {
      this.clients.delete(key);
    }
  }

  private load(): void {
    if (!this.historyPath) return;
    let raw: string;
    try {
      raw = readFileSync(this.historyPath, 'utf8');
    } catch {
      return;
    }

    let parsed: unknown;
    try {
      parsed = JSON.parse(raw);
    } catch {
      return;
    }
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return;

    const data = parsed as Record<string, unknown>;
    if (Array.isArray(data.entries)) {
      for (const item of data.entries) {
        const entry = sanitizeHistoryEntry(item);
        if (entry) this.historyEntries.push(entry);
      }
      sortHistory(this.historyEntries);
      if (this.historyEntries.length > MAX_HISTORY) {
        this.historyEntries.length = MAX_HISTORY;
      }
    }

    if (data.daily && typeof data.daily === 'object' && !Array.isArray(data.daily)) {
      for (const [day, val] of Object.entries(data.daily as Record<string, unknown>)) {
        if (!isValidDayKey(day)) continue;
        const bucket = sanitizeDailyBucket(val);
        if (bucket) this.dailyBuckets.set(day, bucket);
      }
    }

    const existingDays = new Set(this.dailyBuckets.keys());
    for (const entry of this.historyEntries) {
      const day = usageDay(entry.lastSeenAt);
      if (existingDays.has(day)) continue;
      const bucket = this.ensureDailyBucket(day);
      if (!bucket.seenEntryIds.includes(entry.id)) {
        bucket.sessions += 1;
        if (bucket.seenEntryIds.length >= MAX_DAILY_SEEN_IDS) {
          bucket.seenEntryIds.shift();
        }
        bucket.seenEntryIds.push(entry.id);
      }
      const reqCount = Math.max(1, entry.requestCount);
      bucket.requests += reqCount;
      bucket.firstSeenAt = bucket.firstSeenAt === null ? entry.connectedAt : Math.min(bucket.firstSeenAt, entry.connectedAt);
      bucket.lastSeenAt = bucket.lastSeenAt === null ? entry.lastSeenAt : Math.max(bucket.lastSeenAt, entry.lastSeenAt);
      const tool = bucket.tools[entry.toolId] ?? { toolName: entry.toolName, sessions: 0, requests: 0 };
      tool.toolName = entry.toolName;
      tool.sessions += 1;
      tool.requests += reqCount;
      bucket.tools[entry.toolId] = tool;
      if (
        entry.projectName &&
        !bucket.projects.includes(entry.projectName) &&
        bucket.projects.length < MAX_DAILY_PROJECTS
      ) {
        bucket.projects.push(entry.projectName);
      }
    }

    this.pruneDaily(this.now());
  }

  private persist(): void {
    if (!this.historyPath) return;
    try {
      mkdirSync(path.dirname(this.historyPath), { recursive: true });
      const daily: Record<string, PersistedDailyBucket> = {};
      for (const [day, bucket] of this.dailyBuckets.entries()) {
        daily[day] = bucket;
      }
      const payload: ConnectionHistoryFile = {
        version: 1,
        entries: this.historyEntries,
        daily,
      };
      const tmp = `${this.historyPath}.tmp`;
      writeFileSync(tmp, JSON.stringify(payload, null, 2), 'utf8');
      try {
        renameSync(tmp, this.historyPath);
      } catch {
        copyFileSync(tmp, this.historyPath);
        try {
          unlinkSync(tmp);
        } catch {
          // Best-effort cleanup of temp file.
        }
      }
    } catch {
      // Never fail HTTP handlers on persistence errors.
    }
  }
}
