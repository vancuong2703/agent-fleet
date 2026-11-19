import assert from 'node:assert/strict';
import { spawn, type ChildProcess } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { existsSync } from 'node:fs';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { buildServer } from '../server/api.js';
import { Bus } from '../server/bus.js';
import { PtyManager } from '../server/pty.js';
import { TaskService } from '../server/service.js';
import { Store } from '../server/store.js';
import type { FleetConfig } from '../server/config.js';

// Real Fleet HTTP/WS + real Windows ConPTY, with a local deterministic shell,
// full 8-view + Settings PNG screenshot matrix, and live agent-fleet-core + fleet.exe
// connection-history integration checks. No upstream request or user DB mutation.
const repo = path.resolve(import.meta.dirname, '..');

const PAGES = [
  'dashboard',
  'agents',
  'terminal',
  'jobs',
  'eval',
  'usage',
  'connections',
  'guide',
  'settings',
] as const;
type PageName = (typeof PAGES)[number];

const VARIANTS = [
  { label: '1440x900-light', width: 1440, height: 900, themeFlag: '--light' },
  { label: '1440x900-dark', width: 1440, height: 900, themeFlag: '--dark' },
  { label: '768x1024-light', width: 768, height: 1024, themeFlag: '--light' },
  { label: '768x1024-dark', width: 768, height: 1024, themeFlag: '--dark' },
  { label: '375x812-light', width: 375, height: 812, themeFlag: '--light' },
  { label: '375x812-dark', width: 375, height: 812, themeFlag: '--dark' },
] as const;
type VariantSpec = (typeof VARIANTS)[number];
type VariantLabel = VariantSpec['label'];

interface SmokeOptions {
  binaryArg: string | null;
  pages: Set<PageName> | null;
  variants: Set<VariantLabel> | null;
  skipLive: boolean;
  skipCore: boolean;
  skipCli: boolean;
  skipWarm: boolean;
  help: boolean;
}

function smokeUsage(): void {
  console.log(`Usage: npx tsx scripts/slint-smoke.mts [binaryPath] [options]

  [binaryPath]         optional path to agent-fleet-slint.exe
  --pages <csv>        subset of pages (${PAGES.join(',')})
  --variants <csv>     subset of variants (${VARIANTS.map(v => v.label).join(',')})
  --skip-live          skip Fastify HTTP + ConPTY live smoke checks
  --skip-core          skip live agent-fleet-core.exe + fleet.exe history lifecycle check
  --skip-cli           skip fleet.exe fixture server checks
  --skip-warm          skip settings-1440x900-warm.png capture
  --help               print this help and exit`);
}

function parseSmokeArgs(argv: string[]): SmokeOptions {
  const options: SmokeOptions = {
    binaryArg: null,
    pages: null,
    variants: null,
    skipLive: false,
    skipCore: false,
    skipCli: false,
    skipWarm: false,
    help: false,
  };
  const pageSet = new Set<string>(PAGES);
  const variantSet = new Set<string>(VARIANTS.map(v => v.label));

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
      case '--pages': {
        const items = nextVal().split(',').map(s => s.trim()).filter(Boolean);
        if (items.length === 0) throw new Error('--pages requires at least one page');
        options.pages ??= new Set<PageName>();
        for (const item of items) {
          if (!pageSet.has(item)) {
            throw new Error(`Unknown page "${item}". Valid pages: ${PAGES.join(', ')}`);
          }
          options.pages.add(item as PageName);
        }
        break;
      }
      case '--variants': {
        const items = nextVal().split(',').map(s => s.trim()).filter(Boolean);
        if (items.length === 0) throw new Error('--variants requires at least one variant');
        options.variants ??= new Set<VariantLabel>();
        for (const item of items) {
          if (!variantSet.has(item)) {
            throw new Error(`Unknown variant "${item}". Valid variants: ${VARIANTS.map(v => v.label).join(', ')}`);
          }
          options.variants.add(item as VariantLabel);
        }
        break;
      }
      case '--skip-live':
        options.skipLive = true;
        break;
      case '--skip-core':
        options.skipCore = true;
        break;
      case '--skip-cli':
        options.skipCli = true;
        break;
      case '--skip-warm':
        options.skipWarm = true;
        break;
      case '--help':
      case '-h':
        options.help = true;
        break;
      default:
        if (arg.startsWith('-')) {
          throw new Error(`Unknown option: ${arg}`);
        }
        if (options.binaryArg !== null) {
          throw new Error(`Unexpected extra positional argument: ${arg}`);
        }
        options.binaryArg = arg;
        break;
    }
  }
  return options;
}

const options = parseSmokeArgs(process.argv.slice(2));
if (options.help) {
  smokeUsage();
  process.exit(0);
}

const selectedPages: PageName[] = options.pages
  ? PAGES.filter(p => options.pages!.has(p))
  : [...PAGES];
const selectedVariants: VariantSpec[] = options.variants
  ? VARIANTS.filter(v => options.variants!.has(v.label))
  : [...VARIANTS];
const needsFixtureServer = !options.skipLive || !options.skipCli;
const isUnfiltered =
  !options.pages
  && !options.variants
  && !options.skipLive
  && !options.skipCore
  && !options.skipCli
  && !options.skipWarm;

await mkdir(path.join(repo, '.tmp'), { recursive: true });
const directory = await mkdtemp(path.join(repo, '.tmp', 'slint smoke tiếng Việt '));
const capturesDir = path.join(directory, 'captures');
await mkdir(capturesDir, { recursive: true });
process.env.FLEET_DATA_DIR = directory;

const fixture = path.join(directory, 'terminal-fixture.cjs');
await writeFile(
  fixture,
  `
process.stdout.write('\\x1b[32mSLINT_READY\\x1b[0m\\r\\nTiếng Việt\\r\\n');
process.stdin.setEncoding('utf8');
process.stdin.on('data', data => process.stdout.write('ECHO:' + data));
`,
);

const agent = { bin: null, maxParallel: 1, extraArgs: [] };
const config: FleetConfig = {
  port: 4500,
  agents: {
    codex: { ...agent, bin: process.execPath },
    qodercli: { ...agent },
    agy: { ...agent },
    opencode: { ...agent },
    dsh: { ...agent },
  },
  maxParallelTotal: 1,
  timeouts: { totalMin: 1, idleMin: 1 },
};
await writeFile(path.join(directory, 'fleet.config.json'), JSON.stringify(config));
const token = randomBytes(32).toString('hex');
await writeFile(path.join(directory, 'token'), token);

const store = needsFixtureServer ? new Store(path.join(directory, 'fleet.db')) : null;
const bus = needsFixtureServer ? new Bus() : null;
const service = needsFixtureServer && store && bus ? new TaskService({ store, bus, config }) : null;
const pty = needsFixtureServer
  ? new PtyManager(() => {
      throw new Error('No task PTY in this fixture');
    })
  : null;
const fixturePty = pty
  ? {
      openTarget(id: string, _target: unknown, cols = 80, rows = 24) {
        return pty.openTarget(id, { cmd: process.execPath, args: [fixture], cwd: directory }, cols, rows);
      },
      kill(id: string) {
        return pty.kill(id);
      },
    }
  : null;
const app =
  needsFixtureServer && service && store && bus && fixturePty
    ? buildServer({ service, store, bus, token, ptyManager: fixturePty as unknown as PtyManager })
    : null;

function resolveDefaultBinary(): string {
  const customTarget = process.env.CARGO_TARGET_DIR?.trim();
  const resolvedCustom = customTarget
    ? (path.isAbsolute(customTarget) ? customTarget : path.join(repo, customTarget))
    : null;
  const candidates = [
    ...(resolvedCustom
      ? [
          path.join(resolvedCustom, 'debug', 'agent-fleet-slint.exe'),
          path.join(resolvedCustom, 'release', 'agent-fleet-slint.exe'),
        ]
      : []),
    path.join(repo, '.tmp', 'rust-target', 'debug', 'agent-fleet-slint.exe'),
    path.join(repo, 'native-slint', 'target', 'debug', 'agent-fleet-slint.exe'),
    path.join(repo, '.tmp', 'rust-target', 'release', 'agent-fleet-slint.exe'),
    path.join(repo, 'native-slint', 'target', 'release', 'agent-fleet-slint.exe'),
  ];
  return candidates.find(candidate => existsSync(candidate)) ?? path.join(repo, 'native-slint', 'target', 'debug', 'agent-fleet-slint.exe');
}

const binary = path.resolve(options.binaryArg ?? resolveDefaultBinary());
const binDir = path.dirname(binary);
const fleetCliBinary = path.join(binDir, 'fleet.exe');
const coreBinary = [
  path.join(binDir, 'agent-fleet-core.exe'),
  path.join(binDir, 'agent_fleet_core.exe'),
].find(candidate => existsSync(candidate));

function makeCleanEnv(overrides: Record<string, string | undefined>): NodeJS.ProcessEnv {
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

function run(args: string[], dataDir = directory, timeoutMs = 30_000): Promise<Buffer> {
  return new Promise((resolve, reject) => {
    const child = spawn(binary, ['--data-dir', dataDir, ...args], {
      windowsHide: true,
      stdio: ['ignore', 'pipe', 'pipe'],
      env: makeCleanEnv({ FLEET_DATA_DIR: dataDir }),
    });
    const output: Buffer[] = [];
    let errors = '';
    const deadline = setTimeout(() => {
      child.kill();
      reject(new Error(`Native smoke timed out (${args.join(' ')})`));
    }, timeoutMs);
    child.stdout.on('data', data => {
      output.push(Buffer.from(data));
    });
    child.stderr.on('data', data => {
      errors += String(data);
    });
    child.once('error', error => {
      clearTimeout(deadline);
      reject(error);
    });
    child.once('exit', code => {
      clearTimeout(deadline);
      code === 0
        ? resolve(Buffer.concat(output))
        : reject(new Error(`Native exit ${code} (${args.join(' ')}): ${errors}`));
    });
  });
}

function runFleetCli(
  cliBin: string,
  args: string[],
  envOverrides: Record<string, string | undefined>,
  cwd = repo,
): Promise<string> {
  return new Promise((resolve, reject) => {
    const child = spawn(cliBin, args, {
      cwd,
      windowsHide: true,
      stdio: ['ignore', 'pipe', 'pipe'],
      env: makeCleanEnv(envOverrides),
    });
    let out = '';
    let err = '';
    const timer = setTimeout(() => {
      child.kill();
      reject(new Error(`fleet.exe timed out (${args.join(' ')})`));
    }, 15_000);
    child.stdout.on('data', d => {
      out += String(d);
    });
    child.stderr.on('data', d => {
      err += String(d);
    });
    child.once('error', e => {
      clearTimeout(timer);
      reject(e);
    });
    child.once('exit', code => {
      clearTimeout(timer);
      code === 0
        ? resolve(out)
        : reject(new Error(`fleet.exe exit ${code} (${args.join(' ')}): ${err || out}`));
    });
  });
}

function assertPng(buf: Buffer, expectedWidth?: number, expectedHeight?: number, label = 'PNG') {
  assert.ok(buf.length >= 33, `${label}: PNG buffer too small (${buf.length} bytes)`);
  assert.equal(buf.subarray(0, 8).toString('hex'), '89504e470d0a1a0a', `${label}: invalid PNG signature`);
  assert.equal(buf.subarray(12, 16).toString('ascii'), 'IHDR', `${label}: missing IHDR chunk`);
  const width = buf.readUInt32BE(16);
  const height = buf.readUInt32BE(20);
  if (expectedWidth !== undefined) {
    assert.equal(width, expectedWidth, `${label}: expected width ${expectedWidth}, got ${width}`);
  }
  if (expectedHeight !== undefined) {
    assert.equal(height, expectedHeight, `${label}: expected height ${expectedHeight}, got ${height}`);
  }
  assert.ok(buf.length > 512, `${label}: rendered PNG looks suspiciously small (${buf.length} bytes)`);
  return { width, height, bytes: buf.length };
}

async function runPool<T, R>(items: T[], concurrency: number, worker: (item: T) => Promise<R>): Promise<R[]> {
  const results = new Array<R>(items.length);
  let next = 0;
  const workers = Array.from({ length: Math.min(concurrency, items.length) }, async () => {
    while (true) {
      const idx = next++;
      if (idx >= items.length) return;
      results[idx] = await worker(items[idx]);
    }
  });
  await Promise.all(workers);
  return results;
}

interface CoreHandle {
  url: string;
  instanceId: string;
  token: string;
  child: ChildProcess;
  waitForExit: (timeoutMs?: number) => Promise<number | null>;
}

async function startCoreServer(coreBin: string, dataDir: string): Promise<CoreHandle> {
  const child = spawn(coreBin, ['--data-dir', dataDir, '--port', '0', '--print-ready'], {
    cwd: repo,
    windowsHide: true,
    stdio: ['ignore', 'pipe', 'pipe'],
    env: makeCleanEnv({}),
  });

  let stdout = '';
  let stderr = '';
  let exited = false;
  let exitCode: number | null = null;
  const exitPromise = new Promise<number | null>((resolve, reject) => {
    child.once('error', reject);
    child.once('exit', code => {
      exited = true;
      exitCode = code;
      resolve(code);
    });
  });

  const url = await new Promise<string>((resolve, reject) => {
    let resolvedUrl: string | null = null;
    const deadline = setTimeout(() => {
      reject(new Error(`agent-fleet-core startup timed out.\nstdout: ${stdout}\nstderr: ${stderr}`));
    }, 15_000);

    const checkReady = () => {
      const match = stdout.match(/Agent fleet server on (http:\/\/127\.0\.0\.1:\d+)/);
      if (match) resolvedUrl = match[1];
      if (resolvedUrl && /\bREADY\b/.test(stdout)) {
        clearTimeout(deadline);
        resolve(resolvedUrl);
      }
    };

    child.stdout?.on('data', chunk => {
      stdout += String(chunk);
      checkReady();
    });
    child.stderr?.on('data', chunk => {
      stderr += String(chunk);
    });
    exitPromise.then(
      code => {
        if (!resolvedUrl || !/\bREADY\b/.test(stdout)) {
          clearTimeout(deadline);
          reject(new Error(`agent-fleet-core exited early (${code}).\nstdout: ${stdout}\nstderr: ${stderr}`));
        }
      },
      err => {
        clearTimeout(deadline);
        reject(err);
      },
    );
  });

  const coreToken = (await readFile(path.join(dataDir, 'token'), 'utf8')).trim();
  assert.ok(coreToken.length > 0, 'core token must be non-empty');
  const serverInfo = JSON.parse(await readFile(path.join(dataDir, 'server.json'), 'utf8')) as {
    url?: string;
    instanceId?: string;
  };
  assert.equal(serverInfo.url, url, 'server.json url must match bound stdout url');
  assert.ok(serverInfo.instanceId && serverInfo.instanceId.length > 0, 'server.json instanceId must exist');

  return {
    url,
    instanceId: serverInfo.instanceId,
    token: coreToken,
    child,
    async waitForExit(timeoutMs = 10_000) {
      if (exited) return exitCode;
      return await Promise.race([
        exitPromise,
        new Promise<never>((_, reject) =>
          setTimeout(() => reject(new Error('agent-fleet-core shutdown timed out')), timeoutMs),
        ),
      ]);
    },
  };
}

async function stopCoreServer(handle: CoreHandle | null): Promise<void> {
  if (!handle) return;
  try {
    const res = await fetch(`${handle.url}/api/shutdown`, {
      method: 'POST',
      headers: { 'x-fleet-token': handle.token },
    });
    assert.ok(res.status === 200 || res.status === 202, `Expected 200/202 on shutdown, got ${res.status}`);
    const code = await handle.waitForExit(10_000);
    assert.equal(code, 0, `agent-fleet-core exited with ${code} on clean shutdown`);
  } catch (err) {
    if (!handle.child.killed) {
      handle.child.kill();
    }
    throw err;
  }
}

interface ConnectionHistoryEntry {
  id: string;
  toolId: string;
  toolName: string;
  pid?: number | null;
  projectName?: string | null;
  cwd?: string | null;
  lastCommand: string;
  connectedAt: number;
  lastSeenAt: number;
  requestCount: number;
  instanceId?: string | null;
}

const capturedPaths: string[] = [];

try {
  let address = '';
  if (needsFixtureServer && app && store) {
    address = await app.listen({ host: '127.0.0.1', port: 0 });
    config.port = Number(new URL(address).port);
    await writeFile(path.join(directory, 'fleet.config.json'), JSON.stringify(config));

    const plan = store.createPlan({ name: 'Native smoke', repoPath: directory, baseBranch: 'main' });
    const task = store.createTask({
      planId: plan.id,
      title: 'Kiểm chứng Slint',
      agent: 'fake',
      branch: 'fixture',
      worktreePath: directory,
      checkCmd: null,
    });
    const runInfo = store.createRun({ taskId: task.id, agent: 'fake', brief: 'fixture', note: null });
    store.appendEvent(runInfo.id, { kind: 'message', text: 'Tiếng Việt · nhật ký thật qua HTTP' });
  }

  let httpOutput = '';
  let terminalOutput = '';

  // 1. Live Fastify HTTP + ConPTY smoke against built Slint UI binary
  if (!options.skipLive) {
    httpOutput = (await run(['--smoke'])).toString('utf8');
    assert.match(httpOutput, /SMOKE OK: 1 jobs; selected log [1-9]\d* bytes/);

    terminalOutput = (await run(['--fixture-terminal-smoke'])).toString('utf8');
    assert.match(terminalOutput, /TERMINAL SMOKE OK/);

    const liveTermBuf = await run(['--open-agent', 'codex', '--terminal', '--capture', '-']);
    assertPng(liveTermBuf, undefined, undefined, 'live-terminal');
    const liveTermPath = path.join(capturesDir, 'live-terminal.png');
    await writeFile(liveTermPath, liveTermBuf);
    capturedPaths.push(liveTermPath);

    const liveJobsPath = path.join(capturesDir, 'live-jobs-1440x900.png');
    await run(['--page', 'jobs', '--width', '1440', '--height', '900', '--capture', liveJobsPath]);
    assertPng(await readFile(liveJobsPath), 1440, 900, 'live-jobs-1440x900');
    capturedPaths.push(liveJobsPath);
  }

  // 2. Full 8 views + Settings modal screenshot matrix (or filtered subset)
  const matrixJobs = selectedPages.flatMap(page =>
    selectedVariants.map(variant => ({
      page,
      variant,
      outPath: path.join(capturesDir, `${page}-${variant.label}.png`),
    })),
  );

  const matrixResults = await runPool(matrixJobs, 6, async item => {
    await run([
      '--demo',
      '--page',
      item.page,
      item.variant.themeFlag,
      '--width',
      String(item.variant.width),
      '--height',
      String(item.variant.height),
      '--capture',
      item.outPath,
    ]);
    const buf = await readFile(item.outPath);
    const meta = assertPng(buf, item.variant.width, item.variant.height, `${item.page}-${item.variant.label}`);
    return { ...item, ...meta };
  });

  for (const res of matrixResults) {
    capturedPaths.push(res.outPath);
  }

  // Warm settings sanity capture
  const ranWarm = !options.skipWarm && selectedPages.includes('settings');
  if (ranWarm) {
    const warmSettingsPath = path.join(capturesDir, 'settings-1440x900-warm.png');
    await run([
      '--demo',
      '--page',
      'settings',
      '--style',
      'warm',
      '--light',
      '--width',
      '1440',
      '--height',
      '900',
      '--capture',
      warmSettingsPath,
    ]);
    assertPng(await readFile(warmSettingsPath), 1440, 900, 'settings-1440x900-warm');
    capturedPaths.push(warmSettingsPath);
  }

  // Verify Fastify fixture session cleanup + no token leaks
  if (!options.skipLive && app) {
    const snapshot = await app.inject({ url: '/api/dashboard', headers: { 'x-fleet-token': token } });
    assert.equal(snapshot.statusCode, 200);
    assert.equal(snapshot.json().terminalSessions.length, 0, 'preview must release its owned terminal');
    assert(!httpOutput.includes(token) && !terminalOutput.includes(token), 'never print credentials');
  }

  // 3. Fleet CLI smoke against Node fixture server
  if (!options.skipCli) {
    assert.ok(existsSync(fleetCliBinary), `Missing fleet.exe next to ${binary}: ${fleetCliBinary}`);
    const fixtureEnv = {
      FLEET_DATA_DIR: directory,
      FLEET_SERVER_URL: address,
      FLEET_TOKEN_FILE: path.join(directory, 'token'),
    };
    const connOut = await runFleetCli(fleetCliBinary, ['connection', '--json'], fixtureEnv);
    const connJson = JSON.parse(connOut);
    assert.equal(connJson.authenticated, true, 'fleet.exe connection --json must report authenticated: true');
    const plansOut = await runFleetCli(fleetCliBinary, ['plan', 'list', '--json'], fixtureEnv);
    const plansJson = JSON.parse(plansOut);
    assert(Array.isArray(plansJson) && plansJson.length >= 1, 'fleet.exe plan list --json must return plans');
    const listOut = await runFleetCli(fleetCliBinary, ['list', '--json'], fixtureEnv);
    const listJson = JSON.parse(listOut);
    assert(Array.isArray(listJson) && listJson.length >= 1, 'fleet.exe list --json must return tasks');
    assert(!connOut.includes(token) && !plansOut.includes(token) && !listOut.includes(token), 'fleet.exe must not leak token');
  }

  // 4. Live agent-fleet-core.exe + fleet.exe connection-history lifecycle & persistence check
  if (!options.skipCore) {
    assert.ok(coreBinary, `Missing agent-fleet-core.exe (or agent_fleet_core.exe) in ${binDir}`);
    const coreDataDir = await mkdtemp(path.join(repo, '.tmp', 'slint-core-history-'));
    let coreHandle: CoreHandle | null = null;
    try {
      coreHandle = await startCoreServer(coreBinary, coreDataDir);
      const coreCliEnv = {
        FLEET_DATA_DIR: coreDataDir,
        FLEET_SERVER_URL: coreHandle.url,
        FLEET_SERVER_INSTANCE: coreHandle.instanceId,
        FLEET_TOKEN_FILE: path.join(coreDataDir, 'token'),
      };

      const corePlanOut = await runFleetCli(fleetCliBinary, ['plan', 'list', '--json'], coreCliEnv, repo);
      assert.ok(Array.isArray(JSON.parse(corePlanOut)), 'core fleet.exe plan list --json must return array');
      const coreListOut = await runFleetCli(fleetCliBinary, ['list', '--json'], coreCliEnv, repo);
      assert.ok(Array.isArray(JSON.parse(coreListOut)), 'core fleet.exe list --json must return array');
      const coreUiSmoke = (await run(['--smoke'], coreDataDir)).toString('utf8');
      assert.match(coreUiSmoke, /SMOKE OK: \d+ jobs; selected log \d+ bytes/);
      assert.ok(
        !corePlanOut.includes(coreHandle.token)
          && !coreListOut.includes(coreHandle.token)
          && !coreUiSmoke.includes(coreHandle.token),
        'fleet.exe / UI smoke against core must not leak token',
      );

      // Fetch history directly without x-fleet-client-* headers so fetch itself isn't recorded
      const histRes1 = await fetch(`${coreHandle.url}/api/connections/history`, {
        headers: { 'x-fleet-token': coreHandle.token },
      });
      assert.equal(histRes1.status, 200, 'GET /api/connections/history must return 200');
      const history1 = (await histRes1.json()) as ConnectionHistoryEntry[];
      assert.ok(Array.isArray(history1) && history1.length >= 1, 'connection history must contain recorded fleet.exe entry');

      const recorded = history1.find(item => item.projectName === path.basename(repo)) ?? history1[0];
      assert.equal(typeof recorded.projectName, 'string', 'history entry must include string projectName');
      assert.ok(recorded.projectName && recorded.projectName.length > 0, 'projectName must be non-empty');
      assert.equal(typeof recorded.pid, 'number', 'history entry must include numeric pid');
      assert.ok(recorded.pid && Number.isInteger(recorded.pid) && recorded.pid > 0, 'pid must be positive integer');
      assert.equal(typeof recorded.requestCount, 'number', 'history entry must include numeric requestCount');
      assert.ok(recorded.requestCount >= 2, `expected requestCount >= 2 across 2 fleet.exe calls, got ${recorded.requestCount}`);
      assert.equal(typeof recorded.connectedAt, 'number', 'history entry must include numeric connectedAt');
      assert.ok(recorded.connectedAt > 0, 'connectedAt must be positive epoch ms');

      const historyFilePath = path.join(coreDataDir, 'connection-history.json');
      assert.ok(existsSync(historyFilePath), `connection-history.json must be written to ${coreDataDir}`);
      const persistedDisk = JSON.parse(await readFile(historyFilePath, 'utf8')) as {
        version: number;
        entries: ConnectionHistoryEntry[];
      };
      assert.equal(persistedDisk.version, 1, 'connection-history.json version must be 1');
      assert.ok(persistedDisk.entries.length >= 1, 'connection-history.json must contain entries');

      // Restart agent-fleet-core on the SAME data_dir and verify history survives restart
      await stopCoreServer(coreHandle);
      coreHandle = null;

      coreHandle = await startCoreServer(coreBinary, coreDataDir);
      const histResAfterRestart = await fetch(`${coreHandle.url}/api/connections/history`, {
        headers: { 'x-fleet-token': coreHandle.token },
      });
      assert.equal(histResAfterRestart.status, 200, 'GET /api/connections/history after restart must return 200');
      const historyAfterRestart = (await histResAfterRestart.json()) as ConnectionHistoryEntry[];
      assert.equal(historyAfterRestart.length, history1.length, 'connection history length must survive core restart');
      const survived = historyAfterRestart.find(item => item.id === recorded.id);
      assert.ok(survived, `recorded entry ${recorded.id} must survive core restart`);
      assert.equal(survived.projectName, recorded.projectName);
      assert.equal(survived.pid, recorded.pid);
      assert.equal(survived.requestCount, recorded.requestCount);
      assert.equal(survived.connectedAt, recorded.connectedAt);

      // Clear via DELETE /api/connections/history and verify cleared in memory & on disk
      const delRes = await fetch(`${coreHandle.url}/api/connections/history`, {
        method: 'DELETE',
        headers: { 'x-fleet-token': coreHandle.token },
      });
      assert.equal(delRes.status, 200, 'DELETE /api/connections/history must return 200');
      const delJson = (await delRes.json()) as { ok?: boolean };
      assert.equal(delJson.ok, true, 'DELETE /api/connections/history must return { ok: true }');

      const histResAfterDelete = await fetch(`${coreHandle.url}/api/connections/history`, {
        headers: { 'x-fleet-token': coreHandle.token },
      });
      assert.equal(histResAfterDelete.status, 200, 'GET /api/connections/history after delete must return 200');
      const historyAfterDelete = (await histResAfterDelete.json()) as ConnectionHistoryEntry[];
      assert.equal(historyAfterDelete.length, 0, 'connection history must be empty after DELETE');

      const persistedAfterDelete = JSON.parse(await readFile(historyFilePath, 'utf8')) as {
        entries: ConnectionHistoryEntry[];
      };
      assert.equal(persistedAfterDelete.entries.length, 0, 'connection-history.json must persist empty entries after DELETE');

      console.log(
        `CONNECTION HISTORY OK: recorded project=${recorded.projectName} pid=${recorded.pid} requestCount=${recorded.requestCount} connectedAt=${recorded.connectedAt}; survived restart; cleared on DELETE`,
      );
    } finally {
      if (coreHandle) {
        await stopCoreServer(coreHandle).catch(() => {
          coreHandle?.child.kill();
        });
      }
    }
  }

  if (!options.skipLive) {
    console.log(httpOutput.trim());
    console.log(terminalOutput.trim());
  }
  if (!options.skipCli) {
    console.log('FLEET CLI SMOKE OK: connection + plan list + task list JSON verified');
  }
  if (isUnfiltered) {
    console.log(
      `GUI CAPTURE OK: ${capturedPaths.length} PNGs rendered (${matrixResults.length} 8-view+settings matrix across 1440x900/768x1024/375x812 x light/dark + live + warm)`,
    );
  } else {
    const scopeParts = [
      `${matrixResults.length} filtered matrix PNGs (${selectedPages.join(',')} x ${selectedVariants.map(v => v.label).join(',')})`,
      ...(options.skipLive ? [] : ['live']),
      ...(ranWarm ? ['warm'] : []),
    ];
    console.log(`GUI CAPTURE OK: ${capturedPaths.length} PNGs rendered (${scopeParts.join(' + ')})`);
  }
  for (const p of capturedPaths) {
    console.log(`PNG: ${p}`);
  }
  if (!options.skipLive) {
    console.log('GUI SHUTDOWN OK: native terminal rendered; app exited and released its session');
    console.log('SESSION CLEANUP OK: no owned terminals remain');
  }
} finally {
  if (pty) pty.killAll();
  if (service) await service.close();
  if (app) await app.close();
  if (store) store.close();
}

// Match server/main.ts shutdown after awaited cleanup: node-pty's Windows
// conout worker may retain a MessagePort after its child has already exited.
process.exit(0);
