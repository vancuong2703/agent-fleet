/**
 * P1 DSH Bridge & ConPTY Spike Measurements (S1-S4, section 10 RAM/CPU/size).
 *
 * Every temporary profile, workspace and request log lives under `.tmp/renew-p1-spike-*`
 * and is cleaned up after all child processes exit.
 * Zero upstream LLM calls are made (uses `plugins/dsh-chat/test/mock-provider.mjs`),
 * user profiles are never read or modified, and credentials/tokens are never printed.
 */
import assert from 'node:assert/strict';
import { execFile, spawn, type ChildProcess } from 'node:child_process';
import { existsSync, lstatSync, readdirSync } from 'node:fs';
import { lstat, mkdir, mkdtemp, readFile, readdir, rm, stat, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';
import { createDshParser } from '../server/adapters/dsh.js';
import { makeOverlay, resolveLaunch } from '../plugins/dsh-chat/src/core.mjs';

const root = path.resolve(import.meta.dirname, '..');
const tmpParent = path.join(root, '.tmp');
const MiB = 1024 * 1024;
const DEFAULT_FIXTURE_REL = 'test/fixtures/renew/dsh-real-smoke.jsonl';
const DEFAULT_METRICS_REL = 'docs/renew/p1-spike-metrics.json';

const liveChildren = new Set<ChildProcess>();
const trackedChildPids = new Set<number>();

interface CliOptions {
  install: string | null;
  slintBin: string | null;
  idleSec: number;
  checkRuns: number;
  write: boolean;
  help: boolean;
}

interface ProcessRow {
  pid: number;
  parentPid: number;
  name: string;
  workingSetBytes: number;
  privateBytes: number;
  cpu100ns: number;
}

interface TreeSample {
  tMs: number;
  processCount: number;
  pids: number[];
  workingSetBytes: number;
  privateBytes: number;
  cpuPct: number | null;
}

function usage(): void {
  console.log(`Usage: npx tsx scripts/renew-p1-spike.mts [options]

  --install <dir>       Override DeepSeek Harness install directory
  --slint-bin <path>    Override agent-fleet-slint.exe / AgentFleetSlint.exe path
  --idle-sec <n>        Seconds to sample post-turn idle RAM & CPU (default 60)
  --check-runs <n>      Number of --check timing runs in S1 (default 3)
  --no-write            Run probes without writing fixture or metrics JSON files
  --help                Show this help and exit`);
}

function parsePositiveInt(raw: string, flag: string, allowZero = false): number {
  const num = Number(raw);
  if (!Number.isInteger(num) || num < (allowZero ? 0 : 1)) {
    throw new Error(`${flag} expects ${allowZero ? 'a non-negative' : 'a positive'} integer, got ${JSON.stringify(raw)}`);
  }
  return num;
}

function parseArgs(argv: string[]): CliOptions {
  const opts: CliOptions = {
    install: null,
    slintBin: null,
    idleSec: 60,
    checkRuns: 3,
    write: true,
    help: false,
  };
  for (let i = 0; i < argv.length; i++) {
    let arg = argv[i]!;
    let inline: string | undefined;
    const eq = arg.indexOf('=');
    if (arg.startsWith('--') && eq > 0) {
      inline = arg.slice(eq + 1);
      arg = arg.slice(0, eq);
    }
    const nextVal = (): string => {
      if (inline !== undefined) return inline;
      const val = argv[++i];
      if (val === undefined) throw new Error(`${arg} requires a value`);
      return val;
    };
    switch (arg) {
      case '--install': opts.install = nextVal(); break;
      case '--slint-bin': opts.slintBin = nextVal(); break;
      case '--idle-sec': opts.idleSec = parsePositiveInt(nextVal(), '--idle-sec', true); break;
      case '--check-runs': opts.checkRuns = parsePositiveInt(nextVal(), '--check-runs'); break;
      case '--no-write': opts.write = false; break;
      case '--help': opts.help = true; break;
      default: throw new Error(`Unknown option: ${arg}`);
    }
  }
  return opts;
}

function round(value: number, digits = 2): number {
  const factor = 10 ** digits;
  return Math.round(value * factor) / factor;
}

function summarize(values: number[], digits = 2) {
  const sorted = [...values].sort((a, b) => a - b);
  const count = sorted.length;
  if (count === 0) return { samples: 0, min: null, median: null, p95: null, max: null, mean: null };
  const median = count % 2 === 1 ? sorted[(count - 1) / 2]! : (sorted[count / 2 - 1]! + sorted[count / 2]!) / 2;
  const p95 = sorted[Math.min(count - 1, Math.ceil(count * 0.95) - 1)]!;
  const mean = values.reduce((acc, v) => acc + v, 0) / count;
  return {
    samples: count,
    min: round(sorted[0]!, digits),
    median: round(median, digits),
    p95: round(p95, digits),
    max: round(sorted[count - 1]!, digits),
    mean: round(mean, digits),
  };
}

function redactSecrets(text: string): string {
  return text.replace(/\b(?:sk-[A-Za-z0-9_-]{10,}|eyJ[A-Za-z0-9_.-]{15,})/g, '[redacted]');
}

function assertNoSecrets(text: string, label: string): void {
  if (/\b(?:sk-[A-Za-z0-9_-]{10,}|eyJ[A-Za-z0-9_.-]{15,})/.test(text)) {
    throw new Error(`Refusing to emit ${label}: credential-like token detected`);
  }
}

function sanitizePaths(text: string, replacements: Array<[string, string]>): string {
  let out = redactSecrets(text);
  for (const [from, to] of replacements.filter(([f]) => f.length > 0).sort((a, b) => b[0].length - a[0].length)) {
    out = out.replaceAll(from, to);
    out = out.replaceAll(from.replaceAll('\\', '/'), to);
  }
  return out;
}

function execFileAsync(
  file: string,
  args: string[],
  options: { env?: NodeJS.ProcessEnv; cwd?: string; timeout?: number } = {},
): Promise<{ exitCode: number; stdout: string; stderr: string; durationMs: number }> {
  return new Promise((resolve, reject) => {
    const started = performance.now();
    const child = execFile(
      file,
      args,
      {
        cwd: options.cwd ?? root,
        env: options.env ?? process.env,
        windowsHide: true,
        timeout: options.timeout ?? 30_000,
        maxBuffer: 16 * MiB,
        encoding: 'utf8',
      },
      (error, stdout, stderr) => {
        liveChildren.delete(child);
        const durationMs = round(performance.now() - started, 1);
        if (error && typeof (error as NodeJS.ErrnoException & { code?: unknown }).code !== 'number') {
          if (typeof child.exitCode === 'number') {
            resolve({ exitCode: child.exitCode, stdout: String(stdout ?? ''), stderr: String(stderr ?? ''), durationMs });
            return;
          }
          reject(error);
          return;
        }
        const errCode = (error as { code?: unknown } | null)?.code;
        const exitCode = typeof errCode === 'number' ? errCode : child.exitCode ?? 0;
        resolve({ exitCode, stdout: String(stdout ?? ''), stderr: String(stderr ?? ''), durationMs });
      },
    );
    liveChildren.add(child);
    if (child.pid !== undefined) trackedChildPids.add(child.pid);
  });
}

function taskkill(pid: number, tree = true): Promise<void> {
  return new Promise(resolve => {
    const args = ['/PID', String(pid), ...(tree ? ['/T', '/F'] : ['/F'])];
    execFile('taskkill', args, { windowsHide: true, timeout: 15_000 }, () => resolve());
  });
}

function isPidAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch (err) {
    return (err as NodeJS.ErrnoException).code !== 'ESRCH';
  }
}

async function waitPidsDead(pids: number[], timeoutMs = 10_000): Promise<boolean> {
  const deadline = performance.now() + timeoutMs;
  while (performance.now() < deadline) {
    if (pids.every(pid => !isPidAlive(pid))) return true;
    await delay(100);
  }
  return pids.every(pid => !isPidAlive(pid));
}

const PROCESS_TABLE_PS = [
  '[Console]::OutputEncoding=[System.Text.Encoding]::UTF8;',
  '$gp = @{}; Get-Process -ErrorAction SilentlyContinue | ForEach-Object { $gp[[int]$_.Id] = $_ };',
  'Get-CimInstance Win32_Process | ForEach-Object {',
  '  $id = [int]$_.ProcessId;',
  '  $p = $gp[$id];',
  '  [PSCustomObject]@{',
  '    ProcessId = $id;',
  '    ParentProcessId = [int]$_.ParentProcessId;',
  '    Name = [string]$_.Name;',
  '    WorkingSet64 = if ($p) { [int64]$p.WorkingSet64 } else { [int64]$_.WorkingSetSize };',
  '    PrivateMemorySize64 = if ($p) { [int64]$p.PrivateMemorySize64 } else { [int64]$_.PrivatePageCount };',
  '    Cpu100ns = [int64]$_.UserModeTime + [int64]$_.KernelModeTime',
  '  }',
  '} | ConvertTo-Json -Compress',
].join(' ');

async function queryProcessTable(): Promise<ProcessRow[]> {
  const res = await execFileAsync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', PROCESS_TABLE_PS], { timeout: 25_000 });
  if (res.exitCode !== 0) throw new Error(`PowerShell process query failed (${res.exitCode}): ${res.stderr.slice(0, 300)}`);
  const raw = JSON.parse(res.stdout.trim() || '[]') as unknown;
  const rows = Array.isArray(raw) ? raw : [raw];
  return rows.map(item => {
    const r = item as Record<string, unknown>;
    return {
      pid: Number(r.ProcessId ?? 0),
      parentPid: Number(r.ParentProcessId ?? 0),
      name: String(r.Name ?? ''),
      workingSetBytes: Number(r.WorkingSet64 ?? 0),
      privateBytes: Number(r.PrivateMemorySize64 ?? 0),
      cpu100ns: Number(r.Cpu100ns ?? 0),
    };
  }).filter(r => Number.isFinite(r.pid) && r.pid > 0);
}

function collectDescendantRows(table: ProcessRow[], rootPid: number): ProcessRow[] {
  const byPid = new Map(table.map(r => [r.pid, r]));
  const ids = new Set<number>();
  if (byPid.has(rootPid)) ids.add(rootPid);
  let changed = true;
  while (changed) {
    changed = false;
    for (const row of table) {
      if (ids.has(row.parentPid) && !ids.has(row.pid)) {
        ids.add(row.pid);
        changed = true;
      }
    }
  }
  return [...ids].map(id => byPid.get(id)!).filter(Boolean);
}

async function directoryStats(directory: string): Promise<{ files: number; bytes: number }> {
  let files = 0;
  let bytes = 0;
  for (const entry of await readdir(directory, { withFileTypes: true })) {
    const full = path.join(directory, entry.name);
    const info = await lstat(full);
    if (info.isSymbolicLink()) continue;
    if (entry.isDirectory()) {
      const sub = await directoryStats(full);
      files += sub.files;
      bytes += sub.bytes;
    } else {
      files += 1;
      bytes += info.size;
    }
  }
  return { files, bytes };
}

async function dshChatRuntimeSize(dir: string): Promise<{ files: number; bytes: number }> {
  // Match packaged layout (plugins/dsh-chat excluding test/).
  let files = 0;
  let bytes = 0;
  for (const entry of await readdir(dir, { withFileTypes: true })) {
    if (entry.name === 'test') continue;
    const full = path.join(dir, entry.name);
    const info = await lstat(full);
    if (info.isSymbolicLink()) continue;
    if (entry.isDirectory()) {
      const sub = await directoryStats(full);
      files += sub.files;
      bytes += sub.bytes;
    } else {
      files += 1;
      bytes += info.size;
    }
  }
  return { files, bytes };
}

function parseSemver(ver: string): [number, number, number] {
  const parts = ver.split('.').map(n => Number.parseInt(n, 10));
  return [parts[0] ?? 0, parts[1] ?? 0, parts[2] ?? 0];
}

function compareSemverDesc(a: string, b: string): number {
  const pa = parseSemver(a);
  const pb = parseSemver(b);
  for (let i = 0; i < 3; i++) {
    if (pb[i] !== pa[i]) return pb[i]! - pa[i]!;
  }
  return 0;
}

async function readNativeSlintCargoVersion(): Promise<string | null> {
  try {
    const raw = await readFile(path.join(root, 'native-slint', 'Cargo.toml'), 'utf8');
    const m = /^version\s*=\s*"([^"]+)"/m.exec(raw);
    return m?.[1] ?? null;
  } catch {
    return null;
  }
}

function resolveSlintArtifacts(
  explicit: string | null,
  expectedVersion: string | null,
): {
  exePath: string | null;
  exeVersion: string | null;
  bundleDir: string | null;
  bundleVersion: string | null;
  zipPath: string | null;
  sourceTargetKind: string | null;
  expectedVersion: string | null;
  expectedDistExePath: string | null;
} {
  const expectedDistExePath = expectedVersion
    ? path.join(root, 'dist', `AgentFleetSlint-${expectedVersion}`, 'AgentFleetSlint.exe')
    : null;

  if (explicit) {
    const resolved = path.resolve(root, explicit);
    if (!existsSync(resolved)) throw new Error(`--slint-bin not found: ${resolved}`);
    const isDir = lstatSync(resolved).isDirectory();
    const exePath = isDir ? path.join(resolved, 'AgentFleetSlint.exe') : resolved;
    const bundleDir = isDir ? resolved : path.dirname(resolved);
    const m = /^AgentFleetSlint-(\d+\.\d+\.\d+)$/.exec(path.basename(bundleDir));
    const zipCandidate = m ? `${bundleDir}-win-x64.zip` : null;
    return {
      exePath: existsSync(exePath) ? exePath : null,
      exeVersion: m?.[1] ?? null,
      bundleDir: m ? bundleDir : null,
      bundleVersion: m?.[1] ?? null,
      zipPath: zipCandidate && existsSync(zipCandidate) ? zipCandidate : null,
      sourceTargetKind: 'explicit',
      expectedVersion,
      expectedDistExePath,
    };
  }

  let bundleDir: string | null = null;
  let bundleVersion: string | null = null;
  let zipPath: string | null = null;
  let runnableDistExe: string | null = null;
  let runnableDistVersion: string | null = null;
  const distDir = path.join(root, 'dist');
  if (existsSync(distDir)) {
    const candidates = readdirSync(distDir, { withFileTypes: true })
      .filter(e => e.isDirectory())
      .map(e => ({ name: e.name, ver: /^AgentFleetSlint-(\d+\.\d+\.\d+)$/.exec(e.name)?.[1] }))
      .filter((x): x is { name: string; ver: string } => x.ver !== undefined)
      .sort((a, b) => compareSemverDesc(a.ver, b.ver));
    for (const c of candidates) {
      const dir = path.join(distDir, c.name);
      const exe = path.join(dir, 'AgentFleetSlint.exe');
      if (!existsSync(exe)) continue;
      if (!bundleDir) {
        bundleDir = dir;
        bundleVersion = c.ver;
        const zip = `${dir}-win-x64.zip`;
        zipPath = existsSync(zip) ? zip : null;
      }
      // `--local-pty-smoke` was introduced in 0.1.2; earlier bundles (0.1.0/0.1.1) launch the GUI window on unknown flags.
      if (!runnableDistExe && compareSemverDesc(c.ver, '0.1.2') <= 0) {
        runnableDistExe = exe;
        runnableDistVersion = c.ver;
      }
    }
  }

  // Prefer Medium-IL packaged dist/AgentFleetSlint-0.1.2+ over Low-IL native-slint/target/*.
  if (expectedDistExePath && existsSync(expectedDistExePath) && expectedVersion) {
    const expectedDir = path.dirname(expectedDistExePath);
    const expectedZip = `${expectedDir}-win-x64.zip`;
    return {
      exePath: expectedDistExePath,
      exeVersion: expectedVersion,
      bundleDir: expectedDir,
      bundleVersion: expectedVersion,
      zipPath: existsSync(expectedZip) ? expectedZip : null,
      sourceTargetKind: 'dist',
      expectedVersion,
      expectedDistExePath,
    };
  }

  if (runnableDistExe) {
    return {
      exePath: runnableDistExe,
      exeVersion: runnableDistVersion,
      bundleDir,
      bundleVersion,
      zipPath,
      sourceTargetKind: 'dist',
      expectedVersion,
      expectedDistExePath,
    };
  }

  const releaseExe = path.join(root, 'native-slint', 'target', 'release', 'agent-fleet-slint.exe');
  if (existsSync(releaseExe)) {
    return {
      exePath: releaseExe,
      exeVersion: null,
      bundleDir,
      bundleVersion,
      zipPath,
      sourceTargetKind: 'target/release',
      expectedVersion,
      expectedDistExePath,
    };
  }
  const debugExe = path.join(root, 'native-slint', 'target', 'debug', 'agent-fleet-slint.exe');
  if (existsSync(debugExe)) {
    return {
      exePath: debugExe,
      exeVersion: null,
      bundleDir,
      bundleVersion,
      zipPath,
      sourceTargetKind: 'target/debug',
      expectedVersion,
      expectedDistExePath,
    };
  }
  return {
    exePath: null,
    exeVersion: null,
    bundleDir,
    bundleVersion,
    zipPath,
    sourceTargetKind: null,
    expectedVersion,
    expectedDistExePath,
  };
}

async function setupIsolatedMockHome(spikeRoot: string): Promise<{
  dshHome: string;
  workspace: string;
  externalTmp: string;
  requestsFile: string;
  prefFile: string;
  prefBefore: string;
}> {
  const dshHome = path.join(spikeRoot, 'dsh');
  const workspace = path.join(spikeRoot, 'workspace có dấu cách');
  const externalTmp = path.join(spikeRoot, 'external-tmp');
  const profile = path.join(dshHome, 'profiles', 'headless');
  const prefDir = path.join(dshHome, 'dsh-chat');
  const requestsFile = path.join(spikeRoot, 'requests.jsonl');
  await mkdir(profile, { recursive: true });
  await mkdir(workspace, { recursive: true });
  await mkdir(externalTmp, { recursive: true });
  await mkdir(prefDir, { recursive: true });

  await writeFile(
    path.join(profile, 'package.json'),
    JSON.stringify({
      name: 'dsh-profile-headless',
      private: true,
      dsh: { profile: { bundles: ['@deepseek-ai/dsh-base', '@deepseek-ai/dsh-headless'] } },
    }),
    'utf8',
  );
  const mockProvider = path.join(root, 'plugins', 'dsh-chat', 'test', 'mock-provider.mjs').replaceAll('\\', '/');
  await writeFile(
    path.join(profile, 'cordis.patch.yml'),
    [
      '- insert:',
      '    - id: chat-test-provider',
      `      name: ${JSON.stringify(mockProvider)}`,
      '- id: agent-default-model',
      '  config:',
      '    provider: local-test',
      '    model: fast',
      '- id: session-title-llm',
      '  disabled: true',
      '',
    ].join('\n'),
    'utf8',
  );
  const prefFile = path.join(prefDir, 'headless.json');
  const prefBefore = JSON.stringify({ model: 'local-test/fast' });
  await writeFile(prefFile, prefBefore, 'utf8');
  return { dshHome, workspace, externalTmp, requestsFile, prefFile, prefBefore };
}

function normalizeSmokeJsonl(
  rawLines: string[],
  replacements: Array<[string, string]>,
): string[] {
  const sessionIds = new Map<string, string>();
  const stepIds = new Map<string, string>();
  const mapSession = (id: string): string => {
    let mapped = sessionIds.get(id);
    if (!mapped) {
      mapped = `session-p1-smoke-${sessionIds.size + 1}`;
      sessionIds.set(id, mapped);
    }
    return mapped;
  };
  const mapStep = (id: string): string => {
    let mapped = stepIds.get(id);
    if (!mapped) {
      mapped = `step-p1-smoke-${stepIds.size + 1}`;
      stepIds.set(id, mapped);
    }
    return mapped;
  };
  const scrub = (value: unknown, key = ''): unknown => {
    if (value === null || value === undefined) return value;
    if (Array.isArray(value)) return value.map(v => scrub(v));
    if (typeof value === 'object') {
      return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, scrub(v, k)]));
    }
    if (typeof value !== 'string') return value;
    if (key === 'sessionId') return mapSession(value);
    if (key === 'stepId') return mapStep(value);
    let out = sanitizePaths(value, replacements);
    for (const [orig, norm] of sessionIds) out = out.replaceAll(orig, norm);
    for (const [orig, norm] of stepIds) out = out.replaceAll(orig, norm);
    return out;
  };
  return rawLines.map(line => JSON.stringify(scrub(JSON.parse(line))));
}

async function runHeadlessMockPass(
  exe: string,
  entryMjs: string,
  installDir: string,
  modulesDir: string,
  spikeRoot: string,
  replacements: Array<[string, string]>,
) {
  const iso = await setupIsolatedMockHome(path.join(spikeRoot, 'headless-run'));
  const prompt = 'P1_SPIKE_LOCAL';
  const args = [
    entryMjs, 'run', '--install', installDir, '--json',
    '--permission', 'workspace-write', '--approval-policy', 'never',
    '--cwd', iso.workspace, '-',
  ];
  const env: NodeJS.ProcessEnv = {
    ...process.env,
    ELECTRON_RUN_AS_NODE: '1',
    DSH_CHAT_FLEET: '1',
    DSH_HOME: iso.dshHome,
    DSH_TEST_MODULES: modulesDir,
    DSH_TEST_REQUESTS: iso.requestsFile,
    DSH_TELEMETRY_DISABLED: '1',
    TMP: iso.externalTmp,
    TEMP: iso.externalTmp,
    TMPDIR: iso.externalTmp,
  };

  // Start a tiny persistent PowerShell sampler before spawning DSH so we can
  // capture active WorkingSet64/PrivateMemorySize64 samples during the ~1.3s run.
  const samplerScript = [
    '$ErrorActionPreference = "SilentlyContinue"',
    'while ($line = [Console]::In.ReadLine()) {',
    '  if ($line -eq "QUIT") { break }',
    '  $root = [int]$line',
    '  $all = Get-CimInstance Win32_Process | Select-Object ProcessId,ParentProcessId,Name',
    '  $ids = New-Object System.Collections.Generic.HashSet[int]',
    '  if ($all | Where-Object { [int]$_.ProcessId -eq $root }) { [void]$ids.Add($root) }',
    '  do { $added = $false; foreach ($r in $all) { if ($ids.Contains([int]$r.ParentProcessId) -and $ids.Add([int]$r.ProcessId)) { $added = $true } } } while ($added)',
    '  $ws = [int64]0; $priv = [int64]0; $cnt = 0',
    '  foreach ($id in $ids) {',
    '    $p = Get-Process -Id $id -ErrorAction SilentlyContinue',
    '    if ($p) { $ws += [int64]$p.WorkingSet64; $priv += [int64]$p.PrivateMemorySize64; $cnt++ }',
    '  }',
    '  [Console]::Out.WriteLine("$cnt,$ws,$priv")',
    '  [Console]::Out.Flush()',
    '}',
  ].join('; ');
  const sampler = spawn('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', samplerScript], {
    windowsHide: true,
    stdio: ['pipe', 'pipe', 'pipe'],
  });
  liveChildren.add(sampler);
  if (sampler.pid !== undefined) trackedChildPids.add(sampler.pid);

  // Warm up PowerShell once before timing DSH startup so startupMs reflects DSH itself.
  const samplerLines: string[] = [];
  let samplerBuf = '';
  const pendingReads: Array<(line: string | null) => void> = [];
  sampler.stdout?.on('data', (chunk: Buffer) => {
    samplerBuf += chunk.toString('utf8');
    const parts = samplerBuf.split(/\r?\n/);
    samplerBuf = parts.pop() ?? '';
    for (const part of parts) {
      if (!part.trim()) continue;
      const next = pendingReads.shift();
      if (next) next(part.trim());
      else samplerLines.push(part.trim());
    }
  });
  const readSampler = (timeoutMs = 5000): Promise<string | null> => {
    if (samplerLines.length > 0) return Promise.resolve(samplerLines.shift()!);
    return new Promise(resolve => {
      const t = setTimeout(() => resolve(null), timeoutMs);
      pendingReads.push(line => { clearTimeout(t); resolve(line); });
    });
  };
  sampler.stdin?.write(`${process.pid}\n`);
  await readSampler();

  const started = performance.now();
  const child = spawn(exe, args, {
    cwd: iso.workspace,
    env,
    windowsHide: true,
    stdio: ['pipe', 'pipe', 'pipe'],
  });
  liveChildren.add(child);
  if (child.pid === undefined) throw new Error('DSH headless bridge did not provide a PID');
  trackedChildPids.add(child.pid);

  child.stdin!.write(prompt, 'utf8');
  child.stdin!.end();

  const rawLines: string[] = [];
  const events: Array<{ atMs: number; record: Record<string, unknown> }> = [];
  let stdoutBuf = '';
  let stderr = '';
  let timeToSessionMs: number | null = null;
  let timeToModelMs: number | null = null;
  let timeToFirstTextMs: number | null = null;
  let timeToStepEndMs: number | null = null;
  let timeToFinalMs: number | null = null;

  child.stdout!.on('data', (chunk: Buffer) => {
    stdoutBuf += chunk.toString('utf8');
    const parts = stdoutBuf.split(/\r?\n/);
    stdoutBuf = parts.pop() ?? '';
    for (const part of parts) {
      const trimmed = part.trim();
      if (!trimmed) continue;
      const now = round(performance.now() - started, 1);
      rawLines.push(trimmed);
      const record = JSON.parse(trimmed) as Record<string, unknown>;
      events.push({ atMs: now, record });
      if (record.type === 'session' && timeToSessionMs === null) timeToSessionMs = now;
      if (record.type === 'model' && timeToModelMs === null) timeToModelMs = now;
      if (record.type === 'text' && timeToFirstTextMs === null) timeToFirstTextMs = now;
      if (record.type === 'step_end' && timeToStepEndMs === null) timeToStepEndMs = now;
      if (record.type === 'final' && timeToFinalMs === null) timeToFinalMs = now;
    }
  });
  child.stderr!.on('data', (chunk: Buffer) => {
    stderr += chunk.toString('utf8');
  });

  const activeSamples: Array<{ tMs: number; processCount: number; workingSetBytes: number; privateBytes: number }> = [];
  let exited = false;
  const exitPromise = new Promise<number>(resolve => {
    child.once('exit', code => {
      exited = true;
      resolve(code ?? 1);
    });
  });

  while (!exited && performance.now() - started < 60_000) {
    sampler.stdin?.write(`${child.pid}\n`);
    const row = await readSampler(1000);
    if (row) {
      const [cnt, ws, priv] = row.split(',').map(Number);
      if (cnt && cnt > 0) {
        activeSamples.push({
          tMs: round(performance.now() - started, 0),
          processCount: cnt,
          workingSetBytes: ws!,
          privateBytes: priv!,
        });
      }
    }
    if (!exited) await delay(80);
  }

  const exitCode = await exitPromise;
  const exitDurationMs = round(performance.now() - started, 1);
  liveChildren.delete(child);

  try {
    sampler.stdin?.write('QUIT\n');
    sampler.stdin?.end();
  } catch { /* ignore */ }
  await delay(150);
  if (sampler.exitCode === null && sampler.pid !== undefined) await taskkill(sampler.pid);
  liveChildren.delete(sampler);

  if (stdoutBuf.trim()) {
    const trimmed = stdoutBuf.trim();
    rawLines.push(trimmed);
    events.push({ atMs: exitDurationMs, record: JSON.parse(trimmed) as Record<string, unknown> });
  }

  assert.equal(exitCode, 0, `Headless run failed (${exitCode}): ${redactSecrets(stderr)}`);
  assert.equal(stderr.trim(), '', `Expected empty stderr, got: ${redactSecrets(stderr)}`);

  const types = events.map(e => String(e.record.type));
  for (const required of ['session', 'model', 'text', 'step_end', 'final']) {
    assert.ok(types.includes(required), `Missing ${required} JSONL line; got ${types.join(', ')}`);
  }

  const prefAfter = await readFile(iso.prefFile, 'utf8');
  assert.equal(prefAfter, iso.prefBefore, 'DSH_CHAT_FLEET=1 must leave headless.json unchanged');

  const reqLines = (await readFile(iso.requestsFile, 'utf8'))
    .trim()
    .split(/\r?\n/)
    .filter(Boolean)
    .map(l => JSON.parse(l) as { model: string; prompt: string });
  assert.deepEqual(reqLines, [{ model: 'fast', prompt }]);

  // S3: Verify Fleet's DSH adapter parser against the real captured JSONL.
  const parser = createDshParser('local-test/fast');
  const parsedEvents = rawLines.flatMap(l => parser(l, 'stdout'));
  const sessions = parsedEvents.filter(e => e.kind === 'session');
  const messages = parsedEvents.filter(e => e.kind === 'message');
  const usages = parsedEvents.filter(e => e.kind === 'usage');
  const errors = parsedEvents.filter(e => e.kind === 'error');
  assert.equal(sessions.length, 1);
  assert.equal(messages.length, 1);
  assert.equal(messages[0]!.kind === 'message' ? messages[0]!.text : '', `LOCAL fast: ${prompt}`);
  assert.equal(usages.length, 1);
  assert.equal(errors.length, 0);

  const normalizedLines = normalizeSmokeJsonl(rawLines, [
    ...replacements,
    [iso.workspace, '<cwd>'],
    [iso.dshHome, '<dsh-home>'],
    [iso.externalTmp, '<tmp>'],
  ]);
  for (const line of normalizedLines) assertNoSecrets(line, 'dsh-real-smoke.jsonl');

  return {
    exitCode,
    durationMs: exitDurationMs,
    timeToSessionMs,
    timeToModelMs,
    timeToFirstTextMs,
    timeToStepEndMs,
    timeToFinalMs,
    lineCount: rawLines.length,
    eventTypes: types,
    mockRequestsRecorded: reqLines.length,
    preferencesUnchanged: true,
    s3ParserCounts: {
      totalInputLines: rawLines.length,
      fleetEvents: parsedEvents.length,
      session: sessions.length,
      message: messages.length,
      usage: usages.length,
      error: errors.length,
      raw: parsedEvents.filter(e => e.kind === 'raw').length,
    },
    activeTreeSamples: activeSamples,
    activeWorkingSetBytes: summarize(activeSamples.map(s => s.workingSetBytes), 0),
    activePrivateBytes: summarize(activeSamples.map(s => s.privateBytes), 0),
    normalizedLines,
  };
}

async function runIpcCapturePass(
  launch: { bin: string; modules: string; args: string[] },
  spikeRoot: string,
  operation: 'run' | 'models',
  replacements: Array<[string, string]>,
) {
  const iso = await setupIsolatedMockHome(path.join(spikeRoot, `ipc-${operation}`));
  const overlayFile = path.join(iso.dshHome, 'overlay.yml');
  const pluginPath = path.join(root, 'plugins', 'dsh-chat', 'src', 'plugin.mjs');
  await writeFile(overlayFile, makeOverlay(pluginPath, { permission: 'workspace-write', approvalPolicy: 'never' }), 'utf8');

  const runtimeOptions = {
    profile: 'headless',
    permission: 'workspace-write',
    approvalPolicy: 'never',
    operation,
    noninteractive: true,
    fleet: true,
    version: '0.3.0',
  };
  const started = performance.now();
  const child = spawn(launch.bin, [...launch.args, '--profile', 'headless', '--patch', overlayFile], {
    cwd: iso.workspace,
    env: {
      ...process.env,
      ELECTRON_RUN_AS_NODE: '1',
      DSH_CHAT_OPTIONS: JSON.stringify(runtimeOptions),
      DSH_HOME: iso.dshHome,
      DSH_TEST_MODULES: launch.modules,
      DSH_TELEMETRY_DISABLED: '1',
      TMP: iso.externalTmp,
      TEMP: iso.externalTmp,
      TMPDIR: iso.externalTmp,
    },
    stdio: ['pipe', 'pipe', 'pipe', 'ipc'],
    windowsHide: true,
  });
  liveChildren.add(child);
  if (child.pid !== undefined) trackedChildPids.add(child.pid);

  const frames: Array<Record<string, unknown>> = [];
  let stderr = '';
  child.stderr?.on('data', (chunk: Buffer) => { stderr += chunk.toString('utf8'); });
  child.stdout?.resume();

  child.on('message', (msg: unknown) => {
    const rec = (msg && typeof msg === 'object' ? msg : { raw: msg }) as Record<string, unknown>;
    const atMs = round(performance.now() - started, 1);
    if (rec.type === 'state') {
      const state = (rec.state ?? {}) as Record<string, unknown>;
      frames.push({
        atMs,
        dir: 'child->bridge',
        type: 'state',
        status: state.status ?? null,
        hasSessionId: typeof state.sessionId === 'string' && state.sessionId.length > 0,
        selection: state.selection ?? null,
        stateKeys: Object.keys(state),
      });
    } else if (rec.type === 'listing') {
      const data = (rec.data ?? {}) as { items?: Array<{ id?: string }>; warning?: string };
      frames.push({
        atMs,
        dir: 'child->bridge',
        type: 'listing',
        itemCount: Array.isArray(data.items) ? data.items.length : 0,
        sampleIds: Array.isArray(data.items) ? data.items.slice(0, 4).map(i => i.id) : [],
        warning: data.warning ?? '',
      });
    } else if (rec.type === 'final') {
      const result = (rec.result ?? {}) as Record<string, unknown>;
      frames.push({
        atMs,
        dir: 'child->bridge',
        type: 'final',
        resultKeys: Object.keys(result),
        modelShape: result.model && typeof result.model === 'object' ? Object.keys(result.model as object) : typeof result.model,
        finishReason: result.finishReason ?? null,
        usage: result.usage ?? null,
      });
    } else if (rec.type === 'event') {
      const ev = (rec.event ?? {}) as Record<string, unknown>;
      frames.push({
        atMs,
        dir: 'child->bridge',
        type: 'event',
        eventType: ev.type ?? null,
        eventKeys: Object.keys(ev),
      });
    } else {
      frames.push({ atMs, dir: 'child->bridge', type: rec.type ?? 'unknown' });
    }

    if (rec.type === 'ready' && operation === 'run') {
      const bootstrap = { type: 'bootstrap', prompt: 'P1_SPIKE_LOCAL', files: [] };
      frames.push({ atMs: round(performance.now() - started, 1), dir: 'bridge->child', type: 'bootstrap', keys: ['type', 'prompt', 'files'] });
      child.send(bootstrap);
    }
  });

  const exitCode = await new Promise<number>((resolve, reject) => {
    const timer = setTimeout(() => {
      if (child.pid !== undefined) void taskkill(child.pid);
      reject(new Error(`IPC ${operation} timed out after 45s`));
    }, 45_000);
    child.once('exit', code => { clearTimeout(timer); resolve(code ?? 1); });
  });
  liveChildren.delete(child);

  assert.equal(exitCode, 0, `IPC ${operation} failed (${exitCode}): ${sanitizePaths(stderr, replacements)}`);
  return {
    operation,
    exitCode,
    durationMs: round(performance.now() - started, 1),
    frameCount: frames.length,
    frames,
  };
}

function makeIdleBridgeScript(launch: { bin: string; modules: string; args: string[] }): string {
  return `
import { spawn } from 'node:child_process';
import fs from 'node:fs';
const opts = JSON.parse(process.env.DSH_SPIKE_BRIDGE_OPTS);
const child = spawn(${JSON.stringify(launch.bin)}, [...${JSON.stringify(launch.args)}, '--profile', 'headless', '--patch', opts.overlayFile], {
  cwd: opts.cwd,
  env: { ...process.env, ELECTRON_RUN_AS_NODE: '1', DSH_CHAT_OPTIONS: JSON.stringify(opts.runtimeOptions) },
  stdio: ['pipe', 'pipe', 'pipe', 'ipc'],
  windowsHide: true,
});
let sentBootstrap = false;
let idleEmitted = false;
child.on('message', m => {
  if (m?.type === 'ready' && !sentBootstrap) {
    sentBootstrap = true;
    child.send({ type: 'bootstrap', prompt: 'P1_SPIKE_LOCAL', files: [] });
  }
  if (m?.type === 'state' && sentBootstrap && m.state?.status === 'idle' && !idleEmitted && Array.isArray(m.state?.messages) && m.state.messages.some(x => x.role === 'assistant')) {
    idleEmitted = true;
    process.stdout.write(JSON.stringify({ ready: true, parentPid: process.pid, childPid: child.pid }) + '\\n');
  }
});
child.once('exit', code => process.exit(code ?? 0));
let buf = '';
process.stdin.on('data', chunk => {
  buf += chunk.toString('utf8');
  if (buf.includes('SHUTDOWN')) {
    if (child.connected) child.send({ type: 'shutdown' });
  }
});
`;
}

async function runIdleAndCrashProbes(
  launch: { bin: string; modules: string; args: string[] },
  spikeRoot: string,
  idleSec: number,
) {
  // 1) Idle RAM & CPU probe on the 2-process DeepSeek Harness.exe tree (bridge + runtime)
  const isoIdle = await setupIsolatedMockHome(path.join(spikeRoot, 'idle-tree'));
  const overlayIdle = path.join(isoIdle.dshHome, 'overlay.yml');
  const bridgeScriptIdle = path.join(isoIdle.dshHome, 'idle-bridge.mjs');
  const pluginPath = path.join(root, 'plugins', 'dsh-chat', 'src', 'plugin.mjs');
  await writeFile(overlayIdle, makeOverlay(pluginPath, { permission: 'workspace-write', approvalPolicy: 'never' }), 'utf8');
  await writeFile(bridgeScriptIdle, makeIdleBridgeScript(launch), 'utf8');

  const runtimeOpts = {
    profile: 'headless',
    permission: 'workspace-write',
    approvalPolicy: 'never',
    operation: 'chat',
    noninteractive: false,
    fleet: true,
    version: '0.3.0',
  };
  const bridgeEnv: NodeJS.ProcessEnv = {
    ...process.env,
    ELECTRON_RUN_AS_NODE: '1',
    DSH_HOME: isoIdle.dshHome,
    DSH_TEST_MODULES: launch.modules,
    DSH_TELEMETRY_DISABLED: '1',
    TMP: isoIdle.externalTmp,
    TEMP: isoIdle.externalTmp,
    TMPDIR: isoIdle.externalTmp,
    DSH_SPIKE_BRIDGE_OPTS: JSON.stringify({
      overlayFile: overlayIdle,
      cwd: isoIdle.workspace,
      runtimeOptions: runtimeOpts,
    }),
  };

  const spawnIdleBridge = (scriptFile: string, env: NodeJS.ProcessEnv, cwd: string) => {
    const child = spawn(launch.bin, [scriptFile], { cwd, env, windowsHide: true, stdio: ['pipe', 'pipe', 'pipe'] });
    liveChildren.add(child);
    if (child.pid !== undefined) trackedChildPids.add(child.pid);
    const readyPromise = new Promise<{ parentPid: number; childPid: number }>((resolve, reject) => {
      let out = '';
      let err = '';
      const timer = setTimeout(() => reject(new Error(`Idle bridge timed out (${err.slice(0, 300)})`)), 30_000);
      child.stdout?.on('data', (c: Buffer) => {
        out += c.toString('utf8');
        for (const line of out.split(/\r?\n/)) {
          if (!line.trim()) continue;
          try {
            const parsed = JSON.parse(line) as { ready?: boolean; parentPid?: number; childPid?: number };
            if (parsed.ready && parsed.parentPid && parsed.childPid) {
              clearTimeout(timer);
              resolve({ parentPid: parsed.parentPid, childPid: parsed.childPid });
              return;
            }
          } catch { /* wait for full line */ }
        }
      });
      child.stderr?.on('data', (c: Buffer) => { err += c.toString('utf8'); });
      child.once('exit', code => {
        clearTimeout(timer);
        reject(new Error(`Idle bridge exited early (${code}): ${err.slice(0, 300)}`));
      });
    });
    return { child, readyPromise };
  };

  const idleProc = spawnIdleBridge(bridgeScriptIdle, bridgeEnv, isoIdle.workspace);
  let idlePids: { parentPid: number; childPid: number } | null = null;
  const idleSamples: TreeSample[] = [];
  let gracefulExitCode: number | null = null;
  let gracefulGone = false;

  try {
    idlePids = await idleProc.readyPromise;
    trackedChildPids.add(idlePids.parentPid);
    trackedChildPids.add(idlePids.childPid);

    const prevCpu = new Map<number, number>();
    let prevAt: number | null = null;
    const sampleStart = performance.now();
    const deadline = sampleStart + Math.max(0, idleSec) * 1000;
    const cpus = os.availableParallelism();

    for (;;) {
      const now = performance.now();
      const table = await queryProcessTable();
      const rows = collectDescendantRows(table, idlePids.parentPid);
      let ws = 0;
      let priv = 0;
      let cpuDelta = 0;
      for (const r of rows) {
        ws += r.workingSetBytes;
        priv += r.privateBytes;
        const old = prevCpu.get(r.pid);
        prevCpu.set(r.pid, r.cpu100ns);
        if (old !== undefined) cpuDelta += Math.max(0, r.cpu100ns - old);
      }
      const elapsedMs = prevAt === null ? 0 : now - prevAt;
      prevAt = now;
      const cpuPct = elapsedMs > 0
        ? round(Math.min(100, Math.max(0, cpuDelta / 1e7 / (elapsedMs / 1000) / cpus * 100)), 3)
        : null;
      idleSamples.push({
        tMs: round(now - sampleStart, 0),
        processCount: rows.length,
        pids: rows.map(r => r.pid),
        workingSetBytes: ws,
        privateBytes: priv,
        cpuPct,
      });
      const remaining = deadline - performance.now();
      if (remaining <= 0) break;
      await delay(Math.min(2000, remaining));
    }

    const exitWait = new Promise<number>(resolve => {
      idleProc.child.once('exit', code => resolve(code ?? 1));
    });
    idleProc.child.stdin?.write('SHUTDOWN\n');
    idleProc.child.stdin?.end();
    gracefulExitCode = await Promise.race([
      exitWait,
      delay(15_000).then(() => -1),
    ]);
    if (gracefulExitCode === -1) {
      await taskkill(idlePids.parentPid, true);
    }
    gracefulGone = await waitPidsDead([idlePids.parentPid, idlePids.childPid], 10_000);
  } finally {
    if (idlePids) {
      if (isPidAlive(idlePids.parentPid)) await taskkill(idlePids.parentPid, true);
      if (isPidAlive(idlePids.childPid)) await taskkill(idlePids.childPid, true);
    }
    liveChildren.delete(idleProc.child);
  }

  // 2) S4 crash/cleanup probe: verify abrupt tree termination kills both parent bridge and child runtime
  const isoCrash = await setupIsolatedMockHome(path.join(spikeRoot, 'crash-tree'));
  const overlayCrash = path.join(isoCrash.dshHome, 'overlay.yml');
  const bridgeScriptCrash = path.join(isoCrash.dshHome, 'idle-bridge.mjs');
  await writeFile(overlayCrash, makeOverlay(pluginPath, { permission: 'workspace-write', approvalPolicy: 'never' }), 'utf8');
  await writeFile(bridgeScriptCrash, makeIdleBridgeScript(launch), 'utf8');
  const crashEnv: NodeJS.ProcessEnv = {
    ...process.env,
    ELECTRON_RUN_AS_NODE: '1',
    DSH_HOME: isoCrash.dshHome,
    DSH_TEST_MODULES: launch.modules,
    DSH_TELEMETRY_DISABLED: '1',
    TMP: isoCrash.externalTmp,
    TEMP: isoCrash.externalTmp,
    TMPDIR: isoCrash.externalTmp,
    DSH_SPIKE_BRIDGE_OPTS: JSON.stringify({
      overlayFile: overlayCrash,
      cwd: isoCrash.workspace,
      runtimeOptions: runtimeOpts,
    }),
  };
  const crashProc = spawnIdleBridge(bridgeScriptCrash, crashEnv, isoCrash.workspace);
  let crashPids: { parentPid: number; childPid: number } | null = null;
  let aliveBeforeKill = false;
  let orphanFreeAfterKill = false;
  let cleanupDurationMs = 0;

  try {
    crashPids = await crashProc.readyPromise;
    trackedChildPids.add(crashPids.parentPid);
    trackedChildPids.add(crashPids.childPid);
    aliveBeforeKill = isPidAlive(crashPids.parentPid) && isPidAlive(crashPids.childPid);
    const killStart = performance.now();
    await taskkill(crashPids.parentPid, true);
    orphanFreeAfterKill = await waitPidsDead([crashPids.parentPid, crashPids.childPid], 10_000);
    cleanupDurationMs = round(performance.now() - killStart, 1);
  } finally {
    if (crashPids) {
      if (isPidAlive(crashPids.parentPid)) await taskkill(crashPids.parentPid, true);
      if (isPidAlive(crashPids.childPid)) await taskkill(crashPids.childPid, true);
    }
    liveChildren.delete(crashProc.child);
  }

  assert.equal(gracefulExitCode, 0, `Graceful IPC shutdown exited ${gracefulExitCode}`);
  assert.equal(gracefulGone, true, 'Processes remained alive after graceful IPC shutdown');
  assert.equal(aliveBeforeKill, true, 'Crash probe bridge+runtime were not alive before kill');
  assert.equal(orphanFreeAfterKill, true, 'Orphan process survived crash cleanup');

  const cpuSamples = idleSamples.flatMap(s => s.cpuPct === null ? [] : [s.cpuPct]);
  const wsStats = summarize(idleSamples.map(s => s.workingSetBytes), 0);
  const privStats = summarize(idleSamples.map(s => s.privateBytes), 0);
  const cpuStats = summarize(cpuSamples, 3);

  return {
    idle: {
      secondsRequested: idleSec,
      sampleCount: idleSamples.length,
      processCount: summarize(idleSamples.map(s => s.processCount), 2),
      workingSetBytes: wsStats,
      workingSetMiB: {
        median: wsStats.median === null ? null : round(wsStats.median / MiB, 2),
        p95: wsStats.p95 === null ? null : round(wsStats.p95 / MiB, 2),
        max: wsStats.max === null ? null : round(wsStats.max / MiB, 2),
      },
      privateBytes: privStats,
      privateMiB: {
        median: privStats.median === null ? null : round(privStats.median / MiB, 2),
        p95: privStats.p95 === null ? null : round(privStats.p95 / MiB, 2),
        max: privStats.max === null ? null : round(privStats.max / MiB, 2),
      },
      cpuPct: cpuStats,
      gracefulShutdownExitCode: gracefulExitCode,
      gracefulShutdownOrphanFree: gracefulGone,
      samples: idleSamples.map(({ tMs, processCount, workingSetBytes, privateBytes, cpuPct }) => ({
        tMs, processCount, workingSetBytes, privateBytes, cpuPct,
      })),
    },
    crashCleanup: {
      aliveBeforeKill,
      orphanFreeAfterKill,
      cleanupDurationMs,
      processesVerifiedKilled: 2,
    },
  };
}

async function main(argv: string[]): Promise<number> {
  let opts: CliOptions;
  try {
    opts = parseArgs(argv);
  } catch (err) {
    console.error(`Invalid arguments: ${err instanceof Error ? err.message : String(err)}`);
    usage();
    return 2;
  }
  if (opts.help) {
    usage();
    return 0;
  }

  const launch = resolveLaunch(opts.install ? { install: opts.install } : {});
  const installDir = path.dirname(launch.bin);
  const entryMjs = path.join(root, 'plugins', 'dsh-chat', 'bin', 'dsh-chat.mjs');
  const cliJs = path.join(installDir, 'resources', 'app.asar', 'dsh', 'node_modules', '@deepseek-ai', 'dsh-desktop-host', 'lib', 'cli.js');
  const replacements: Array<[string, string]> = [
    [root, '<repo>'],
    [installDir, '<dsh-install>'],
    [os.homedir(), '<home>'],
  ];

  await mkdir(tmpParent, { recursive: true });
  const spikeRoot = await mkdtemp(path.join(tmpParent, 'renew-p1-spike-'));

  try {
    // ── S1: 4 Read-only probes ──────────────────────────────────────────────
    const probe1 = await execFileAsync(launch.bin, ['--expose-internals', cliJs, '-V'], {
      env: { ...process.env, ELECTRON_RUN_AS_NODE: '1' },
    });
    assert.equal(probe1.exitCode, 0, `native -V failed: ${probe1.stderr}`);
    const runtimeVersion = probe1.stdout.trim();
    assert.ok(['0.2.2-rc.1', '0.2.2-rc.2'].includes(runtimeVersion), `Unexpected DSH runtime version: ${runtimeVersion}`);

    const checkRuns: Array<{ durationMs: number; exitCode: number; stdout: string }> = [];
    for (let i = 0; i < opts.checkRuns; i++) {
      const r = await execFileAsync(launch.bin, [entryMjs, '--install', installDir, '--check'], {
        env: { ...process.env, ELECTRON_RUN_AS_NODE: '1' },
      });
      assert.equal(r.exitCode, 0, `--check failed: ${r.stderr}`);
      assert.match(r.stdout, /DSH Chat 0\.3\.0/);
      assert.match(r.stdout, /Runtime:\s*0\.2\.2-rc\.[12]/);
      checkRuns.push({ durationMs: r.durationMs, exitCode: r.exitCode, stdout: sanitizePaths(r.stdout.trim(), replacements) });
    }
    const checkDurations = checkRuns.map(r => r.durationMs);

    const probe3 = await execFileAsync(launch.bin, [entryMjs, 'models', '--install', installDir, '--json'], {
      env: { ...process.env, ELECTRON_RUN_AS_NODE: '1', DSH_CHAT_FLEET: '1' },
      timeout: 45_000,
    });
    assert.equal(probe3.exitCode, 0, `models --json failed: ${redactSecrets(probe3.stderr)}`);
    const modelLines = probe3.stdout.trim().split(/\r?\n/).filter(Boolean);
    assert.equal(modelLines.length, 1, `Expected single JSON line from models --json, got ${modelLines.length}`);
    const catalog = JSON.parse(modelLines[0]!) as {
      items?: Array<{
        id: string;
        label?: string;
        provider?: string;
        model?: string;
        reasoningLevels?: string[];
        reasoningDefault?: string;
        favorite?: boolean;
      }>;
      warning?: string;
    };
    assert.ok(Array.isArray(catalog.items) && catalog.items.length > 0, 'Expected non-empty models catalog');
    const providers = [...new Set(catalog.items.map(i => i.provider).filter((x): x is string => Boolean(x)))].sort();
    const reasoningLevelsUnion = [...new Set(catalog.items.flatMap(i => i.reasoningLevels ?? []))];
    const reasoningDefaultsUnion = [...new Set(catalog.items.map(i => i.reasoningDefault).filter((x): x is string => Boolean(x)))];

    const probe4 = await execFileAsync(launch.bin, [entryMjs, '--install', installDir, '-V'], {
      env: { ...process.env, ELECTRON_RUN_AS_NODE: '1' },
    });
    assert.notEqual(probe4.exitCode, 0, 'F1 trap unexpectedly exited 0');
    assert.match(probe4.stderr, /Unknown option: -V/);

    // ── S2 & S3: Local mock-provider run + real IPC frames + idle RAM/CPU ──
    const headlessRun = await runHeadlessMockPass(launch.bin, entryMjs, installDir, launch.modules, spikeRoot, replacements);
    const ipcRun = await runIpcCapturePass(launch, spikeRoot, 'run', replacements);
    const ipcModels = await runIpcCapturePass(launch, spikeRoot, 'models', replacements);
    const idleAndCrash = await runIdleAndCrashProbes(launch, spikeRoot, opts.idleSec);

    // ── S4 & §10: Sizes + optional Slint --local-pty-smoke ───────────────────
    const dshChatDir = path.join(root, 'plugins', 'dsh-chat');
    const dshChatTotal = await directoryStats(dshChatDir);
    const dshChatRuntime = await dshChatRuntimeSize(dshChatDir);
    const dshInstallSize = await directoryStats(installDir);
    const expectedSlintVersion = await readNativeSlintCargoVersion();
    const slint = resolveSlintArtifacts(opts.slintBin, expectedSlintVersion);
    const slintExeBytes = slint.exePath ? (await stat(slint.exePath)).size : null;
    const slintBundleStats = slint.bundleDir ? await directoryStats(slint.bundleDir) : null;
    const slintZipBytes = slint.zipPath ? (await stat(slint.zipPath)).size : null;

    let localPtySmoke: Record<string, unknown> = {
      status: 'binary_not_found',
      expectedDistExe: slint.expectedDistExePath ? path.relative(root, slint.expectedDistExePath) : null,
      latestDistBundleVersion: slint.bundleVersion,
    };
    if (slint.exePath) {
      try {
        const ptyRes = await execFileAsync(slint.exePath, ['--local-pty-smoke'], { timeout: 20_000 });
        const combined = `${ptyRes.stdout}\n${ptyRes.stderr}`.trim();
        if (ptyRes.exitCode === 0 && combined.includes('LOCAL CONPTY SMOKE OK')) {
          localPtySmoke = {
            status: 'passed',
            exe: path.relative(root, slint.exePath),
            sourceTargetKind: slint.sourceTargetKind,
            bundleVersion: slint.exeVersion,
            durationMs: ptyRes.durationMs,
            exitCode: ptyRes.exitCode,
            output: sanitizePaths(ptyRes.stdout.trim(), replacements),
          };
        } else {
          const isLowIlTarget = ptyRes.exitCode === 3221225794
            && (slint.sourceTargetKind === 'target/release' || slint.sourceTargetKind === 'target/debug');
          localPtySmoke = {
            status: 'unsupported_or_failed',
            exe: path.relative(root, slint.exePath),
            sourceTargetKind: slint.sourceTargetKind,
            durationMs: ptyRes.durationMs,
            exitCode: ptyRes.exitCode,
            output: sanitizePaths(combined.slice(0, 400), replacements),
            ...(isLowIlTarget
              ? {
                  note: 'Exit 3221225794 (0xC0000142) from Low-IL native-slint/target; package Medium-IL dist/AgentFleetSlint-0.1.2 or pass --slint-bin.',
                }
              : {}),
          };
        }
      } catch (err) {
        localPtySmoke = {
          status: 'unsupported_or_failed',
          exe: path.relative(root, slint.exePath),
          sourceTargetKind: slint.sourceTargetKind,
          error: sanitizePaths(err instanceof Error ? err.message : String(err), replacements),
        };
      }
    }

    const combinedUnpackedBytes = slintBundleStats ? slintBundleStats.bytes + dshChatRuntime.bytes : null;
    const gitHeadRes = await execFileAsync('git', ['rev-parse', 'HEAD']);
    const pkgVersion = JSON.parse(await readFile(path.join(root, 'package.json'), 'utf8')).version as string;
    const dshChatPkgVersion = JSON.parse(await readFile(path.join(dshChatDir, 'package.json'), 'utf8')).version as string;

    const metrics = {
      formatVersion: 1,
      measuredAt: new Date().toISOString(),
      gitHead: gitHeadRes.exitCode === 0 ? gitHeadRes.stdout.trim() : null,
      packageVersion: pkgVersion,
      machine: {
        platform: process.platform,
        arch: process.arch,
        os: `${os.type()} ${os.release()}`,
        version: os.version(),
        cpu: os.cpus()[0]?.model ?? null,
        logicalCpus: os.availableParallelism(),
        totalRamBytes: os.totalmem(),
        node: process.versions.node,
      },
      install: {
        dshInstallPath: '<localappdata>\\Programs\\DeepSeek Harness',
        runtimeVersion,
        dshChatVersion: dshChatPkgVersion,
        carrierMode: 'DeepSeek Harness.exe with ELECTRON_RUN_AS_NODE=1',
      },
      s1: {
        status: 'passed',
        nativeVersion: {
          exitCode: probe1.exitCode,
          durationMs: probe1.durationMs,
          stdout: runtimeVersion,
        },
        bridgeCheck: {
          exitCode: checkRuns[0]!.exitCode,
          firstRunMs: checkDurations[0]!,
          runsMs: checkDurations,
          stats: summarize(checkDurations, 1),
          stdout: checkRuns[0]!.stdout,
        },
        modelsJson: {
          exitCode: probe3.exitCode,
          durationMs: probe3.durationMs,
          singleJsonLine: true,
          modelCount: catalog.items.length,
          providers,
          freeModels: catalog.items.filter(i => i.id.endsWith(':free')).map(i => i.id),
          modelsWithReasoningLevels: catalog.items.filter(i => (i.reasoningLevels?.length ?? 0) > 0).length,
          modelsWithReasoningDefault: catalog.items.filter(i => Boolean(i.reasoningDefault)).length,
          reasoningLevelsUnion,
          reasoningDefaultsUnion,
          warning: catalog.warning ?? '',
          itemsSummary: catalog.items.map(i => ({
            id: i.id,
            label: i.label ?? i.id,
            provider: i.provider ?? null,
            model: i.model ?? null,
            reasoningLevels: i.reasoningLevels ?? [],
            reasoningDefault: i.reasoningDefault ?? null,
          })),
        },
        f1Trap: {
          exitCode: probe4.exitCode,
          durationMs: probe4.durationMs,
          stdout: probe4.stdout.trim(),
          stderr: sanitizePaths(probe4.stderr.trim(), replacements),
        },
      },
      s2: {
        status: 'passed',
        headlessRun: {
          exitCode: headlessRun.exitCode,
          durationMs: headlessRun.durationMs,
          timeToSessionMs: headlessRun.timeToSessionMs,
          timeToModelMs: headlessRun.timeToModelMs,
          timeToFirstTextMs: headlessRun.timeToFirstTextMs,
          timeToStepEndMs: headlessRun.timeToStepEndMs,
          timeToFinalMs: headlessRun.timeToFinalMs,
          lineCount: headlessRun.lineCount,
          eventTypes: headlessRun.eventTypes,
          mockRequestsRecorded: headlessRun.mockRequestsRecorded,
          upstreamCalls: 0,
          preferencesUnchanged: headlessRun.preferencesUnchanged,
          activeWorkingSetBytes: headlessRun.activeWorkingSetBytes,
          activePrivateBytes: headlessRun.activePrivateBytes,
          activeTreeSamples: headlessRun.activeTreeSamples,
        },
        ipcCapture: {
          run: ipcRun,
          models: ipcModels,
        },
      },
      s3: {
        status: 'passed',
        fixtureFile: DEFAULT_FIXTURE_REL,
        parserParity: headlessRun.s3ParserCounts,
      },
      s4: {
        status: 'passed',
        dshCrashCleanup: idleAndCrash.crashCleanup,
        localPtySmoke,
      },
      resources: {
        idleProbe: idleAndCrash.idle,
        sizes: {
          pluginsDshChatTotalBytes: dshChatTotal.bytes,
          pluginsDshChatTotalFiles: dshChatTotal.files,
          pluginsDshChatRuntimeBytes: dshChatRuntime.bytes,
          pluginsDshChatRuntimeFiles: dshChatRuntime.files,
          pluginsDshChatRuntimeMiB: round(dshChatRuntime.bytes / MiB, 3),
          slintExpectedVersion: expectedSlintVersion,
          slintBundleVersion: slint.bundleVersion,
          slintBundleMatchesExpected: expectedSlintVersion !== null && slint.bundleVersion === expectedSlintVersion,
          slintSourceTargetKind: slint.sourceTargetKind,
          slintBundleDir: slint.bundleDir ? path.relative(root, slint.bundleDir) : null,
          slintBundleBytes: slintBundleStats?.bytes ?? null,
          slintBundleMiB: slintBundleStats ? round(slintBundleStats.bytes / MiB, 2) : null,
          slintExePath: slint.exePath ? path.relative(root, slint.exePath) : null,
          slintExeBytes,
          slintExeMiB: slintExeBytes === null ? null : round(slintExeBytes / MiB, 2),
          slintZipBytes,
          slintZipMiB: slintZipBytes === null ? null : round(slintZipBytes / MiB, 2),
          combinedUnpackedBytes,
          combinedUnpackedMiB: combinedUnpackedBytes === null ? null : round(combinedUnpackedBytes / MiB, 2),
          targetUnpackedBytes: 80 * MiB,
          withinUnpackedTarget: combinedUnpackedBytes !== null ? combinedUnpackedBytes <= 80 * MiB : null,
          externalDshInstallBytes: dshInstallSize.bytes,
          externalDshInstallMiB: round(dshInstallSize.bytes / MiB, 2),
          externalDshInstallFiles: dshInstallSize.files,
          note: 'DeepSeek Harness Desktop (~1.05 GiB) is an external user-installed dependency; plugins/dsh-chat (~0.15 MiB) is the Fleet sidecar.',
        },
        targets: {
          idleAppRamMaxBytes: 200 * MiB,
          idleCpuMeanMaxPct: 1.0,
          unpackedMaxBytes: 80 * MiB,
        },
      },
      findings: [
        'DeepSeek Harness.exe is a Windows GUI-subsystem Electron binary: direct PowerShell invocation without piping returns immediately without waiting or populating $LASTEXITCODE; Rust Command (Stdio::piped) and Node spawnSync wait properly.',
        'Real IPC order in run mode: initial `state` arrives BEFORE `ready`, followed by `bootstrap`, working `state`, `event` (`text_delta`, `usage`, `text`, `step_end`), and `final`.',
        'Real JSONL stdout emits streaming `usage` BEFORE `step_end`, and `final.model` is an object `{provider, model}` while `{type:"model"}` and `step_end.model` use string `"provider/model"`. Parsers must ignore streaming `usage` and count only `step_end`/`status.phase=step_end` to avoid double-counting tokens.',
      ],
    };

    const metricsJson = JSON.stringify(metrics, null, 2) + '\n';
    assertNoSecrets(metricsJson, 'p1-spike-metrics.json');

    if (opts.write) {
      const fixturePath = path.join(root, DEFAULT_FIXTURE_REL);
      const metricsPath = path.join(root, DEFAULT_METRICS_REL);
      await mkdir(path.dirname(fixturePath), { recursive: true });
      await mkdir(path.dirname(metricsPath), { recursive: true });
      await writeFile(fixturePath, headlessRun.normalizedLines.join('\n') + '\n', 'utf8');
      await writeFile(metricsPath, metricsJson, 'utf8');
    }

    const privMed = idleAndCrash.idle.privateMiB.median ?? '?';
    const privP95 = idleAndCrash.idle.privateMiB.p95 ?? '?';
    const cpuMean = idleAndCrash.idle.cpuPct.mean ?? '?';
    console.log(
      `RENEW P1 SPIKE OK: runtime=${runtimeVersion}, models=${catalog.items.length} (${providers.length} providers), `
      + `check=${checkDurations[0]}ms, session=${headlessRun.timeToSessionMs}ms, final=${headlessRun.timeToFinalMs}ms, `
      + `idlePrivMed=${privMed} MiB (p95=${privP95} MiB), idleCpu=${cpuMean}%, `
      + `dshChat=${round(dshChatRuntime.bytes / MiB, 3)} MiB, slintPtySmoke=${localPtySmoke.status}`,
    );
    return 0;
  } finally {
    for (const child of liveChildren) {
      if (child.pid !== undefined && isPidAlive(child.pid)) await taskkill(child.pid, true);
    }
    for (const pid of trackedChildPids) {
      if (isPidAlive(pid)) await taskkill(pid, true);
    }
    await waitPidsDead([...trackedChildPids], 5000);
    await rm(spikeRoot, { recursive: true, force: true, maxRetries: 6, retryDelay: 200 });
  }
}

process.once('SIGINT', () => {
  void (async () => {
    for (const child of liveChildren) {
      if (child.pid !== undefined) await taskkill(child.pid, true);
    }
    for (const pid of trackedChildPids) {
      if (isPidAlive(pid)) await taskkill(pid, true);
    }
    process.exit(130);
  })();
});

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  process.exitCode = await main(process.argv.slice(2));
}
