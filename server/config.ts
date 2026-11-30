import { existsSync, readFileSync, renameSync, writeFileSync } from 'node:fs';
import { randomBytes } from 'node:crypto';
import { homedir } from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { DatabaseSync } from 'node:sqlite';

import { type AppSettings, DEFAULT_APP_SETTINGS } from '../shared/settings.js';
import type { AgentId } from '../shared/types.js';
import { files, isPathInsideOrEqual } from './paths.js';

export interface AgentConfig {
  bin: string | null;
  maxParallel: number;
  extraArgs: string[];
}

export interface CapacityConfig {
  enabled: boolean;
  retryDelaysMs: number[];
  maxRetries: number;
  jitterRatio: number;
  minLaunchGapMs: number;
  modelCooldownMs: number;
}

export const DEFAULT_CAPACITY_CONFIG: CapacityConfig = {
  enabled: true,
  retryDelaysMs: [120_000, 300_000, 600_000],
  maxRetries: 3,
  jitterRatio: 0.2,
  minLaunchGapMs: 15_000,
  modelCooldownMs: 120_000,
};

export interface FleetConfig {
  port: number;
  agents: Record<Exclude<AgentId, 'fake'>, AgentConfig>;
  maxParallelTotal: number;
  /** networkMin: minutes a started network command may stay silent; 0 disables the watchdog. */
  timeouts: { totalMin: number; idleMin: number; networkMin?: number };
  capacity?: Partial<CapacityConfig>;
  dashboard?: { opencode: { keyPoolConfig: string } };
  settings?: AppSettings;
  worktreeRoot?: string;
}

type ConfigurableAgent = Exclude<AgentId, 'fake'>;

const AGENT_IDS: readonly ConfigurableAgent[] = ['codex', 'qodercli', 'agy', 'opencode', 'dsh'];

const DEFAULT_PORT = 4500;
const DEFAULT_MAX_PARALLEL = 2;
const DEFAULT_MAX_PARALLEL_TOTAL = 4;
const DEFAULT_TOTAL_MIN = 60;
const DEFAULT_IDLE_MIN = 10;
export const DEFAULT_NETWORK_MIN = 5;

interface RawConfig {
  port?: unknown;
  agents?: Record<string, { bin?: unknown; maxParallel?: unknown; extraArgs?: unknown } | undefined>;
  maxParallelTotal?: unknown;
  timeouts?: { totalMin?: unknown; idleMin?: unknown; networkMin?: unknown };
  capacity?: {
    enabled?: unknown;
    retryDelaysMs?: unknown;
    maxRetries?: unknown;
    jitterRatio?: unknown;
    minLaunchGapMs?: unknown;
    modelCooldownMs?: unknown;
  };
  dashboard?: { opencode?: { keyPoolConfig?: unknown } };
  settings?: { checkOnStartup?: unknown };
  worktreeRoot?: unknown;
}

let lastConfigWarnings: string[] = [];

export function getConfigWarnings(): string[] {
  return [...lastConfigWarnings];
}

/**
 * Load `fleet.config.json`, creating it with detected bins and defaults when
 * missing and filling any absent keys with defaults.
 */
export function loadConfig(): FleetConfig {
  const configPath = files.config();
  if (!existsSync(configPath)) {
    const config = withDefaults({});
    writeFileSync(configPath, JSON.stringify(config, null, 2) + '\n', 'utf8');
    return config;
  }
  const raw = JSON.parse(readFileSync(configPath, 'utf8')) as RawConfig;
  return withDefaults(raw);
}

/** Read normalized app settings from `fleet.config.json` with defaults. */
export function readAppSettings(): AppSettings {
  return loadConfig().settings ?? { ...DEFAULT_APP_SETTINGS };
}

/** Merge and atomically persist app settings while preserving other config keys. */
export function saveAppSettings(patch: Partial<AppSettings>): AppSettings {
  const configPath = files.config();
  const raw = existsSync(configPath)
    ? (JSON.parse(readFileSync(configPath, 'utf8')) as Record<string, unknown> & RawConfig)
    : (withDefaults({}) as unknown as Record<string, unknown> & RawConfig);
  const currentSettings = withDefaults(raw).settings ?? { ...DEFAULT_APP_SETTINGS };
  const nextSettings: AppSettings = {
    ...currentSettings,
    ...(typeof patch.checkOnStartup === 'boolean' ? { checkOnStartup: patch.checkOnStartup } : {}),
  };
  const nextRaw = { ...raw, settings: nextSettings };
  const tempPath = `${configPath}.${process.pid}.tmp`;
  writeFileSync(tempPath, JSON.stringify(nextRaw, null, 2) + '\n', 'utf8');
  renameSync(tempPath, configPath);
  return nextSettings;
}

export function resolveCapacityConfig(config: Pick<FleetConfig, 'capacity'> | undefined): CapacityConfig {
  const raw = config?.capacity;
  const delays = Array.isArray(raw?.retryDelaysMs)
    ? raw.retryDelaysMs.filter((n): n is number => typeof n === 'number' && Number.isFinite(n) && n >= 0)
    : [];
  const maxRetries = typeof raw?.maxRetries === 'number' && Number.isFinite(raw.maxRetries) && raw.maxRetries >= 0
    ? Math.floor(raw.maxRetries)
    : DEFAULT_CAPACITY_CONFIG.maxRetries;
  const jitterRatio = typeof raw?.jitterRatio === 'number' && Number.isFinite(raw.jitterRatio) && raw.jitterRatio >= 0 && raw.jitterRatio <= 1
    ? raw.jitterRatio
    : DEFAULT_CAPACITY_CONFIG.jitterRatio;
  return {
    enabled: typeof raw?.enabled === 'boolean' ? raw.enabled : DEFAULT_CAPACITY_CONFIG.enabled,
    retryDelaysMs: delays.length > 0 ? delays : [...DEFAULT_CAPACITY_CONFIG.retryDelaysMs],
    maxRetries,
    jitterRatio,
    minLaunchGapMs: asNonNegative(raw?.minLaunchGapMs, DEFAULT_CAPACITY_CONFIG.minLaunchGapMs),
    modelCooldownMs: asNonNegative(raw?.modelCooldownMs, DEFAULT_CAPACITY_CONFIG.modelCooldownMs),
  };
}

function withDefaults(raw: RawConfig): FleetConfig {
  lastConfigWarnings = [];
  const agents = {} as Record<ConfigurableAgent, AgentConfig>;
  for (const id of AGENT_IDS) {
    const entry = raw.agents?.[id];
    const hasBin = entry != null && Object.prototype.hasOwnProperty.call(entry, 'bin');
    agents[id] = {
      bin: hasBin ? asStringOrNull(entry!.bin) : detectBin(id),
      maxParallel: asNumber(entry?.maxParallel, DEFAULT_MAX_PARALLEL),
      extraArgs: asStringArray(entry?.extraArgs),
    };
  }
  const resolvedCapacity = raw.capacity ? resolveCapacityConfig({ capacity: raw.capacity as Partial<CapacityConfig> }) : undefined;
  const worktreeRoot = resolveWorktreeRoot(raw.worktreeRoot);
  return {
    port: asNumber(raw.port, DEFAULT_PORT),
    agents,
    maxParallelTotal: asNumber(raw.maxParallelTotal, DEFAULT_MAX_PARALLEL_TOTAL),
    timeouts: {
      totalMin: asNumber(raw.timeouts?.totalMin, DEFAULT_TOTAL_MIN),
      idleMin: asNumber(raw.timeouts?.idleMin, DEFAULT_IDLE_MIN),
      networkMin: asNonNegative(raw.timeouts?.networkMin, DEFAULT_NETWORK_MIN),
    },
    ...(resolvedCapacity ? { capacity: resolvedCapacity } : {}),
    dashboard: {
      opencode: {
        keyPoolConfig: asStringOrNull(raw.dashboard?.opencode?.keyPoolConfig)
          ?? path.win32.join(process.env.USERPROFILE ?? homedir(), '.config', 'opencode', 'key-pool.json'),
      },
    },
    settings: {
      checkOnStartup: typeof raw.settings?.checkOnStartup === 'boolean'
        ? raw.settings.checkOnStartup
        : DEFAULT_APP_SETTINGS.checkOnStartup,
    },
    ...(worktreeRoot ? { worktreeRoot } : {}),
  };
}

function warnConfig(message: string): void {
  console.warn(message);
  lastConfigWarnings.push(message);
}

function resolveWorktreeRoot(rawValue: unknown): string | undefined {
  if (rawValue === undefined || rawValue === null) return undefined;
  if (typeof rawValue !== 'string') {
    warnConfig('Invalid worktreeRoot: must be an absolute Win32 path string; ignoring.');
    return undefined;
  }
  const trimmed = rawValue.trim();
  if (!trimmed) {
    warnConfig('Invalid worktreeRoot: value is empty; ignoring.');
    return undefined;
  }
  if (!/^[A-Za-z]:[\\/]/.test(trimmed) && !/^\\\\[^\\]+\\[^\\]+/.test(trimmed)) {
    warnConfig(`Invalid worktreeRoot "${trimmed}": must be an absolute Win32 path; ignoring.`);
    return undefined;
  }
  const resolved = path.win32.resolve(trimmed);
  if (path.win32.parse(resolved).root.toLowerCase() === resolved.toLowerCase()) {
    warnConfig(`Invalid worktreeRoot "${resolved}": drive root is not allowed; ignoring.`);
    return undefined;
  }
  const dbPath = files.db();
  if (existsSync(dbPath)) {
    let db: DatabaseSync | undefined;
    try {
      db = new DatabaseSync(dbPath, { readOnly: true });
      const rows = db.prepare('SELECT repoPath FROM plans').all() as Array<{ repoPath?: unknown }>;
      for (const row of rows) {
        if (typeof row.repoPath === 'string' && row.repoPath.trim() && isPathInsideOrEqual(resolved, row.repoPath)) {
          warnConfig(`Invalid worktreeRoot "${resolved}": must not be equal to or inside plan repoPath "${row.repoPath}"; ignoring.`);
          return undefined;
        }
      }
    } catch {
      // Ignore DB read errors if fleet.db does not have plans yet
    } finally {
      db?.close();
    }
  }
  return resolved;
}

function asNumber(value: unknown, fallback: number): number {
  return typeof value === 'number' && Number.isFinite(value) ? value : fallback;
}

function asNonNegative(value: unknown, fallback: number): number {
  return typeof value === 'number' && Number.isFinite(value) && value >= 0 ? value : fallback;
}

function asStringOrNull(value: unknown): string | null {
  return typeof value === 'string' && value.length > 0 ? value : null;
}

function asStringArray(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((v): v is string => typeof v === 'string') : [];
}

/**
 * Locate an agent executable: `where.exe <name>` first, then known install
 * paths. Returns null when nothing is found.
 */
export function detectBin(agent: AgentId): string | null {
  if (agent === 'fake') return process.execPath;

  const fromWhere = whereExe(agent);
  if (fromWhere) return fromWhere;

  for (const candidate of knownPaths(agent)) {
    if (existsSync(candidate)) return candidate;
  }
  return null;
}

function whereExe(name: string): string | null {
  const result = spawnSync('where.exe', [name], {
    encoding: 'utf8',
    shell: false,
    windowsHide: true,
  });
  if (result.status !== 0) return null;
  const lines = (result.stdout ?? '')
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line.length > 0);
  for (const line of lines) {
    if (/\.(?:cmd|bat)$/i.test(line)) continue;
    if (existsSync(line)) return line;
  }
  return null;
}

function knownPaths(agent: ConfigurableAgent): string[] {
  const localAppData =
    process.env.LOCALAPPDATA ??
    path.win32.join(process.env.USERPROFILE ?? homedir(), 'AppData', 'Local');
  const userProfile = process.env.USERPROFILE ?? homedir();
  switch (agent) {
    case 'codex':
      return [path.win32.join(localAppData, 'Programs', 'OpenAI', 'Codex', 'bin', 'codex.exe')];
    case 'qodercli':
      return [
        path.win32.join(userProfile, '.qoder', 'bin', 'qodercli', 'qodercli.exe'),
      ];
    case 'agy':
      return [path.win32.join(localAppData, 'agy', 'bin', 'agy.exe')];
    case 'opencode':
      return [
        path.win32.join(
          localAppData,
          'Programs',
          'ai.opencode.desktop',
          'resources',
          'opencode-cli.exe',
        ),
      ];
    case 'dsh':
      return [path.win32.join(localAppData, 'Programs', 'DeepSeek Harness', 'DeepSeek Harness.exe')];
  }
}

/** Read the API token, generating and persisting a 32-hex-char token on first use. */
export function readOrCreateToken(): string {
  const tokenPath = files.token();
  if (existsSync(tokenPath)) {
    const existing = readFileSync(tokenPath, 'utf8').trim();
    if (existing.length > 0) return existing;
  }
  const token = randomBytes(16).toString('hex');
  writeFileSync(tokenPath, token, 'utf8');
  return token;
}
