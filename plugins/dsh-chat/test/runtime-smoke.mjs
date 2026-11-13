// Optional native E2E. Requires the repository's @lydell/node-pty dev harness.
// Uses an isolated DSH home and a local deterministic adapter; no upstream calls.
import assert from 'node:assert/strict';
import childProcess from 'node:child_process';
import { syncBuiltinESMExports } from 'node:module';
import { mkdtempSync, writeFileSync, readFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { safeText, resolveLaunch } from '../src/core.mjs';

const originalFork = childProcess.fork;
childProcess.fork = (modulePath, args, options) => originalFork(modulePath, args, { ...options, windowsHide: true });
syncBuiltinESMExports();
const { default: pty } = await import('@lydell/node-pty');
const { Terminal } = (await import('@xterm/headless')).default;
const screen = new Terminal({ cols: 140, rows: 40, scrollback: 0, allowProposedApi: true });
const home = mkdtempSync(path.join(tmpdir(), 'dsh-chat-native-'));
writeFileSync(path.join(home, 'attachment.txt'), 'Native attachment smoke fixture');
const launcher = fileURLToPath(new URL('../bin/dsh-chat.mjs', import.meta.url));
const patch = path.join(home, 'mock.patch.yml');
const provider = fileURLToPath(new URL('./mock-provider.mjs', import.meta.url));
writeFileSync(patch, `- insert:\n    - id: chat-test-provider\n      name: ${JSON.stringify(provider.replaceAll('\\', '/'))}\n- id: agent-default-model\n  config:\n    provider: local-test\n    model: fast\n- id: session-title-llm\n  disabled: true\n`);
const term = pty.spawn(process.execPath, [launcher, '--cwd', home, '--patch', patch], {
  name: 'xterm-256color', cols: 140, rows: 40, cwd: home,
  env: { ...process.env, DSH_HOME: home, DSH_TEST_MODULES: resolveLaunch().modules, DSH_TEST_REQUESTS: path.join(home, 'requests.jsonl'), DSH_TELEMETRY_DISABLED: '1' },
});
let output = '', ended = false;
let visible = '';
const exit = new Promise(resolve => term.onExit(event => { ended = true; resolve(event.exitCode); }));
term.onData(data => {
  output = (output + data).slice(-1000000);
  screen.write(data, () => { visible = Array.from({ length: screen.rows }, (_, i) => screen.buffer.active.getLine(i)?.translateToString(true) ?? '').join('\n'); });
});
async function until(pattern, timeout = 25000) {
  const start = Date.now();
  while (!pattern.test(visible)) {
    if (ended || Date.now() - start > timeout) throw new Error(`Native TUI did not show ${pattern}:\n${safeText(output).slice(-6000)}`);
    await new Promise(resolve => setTimeout(resolve, 60));
  }
}
async function untilAbsent(pattern, timeout = 10000) {
  const start = Date.now();
  while (pattern.test(visible)) { if (ended || Date.now() - start > timeout) throw new Error(`Dialog did not close: ${pattern}`); await new Promise(resolve => setTimeout(resolve, 60)); }
}
async function send(text) {
  output = ''; term.write(text); await new Promise(resolve => setTimeout(resolve, 120)); term.write('\r'); await new Promise(resolve => setTimeout(resolve, 180));
}
try {
  await until(/Ready/);
  process.stdout.write('Native startup OK\n');
  output = ''; term.write('\x1bOQ'); await until(/Select model/); await until(/DeepSeek Test Code/);
  term.write('code'); await new Promise(resolve => setTimeout(resolve, 100)); term.write('\r'); await until(/Model: DeepSeek Test Code/);
  const preferences = JSON.parse(readFileSync(path.join(home, 'dsh-chat', 'headless.json'), 'utf8'));
  assert.equal(preferences.model, 'local-test/code');
  process.stdout.write('Searchable model picker + persistent selection OK\n');
  output = ''; term.write('\x1bOQ'); await until(/● DeepSeek Test Code/); term.write('\x06'); await until(/Favorites/);
  assert.ok(JSON.parse(readFileSync(path.join(home, 'dsh-chat', 'headless.json'), 'utf8')).favorites.includes('local-test/code'));
  term.write('\x1b'); await new Promise(resolve => setTimeout(resolve, 150));
  term.write('unsent draft'); await new Promise(resolve => setTimeout(resolve, 80)); term.write('\x1bOQ'); await until(/● DeepSeek Test Code/);
  output = ''; term.write('\x1b'); await untilAbsent(/Select model/); await until(/unsent draft/); term.write('\x15'); await new Promise(resolve => setTimeout(resolve, 100));
  output = ''; term.write('\x10'); await until(/Command palette/); term.write('mode'); await new Promise(resolve => setTimeout(resolve, 80)); term.write('\r'); await until(/Plan mode on/);
  output = ''; term.write('\x1b[Z'); await until(/Plan mode off/);
  process.stdout.write('Command palette + Shift+Tab mode switching OK\n');
  await send('E2E_CHAT'); await until(/LOCAL code: E2E_CHAT/);
  process.stdout.write('Live chat against local native adapter OK\n');
  output = ''; term.write('@'); await until(/Attach a file/); term.write('attachment.txt'); await new Promise(resolve => setTimeout(resolve, 100)); term.write('\r'); await until(/Attached attachment.txt/);
  await send('/attachments clear'); await until(/No pending attachments/);
  process.stdout.write('Searchable file picker + draft preservation + favorites OK\n');
  await send('/tools'); await until(/job_list/);
  process.stdout.write('Native tools OK\n');
  await send('/help'); await until(/Native profile commands/);
  writeFileSync(path.join(home, 'attachment.txt'), 'Native attachment smoke fixture');
  await send(`/attach "${path.join(home, 'attachment.txt')}"`); await until(/Attached attachment.txt/);
  await send('/attachments clear'); await until(/No pending attachments/);
  await send('/plan'); await until(/Plan mode on\.|Entering plan mode/i);
  await send('/plan off'); await until(/Plan mode off\.|Leaving plan mode/i);
  process.stdout.write('Native plan commands OK\n');
  await send('/sessions list'); await until(/session-/);
  await send('/new'); await until(/Ready · New conversation/);
  await send('/sessions list'); await until(/2\. session-/);
  await send('/resume 2'); await until(/Resumed session-/);
  process.stdout.write('Native session restore OK\n');
  await send('/quit');
  let timeout;
  const code = await Promise.race([exit, new Promise((_, reject) => { timeout = setTimeout(() => reject(new Error(`Shutdown timed out:\n${safeText(output).slice(-1000)}`)), 15000); })]);
  clearTimeout(timeout);
  assert.equal(code, 0);
  assert.equal(readFileSync(path.join(home, 'requests.jsonl'), 'utf8').trim().split('\n').length, 1);
  process.stdout.write('Native TUI smoke passed: model picker, commands, modes, chat, tools, attachments, history and clean shutdown. Local adapter only; zero upstream calls.\n');
} finally { term.kill(); screen.dispose(); }
