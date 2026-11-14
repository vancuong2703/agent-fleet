// Deterministic ConPTY fixture for renew P1 (`win_pty.rs` job-object tests).
// Spawns a sleeping grandchild, reports both PIDs, echoes stdin lines prefixed
// with PTY_ECHO: and stays alive until it is terminated.
import { spawn } from 'node:child_process';

const grandchild = spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000);'], {
  stdio: ['ignore', 'ignore', 'ignore'],
  windowsHide: true,
});
const grandchildPid = Number.isInteger(grandchild.pid) ? grandchild.pid : 0;

process.stdout.write(`CHILD_PID=${process.pid}\r\n`);
process.stdout.write(`GRANDCHILD_PID=${grandchildPid}\r\n`);
process.stdout.write('PTY_READY\r\n');

process.stdin.setEncoding('utf8');
let buffer = '';
process.stdin.on('data', (chunk) => {
  buffer += chunk;
  const lines = buffer.split(/\r\n|\r|\n/);
  buffer = lines.pop() ?? '';
  for (const line of lines) {
    const trimmed = line.replace(/[\x00-\x1f]/g, '').trim();
    if (!trimmed) continue;
    process.stdout.write(`PTY_ECHO:${trimmed}\r\n`);
  }
});

const keepAlive = setInterval(() => {}, 1000);
const stop = () => {
  clearInterval(keepAlive);
  try { grandchild.kill(); } catch { /* already gone */ }
  process.exit(0);
};
process.on('SIGTERM', stop);
process.on('SIGINT', stop);
process.on('SIGHUP', stop);
