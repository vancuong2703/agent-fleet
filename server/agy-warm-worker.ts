import { spawn } from '@lydell/node-pty';
import { existsSync, mkdirSync, readFileSync, renameSync, statSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { stripVTControlCharacters } from 'node:util';
import headless from '@xterm/headless';

export const AGY_AUTH_REQUIRED = 'AGY authentication required. Open AGY and sign in, then check again.';
const AUTH_REQUIRED = /authentication required|waiting for authentication|you are not logged|not logged in|please log in|login required/i;

/** Returns true only when `bin` points to an existing non-empty AGY executable file (never a directory or `node.exe` test stub). */
export function isAgyWarmEligible(bin: string | null | undefined): bin is string {
  if (!bin || process.env.FLEET_DISABLE_AGY_WARM_WORKER === '1') return false;
  const base = path.basename(bin).toLowerCase();
  if (base === 'node' || base === 'node.exe') return false;
  try {
    const stat = statSync(bin);
    return stat.isFile() && stat.size > 0;
  } catch {
    return false;
  }
}

export interface AgyProbeResult {
  command: string;
  kind: 'version' | 'status' | 'usage';
  ok: boolean;
  exitCode: number | null;
  stdout: string;
  stderr: string;
}

export type AgyJsonEnvelope =
  | {
      kind: 'usage';
      buckets: Array<{ group: string; window: '5h' | 'week'; remainingPct: number; resetAt: string | null }>;
    }
  | {
      kind: 'credits';
      remainingCredits: number | null;
      upgradeUri: string | null;
    };

interface AgyMetaCacheEntry {
  signature: string;
  version?: string;
  modelsStdout?: string;
  modelsUpdatedAt?: number;
}

export interface AgyWarmWorkerOptions {
  bin: string;
  directory: string;
  ptySpawn?: typeof spawn;
  idleTtlMs?: number;
  initialPlanWaitMs?: number;
  commandSettleMs?: number;
}

const metaCacheStore = new Map<string, Record<string, AgyMetaCacheEntry>>();
const warmWorkers = new Map<string, AgyWarmWorker>();

/** Strips raw emails, OAuth query secrets, API keys, Bearer tokens, and JWTs from AGY output. */
export function sanitizeAgyOutput(text: string): string {
  return text
    .replace(/\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b/g, '[redacted-email]')
    .replace(/([?&](?:state|code|token|access_token|refresh_token)=)[^&\s]+/gi, '$1***')
    .replace(/\bsk-[A-Za-z0-9_-]{6,}\b/g, '[redacted-key]')
    .replace(/\bBearer[ \t]+[A-Za-z0-9._~+/=-]+/gi, 'Bearer ***')
    .replace(/\beyJ[A-Za-z0-9_-]{8,}(?:\.[A-Za-z0-9_-]*){0,2}/g, '[redacted-jwt]');
}

function lastMatch(text: string, pattern: RegExp): RegExpMatchArray | undefined {
  return [...text.matchAll(pattern)].at(-1);
}

function snapshotTerminal(screen: headless.Terminal): string {
  const buffer = screen.buffer.active;
  const start = buffer.baseY;
  const end = Math.min(buffer.length, start + screen.rows);
  const lines: string[] = [];
  for (let index = start; index < end; index++) {
    lines.push(buffer.getLine(index)?.translateToString(true) ?? '');
  }
  return lines.join('\n').trim();
}

/** Runs a one-shot AGY CLI command inside a hidden ConPTY and returns sanitized output. */
export function runAgyConptyPrint(
  bin: string,
  args: string[],
  options: {
    cwd: string;
    timeoutMs?: number;
    cols?: number;
    rows?: number;
    kind?: 'version' | 'status';
    ptySpawn?: typeof spawn;
  },
): Promise<AgyProbeResult> {
  const kind = options.kind ?? 'status';
  const label = `${path.basename(bin)} ${args.join(' ')}`;
  mkdirSync(options.cwd, { recursive: true });

  return new Promise(resolve => {
    let pty: ReturnType<typeof spawn>;
    try {
      pty = (options.ptySpawn ?? spawn)(bin, args, {
        cwd: options.cwd,
        cols: options.cols ?? 4096,
        rows: options.rows ?? 24,
        name: 'xterm-256color',
        useConptyDll: true,
        env: { ...process.env, PWD: options.cwd, TERM: 'xterm-256color', NO_COLOR: '1' },
      });
    } catch (error) {
      resolve({ command: label, kind, ok: false, exitCode: null, stdout: '', stderr: sanitizeAgyOutput(String(error)) });
      return;
    }

    const chunks: string[] = [];
    let tail = '';
    let settled = false;
    let exitTimer: ReturnType<typeof setTimeout> | null = null;

    const cleanup = () => {
      clearTimeout(timeoutTimer);
      if (exitTimer) {
        clearTimeout(exitTimer);
        exitTimer = null;
      }
      dataDisp.dispose();
      exitDisp.dispose();
      try {
        pty.kill();
      } catch {
        // PTY may have already exited.
      }
    };

    const finish = (result: AgyProbeResult) => {
      if (settled) return;
      settled = true;
      cleanup();
      resolve(result);
    };

    const dataDisp = pty.onData(chunk => {
      if (settled) return;
      chunks.push(chunk);
      tail = stripVTControlCharacters((tail + chunk).slice(-8000)).slice(-4000);
      if (AUTH_REQUIRED.test(tail)) {
        finish({ command: label, kind, ok: false, exitCode: null, stdout: '', stderr: AGY_AUTH_REQUIRED });
      }
    });

    const exitDisp = pty.onExit(({ exitCode }) => {
      if (settled || exitTimer) return;
      // Wait briefly for any final buffered ConPTY chunk before reading collected output.
      exitTimer = setTimeout(() => {
        if (settled) return;
        const stripped = stripVTControlCharacters(chunks.join('')).replace(/\r\n/g, '\n');
        if (AUTH_REQUIRED.test(stripped)) {
          finish({ command: label, kind, ok: false, exitCode: null, stdout: '', stderr: AGY_AUTH_REQUIRED });
          return;
        }
        const clean = sanitizeAgyOutput(stripped);
        const ok = exitCode === 0 && !!clean.trim();
        finish({
          command: label,
          kind,
          ok,
          exitCode,
          stdout: clean.slice(0, 64_000),
          stderr: ok ? '' : exitCode !== 0 ? `AGY report unavailable: command failed (exit ${exitCode ?? 'unknown'}).` : 'AGY returned an empty report.',
        });
      }, 25);
    });

    const timeoutTimer = setTimeout(() => {
      finish({ command: label, kind, ok: false, exitCode: null, stdout: '', stderr: 'AGY report unavailable: timed out.' });
    }, options.timeoutMs ?? 20_000);
    timeoutTimer.unref();
  });
}

/** Normalizes ConPTY `agy models` spinner/space-padded output into `id\tlabel` TSV lines. */
export function normalizeAgyModelsOutput(raw: string): string {
  const rows: string[] = [];
  for (const part of raw.split(/[\r\n]+/)) {
    const line = stripVTControlCharacters(part).replace(/^\uFEFF/, '').trim();
    if (!line) continue;
    if (/^[⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏]|fetching\s+available\s+models/i.test(line)) continue;
    if (/^(?:id|model)\s{2,}(?:name|label|description|display\s*name)$/i.test(line)) continue;
    const match = /^([A-Za-z0-9][A-Za-z0-9_./:-]{0,199})(?:\t|\s{2,})([^\r\n]+)$/.exec(line);
    if (!match) continue;
    const id = match[1]!;
    const label = match[2]!.trim();
    if (!label) continue;
    rows.push(`${id}\t${label}`);
  }
  return rows.join('\n');
}

function binarySignature(bin: string): string | null {
  try {
    const resolved = path.resolve(bin);
    const stat = statSync(resolved);
    return `${resolved}|${stat.size}|${Math.trunc(stat.mtimeMs)}`;
  } catch {
    return null;
  }
}

function loadMetaCache(cacheFile: string): Record<string, AgyMetaCacheEntry> {
  if (!existsSync(cacheFile)) {
    metaCacheStore.delete(cacheFile);
    const empty: Record<string, AgyMetaCacheEntry> = {};
    metaCacheStore.set(cacheFile, empty);
    return empty;
  }
  const cached = metaCacheStore.get(cacheFile);
  if (cached) return cached;
  try {
    const parsed = JSON.parse(readFileSync(cacheFile, 'utf8')) as unknown;
    if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
      const entries = parsed as Record<string, AgyMetaCacheEntry>;
      metaCacheStore.set(cacheFile, entries);
      return entries;
    }
  } catch {
    // Missing or malformed cache file falls back to empty store.
  }
  const empty: Record<string, AgyMetaCacheEntry> = {};
  metaCacheStore.set(cacheFile, empty);
  return empty;
}

function saveMetaCache(cacheFile: string, entries: Record<string, AgyMetaCacheEntry>): void {
  metaCacheStore.set(cacheFile, entries);
  mkdirSync(path.dirname(cacheFile), { recursive: true });
  const tmp = `${cacheFile}.${process.pid}.${Date.now()}.tmp`;
  writeFileSync(tmp, JSON.stringify(entries, null, 2), 'utf8');
  renameSync(tmp, cacheFile);
}

/** Returns cached AGY CLI version keyed by binary stat signature, probing via ConPTY on cache miss. */
export async function agyVersionCached(
  bin: string,
  directory: string,
  options?: { ptySpawn?: typeof spawn },
): Promise<string> {
  const resolved = path.resolve(bin);
  const sig = binarySignature(bin);
  const cacheFile = path.join(directory, 'agy-meta-node-cache.json');
  const cache = loadMetaCache(cacheFile);
  const existing = cache[resolved];
  if (sig && existing?.signature === sig && existing.version) {
    return existing.version;
  }

  const probe = await runAgyConptyPrint(bin, ['--version'], {
    cwd: directory,
    timeoutMs: 8_000,
    cols: 200,
    rows: 10,
    kind: 'version',
    ptySpawn: options?.ptySpawn,
  });
  if (!probe.ok) return '';

  const match = /\b\d+\.\d+\.\d+\b/.exec(probe.stdout);
  const firstLine = probe.stdout.split(/\r?\n/).map(line => line.trim()).find(Boolean) ?? '';
  const version = match ? match[0] : firstLine;
  if (version && sig) {
    cache[resolved] = { ...existing, signature: sig, version };
    saveMetaCache(cacheFile, cache);
  }
  return version;
}

/** Returns cached normalized `agy models` TSV output keyed by binary stat signature and optional TTL. */
export async function agyModelsCached(
  bin: string,
  directory: string,
  options?: { forceRefresh?: boolean; maxAgeMs?: number; now?: number; ptySpawn?: typeof spawn },
): Promise<AgyProbeResult> {
  const resolved = path.resolve(bin);
  const sig = binarySignature(bin);
  const cacheFile = path.join(directory, 'agy-meta-node-cache.json');
  const cache = loadMetaCache(cacheFile);
  const existing = cache[resolved];
  const now = options?.now ?? Date.now();
  const withinAge = options?.maxAgeMs === undefined
    || (typeof existing?.modelsUpdatedAt === 'number' && now - existing.modelsUpdatedAt <= options.maxAgeMs);

  if (!options?.forceRefresh && sig && existing?.signature === sig && existing.modelsStdout && withinAge) {
    return {
      command: `${path.basename(bin)} models`,
      kind: 'status',
      ok: true,
      exitCode: 0,
      stdout: existing.modelsStdout,
      stderr: '',
    };
  }

  const probe = await runAgyConptyPrint(bin, ['models'], {
    cwd: directory,
    timeoutMs: 20_000,
    cols: 512,
    rows: 100,
    kind: 'status',
    ptySpawn: options?.ptySpawn,
  });
  if (!probe.ok) return probe;

  const normalized = normalizeAgyModelsOutput(probe.stdout);
  if (!normalized) {
    return { ...probe, ok: false, stdout: '', stderr: probe.stderr || 'AGY returned an empty models list.' };
  }

  if (sig) {
    cache[resolved] = { ...existing, signature: sig, modelsStdout: normalized, modelsUpdatedAt: now };
    saveMetaCache(cacheFile, cache);
  }
  return { ...probe, ok: true, stdout: normalized, stderr: '' };
}

/** Parses AGY `--output-format json` envelope for `/usage` or `/credits`. */
export function parseAgyJsonEnvelope(raw: string): AgyJsonEnvelope | null {
  const start = raw.indexOf('{');
  const end = raw.lastIndexOf('}');
  if (start < 0 || end <= start) return null;

  let obj: unknown;
  try {
    obj = JSON.parse(raw.slice(start, end + 1));
  } catch {
    return null;
  }

  if (!obj || typeof obj !== 'object') return null;
  const record = obj as {
    status?: unknown;
    command?: {
      name?: unknown;
      data?: {
        groups?: Array<{
          name?: unknown;
          buckets?: Array<{
            window?: unknown;
            remaining_fraction?: unknown;
            reset_at?: unknown;
            reset_time?: unknown;
            resetAt?: unknown;
          }>;
        }>;
        remaining_credits?: unknown;
        upgrade_uri?: unknown;
      };
    };
  };

  if (record.status !== 'SUCCESS' || !record.command) return null;

  if (record.command.name === 'usage' && Array.isArray(record.command.data?.groups)) {
    const buckets: Array<{ group: string; window: '5h' | 'week'; remainingPct: number; resetAt: string | null }> = [];
    for (const g of record.command.data.groups) {
      const group = String(g?.name ?? '').trim().toUpperCase();
      if (!group || !Array.isArray(g?.buckets)) continue;
      for (const bucket of g.buckets) {
        const w = bucket?.window === '5h'
          ? '5h'
          : bucket?.window === 'weekly' || bucket?.window === 'week'
            ? 'week'
            : null;
        if (!w || typeof bucket?.remaining_fraction !== 'number' || !Number.isFinite(bucket.remaining_fraction)) continue;
        const remainingPct = Math.max(0, Math.min(100, Number((bucket.remaining_fraction * 100).toFixed(6))));
        const rawReset = bucket.reset_at ?? bucket.reset_time ?? bucket.resetAt;
        const resetAt = typeof rawReset === 'string' && rawReset.trim() ? rawReset.trim() : null;
        buckets.push({ group, window: w, remainingPct, resetAt });
      }
    }
    return { kind: 'usage', buckets };
  }

  if (record.command.name === 'credits') {
    const data = record.command.data;
    return {
      kind: 'credits',
      remainingCredits: typeof data?.remaining_credits === 'number' && Number.isFinite(data.remaining_credits)
        ? data.remaining_credits
        : null,
      upgradeUri: typeof data?.upgrade_uri === 'string' && data.upgrade_uri.trim() ? data.upgrade_uri.trim() : null,
    };
  }

  return null;
}

/** Persistent hidden ConPTY session running interactive AGY CLI for fast `/usage` and `/credits` checks. */
export class AgyWarmWorker {
  private readonly bin: string;
  private readonly cwd: string;
  private readonly idleTtlMs: number;
  private readonly initialPlanWaitMs: number;
  private readonly commandSettleMs: number;
  private pty: ReturnType<typeof spawn> | null = null;
  private screen: headless.Terminal;
  private dataDisp: { dispose(): void } | null = null;
  private exitDisp: { dispose(): void } | null = null;
  private replies: { dispose(): void } | null = null;
  private idleTimer: ReturnType<typeof setTimeout> | null = null;
  private waiters = new Set<() => void>();
  private sleepCancels = new Set<() => void>();
  private mutex: Promise<void> = Promise.resolve();

  private lastScreen = '';
  private renderSeq = 0;
  private trusted = false;
  private promptReady = false;
  private authFailed = false;
  private exited = false;
  private closed = false;
  private planWaitDone = false;
  private authenticated = false;
  private cachedPlan: string | null = null;
  private cachedModel: string | null = null;
  private cachedEffort: string | null = null;

  constructor(options: AgyWarmWorkerOptions) {
    this.bin = options.bin;
    this.cwd = path.join(options.directory, 'status-workspaces', 'agy-warm');
    this.idleTtlMs = options.idleTtlMs ?? 15 * 60_000;
    this.initialPlanWaitMs = options.initialPlanWaitMs ?? 3_500;
    this.commandSettleMs = options.commandSettleMs ?? 100;

    mkdirSync(this.cwd, { recursive: true });
    this.screen = new headless.Terminal({ cols: 160, rows: 100, scrollback: 300, allowProposedApi: true });

    try {
      this.pty = (options.ptySpawn ?? spawn)(this.bin, [], {
        cwd: this.cwd,
        cols: 160,
        rows: 100,
        name: 'xterm-256color',
        useConptyDll: true,
        env: { ...process.env, PWD: this.cwd, TERM: 'xterm-256color', COLORTERM: 'truecolor' },
      });
    } catch {
      this.exited = true;
      this.screen.dispose();
      return;
    }

    this.replies = this.screen.onData(text => {
      if (!this.closed && !this.exited && this.pty) {
        this.pty.write(text);
      }
    });

    this.dataDisp = this.pty.onData(chunk => {
      if (this.closed || this.exited) return;
      this.screen.write(chunk, () => {
        if (!this.closed) this.inspectScreen();
      });
    });

    this.exitDisp = this.pty.onExit(() => {
      this.exited = true;
      this.wakeWaiters();
      this.disposeHandles();
    });

    this.resetIdleTimer();
  }

  get isDead(): boolean {
    return this.closed || this.exited || this.authFailed;
  }

  get isAuthFailed(): boolean {
    return this.authFailed;
  }

  private resetIdleTimer(): void {
    if (this.idleTimer) clearTimeout(this.idleTimer);
    if (this.closed) return;
    this.idleTimer = setTimeout(() => this.close(), this.idleTtlMs);
    this.idleTimer.unref();
  }

  private inspectScreen(): void {
    const s = snapshotTerminal(this.screen);
    this.lastScreen = s;
    this.renderSeq += 1;

    if (!this.trusted && /Do\s*you\s*trust/i.test(s)) {
      this.trusted = true;
      this.pty?.write('\r');
    }

    if (AUTH_REQUIRED.test(s)) {
      this.authFailed = true;
      try {
        this.pty?.kill();
      } catch {
        // Already exited.
      }
      this.wakeWaiters();
      return;
    }

    if (/\?\s*for\s*shortcuts/i.test(s)) {
      this.promptReady = true;
    }

    const planMatch = /\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}[ \t]+\(([^\r\n)]+)\)/.exec(s);
    if (planMatch) {
      this.authenticated = true;
      this.cachedPlan = planMatch[1]!.trim();
    } else if (/\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b/.test(s)) {
      this.authenticated = true;
    }

    const modelMatch = lastMatch(
      s,
      /(?:(?:default|accept-edits|auto|plan)\s*·\s*)?((?:Gemini|Claude|GPT|Qwen|DeepSeek)[^\r\n·]{0,65})\s*·\s*(low|medium|high|xhigh|max)/gi,
    );
    if (modelMatch) {
      this.cachedModel = modelMatch[1]!.trim();
      this.cachedEffort = modelMatch[2]!.toLowerCase();
    } else {
      const headerLines = s.split('\n').slice(0, 6).join('\n');
      const fallbackMatch = /((?:Gemini|Claude|GPT|Qwen|DeepSeek)[^\r\n(·]{0,65})\s*\((low|medium|high|xhigh|max)\)/i.exec(headerLines);
      if (fallbackMatch) {
        this.cachedModel = fallbackMatch[1]!.trim();
        this.cachedEffort = fallbackMatch[2]!.toLowerCase();
      }
    }

    this.wakeWaiters();
  }

  private wakeWaiters(): void {
    for (const check of [...this.waiters]) check();
  }

  private waitUntil(predicate: () => boolean, timeoutMs: number): Promise<boolean> {
    if (predicate()) return Promise.resolve(true);
    return new Promise(resolve => {
      let done = false;
      const finish = (result: boolean) => {
        if (done) return;
        done = true;
        clearTimeout(timer);
        this.waiters.delete(check);
        resolve(result);
      };
      const check = () => {
        if (predicate()) finish(true);
      };
      const timer = setTimeout(() => finish(predicate()), timeoutMs);
      timer.unref();
      this.waiters.add(check);
    });
  }

  private sleep(ms: number): Promise<void> {
    if (this.closed || this.exited || this.authFailed || ms <= 0) return Promise.resolve();
    return new Promise(resolve => {
      const cancel = () => {
        clearTimeout(timer);
        this.sleepCancels.delete(cancel);
        resolve();
      };
      const timer = setTimeout(cancel, ms);
      timer.unref();
      this.sleepCancels.add(cancel);
    });
  }

  async check(options: { includeCredits?: boolean } = {}): Promise<AgyProbeResult[]> {
    const run = this.mutex.then(() => this.runCheck(options));
    this.mutex = run.then(() => undefined, () => undefined);
    return run;
  }

  private async runCheck(options: { includeCredits?: boolean }): Promise<AgyProbeResult[]> {
    const includeCredits = options.includeCredits !== false;
    const label = `${path.basename(this.bin)} → /usage${includeCredits ? ' → /credits' : ''}`;
    this.resetIdleTimer();

    if (this.authFailed) {
      return [{ command: label, kind: 'status', ok: false, exitCode: null, stdout: '', stderr: AGY_AUTH_REQUIRED }];
    }
    if (this.closed || this.exited || !this.pty) {
      return [{ command: label, kind: 'status', ok: false, exitCode: null, stdout: '', stderr: 'AGY warm worker unavailable.' }];
    }

    await this.waitUntil(() => this.promptReady || this.authFailed || this.exited || this.closed, 12_000);
    if (this.authFailed) {
      return [{ command: label, kind: 'status', ok: false, exitCode: null, stdout: '', stderr: AGY_AUTH_REQUIRED }];
    }
    if (this.exited || this.closed || !this.promptReady) {
      return [{ command: label, kind: 'status', ok: false, exitCode: null, stdout: '', stderr: 'AGY warm worker prompt timed out.' }];
    }

    if (!this.planWaitDone && this.cachedPlan === null) {
      await this.waitUntil(() => this.cachedPlan !== null || this.authFailed || this.exited || this.closed, this.initialPlanWaitMs);
      this.planWaitDone = true;
      if (this.authFailed) {
        return [{ command: label, kind: 'status', ok: false, exitCode: null, stdout: '', stderr: AGY_AUTH_REQUIRED }];
      }
      if (this.exited || this.closed) {
        return [{ command: label, kind: 'status', ok: false, exitCode: null, stdout: '', stderr: 'AGY warm worker exited unexpectedly.' }];
      }
    }

    this.pty.write('\x1b');
    await this.waitUntil(
      () =>
        this.authFailed
        || this.exited
        || this.closed
        || (
          !(/(?:Weekly|Five\s*Hour)\s*Limit\s*Remaining/i.test(this.lastScreen) && /\d+(?:\.\d+)?\s*%/.test(this.lastScreen))
          && !/Remaining\s*(?:AI\s*)?Credits|AI\s*Credits\s*not\s*enabled/i.test(this.lastScreen)
        ),
      150,
    );
    await this.sleep(30);
    if (this.isDead) return this.deadResult(label);
    this.pty.write('/usage');
    await this.sleep(50);
    if (this.isDead) return this.deadResult(label);
    const usageSeq = this.renderSeq;
    this.pty.write('\r');

    const usageReady = await this.waitUntil(
      () =>
        this.authFailed
        || this.exited
        || this.closed
        || (
          this.renderSeq > usageSeq
          && /(?:Weekly|Five\s*Hour)\s*Limit\s*Remaining/i.test(this.lastScreen)
          && /\d+(?:\.\d+)?\s*%/.test(this.lastScreen)
          && !/Remaining\s*(?:AI\s*)?Credits|AI\s*Credits\s*not\s*enabled/i.test(this.lastScreen)
        ),
      4_500,
    );
    if (this.authFailed) {
      return [{ command: label, kind: 'status', ok: false, exitCode: null, stdout: '', stderr: AGY_AUTH_REQUIRED }];
    }
    if (this.exited || this.closed) {
      return [{ command: label, kind: 'status', ok: false, exitCode: null, stdout: '', stderr: 'AGY warm worker exited during /usage.' }];
    }
    if (usageReady) {
      await this.sleep(this.commandSettleMs);
    }
    const usageScreen = sanitizeAgyOutput(this.lastScreen);
    this.pty?.write('\x1b');
    await this.waitUntil(
      () =>
        this.authFailed
        || this.exited
        || this.closed
        || !/(?:Weekly|Five\s*Hour)\s*Limit\s*Remaining/i.test(this.lastScreen),
      500,
    );

    let creditsScreen = '';
    if (includeCredits && !this.isDead) {
      await this.sleep(40);
      if (!this.isDead) {
        this.pty?.write('/credits');
        await this.sleep(50);
      }
      if (!this.isDead) {
        const creditsSeq = this.renderSeq;
        this.pty?.write('\r');
        const creditsReady = await this.waitUntil(
          () =>
            this.authFailed
            || this.exited
            || this.closed
            || (
              this.renderSeq > creditsSeq
              && /Remaining\s*(?:AI\s*)?Credits|AI\s*Credits\s*not\s*enabled/i.test(this.lastScreen)
            ),
          3_000,
        );
        if (this.authFailed) {
          return [{ command: label, kind: 'status', ok: false, exitCode: null, stdout: '', stderr: AGY_AUTH_REQUIRED }];
        }
        if (creditsReady && !this.exited && !this.closed) {
          await this.sleep(60);
        }
        creditsScreen = sanitizeAgyOutput(this.lastScreen);
        this.pty?.write('\x1b');
        await this.waitUntil(
          () =>
            this.authFailed
            || this.exited
            || this.closed
            || !/Remaining\s*(?:AI\s*)?Credits|AI\s*Credits\s*not\s*enabled/i.test(this.lastScreen),
          500,
        );
      }
    }

    const headers: string[] = [];
    if (this.authenticated) headers.push('Account: Đã đăng nhập (AGY CLI)');
    if (this.cachedPlan) headers.push(`Plan: ${sanitizeAgyOutput(this.cachedPlan)}`);
    if (this.cachedModel && this.cachedEffort) headers.push(`${sanitizeAgyOutput(this.cachedModel)} · ${this.cachedEffort}`);

    const parts = [
      ...(headers.length ? [headers.join('\n')] : []),
      usageScreen,
      ...(creditsScreen ? [creditsScreen] : []),
    ].filter(Boolean);
    const combinedStdout = parts.join('\n\n').slice(0, 64_000);
    const hasUsageBuckets = /(?:Weekly|Five\s*Hour)\s*Limit\s*Remaining/i.test(usageScreen) && /\d+(?:\.\d+)?\s*%/.test(usageScreen);

    return [{
      command: label,
      kind: 'status',
      ok: hasUsageBuckets,
      exitCode: hasUsageBuckets ? 0 : null,
      stdout: combinedStdout,
      stderr: hasUsageBuckets ? '' : 'AGY warm screen incomplete.',
    }];
  }

  private deadResult(label: string): AgyProbeResult[] {
    return [{
      command: label,
      kind: 'status',
      ok: false,
      exitCode: null,
      stdout: '',
      stderr: this.authFailed ? AGY_AUTH_REQUIRED : 'AGY warm worker unavailable.',
    }];
  }

  private disposeHandles(): void {
    this.dataDisp?.dispose();
    this.dataDisp = null;
    this.exitDisp?.dispose();
    this.exitDisp = null;
    this.replies?.dispose();
    this.replies = null;
    try {
      this.screen.dispose();
    } catch {
      // Terminal may already be disposed.
    }
  }

  close(): void {
    if (this.closed) return;
    this.closed = true;
    if (this.idleTimer) {
      clearTimeout(this.idleTimer);
      this.idleTimer = null;
    }
    for (const cancel of [...this.sleepCancels]) cancel();
    this.wakeWaiters();
    this.disposeHandles();
    try {
      this.pty?.kill();
    } catch {
      // PTY may have already exited.
    }
    this.pty = null;
  }
}

function workerKey(bin: string, directory: string): string {
  return `${path.resolve(bin)}|${path.resolve(directory)}`;
}

/** Pre-spawns a warm hidden ConPTY worker for the given AGY binary and data directory. */
export function prewarmAgyWorker(
  bin: string,
  directory: string,
  options?: Omit<AgyWarmWorkerOptions, 'bin' | 'directory'>,
): AgyWarmWorker {
  const key = workerKey(bin, directory);
  const existing = warmWorkers.get(key);
  if (existing && !existing.isDead) return existing;
  existing?.close();
  const worker = new AgyWarmWorker({ bin, directory, ...options });
  warmWorkers.set(key, worker);
  return worker;
}

/** Runs an interactive `/usage` (+ optional `/credits`) check using a pooled warm ConPTY worker. */
export async function checkAgyWarm(
  bin: string,
  directory: string,
  options?: { includeCredits?: boolean } & Omit<AgyWarmWorkerOptions, 'bin' | 'directory'>,
): Promise<AgyProbeResult[]> {
  const key = workerKey(bin, directory);
  const worker = prewarmAgyWorker(bin, directory, options);
  const results = await worker.check({ includeCredits: options?.includeCredits });
  if (worker.isDead) {
    worker.close();
    if (warmWorkers.get(key) === worker) {
      warmWorkers.delete(key);
    }
  }
  return results;
}

/** Disposes and kills all active warm AGY ConPTY workers. */
export function closeAgyWarmWorkers(): void {
  for (const worker of warmWorkers.values()) {
    worker.close();
  }
  warmWorkers.clear();
}
