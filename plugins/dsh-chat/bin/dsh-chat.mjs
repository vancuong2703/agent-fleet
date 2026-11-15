#!/usr/bin/env node
import { spawn, spawnSync } from 'node:child_process';
import { mkdtempSync, writeFileSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { makeOverlay, resolveLaunch, safeText } from '../src/core.mjs';
import { parseArgs, resolvePrompt } from '../src/cli-options.mjs';
import { TerminalUI } from '../src/terminal.mjs';

const VERSION = JSON.parse(readFileSync(new URL('../package.json', import.meta.url), 'utf8')).version;
const HELP = `DSH Chat ${VERSION} — DeepSeek terminal workbench

Usage: dsh [prompt] [options]
       dsh run [prompt] [options]      Run once, print the result and exit
       dsh models|sessions|commands   List configured capabilities

Input:
  -p, --prompt <text>          Initial message
      --prompt-file <file>     Read a UTF-8 task file
  -f, --file <file>            Attach a file or image (repeatable, up to 8)
      -                       Read a prompt from stdin

Session and model:
  -m, --model <provider/model> Select a model; optional #effort suffix
      --effort <value>        Adapter-supported reasoning effort, or auto
  -c, --continue              Continue the latest session for this project
  -s, --session <id>          Resume a specific session (also: --resume)
      --mode build|plan       Work mode (also: --plan)
      --permission <preset>   read-only, workspace-write, danger-full-access
      --approval-policy <mode>   ask, never
      --cwd <directory>       Project directory

Output and runtime:
      --json                  JSONL events for run; JSON for lists
      --format text|json      Output format
      --timeout <duration>    Run timeout, e.g. 120s or 10m (default 60m)
      --theme dark|light      Color palette
      --profile <name>        Base-backed DSH profile (default headless)
      --patch <file>          Additional runtime patch; repeatable
      --install <directory>   DSH Desktop installation path
      --doctor                Check actual runtime without a model request
      --check                 Check installation/version only
      --version               Frontend version; dsh -V shows native DSH
  -h, --help                  This help

Examples:
  dsh                         Open the pixel DeepSeek home screen
  dsh "Explain this project"  Open chat with an initial message
  dsh run -m tokenharbor/deepseek-v4.1-flash:free "Review this code"
  dsh --prompt-file task.md --file src/auth.ts
  type task.md | dsh run --json
  dsh run --continue "Now add tests"

Workbench: F2 models · Ctrl+P commands · Ctrl+O sessions · @ attach file
Shift+Tab Build/Plan · Ctrl+J newline · Ctrl+X Q queue · Esc stop
Model selection is searchable and remembered. No API key is entered here.
Native commands: dsh plugin ..., dsh headless ..., dsh --native <arguments>.
Verified native runtimes: DSH Desktop 0.2.2-rc.1 and 0.2.2-rc.2.
`;

let ui, child, cleanup = () => {};
try {
  const options = parseArgs(process.argv.slice(2));
  if (options.help) { process.stdout.write(HELP); process.exit(0); }
  if (options.version) { process.stdout.write(`${VERSION}\n`); process.exit(0); }
  const launch = resolveLaunch({ install: options.install });
  const env = { ...process.env, ELECTRON_RUN_AS_NODE: '1' };
  const check = spawnSync(launch.bin, [...launch.args, '-V'], { env, encoding: 'utf8', windowsHide: true, timeout: 20000 });
  if (check.error || check.status !== 0) throw new Error('Cannot read DSH runtime version. Verify the Desktop installation.');
  const version = check.stdout.trim();
  if (options.check) { process.stdout.write(`DSH Chat ${VERSION}\nRuntime: ${safeText(version)}\nInstall: ${safeText(path.dirname(launch.bin))}\n`); process.exit(0); }
  if (!['0.2.2-rc.1', '0.2.2-rc.2'].includes(version)) throw new Error(`DSH ${safeText(version)} is not verified with this frontend (expected 0.2.2-rc.1 or 0.2.2-rc.2).`);
  const listing = ['models', 'sessions', 'commands'].includes(options.operation);
  const prompt = options.doctor || listing ? '' : await resolvePrompt(options);
  if (options.operation === 'chat' && (!process.stdin.isTTY || !process.stdout.isTTY)) {
    if (!prompt && !options.doctor) throw new Error('No interactive terminal. Use dsh run "your task", pipe stdin, or pass --prompt-file.');
    options.operation = 'run';
  }
  if (options.operation === 'run' && !prompt.trim() && !options.doctor) throw new Error('A prompt is required. Use dsh run "your task", --prompt-file, or stdin.');
  const interactive = options.operation === 'chat' && !options.doctor;
  const temp = mkdtempSync(path.join(tmpdir(), 'dsh-chat-'));
  const overlay = path.join(temp, 'terminal.patch.yml');
  writeFileSync(overlay, makeOverlay(fileURLToPath(new URL('../src/plugin.mjs', import.meta.url)), { permission: options.permission, approvalPolicy: options.approvalPolicy }), { mode: 0o600 });
  cleanup = () => rmSync(temp, { recursive: true, force: true }); process.once('exit', cleanup);
  const runtimeOptions = { profile: options.profile, resume: options.resume, continue: options.continue, theme: options.theme, doctor: options.doctor, model: options.model, effort: options.effort, mode: options.mode, permission: options.permission, approvalPolicy: options.approvalPolicy, operation: options.operation, noninteractive: !interactive, fleet: process.env.DSH_CHAT_FLEET === '1', version: VERSION };
  child = spawn(launch.bin, [...launch.args, '--profile', options.profile, ...options.patches.flatMap(f => ['--patch', f]), '--patch', overlay], {
    cwd: path.resolve(options.cwd ?? '.'), env: { ...env, DSH_CHAT_OPTIONS: JSON.stringify(runtimeOptions) },
    stdio: options.doctor ? 'inherit' : ['pipe', 'pipe', 'pipe', 'ipc'], shell: false, windowsHide: true,
  });
  let ready = false, stderr = '', shutdownTimer, jobTimer, finalSeen = false, lastPrinted = '', listed = false, lastState, reportedSession, reportedModel;
  const send = message => { if (child.connected) child.send(message, () => {}); };
  const requestShutdown = () => {
    send({ type: 'shutdown' });
    if (options.doctor) child.kill('SIGTERM');
    shutdownTimer ??= setTimeout(() => { ui?.close(); process.stderr.write('DSH: shutdown timed out; session save could not be confirmed.\n'); child.kill(); }, 12000);
  };
  const startupTimer = options.doctor ? undefined : setTimeout(() => { ui?.close(); process.stderr.write('DSH: runtime startup timed out. Run dsh --doctor to inspect the profile.\n'); requestShutdown(); }, 45000);
  const json = value => process.stdout.write(JSON.stringify(value) + '\n');
  const printEvent = event => {
    if (options.format === 'json') json(event);
    else if (event.type === 'text' && event.text) { process.stdout.write(safeText(event.text) + '\n'); lastPrinted = event.text; }
    else if (event.type === 'interaction_required') process.stderr.write(`DSH: ${event.kind} requires interactive dsh; the unattended action will not be approved.\n`);
  };
  if (interactive) {
    ui = new TerminalUI();
    ui.state = { ...ui.state, status: 'starting', version: VERSION, cwd: path.resolve(options.cwd ?? '.') }; ui.start();
    const input = delivery => text => { if (!ready) { ui.state.notice = 'Starting DSH… please wait.'; ui.schedule(); return; } send({ type: 'submit', text, delivery }); };
    ui.on('submit', input('steer')); ui.on('queue', input('queue'));
    ui.on('answer', text => send({ type: 'answer', text })); ui.on('stop', () => send({ type: 'stop' })); ui.on('quit', requestShutdown);
    ui.on('action', action => { if (ready) send({ type: 'action', action }); });
    ui.on('select', choice => send({ type: 'select', ...choice })); ui.on('favorite', id => send({ type: 'favorite', id }));
  }
  if (!options.doctor) {
    child.on('message', message => {
      if (message?.type === 'state') {
        lastState = message.state; ui?.setState(message.state);
        if (!interactive && options.operation === 'run') {
          if (lastState.sessionId && lastState.sessionId !== reportedSession) {
            reportedSession = lastState.sessionId; printEvent({ type: 'session', sessionId: reportedSession });
          }
          const selection = lastState.selection;
          const route = selection?.provider && selection?.model ? `${selection.provider}/${selection.model}` : undefined;
          if (route && route !== reportedModel) {
            reportedModel = route; printEvent({ type: 'model', model: route, ...selection.reasoningEffort ? { effort: selection.reasoningEffort } : {} });
          }
        }
      }
      if (message?.type === 'ready') {
        ready = true; clearTimeout(startupTimer);
        if (options.operation === 'run') jobTimer = setTimeout(() => { process.stderr.write('DSH: task timed out; cancelling work.\n'); send({ type: 'stop' }); requestShutdown(); }, options.timeoutMs ?? 3600000);
        send({ type: 'bootstrap', prompt, files: options.files.map(f => path.resolve(options.cwd ?? '.', f)) });
      }
      if (message?.type === 'event' && !interactive) printEvent(message.event);
      if (message?.type === 'listing') {
        listed = true; clearTimeout(startupTimer);
        if (options.format === 'json') json(message.data);
        else {
          const items = message.data.items ?? [];
          process.stdout.write(items.map(item => `${item.id}${item.label && item.label !== item.id ? `  ${item.label}` : ''}${item.group ? `  [${item.group}]` : ''}`).join('\n') + '\n');
          if (message.data.warning) process.stderr.write(safeText(message.data.warning) + '\n');
          if (!items.length) process.stdout.write('No entries in this profile.\n');
        }
      }
      if (message?.type === 'final') {
        finalSeen = true; clearTimeout(jobTimer);
        if (options.format === 'json') json({ type: 'final', ...message.result });
        else {
          if (message.result.text && message.result.text !== lastPrinted) process.stdout.write(safeText(message.result.text) + '\n');
          if (message.result.error) process.stderr.write(`DSH: ${safeText(message.result.error)}\n`);
        }
      }
      if (message?.type === 'fatal') { if (interactive) { ui.state.notice = message.message; ui.schedule(); } else process.stderr.write(`DSH: ${safeText(message.message)}\n`); }
    });
    child.stderr.on('data', chunk => { stderr = (stderr + chunk.toString('utf8')).slice(-16000); }); child.stdout.resume();
  }
  const signal = () => requestShutdown(); process.on('SIGTERM', signal); process.on('SIGINT', signal);
  child.once('error', error => { ui?.close(); process.stderr.write(`DSH: ${safeText(error.message)}\n`); process.exitCode = 1; });
  child.once('exit', code => {
    clearTimeout(startupTimer); clearTimeout(shutdownTimer); clearTimeout(jobTimer); ui?.close();
    if (!interactive && options.operation === 'run' && !options.doctor && !finalSeen) {
      const error = 'Runtime ended before returning a complete result.';
      if (options.format === 'json') json({ type: 'final', sessionId: lastState?.sessionId, finishReason: 'error', error }); else process.stderr.write(`DSH: ${error}\n`);
    }
    if (code !== 0 && stderr) process.stderr.write(safeText(stderr).replace(/\b(?:sk-[A-Za-z0-9_-]{10,}|eyJ[A-Za-z0-9_.-]{15,})/g, '[redacted]'));
    process.off('SIGTERM', signal); process.off('SIGINT', signal); cleanup();
    process.exitCode = code === 0 && (interactive || options.doctor || finalSeen || listed) ? 0 : code || 1;
  });
} catch (error) {
  ui?.close(); child?.kill(); cleanup(); process.stderr.write(`DSH: ${safeText(error.message)}\n`); process.exitCode = 1;
}
