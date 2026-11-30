import { execFile, spawn } from 'node:child_process';
import { existsSync, lstatSync, mkdirSync, readFileSync, realpathSync, renameSync, writeFileSync } from 'node:fs';
import { homedir, tmpdir, userInfo } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import type { AgyAccountInfo, AgyManagedAccountRecord } from '../shared/agy-accounts.js';
import { isValidAgyAccountId } from '../shared/agy-accounts.js';
import type { DashboardCheck, QuotaWindow } from '../shared/dashboard.js';
import { AGY_AUTH_REQUIRED, agyModelsCached, isAgyWarmEligible } from './agy-warm-worker.js';
import type { FleetConfig } from './config.js';
import { buildDashboardCheck, redactSensitive, type CommandProbeResult, type DashboardProbe } from './dashboard.js';
import { enrichDashboardStatus } from './dashboard-status.js';
import { dataDir } from './paths.js';
import { FleetError } from './service.js';

export interface ResolvedAgyAccount {
  id: string;
  isPrimary: boolean;
  bin: string | null;
  windowsUser: string | null;
}

interface SecondaryChecksFile {
  version: 1;
  checks: Record<string, DashboardCheck>;
}

const CHECK_TIMEOUT_MS = 8_000;
const CHECK_MAX_OUTPUT = 16_000;
const ACL_TIMEOUT_MS = 5_000;

/** Directory storing multi-account AGY registry and bin shims. */
export function agyAccountsDir(): string {
  const override = process.env.FLEET_AGY_ACCOUNTS_DIR;
  if (override && override.trim().length > 0) return override;
  if (process.env.VITEST) return path.win32.join(dataDir(), 'agy-accounts');
  const localAppData = process.env.LOCALAPPDATA ?? path.win32.join(process.env.USERPROFILE ?? homedir(), 'AppData', 'Local');
  return path.win32.join(localAppData, 'agy-accounts');
}

function registryPath(): string {
  return path.join(agyAccountsDir(), 'accounts.json');
}

function checksPath(): string {
  return path.join(dataDir(), 'agy-account-checks.json');
}

function parsePlanTier(value: unknown): string | null {
  if (typeof value !== 'string') return null;
  const trimmed = value.trim();
  return trimmed.length > 0 ? trimmed : null;
}

function parseAccountRecord(value: unknown): AgyManagedAccountRecord | null {
  if (!value || typeof value !== 'object') return null;
  const raw = value as Record<string, unknown>;
  if (!isValidAgyAccountId(raw.id) || raw.id === 'agy') return null;
  if (typeof raw.label !== 'string' || typeof raw.windowsUser !== 'string' || typeof raw.binPath !== 'string') return null;
  const planTier = parsePlanTier(raw.planTier);
  return {
    id: raw.id,
    label: raw.label,
    windowsUser: raw.windowsUser,
    binPath: raw.binPath,
    targetAgyBin: typeof raw.targetAgyBin === 'string' ? raw.targetAgyBin : '',
    userCreated: Boolean(raw.userCreated),
    agyInstalled: Boolean(raw.agyInstalled),
    enabled: Boolean(raw.enabled),
    createdAt: typeof raw.createdAt === 'number' && Number.isFinite(raw.createdAt) ? raw.createdAt : 0,
    ...(planTier !== null ? { planTier } : {}),
  };
}

function readAgyAccountsRegistryMeta(): { primaryPlanTier: string | null; accounts: AgyManagedAccountRecord[] } {
  const file = registryPath();
  if (!existsSync(file)) return { primaryPlanTier: null, accounts: [] };
  try {
    const parsed = JSON.parse(readFileSync(file, 'utf8')) as { primaryPlanTier?: unknown; accounts?: unknown };
    if (!parsed || typeof parsed !== 'object') return { primaryPlanTier: null, accounts: [] };
    const primaryPlanTier = parsePlanTier(parsed.primaryPlanTier);
    if (!Array.isArray(parsed.accounts)) return { primaryPlanTier, accounts: [] };
    const seen = new Set<string>();
    const out: AgyManagedAccountRecord[] = [];
    for (const item of parsed.accounts) {
      const record = parseAccountRecord(item);
      if (!record || seen.has(record.id)) continue;
      seen.add(record.id);
      out.push(record);
    }
    return { primaryPlanTier, accounts: out };
  } catch {
    return { primaryPlanTier: null, accounts: [] };
  }
}

/** Reads secondary AGY account records from `accounts.json`, skipping missing/malformed entries. */
export function readAgyAccountsRegistry(): AgyManagedAccountRecord[] {
  return readAgyAccountsRegistryMeta().accounts;
}

function parseCachedCheck(value: unknown): DashboardCheck | null {
  if (!value || typeof value !== 'object') return null;
  const check = value as Record<string, unknown>;
  if (typeof check.checkedAt !== 'number') return null;
  if (!['ready', 'needs-login', 'unavailable', 'unknown', 'error'].includes(String(check.status))) return null;
  if (typeof check.version !== 'string' && check.version !== null) return null;
  if (!check.account || typeof check.account !== 'object') return null;
  if (!check.quota || typeof check.quota !== 'object' || !check.credits || typeof check.credits !== 'object') return null;
  if (!Array.isArray(check.probes)) return null;
  return check as unknown as DashboardCheck;
}

/** Reads persisted status checks for secondary AGY accounts. */
export function readAgyAccountChecks(): Record<string, DashboardCheck> {
  const file = checksPath();
  if (!existsSync(file)) return {};
  try {
    const parsed = JSON.parse(readFileSync(file, 'utf8')) as Partial<SecondaryChecksFile>;
    if (!parsed || parsed.version !== 1 || !parsed.checks || typeof parsed.checks !== 'object') return {};
    const out: Record<string, DashboardCheck> = {};
    for (const [id, value] of Object.entries(parsed.checks)) {
      if (!isValidAgyAccountId(id) || id === 'agy') continue;
      const check = parseCachedCheck(value);
      if (check) out[id] = check;
    }
    return out;
  } catch {
    return {};
  }
}

function persistAgyAccountChecks(checks: Record<string, DashboardCheck>): void {
  const file = checksPath();
  try {
    mkdirSync(path.dirname(file), { recursive: true });
    const payload: SecondaryChecksFile = { version: 1, checks };
    const tmp = `${file}.${process.pid}.tmp`;
    writeFileSync(tmp, JSON.stringify(payload), 'utf8');
    renameSync(tmp, file);
  } catch {
    // Read-only data dir must not break the API.
  }
}

/** Persists a status check for one secondary AGY account. */
export function writeAgyAccountCheck(id: string, check: DashboardCheck): void {
  if (!isValidAgyAccountId(id) || id === 'agy') return;
  const checks = readAgyAccountChecks();
  checks[id] = check;
  persistAgyAccountChecks(checks);
}

/** Updates observed quota windows on a secondary AGY account without touching the primary check. */
export function updateSecondaryAgyQuotaWindows(id: string, windows: QuotaWindow[], checkedAt: number): void {
  if (!isValidAgyAccountId(id) || id === 'agy' || windows.length === 0) return;
  const checks = readAgyAccountChecks();
  const existing = checks[id];
  if (!existing) return;
  const merged: QuotaWindow[] = [...(existing.quotaWindows ?? [])];
  for (const nextWindow of windows) {
    const idx = merged.findIndex((row) => row.group === nextWindow.group && row.window === nextWindow.window);
    if (idx >= 0) merged[idx] = nextWindow;
    else merged.push(nextWindow);
  }
  const percentRows = merged.filter((row) => row.unit === 'percent' && typeof row.remainingPct === 'number' && Number.isFinite(row.remainingPct));
  const primary = percentRows.reduce<QuotaWindow | undefined>((lowest, row) => (!lowest || row.remainingPct! < lowest.remainingPct! ? row : lowest), undefined);
  checks[id] = {
    ...existing,
    checkedAt: Math.max(existing.checkedAt, checkedAt),
    quotaWindows: merged,
    ...(primary ? {
      quota: {
        remaining: primary.remainingPct,
        unit: 'percent',
        resetAt: primary.resetAt ?? null,
        source: existing.quota.source || 'run-quota',
        reason: null,
      },
    } : {}),
  };
  persistAgyAccountChecks(checks);
}

/** Lists primary `'agy'` followed by all registered secondary AGY accounts. */
export function listAgyAccounts(cfg: FleetConfig, primaryCheck: DashboardCheck | null): AgyAccountInfo[] {
  const primaryBin = cfg.agents.agy?.bin ?? null;
  const { primaryPlanTier, accounts } = readAgyAccountsRegistryMeta();
  const primary: AgyAccountInfo = {
    id: 'agy',
    label: 'Mặc định (agy)',
    windowsUser: null,
    binPath: primaryBin,
    isPrimary: true,
    userCreated: true,
    installed: primaryBin !== null && existsSync(primaryBin),
    enabled: true,
    lastCheck: primaryCheck,
    planTier: primaryPlanTier,
  };
  const checks = readAgyAccountChecks();
  const secondary = accounts.map((account): AgyAccountInfo => ({
    id: account.id,
    label: account.label,
    windowsUser: account.windowsUser,
    binPath: account.binPath || null,
    isPrimary: false,
    userCreated: account.userCreated,
    installed: Boolean(account.enabled && account.agyInstalled && account.binPath && existsSync(account.binPath)),
    enabled: account.enabled,
    lastCheck: checks[account.id] ?? null,
    planTier: account.planTier ?? null,
  }));
  return [primary, ...secondary];
}

/** Resolves an explicit AGY account id to its binary and Windows user, or throws FleetError. */
export function resolveAgyAccount(accountId: string | null | undefined, cfg: FleetConfig): ResolvedAgyAccount {
  if (accountId == null || accountId === '' || accountId === 'agy') {
    return { id: 'agy', isPrimary: true, bin: cfg.agents.agy?.bin ?? null, windowsUser: null };
  }
  if (!isValidAgyAccountId(accountId)) {
    throw new FleetError('bad_request', 'Invalid AGY account id');
  }
  const found = readAgyAccountsRegistry().find((account) => account.id === accountId);
  if (!found || !found.enabled) {
    throw new FleetError('bad_request', `Unknown AGY account: ${accountId}`);
  }
  if (!found.agyInstalled || !found.binPath || !existsSync(found.binPath)) {
    throw new FleetError('agent_unavailable', `AGY account ${accountId} is not installed`);
  }
  return {
    id: found.id,
    isPrimary: false,
    bin: found.binPath,
    windowsUser: found.windowsUser,
  };
}

function isSafeAclTarget(dir: string): string | null {
  if (!dir || dir.trim().length === 0) return null;
  const resolved = path.win32.resolve(dir);
  if (!existsSync(resolved)) return null;
  const parsed = path.win32.parse(resolved);
  if (parsed.root.toLowerCase() === resolved.toLowerCase()) return null;
  const winDir = (process.env.WINDIR ?? 'C:\\Windows').toLowerCase();
  const lower = resolved.toLowerCase();
  if (lower === winDir || lower.startsWith(`${winDir}\\`)) return null;
  const appDataDir = (process.env.APPDATA ?? '').toLowerCase();
  if (appDataDir && (lower === appDataDir || lower.startsWith(`${appDataDir}\\`))) return null;
  const profileDir = (process.env.USERPROFILE ?? homedir()).toLowerCase();
  if (lower === profileDir) return null;
  return resolved;
}

function runIcacls(args: string[]): Promise<void> {
  return new Promise((resolve) => {
    execFile('icacls.exe', args, { windowsHide: true, timeout: ACL_TIMEOUT_MS, shell: false }, () => resolve());
  });
}

/** Best-effort NTFS ACL grant so secondary Windows accounts can access task worktrees/repos. */
export async function ensureAgyDirectoriesAcl(windowsUser: string | null, dirs: readonly string[]): Promise<void> {
  if (process.platform !== 'win32' || !windowsUser) return;
  let currentUser = process.env.USERNAME ?? '';
  if (!currentUser) {
    try { currentUser = userInfo().username; } catch { currentUser = ''; }
  }
  const targets = new Set<string>();
  for (const dir of dirs) {
    const safe = isSafeAclTarget(dir);
    if (!safe) continue;
    targets.add(safe);
    const nodeModules = path.win32.join(safe, 'node_modules');
    if (!existsSync(nodeModules)) continue;
    try {
      const stats = lstatSync(nodeModules);
      if (stats.isSymbolicLink()) {
        const real = isSafeAclTarget(realpathSync(nodeModules));
        if (real) targets.add(real);
      }
    } catch {
      // Ignore unreadable junction/symlink targets.
    }
  }
  for (const target of targets) {
    const args = [target, '/grant', `${windowsUser}:(OI)(CI)M`];
    if (currentUser) args.push('/grant', `${currentUser}:(OI)(CI)F`);
    args.push('/Q');
    try {
      await runIcacls(args);
    } catch {
      // Best-effort ACL: never crash if synthetic test user does not exist.
    }
  }
}

const SECONDARY_AUTH_REQUIRED =
  /authentication required|waiting for authentication|you are not logged|not logged in|please log in|login required|AUTH_REQUIRED/i;

function probeWorkingDirectory(): string {
  const sharedWorkspace = 'C:\\ProgramData\\FleetAgy\\workspace';
  return process.platform === 'win32' && existsSync(sharedWorkspace) ? sharedWorkspace : tmpdir();
}

function runProbeCommand(bin: string, args: string[], kind: CommandProbeResult['kind']): Promise<CommandProbeResult> {
  const command = `${path.basename(bin)} ${args.join(' ')}`.trim();
  const isScript = /\.(?:mjs|cjs|js)$/i.test(bin);
  const isBatch = process.platform === 'win32' && /\.(cmd|bat)$/i.test(bin);
  const file = isScript ? process.execPath : isBatch ? (process.env.COMSPEC ?? 'cmd.exe') : bin;
  const cmdArgs = isScript ? [bin, ...args] : isBatch ? ['/d', '/s', '/c', bin, ...args] : args;
  return new Promise((resolve) => {
    let stdout = '';
    let stderr = '';
    let settled = false;
    let killedByAuth = false;
    let timedOut = false;

    const child = spawn(file, cmdArgs, {
      cwd: probeWorkingDirectory(),
      shell: false,
      windowsHide: true,
      stdio: ['ignore', 'pipe', 'pipe'],
    });

    const finish = (exitCode: number | null, failed: boolean): void => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      resolve({
        command,
        kind,
        ok: !failed && !timedOut && !killedByAuth && exitCode === 0,
        exitCode: killedByAuth ? 1 : exitCode,
        stdout,
        stderr,
      });
    };

    const timer = setTimeout(() => {
      timedOut = true;
      try { child.kill('SIGKILL'); } catch { /* process may already have exited */ }
    }, CHECK_TIMEOUT_MS);

    const checkAuthAbort = (): void => {
      if (kind !== 'status' || killedByAuth) return;
      if (SECONDARY_AUTH_REQUIRED.test(`${stdout}\n${stderr}`)) {
        killedByAuth = true;
        clearTimeout(timer);
        try { child.kill('SIGKILL'); } catch { /* process may already have exited */ }
      }
    };

    child.stdout?.on('data', (chunk: Buffer | string) => {
      if (stdout.length < CHECK_MAX_OUTPUT) {
        stdout = (stdout + chunk.toString('utf8')).slice(0, CHECK_MAX_OUTPUT);
      }
      checkAuthAbort();
    });
    child.stderr?.on('data', (chunk: Buffer | string) => {
      if (stderr.length < CHECK_MAX_OUTPUT) {
        stderr = (stderr + chunk.toString('utf8')).slice(0, CHECK_MAX_OUTPUT);
      }
      checkAuthAbort();
    });
    child.on('error', () => finish(null, true));
    child.on('close', (code) => finish(typeof code === 'number' ? code : null, false));
  });
}

async function defaultSecondaryAgyProbe(bin: string): Promise<CommandProbeResult[]> {
  const [versionProbe, usageProbe, creditsProbe] = await Promise.all([
    runProbeCommand(bin, ['--version'], 'version'),
    runProbeCommand(bin, ['-p', '/usage', '--output-format', 'json', '--print-timeout', '5s'], 'status'),
    runProbeCommand(bin, ['-p', '/credits', '--output-format', 'json', '--print-timeout', '5s'], 'status'),
  ]);

  const usageText = `${usageProbe.stdout}\n${usageProbe.stderr}`;
  const normalizedUsage = SECONDARY_AUTH_REQUIRED.test(usageText)
    ? { ...usageProbe, ok: false, stderr: AGY_AUTH_REQUIRED }
    : usageProbe;

  const results: CommandProbeResult[] = [versionProbe, normalizedUsage];
  if (!normalizedUsage.stderr.includes(AGY_AUTH_REQUIRED) && creditsProbe.ok) {
    results.push(creditsProbe);
  }
  return results;
}

/** Checks a secondary AGY account, enriches status/quota, and persists the result. */
export async function checkSecondaryAgyAccount(
  accountId: string,
  cfg: FleetConfig,
  directory: string,
  probe?: DashboardProbe,
): Promise<DashboardCheck> {
  const resolved = resolveAgyAccount(accountId, cfg);
  if (resolved.isPrimary || !resolved.bin) {
    throw new FleetError('bad_request', `Not a secondary AGY account: ${accountId}`);
  }
  const results = probe ? await probe('agy', resolved.bin) : await defaultSecondaryAgyProbe(resolved.bin);
  const check = buildDashboardCheck('agy', true, results, Date.now());
  const primaryBin = cfg.agents.agy?.bin;
  const enriched = await enrichDashboardStatus('agy', {
    agent: 'agy',
    bin: resolved.bin,
    directory,
    config: cfg,
    check,
    results,
    redact: redactSensitive,
    runCommand: (args, kind = 'status') =>
      kind === 'status' && args.length === 1 && args[0] === 'models' && primaryBin && isAgyWarmEligible(primaryBin)
        ? agyModelsCached(primaryBin, directory, { forceRefresh: false, maxAgeMs: 24 * 60 * 60_000, now: Date.now() })
        : runProbeCommand(resolved.bin!, args, kind),
  });
  Object.assign(check, enriched);
  writeAgyAccountCheck(resolved.id, check);
  return check;
}

/** Launches the standalone AgyAccountManager desktop tool if packaged or installed. */
export function openAgyAccountManagerExecutable(): void {
  const moduleDir = path.dirname(fileURLToPath(import.meta.url));
  const localAppData = process.env.LOCALAPPDATA?.trim();
  const candidates = [
    ...(localAppData ? [path.join(localAppData, 'Programs', 'AntiCliTool', 'AgyAccountManager.exe')] : []),
    path.resolve(path.dirname(process.execPath), '..', 'AgyAccountManager.exe'),
    path.resolve(path.dirname(process.execPath), 'AgyAccountManager.exe'),
    path.resolve(moduleDir, '..', 'dist', 'AgyAccountManager', 'AgyAccountManager.exe'),
    path.resolve('dist', 'AgyAccountManager', 'AgyAccountManager.exe'),
    path.join(agyAccountsDir(), 'bin', 'AgyAccountManager.exe'),
  ];
  const exePath = candidates.find((candidate) => existsSync(candidate));
  if (!exePath) {
    throw new FleetError('not_found', 'Không tìm thấy AgyAccountManager.exe. Hãy đóng gói công cụ trước.');
  }
  spawn(exePath, [], { detached: true, stdio: 'ignore', windowsHide: false }).unref();
}
