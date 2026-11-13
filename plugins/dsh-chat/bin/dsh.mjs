#!/usr/bin/env node
import { spawn } from 'node:child_process';
import { resolveLaunch, safeText } from '../src/core.mjs';

const args = process.argv.slice(2);
const nativeCommands = new Set(['plugin', 'headless', 'web', 'sdk', 'sdk-minimal', 'acp']);
if (nativeCommands.has(args[0]) || args[0] === '--native' || args[0] === '-V') {
  try {
    const launch = resolveLaunch();
    const forwarded = args[0] === '--native' ? args.slice(1) : args;
    const child = spawn(launch.bin, [...launch.args, ...forwarded], {
      env: { ...process.env, ELECTRON_RUN_AS_NODE: '1' },
      stdio: 'inherit', shell: false, windowsHide: true,
    });
    child.once('error', error => { process.stderr.write(`dsh: ${safeText(error.message)}\n`); process.exitCode = 1; });
    child.once('exit', code => { process.exitCode = code ?? 1; });
  } catch (error) { process.stderr.write(`dsh: ${safeText(error.message)}\n`); process.exitCode = 1; }
} else {
  await import('./dsh-chat.mjs');
}
