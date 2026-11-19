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
import { once, type EventEmitter } from 'node:events';
import { createWriteStream, existsSync, lstatSync, readdirSync, type Stats } from 'node:fs';
import { lstat, mkdir, mkdtemp, readFile, readdir, stat, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import os from 'node:os';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { finished } from 'node:stream/promises';
import { setTimeout as delay } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';
import { buildServer } from '../server/api.js';
import { Bus } from '../server/bus.js';
import type { FleetConfig } from '../server/config.js';
import { TaskService } from '../server/service.js';
import { Store } from '../server/store.js';

type WsClient = EventEmitter & { send(data: string): void; close(): void; terminate(): void };
const WebSocket = createRequire(import.meta.url)('ws') as new (
  url: string,
  options?: { headers?: Record<string, string> },
) => WsClient;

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
  sessions: number;
  cleanupSec: number;
  skipLegacy: boolean;
  skipSlint: boolean;
  skipWorkload: boolean;
  skipRustCore: boolean;
  skipSessions: boolean;
  rustCoreBench: boolean;
  writeDoc: string | null;
  legacyExe: string | null;
  slintExe: string | null;
  coreExe: string | null;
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
  --launches <n>          startup launches for legacy desktop and native Mode A (default 3; 10 for full run)
  --sessions <n>          terminal sessions to open/close in ConPTY leak check (default 30)
  --cleanup-sec <n>       seconds to wait after closing terminal sessions (default 30)
  --skip-legacy           skip the legacy AgentFleet.exe measurement
  --skip-slint            skip the Slint UI & Mode A connected measurement
  --skip-workload         skip the 10k-task / 50 MiB heavy workload measurement
  --skip-rust-core        skip Rust core measurements (Mode A core, Rust workload, 30 sessions)
  --skip-sessions         skip the 30-session ConPTY open/close leak measurement
  --rust-core-bench       explicitly enable Rust core §7 measurements (enabled by default when core exe exists)
  --legacy-exe <path>     explicit AgentFleet.exe (default: latest dist/AgentFleet-<version>)
  --slint-exe <path>      explicit AgentFleetSlint.exe (default: latest dist/AgentFleetSlint-<version> or target/)
  --core-exe <path>       explicit agent-fleet-core.exe (default: sibling of Slint exe or dist/ or target/)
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
    idleSec: 60,
    launches: 3,
    sessions: 30,
    cleanupSec: 30,
    skipLegacy: false,
    skipSlint: false,
    skipWorkload: false,
    skipRustCore: false,
    skipSessions: false,
    rustCoreBench: false,
    writeDoc: null,
    legacyExe: null,
    slintExe: null,
    coreExe: null,
    help: false,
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
      case '--sessions': options.sessions = positiveInt(value(), '--sessions'); break;
      case '--cleanup-sec': options.cleanupSec = positiveInt(value(), '--cleanup-sec', true); break;
      case '--skip-legacy': options.skipLegacy = true; break;
      case '--skip-slint': options.skipSlint = true; break;
      case '--skip-workload': options.skipWorkload = true; break;
      case '--skip-rust-core': options.skipRustCore = true; break;
      case '--skip-sessions': options.skipSessions = true; break;
      case '--rust-core-bench': options.rustCoreBench = true; break;
      case '--legacy-exe': options.legacyExe = value(); break;
      case '--slint-exe': options.slintExe = value(); break;
      case '--core-exe': options.coreExe = value(); break;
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

/** Asks the GUI to close its Slint window cleanly via UIA WindowPattern, falling back to CloseMainWindow(). */
async function closeMainWindow(pid: number): Promise<boolean> {
  const script = [
    'Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes',
    '$root = [System.Windows.Automation.AutomationElement]::RootElement',
    `$cond = New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::ProcessIdProperty, ${pid})`,
    '$win = $root.FindFirst([System.Windows.Automation.TreeScope]::Children, $cond)',
    'if ($win -ne $null) {',
    '  try {',
    '    $wp = $win.GetCurrentPattern([System.Windows.Automation.WindowPattern]::Pattern)',
    '    $wp.Close()',
    '    Write-Output "true"',
    '    exit 0',
    '  } catch {}',
    '}',
    `$p = Get-Process -Id ${pid} -ErrorAction SilentlyContinue`,
    'if ($p) { [bool]$p.CloseMainWindow() } else { $false }',
  ].join('; ');
  try {
    const output = await execFileText(
      'powershell.exe',
      ['-NoProfile', '-NonInteractive', '-Command', script],
      10_000,
    );
    return output.trim().toLowerCase().endsWith('true');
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

interface SlintBuildInfo {
  exe: string;
  distDirectory: string | null;
  version: string;
}

function resolveSlintExe(explicit: string | null): SlintBuildInfo | null {
  const distPattern = /^AgentFleetSlint-(\d+\.\d+\.\d+)$/;
  if (explicit) {
    const resolved = path.resolve(root, explicit);
    const isDir = existsSync(resolved) && lstatSync(resolved).isDirectory();
    const directory = isDir ? resolved : path.dirname(resolved);
    const exe = isDir ? path.join(resolved, 'AgentFleetSlint.exe') : resolved;
    const distMatch = distPattern.exec(path.basename(directory));
    return {
      exe,
      distDirectory: distMatch ? directory : null,
      version: distMatch?.[1] ?? 'local',
    };
  }
  const fromDist = resolveExe(null, distPattern, 'AgentFleetSlint-', 'AgentFleetSlint.exe');
  if (fromDist) {
    return { exe: fromDist.exe, distDirectory: fromDist.directory, version: fromDist.version };
  }
  const envOverride = process.env.FLEET_SLINT_BIN?.trim();
  const candidates = [
    ...(envOverride ? [path.resolve(root, envOverride)] : []),
    path.join(root, '.tmp/rust-target/release/agent-fleet-slint.exe'),
    path.join(root, '.tmp/rust-target/debug/agent-fleet-slint.exe'),
    path.join(root, 'native-slint/target/release/agent-fleet-slint.exe'),
    path.join(root, 'native-slint/target/debug/agent-fleet-slint.exe'),
  ];
  for (const candidate of candidates) {
    if (existsSync(candidate)) {
      return { exe: candidate, distDirectory: null, version: 'target' };
    }
  }
  return null;
}

function resolveCoreExe(explicit: string | null, slintExe: string | null): string | null {
  if (explicit) return path.resolve(root, explicit);
  const envOverride = process.env.FLEET_RUST_CORE_BIN?.trim();
  if (envOverride) return path.resolve(root, envOverride);
  const candidates: string[] = [];
  if (slintExe) {
    const dir = path.dirname(slintExe);
    candidates.push(path.join(dir, 'agent-fleet-core.exe'), path.join(dir, 'agent_fleet_core.exe'));
  }
  const distSlint = resolveExe(null, /^AgentFleetSlint-(\d+\.\d+\.\d+)$/, 'AgentFleetSlint-', 'agent-fleet-core.exe');
  if (distSlint) candidates.push(distSlint.exe);
  candidates.push(
    path.join(root, '.tmp/rust-target/release/agent-fleet-core.exe'),
    path.join(root, '.tmp/rust-target/debug/agent-fleet-core.exe'),
    path.join(root, 'native-slint/target/release/agent-fleet-core.exe'),
    path.join(root, 'native-slint/target/debug/agent-fleet-core.exe'),
  );
  return candidates.find(candidate => existsSync(candidate)) ?? null;
}

function cleanChildEnv(overrides: Record<string, string | undefined> = {}): NodeJS.ProcessEnv {
  const env: NodeJS.ProcessEnv = { ...process.env };
  delete env.FLEET_DATA_DIR;
  delete env.FLEET_SERVER_URL;
  delete env.FLEET_SERVER_INSTANCE;
  delete env.FLEET_SERVER_PORT;
  delete env.FLEET_TOKEN_FILE;
  for (const [k, v] of Object.entries(overrides)) {
    if (v === undefined) delete env[k];
    else env[k] = v;
  }
  return env;
}

function isNativeAppProcess(row: ProcessRow, rootPids: Set<number>): boolean {
  const name = row.name.toLowerCase();
  return rootPids.has(row.pid)
    || name === 'agentfleetslint.exe'
    || name === 'agent-fleet-slint.exe'
    || name === 'agent-fleet-core.exe'
    || name === 'agent_fleet_core.exe'
    || name === 'conhost.exe';
}

interface RustCoreProcess {
  baseUrl: string;
  pid: number;
  instanceId: string;
  token: string;
  startupMs: number;
  stop: () => Promise<number>;
}

async function startRustCoreProcess(coreExe: string, dataDir: string, fakeAgentScript?: string): Promise<RustCoreProcess> {
  const args = ['--data-dir', dataDir, '--port', '0', ...(fakeAgentScript ? ['--fake-agent-script', fakeAgentScript] : []), '--print-ready'];
  const started = performance.now();
  const child = spawn(coreExe, args, {
    cwd: path.dirname(coreExe),
    env: cleanChildEnv({ FLEET_DATA_DIR: dataDir, FLEET_NODE_BIN: process.execPath }),
    stdio: ['ignore', 'pipe', 'pipe'],
    windowsHide: true,
  });
  const pid = child.pid;
  if (pid === undefined) throw new Error('agent-fleet-core.exe did not provide a PID');
  liveChildren.add(child);

  let stdout = '';
  let stderr = '';
  let exitCode: number | null = null;
  const exited = new Promise<number>(resolve => {
    child.once('exit', (code, signal) => {
      exitCode = code ?? (signal ? 1 : 0);
      liveChildren.delete(child);
      resolve(exitCode);
    });
  });

  const baseUrl = await new Promise<string>((resolve, reject) => {
    let url: string | null = null;
    let readySeen = false;
    const timer = setTimeout(() => {
      void taskkill(['/PID', String(pid), '/T', '/F']);
      reject(new Error(`agent-fleet-core.exe startup timed out.\nstdout:\n${stdout}\nstderr:\n${stderr}`));
    }, 20_000);
    const check = () => {
      const match = /Agent fleet server on (http:\/\/127\.0\.0\.1:\d+)/.exec(stdout);
      if (match) url = match[1]!;
      if (/\bREADY\r?\n/.test(stdout)) readySeen = true;
      if (url && readySeen) {
        clearTimeout(timer);
        resolve(url);
      }
    };
    child.stdout?.setEncoding('utf8');
    child.stderr?.setEncoding('utf8');
    child.stdout?.on('data', chunk => { stdout += chunk; check(); });
    child.stderr?.on('data', chunk => { if (stderr.length < 8000) stderr += chunk; });
    child.once('error', err => { clearTimeout(timer); reject(err); });
    void exited.then(code => {
      if (!url || !readySeen) {
        clearTimeout(timer);
        reject(new Error(`agent-fleet-core.exe exited (${code}) before READY.\nstdout:\n${stdout}\nstderr:\n${stderr}`));
      }
    });
  });
  const startupMs = round(performance.now() - started, 1);

  const token = (await readFile(path.join(dataDir, 'token'), 'utf8')).trim();
  if (token.length === 0) throw new Error('agent-fleet-core.exe created empty token');
  secrets.add(token);
  const serverInfo = JSON.parse(await readFile(path.join(dataDir, 'server.json'), 'utf8')) as { instanceId?: string };
  const instanceId = serverInfo.instanceId ?? '';

  const stop = async (): Promise<number> => {
    if (exitCode !== null) return exitCode;
    try {
      await fetch(`${baseUrl}/api/shutdown`, {
        method: 'POST',
        headers: { 'x-fleet-token': token },
        signal: AbortSignal.timeout(4000),
      });
    } catch { /* socket may close during shutdown */ }
    const code = await Promise.race([
      exited,
      delay(8000).then(async () => {
        await taskkill(['/PID', String(pid), '/T', '/F']);
        return -1;
      }),
    ]);
    await waitGone([pid], 5000);
    return code;
  };

  return { baseUrl, pid, instanceId, token, startupMs, stop };
}

function linearSlope(points: Array<{ x: number; y: number }>): number | null {
  if (points.length < 2) return null;
  const n = points.length;
  const sumX = points.reduce((acc, p) => acc + p.x, 0);
  const sumY = points.reduce((acc, p) => acc + p.y, 0);
  const meanX = sumX / n;
  const meanY = sumY / n;
  let num = 0;
  let den = 0;
  for (const p of points) {
    const dx = p.x - meanX;
    num += dx * (p.y - meanY);
    den += dx * dx;
  }
  if (den <= 0) return 0;
  return num / den;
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

// ── Measurement 2: Slint UI + Rust Core Mode A connected ───────────────────────

async function runSlintCapture(exe: string, profile: string): Promise<Record<string, unknown>> {
  const started = performance.now();
  const child = spawn(exe, ['--demo', '--capture', '-', '--data-dir', profile], {
    env: cleanChildEnv({ FLEET_DATA_DIR: profile }),
    windowsHide: true,
    stdio: ['ignore', 'pipe', 'pipe'],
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

interface NativeReadyInfo {
  baseUrl: string;
  token: string;
  corePid: number | null;
  instanceId: string;
  windowMs: number;
  coreReadyMs: number;
  startupMs: number;
  milestones: Record<string, number | null>;
}

async function waitForNativeModeAReady(
  uiChild: ChildProcess,
  uiPid: number,
  profile: string,
  spawnWallMs: number,
  previousInstanceId: string | null,
): Promise<NativeReadyInfo> {
  const serverInfoPath = path.join(profile, 'server.json');
  const tokenPath = path.join(profile, 'token');
  const started = performance.now();
  let windowMs: number | null = null;
  let coreReadyMs: number | null = null;
  let baseUrl: string | null = null;
  let token: string | null = null;
  let corePid: number | null = null;
  let instanceId = '';
  let plansOk = false;
  let dashboardOk = false;
  const milestones: Record<string, number | null> = {
    windowMs: null,
    serverInfoMs: null,
    tokenMs: null,
    healthMs: null,
    plansMs: null,
    dashboardMs: null,
    coreReadyMs: null,
  };

  while (performance.now() - started < 60_000) {
    if (uiChild.exitCode !== null) {
      throw new Error(`AgentFleetSlint.exe exited before Mode A readiness (code ${uiChild.exitCode})`);
    }
    if (windowMs === null && (await mainWindowHandle(uiPid)) !== 0) {
      windowMs = performance.now() - started;
      milestones.windowMs = round(windowMs, 1);
    }

    const infoStat = await statIfExists(serverInfoPath);
    if (infoStat !== null && infoStat.mtimeMs >= spawnWallMs - 5) {
      try {
        const info = JSON.parse(await readFile(serverInfoPath, 'utf8')) as {
          url?: unknown;
          port?: unknown;
          pid?: unknown;
          instanceId?: unknown;
        };
        const url = typeof info.url === 'string' && info.url.startsWith('http://127.0.0.1:')
          ? info.url
          : (typeof info.port === 'number' && Number.isInteger(info.port) ? `http://127.0.0.1:${info.port}` : null);
        const id = typeof info.instanceId === 'string' ? info.instanceId : '';
        if (url && (!previousInstanceId || id !== previousInstanceId)) {
          baseUrl = url;
          corePid = typeof info.pid === 'number' && Number.isInteger(info.pid) ? info.pid : corePid;
          instanceId = id;
          milestones.serverInfoMs ??= round(performance.now() - started, 1);
        }
      } catch { /* server.json still being written */ }
    }

    if (token === null) {
      const value = await readTrimmedIfExists(tokenPath);
      if (value && value.length >= 16) {
        token = value;
        secrets.add(value);
        milestones.tokenMs ??= round(performance.now() - started, 1);
      }
    }

    if (baseUrl !== null && token !== null && (!plansOk || !dashboardOk)) {
      try {
        const healthRes = await fetch(`${baseUrl}/api/health`, { signal: AbortSignal.timeout(1500) });
        if (healthRes.ok) {
          const health = await healthRes.json() as { instanceId?: string };
          if (!previousInstanceId || health.instanceId !== previousInstanceId) {
            instanceId = health.instanceId ?? instanceId;
            milestones.healthMs ??= round(performance.now() - started, 1);
          } else {
            // Stale server instance still shutting down; skip until fresh core binds.
            baseUrl = null;
          }
        }
      } catch { /* core HTTP not listening yet */ }

      if (baseUrl !== null) {
        if (!plansOk) {
          try {
            const res = await fetch(`${baseUrl}/api/plans`, {
              headers: { 'x-fleet-token': token },
              signal: AbortSignal.timeout(1500),
            });
            if (res.ok && Array.isArray(await res.json())) {
              plansOk = true;
              milestones.plansMs = round(performance.now() - started, 1);
            }
          } catch { /* not ready */ }
        }
        if (!dashboardOk) {
          try {
            const res = await fetch(`${baseUrl}/api/dashboard`, {
              headers: { 'x-fleet-token': token },
              signal: AbortSignal.timeout(1500),
            });
            if (res.ok) {
              await res.arrayBuffer();
              dashboardOk = true;
              milestones.dashboardMs = round(performance.now() - started, 1);
            }
          } catch { /* not ready */ }
        }
      }
    }

    if (plansOk && dashboardOk && coreReadyMs === null) {
      coreReadyMs = performance.now() - started;
      milestones.coreReadyMs = round(coreReadyMs, 1);
    }
    if (windowMs !== null && coreReadyMs !== null) {
      return {
        baseUrl: baseUrl!,
        token: token!,
        corePid,
        instanceId,
        windowMs: round(windowMs, 1),
        coreReadyMs: round(coreReadyMs, 1),
        startupMs: round(Math.max(windowMs, coreReadyMs), 1),
        milestones,
      };
    }
    await delay(100);
  }
  throw new Error(`Native Mode A did not reach window + core readiness within 60s (windowMs=${windowMs}, coreReadyMs=${coreReadyMs})`);
}

async function shutdownNativeModeA(
  uiChild: ChildProcess,
  uiPid: number,
  corePid: number | null,
  baseUrl: string | null,
  token: string | null,
  knownPids: Set<number>,
): Promise<Record<string, unknown>> {
  const closeRequested = await closeMainWindow(uiPid);
  const uiGraceful = closeRequested ? await waitExit(uiChild, 10_000) : false;
  let coreGracefulViaUi = corePid === null ? uiGraceful : await waitGone([corePid], 6000);
  let fallbackShutdownRequested = false;

  if (!coreGracefulViaUi && baseUrl !== null && token !== null) {
    try {
      const response = await fetch(`${baseUrl}/api/shutdown`, {
        method: 'POST',
        headers: { 'x-fleet-token': token, 'content-type': 'application/json' },
        body: '{}',
        signal: AbortSignal.timeout(4000),
      });
      fallbackShutdownRequested = response.ok;
      await response.arrayBuffer();
      if (corePid !== null) {
        coreGracefulViaUi = await waitGone([corePid], 6000);
      }
    } catch { /* fallback kill below */ }
  }

  let forced = false;
  if (!uiGraceful && processAlive(uiPid)) {
    forced = true;
    await taskkill(['/PID', String(uiPid), '/T', '/F']);
  }
  const candidates = [...new Set([...knownPids, uiPid, ...(corePid ? [corePid] : [])])];
  let gone = await waitGone(candidates, 6000);
  if (!gone) {
    let table: ProcessRow[] = [];
    try { table = await processTable(); } catch { /* best effort */ }
    const byPid = new Map(table.map(row => [row.pid, row]));
    for (const candidate of candidates) {
      if (!processAlive(candidate)) continue;
      const row = byPid.get(candidate);
      if (row && !/^(agentfleetslint|agent-fleet-slint|agent-fleet-core|agent_fleet_core|conhost)\.exe$/i.test(row.name)) continue;
      forced = true;
      await taskkill(['/PID', String(candidate), '/T', '/F']);
    }
    gone = await waitGone(candidates, 5000);
  }
  return {
    closeMainWindowRequested: closeRequested,
    uiGraceful,
    coreExitedWithUi: coreGracefulViaUi && !fallbackShutdownRequested,
    fallbackShutdownRequested,
    forced,
    processGone: gone,
  };
}

async function runNativeModeALaunch(o: {
  slintExe: string;
  coreExe: string;
  profile: string;
  index: number;
  launches: number;
  idleSec: number;
  previousInstanceId: string | null;
}): Promise<{ summary: Record<string, unknown>; idle: Record<string, unknown> | null; instanceId: string }> {
  const spawnWallMs = Date.now();
  const child = spawn(o.slintExe, ['--data-dir', o.profile], {
    cwd: path.dirname(o.slintExe),
    env: cleanChildEnv({
      FLEET_RUST_CORE_BIN: o.coreExe,
      FLEET_SERVER_PORT: '0',
    }),
    windowsHide: true,
    stdio: 'ignore',
  });
  const uiPid = child.pid;
  if (uiPid === undefined) throw new Error('AgentFleetSlint.exe did not provide a PID');
  liveChildren.add(child);

  let baseUrl: string | null = null;
  let token: string | null = null;
  let corePid: number | null = null;
  let instanceId = '';
  let ready: NativeReadyInfo | null = null;
  let idle: Record<string, unknown> | null = null;
  let known = new Set<number>([uiPid]);
  let readyError: unknown = null;

  try {
    ready = await waitForNativeModeAReady(child, uiPid, o.profile, spawnWallMs, o.previousInstanceId);
    baseUrl = ready.baseUrl;
    token = ready.token;
    corePid = ready.corePid;
    instanceId = ready.instanceId;
    if (corePid !== null) known.add(corePid);

    if (o.index === o.launches) {
      await delay(1000); // let initial snapshot / observability settle before idle sampling
      const rootPids = [uiPid, ...(corePid !== null && corePid !== uiPid ? [corePid] : [])];
      const rootSet = new Set(rootPids);
      const state = makeTreeState(rootPids);
      const seconds = Math.max(0, o.idleSec);
      const deadline = performance.now() + seconds * 1000;
      const samples: Array<Record<string, unknown>> = [];
      let last: TreeSample | null = null;
      for (;;) {
        const table = await processTable();
        const sample = deriveTree(table, state, row => isNativeAppProcess(row, rootSet));
        last = sample;
        let slintUiPrivateBytes = 0;
        let rustCorePrivateBytes = 0;
        for (const p of sample.processes) {
          const lower = p.name.toLowerCase();
          if (p.pid === uiPid || lower === 'agentfleetslint.exe' || lower === 'agent-fleet-slint.exe') {
            slintUiPrivateBytes += p.privateBytes;
          } else if (p.pid === corePid || lower === 'agent-fleet-core.exe' || lower === 'agent_fleet_core.exe') {
            rustCorePrivateBytes += p.privateBytes;
          }
        }
        samples.push({
          tMs: round(sample.atMs, 0),
          privateBytes: sample.privateBytes,
          appPrivateBytes: sample.appPrivateBytes,
          agentPrivateBytes: sample.agentPrivateBytes,
          slintUiPrivateBytes,
          rustCorePrivateBytes,
          workingSetBytes: sample.workingSetBytes,
          cpuPct: sample.cpuPct === null ? null : round(sample.cpuPct, 3),
          processCount: sample.processCount,
        });
        const remaining = deadline - performance.now();
        if (remaining <= 0) break;
        await delay(Math.min(2000, remaining));
      }
      const cpuValues = samples.flatMap(s => s.cpuPct === null ? [] : [Number(s.cpuPct)]);
      idle = {
        secondsRequested: seconds,
        sampledOn: o.launches === 1 ? 'cold_launch' : 'last_warm_launch',
        intervalsMs: samples.slice(1).map((s, idx) => round(Number(s.tMs) - Number(samples[idx]!.tMs), 0)),
        samples,
        stats: {
          privateBytes: stats(samples.map(s => Number(s.privateBytes)), 0),
          appPrivateBytes: stats(samples.map(s => Number(s.appPrivateBytes)), 0),
          agentPrivateBytes: stats(samples.map(s => Number(s.agentPrivateBytes)), 0),
          slintUiPrivateBytes: stats(samples.map(s => Number(s.slintUiPrivateBytes)), 0),
          rustCorePrivateBytes: stats(samples.map(s => Number(s.rustCorePrivateBytes)), 0),
          workingSetBytes: stats(samples.map(s => Number(s.workingSetBytes)), 0),
          cpuPct: stats(cpuValues, 3),
          processCount: stats(samples.map(s => Number(s.processCount)), 2),
        },
        lastSampleProcesses: last?.processes ?? [],
        note: 'Whole Mode A owned tree: AgentFleetSlint.exe + spawned agent-fleet-core.exe + owned helpers.',
      };
      known = state.known;
    }
  } catch (error) {
    readyError = error;
  }

  const shutdown = await shutdownNativeModeA(child, uiPid, corePid, baseUrl, token, known);
  liveChildren.delete(child);
  await delay(150);
  if (readyError !== null) throw readyError;

  return {
    summary: {
      index: o.index,
      kind: o.index === 1 ? 'cold' : 'warm',
      status: 'ready',
      startupMs: ready!.startupMs,
      windowMs: ready!.windowMs,
      coreReadyMs: ready!.coreReadyMs,
      milestones: ready!.milestones,
      idleSampled: idle !== null,
      shutdown,
    },
    idle,
    instanceId,
  };
}

async function measureSlint(
  exe: string,
  version: string,
  coreExe: string | null,
  skipRustCore: boolean,
  launches: number,
  idleSec: number,
  resultDir: string,
): Promise<Measurement> {
  const demoProfile = path.join(resultDir, 'slint demo profile');
  const connectedProfile = path.join(resultDir, 'native mode-a profile');
  await mkdir(demoProfile, { recursive: true });
  await mkdir(connectedProfile, { recursive: true });

  const demoCount = skipRustCore ? launches : Math.min(launches, 3);
  const demoRuns: Array<Record<string, unknown>> = [];
  try {
    for (let index = 0; index < demoCount; index++) {
      demoRuns.push(await runSlintCapture(exe, demoProfile));
    }
  } catch (error) {
    return {
      data: { status: 'failed', scope: 'native_slint_plus_rust_core_mode_a', exe, version, demo: { runs: demoRuns }, error: errorMessage(error) },
      summary: `slint demo failed (${errorMessage(error)})`,
      failure: errorMessage(error),
    };
  }
  const verified = demoRuns.filter(run => run.pngHeaderVerified === true);
  if (verified.length === 0) {
    return {
      data: { status: 'failed', scope: 'native_slint_plus_rust_core_mode_a', exe, version, demo: { runs: demoRuns }, error: 'No run produced a verified PNG' },
      summary: 'slint demo failed (no verified PNG)',
      failure: 'No run produced a verified PNG',
    };
  }
  const demoStats = stats(demoRuns.map(run => Number(run.startupAndRenderMs)), 1);

  let modeARecord: Record<string, unknown>;
  let modeAFailure: string | undefined;
  if (skipRustCore) {
    modeARecord = { status: 'skipped', reason: '--skip-rust-core' };
  } else if (coreExe === null) {
    modeARecord = { status: 'unavailable', error: 'agent-fleet-core.exe not found' };
    modeAFailure = 'agent-fleet-core.exe not found for Mode A connected measurement';
  } else {
    const launchRecords: Array<Record<string, unknown>> = [];
    let idle: Record<string, unknown> | null = null;
    let previousInstanceId: string | null = null;
    try {
      for (let index = 1; index <= launches; index++) {
        const res = await runNativeModeALaunch({
          slintExe: exe,
          coreExe,
          profile: connectedProfile,
          index,
          launches,
          idleSec,
          previousInstanceId,
        });
        launchRecords.push(res.summary);
        if (res.idle !== null) idle = res.idle;
        if (res.instanceId) previousInstanceId = res.instanceId;
      }
      const cold = launchRecords.find(r => r.kind === 'cold');
      const warmList = launchRecords.filter(r => r.kind === 'warm').map(r => Number(r.startupMs));
      const allList = launchRecords.map(r => Number(r.startupMs));
      const windowList = launchRecords.map(r => Number(r.windowMs));
      const coreList = launchRecords.map(r => Number(r.coreReadyMs));
      modeARecord = {
        status: 'measured',
        scope: 'native_slint_plus_rust_core_mode_a',
        slintExe: exe,
        coreExe,
        profile: connectedProfile,
        launchesRequested: launches,
        launches: launchRecords,
        startup: {
          coldMs: cold?.startupMs ?? null,
          coldWindowMs: cold?.windowMs ?? null,
          coldCoreReadyMs: cold?.coreReadyMs ?? null,
          warmMs: stats(warmList, 1),
          allMs: stats(allList, 1),
          windowAllMs: stats(windowList, 1),
          coreReadyAllMs: stats(coreList, 1),
        },
        idle: idle ?? { status: 'not_sampled' },
      };
    } catch (error) {
      modeAFailure = errorMessage(error);
      modeARecord = {
        status: 'failed',
        scope: 'native_slint_plus_rust_core_mode_a',
        slintExe: exe,
        coreExe,
        profile: connectedProfile,
        launchesRequested: launches,
        launches: launchRecords,
        error: modeAFailure,
      };
    }
  }

  const modeAStats = (modeARecord.idle as { stats?: Record<string, ReturnType<typeof stats>> } | undefined)?.stats;
  const appMedian = modeAStats?.appPrivateBytes?.median ?? null;
  const uiMedian = modeAStats?.slintUiPrivateBytes?.median ?? null;
  const coreMedian = modeAStats?.rustCorePrivateBytes?.median ?? null;
  const cpuMean = modeAStats?.cpuPct?.mean ?? null;
  const startup = modeARecord.startup as { coldMs?: number | null; warmMs?: ReturnType<typeof stats> } | undefined;

  const data: Record<string, unknown> = {
    status: modeARecord.status === 'measured' ? 'measured' : (modeARecord.status === 'skipped' ? 'partial' : 'failed'),
    scope: 'native_slint_plus_rust_core_mode_a',
    exe,
    coreExe,
    version,
    demo: {
      status: 'verified',
      runs: demoRuns,
      startupAndRenderMs: demoStats,
      pngHeaderVerified: true,
      pngBytes: verified[0]?.pngBytes ?? null,
      pngWidth: verified[0]?.pngWidth ?? null,
      pngHeight: verified[0]?.pngHeight ?? null,
    },
    connected: modeARecord,
  };

  const summary = modeARecord.status === 'measured'
    ? `native Mode A cold ${startup?.coldMs === null || startup?.coldMs === undefined ? 'n/a' : formatSeconds(startup.coldMs)}, warm p95 ${startup?.warmMs?.p95 === null || startup?.warmMs?.p95 === undefined ? 'n/a' : formatSeconds(startup.warmMs.p95)}, idle ${appMedian === null ? 'n/a' : formatMiB(appMedian)} (${uiMedian === null ? '?' : formatMiB(uiMedian)} UI + ${coreMedian === null ? '?' : formatMiB(coreMedian)} core) / ${cpuMean === null ? 'n/a' : `${cpuMean}%`} CPU`
    : `slint demo p95 ${demoStats.p95 === null ? 'n/a' : formatSeconds(demoStats.p95)} (Mode A ${String(modeARecord.status)})`;

  return { data, summary, ...(modeAFailure ? { failure: modeAFailure } : {}) };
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

async function measureHeavyWorkload(
  resultDir: string,
  coreExe: string | null,
  skipRustCore: boolean,
): Promise<Measurement> {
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
    let tailRunLastSeq = 0;
    for (let index = 0; index < 26; index++) {
      const run = runs[index];
      if (!run) break;
      const target = index === 0 ? tailEventTarget : shareEventTarget;
      const written = await writeEventLog(path.join(directory, 'logs', `${run.id}.jsonl`), run.id, target);
      eventFileBytes += written.bytes;
      if (index === 0) {
        tailRunFileBytes = written.bytes;
        tailRunLastSeq = written.lastSeq;
      }
    }
    const seededAt = performance.now();
    store.close();
    store = null;

    // Flush WAL cleanly before opening the same SQLite DB in Rust core.
    const checkpointDb = new DatabaseSync(dbPath);
    try {
      checkpointDb.exec('PRAGMA wal_checkpoint(TRUNCATE)');
    } finally {
      checkpointDb.close();
    }

    const seeded = {
      plans: plans.length,
      tasks: tasks.length,
      runs: runs.length,
      eventFiles: Math.min(26, runs.length),
      eventFileBytes,
      tailRunFileBytes,
      tailRunLastSeq,
      seedMs: round(seededAt - seedStarted, 1),
    };

    const openStarted = performance.now();
    const timingStore = new Store(dbPath);
    const listed = timingStore.listTasks();
    const storeOpenAndListMs = performance.now() - openStarted;
    timingStore.close();

    const tailRun = runs[0]!;
    const timeHttp = async (baseUrl: string, authToken: string, route: string, count: number) => {
      const times: number[] = [];
      let lastLength: number | null = null;
      for (let index = 0; index < count; index++) {
        const started = performance.now();
        const response = await fetch(`${baseUrl}${route}`, {
          headers: { 'x-fleet-token': authToken },
          signal: AbortSignal.timeout(30_000),
        });
        const buf = await response.arrayBuffer();
        if (!response.ok) throw new Error(`${route} returned HTTP ${response.status}`);
        times.push(performance.now() - started);
        if (index === count - 1) {
          try {
            const parsed = JSON.parse(Buffer.from(buf).toString('utf8')) as unknown;
            if (Array.isArray(parsed)) lastLength = parsed.length;
          } catch { /* non-array JSON */ }
        }
      }
      return { ...stats(times, 2), lastLength };
    };

    // Measure Rust core on the 10k-task + 50 MiB JSONL dataset first (clean DB before Node write).
    let rustCore: Record<string, unknown>;
    let rustFailure: string | undefined;
    if (skipRustCore) {
      rustCore = { status: 'skipped', reason: '--skip-rust-core' };
    } else if (coreExe === null) {
      rustCore = { status: 'unavailable', error: 'agent-fleet-core.exe not found' };
      rustFailure = 'agent-fleet-core.exe not found for heavy workload';
    } else {
      let activeRustCore: RustCoreProcess | null = null;
      try {
        activeRustCore = await startRustCoreProcess(coreExe, directory);
        const coreStartupMs = activeRustCore.startupMs;
        const afterSeq = Math.max(0, tailRunLastSeq - 250);
        const rustTasks = await timeHttp(activeRustCore.baseUrl, activeRustCore.token, '/api/tasks', 10);
        const rustTail = await timeHttp(activeRustCore.baseUrl, activeRustCore.token, `/api/runs/${tailRun.id}/events?tail=250`, 10);
        const rustAfter = await timeHttp(activeRustCore.baseUrl, activeRustCore.token, `/api/runs/${tailRun.id}/events?afterSeq=${afterSeq}`, 10);
        const rustDash = await timeHttp(activeRustCore.baseUrl, activeRustCore.token, '/api/dashboard', 5);
        const rustEval = await timeHttp(activeRustCore.baseUrl, activeRustCore.token, '/api/eval?days=30', 5);
        const rustUsage = await timeHttp(activeRustCore.baseUrl, activeRustCore.token, '/api/usage-report?days=7', 5);
        const exitCode = await activeRustCore.stop();
        activeRustCore = null;
        if (exitCode !== 0) {
          throw new Error(`agent-fleet-core.exe exited with ${exitCode} after workload`);
        }
        rustCore = {
          status: 'measured',
          scope: 'rust_core_10k_tasks_50mib_jsonl',
          coreStartupMs,
          http: {
            tasks: rustTasks,
            eventsTail: rustTail,
            eventsAfterSeq: rustAfter,
            dashboard: rustDash,
            eval: rustEval,
            usageReport: rustUsage,
          },
          integrity: {
            tasksReturned: rustTasks.lastLength,
            eventsTailReturned: rustTail.lastLength,
            eventsAfterSeqReturned: rustAfter.lastLength,
            cleanExitCode: exitCode,
          },
        };
      } catch (error) {
        rustFailure = errorMessage(error);
        rustCore = { status: 'failed', scope: 'rust_core_10k_tasks_50mib_jsonl', error: rustFailure };
      } finally {
        if (activeRustCore !== null) {
          await activeRustCore.stop().catch(() => {});
        }
      }
    }

    // Keep Node in-process baseline metrics for side-by-side comparison.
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

    const http = {
      tasks: await timeHttp(baseUrl, token, '/api/tasks', 10),
      eventsTail: await timeHttp(baseUrl, token, `/api/runs/${tailRun.id}/events?tail=250`, 10),
      dashboard: await timeHttp(baseUrl, token, '/api/dashboard', 5),
      note: 'In-process Node Fastify comparison on the same 10k-task / 50 MiB JSONL dataset.',
    };

    const rustHttp = (rustCore.http as Record<string, { median?: number | null; p95?: number | null }> | undefined);
    const data: Record<string, unknown> = {
      status: rustFailure ? 'partial' : 'measured',
      scope: 'rust_core_and_node_comparison',
      directory,
      seeded: { ...seeded, listedTasks: listed.length },
      storeOpenAndListMs: round(storeOpenAndListMs, 1),
      rustCore,
      http,
    };
    const summary = rustHttp
      ? `rust workload ${seeded.tasks.toLocaleString('en-US')} tasks (${formatMiB(seeded.eventFileBytes)}), list p95 ${rustHttp.tasks?.p95 ?? '?'}ms (node ${http.tasks.p95}ms), tail p95 ${rustHttp.eventsTail?.p95 ?? '?'}ms, dash p95 ${rustHttp.dashboard?.p95 ?? '?'}ms`
      : `workload ${seeded.tasks.toLocaleString('en-US')} tasks (${formatMiB(seeded.eventFileBytes)} events), node list p95 ${http.tasks.p95}ms, tail p95 ${http.eventsTail.p95}ms`;
    return { data, summary, ...(rustFailure ? { failure: rustFailure } : {}) };
  } catch (error) {
    return {
      data: { status: 'failed', scope: 'rust_core_and_node_comparison', directory, error: errorMessage(error) },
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

// ── Measurement 4: 30-session ConPTY lifecycle & leak check ──────────────────

async function openAndEchoTerminalSession(
  baseUrl: string,
  token: string,
  index: number,
): Promise<{ sessionId: string; roundTripMs: number }> {
  const started = performance.now();
  const createRes = await fetch(`${baseUrl}/api/terminal-sessions`, {
    method: 'POST',
    headers: { 'x-fleet-token': token, 'content-type': 'application/json' },
    body: JSON.stringify({ agent: 'codex' }),
    signal: AbortSignal.timeout(10_000),
  });
  if (!createRes.ok) {
    throw new Error(`POST /api/terminal-sessions failed at session ${index}: HTTP ${createRes.status} ${await createRes.text()}`);
  }
  const session = await createRes.json() as { id: string };
  const wsUrl = `${baseUrl.replace('http:', 'ws:')}/ws/terminal?sessionId=${encodeURIComponent(session.id)}&cols=80&rows=24`;
  const ws = new WebSocket(wsUrl, { headers: { 'x-fleet-token': token } });
  const marker = `SESS_OK_${index}_END`;

  try {
    await new Promise<void>((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error(`WS open timeout on session ${index}`)), 10_000);
      ws.once('open', () => { clearTimeout(timer); resolve(); });
      ws.once('error', err => { clearTimeout(timer); reject(err); });
    });

    const gotEcho = new Promise<void>((resolve, reject) => {
      let clean = '';
      const timer = setTimeout(() => reject(new Error(`ConPTY echo timeout on session ${index}; output=${JSON.stringify(clean.slice(-200))}`)), 10_000);
      const onMsg = (raw: unknown) => {
        try {
          const frame = JSON.parse(String(raw)) as { t?: string; d?: string };
          if (frame.t === 'out' && typeof frame.d === 'string') {
            clean += frame.d;
            if (clean.includes(marker)) {
              clearTimeout(timer);
              ws.off('message', onMsg);
              resolve();
            }
          }
        } catch { /* ignore non-JSON frame */ }
      };
      ws.on('message', onMsg);
      ws.once('error', err => { clearTimeout(timer); reject(err); });
    });

    ws.send(JSON.stringify({ t: 'resize', cols: 100, rows: 30 }));
    ws.send(JSON.stringify({ t: 'in', d: `echo ${marker}\r` }));
    await gotEcho;
  } finally {
    ws.terminate();
  }

  const delRes = await fetch(`${baseUrl}/api/terminal-sessions/${encodeURIComponent(session.id)}`, {
    method: 'DELETE',
    headers: { 'x-fleet-token': token },
    signal: AbortSignal.timeout(10_000),
  });
  if (delRes.status !== 204) {
    throw new Error(`DELETE /api/terminal-sessions/${session.id} returned ${delRes.status}`);
  }
  return { sessionId: session.id, roundTripMs: round(performance.now() - started, 1) };
}

async function measureTerminalSessions(
  resultDir: string,
  coreExe: string,
  sessionsRequested: number,
  cleanupSec: number,
): Promise<Measurement> {
  const directory = path.join(resultDir, 'sessions-30');
  await mkdir(directory, { recursive: true });
  const shellBin = process.env.COMSPEC || 'C:\\Windows\\System32\\cmd.exe';
  const cfg = benchConfig(0);
  cfg.agents.codex.bin = shellBin;
  await writeFile(path.join(directory, 'fleet.config.json'), JSON.stringify(cfg, null, 2) + '\n');

  let proc: RustCoreProcess | null = null;
  try {
    proc = await startRustCoreProcess(coreExe, directory);
    const sampleIndices = new Set<number>([1, 5, 10, 15, 20, 25, 30, sessionsRequested]);
    const treeSamples: Array<{
      afterSession: number;
      corePrivateBytes: number;
      totalTreePrivateBytes: number;
      childProcessCount: number;
      nonBaselineChildCount: number;
    }> = [];
    const roundTrips: number[] = [];

    // Console-subsystem agent-fleet-core.exe has 1 OS-owned conhost.exe direct child on startup.
    const baselineTable = await processTable();
    const baselineTree = descendantPids(baselineTable, [proc.pid]);
    const baselineConhostPids = new Set(
      baselineTable
        .filter(row => baselineTree.has(row.pid) && row.pid !== proc!.pid && row.parentPid === proc!.pid && row.name.toLowerCase() === 'conhost.exe')
        .map(row => row.pid),
    );

    const takeTreeSample = async (afterSession: number) => {
      const table = await processTable();
      const pids = descendantPids(table, [proc!.pid]);
      let corePrivateBytes = 0;
      let totalTreePrivateBytes = 0;
      let childProcessCount = 0;
      let nonBaselineChildCount = 0;
      for (const row of table) {
        if (!pids.has(row.pid)) continue;
        totalTreePrivateBytes += row.privateBytes;
        if (row.pid === proc!.pid) {
          corePrivateBytes += row.privateBytes;
        } else {
          childProcessCount += 1;
          if (!baselineConhostPids.has(row.pid)) nonBaselineChildCount += 1;
        }
      }
      treeSamples.push({ afterSession, corePrivateBytes, totalTreePrivateBytes, childProcessCount, nonBaselineChildCount });
    };

    await takeTreeSample(0);
    for (let index = 1; index <= sessionsRequested; index++) {
      const res = await openAndEchoTerminalSession(proc.baseUrl, proc.token, index);
      roundTrips.push(res.roundTripMs);
      if (sampleIndices.has(index)) {
        await takeTreeSample(index);
      }
    }

    if (cleanupSec > 0) {
      await delay(cleanupSec * 1000);
    }

    const dashRes = await fetch(`${proc.baseUrl}/api/dashboard`, {
      headers: { 'x-fleet-token': proc.token },
      signal: AbortSignal.timeout(10_000),
    });
    if (!dashRes.ok) throw new Error(`GET /api/dashboard after cleanup returned HTTP ${dashRes.status}`);
    const dashJson = await dashRes.json() as { terminalSessions?: unknown[] };
    const activeSessionsAfterCleanup = Array.isArray(dashJson.terminalSessions) ? dashJson.terminalSessions.length : -1;

    const postTable = await processTable();
    const postTree = descendantPids(postTable, [proc.pid]);
    const leftoverChildren = postTable
      .filter(row => postTree.has(row.pid) && row.pid !== proc!.pid && !baselineConhostPids.has(row.pid))
      .map(row => ({ pid: row.pid, parentPid: row.parentPid, name: row.name, privateBytes: row.privateBytes }));
    const postCoreRow = postTable.find(row => row.pid === proc!.pid);
    const postCleanupCoreBytes = postCoreRow?.privateBytes ?? 0;

    const exitCode = await proc.stop();
    const coreTreeGone = await waitGone([proc.pid, ...baselineConhostPids], 5000);
    proc = null;

    const baselineSample = treeSamples.find(s => s.afterSession === 0);
    const session5Sample = treeSamples.find(s => s.afterSession === 5) ?? treeSamples[1] ?? baselineSample;
    const session30Sample = treeSamples[treeSamples.length - 1] ?? baselineSample;
    const ramDeltaSession5To30MiB = session5Sample && session30Sample
      ? round((session30Sample.corePrivateBytes - session5Sample.corePrivateBytes) / MiB, 2)
      : null;
    const ramDeltaPostCleanupMiB = session5Sample
      ? round((postCleanupCoreBytes - session5Sample.corePrivateBytes) / MiB, 2)
      : null;
    const slopePoints = treeSamples
      .filter(s => s.afterSession >= 5)
      .map(s => ({ x: s.afterSession, y: s.corePrivateBytes / MiB }));
    const rawSlope = linearSlope(slopePoints);
    const ramSlopeMiBPerSession = rawSlope === null ? null : round(rawSlope, 3);

    const leakFree = roundTrips.length === sessionsRequested
      && leftoverChildren.length === 0
      && activeSessionsAfterCleanup === 0
      && exitCode === 0
      && coreTreeGone
      && (ramDeltaSession5To30MiB === null || ramDeltaSession5To30MiB <= 32)
      && (ramDeltaPostCleanupMiB === null || ramDeltaPostCleanupMiB <= 32);

    const rtStats = stats(roundTrips, 1);
    const data: Record<string, unknown> = {
      status: leakFree ? 'measured' : 'failed',
      scope: 'rust_core_conpty_sessions_lifecycle',
      shellBin,
      sessionsRequested,
      sessionsCompleted: roundTrips.length,
      cleanupSec,
      roundTripMs: rtStats,
      baselineConhostPids: [...baselineConhostPids],
      treeSamples,
      postCleanupCoreBytes,
      postCleanupCoreMiB: round(postCleanupCoreBytes / MiB, 2),
      activeSessionsAfterCleanup,
      leftoverChildren,
      leftoverHelperPids: leftoverChildren.length,
      ramDeltaSession5To30MiB,
      ramDeltaPostCleanupMiB,
      ramSlopeMiBPerSession,
      coreShutdownExitCode: exitCode,
      coreTreeGone,
      leakFree,
    };
    const summary = `sessions ${roundTrips.length}/${sessionsRequested} (${rtStats.p95 ?? '?'}ms p95), leftover PIDs=${leftoverChildren.length}, RAM 5->30 delta=${ramDeltaSession5To30MiB ?? '?'} MiB, post-cleanup delta=${ramDeltaPostCleanupMiB ?? '?'} MiB`;
    return {
      data,
      summary,
      ...(!leakFree ? { failure: `30-session ConPTY leak check failed (${summary})` } : {}),
    };
  } catch (error) {
    return {
      data: { status: 'failed', scope: 'rust_core_conpty_sessions_lifecycle', error: errorMessage(error) },
      summary: `sessions30 failed (${errorMessage(error)})`,
      failure: errorMessage(error),
    };
  } finally {
    if (proc) await proc.stop().catch(() => {});
  }
}

// ── Measurement 5: package inventory & §7 targets evaluation ─────────────────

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

async function inventory(name: string, directory: string | null, exeName: string, targetBytes: number, targetNote: string): Promise<Record<string, unknown>> {
  if (!directory || !existsSync(directory)) {
    return { name, status: 'missing', directory: directory ? path.relative(root, directory) : null };
  }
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

function evaluateTargets(inputs: {
  legacyData: Record<string, unknown>;
  slintData: Record<string, unknown>;
  workloadData: Record<string, unknown>;
  sessionsData: Record<string, unknown>;
  nativeInventory: Record<string, unknown>;
}): Record<string, unknown> {
  const connected = inputs.slintData.connected as {
    status?: string;
    reason?: string;
    startup?: { coldMs?: number | null; warmMs?: { p95?: number | null }; allMs?: { p95?: number | null }; windowAllMs?: { p95?: number | null } };
    idle?: { stats?: { appPrivateBytes?: { median?: number | null }; cpuPct?: { mean?: number | null; median?: number | null; p95?: number | null } } };
  } | undefined;

  const legacyIdleMedian = (inputs.legacyData.idle as { stats?: { appPrivateBytes?: { median?: number | null } } } | undefined)?.stats?.appPrivateBytes?.median ?? null;
  const legacyVersion = typeof inputs.legacyData.version === 'string' ? inputs.legacyData.version : null;

  // 1. startupColdWarmP95 <= 3000 ms
  let startupColdWarmP95: Record<string, unknown>;
  if (inputs.slintData.status === 'skipped' || connected?.status === 'skipped') {
    startupColdWarmP95 = { targetMs: 3000, status: 'skipped', reason: connected?.reason ?? inputs.slintData.reason ?? 'skipped', passed: null };
  } else if (connected?.status !== 'measured') {
    startupColdWarmP95 = { targetMs: 3000, status: connected?.status ?? 'unavailable', passed: false };
  } else {
    const coldMs = connected.startup?.coldMs ?? null;
    const warmP95Ms = connected.startup?.warmMs?.p95 ?? null;
    const allP95Ms = connected.startup?.allMs?.p95 ?? null;
    const windowP95Ms = connected.startup?.windowAllMs?.p95 ?? null;
    const worstMs = Math.max(coldMs ?? 0, warmP95Ms ?? coldMs ?? 0);
    const passed = coldMs !== null && coldMs <= 3000 && (warmP95Ms === null || warmP95Ms <= 3000);
    startupColdWarmP95 = {
      targetMs: 3000,
      coldMs,
      warmP95Ms,
      allP95Ms,
      windowP95Ms,
      worstColdOrWarmP95Ms: round(worstMs, 1),
      status: passed ? 'pass' : 'fail',
      passed,
    };
  }

  // 2. idleAppRam <= 200 MiB AND >= 30% reduction vs 2.7.45
  let idleAppRam: Record<string, unknown>;
  const nativeIdleMedian = connected?.idle?.stats?.appPrivateBytes?.median ?? null;
  if (inputs.slintData.status === 'skipped' || connected?.status === 'skipped') {
    idleAppRam = { targetMaxMiB: 200, targetReductionPct: 30, status: 'skipped', reason: connected?.reason ?? inputs.slintData.reason ?? 'skipped', passed: null };
  } else if (nativeIdleMedian === null) {
    idleAppRam = { targetMaxMiB: 200, targetReductionPct: 30, status: connected?.status ?? 'unavailable', passed: false };
  } else {
    const measuredMiB = round(nativeIdleMedian / MiB, 2);
    const within200MiB = nativeIdleMedian <= 200 * MiB;
    let reductionPct: number | null = null;
    let meets30PctReduction: boolean | null = null;
    if (legacyIdleMedian !== null && legacyIdleMedian > 0) {
      reductionPct = round(((legacyIdleMedian - nativeIdleMedian) / legacyIdleMedian) * 100, 2);
      meets30PctReduction = reductionPct >= 30;
    }
    const passed = within200MiB && (meets30PctReduction === true);
    const status = meets30PctReduction === null
      ? (within200MiB ? 'partial' : 'fail')
      : (passed ? 'pass' : 'fail');
    idleAppRam = {
      targetMaxBytes: 200 * MiB,
      targetMaxMiB: 200,
      targetReductionPct: 30,
      measuredBytes: nativeIdleMedian,
      measuredMiB,
      within200MiB,
      legacyVersion,
      legacyBaselineBytes: legacyIdleMedian,
      legacyBaselineMiB: legacyIdleMedian === null ? null : round(legacyIdleMedian / MiB, 2),
      reductionPct,
      meets30PctReduction,
      status,
      passed: meets30PctReduction === null ? (within200MiB ? null : false) : passed,
      ...(meets30PctReduction === null ? { note: 'Legacy baseline was skipped/unavailable; 200 MiB ceiling checked without fabricating reduction %.' } : {}),
    };
  }

  // 3. idleCpuPct <= 1%
  let idleCpuPct: Record<string, unknown>;
  const cpuStats = connected?.idle?.stats?.cpuPct;
  if (inputs.slintData.status === 'skipped' || connected?.status === 'skipped') {
    idleCpuPct = { targetMaxPct: 1, status: 'skipped', reason: connected?.reason ?? inputs.slintData.reason ?? 'skipped', passed: null };
  } else if (cpuStats?.mean === null || cpuStats?.mean === undefined) {
    idleCpuPct = { targetMaxPct: 1, status: connected?.status ?? 'unavailable', passed: false };
  } else {
    const passed = cpuStats.mean <= 1.0;
    idleCpuPct = {
      targetMaxPct: 1,
      meanPct: cpuStats.mean,
      medianPct: cpuStats.median,
      p95Pct: cpuStats.p95,
      status: passed ? 'pass' : 'fail',
      passed,
    };
  }

  // 4. workloadP95 <= 100 ms
  let workloadP95: Record<string, unknown>;
  const rustWorkload = inputs.workloadData.rustCore as {
    status?: string;
    reason?: string;
    http?: Record<string, { p95?: number | null }>;
  } | undefined;
  if (inputs.workloadData.status === 'skipped' || rustWorkload?.status === 'skipped') {
    workloadP95 = { targetMaxMs: 100, status: 'skipped', reason: rustWorkload?.reason ?? inputs.workloadData.reason ?? 'skipped', passed: null };
  } else if (rustWorkload?.status !== 'measured' || !rustWorkload.http) {
    workloadP95 = { targetMaxMs: 100, status: rustWorkload?.status ?? 'unavailable', passed: false };
  } else {
    const tasksP95Ms = rustWorkload.http.tasks?.p95 ?? null;
    const eventsTailP95Ms = rustWorkload.http.eventsTail?.p95 ?? null;
    const eventsAfterSeqP95Ms = rustWorkload.http.eventsAfterSeq?.p95 ?? null;
    const dashboardP95Ms = rustWorkload.http.dashboard?.p95 ?? null;
    const evalP95Ms = rustWorkload.http.eval?.p95 ?? null;
    const usageP95Ms = rustWorkload.http.usageReport?.p95 ?? null;
    const coreRouteP95s = [tasksP95Ms, eventsTailP95Ms, dashboardP95Ms].filter((v): v is number => typeof v === 'number');
    const maxRouteP95Ms = coreRouteP95s.length > 0 ? round(Math.max(...coreRouteP95s), 2) : null;
    const passed = maxRouteP95Ms !== null && maxRouteP95Ms <= 100;
    workloadP95 = {
      targetMaxMs: 100,
      tasksP95Ms,
      eventsTailP95Ms,
      eventsAfterSeqP95Ms,
      dashboardP95Ms,
      evalP95Ms,
      usageP95Ms,
      maxRouteP95Ms,
      status: passed ? 'pass' : 'fail',
      passed,
    };
  }

  // 5. sessions30LeakFree
  let sessions30LeakFree: Record<string, unknown>;
  if (inputs.sessionsData.status === 'skipped') {
    sessions30LeakFree = { status: 'skipped', reason: inputs.sessionsData.reason ?? 'skipped', passed: null };
  } else if (inputs.sessionsData.status !== 'measured' && inputs.sessionsData.status !== 'failed') {
    sessions30LeakFree = { status: inputs.sessionsData.status ?? 'unavailable', passed: false };
  } else {
    const leakFree = inputs.sessionsData.leakFree === true;
    sessions30LeakFree = {
      sessionsRequested: inputs.sessionsData.sessionsRequested ?? null,
      sessionsCompleted: inputs.sessionsData.sessionsCompleted ?? null,
      leftoverHelperPids: inputs.sessionsData.leftoverHelperPids ?? null,
      activeSessionsAfterCleanup: inputs.sessionsData.activeSessionsAfterCleanup ?? null,
      ramDeltaSession5To30MiB: inputs.sessionsData.ramDeltaSession5To30MiB ?? null,
      ramDeltaPostCleanupMiB: inputs.sessionsData.ramDeltaPostCleanupMiB ?? null,
      ramSlopeMiBPerSession: inputs.sessionsData.ramSlopeMiBPerSession ?? null,
      status: leakFree ? 'pass' : 'fail',
      passed: leakFree,
    };
  }

  // 6. unpackedSize <= 80 MiB
  let unpackedSize: Record<string, unknown>;
  if (inputs.nativeInventory.status !== 'measured') {
    unpackedSize = { targetMaxMiB: 80, status: inputs.nativeInventory.status ?? 'missing', passed: null };
  } else {
    const passed = inputs.nativeInventory.withinTarget === true;
    unpackedSize = {
      targetMaxBytes: 80 * MiB,
      targetMaxMiB: 80,
      measuredBytes: inputs.nativeInventory.unpackedBytes ?? null,
      measuredMiB: inputs.nativeInventory.unpackedMiB ?? null,
      directory: inputs.nativeInventory.directory ?? null,
      status: passed ? 'pass' : 'fail',
      passed,
    };
  }

  return {
    startupColdWarmP95,
    idleAppRam,
    idleCpuPct,
    workloadP95,
    sessions30LeakFree,
    unpackedSize,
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
  const slintBuild = resolveSlintExe(options.slintExe);
  const coreExe = resolveCoreExe(options.coreExe, slintBuild?.exe ?? null);
  const distSlintPackage = resolveExe(null, /^AgentFleetSlint-(\d+\.\d+\.\d+)$/, 'AgentFleetSlint-', 'AgentFleetSlint.exe');
  const nativeDistDir = slintBuild?.distDirectory ?? distSlintPackage?.directory ?? null;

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
    slint = { data: { status: 'unavailable', error: 'No AgentFleetSlint.exe found' }, summary: 'slint unavailable' };
    warnings.push('No Slint build found under dist/ or target/; pass --slint-exe to measure one.');
  } else {
    console.log(`Slint Mode A: ${path.relative(root, slintBuild.exe)} (${slintBuild.version}), ${options.launches} launches, ${options.idleSec}s idle`);
    slint = await measureSlint(slintBuild.exe, slintBuild.version, coreExe, options.skipRustCore, Math.min(options.launches, 10), options.idleSec, resultDir);
    if (slint.failure) failures.push(`slint: ${slint.failure}`);
  }
  console.log(`  ${slint.summary}`);

  let workload: Measurement;
  if (options.skipWorkload) {
    workload = { data: { status: 'skipped', reason: '--skip-workload' }, summary: 'workload skipped' };
  } else {
    console.log('Heavy workload: seeding 10,000 tasks + 50 MiB JSONL events...');
    workload = await measureHeavyWorkload(resultDir, coreExe, options.skipRustCore);
    if (workload.failure) failures.push(`workload: ${workload.failure}`);
  }
  console.log(`  ${workload.summary}`);

  let sessions30: Measurement;
  if (options.skipSessions) {
    sessions30 = { data: { status: 'skipped', reason: '--skip-sessions' }, summary: 'sessions30 skipped' };
  } else if (options.skipRustCore) {
    sessions30 = { data: { status: 'skipped', reason: '--skip-rust-core' }, summary: 'sessions30 skipped' };
  } else if (coreExe === null) {
    sessions30 = { data: { status: 'unavailable', error: 'No agent-fleet-core.exe found' }, summary: 'sessions30 unavailable' };
    warnings.push('No agent-fleet-core.exe found; pass --core-exe to run 30-session ConPTY leak check.');
  } else {
    console.log(`Sessions lifecycle: ${options.sessions} ConPTY open/echo/resize/close + ${options.cleanupSec}s cleanup check...`);
    sessions30 = await measureTerminalSessions(resultDir, coreExe, options.sessions, options.cleanupSec);
    if (sessions30.failure) failures.push(`sessions30: ${sessions30.failure}`);
  }
  console.log(`  ${sessions30.summary}`);

  const artifacts = {
    legacyDesktop: await inventory(
      'legacy desktop',
      legacyBuild?.directory ?? path.join(root, 'dist', 'AgentFleet-2.7.45'),
      'AgentFleet.exe',
      115_000_000,
      'Legacy reference from plan section 7: <115 MB unpacked (decimal), for comparison only.',
    ),
    nativePortable: await inventory(
      'native portable (Slint + Rust core + fleet CLI)',
      nativeDistDir,
      'AgentFleetSlint.exe',
      80 * MiB,
      'Plan section 7 target: <=80 MiB unpacked.',
    ),
  };
  const legacyInventory = artifacts.legacyDesktop as { unpackedMiB?: number };
  const nativeInventory = artifacts.nativePortable as { unpackedMiB?: number };

  const targets = evaluateTargets({
    legacyData: legacy.data,
    slintData: slint.data,
    workloadData: workload.data,
    sessionsData: sessions30.data,
    nativeInventory,
  });

  const report = {
    formatVersion: 2,
    measuredAt,
    gitHead: await gitHead(),
    packageVersion,
    machine,
    legacyDesktop: legacy.data,
    nativeConnected: slint.data,
    slintPreview: slint.data,
    heavyWorkload: workload.data,
    sessions30: sessions30.data,
    artifacts,
    targets,
    warnings,
    notes: [
      'Every profile, database and event log lives under .tmp/renew benchmark <id>/. %LOCALAPPDATA%\\AgentFleetDesktop and %LOCALAPPDATA%\\agent-fleet are never read or modified.',
      'Runtime tokens are read only to authenticate loopback requests; they are never written to this report.',
      'Legacy RAM is the whole owned process tree via ParentProcessId. appPrivateBytes = AgentFleet.exe + msedgewebview2.exe + conhost.exe + direct node.exe child.',
      'Native Mode A RAM sums AgentFleetSlint.exe + spawned agent-fleet-core.exe + owned conhost helpers via ParentProcessId.',
      'CPU percent is the share of the whole machine: sum of per-process CPU deltas / elapsed / logical CPUs * 100.',
      'Idle sampling always happens after a ready launch and before shutdown. With --launches > 1 it is sampled after the last (warm) launch; with --launches 1 it is cold.',
      'Skipped sections stay clearly marked as skipped with passed: null and never fabricate metrics.',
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
    sessions30.summary,
    `artifacts legacy ${legacyInventory.unpackedMiB ?? '?'} MiB / native ${nativeInventory.unpackedMiB ?? '?'} MiB`,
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
