/**
 * P6 Gate G3 Endurance Soak & Secret Redaction Harness (`--duration-min 10` / `480`).
 *
 * Runs continuous end-to-end cycles against `agent-fleet-core.exe` + `fleet.exe`
 * on an isolated `.tmp/renew soak <id>/` profile & git repository:
 *   plan/task creation (fake agent with synthetic secret canaries) ->
 *   WS event + log tail catch-up -> retry/continue -> merge/discard cleanup ->
 *   ConPTY terminal open/resize/input/close -> resource/queue sampling ->
 *   clean shutdown + `fleet db check` + core restart `recover()`.
 *
 * Scans all generated logs, connection history, CLI output and report JSON to
 * fail immediately on any `eyJ`/`sk-` or runtime token leakage.
 */
import assert from 'node:assert/strict';
import { execFile, spawn, type ChildProcess } from 'node:child_process';
import { type EventEmitter } from 'node:events';
import { existsSync, readdirSync } from 'node:fs';
import { mkdir, mkdtemp, readFile, readdir, stat, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import os from 'node:os';
import path from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';

type WsClient = EventEmitter & { send(data: string): void; close(): void; terminate(): void };
const WebSocket = createRequire(import.meta.url)('ws') as new (
  url: string,
  options?: { headers?: Record<string, string> },
) => WsClient;

const root = path.resolve(import.meta.dirname, '..');
const tmpRoot = path.join(root, '.tmp');
const MiB = 1024 * 1024;
const secrets = new Set<string>();
const liveChildren = new Set<ChildProcess>();

const SECRET_RE = /\b(?:sk-[A-Za-z0-9_-]{6,}|eyJ[A-Za-z0-9_.-]{10,})/g;
const PROCESS_QUERY = [
  '[Console]::OutputEncoding=[System.Text.Encoding]::UTF8;',
  'Get-CimInstance Win32_Process |',
  'Select-Object ProcessId,ParentProcessId,Name,WorkingSetSize,PrivatePageCount |',
  'ConvertTo-Json -Compress',
].join(' ');

interface Options {
  durationMin: number;
  restartEvery: number;
  cyclePauseMs: number;
  coreExe: string | null;
  cliExe: string | null;
  writeDoc: string | null;
  help: boolean;
}

interface ProcessRow {
  pid: number;
  parentPid: number;
  name: string;
  privateBytes: number;
  workingSetBytes: number;
}

interface MemorySample {
  cycle: number;
  elapsedMin: number;
  corePid: number;
  corePrivateBytes: number;
  coreWorkingSetBytes: number;
  treePrivateBytes: number;
  treeProcessCount: number;
  activeChildCount: number;
  obsCoreMemoryBytes: number | null;
}

interface CoreInstance {
  pid: number;
  baseUrl: string;
  token: string;
  instanceId: string;
  startupMs: number;
  stop: () => Promise<number>;
}

function usage(): void {
  console.log(`Usage: npx tsx scripts/renew-soak.mts [options]

  --duration-min <n>      endurance soak duration in minutes (default 10; 480 for 8-hour gate)
  --restart-every <n>     cycles between clean shutdown + db check + restart recover (default 5)
  --cycle-pause-ms <n>    pause between cycles in milliseconds (default 400)
  --core-exe <path>       explicit agent-fleet-core.exe (default: dist/ or target/)
  --cli-exe <path>        explicit fleet.exe (default: sibling of core-exe or dist/ or target/)
  --write-doc <path>      also write sanitized soak-report.json to a repo-relative path
  --help                  print this help and exit`);
}

function positiveNum(raw: string, flag: string, allowZero = false): number {
  const value = Number(raw);
  if (!Number.isFinite(value) || (allowZero ? value < 0 : value <= 0)) {
    throw new Error(`${flag} expects a ${allowZero ? 'non-negative' : 'positive'} number, got ${JSON.stringify(raw)}`);
  }
  return value;
}

function positiveInt(raw: string, flag: string, allowZero = false): number {
  const value = Number(raw);
  if (!Number.isInteger(value) || value < (allowZero ? 0 : 1)) {
    throw new Error(`${flag} expects a ${allowZero ? 'non-negative' : 'positive'} integer, got ${JSON.stringify(raw)}`);
  }
  return value;
}

function parseArgs(argv: string[]): Options {
  const options: Options = {
    durationMin: 10,
    restartEvery: 5,
    cyclePauseMs: 400,
    coreExe: null,
    cliExe: null,
    writeDoc: null,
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
      if (val === undefined) throw new Error(`${arg} needs a value`);
      return val;
    };
    switch (arg) {
      case '--duration-min': options.durationMin = positiveNum(nextVal(), '--duration-min'); break;
      case '--restart-every': options.restartEvery = positiveInt(nextVal(), '--restart-every'); break;
      case '--cycle-pause-ms': options.cyclePauseMs = positiveInt(nextVal(), '--cycle-pause-ms', true); break;
      case '--core-exe': options.coreExe = nextVal(); break;
      case '--cli-exe': options.cliExe = nextVal(); break;
      case '--write-doc': options.writeDoc = nextVal(); break;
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

function latestDistDir(): string | null {
  const dist = path.join(root, 'dist');
  if (!existsSync(dist)) return null;
  const pattern = /^AgentFleetSlint-(\d+\.\d+\.\d+)$/;
  const dirs = readdirSync(dist, { withFileTypes: true })
    .filter(e => e.isDirectory())
    .map(e => ({ name: e.name, ver: pattern.exec(e.name)?.[1] }))
    .filter((e): e is { name: string; ver: string } => e.ver !== undefined)
    .sort((a, b) => b.ver.localeCompare(a.ver, 'en', { numeric: true }));
  return dirs.length > 0 ? path.join(dist, dirs[0]!.name) : null;
}

function resolveCoreExe(explicit: string | null): string {
  if (explicit) {
    const resolved = path.resolve(root, explicit);
    if (!existsSync(resolved)) throw new Error(`--core-exe not found: ${resolved}`);
    return resolved;
  }
  const envBin = process.env.FLEET_RUST_CORE_BIN?.trim();
  const distDir = latestDistDir();
  const candidates = [
    ...(envBin ? [path.resolve(root, envBin)] : []),
    ...(distDir ? [path.join(distDir, 'agent-fleet-core.exe')] : []),
    path.join(root, '.tmp/rust-target/release/agent-fleet-core.exe'),
    path.join(root, '.tmp/rust-target/debug/agent-fleet-core.exe'),
    path.join(root, 'native-slint/target/release/agent-fleet-core.exe'),
    path.join(root, 'native-slint/target/debug/agent-fleet-core.exe'),
  ];
  const hit = candidates.find(c => existsSync(c));
  if (!hit) throw new Error(`agent-fleet-core.exe not found (${candidates.join(', ')})`);
  return hit;
}

function resolveCliExe(explicit: string | null, coreExe: string): string {
  if (explicit) {
    const resolved = path.resolve(root, explicit);
    if (!existsSync(resolved)) throw new Error(`--cli-exe not found: ${resolved}`);
    return resolved;
  }
  const envBin = process.env.FLEET_RUST_CLI_BIN?.trim();
  const distDir = latestDistDir();
  const candidates = [
    ...(envBin ? [path.resolve(root, envBin)] : []),
    path.join(path.dirname(coreExe), 'fleet.exe'),
    ...(distDir ? [path.join(distDir, 'fleet.exe')] : []),
    path.join(root, '.tmp/rust-target/release/fleet.exe'),
    path.join(root, '.tmp/rust-target/debug/fleet.exe'),
    path.join(root, 'native-slint/target/release/fleet.exe'),
    path.join(root, 'native-slint/target/debug/fleet.exe'),
  ];
  const hit = candidates.find(c => existsSync(c));
  if (!hit) throw new Error(`fleet.exe not found (${candidates.join(', ')})`);
  return hit;
}

function cleanEnv(overrides: Record<string, string | undefined>): NodeJS.ProcessEnv {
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

function execFilePromise(
  file: string,
  args: string[],
  options: { cwd?: string; env?: NodeJS.ProcessEnv; timeout?: number } = {},
): Promise<{ code: number; stdout: string; stderr: string }> {
  return new Promise((resolve, reject) => {
    execFile(
      file,
      args,
      {
        cwd: options.cwd ?? root,
        env: options.env ?? process.env,
        shell: false,
        windowsHide: true,
        encoding: 'utf8',
        timeout: options.timeout ?? 30_000,
        maxBuffer: 32 * MiB,
      },
      (error, stdout, stderr) => {
        if (error && typeof error.code !== 'number') {
          reject(error);
          return;
        }
        resolve({
          code: typeof error?.code === 'number' ? error.code : 0,
          stdout: String(stdout ?? ''),
          stderr: String(stderr ?? ''),
        });
      },
    );
  });
}

function taskkill(pid: number): Promise<void> {
  return new Promise(resolve => {
    execFile('taskkill', ['/PID', String(pid), '/T', '/F'], { windowsHide: true, timeout: 15_000 }, () => resolve());
  });
}

function isAlive(pid: number): boolean {
  try { process.kill(pid, 0); return true; }
  catch (e) { return (e as NodeJS.ErrnoException).code !== 'ESRCH'; }
}

async function waitGone(pids: number[], ms: number): Promise<boolean> {
  const deadline = Date.now() + ms;
  while (Date.now() < deadline) {
    if (pids.every(pid => !isAlive(pid))) return true;
    await delay(150);
  }
  return pids.every(pid => !isAlive(pid));
}

async function queryProcessTable(): Promise<ProcessRow[]> {
  const res = await execFilePromise('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', PROCESS_QUERY], { timeout: 25_000 });
  if (res.code !== 0) throw new Error(`Win32_Process query failed (${res.code}): ${res.stderr.slice(0, 200)}`);
  const parsed = JSON.parse(res.stdout.trim() || '[]') as unknown;
  const rows = Array.isArray(parsed) ? parsed : [parsed];
  return rows
    .map(raw => {
      const r = raw as Record<string, unknown>;
      return {
        pid: Number(r.ProcessId ?? 0),
        parentPid: Number(r.ParentProcessId ?? 0),
        name: String(r.Name ?? ''),
        privateBytes: Number(r.PrivatePageCount ?? 0),
        workingSetBytes: Number(r.WorkingSetSize ?? 0),
      };
    })
    .filter(r => Number.isFinite(r.pid) && r.pid > 0);
}

function descendantPids(table: ProcessRow[], rootPid: number): Set<number> {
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
  return ids;
}

async function startCore(coreExe: string, dataDir: string, fakeScript: string): Promise<CoreInstance> {
  const started = performance.now();
  const child = spawn(
    coreExe,
    ['--data-dir', dataDir, '--port', '0', '--fake-agent-script', fakeScript, '--print-ready'],
    {
      cwd: path.dirname(coreExe),
      env: cleanEnv({ FLEET_DATA_DIR: dataDir, FLEET_NODE_BIN: process.execPath }),
      stdio: ['ignore', 'pipe', 'pipe'],
      windowsHide: true,
    },
  );
  const pid = child.pid;
  if (pid === undefined) throw new Error('agent-fleet-core.exe did not return a PID');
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
    let ready = false;
    const timer = setTimeout(() => {
      void taskkill(pid);
      reject(new Error(`agent-fleet-core.exe READY timeout.\nstdout:\n${stdout}\nstderr:\n${stderr}`));
    }, 20_000);
    const check = () => {
      const m = /Agent fleet server on (http:\/\/127\.0\.0\.1:\d+)/.exec(stdout);
      if (m) url = m[1]!;
      if (/\bREADY\r?\n/.test(stdout)) ready = true;
      if (url && ready) {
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
      if (!url || !ready) {
        clearTimeout(timer);
        reject(new Error(`agent-fleet-core.exe exited (${code}) before READY.\nstdout:\n${stdout}\nstderr:\n${stderr}`));
      }
    });
  });

  const token = (await readFile(path.join(dataDir, 'token'), 'utf8')).trim();
  assert.ok(token.length >= 16, 'core token must be non-empty');
  secrets.add(token);
  const serverInfo = JSON.parse(await readFile(path.join(dataDir, 'server.json'), 'utf8')) as {
    url?: string;
    instanceId?: string;
  };
  assert.equal(serverInfo.url, baseUrl, 'server.json url must match stdout');
  assert.ok(serverInfo.instanceId, 'server.json instanceId must exist');

  const stop = async (): Promise<number> => {
    if (exitCode !== null) return exitCode;
    try {
      await fetch(`${baseUrl}/api/shutdown`, {
        method: 'POST',
        headers: { 'x-fleet-token': token },
        signal: AbortSignal.timeout(5000),
      });
    } catch { /* socket closes during shutdown */ }
    const code = await Promise.race([
      exited,
      delay(10_000).then(async () => {
        await taskkill(pid);
        return -1;
      }),
    ]);
    await waitGone([pid], 5000);
    return code;
  };

  return {
    pid,
    baseUrl,
    token,
    instanceId: serverInfo.instanceId,
    startupMs: round(performance.now() - started, 1),
    stop,
  };
}

function scanStringForLeaks(text: string, label: string, leaks: string[]): void {
  for (const token of secrets) {
    if (text.includes(token)) {
      leaks.push(`${label}: runtime token leaked`);
    }
  }
  const matches = text.match(SECRET_RE);
  if (matches && matches.length > 0) {
    leaks.push(`${label}: credential-like token pattern detected (${matches.length} match(es), prefix=${matches[0]!.slice(0, 6)}...)`);
  }
}

async function scanProfileForLeaks(profileDir: string, leaks: string[]): Promise<{ logFilesScanned: number; redactionMarkersSeen: number }> {
  let logFilesScanned = 0;
  let redactionMarkersSeen = 0;

  const logsDir = path.join(profileDir, 'logs');
  if (existsSync(logsDir)) {
    for (const entry of await readdir(logsDir, { withFileTypes: true })) {
      if (!entry.isFile() || !entry.name.endsWith('.jsonl')) continue;
      const content = await readFile(path.join(logsDir, entry.name), 'utf8');
      logFilesScanned += 1;
      if (content.includes('[redacted]')) redactionMarkersSeen += 1;
      scanStringForLeaks(content, `logs/${entry.name}`, leaks);
    }
  }

  for (const rel of ['connection-history.json', 'server.json', 'fleet.config.json', 'desktop-settings.json']) {
    const file = path.join(profileDir, rel);
    if (!existsSync(file)) continue;
    const content = await readFile(file, 'utf8');
    scanStringForLeaks(content, rel, leaks);
  }
  return { logFilesScanned, redactionMarkersSeen };
}

function linearSlopePerHour(samples: Array<{ elapsedMin: number; valueMiB: number }>): number | null {
  if (samples.length < 2) return null;
  const n = samples.length;
  const meanX = samples.reduce((acc, s) => acc + s.elapsedMin / 60, 0) / n;
  const meanY = samples.reduce((acc, s) => acc + s.valueMiB, 0) / n;
  let num = 0;
  let den = 0;
  for (const s of samples) {
    const dx = s.elapsedMin / 60 - meanX;
    num += dx * (s.valueMiB - meanY);
    den += dx * dx;
  }
  if (den <= 1e-6) return 0;
  return round(num / den, 2);
}

async function runCliJson(
  cliExe: string,
  args: string[],
  env: NodeJS.ProcessEnv,
  cwd: string,
  leaks: string[],
  expectedExit: number | null = 0,
): Promise<{ code: number; json: unknown; stdout: string }> {
  const res = await execFilePromise(cliExe, [...args, '--json'], { cwd, env, timeout: 45_000 });
  scanStringForLeaks(`${res.stdout}\n${res.stderr}`, `fleet ${args.slice(0, 2).join(' ')}`, leaks);
  if (expectedExit !== null && res.code !== expectedExit) {
    throw new Error(`fleet.exe ${args.join(' ')} exited ${res.code} (expected ${expectedExit})\nstdout: ${res.stdout}\nstderr: ${res.stderr}`);
  }
  const parsed = JSON.parse(res.stdout) as unknown;
  return { code: res.code, json: parsed, stdout: res.stdout };
}

async function runTerminalCycle(baseUrl: string, token: string, cycle: number, leaks: string[]): Promise<void> {
  const createRes = await fetch(`${baseUrl}/api/terminal-sessions`, {
    method: 'POST',
    headers: { 'x-fleet-token': token, 'content-type': 'application/json' },
    body: JSON.stringify({ agent: 'codex' }),
    signal: AbortSignal.timeout(10_000),
  });
  if (!createRes.ok) {
    throw new Error(`POST /api/terminal-sessions failed: HTTP ${createRes.status} ${await createRes.text()}`);
  }
  const session = await createRes.json() as { id: string };
  const marker = `SOAK_TERM_${cycle}_OK`;
  const ws = new WebSocket(
    `${baseUrl.replace('http:', 'ws:')}/ws/terminal?sessionId=${encodeURIComponent(session.id)}&cols=80&rows=24`,
    { headers: { 'x-fleet-token': token } },
  );
  try {
    await new Promise<void>((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error(`WS terminal open timeout on cycle ${cycle}`)), 10_000);
      ws.once('open', () => { clearTimeout(timer); resolve(); });
      ws.once('error', err => { clearTimeout(timer); reject(err); });
    });
    const echoDone = new Promise<string>((resolve, reject) => {
      let clean = '';
      const timer = setTimeout(() => reject(new Error(`ConPTY echo timeout on cycle ${cycle}`)), 10_000);
      const onMsg = (raw: unknown) => {
        try {
          const frame = JSON.parse(String(raw)) as { t?: string; d?: string };
          if (frame.t === 'out' && typeof frame.d === 'string') {
            clean += frame.d;
            if (clean.includes(marker)) {
              clearTimeout(timer);
              ws.off('message', onMsg);
              resolve(clean);
            }
          }
        } catch { /* ignore */ }
      };
      ws.on('message', onMsg);
      ws.once('error', err => { clearTimeout(timer); reject(err); });
    });
    ws.send(JSON.stringify({ t: 'resize', cols: 100, rows: 30 }));
    ws.send(JSON.stringify({ t: 'in', d: `echo ${marker}\r` }));
    const out = await echoDone;
    scanStringForLeaks(out, `terminal cycle ${cycle}`, leaks);
  } finally {
    ws.terminate();
  }
  const delRes = await fetch(`${baseUrl}/api/terminal-sessions/${encodeURIComponent(session.id)}`, {
    method: 'DELETE',
    headers: { 'x-fleet-token': token },
    signal: AbortSignal.timeout(10_000),
  });
  assert.equal(delRes.status, 204, `DELETE /api/terminal-sessions/${session.id} expected 204`);
}

async function main(argv: string[]): Promise<number> {
  let options: Options;
  try { options = parseArgs(argv); }
  catch (err) {
    console.error(`Invalid arguments: ${errorMessage(err)}`);
    usage();
    return 2;
  }
  if (options.help) { usage(); return 0; }

  const coreExe = resolveCoreExe(options.coreExe);
  const cliExe = resolveCliExe(options.cliExe, coreExe);
  await mkdir(tmpRoot, { recursive: true });
  const runDir = await mkdtemp(path.join(tmpRoot, 'renew soak '));
  const profileDir = path.join(runDir, 'profile');
  const repoDir = path.join(runDir, 'repo soak tiếng Việt');
  const fakeScript = path.join(runDir, 'fake-agent-soak.mjs');
  await mkdir(profileDir, { recursive: true });
  await mkdir(repoDir, { recursive: true });

  // Construct synthetic secret canaries via runtime concatenation so the fixture file itself never triggers scanners.
  await writeFile(
    fakeScript,
    [
      "import { writeFileSync } from 'node:fs';",
      "let brief = '';",
      'for await (const chunk of process.stdin) brief += chunk;',
      "if (brief.startsWith('[[hang]]')) { setInterval(() => {}, 1000); await new Promise(() => {}); }",
      "if (brief.startsWith('[[fail]]')) process.exit(3);",
      "const sk = ['sk', '-', 'soakcanary1234567890'].join('');",
      "const jwt = ['eyJ', 'hbGciOiJIUzI1NiJ9.eyJzdWIiOiJzb2FrIn0.sig12345'].join('');",
      "const emit = v => process.stdout.write(JSON.stringify(v) + '\\n');",
      "emit({ type: 'session', id: 'soak-fixture-session' });",
      "emit({ type: 'usage', inputTokens: 12, outputTokens: 8, costUsd: 0 });",
      "emit({ type: 'message', text: `Soak ok (${brief.trim()}) masked-test: ${sk} ${jwt} Authorization: Bearer ${sk}` });",
      "writeFileSync('soak-artifact.txt', `brief=${brief.trim()}\\n`, 'utf8');",
    ].join('\n') + '\n',
    'utf8',
  );

  // Initialize isolated local Git repo for real worktree/merge/discard cycles.
  for (const args of [
    ['init', '-b', 'main'],
    ['config', '--local', 'user.name', 'Fleet Soak'],
    ['config', '--local', 'user.email', 'soak@example.invalid'],
    ['config', '--local', 'core.autocrlf', 'false'],
  ]) {
    const res = await execFilePromise('git', args, { cwd: repoDir });
    if (res.code !== 0) throw new Error(`git ${args[0]} failed: ${res.stderr}`);
  }
  await writeFile(path.join(repoDir, 'README.md'), 'Soak baseline\n', 'utf8');
  assert.equal((await execFilePromise('git', ['add', 'README.md'], { cwd: repoDir })).code, 0);
  assert.equal((await execFilePromise('git', ['commit', '-m', 'Init soak repo'], { cwd: repoDir })).code, 0);

  const shellBin = process.env.COMSPEC || 'C:\\Windows\\System32\\cmd.exe';
  const agentDefault = { bin: null as string | null, maxParallel: 2, extraArgs: [] as string[] };
  await writeFile(
    path.join(profileDir, 'fleet.config.json'),
    JSON.stringify({
      port: 0,
      agents: {
        codex: { ...agentDefault, bin: shellBin },
        qodercli: { ...agentDefault },
        agy: { ...agentDefault },
        opencode: { ...agentDefault },
        dsh: { ...agentDefault },
      },
      maxParallelTotal: 2,
      timeouts: { totalMin: 2, idleMin: 1, networkMin: 0 },
    }, null, 2) + '\n',
    'utf8',
  );

  const leaks: string[] = [];
  const failures: string[] = [];
  const memSamples: MemorySample[] = [];
  const dbChecks: Array<{ afterCycle: number; ok: boolean; errors: string[] }> = [];
  let core: CoreInstance | null = null;
  let ws: WsClient | null = null;
  const wsEvents: Array<{ runId?: string; seq?: number }> = [];
  let planId: string | null = null;
  let cyclesCompleted = 0;
  let retriesExecuted = 0;
  let continuesExecuted = 0;
  let terminalsExecuted = 0;
  let restartsExecuted = 0;
  let maxQueueDepthSeen = 0;
  let maxActiveChildCountSeen = 0;
  let maxHistoryEntriesSeen = 0;
  const startedAtMs = Date.now();
  const endAtMs = startedAtMs + options.durationMin * 60_000;

  const connectWs = async (instance: CoreInstance): Promise<WsClient> => {
    wsEvents.length = 0;
    const sock = new WebSocket(`${instance.baseUrl.replace('http:', 'ws:')}/ws`, {
      headers: { 'x-fleet-token': instance.token },
    });
    sock.on('message', (raw: unknown) => {
      const str = String(raw);
      scanStringForLeaks(str, 'ws /ws frame', leaks);
      try {
        const msg = JSON.parse(str) as { type?: string; stored?: { runId?: string; seq?: number } };
        if (msg.type === 'event' && msg.stored) {
          wsEvents.push({ runId: msg.stored.runId, seq: msg.stored.seq });
        }
      } catch { /* ignore */ }
    });
    await new Promise<void>((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error('WS /ws open timeout')), 10_000);
      sock.once('open', () => { clearTimeout(timer); resolve(); });
      sock.once('error', err => { clearTimeout(timer); reject(err); });
    });
    return sock;
  };

  const cliEnvFor = (instance: CoreInstance): NodeJS.ProcessEnv => cleanEnv({
    FLEET_DATA_DIR: profileDir,
    FLEET_SERVER_URL: instance.baseUrl,
    FLEET_SERVER_INSTANCE: instance.instanceId,
    FLEET_TOKEN_FILE: path.join(profileDir, 'token'),
  });

  const runOfflineDbCheck = async (afterCycle: number) => {
    const offlineEnv = cleanEnv({ FLEET_DATA_DIR: profileDir });
    const res = await runCliJson(cliExe, ['db', 'check'], offlineEnv, repoDir, leaks, null);
    const body = res.json as { ok?: boolean; errors?: string[] };
    dbChecks.push({ afterCycle, ok: body.ok === true && res.code === 0, errors: body.errors ?? [] });
    if (res.code !== 0 || body.ok !== true) {
      throw new Error(`fleet db check failed after cycle ${afterCycle}: ${JSON.stringify(body)}`);
    }
  };

  const captureBaselineConhost = async (corePid: number): Promise<Set<number>> => {
    const table = await queryProcessTable();
    const tree = descendantPids(table, corePid);
    return new Set(
      table
        .filter(r => tree.has(r.pid) && r.pid !== corePid && r.parentPid === corePid && r.name.toLowerCase() === 'conhost.exe')
        .map(r => r.pid),
    );
  };

  console.log(`RENEW SOAK: duration=${options.durationMin}m, restartEvery=${options.restartEvery}, core=${path.relative(root, coreExe)}, cli=${path.relative(root, cliExe)}`);

  try {
    core = await startCore(coreExe, profileDir, fakeScript);
    let baselineConhostPids = await captureBaselineConhost(core.pid);
    ws = await connectWs(core);

    for (let cycle = 1; ; cycle++) {
      const activeCore: CoreInstance | null = core;
      if (!activeCore) throw new Error('Internal error: core instance missing');
      const env = cliEnvFor(activeCore);
      if (planId === null) {
        const planRes = await runCliJson(
          cliExe,
          ['plan', 'create', 'Soak Endurance Plan', '--repo', repoDir, '--base', 'main'],
          env,
          repoDir,
          leaks,
        );
        planId = (planRes.json as { id: string }).id;
      }

      // 1. Task creation with fake agent fixture
      const taskRes = await runCliJson(
        cliExe,
        ['run', '--plan', planId, '--agent', 'fake', '--title', `Soak #${cycle}`, '--brief-text', `soak-run-${cycle}`],
        env,
        repoDir,
        leaks,
      );
      const taskId = (taskRes.json as { id: string }).id;

      // 2. Wait + WS catch-up + log tail verification
      const wait1 = await runCliJson(cliExe, ['wait', taskId, '--timeout', '30s'], env, repoDir, leaks);
      const result1 = (wait1.json as Array<{ run?: { id: string } }>)[0]!;
      const run1Id = result1.run!.id;

      const tailLog = await runCliJson(cliExe, ['log', taskId, '--tail', '20'], env, repoDir, leaks);
      const tailArr = tailLog.json as Array<{ seq?: number }>;
      assert.ok(Array.isArray(tailArr) && tailArr.length > 0, `cycle ${cycle}: log tail must return events`);

      // Confirm WS delivered events for run1Id or catch up via afterSeq=0.
      const wsDeadline = Date.now() + 2000;
      const lastSeq = tailArr.at(-1)?.seq ?? 1;
      while (!wsEvents.some(e => e.runId === run1Id && e.seq === lastSeq) && Date.now() < wsDeadline) {
        await delay(25);
      }
      const afterSeqRes: Response = await fetch(`${activeCore.baseUrl}/api/runs/${encodeURIComponent(run1Id)}/events?afterSeq=0`, {
        headers: { 'x-fleet-token': activeCore.token },
        signal: AbortSignal.timeout(10_000),
      });
      assert.equal(afterSeqRes.status, 200);
      const afterSeqEvents = await afterSeqRes.json() as unknown[];
      assert.ok(afterSeqEvents.length >= tailArr.length, 'afterSeq catch-up must cover events');
      scanStringForLeaks(JSON.stringify(afterSeqEvents), `events run ${run1Id}`, leaks);

      // 3. Retry (odd) or Continue (even)
      const useContinue = cycle % 2 === 0;
      await runCliJson(
        cliExe,
        [useContinue ? 'continue' : 'retry', taskId, '--note', `Soak follow-up ${cycle}`],
        env,
        repoDir,
        leaks,
      );
      if (useContinue) continuesExecuted += 1;
      else retriesExecuted += 1;

      await runCliJson(cliExe, ['wait', taskId, '--timeout', '30s'], env, repoDir, leaks);
      const runsRes: Response = await fetch(`${activeCore.baseUrl}/api/tasks/${encodeURIComponent(taskId)}/runs`, {
        headers: { 'x-fleet-token': activeCore.token },
        signal: AbortSignal.timeout(10_000),
      });
      assert.equal(runsRes.status, 200);
      const runsList = await runsRes.json() as unknown[];
      assert.ok(runsList.length >= 2, `cycle ${cycle}: expected >= 2 runs after retry/continue`);

      // Clean up task worktree (merge on odd, discard on even) so 8-hour runs stay bounded on disk.
      if (cycle % 2 === 1) {
        const mergeRes = await runCliJson(cliExe, ['merge', taskId], env, repoDir, leaks);
        assert.equal((mergeRes.json as { ok?: boolean }).ok, true, `cycle ${cycle}: merge must succeed`);
      } else {
        await runCliJson(cliExe, ['discard', taskId], env, repoDir, leaks);
      }

      // 4. Terminal session open / input / resize / close
      await runTerminalCycle(activeCore.baseUrl, activeCore.token, cycle, leaks);
      terminalsExecuted += 1;

      // 5. Check queue bounds, connection-history bounds, and sample PrivatePageCount
      const [tasksRes, dashRes, obsRes, histRes] = await Promise.all([
        fetch(`${activeCore.baseUrl}/api/tasks`, { headers: { 'x-fleet-token': activeCore.token }, signal: AbortSignal.timeout(10_000) }),
        fetch(`${activeCore.baseUrl}/api/dashboard`, { headers: { 'x-fleet-token': activeCore.token }, signal: AbortSignal.timeout(10_000) }),
        fetch(`${activeCore.baseUrl}/api/observability`, { headers: { 'x-fleet-token': activeCore.token }, signal: AbortSignal.timeout(10_000) }),
        fetch(`${activeCore.baseUrl}/api/connections/history`, { headers: { 'x-fleet-token': activeCore.token }, signal: AbortSignal.timeout(10_000) }),
      ]);
      const tasksArr = await tasksRes.json() as Array<{ status: string }>;
      const dashJson = await dashRes.json() as { terminalSessions?: unknown[] };
      const obsJson = await obsRes.json() as { core?: { memoryBytes?: number } };
      const histArr = await histRes.json() as unknown[];

      const activeQueueDepth = tasksArr.filter(t => t.status === 'running' || t.status === 'queued').length;
      const openTerms = Array.isArray(dashJson.terminalSessions) ? dashJson.terminalSessions.length : -1;
      maxQueueDepthSeen = Math.max(maxQueueDepthSeen, activeQueueDepth);
      maxHistoryEntriesSeen = Math.max(maxHistoryEntriesSeen, Array.isArray(histArr) ? histArr.length : 0);
      assert.equal(activeQueueDepth, 0, `cycle ${cycle}: expected 0 running/queued tasks after wait`);
      assert.equal(openTerms, 0, `cycle ${cycle}: expected 0 terminalSessions after close`);
      assert.ok(histArr.length <= 200, `cycle ${cycle}: connection history exceeded 200 cap (${histArr.length})`);

      // Allow brief OS ConPTY teardown (e.g. conhost.exe exiting asynchronously after ClosePseudoConsole).
      let corePrivateBytes = 0;
      let coreWorkingSetBytes = 0;
      let treePrivateBytes = 0;
      let treeSize = 0;
      let activeChildren: Array<{ pid: number; name: string }> = [];
      const childDeadline = Date.now() + 5_000;
      for (;;) {
        const table = await queryProcessTable();
        const tree = descendantPids(table, activeCore.pid);
        corePrivateBytes = 0;
        coreWorkingSetBytes = 0;
        treePrivateBytes = 0;
        treeSize = tree.size;
        activeChildren = [];
        for (const row of table) {
          if (!tree.has(row.pid)) continue;
          treePrivateBytes += row.privateBytes;
          if (row.pid === activeCore.pid) {
            corePrivateBytes = row.privateBytes;
            coreWorkingSetBytes = row.workingSetBytes;
          } else if (!baselineConhostPids.has(row.pid)) {
            activeChildren.push({ pid: row.pid, name: row.name });
          }
        }
        if (activeChildren.length === 0 || Date.now() >= childDeadline) break;
        await delay(250);
      }
      const activeChildCount = activeChildren.length;
      maxActiveChildCountSeen = Math.max(maxActiveChildCountSeen, activeChildCount);
      assert.equal(
        activeChildCount,
        0,
        `cycle ${cycle}: unexpected leftover child processes after 5s (${activeChildren.map(c => `${c.name}:${c.pid}`).join(', ')})`,
      );

      memSamples.push({
        cycle,
        elapsedMin: round((Date.now() - startedAtMs) / 60_000, 3),
        corePid: activeCore.pid,
        corePrivateBytes,
        coreWorkingSetBytes,
        treePrivateBytes,
        treeProcessCount: treeSize,
        activeChildCount,
        obsCoreMemoryBytes: typeof obsJson.core?.memoryBytes === 'number' ? obsJson.core.memoryBytes : null,
      });

      cyclesCompleted = cycle;

      // 6. Periodic clean shutdown + db check + restart recover()
      const shouldContinue = Date.now() < endAtMs;
      if (!shouldContinue || cycle % options.restartEvery === 0) {
        if (ws !== null) {
          ws.terminate();
          ws = null;
        }
        const exitCode: number = await activeCore.stop();
        assert.equal(exitCode, 0, `clean shutdown after cycle ${cycle} exited ${exitCode}`);
        const treeGone = await waitGone([activeCore.pid, ...baselineConhostPids], 5000);
        assert.equal(treeGone, true, `core tree did not exit after cycle ${cycle}`);
        core = null;
        await runOfflineDbCheck(cycle);

        if (shouldContinue) {
          const restarted = await startCore(coreExe, profileDir, fakeScript);
          core = restarted;
          baselineConhostPids = await captureBaselineConhost(restarted.pid);
          restartsExecuted += 1;
          ws = await connectWs(restarted);
          // Verify recover() preserved prior plans/tasks cleanly.
          const postRestartPlans = await fetch(`${restarted.baseUrl}/api/plans`, {
            headers: { 'x-fleet-token': restarted.token },
            signal: AbortSignal.timeout(10_000),
          });
          assert.equal(postRestartPlans.status, 200);
          const plansArr = await postRestartPlans.json() as Array<{ id: string }>;
          assert.ok(plansArr.some(p => p.id === planId), `plan ${planId} must survive restart recover()`);
        }
      }

      if (!shouldContinue) break;
      if (options.cyclePauseMs > 0) await delay(options.cyclePauseMs);
    }
  } catch (error) {
    failures.push(errorMessage(error));
  } finally {
    if (ws !== null) {
      ws.terminate();
      ws = null;
    }
    if (core) {
      await core.stop().catch(() => {});
      core = null;
    }
  }

  const profileScan = await scanProfileForLeaks(profileDir, leaks);
  if (profileScan.logFilesScanned === 0 || profileScan.redactionMarkersSeen === 0) {
    failures.push(`Expected synthetic canary [redacted] proof in logs/*.jsonl (scanned=${profileScan.logFilesScanned}, redactedFiles=${profileScan.redactionMarkersSeen})`);
  }

  const allSlopePoints = memSamples.map(s => ({ elapsedMin: s.elapsedMin, valueMiB: s.corePrivateBytes / MiB }));
  const steadyStart = memSamples.length >= 5 ? 2 : 0;
  const steadySlice = memSamples.slice(steadyStart);
  const steadySlopePoints = steadySlice.map(s => ({ elapsedMin: s.elapsedMin, valueMiB: s.corePrivateBytes / MiB }));
  const overallSlopeMiBPerHour = linearSlopePerHour(allSlopePoints);
  const steadyStateSlopeMiBPerHour = linearSlopePerHour(steadySlopePoints);
  const firstSteadyMiB = steadySlice.length > 0 ? round(steadySlice[0]!.corePrivateBytes / MiB, 2) : null;
  const lastSteadyMiB = steadySlice.length > 0 ? round(steadySlice.at(-1)!.corePrivateBytes / MiB, 2) : null;
  const postWarmupDeltaMiB = firstSteadyMiB !== null && lastSteadyMiB !== null ? round(lastSteadyMiB - firstSteadyMiB, 2) : null;
  const minCorePrivateMiB = memSamples.length > 0 ? round(Math.min(...memSamples.map(s => s.corePrivateBytes)) / MiB, 2) : null;
  const maxCorePrivateMiB = memSamples.length > 0 ? round(Math.max(...memSamples.map(s => s.corePrivateBytes)) / MiB, 2) : null;

  const memoryLeakDetected = postWarmupDeltaMiB !== null && (
    (postWarmupDeltaMiB > 32 && (steadyStateSlopeMiBPerHour ?? 0) > 15) || postWarmupDeltaMiB > 64
  );
  if (memoryLeakDetected) {
    failures.push(`Memory growth exceeded Gate G3 bound: postWarmupDelta=${postWarmupDeltaMiB} MiB, slope=${steadyStateSlopeMiBPerHour} MiB/hr`);
  }
  if (leaks.length > 0) {
    failures.push(`Secret leakage detected (${leaks.length}): ${leaks.slice(0, 3).join('; ')}`);
  }

  const passed = failures.length === 0 && cyclesCompleted > 0;
  const report = {
    formatVersion: 1,
    measuredAt: new Date().toISOString(),
    durationRequestedMin: options.durationMin,
    durationActualMin: round((Date.now() - startedAtMs) / 60_000, 2),
    coreExe: path.relative(root, coreExe),
    cliExe: path.relative(root, cliExe),
    profileDir: path.relative(root, profileDir),
    status: passed ? 'passed' : 'failed',
    counts: {
      cyclesCompleted,
      retriesExecuted,
      continuesExecuted,
      terminalsExecuted,
      restartsExecuted,
      dbChecksPassed: dbChecks.filter(d => d.ok).length,
      dbChecksTotal: dbChecks.length,
    },
    bounds: {
      maxQueueDepthSeen,
      maxActiveChildCountSeen,
      maxHistoryEntriesSeen,
      historyCap: 200,
    },
    memory: {
      samplesCount: memSamples.length,
      minCorePrivateMiB,
      maxCorePrivateMiB,
      firstSteadyMiB,
      lastSteadyMiB,
      postWarmupDeltaMiB,
      overallSlopeMiBPerHour,
      steadyStateSlopeMiBPerHour,
      memoryLeakDetected,
      samples: memSamples,
    },
    redactionAudit: {
      logFilesScanned: profileScan.logFilesScanned,
      redactionMarkersSeen: profileScan.redactionMarkersSeen,
      leaksFound: leaks.length,
      leaks,
    },
    dbChecks,
    failures,
  };

  const json = JSON.stringify(report, null, 2) + '\n';
  for (const secret of secrets) {
    if (json.includes(secret)) {
      throw new Error('Refusing to write soak-report.json because it contains a runtime token');
    }
  }
  const reportPath = path.join(runDir, 'soak-report.json');
  await writeFile(reportPath, json, 'utf8');

  if (options.writeDoc !== null) {
    if (path.isAbsolute(options.writeDoc)) throw new Error('--write-doc must be a repo-relative path');
    const target = path.resolve(root, options.writeDoc);
    if (target !== root && !target.startsWith(root + path.sep)) throw new Error('--write-doc must stay inside the repository');
    await mkdir(path.dirname(target), { recursive: true });
    await writeFile(target, json, 'utf8');
    console.log(`Doc: ${path.relative(root, target)}`);
  }

  console.log(
    `RENEW SOAK ${passed ? 'OK' : 'FAILED'}: cycles=${cyclesCompleted}, restarts=${restartsExecuted}, ` +
    `dbChecks=${dbChecks.filter(d => d.ok).length}/${dbChecks.length}, ` +
    `RAM ${minCorePrivateMiB ?? '?'}..${maxCorePrivateMiB ?? '?'} MiB (post-warmup delta ${postWarmupDeltaMiB ?? '?'} MiB, slope ${steadyStateSlopeMiBPerHour ?? '?'} MiB/hr), ` +
    `redactedLogs=${profileScan.redactionMarkersSeen}/${profileScan.logFilesScanned}, leaks=${leaks.length}; ` +
    `report ${path.relative(root, reportPath)}`,
  );
  for (const failure of failures) console.error(`Failure: ${failure}`);
  return passed ? 0 : 1;
}

process.once('SIGINT', () => {
  void (async () => {
    for (const child of liveChildren) {
      if (child.pid !== undefined) await taskkill(child.pid);
    }
    process.exit(130);
  })();
});

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  const code = await main(process.argv.slice(2));
  process.exitCode = code;
}
