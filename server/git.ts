import { spawn } from 'node:child_process';
import path from 'node:path';

/** stderr is only used for error messages; never keep more than this of it. */
const MAX_STDERR_BYTES = 64 * 1024;

/**
 * Run git and collect its output as Buffers (decoded once at the end). With
 * `maxStdoutBytes`, output beyond the cap is drained and dropped and
 * `truncated` is set, so one huge diff cannot exhaust the server heap.
 */
export function git(
  cwd: string,
  args: string[],
  env?: NodeJS.ProcessEnv,
  options?: { maxStdoutBytes?: number },
): Promise<{ code: number; stdout: string; stderr: string; truncated?: boolean }> {
  return new Promise((resolve, reject) => {
    const child = spawn('git', args, {
      cwd: path.win32.resolve(cwd),
      env: { ...process.env, ...env },
      shell: false,
      windowsHide: true,
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    const maxStdout = options?.maxStdoutBytes ?? Number.POSITIVE_INFINITY;
    const out: Buffer[] = [];
    const err: Buffer[] = [];
    let outBytes = 0;
    let errBytes = 0;
    let truncated = false;
    child.stdout.on('data', (chunk: Buffer) => {
      if (outBytes >= maxStdout) { truncated = true; return; }
      const room = maxStdout - outBytes;
      const kept = chunk.length > room ? chunk.subarray(0, room) : chunk;
      if (kept.length < chunk.length) truncated = true;
      out.push(kept);
      outBytes += kept.length;
    });
    child.stderr.on('data', (chunk: Buffer) => {
      if (errBytes >= MAX_STDERR_BYTES) return;
      const kept = chunk.subarray(0, MAX_STDERR_BYTES - errBytes);
      err.push(kept);
      errBytes += kept.length;
    });
    child.on('error', reject);
    child.on('close', (code) => {
      resolve({
        code: code ?? -1,
        stdout: Buffer.concat(out, outBytes).toString('utf8'),
        stderr: Buffer.concat(err, errBytes).toString('utf8'),
        ...(truncated ? { truncated } : {}),
      });
    });
  });
}

const locks = new Map<string, Promise<void>>();

export async function withRepoLock<T>(repoPath: string, fn: () => Promise<T>): Promise<T> {
  const key = path.win32.resolve(repoPath).toLowerCase().replace(/[\\/]+$/, '');
  const previous = locks.get(key) ?? Promise.resolve();
  let release!: () => void;
  const pending = new Promise<void>((resolve) => { release = resolve; });
  locks.set(key, pending);
  await previous;
  try {
    return await fn();
  } finally {
    release();
    if (locks.get(key) === pending) locks.delete(key);
  }
}
