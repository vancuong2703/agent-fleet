import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { mkdir, mkdtemp, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { buildServer } from '../server/api.js';
import { Bus } from '../server/bus.js';
import { PtyManager } from '../server/pty.js';
import { TaskService } from '../server/service.js';
import { Store } from '../server/store.js';
import type { FleetConfig } from '../server/config.js';

// Real Fleet HTTP/WS + real Windows ConPTY, with a local deterministic shell.
// No agent account, upstream request, user database or repository mutation.
const repo = path.resolve(import.meta.dirname, '..');
await mkdir(path.join(repo, '.tmp'), { recursive: true });
const directory = await mkdtemp(path.join(repo, '.tmp', 'slint smoke tiếng Việt '));
process.env.FLEET_DATA_DIR = directory;
const fixture = path.join(directory, 'terminal-fixture.cjs');
await writeFile(fixture, `
process.stdout.write('\\x1b[32mSLINT_READY\\x1b[0m\\r\\nTiếng Việt\\r\\n');
process.stdin.setEncoding('utf8');
process.stdin.on('data', data => process.stdout.write('ECHO:' + data));
`);
const agent = { bin: null, maxParallel: 1, extraArgs: [] };
const config: FleetConfig = {
  port: 4500,
  agents: { codex: { ...agent, bin: process.execPath }, qodercli: { ...agent }, agy: { ...agent }, opencode: { ...agent }, dsh: { ...agent } },
  maxParallelTotal: 1, timeouts: { totalMin: 1, idleMin: 1 },
};
await writeFile(path.join(directory, 'fleet.config.json'), JSON.stringify(config));
const token = randomBytes(32).toString('hex');
await writeFile(path.join(directory, 'token'), token);
const store = new Store(path.join(directory, 'fleet.db'));
const bus = new Bus();
const service = new TaskService({ store, bus, config });
const pty = new PtyManager(() => { throw new Error('No task PTY in this fixture'); });
const fixturePty = {
  openTarget(id: string, _target: unknown, cols = 80, rows = 24) {
    return pty.openTarget(id, { cmd: process.execPath, args: [fixture], cwd: directory }, cols, rows);
  },
  kill(id: string) { return pty.kill(id); },
};
const app = buildServer({ service, store, bus, token, ptyManager: fixturePty as unknown as PtyManager });
const binary = path.resolve(process.argv[2] ?? path.join(repo, 'native-slint', 'target', 'debug', 'agent-fleet-slint.exe'));
function run(args: string[]): Promise<Buffer> {
  return new Promise((resolve, reject) => {
    const child = spawn(binary, ['--data-dir', directory, ...args], { windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'] });
    const output: Buffer[] = [];
    let errors = '';
    const deadline = setTimeout(() => { child.kill(); reject(new Error('Native smoke timed out')); }, 30_000);
    child.stdout.on('data', data => { output.push(Buffer.from(data)); });
    child.stderr.on('data', data => { errors += String(data); });
    child.once('error', error => { clearTimeout(deadline); reject(error); });
    child.once('exit', code => { clearTimeout(deadline); code === 0 ? resolve(Buffer.concat(output)) : reject(new Error(`Native exit ${code}: ${errors}`)); });
  });
}
try {
  const address = await app.listen({ host: '127.0.0.1', port: 0 });
  config.port = Number(new URL(address).port);
  await writeFile(path.join(directory, 'fleet.config.json'), JSON.stringify(config));
  const plan = store.createPlan({ name: 'Native smoke', repoPath: directory, baseBranch: 'main' });
  const task = store.createTask({ planId: plan.id, title: 'Kiểm chứng Slint', agent: 'fake', branch: 'fixture', worktreePath: directory, checkCmd: null });
  const runInfo = store.createRun({ taskId: task.id, agent: 'fake', brief: 'fixture', note: null });
  store.appendEvent(runInfo.id, { kind: 'message', text: 'Tiếng Việt · nhật ký thật qua HTTP' });
  const http = (await run(['--smoke'])).toString('utf8');
  assert.match(http, /SMOKE OK: 1 jobs; selected log [1-9]\d* bytes/);
  const terminal = (await run(['--fixture-terminal-smoke'])).toString('utf8');
  assert.match(terminal, /TERMINAL SMOKE OK/);
  const capture = await run(['--open-agent', 'codex', '--terminal', '--capture', '-']);
  assert.equal(capture.subarray(0, 8).toString('hex'), '89504e470d0a1a0a');
  await writeFile(path.join(directory, 'live-terminal.png'), capture);
  const jobsCapture = await run(['--page', 'jobs', '--width', '1440', '--height', '900', '--capture', '-']);
  assert.equal(jobsCapture.subarray(0, 8).toString('hex'), '89504e470d0a1a0a');
  const warmSettingsCapture = await run(['--demo', '--page', 'settings', '--style', 'warm', '--width', '1440', '--height', '900', '--capture', '-']);
  assert.equal(warmSettingsCapture.subarray(0, 8).toString('hex'), '89504e470d0a1a0a');
  const compactTermCapture = await run(['--demo', '--page', 'terminal', '--dark', '--width', '375', '--height', '812', '--capture', '-']);
  assert.equal(compactTermCapture.subarray(0, 8).toString('hex'), '89504e470d0a1a0a');
  const snapshot = await app.inject({ url: '/api/dashboard', headers: { 'x-fleet-token': token } });
  assert.equal(snapshot.statusCode, 200);
  assert.equal(snapshot.json().terminalSessions.length, 0, 'preview must release its owned terminal');
  assert(!http.includes(token) && !terminal.includes(token), 'never print credentials');
  console.log(http.trim());
  console.log(terminal.trim());
  console.log('GUI CAPTURE OK: live jobs + warm settings + compact 375px terminal rendered PNGs');
  console.log('GUI SHUTDOWN OK: native terminal rendered; app exited and released its session');
  console.log('SESSION CLEANUP OK: no owned terminals remain');
} finally {
  pty.killAll();
  await service.close();
  await app.close();
  store.close();
}
// Match server/main.ts shutdown after awaited cleanup: node-pty's Windows
// conout worker may retain a MessagePort after its child has already exited.
process.exit(0);
