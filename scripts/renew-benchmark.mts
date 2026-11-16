/**
 * P0-B reproducible performance baseline for the Rust + Slint renewal.
 *
 * Every profile, database and log lives under `.tmp/renew benchmark <id>/`.
 * The user profiles (`%LOCALAPPDATA%\AgentFleetDesktop`, `%LOCALAPPDATA%\agent-fleet`)
 * are never read or modified, and runtime tokens are never written to the report.
 *
 * Measurements:
 *   1. legacy AgentFleet.exe: cold/warm startup + whole owned process tree idle RAM/CPU.
 *   2. Slint preview: demo render (`--demo --capture -`) and connected idle mode.
 *   3. heavy workload: 10k tasks + ~50 MiB JSONL events on an isolated Store/HTTP server.
 *   4. package inventory: unpacked/exe/zip bytes.
 */
import { execFile, spawn, type ChildProcess } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { once } from 'node:events';
import { createWriteStream, existsSync, lstatSync, readdirSync, type Stats } from 'node:fs';
import { lstat, mkdir, mkdtemp, readFile, readdir, stat, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { finished } from 'node:stream/promises';
import { setTimeout as delay } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';
import { buildServer } from '../server/api.js';
import { Bus } from '../server/bus.js';
import type { FleetConfig } from '../server/config.js';
import { TaskService } from '../server/service.js';
import { Store } from '../server/store.js';

const root = path.resolve(import.meta.dirname, '..');
const tmpRoot = path.join(root, '.tmp');
const MiB = 1024 * 1024;
const PNG_SIGNATURE = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
const PROCESS_QUERY = [
  '[Console]::OutputEncoding=[System.Text.Encoding]::UTF8;',
  'Get-CimInstance Win32_Process |',
  'Select-Object ProcessId,ParentProcessId,Name,WorkingSetSize,PrivatePageCount,UserModeTime,KernelModeTime |',
  'ConvertTo-Json -Compress',
].join(' ');

// Runtime tokens are tracked so the report writer can prove none of them leaked.
const secrets = new Set<string>();
const liveChildren = new Set<ChildProcess>();

interface Options {
  idleSec: number;
  launches: number;
  skipLegacy: boolean;
  skipSlint: boolean;
  skipWorkload: boolean;
  writeDoc: string | null;
  legacyExe: string | null;
  slintExe: string | null;
  help: boolean;
}

interface ProcessRow {
  pid: number;
  parentPid: number;
  name: string;
  privateBytes: number;
  workingSetBytes: number;
  cpu100ns: number;
}

interface TreeState {
  rootPids: number[];
  known: Set<number>;
  cpu: Map<number, number>;
  at: number | null;
  startedAt: number;
}

interface TreeSample {
  atMs: number;
  privateBytes: number;
  appPrivateBytes: number;
  agentPrivateBytes: number;
  workingSetBytes: number;
  cpuPct: number | null;
  processCount: number;
  processes: Array<{ pid: number; parentPid: number; name: string; privateBytes: number; role: 'app' | 'agent' }>;
}

interface Measurement {
  data: Record<string, unknown>;
  summary: string;
  failure?: string;
}

function usage(): void {
  console.log(`Usage: npx tsx scripts/renew-benchmark.mts [options]

  --idle-sec <n>          seconds to sample idle resource usage (default 60)
  --launches <n>          startup launches for legacy desktop and Slint demo (default 3; 10 for full run)
  --skip-legacy           skip the legacy AgentFleet.exe measurement
  --skip-slint            skip the Slint preview measurement
  --skip-workload         skip the 10k-task / 50 MiB heavy workload measurement
  --legacy-exe <path>     explicit AgentFleet.exe (default: latest dist/AgentFleet-<version>)
  --slint-exe <path>      explicit AgentFleetSlint.exe (default: latest dist/AgentFleetSlint-<version>)
  --write-doc <path>      also write the JSON report to a repo-relative path
  --help                  print this help and exit

All temporary profiles/databases are created under .tmp/renew benchmark <id>/.
The report is always written to .tmp/renew benchmark <id>/benchmark.json.`);
}

function positiveInt(raw: string, flag: string, allowZero = false): number {
  const value = Number(raw);
  if (!Number.isInteger(value) || value < (allowZero ? 0 : 1)) {
    throw new Error(`${flag} expects ${allowZero ? 'a non-negative' : 'a positive'} integer, got ${JSON.stringify(raw)}`);
  }
  return value;
}

function parseArgs(argv: string[]): Options {
  const options: Options = {
    idleSec: 60, launches: 3, skipLegacy: false, skipSlint: false, skipWorkload: false,
    writeDoc: null, legacyExe: null, slintExe: null, help: false,
  };
  for (let index = 0; index < argv.length; index++) {
    let arg = argv[index]!;
    let inline: string | undefined;
    const equals = arg.indexOf('=');
    if (arg.startsWith('--') && equals > 0) {
      inline = arg.slice(equals + 1);
      arg = arg.slice(0, equals);
    }
    const value = (): string => {
      if (inline !== undefined) return inline;
      const next = argv[++index];
      if (next === undefined) throw new Error(`${arg} needs a value`);
      return next;
    };
    switch (arg) {
      case '--idle-sec': options.idleSec = positiveInt(value(), '--idle-sec', true); break;
      case '--launches': options.launches = positiveInt(value(), '--launches'); break;
      case '--skip-legacy': options.skipLegacy = true; break;
      case '--skip-slint': options.skipSlint = true; break;
      case '--skip-workload': options.skipWorkload = true; break;
      case '--legacy-exe': options.legacyExe = value(); break;
      case '--slint-exe': options.slintExe = value(); break;
      case '--write-doc': options.writeDoc = value(); break;
      case '--help': options.help = true; break;
      default: throw new Error(`Unknown option ${arg}`);
    }
  }
  return options;
}

function round(value: number, digits = 2): number {
  const factor = 10 ** digits;
  return Math.round(value * factor) / factor;
}

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function stats(values: number[], digits = 2) {
  const sorted = [...values].sort((a, b) => a - b);
  const count = sorted.length;
  if (count === 0) return { samples: 0, median: null, p95: null, max: null, mean: null };
  const median = count % 2 === 1 ? sorted[(count - 1) / 2]! : (sorted[count / 2 - 1]! + sorted[count / 2]!) / 2;
  const p95 = sorted[Math.min(count - 1, Math.ceil(count * 0.95) - 1)]!;
  const mean = values.reduce((sum, value) => sum + value, 0) / count;
  return {
    samples: count,
    median: round(median, digits),
    p95: round(p95, digits),
    max: round(sorted[count - 1]!, digits),
    mean: round(mean, digits),
  };
}

function formatMiB(bytes: number): string {
  return `${round(bytes / MiB, 1)} MiB`;
}

function formatSeconds(ms: number): string {
  return `${round(ms / 1000, 2)}s`;
}

function execFileText(file: string, args: string[], timeout = 30_000): Promise<string> {
  return new Promise((resolve, reject) => {
    execFile(file, args, { windowsHide: true, timeout, maxBuffer: 64 * MiB, encoding: 'utf8' }, (error, stdout, stderr) => {
      if (error) {
        reject(new Error(`${path.basename(file)} failed: ${error.message}${stderr ? ` ${String(stderr).slice(0, 300)}` : ''}`));
        return;
      }
      resolve(String(stdout));
    });
  });
}

function taskkill(args: string[]): Promise<void> {
  return new Promise(resolve => {
    execFile('taskkill', args, { windowsHide: true, timeout: 15_000 }, () => resolve());
  });
}

async function statIfExists(file: string): Promise<Stats | null> {
  try { return await stat(file); } catch { return null; }
}

async function readTrimmedIfExists(file: string): Promise<string | null> {
  try { return (await readFile(file, 'utf8')).trim(); } catch { return null; }
}

function processAlive(pid: number): boolean {
  try { process.kill(pid, 0); return true; }
  catch (error) {
    return (error as NodeJS.ErrnoException).code !== 'ESRCH';
  }
}

async function waitExit(child: ChildProcess, ms: number): Promise<boolean> {
  if (child.exitCode !== null) return true;
  return new Promise(resolve => {
    let settled = false;
    const timer = setTimeout(() => {
      if (settled) return;
      settled = true;
      resolve(false);
    }, ms);
    child.once('exit', () => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      resolve(true);
    });
  });
}

async function waitGone(pids: number[], ms: number): Promise<boolean> {
  const deadline = Date.now() + ms;
  while (Date.now() < deadline) {
    if (pids.every(pid => !processAlive(pid))) return true;
    await delay(200);
  }
  return pids.every(pid => !processAlive(pid));
}

async function processTable(): Promise<ProcessRow[]> {
  let lastError: unknown = null;
  for (let attempt = 0; attempt < 2; attempt++) {
    try {
      const output = await execFileText('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', PROCESS_QUERY], 30_000);
      const parsed = JSON.parse(output.trim() || '[]') as unknown;
      const rows = Array.isArray(parsed) ? parsed : [parsed];
      return rows
        .map(raw => {
          const row = raw as Record<string, unknown>;
          return {
            pid: Number(row.ProcessId ?? 0),
            parentPid: Number(row.ParentProcessId ?? 0),
            name: String(row.Name ?? ''),
            privateBytes: Number(row.PrivatePageCount ?? 0),
            workingSetBytes: Number(row.WorkingSetSize ?? 0),
            cpu100ns: Number(row.UserModeTime ?? 0) + Number(row.KernelModeTime ?? 0),
          };
        })
        .filter(row => Number.isFinite(row.pid) && row.pid > 0);
    } catch (error) {
      lastError = error;
      await delay(300);
    }
  }
  throw lastError instanceof Error ? lastError : new Error('PowerShell process query failed');
}

function descendantPids(table: ProcessRow[], roots: number[]): Set<number> {
  const byPid = new Map(table.map(row => [row.pid, row]));
  const included = new Set<number>();
  for (const pid of roots) if (byPid.has(pid)) included.add(pid);
  let changed = true;
  while (changed) {
    changed = false;
    for (const row of table) {
      if (included.has(row.parentPid) && !included.has(row.pid)) {
        included.add(row.pid);
        changed = true;
      }
    }
  }
  return included;
}

function makeTreeState(rootPids: number[]): TreeState {
  return { rootPids, known: new Set(rootPids), cpu: new Map(), at: null, startedAt: performance.now() };
}

function deriveTree(
  table: ProcessRow[],
  state: TreeState,
  classify: (row: ProcessRow, rootPid: number) => boolean,
): TreeSample {
  const at = performance.now();
  const elapsedMs = state.at === null ? 0 : at - state.at;
  state.at = at;
  const byPid = new Map(table.map(row => [row.pid, row]));
  const included = new Set<number>();
  for (const pid of [...state.rootPids, ...state.known]) if (byPid.has(pid)) included.add(pid);
  let changed = true;
  while (changed) {
    changed = false;
    for (const row of table) {
      if (included.has(row.parentPid) && !included.has(row.pid)) {
        included.add(row.pid);
        changed = true;
      }
    }
  }
  for (const pid of included) state.known.add(pid);

  const rootPid = state.rootPids[0] ?? 0;
  let privateBytes = 0;
  let workingSetBytes = 0;
  let appPrivateBytes = 0;
  let cpuDelta = 0;
  const processes: TreeSample['processes'] = [];
  for (const pid of included) {
    const row = byPid.get(pid);
    if (!row) continue;
    privateBytes += row.privateBytes;
    workingSetBytes += row.workingSetBytes;
    const previous = state.cpu.get(pid);
    state.cpu.set(pid, row.cpu100ns);
    if (previous !== undefined) cpuDelta += Math.max(0, row.cpu100ns - previous);
    const role = classify(row, rootPid) ? 'app' : 'agent';
    if (role === 'app') appPrivateBytes += row.privateBytes;
    processes.push({ pid: row.pid, parentPid: row.parentPid, name: row.name, privateBytes: row.privateBytes, role });
  }
  const cpuPct = elapsedMs > 0
    ? Math.min(100, Math.max(0, cpuDelta / 1e7 / (elapsedMs / 1000) / os.availableParallelism() * 100))
    : null;
  return {
    atMs: at - state.startedAt,
    privateBytes,
    appPrivateBytes,
    agentPrivateBytes: privateBytes - appPrivateBytes,
    workingSetBytes,
    cpuPct,
    processCount: processes.length,
    processes,
  };
}

function isLegacyAppProcess(row: ProcessRow, rootPid: number, exeName: string): boolean {
  const name = row.name.toLowerCase();
  // Only the desktop's DIRECT node child is the Fleet server; node processes
  // started by that server (agents) stay in the agent bucket.
  return name === exeName.toLowerCase()
    || name === 'msedgewebview2.exe'
    || name === 'conhost.exe'
    || (name === 'node.exe' && row.parentPid === rootPid);
}

interface IdleSample {
  tMs: number;
  privateBytes: number;
  appPrivateBytes: number;
  agentPrivateBytes: number;
  workingSetBytes: number;
  cpuPct: number | null;
  processCount: number;
}

async function sampleIdle(
  rootPids: number[],
  seconds: number,
  classify: (row: ProcessRow, rootPid: number) => boolean,
): Promise<{ data: Record<string, unknown>; knownPids: Set<number> }> {
  const state = makeTreeState(rootPids);
  const deadline = performance.now() + Math.max(0, seconds) * 1000;
  const samples: IdleSample[] = [];
  let last: TreeSample | null = null;
  for (;;) {
    const table = await processTable();
    const sample = deriveTree(table, state, classify);
    last = sample;
    samples.push({
      tMs: round(sample.atMs, 0),
      privateBytes: sample.privateBytes,
      appPrivateBytes: sample.appPrivateBytes,
      agentPrivateBytes: sample.agentPrivateBytes,
      workingSetBytes: sample.workingSetBytes,
      cpuPct: sample.cpuPct === null ? null : round(sample.cpuPct, 3),
      processCount: sample.processCount,
    });
    const remaining = deadline - performance.now();
    if (remaining <= 0) break;
    await delay(Math.min(2000, remaining));
  }
  const cpuValues = samples.flatMap(sample => sample.cpuPct === null ? [] : [sample.cpuPct]);
  return {
    data: {
      secondsRequested: seconds,
      intervalsMs: samples.slice(1).map((sample, index) => round(sample.tMs - samples[index]!.tMs, 0)),
      samples,
      stats: {
        privateBytes: stats(samples.map(sample => sample.privateBytes), 0),
        appPrivateBytes: stats(samples.map(sample => sample.appPrivateBytes), 0),
        agentPrivateBytes: stats(samples.map(sample => sample.agentPrivateBytes), 0),
        workingSetBytes: stats(samples.map(sample => sample.workingSetBytes), 0),
        cpuPct: stats(cpuValues, 3),
        processCount: stats(samples.map(sample => sample.processCount), 2),
      },
      lastSampleProcesses: last?.processes ?? [],
    },
    knownPids: state.known,
  };
}

async function mainWindowHandle(pid: number): Promise<number> {
  try {
    const output = await execFileText(
      'powershell.exe',
      ['-NoProfile', '-NonInteractive', '-Command', `$p=Get-Process -Id ${pid} -ErrorAction SilentlyContinue; if ($p) { [int64]$p.MainWindowHandle } else { 0 }`],
      10_000,
    );
    return Number(output.trim()) || 0;
  } catch { return 0; }
}

/** Same graceful path as Process.CloseMainWindow(): asks the GUI to run its own shutdown. */
async function closeMainWindow(pid: number): Promise<boolean> {
  try {
    const output = await execFileText(
      'powershell.exe',
      ['-NoProfile', '-NonInteractive', '-Command', `$p=Get-Process -Id ${pid} -ErrorAction SilentlyContinue; if ($p) { [bool]$p.CloseMainWindow() } else { $false }`],
      10_000,
    );
    return output.trim().toLowerCase() === 'true';
  } catch { return false; }
}

async function gitHead(): Promise<string | null> {
  try { return (await execFileText('git', ['rev-parse', 'HEAD'], 10_000)).trim() || null; }
  catch { return null; }
}

function resolveExe(explicit: string | null, dirPrefix: RegExp, namePrefix: string, exeName: string): { exe: string; directory: string; version: string } | null {
  if (explicit) {
    const resolved = path.resolve(root, explicit);
    const directory = existsSync(resolved) && lstatSync(resolved).isDirectory() ? resolved : path.dirname(resolved);
    const exe = existsSync(resolved) && lstatSync(resolved).isDirectory() ? path.join(resolved, exeName) : resolved;
    const version = dirPrefix.exec(path.basename(directory))?.[1]
      ?? path.basename(directory).replace(namePrefix, '')
      ?? 'unknown';
    return { exe, directory, version };
  }
  const dist = path.join(root, 'dist');
  if (!existsSync(dist)) return null;
  const candidates = readdirSync(dist, { withFileTypes: true })
    .filter(entry => entry.isDirectory())
    .map(entry => entry.name)
    .map(name => ({ name, version: dirPrefix.exec(name)?.[1] }))
    .filter((entry): entry is { name: string; version: string } => entry.version !== undefined)
    .sort((a, b) => b.version.localeCompare(a.version, 'en', { numeric: true }));
  for (const candidate of candidates) {
    const directory = path.join(dist, candidate.name);
    const exe = path.join(directory, exeName);
    if (existsSync(exe)) return { exe, directory, version: candidate.version };
  }
  return null;
}

// ── Measurement 1: legacy desktop ────────────────────────────────────────────

interface ReadyInfo {
  baseUrl: string;
  token: string;
  startupMs: number;
  processCountAtReady: number;
  milestones: Record<string, number | null>;
}

async function waitForLegacyReady(child: ChildProcess, pid: number, profile: string, spawnWallMs: number): Promise<ReadyInfo> {
  const configPath = path.join(profile, 'fleet.config.json');
  const tokenPath = path.join(profile, 'token');
  const resourcesPath = path.join(profile, 'resources.json');
  const started = performance.now();
  let baseUrl: string | null = null;
  let token: string | null = null;
  let plansOk = false;
  let resourcesFresh = false;
  let processCountAtReady = 0;
  const milestones: Record<string, number | null> = {
    configMs: null, tokenMs: null, plansMs: null, resourcesMs: null, readyMs: null, webView2Ms: null, windowMs: null,
  };
  const fresh = (fileStat: Stats | null): boolean => fileStat !== null && fileStat.mtimeMs >= spawnWallMs - 5;

  loop: while (performance.now() - started < 180_000) {
    if (child.exitCode !== null) throw new Error(`AgentFleet.exe exited before readiness (code ${child.exitCode})`);
    const configStat = await statIfExists(configPath);
    if (fresh(configStat)) {
      try {
        const config = JSON.parse(await readFile(configPath, 'utf8')) as { port?: unknown };
        if (typeof config.port === 'number' && Number.isInteger(config.port) && config.port > 0 && config.port <= 65_535) {
          baseUrl = `http://127.0.0.1:${config.port}`;
          milestones.configMs ??= performance.now() - started;
        }
      } catch { /* the desktop is still writing the file */ }
    }
    if (token === null && fresh(await statIfExists(tokenPath))) {
      const value = await readTrimmedIfExists(tokenPath);
      if (value && value.length >= 32) {
        token = value;
        secrets.add(value);
        milestones.tokenMs ??= performance.now() - started;
      }
    }
    if (!resourcesFresh && fresh(await statIfExists(resourcesPath))) {
      resourcesFresh = true;
      milestones.resourcesMs = performance.now() - started;
    }
    if (!plansOk && baseUrl !== null && token !== null) {
      try {
        const response = await fetch(`${baseUrl}/api/plans`, {
          headers: { 'x-fleet-token': token }, signal: AbortSignal.timeout(1500),
        });
        const body = response.ok ? await response.json() : null;
        if (Array.isArray(body)) {
          plansOk = true;
          milestones.plansMs = performance.now() - started;
        }
      } catch { /* server/port/token not ready yet */ }
    }
    if (plansOk && resourcesFresh) {
      milestones.readyMs = performance.now() - started;
      break loop;
    }
    await delay(120);
  }
  if (baseUrl === null || token === null || !plansOk || !resourcesFresh) {
    throw new Error('AgentFleet.exe did not expose fleet.config.json + token + /api/plans + resources.json within 180s');
  }
  // Diagnostics only: capture WebView2 and native HWND when present without stalling 4 minutes.
  const uiDeadline = performance.now() + 15_000;
  while (performance.now() < uiDeadline && (milestones.webView2Ms === null || milestones.windowMs === null)) {
    const table = await processTable();
    const tree = descendantPids(table, [pid]);
    processCountAtReady = tree.size;
    if (milestones.webView2Ms === null
      && table.some(row => tree.has(row.pid) && row.name.toLowerCase() === 'msedgewebview2.exe')) {
      milestones.webView2Ms = performance.now() - started;
    }
    if (milestones.windowMs === null && (await mainWindowHandle(pid)) !== 0) {
      milestones.windowMs = performance.now() - started;
    }
    if (milestones.webView2Ms !== null && milestones.windowMs !== null) break;
    await delay(400);
  }
  return {
    baseUrl, token,
    startupMs: milestones.readyMs ?? performance.now() - started,
    processCountAtReady,
    milestones,
  };
}

async function shutdownLegacy(
  pid: number,
  baseUrl: string | null,
  token: string | null,
  child: ChildProcess,
  known: Set<number>,
): Promise<Record<string, unknown>> {
  let shutdownRequested = false;
  // Preferred: let the GUI run its own shutdown (which also stops the owned server).
  const closeRequested = await closeMainWindow(pid);
  let graceful = closeRequested ? await waitExit(child, 10_000) : false;
  if (!graceful && baseUrl !== null && token !== null) {
    try {
      const response = await fetch(`${baseUrl}/api/shutdown`, {
        method: 'POST',
        headers: { 'x-fleet-token': token, 'content-type': 'application/json' },
        body: '{}',
        signal: AbortSignal.timeout(3000),
      });
      shutdownRequested = response.ok;
      await response.arrayBuffer();
      graceful = await waitExit(child, 2000);
    } catch { /* the force kill below is the last resort */ }
  }
  let forced = false;
  if (!graceful) {
    forced = true;
    await taskkill(['/PID', String(pid), '/T', '/F']);
  }
  const candidates = [...new Set([...known, pid])];
  let gone = await waitGone(candidates, 10_000);
  if (!gone) {
    forced = true;
    let table: ProcessRow[] = [];
    try { table = await processTable(); } catch { /* kill the root as a last resort */ }
    const byPid = new Map(table.map(row => [row.pid, row]));
    for (const candidate of candidates) {
      if (!processAlive(candidate)) continue;
      const row = byPid.get(candidate);
      // Never kill a PID that was reused by an unrelated process.
      if (row && !/^(agentfleet|msedgewebview2|node|conhost)\.exe$/i.test(row.name)) continue;
      await taskkill(['/PID', String(candidate), '/T', '/F']);
    }
    gone = await waitGone(candidates, 5000);
  }
  return { closeMainWindowRequested: closeRequested, shutdownRequested, graceful, forced, processGone: gone };
}

async function runLegacyLaunch(o: {
  exe: string; profile: string; index: number; launches: number; idleSec: number;
}): Promise<{ summary: Record<string, unknown>; idle: Record<string, unknown> | null }> {
  const spawnWallMs = Date.now();
  const child = spawn(o.exe, ['--data-dir', o.profile], {
    cwd: path.dirname(o.exe), windowsHide: false, stdio: 'ignore',
  });
  const pid = child.pid;
  if (pid === undefined) throw new Error('AgentFleet.exe did not provide a PID');
  liveChildren.add(child);
  let baseUrl: string | null = null;
  let token: string | null = null;
  let known = new Set<number>([pid]);
  let idle: Record<string, unknown> | null = null;
  let startupMs: number | null = null;
  let processCountAtReady: number | null = null;
  let milestones: Record<string, number | null> | null = null;
  let readyError: unknown = null;
  try {
    const ready = await waitForLegacyReady(child, pid, o.profile, spawnWallMs);
    baseUrl = ready.baseUrl;
    token = ready.token;
    startupMs = ready.startupMs;
    milestones = ready.milestones;
    processCountAtReady = ready.processCountAtReady;
    if (o.index === o.launches) {
      const sampled = await sampleIdle([pid], Math.max(0, o.idleSec),
        (row, rootPid) => isLegacyAppProcess(row, rootPid, path.basename(o.exe)));
      idle = sampled.data;
      known = sampled.knownPids;
    }
  } catch (error) {
    readyError = error;
  }
  const shutdown = await shutdownLegacy(pid, baseUrl, token, child, known);
  liveChildren.delete(child);
  if (readyError !== null) throw readyError;
  return {
    summary: {
      index: o.index,
      kind: o.index === 1 ? 'cold' : 'warm',
      status: 'ready',
      startupMs: startupMs === null ? null : round(startupMs, 1),
      processCountAtReady,
      milestones,
      idleSampled: idle !== null,
      shutdown,
    },
    idle,
  };
}

async function measureLegacy(exe: string, version: string, launches: number, idleSec: number, resultDir: string): Promise<Measurement> {
  const profile = path.join(resultDir, 'legacy profile');
  await mkdir(profile, { recursive: true });
  const launchRecords: Array<Record<string, unknown>> = [];
  let idle: Record<string, unknown> | null = null;
  try {
    for (let index = 1; index <= launches; index++) {
      const result = await runLegacyLaunch({ exe, profile, index, launches, idleSec });
      launchRecords.push(result.summary);
      if (result.idle !== null) idle = result.idle;
    }
  } catch (error) {
    return {
      data: {
        status: 'failed', scope: 'full_app_node_core_webview2', exe, version,
        profile, launchesRequested: launches, launches: launchRecords, error: errorMessage(error),
      },
      summary: `legacy failed (${errorMessage(error)})`,
      failure: errorMessage(error),
    };
  }
  const cold = launchRecords.find(record => record.kind === 'cold');
  const warmStartups = launchRecords.filter(record => record.kind === 'warm').map(record => Number(record.startupMs));
  const idleStats = idle?.stats as Record<string, ReturnType<typeof stats>> | undefined;
  const appMedian = idleStats?.appPrivateBytes?.median ?? null;
  const cpuMedian = idleStats?.cpuPct?.median ?? null;
  const data: Record<string, unknown> = {
    status: 'measured',
    scope: 'full_app_node_core_webview2',
    exe,
    version,
    profile,
    launchesRequested: launches,
    launches: launchRecords,
    startup: {
      coldMs: cold?.startupMs ?? null,
      warmMs: stats(warmStartups, 1),
      allMs: stats(launchRecords.map(record => Number(record.startupMs)), 1),
    },
    idle: idle === null ? { status: 'not_sampled' } : {
      ...idle,
      sampledOn: launches === 1 ? 'cold_launch' : 'last_warm_launch',
      note: 'Whole owned process tree: root AgentFleet.exe + all descendants via ParentProcessId. appPrivateBytes = AgentFleet.exe + msedgewebview2.exe + conhost.exe + direct node.exe child; agentPrivateBytes = every other descendant.',
    },
    target: {
      appPrivateBytesMax: 200 * MiB,
      appPrivateBytesReached: appMedian !== null ? appMedian <= 200 * MiB : null,
      note: 'Plan section 7: idle APP RAM <= 200 MiB and >= 30% below the 2.7.38 baseline measured the same way.',
    },
  };
  const warm = stats(warmStartups, 1);
  const summary = cold?.startupMs !== null && cold?.startupMs !== undefined
    ? `legacy cold ${formatSeconds(Number(cold.startupMs))}, warm p95 ${warm.p95 === null ? 'n/a' : formatSeconds(warm.p95)}, idle ${appMedian === null ? 'n/a' : formatMiB(appMedian)} app / ${cpuMedian === null ? 'n/a' : `${cpuMedian}%`} CPU`
    : 'legacy measured';
  return { data, summary };
}

// ── Measurement 2: Slint preview ─────────────────────────────────────────────

async function runSlintCapture(exe: string, profile: string): Promise<Record<string, unknown>> {
  const started = performance.now();
  const child = spawn(exe, ['--demo', '--capture', '-', '--data-dir', profile], {
    windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'],
  });
  liveChildren.add(child);
  const chunks: Buffer[] = [];
  let stderr = '';
  child.stdout?.on('data', (chunk: Buffer) => chunks.push(Buffer.from(chunk)));
  child.stderr?.on('data', (chunk: Buffer) => { if (stderr.length < 4000) stderr += String(chunk); });
  let exited = await waitExit(child, 30_000);
  if (!exited) {
    await taskkill(['/PID', String(child.pid), '/T', '/F']);
    exited = await waitExit(child, 5000);
  }
  liveChildren.delete(child);
  const elapsed = performance.now() - started;
  const output = Buffer.concat(chunks);
  const verified = output.length > 24 && output.subarray(0, 8).equals(PNG_SIGNATURE);
  return {
    exited,
    exitCode: child.exitCode,
    startupAndRenderMs: round(elapsed, 1),
    pngBytes: output.length,
    pngHeaderVerified: verified,
    pngWidth: verified ? output.readUInt32BE(16) : null,
    pngHeight: verified ? output.readUInt32BE(20) : null,
    stderr: stderr ? stderr.slice(0, 300) : null,
  };
}

function benchConfig(port: number): FleetConfig {
  const agent = { bin: null, maxParallel: 1, extraArgs: [] };
  return {
    port,
    agents: { codex: { ...agent }, qodercli: { ...agent }, agy: { ...agent }, opencode: { ...agent }, dsh: { ...agent } },
    maxParallelTotal: 1,
    timeouts: { totalMin: 1, idleMin: 1, networkMin: 0 },
  };
}

async function measureSlint(exe: string, version: string, launches: number, idleSec: number, resultDir: string): Promise<Measurement> {
  const demoProfile = path.join(resultDir, 'slint demo profile');
  const connectedProfile = path.join(resultDir, 'slint profile');
  await mkdir(demoProfile, { recursive: true });
  await mkdir(connectedProfile, { recursive: true });
  const demoRuns: Array<Record<string, unknown>> = [];
  try {
    for (let index = 0; index < launches; index++) demoRuns.push(await runSlintCapture(exe, demoProfile));
  } catch (error) {
    return {
      data: { status: 'failed', scope: 'ui_preview_only_no_core', exe, version, demo: { runs: demoRuns }, error: errorMessage(error) },
      summary: `slint demo failed (${errorMessage(error)})`,
      failure: errorMessage(error),
    };
  }
  const verified = demoRuns.filter(run => run.pngHeaderVerified === true);
  if (verified.length === 0) {
    return {
      data: { status: 'failed', scope: 'ui_preview_only_no_core', exe, version, demo: { runs: demoRuns }, error: 'No run produced a verified PNG' },
      summary: 'slint demo failed (no verified PNG)',
      failure: 'No run produced a verified PNG',
    };
  }

  const previousDataDir = process.env.FLEET_DATA_DIR;
  const token = randomBytes(32).toString('hex');
  secrets.add(token);
  const configPath = path.join(connectedProfile, 'fleet.config.json');
  const tokenPath = path.join(connectedProfile, 'token');
  let store: Store | null = null;
  let service: TaskService | null = null;
  let app: ReturnType<typeof buildServer> | null = null;
  let child: ChildProcess | null = null;
  let connected: Record<string, unknown> = { status: 'not_measured' };
  try {
    process.env.FLEET_DATA_DIR = connectedProfile;
    store = new Store(path.join(connectedProfile, 'fleet.db'));
    const bus = new Bus();
    service = new TaskService({ store, bus, config: benchConfig(0) });
    app = buildServer({ service, store, bus, token });
    const address = await app.listen({ host: '127.0.0.1', port: 0 });
    const port = Number(new URL(address).port);
    await writeFile(configPath, JSON.stringify({ port }, null, 2) + '\n');
    await writeFile(tokenPath, token);

    const started = performance.now();
    child = spawn(exe, ['--data-dir', connectedProfile], { windowsHide: true, stdio: 'ignore' });
    const pid = child.pid;
    if (pid === undefined) throw new Error('AgentFleetSlint.exe did not provide a PID');
    liveChildren.add(child);
    let startupMs: number | null = null;
    const windowDeadline = performance.now() + 20_000;
    while (performance.now() < windowDeadline) {
      if (child.exitCode !== null) throw new Error(`AgentFleetSlint.exe exited before opening a window (code ${child.exitCode})`);
      if ((await mainWindowHandle(pid)) !== 0) {
        startupMs = performance.now() - started;
        break;
      }
      await delay(300);
    }
    if (startupMs === null) throw new Error('AgentFleetSlint.exe did not open a window within 20s');
    await delay(1000); // let the first snapshot poll settle

    const uiState = makeTreeState([pid]);
    const nodeState = makeTreeState([process.pid]);
    const seconds = Math.min(Math.max(0, idleSec), 10);
    const deadline = performance.now() + seconds * 1000;
    const samples: Array<Record<string, unknown>> = [];
    let lastUi: TreeSample | null = null;
    for (;;) {
      const table = await processTable();
      const ui = deriveTree(table, uiState, () => true);
      const node = deriveTree(table, nodeState, () => true);
      lastUi = ui;
      samples.push({
        tMs: round(ui.atMs, 0),
        slintUiPrivateBytes: ui.privateBytes,
        slintUiWorkingSetBytes: ui.workingSetBytes,
        slintUiCpuPct: ui.cpuPct === null ? null : round(ui.cpuPct, 3),
        slintUiProcessCount: ui.processCount,
        nodeServerPrivateBytes: node.privateBytes,
        nodeServerCpuPct: node.cpuPct === null ? null : round(node.cpuPct, 3),
      });
      const remaining = deadline - performance.now();
      if (remaining <= 0) break;
      await delay(Math.min(2000, remaining));
    }
    const uiCpu = samples.flatMap(sample => sample.slintUiCpuPct === null ? [] : [Number(sample.slintUiCpuPct)]);
    const nodeCpu = samples.flatMap(sample => sample.nodeServerCpuPct === null ? [] : [Number(sample.nodeServerCpuPct)]);
    connected = {
      status: 'measured',
      profile: connectedProfile,
      port,
      startupMs: round(startupMs, 1),
      idleSecondsRequested: idleSec,
      idleSecondsApplied: seconds,
      samples,
      slintUi: {
        privateBytes: stats(samples.map(sample => Number(sample.slintUiPrivateBytes)), 0),
        workingSetBytes: stats(samples.map(sample => Number(sample.slintUiWorkingSetBytes)), 0),
        cpuPct: stats(uiCpu, 3),
        processCount: stats(samples.map(sample => Number(sample.slintUiProcessCount)), 2),
        lastProcesses: lastUi?.processes ?? [],
      },
      nodeServer: {
        privateBytes: stats(samples.map(sample => Number(sample.nodeServerPrivateBytes)), 0),
        cpuPct: stats(nodeCpu, 3),
        note: 'The isolated Fleet server runs in-process (buildServer on port 0), so this is the benchmark runner process and includes its sampling overhead.',
      },
    };
  } catch (error) {
    connected = { status: 'failed', profile: connectedProfile, error: errorMessage(error) };
  } finally {
    if (child !== null) {
      const pid = child.pid;
      if (pid !== undefined) {
        const closed = await closeMainWindow(pid);
        const graceful = closed ? await waitExit(child, 10_000) : false;
        if (!graceful) await taskkill(['/PID', String(pid), '/T', '/F']);
        await waitGone([pid], 5000);
      }
      liveChildren.delete(child);
    }
    try { await service?.close(); } catch { /* best effort */ }
    try { await app?.close(); } catch { /* best effort */ }
    try { store?.close(); } catch { /* best effort */ }
    if (previousDataDir === undefined) delete process.env.FLEET_DATA_DIR;
    else process.env.FLEET_DATA_DIR = previousDataDir;
  }

  const demoStats = stats(demoRuns.map(run => Number(run.startupAndRenderMs)), 1);
  const connectedData = connected as { status?: string; slintUi?: { privateBytes?: { median: number | null } }; nodeServer?: { privateBytes?: { median: number | null } } };
  const uiMedian = connectedData.slintUi?.privateBytes?.median ?? null;
  const nodeMedian = connectedData.nodeServer?.privateBytes?.median ?? null;
  const data: Record<string, unknown> = {
    status: connectedData.status === 'measured' ? 'measured' : 'partial',
    scope: 'ui_preview_only_no_core',
    exe,
    version,
    note: 'Slint preview has no Rust core, PTY or agent runtime yet. Never compare it directly with the full legacy package.',
    demo: {
      status: verified.length > 0 ? 'verified' : 'failed',
      runs: demoRuns,
      startupAndRenderMs: demoStats,
      pngHeaderVerified: verified.length > 0,
      pngBytes: verified[0]?.pngBytes ?? null,
      pngWidth: verified[0]?.pngWidth ?? null,
      pngHeight: verified[0]?.pngHeight ?? null,
    },
    connected,
  };
  const summary = `slint preview ${uiMedian === null ? 'n/a' : formatMiB(uiMedian)} UI + ${nodeMedian === null ? 'n/a' : formatMiB(nodeMedian)} node (ui-only), demo p95 ${demoStats.p95 === null ? 'n/a' : formatSeconds(demoStats.p95)}`;
  const failure = connectedData.status === 'measured' ? undefined : 'Slint connected mode did not complete';
  return { data, summary, ...(failure === undefined ? {} : { failure }) };
}

// ── Measurement 3: heavy workload ────────────────────────────────────────────

async function writeEventLog(file: string, runId: string, targetBytes: number): Promise<{ bytes: number; lastSeq: number }> {
  await mkdir(path.dirname(file), { recursive: true });
  const stream = createWriteStream(file, { flags: 'w' });
  let written = 0;
  let seq = 1;
  try {
    while (written < targetBytes) {
      const lines: string[] = [];
      let chunkBytes = 0;
      while (chunkBytes < 512 * 1024) {
        const text = `benchmark event ${String(seq).padStart(8, '0')} ${'x'.repeat(900)}`;
        const line = `${JSON.stringify({ runId, seq, ts: 1_763_000_000_000 + seq, event: { kind: 'message', text } })}\n`;
        const lineBytes = Buffer.byteLength(line);
        if (written + chunkBytes + lineBytes > targetBytes) break;
        lines.push(line);
        chunkBytes += lineBytes;
        seq++;
      }
      if (lines.length === 0) break;
      const buffer = Buffer.from(lines.join(''));
      if (!stream.write(buffer)) await once(stream, 'drain');
      written += buffer.length;
    }
    stream.end();
    await finished(stream);
  } catch (error) {
    stream.destroy();
    throw error;
  }
  const size = (await stat(file)).size;
  return { bytes: size, lastSeq: seq - 1 };
}

async function measureHeavyWorkload(resultDir: string): Promise<Measurement> {
  const directory = path.join(resultDir, 'workload');
  const dbPath = path.join(directory, 'fleet.db');
  const previousDataDir = process.env.FLEET_DATA_DIR;
  await mkdir(directory, { recursive: true });
  const token = randomBytes(32).toString('hex');
  secrets.add(token);
  let store: Store | null = null;
  let app: ReturnType<typeof buildServer> | null = null;
  let service: TaskService | null = null;
  try {
    process.env.FLEET_DATA_DIR = directory;
    await writeFile(path.join(directory, 'fleet.config.json'), JSON.stringify({ port: 0 }, null, 2) + '\n');
    await writeFile(path.join(directory, 'token'), token);

    const seedStarted = performance.now();
    const seedStore = new Store(dbPath);
    store = seedStore;
    const plans = Array.from({ length: 20 }, (_, index) => seedStore.createPlan({
      name: `Benchmark plan ${index + 1}`,
      repoPath: path.join(directory, `repo-${index + 1}`),
      baseBranch: 'main',
    }));
    const tasks = Array.from({ length: 10_000 }, (_, index) => seedStore.createTask({
      planId: plans[index % plans.length]!.id,
      title: `Benchmark task ${index + 1}`,
      agent: 'codex',
      branch: `bench/task-${index + 1}`,
      worktreePath: path.join(directory, 'worktrees', `task-${index + 1}`),
      checkCmd: null,
    }));
    const runs = [] as ReturnType<Store['createRun']>[];
    for (let index = 0; index < tasks.length; index += 20) {
      runs.push(seedStore.createRun({
        taskId: tasks[index]!.id,
        agent: 'codex',
        brief: `Heavy workload fixture for ${tasks[index]!.title}`,
        note: null,
        commandPolicy: 'ask',
        allowedCommands: [],
      }));
    }

    const totalEventTarget = 50 * MiB;
    const tailEventTarget = 10 * MiB;
    const shareEventTarget = Math.floor((totalEventTarget - tailEventTarget) / 25);
    let eventFileBytes = 0;
    let tailRunFileBytes = 0;
    for (let index = 0; index < 26; index++) {
      const run = runs[index];
      if (!run) break;
      const target = index === 0 ? tailEventTarget : shareEventTarget;
      const written = await writeEventLog(path.join(directory, 'logs', `${run.id}.jsonl`), run.id, target);
      eventFileBytes += written.bytes;
      if (index === 0) tailRunFileBytes = written.bytes;
    }
    const seededAt = performance.now();
    store.close();
    store = null;
    const seeded = {
      plans: plans.length,
      tasks: tasks.length,
      runs: runs.length,
      eventFiles: Math.min(26, runs.length),
      eventFileBytes,
      tailRunFileBytes,
      seedMs: round(seededAt - seedStarted, 1),
    };

    const openStarted = performance.now();
    const timingStore = new Store(dbPath);
    const listed = timingStore.listTasks();
    const storeOpenAndListMs = performance.now() - openStarted;
    timingStore.close();

    store = new Store(dbPath);
    const bus = new Bus();
    const config = benchConfig(0);
    service = new TaskService({ store, bus, config });
    app = buildServer({ service, store, bus, token });
    const address = await app.listen({ host: '127.0.0.1', port: 0 });
    const baseUrl = address;
    const port = Number(new URL(baseUrl).port);
    config.port = port;
    await writeFile(path.join(directory, 'fleet.config.json'), JSON.stringify(config, null, 2) + '\n');

    const timeRequests = async (route: string, count: number): Promise<ReturnType<typeof stats>> => {
      const times: number[] = [];
      for (let index = 0; index < count; index++) {
        const started = performance.now();
        const response = await fetch(`${baseUrl}${route}`, {
          headers: { 'x-fleet-token': token }, signal: AbortSignal.timeout(30_000),
        });
        await response.arrayBuffer();
        if (!response.ok) throw new Error(`${route} returned HTTP ${response.status}`);
        times.push(performance.now() - started);
      }
      return stats(times, 2);
    };

    const tailRun = runs[0]!;
    const http = {
      tasks: await timeRequests('/api/tasks', 10),
      eventsTail: await timeRequests(`/api/runs/${tailRun.id}/events?tail=250`, 10),
      dashboard: await timeRequests('/api/dashboard', 5),
      note: 'Latency includes HTTP + JSON encode/decode on an in-process loopback server. /api/tasks returns 10,000 tasks; the tail route reads the last 250 events of a 10 MiB JSONL file.',
    };
    const data: Record<string, unknown> = {
      status: 'measured',
      scope: 'isolated_store_and_http_server',
      directory,
      seeded: { ...seeded, listedTasks: listed.length },
      storeOpenAndListMs: round(storeOpenAndListMs, 1),
      http,
    };
    return {
      data,
      summary: `workload ${seeded.tasks.toLocaleString('en-US')} tasks (${formatMiB(seeded.eventFileBytes)} events), list p50 ${http.tasks.median}ms p95 ${http.tasks.p95}ms, tail p95 ${http.eventsTail.p95}ms, dashboard p50 ${http.dashboard.median}ms`,
    };
  } catch (error) {
    return {
      data: { status: 'failed', scope: 'isolated_store_and_http_server', directory, error: errorMessage(error) },
      summary: `workload failed (${errorMessage(error)})`,
      failure: errorMessage(error),
    };
  } finally {
    try { await service?.close(); } catch { /* best effort */ }
    try { await app?.close(); } catch { /* best effort */ }
    try { store?.close(); } catch { /* best effort */ }
    if (previousDataDir === undefined) delete process.env.FLEET_DATA_DIR;
    else process.env.FLEET_DATA_DIR = previousDataDir;
  }
}

// ── Measurement 4: package inventory ─────────────────────────────────────────

async function directorySize(directory: string): Promise<number> {
  let bytes = 0;
  for (const entry of await readdir(directory, { withFileTypes: true })) {
    const file = path.join(directory, entry.name);
    const info = await lstat(file);
    if (info.isSymbolicLink()) throw new Error(`Artifact sizes must not follow links outside the package: ${file}`);
    bytes += entry.isDirectory() ? await directorySize(file) : info.size;
  }
  return bytes;
}

async function inventory(name: string, directory: string, exeName: string, targetBytes: number, targetNote: string): Promise<Record<string, unknown>> {
  if (!existsSync(directory)) return { name, status: 'missing', directory: path.relative(root, directory) };
  const unpackedBytes = await directorySize(directory);
  const exePath = path.join(directory, exeName);
  const exeBytes = existsSync(exePath) ? (await stat(exePath)).size : null;
  const zipPath = `${directory}-win-x64.zip`;
  const zipBytes = existsSync(zipPath) ? (await stat(zipPath)).size : null;
  return {
    name,
    status: 'measured',
    directory: path.relative(root, directory),
    unpackedBytes,
    unpackedMiB: round(unpackedBytes / MiB, 2),
    exeBytes,
    exeMiB: exeBytes === null ? null : round(exeBytes / MiB, 2),
    zipPath: zipBytes === null ? null : path.relative(root, zipPath),
    zipBytes,
    zipMiB: zipBytes === null ? null : round(zipBytes / MiB, 2),
    targetUnpackedBytes: targetBytes,
    targetUnpackedMiB: round(targetBytes / MiB, 2),
    targetNote,
    withinTarget: unpackedBytes <= targetBytes,
  };
}

// ── Main ─────────────────────────────────────────────────────────────────────

async function main(argv: string[]): Promise<number> {
  let options: Options;
  try { options = parseArgs(argv); }
  catch (error) {
    console.error(`Invalid arguments: ${errorMessage(error)}`);
    usage();
    return 2;
  }
  if (options.help) { usage(); return 0; }

  await mkdir(tmpRoot, { recursive: true });
  const resultDir = await mkdtemp(path.join(tmpRoot, 'renew benchmark '));
  const measuredAt = new Date().toISOString();

  const legacyBuild = resolveExe(options.legacyExe, /^AgentFleet-(\d+\.\d+\.\d+)$/, 'AgentFleet-', 'AgentFleet.exe');
  const slintBuild = resolveExe(options.slintExe, /^AgentFleetSlint-(\d+\.\d+\.\d+)$/, 'AgentFleetSlint-', 'AgentFleetSlint.exe');

  const packageVersion = JSON.parse(await readFile(path.join(root, 'package.json'), 'utf8')).version as string;
  let backgroundProcessCount: number | null = null;
  try {
    const table = await processTable();
    backgroundProcessCount = table.length - descendantPids(table, [process.pid]).size;
  } catch { /* diagnostics only */ }
  const machine = {
    platform: process.platform,
    arch: process.arch,
    os: `${os.type()} ${os.release()}`,
    version: os.version(),
    cpu: os.cpus()[0]?.model ?? null,
    logicalCpus: os.availableParallelism(),
    totalRamBytes: os.totalmem(),
    node: process.versions.node,
    backgroundProcessCount,
  };

  const failures: string[] = [];
  const warnings: string[] = [];

  let legacy: Measurement;
  if (options.skipLegacy) {
    legacy = { data: { status: 'skipped', reason: '--skip-legacy' }, summary: 'legacy skipped' };
  } else if (legacyBuild === null) {
    legacy = { data: { status: 'unavailable', error: 'No dist/AgentFleet-<version>/AgentFleet.exe found' }, summary: 'legacy unavailable' };
    warnings.push('No legacy desktop build found under dist/; pass --legacy-exe to measure one.');
  } else {
    console.log(`Legacy: ${path.relative(root, legacyBuild.exe)} (${legacyBuild.version}), ${options.launches} launches, ${options.idleSec}s idle`);
    legacy = await measureLegacy(legacyBuild.exe, legacyBuild.version, options.launches, options.idleSec, resultDir);
    if (legacy.failure) failures.push(`legacy: ${legacy.failure}`);
  }
  console.log(`  ${legacy.summary}`);

  let slint: Measurement;
  if (options.skipSlint) {
    slint = { data: { status: 'skipped', reason: '--skip-slint' }, summary: 'slint skipped' };
  } else if (slintBuild === null) {
    slint = { data: { status: 'unavailable', error: 'No dist/AgentFleetSlint-<version>/AgentFleetSlint.exe found' }, summary: 'slint unavailable' };
    warnings.push('No Slint preview build found under dist/; pass --slint-exe to measure one.');
  } else {
    console.log(`Slint: ${path.relative(root, slintBuild.exe)} (${slintBuild.version}), ${Math.min(options.launches, 10)} demo runs, ${Math.min(options.idleSec, 10)}s idle`);
    slint = await measureSlint(slintBuild.exe, slintBuild.version, Math.min(options.launches, 10), options.idleSec, resultDir);
    if (slint.failure) failures.push(`slint: ${slint.failure}`);
  }
  console.log(`  ${slint.summary}`);

  let workload: Measurement;
  if (options.skipWorkload) {
    workload = { data: { status: 'skipped', reason: '--skip-workload' }, summary: 'workload skipped' };
  } else {
    console.log('Heavy workload: seeding 10,000 tasks + 50 MiB JSONL events...');
    workload = await measureHeavyWorkload(resultDir);
    if (workload.failure) failures.push(`workload: ${workload.failure}`);
  }
  console.log(`  ${workload.summary}`);

  const artifacts = {
    legacyDesktop: await inventory(
      'legacy desktop',
      legacyBuild?.directory ?? path.join(root, 'dist', 'AgentFleet-2.7.40'),
      'AgentFleet.exe',
      115_000_000,
      'Legacy reference from plan section 7: <115 MB unpacked (decimal), for comparison only.',
    ),
    slintPreview: await inventory(
      'slint preview',
      slintBuild?.directory ?? path.join(root, 'dist', 'AgentFleetSlint-0.1.1'),
      'AgentFleetSlint.exe',
      80 * MiB,
      'Final native target: <=80 MiB unpacked. The preview is UI only and has not reached feature parity yet.',
    ),
  };
  const legacyInventory = artifacts.legacyDesktop as { unpackedMiB?: number };
  const slintInventory = artifacts.slintPreview as { unpackedMiB?: number };

  const report = {
    formatVersion: 1,
    measuredAt,
    gitHead: await gitHead(),
    packageVersion,
    machine,
    legacyDesktop: legacy.data,
    slintPreview: slint.data,
    heavyWorkload: workload.data,
    artifacts,
    warnings,
    notes: [
      'Every profile, database and event log lives under .tmp/renew benchmark <id>/. %LOCALAPPDATA%\\AgentFleetDesktop and %LOCALAPPDATA%\\agent-fleet are never read or modified.',
      'Runtime tokens are read only to authenticate loopback requests; they are never written to this report.',
      'Legacy RAM is the whole owned process tree via ParentProcessId. appPrivateBytes = AgentFleet.exe + msedgewebview2.exe + conhost.exe + direct node.exe child. agentPrivateBytes = all other descendants (agents).',
      'CPU percent is the share of the whole machine: sum of per-process CPU deltas / elapsed / logical CPUs * 100.',
      'Idle sampling always happens after a ready launch and before shutdown. With --launches > 1 it is sampled after the last (warm) launch; with --launches 1 it is cold.',
      'A fresh profile is not a cold OS file cache. Report machine/background load with every comparison.',
      'Slint preview scope is ui_preview_only_no_core: there is no Rust core, PTY or agent runtime, so its numbers are not equivalent to the full legacy app.',
      'The Slint connected-mode Fleet server runs in-process (buildServer on port 0), so its Private Bytes include this benchmark runner.',
      'Heavy workload p50/p95/max are wall-clock request latencies including JSON encode/decode; the tail route reads a 50 MiB/26-file JSONL dataset with a 10 MiB largest file.',
    ],
    artifactsDirectory: path.relative(root, resultDir),
  };

  const json = JSON.stringify(report, null, 2) + '\n';
  for (const secret of secrets) {
    if (json.includes(secret)) throw new Error('Refusing to write a benchmark report that contains a runtime token');
  }
  const output = path.join(resultDir, 'benchmark.json');
  await writeFile(output, json, 'utf8');
  if (options.writeDoc !== null) {
    if (path.isAbsolute(options.writeDoc)) throw new Error('--write-doc must be a repo-relative path');
    const target = path.resolve(root, options.writeDoc);
    if (target !== root && !target.startsWith(root + path.sep)) throw new Error('--write-doc must stay inside the repository');
    await mkdir(path.dirname(target), { recursive: true });
    await writeFile(target, json, 'utf8');
    console.log(`Doc: ${path.relative(root, target)}`);
  }

  const summaryParts = [
    legacy.summary,
    slint.summary,
    workload.summary,
    `artifacts legacy ${legacyInventory.unpackedMiB ?? '?'} MiB / slint ${slintInventory.unpackedMiB ?? '?'} MiB`,
  ];
  const status = failures.length === 0 ? 'OK' : 'INCOMPLETE';
  console.log(`RENEW BENCHMARK ${status}: ${summaryParts.join('; ')}; output ${path.relative(root, output)}`);
  for (const warning of warnings) console.warn(`Warning: ${warning}`);
  for (const failure of failures) console.error(`Failure: ${failure}`);
  return failures.length === 0 ? 0 : 1;
}

process.once('SIGINT', () => {
  void (async () => {
    for (const child of liveChildren) {
      if (child.pid !== undefined) await taskkill(['/PID', String(child.pid), '/T', '/F']);
    }
    process.exit(130);
  })();
});

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  const code = await main(process.argv.slice(2));
  process.exitCode = code;
}
