/** Native Qoder flag acceptance. Opens /effort only; never submits a model prompt. */
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { spawn } from '@lydell/node-pty';
import headless from '@xterm/headless';
import { applyReasoningArg, reasoningOptions } from '../server/reasoning.js';
import { applyModelArg } from '../server/adapters/metadata.js';
import { getAdapter } from '../server/adapters/index.js';

const root = path.resolve(import.meta.dirname, '..');
const bin = process.argv.slice(2).find(arg => !arg.startsWith('--')) ?? path.join(process.env.USERPROFILE!, '.qoder', 'bin', 'qodercli', 'qodercli.exe');
assert(existsSync(bin), 'Pass an installed Qoder executable as the first argument');
const version = execFileSync(bin, ['--version'], { encoding: 'utf8', windowsHide: true, timeout: 20_000 }).trim();
mkdirSync(path.join(root, '.tmp'), { recursive: true });
const cwd = mkdtempSync(path.join(root, '.tmp', 'qoder thinking '));
const labels: Record<string, string> = { low: 'Low', medium: 'Medium', high: 'High', xhigh: 'Extra High', max: 'Max' };
const cases: Array<[string, string]> = [];
if (process.argv.includes('--all-models')) {
  const models = execFileSync(bin, ['--list-models'], { encoding: 'utf8', windowsHide: true, timeout: 20_000 }).trim().split(/\r?\n/);
  for (const model of models) {
    for (const level of (await reasoningOptions('qodercli', bin, model)).levels) cases.push([model, level]);
  }
} else {
  for (const level of (await reasoningOptions('qodercli', bin, 'Qwen4-Max-Preview')).levels) cases.push(['Qwen4-Max-Preview', level]);
  cases.push(['Qwen3.8-Max', 'medium'], ['DeepSeek-Flash', 'max']);
}
assert(cases.length, 'No advertised thinking levels to verify');

async function inspect(model: string, level: string) {
  const spec = getAdapter('qodercli').interactive({ bin, cwd, model, sessionId: null });
  const args = applyReasoningArg('qodercli', applyModelArg(spec.args, model), level, model);
  args.push('--strict-mcp-config', '--mcp-config', '{"mcpServers":{}}');
  const screen = new headless.Terminal({ cols: 140, rows: 45, allowProposedApi: true });
  const child = spawn(bin, args, { cwd, cols: 140, rows: 45, env: process.env as Record<string, string>, useConptyDll: true });
  let sent = false, finished = false;
  let sendTimer: ReturnType<typeof setTimeout> | undefined;
  let enterTimer: ReturnType<typeof setTimeout> | undefined;
  let exitTimer: ReturnType<typeof setTimeout> | undefined;
  let timeout: ReturnType<typeof setTimeout>;
  const result = await new Promise<{ model: string; level: string; args: string[]; selected: string }>((resolve, reject) => {
    const finish = (error?: Error, selected = '') => {
      if (finished) return;
      finished = true;
      clearTimeout(timeout); clearTimeout(sendTimer); clearTimeout(enterTimer); clearTimeout(exitTimer);
      try { child.kill(); } catch { /* already exited */ }
      error ? reject(error) : resolve({ model, level, args, selected });
    };
    timeout = setTimeout(() => finish(new Error(`${model}/${level}: no matching effort panel within 20 seconds`)), 20_000);
    child.onExit(({ exitCode }) => finish(new Error(`${model}/${level}: CLI exited before its effort panel (code ${exitCode})`)));
    child.onData(chunk => screen.write(chunk, () => {
      if (finished) return;
      const view = Array.from({ length: screen.buffer.active.length }, (_, i) => screen.buffer.active.getLine(i)?.translateToString(true) ?? '').join('\n');
      if (/--thinking enabled requires --thinking-budget/.test(view)) return finish(new Error('Qoder rejected fixed-budget mode'));
      if (!sent && /Type\s*your\s*message/.test(view)) {
        sent = true;
        sendTimer = setTimeout(() => { child.write('/effort'); enterTimer = setTimeout(() => child.write('\r'), 350); }, 2000);
      }
      const selected = view.split('\n').find(line => line.includes('Selected:'));
      if (!view.includes(`Model: ${model}`) || !selected) return;
      // Off is a mode override; the effort panel may still display the model's default effort.
      const selectedEffort = selected.split('·').at(-1)!.replace(/^[^\p{L}]*/u, '').replace(/\s*\(Default\)\s*$/, '').trim();
      if (level !== 'off' && selectedEffort !== labels[level]) return;
      exitTimer ??= setTimeout(() => finish(undefined, selected.trim()), 150);
    }));
  });
  screen.dispose();
  return result;
}

try {
  const results = [];
  for (const [model, level] of cases) {
    results.push(await inspect(model, level));
    console.log(`PASS ${model} thinking=${level}`);
  }
  writeFileSync(path.join(cwd, 'result.json'), JSON.stringify({ version, results, modelRequests: 0 }, null, 2));
  console.log(`QODER THINKING SMOKE OK: ${results.length} cases; CLI ${version}; zero model prompts`);
  // The native conout worker may keep a MessagePort after all PTYs have been killed.
  process.exit(0);
} catch (error) {
  console.error(error instanceof Error ? error.message : 'Qoder thinking smoke failed');
  process.exit(1);
}
