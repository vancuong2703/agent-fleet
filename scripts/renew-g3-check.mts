/**
 * P6 Gate G3 Portable Clean-Room, Build Security & UIA Accessibility Probe.
 *
 * Audits:
 *   1. Cargo/Production features (`native-slint/Cargo.toml` & `Cargo.lock`):
 *      verifies Slint MCP & testing-backend are disabled, and
 *      `renderer-software` + `accessibility` are enabled.
 *   2. Package notices & secrets (`dist/AgentFleetSlint-<ver>/`):
 *      verifies `dependencies.json`, `licenses/`, Slint attribution, <= 80 MiB
 *      unpacked size, and zero repo dev secrets/runtime artifacts inside dist.
 *   3. Clean-room isolated portable run:
 *      copies `dist/AgentFleetSlint-<ver>/` outside the repository root (no
 *      `node_modules`, no `.tmp/rust-portable`) and verifies standalone
 *      `agent-fleet-core.exe --print-ready`, `fleet.exe`, `AgentFleetSlint.exe --smoke`,
 *      `--demo --capture`, clean shutdown, and `fleet.exe db check`.
 *   4. Accessibility UIA probe:
 *      launches `AgentFleetSlint.exe --demo`, probes Windows UI Automation
 *      (`System.Windows.Automation` / AccessKit tree), verifies non-empty
 *      control tree + named controls, and closes cleanly.
 */
import assert from 'node:assert/strict';
import { execFile, spawn, type ChildProcess } from 'node:child_process';
import { existsSync, readdirSync } from 'node:fs';
import { cp, lstat, mkdir, mkdtemp, readFile, readdir, rm, stat, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';

const root = path.resolve(import.meta.dirname, '..');
const tmpRoot = path.join(root, '.tmp');
const MiB = 1024 * 1024;
const PNG_SIGNATURE = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
const SECRET_PATTERN = /\b(?:sk-[A-Za-z0-9_-]{6,}|eyJ[A-Za-z0-9_.-]{10,})|-----BEGIN [A-Z ]*PRIVATE KEY-----|authorization\s*:\s*bearer\s+\S{6,}/i;

const secrets = new Set<string>();
const liveChildren = new Set<ChildProcess>();

interface Options {
  distDir: string | null;
  skipCleanRoom: boolean;
  skipUia: boolean;
  writeDoc: string | null;
  help: boolean;
}

interface DependencyEntry {
  name: string;
  version: string;
  license: string | null;
  repository: string | null;
}

function usage(): void {
  console.log(`Usage: npx tsx scripts/renew-g3-check.mts [options]

  --dist-dir <path>    explicit dist/AgentFleetSlint-<version> folder (default: latest in dist/)
  --skip-clean-room    skip isolated clean-room copy & standalone portable verification
  --skip-uia           skip Windows UIAutomation (AccessKit) accessibility probe
  --write-doc <path>   also write JSON report to a repo-relative path
  --help               print this help and exit`);
}

function parseArgs(argv: string[]): Options {
  const options: Options = {
    distDir: null,
    skipCleanRoom: false,
    skipUia: false,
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
      case '--dist-dir': options.distDir = nextVal(); break;
      case '--skip-clean-room': options.skipCleanRoom = true; break;
      case '--skip-uia': options.skipUia = true; break;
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

function resolveDistDir(explicit: string | null): { dir: string; version: string } {
  const pattern = /^AgentFleetSlint-(\d+\.\d+\.\d+)$/;
  if (explicit) {
    const resolved = path.resolve(root, explicit);
    if (!existsSync(resolved)) throw new Error(`--dist-dir does not exist: ${resolved}`);
    const m = pattern.exec(path.basename(resolved));
    return { dir: resolved, version: m?.[1] ?? 'unknown' };
  }
  const dist = path.join(root, 'dist');
  if (!existsSync(dist)) throw new Error('dist/ directory does not exist');
  const candidates = readdirSync(dist, { withFileTypes: true })
    .filter(e => e.isDirectory())
    .map(e => ({ name: e.name, version: pattern.exec(e.name)?.[1] }))
    .filter((e): e is { name: string; version: string } => e.version !== undefined)
    .sort((a, b) => b.version.localeCompare(a.version, 'en', { numeric: true }));
  if (candidates.length === 0) throw new Error('No dist/AgentFleetSlint-<version> directory found');
  return { dir: path.join(dist, candidates[0]!.name), version: candidates[0]!.version };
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
        cwd: options.cwd ?? os.tmpdir(),
        env: options.env ?? process.env,
        shell: false,
        windowsHide: true,
        encoding: 'utf8',
        timeout: options.timeout ?? 30_000,
        maxBuffer: 16 * MiB,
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

async function mainWindowHandle(pid: number): Promise<number> {
  try {
    const res = await execFilePromise(
      'powershell.exe',
      ['-NoProfile', '-NonInteractive', '-Command', `$p=Get-Process -Id ${pid} -ErrorAction SilentlyContinue; if ($p) { [int64]$p.MainWindowHandle } else { 0 }`],
      { timeout: 10_000 },
    );
    return Number(res.stdout.trim()) || 0;
  } catch {
    return 0;
  }
}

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
    const res = await execFilePromise(
      'powershell.exe',
      ['-NoProfile', '-NonInteractive', '-Command', script],
      { timeout: 10_000 },
    );
    return res.stdout.trim().toLowerCase().endsWith('true');
  } catch {
    return false;
  }
}

function assertNoSecretsInText(text: string, label: string): void {
  for (const s of secrets) {
    if (text.includes(s)) throw new Error(`${label} leaked runtime token`);
  }
  const match = SECRET_PATTERN.exec(text);
  if (match) {
    throw new Error(`${label} matched sensitive secret pattern (${match[0].slice(0, 12)}...)`);
  }
}

async function readJsonFile<T>(filePath: string): Promise<T> {
  const raw = await readFile(filePath, 'utf8');
  return JSON.parse(raw.replace(/^\uFEFF/, '')) as T;
}

// ── 1. Cargo / Production Feature Audit ──────────────────────────────────────

const LOCAL_WORKSPACE_CRATES = [
  'agent-fleet-slint',
  'agent-fleet-core',
  'fleet-cli',
  'fleet-slint-ui',
] as const;
const LOCAL_WORKSPACE_CRATE_SET = new Set<string>(LOCAL_WORKSPACE_CRATES);
const FORBIDDEN_CARGO_TOKENS = [
  'testing-backend',
  'backend-testing',
  'experimental',
  'slint-mcp',
  'mcp',
  'live-preview',
  'slint-interpreter',
] as const;
const REQUIRED_SLINT_FEATURES = ['std', 'backend-winit', 'renderer-software', 'accessibility'] as const;

function assertNoForbiddenCargoTokens(tomlText: string, label: string): string[] {
  const tomlLower = tomlText.toLowerCase();
  const forbidden = FORBIDDEN_CARGO_TOKENS.filter(tok => tomlLower.includes(tok));
  assert.equal(forbidden.length, 0, `${label} contains forbidden testing/MCP tokens: ${forbidden.join(', ')}`);
  return forbidden;
}

async function auditSlintManifest(tomlPath: string, label: string): Promise<string[]> {
  assert.ok(existsSync(tomlPath), `Missing Slint workspace manifest: ${label}`);
  const cargoToml = await readFile(tomlPath, 'utf8');
  const slintLine = cargoToml.split(/\r?\n/).find(line => /^\s*slint\s*=/.test(line)) ?? '';
  assert.ok(slintLine.length > 0, `${label} must declare slint dependency`);
  assert.ok(/default-features\s*=\s*false/.test(slintLine), `slint must set default-features = false in ${label}`);

  const featuresMatch = /features\s*=\s*\[([^\]]*)\]/.exec(slintLine);
  const enabledFeatures = featuresMatch
    ? [...featuresMatch[1]!.matchAll(/"([^"]+)"/g)].map(m => m[1]!)
    : [];

  for (const req of REQUIRED_SLINT_FEATURES) {
    assert.ok(enabledFeatures.includes(req), `${label} slint features missing required "${req}"`);
  }
  assertNoForbiddenCargoTokens(cargoToml, label);
  return enabledFeatures;
}

async function auditCargoFeatures(distDir: string): Promise<Record<string, unknown>> {
  const cargoTomlPath = path.join(root, 'native-slint', 'Cargo.toml');
  const uiCargoTomlPath = path.join(root, 'native-slint', 'crates', 'fleet-slint-ui', 'Cargo.toml');
  const coreCargoTomlPath = path.join(root, 'native-slint', 'crates', 'agent-fleet-core', 'Cargo.toml');
  const cliCargoTomlPath = path.join(root, 'native-slint', 'crates', 'fleet-cli', 'Cargo.toml');
  const cargoLockPath = path.join(root, 'native-slint', 'Cargo.lock');
  const depsJsonPath = path.join(distDir, 'dependencies.json');

  const enabledFeatures = await auditSlintManifest(cargoTomlPath, 'native-slint/Cargo.toml');
  const uiSlintFeatures = await auditSlintManifest(uiCargoTomlPath, 'native-slint/crates/fleet-slint-ui/Cargo.toml');

  for (const [cratePath, label] of [
    [coreCargoTomlPath, 'native-slint/crates/agent-fleet-core/Cargo.toml'],
    [cliCargoTomlPath, 'native-slint/crates/fleet-cli/Cargo.toml'],
  ] as const) {
    assert.ok(existsSync(cratePath), `Missing workspace manifest: ${label}`);
    const content = await readFile(cratePath, 'utf8');
    assertNoForbiddenCargoTokens(content, label);
    assert.ok(!/^\s*slint(?:-build)?\s*=/m.test(content), `${label} must not depend on slint`);
  }

  const cargoLock = await readFile(cargoLockPath, 'utf8');
  const depsJson = await readJsonFile<DependencyEntry[]>(depsJsonPath);

  // Parse Cargo.lock package names to verify no MCP or interpreter crates exist,
  // and check dependencies.json (built from Windows target `cargo tree`) has no testing-backend.
  const lockPackageNames = [...cargoLock.matchAll(/^\[\[package\]\]\r?\nname\s*=\s*"([^"]+)"/gm)].map(m => m[1]!);
  const lockMcpPackages = lockPackageNames.filter(name => /(?:^|-)mcp(?:$|-)|slint-interpreter|testing-backend/i.test(name));
  assert.equal(lockMcpPackages.length, 0, `Cargo.lock contains forbidden packages: ${lockMcpPackages.join(', ')}`);

  const builtPackageNames = depsJson.map(d => d.name);
  const forbiddenBuilt = builtPackageNames.filter(name =>
    /i-slint-backend-testing|testing-backend|slint-interpreter|(?:^|-)mcp(?:$|-)/i.test(name),
  );
  assert.equal(forbiddenBuilt.length, 0, `Built dependencies.json contains forbidden packages: ${forbiddenBuilt.join(', ')}`);

  for (const requiredCrate of ['slint', 'i-slint-renderer-software', 'i-slint-backend-winit', 'accesskit', 'accesskit_windows']) {
    assert.ok(builtPackageNames.includes(requiredCrate), `dependencies.json missing required production crate "${requiredCrate}"`);
  }

  const lockHasTestingOptionalEdge = lockPackageNames.includes('i-slint-backend-testing');

  return {
    status: 'passed',
    cargoToml: path.relative(root, cargoTomlPath),
    uiCargoToml: path.relative(root, uiCargoTomlPath),
    slintFeatures: enabledFeatures,
    uiSlintFeatures,
    requiredFeaturesPresent: [...REQUIRED_SLINT_FEATURES],
    forbiddenInCargoToml: [],
    workspaceCratesBuilt: builtPackageNames.filter(name => LOCAL_WORKSPACE_CRATE_SET.has(name)),
    lockTotalPackages: lockPackageNames.length,
    lockMcpOrForbiddenPackages: lockMcpPackages,
    lockHasUnlinkedTestingOptionalEdge: lockHasTestingOptionalEdge,
    builtForbiddenPackages: forbiddenBuilt,
  };
}

// ── 2. Package Notices & Secrets Audit ───────────────────────────────────────

async function walkFiles(dir: string): Promise<{ files: string[]; bytes: number }> {
  const files: string[] = [];
  let bytes = 0;
  for (const entry of await readdir(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    const info = await lstat(full);
    if (info.isSymbolicLink()) {
      throw new Error(`Portable package must not contain symlinks/junctions: ${full}`);
    }
    if (entry.isDirectory()) {
      const sub = await walkFiles(full);
      files.push(...sub.files);
      bytes += sub.bytes;
    } else {
      files.push(full);
      bytes += info.size;
    }
  }
  return { files, bytes };
}

async function auditPortablePackage(distDir: string): Promise<Record<string, unknown>> {
  const requiredTopFiles = ['AgentFleetSlint.exe', 'agent-fleet-core.exe', 'fleet.exe', 'README.md', 'Demo.cmd', 'dependencies.json'];
  for (const file of requiredTopFiles) {
    assert.ok(existsSync(path.join(distDir, file)), `Portable package missing required file: ${file}`);
  }
  const licensesDir = path.join(distDir, 'licenses');
  assert.ok(existsSync(licensesDir), 'Portable package missing licenses/ directory');

  const deps = await readJsonFile<DependencyEntry[]>(path.join(distDir, 'dependencies.json'));
  assert.ok(Array.isArray(deps) && deps.length > 0, 'dependencies.json must be a non-empty array');

  const slintEntry = deps.find(d => d.name === 'slint');
  assert.ok(slintEntry, 'dependencies.json must contain "slint"');
  assert.ok(slintEntry.license && slintEntry.license.length > 0, 'slint entry must declare license');

  const slintLicenseDir = path.join(licensesDir, `slint-${slintEntry.version}`);
  assert.ok(existsSync(slintLicenseDir), `Missing Slint notice directory: licenses/slint-${slintEntry.version}`);
  const slintNoticeWalk = await walkFiles(slintLicenseDir);
  assert.ok(slintNoticeWalk.files.length >= 1 && slintNoticeWalk.bytes > 0, 'Slint license notice files must be non-empty');

  let missingLicenseDirs = 0;
  let nonEmptyNoticeDirs = 0;
  for (const dep of deps) {
    if (!LOCAL_WORKSPACE_CRATE_SET.has(dep.name)) {
      assert.ok(dep.license && dep.license.length > 0, `External dependency ${dep.name}@${dep.version} missing license field`);
    }
    const dir = path.join(licensesDir, `${dep.name}-${dep.version}`);
    if (!existsSync(dir)) {
      missingLicenseDirs += 1;
      continue;
    }
    const sub = await walkFiles(dir);
    if (sub.files.length > 0 && sub.bytes > 0) nonEmptyNoticeDirs += 1;
  }
  assert.equal(missingLicenseDirs, 0, `${missingLicenseDirs} dependency folders missing under licenses/`);

  const walked = await walkFiles(distDir);
  const unpackedMiB = round(walked.bytes / MiB, 2);
  assert.ok(walked.bytes <= 80 * MiB, `Portable unpacked size ${unpackedMiB} MiB exceeds 80 MiB target`);

  const forbiddenNames = new Set([
    'token', 'fleet.db', 'fleet.db-wal', 'fleet.db-shm',
    'server.json', 'server.pid', 'core.lock', '.env',
    'desktop-settings.json', 'connection-history.json', 'node_modules', '.git',
  ]);
  const textExtensions = new Set(['.json', '.md', '.cmd', '.txt', '.toml', '.yml', '.yaml']);
  let scannedTextFiles = 0;
  for (const file of walked.files) {
    const base = path.basename(file).toLowerCase();
    assert.ok(!forbiddenNames.has(base), `Portable package must not bundle runtime/dev artifact: ${path.relative(distDir, file)}`);
    if (textExtensions.has(path.extname(file).toLowerCase())) {
      const content = await readFile(file, 'utf8');
      scannedTextFiles += 1;
      assertNoSecretsInText(content, `dist/${path.relative(distDir, file)}`);
    }
  }

  return {
    status: 'passed',
    distDir: path.relative(root, distDir),
    fileCount: walked.files.length,
    unpackedBytes: walked.bytes,
    unpackedMiB,
    within80MiBTarget: walked.bytes <= 80 * MiB,
    dependenciesCount: deps.length,
    workspaceCratesInDeps: deps.filter(d => LOCAL_WORKSPACE_CRATE_SET.has(d.name)).map(d => d.name),
    slintVersion: slintEntry.version,
    slintLicense: slintEntry.license,
    slintNoticeFiles: slintNoticeWalk.files.length,
    nonEmptyNoticeDirs,
    scannedTextFiles,
  };
}

// ── 3. Clean-Room Isolated Portable Run (outside repo root) ──────────────────

async function runCleanRoomPortable(distDir: string): Promise<Record<string, unknown>> {
  const cleanRoot = await mkdtemp(path.join(os.tmpdir(), 'fleet-g3-cleanroom-'));
  const appDir = path.join(cleanRoot, 'portable');
  const profileDir = path.join(cleanRoot, 'profile');
  const localAppDataDir = path.join(cleanRoot, 'localappdata');
  await mkdir(profileDir, { recursive: true });
  await mkdir(localAppDataDir, { recursive: true });

  // Copy portable package outside repo root so NO node_modules or .tmp/rust-portable exists in ancestors.
  await cp(distDir, appDir, { recursive: true });

  const sysRoot = process.env.SystemRoot || 'C:\\Windows';
  const cleanRoomEnv: NodeJS.ProcessEnv = {
    SystemRoot: sysRoot,
    SystemDrive: process.env.SystemDrive || 'C:',
    WINDIR: sysRoot,
    COMSPEC: path.join(sysRoot, 'System32', 'cmd.exe'),
    PATHEXT: '.COM;.EXE;.BAT;.CMD',
    OS: 'Windows_NT',
    NUMBER_OF_PROCESSORS: process.env.NUMBER_OF_PROCESSORS || '4',
    PROCESSOR_ARCHITECTURE: process.env.PROCESSOR_ARCHITECTURE || 'AMD64',
    TEMP: cleanRoot,
    TMP: cleanRoot,
    USERPROFILE: cleanRoot,
    APPDATA: cleanRoot,
    LOCALAPPDATA: localAppDataDir,
    PATH: [
      path.join(sysRoot, 'System32'),
      sysRoot,
      path.join(sysRoot, 'System32', 'Wbem'),
      path.join(sysRoot, 'System32', 'WindowsPowerShell', 'v1.0'),
    ].join(';'),
    FLEET_DATA_DIR: profileDir,
  };

  // Provide an isolated empty config on port 0 so we don't collide with any port 4500 instance.
  await writeFile(path.join(profileDir, 'fleet.config.json'), JSON.stringify({ port: 0 }, null, 2) + '\n', 'utf8');

  const coreExe = path.join(appDir, 'agent-fleet-core.exe');
  const cliExe = path.join(appDir, 'fleet.exe');
  const uiExe = path.join(appDir, 'AgentFleetSlint.exe');

  let coreChild: ChildProcess | null = null;
  let baseUrl = '';
  let coreToken = '';
  let exitedCode: number | null = null;

  try {
    const coreStarted = performance.now();
    coreChild = spawn(coreExe, ['--data-dir', profileDir, '--port', '0', '--print-ready'], {
      cwd: appDir,
      env: cleanRoomEnv,
      stdio: ['ignore', 'pipe', 'pipe'],
      windowsHide: true,
    });
    const corePid = coreChild.pid;
    if (corePid === undefined) throw new Error('Clean-room agent-fleet-core.exe did not provide a PID');
    liveChildren.add(coreChild);

    let stdout = '';
    let stderr = '';
    const coreExitPromise = new Promise<number>(resolve => {
      coreChild!.once('exit', (code, signal) => {
        exitedCode = code ?? (signal ? 1 : 0);
        liveChildren.delete(coreChild!);
        resolve(exitedCode);
      });
    });

    baseUrl = await new Promise<string>((resolve, reject) => {
      let url: string | null = null;
      let ready = false;
      const timer = setTimeout(() => {
        void taskkill(corePid);
        reject(new Error(`Clean-room core READY timeout.\nstdout:\n${stdout}\nstderr:\n${stderr}`));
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
      coreChild!.stdout?.setEncoding('utf8');
      coreChild!.stderr?.setEncoding('utf8');
      coreChild!.stdout?.on('data', chunk => { stdout += chunk; check(); });
      coreChild!.stderr?.on('data', chunk => { if (stderr.length < 4000) stderr += chunk; });
      coreChild!.once('error', err => { clearTimeout(timer); reject(err); });
      void coreExitPromise.then(code => {
        if (!url || !ready) {
          clearTimeout(timer);
          reject(new Error(`Clean-room core exited early (${code}).\nstdout:\n${stdout}\nstderr:\n${stderr}`));
        }
      });
    });
    const coreReadyMs = round(performance.now() - coreStarted, 1);

    coreToken = (await readFile(path.join(profileDir, 'token'), 'utf8')).trim();
    assert.ok(coreToken.length >= 16, 'Clean-room core token must exist');
    secrets.add(coreToken);
    const serverInfo = JSON.parse(await readFile(path.join(profileDir, 'server.json'), 'utf8')) as {
      url?: string;
      instanceId?: string;
    };
    assert.equal(serverInfo.url, baseUrl);
    assert.ok(serverInfo.instanceId, 'Clean-room server.json instanceId missing');

    const cliEnv: NodeJS.ProcessEnv = {
      ...cleanRoomEnv,
      FLEET_SERVER_URL: baseUrl,
      FLEET_SERVER_INSTANCE: serverInfo.instanceId,
      FLEET_TOKEN_FILE: path.join(profileDir, 'token'),
    };

    const connRes = await execFilePromise(cliExe, ['connection', '--json'], { cwd: appDir, env: cliEnv, timeout: 15_000 });
    assert.equal(connRes.code, 0, `Clean-room fleet connection failed: ${connRes.stderr}`);
    assertNoSecretsInText(connRes.stdout + connRes.stderr, 'clean-room fleet connection');
    const connJson = JSON.parse(connRes.stdout) as { authenticated?: boolean; instanceId?: string };
    assert.equal(connJson.authenticated, true, 'Clean-room fleet connection must authenticate');

    const plansRes = await execFilePromise(cliExe, ['plan', 'list', '--json'], { cwd: appDir, env: cliEnv, timeout: 15_000 });
    assert.equal(plansRes.code, 0, `Clean-room fleet plan list failed: ${plansRes.stderr}`);
    assertNoSecretsInText(plansRes.stdout + plansRes.stderr, 'clean-room fleet plan list');
    assert.ok(Array.isArray(JSON.parse(plansRes.stdout)), 'Clean-room fleet plan list must return array');

    const uiSmokeRes = await execFilePromise(uiExe, ['--data-dir', profileDir, '--smoke'], { cwd: appDir, env: cleanRoomEnv, timeout: 20_000 });
    assert.equal(uiSmokeRes.code, 0, `Clean-room AgentFleetSlint --smoke failed: ${uiSmokeRes.stderr}`);
    assertNoSecretsInText(uiSmokeRes.stdout + uiSmokeRes.stderr, 'clean-room UI --smoke');
    assert.match(uiSmokeRes.stdout, /SMOKE OK:/);

    const demoPng = path.join(cleanRoot, 'cleanroom-768.png');
    const demoCapRes = await execFilePromise(
      uiExe,
      ['--demo', '--page', 'dashboard', '--width', '768', '--height', '1024', '--capture', demoPng, '--data-dir', profileDir],
      { cwd: appDir, env: cleanRoomEnv, timeout: 25_000 },
    );
    assert.equal(demoCapRes.code, 0, `Clean-room AgentFleetSlint --demo --capture failed: ${demoCapRes.stderr}`);
    const pngBuf = await readFile(demoPng);
    assert.ok(pngBuf.length > 512 && pngBuf.subarray(0, 8).equals(PNG_SIGNATURE), 'Clean-room --capture PNG must be valid');
    assert.equal(pngBuf.readUInt32BE(16), 768);
    assert.equal(pngBuf.readUInt32BE(20), 1024);

    // Clean shutdown of core
    const shutRes = await fetch(`${baseUrl}/api/shutdown`, {
      method: 'POST',
      headers: { 'x-fleet-token': coreToken },
      signal: AbortSignal.timeout(5000),
    });
    assert.ok(shutRes.status === 200 || shutRes.status === 202);
    const code = await Promise.race([
      coreExitPromise,
      delay(8000).then(() => -1),
    ]);
    assert.equal(code, 0, `Clean-room core shutdown returned ${code}`);
    coreChild = null;

    // Offline DB check in clean room
    const dbCheckRes = await execFilePromise(cliExe, ['db', 'check', '--json'], { cwd: appDir, env: cleanRoomEnv, timeout: 15_000 });
    assert.equal(dbCheckRes.code, 0, `Clean-room fleet db check failed: ${dbCheckRes.stderr}`);
    const dbCheckJson = JSON.parse(dbCheckRes.stdout) as { ok?: boolean };
    assert.equal(dbCheckJson.ok, true, 'Clean-room fleet db check must report ok: true');

    return {
      status: 'passed',
      isolatedDirOutsideRepo: cleanRoot,
      coreReadyMs,
      fleetConnectionAuthenticated: connJson.authenticated,
      uiSmokeOutput: uiSmokeRes.stdout.trim(),
      demoCapture768Bytes: pngBuf.length,
      coreShutdownExitCode: code,
      dbCheckOk: dbCheckJson.ok,
    };
  } finally {
    if (coreChild && coreChild.pid !== undefined) {
      await taskkill(coreChild.pid);
    }
    await rm(cleanRoot, { recursive: true, force: true }).catch(() => {});
  }
}

// ── 4. Accessibility UIA Probe (System.Windows.Automation / AccessKit) ───────

async function runUiaAccessibilityProbe(distDir: string, resultDir: string): Promise<Record<string, unknown>> {
  const exe = path.join(distDir, 'AgentFleetSlint.exe');
  const uiaProfile = path.join(resultDir, 'uia profile');
  await mkdir(uiaProfile, { recursive: true });

  const child = spawn(exe, ['--demo', '--width', '1280', '--height', '800', '--data-dir', uiaProfile], {
    cwd: distDir,
    windowsHide: false,
    stdio: 'ignore',
  });
  const pid = child.pid;
  if (pid === undefined) throw new Error('AgentFleetSlint.exe --demo did not return a PID');
  liveChildren.add(child);

  try {
    const hwndDeadline = performance.now() + 20_000;
    let hwnd = 0;
    while (performance.now() < hwndDeadline) {
      if (child.exitCode !== null) throw new Error(`AgentFleetSlint.exe --demo exited early (${child.exitCode})`);
      hwnd = await mainWindowHandle(pid);
      if (hwnd !== 0) break;
      await delay(250);
    }
    assert.ok(hwnd !== 0, 'AgentFleetSlint.exe --demo did not expose a MainWindowHandle within 20s');

    const psScript = `
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes

$root = [System.Windows.Automation.AutomationElement]::RootElement
$cond = New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::ProcessIdProperty, ${pid})

$win = $null
$desc = $null
for ($i = 0; $i -lt 20; $i++) {
  $win = $root.FindFirst([System.Windows.Automation.TreeScope]::Children, $cond)
  if ($win -ne $null) {
    $desc = $win.FindAll([System.Windows.Automation.TreeScope]::Descendants, [System.Windows.Automation.Condition]::TrueCondition)
    if ($desc -ne $null -and $desc.Count -ge 5) { break }
  }
  Start-Sleep -Milliseconds 300
}

if ($win -eq $null) {
  [PSCustomObject]@{ windowFound = $false; descendantCount = 0 } | ConvertTo-Json -Compress
  exit 0
}

$counts = @{}
$names = New-Object System.Collections.Generic.List[string]
for ($idx = 0; $idx -lt $desc.Count; $idx++) {
  $el = $desc.Item($idx)
  $ct = $el.Current.ControlType.ProgrammaticName
  if (-not $ct) { $ct = 'Unknown' }
  if ($counts.ContainsKey($ct)) { $counts[$ct] = $counts[$ct] + 1 } else { $counts[$ct] = 1 }
  $nm = $el.Current.Name
  if ($nm -and $nm.Trim().Length -gt 0 -and $names.Count -lt 30) {
    $trimmed = $nm.Trim()
    if (-not $names.Contains($trimmed)) { $names.Add($trimmed) }
  }
}

[PSCustomObject]@{
  windowFound = $true
  windowName = $win.Current.Name
  windowControlType = $win.Current.ControlType.ProgrammaticName
  descendantCount = $desc.Count
  controlTypes = $counts
  namedControlsSample = @($names)
} | ConvertTo-Json -Depth 4 -Compress
`.trim();

    const uiaRes = await execFilePromise('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', psScript], { timeout: 25_000 });
    assert.equal(uiaRes.code, 0, `UIA probe PowerShell failed: ${uiaRes.stderr}`);
    const uia = JSON.parse(uiaRes.stdout.trim()) as {
      windowFound: boolean;
      windowName?: string;
      windowControlType?: string;
      descendantCount: number;
      controlTypes?: Record<string, number>;
      namedControlsSample?: string[];
    };

    assert.equal(uia.windowFound, true, 'UIAutomation could not find AgentFleetSlint top-level window');
    assert.ok(uia.descendantCount >= 10, `Expected >= 10 UIA descendant controls via AccessKit, got ${uia.descendantCount}`);
    assert.ok((uia.namedControlsSample?.length ?? 0) >= 5, `Expected >= 5 named accessible controls, got ${uia.namedControlsSample?.length ?? 0}`);

    const closed = await closeMainWindow(pid);
    const exited = closed ? await waitExit(child, 10_000) : false;
    if (!exited) await taskkill(pid);
    assert.ok(exited, 'AgentFleetSlint.exe --demo did not close cleanly on CloseMainWindow()');
    assert.equal(child.exitCode, 0, `AgentFleetSlint.exe --demo exited with ${child.exitCode}`);
    liveChildren.delete(child);

    return {
      status: 'passed',
      hwnd,
      windowName: uia.windowName ?? null,
      windowControlType: uia.windowControlType ?? null,
      descendantCount: uia.descendantCount,
      controlTypes: uia.controlTypes ?? {},
      namedControlsSample: uia.namedControlsSample ?? [],
      cleanCloseExitCode: child.exitCode,
    };
  } finally {
    if (child.exitCode === null) {
      await taskkill(pid);
    }
    liveChildren.delete(child);
  }
}

// ── Main ─────────────────────────────────────────────────────────────────────

async function main(argv: string[]): Promise<number> {
  let options: Options;
  try { options = parseArgs(argv); }
  catch (err) {
    console.error(`Invalid arguments: ${errorMessage(err)}`);
    usage();
    return 2;
  }
  if (options.help) { usage(); return 0; }

  const resolvedDist = resolveDistDir(options.distDir);
  await mkdir(tmpRoot, { recursive: true });
  const resultDir = await mkdtemp(path.join(tmpRoot, 'renew g3 check '));

  const failures: string[] = [];
  const runCheck = async (name: string, fn: () => Promise<Record<string, unknown>>): Promise<Record<string, unknown>> => {
    try {
      const res = await fn();
      return res;
    } catch (err) {
      const msg = errorMessage(err);
      failures.push(`${name}: ${msg}`);
      return { status: 'failed', error: msg };
    }
  };

  console.log(`RENEW G3 CHECK: auditing ${path.relative(root, resolvedDist.dir)} (v${resolvedDist.version})`);

  const cargoAudit = await runCheck('cargoAudit', () => auditCargoFeatures(resolvedDist.dir));
  console.log(`  cargoAudit: ${String(cargoAudit.status)}`);

  const packageAudit = await runCheck('packageAudit', () => auditPortablePackage(resolvedDist.dir));
  console.log(`  packageAudit: ${String(packageAudit.status)} (${packageAudit.unpackedMiB ?? '?'} MiB unpacked, ${packageAudit.dependenciesCount ?? '?'} deps)`);

  const cleanRoom = options.skipCleanRoom
    ? { status: 'skipped', reason: '--skip-clean-room' }
    : await runCheck('cleanRoom', () => runCleanRoomPortable(resolvedDist.dir));
  console.log(`  cleanRoom: ${String(cleanRoom.status)}`);

  const uiaProbe = options.skipUia
    ? { status: 'skipped', reason: '--skip-uia' }
    : await runCheck('uiaProbe', () => runUiaAccessibilityProbe(resolvedDist.dir, resultDir));
  console.log(`  uiaProbe: ${String(uiaProbe.status)}${uiaProbe.descendantCount !== undefined ? ` (${String(uiaProbe.descendantCount)} UIA controls)` : ''}`);

  const passed = failures.length === 0;
  const report = {
    formatVersion: 1,
    checkedAt: new Date().toISOString(),
    distDir: path.relative(root, resolvedDist.dir),
    version: resolvedDist.version,
    status: passed ? 'passed' : 'failed',
    cargoAudit,
    packageAudit,
    cleanRoom,
    uiaProbe,
    failures,
  };

  const json = JSON.stringify(report, null, 2) + '\n';
  assertNoSecretsInText(json, 'g3-report.json');
  const reportPath = path.join(resultDir, 'g3-report.json');
  await writeFile(reportPath, json, 'utf8');

  if (options.writeDoc !== null) {
    if (path.isAbsolute(options.writeDoc)) throw new Error('--write-doc must be a repo-relative path');
    const target = path.resolve(root, options.writeDoc);
    if (target !== root && !target.startsWith(root + path.sep)) throw new Error('--write-doc must stay inside the repository');
    await mkdir(path.dirname(target), { recursive: true });
    await writeFile(target, json, 'utf8');
    console.log(`Doc: ${path.relative(root, target)}`);
  }

  console.log(`RENEW G3 CHECK ${passed ? 'OK' : 'FAILED'}: report ${path.relative(root, reportPath)}`);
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
