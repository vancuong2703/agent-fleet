import { spawn } from 'node:child_process';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { beforeEach, afterEach, expect, test, vi } from 'vitest';
import { getAdapter } from '../../server/adapters/index.js';
import { runAttempt } from '../../server/runner.js';
import { isAlive, cleanupProcessTree } from '../../server/process.js';

vi.mock('node:child_process', async () => ({
  ...await vi.importActual<typeof import('node:child_process')>('node:child_process'), spawn: vi.fn(),
}));
vi.mock('../../server/process.js', async () => {
  const actual = await vi.importActual<typeof import('../../server/process.js')>('../../server/process.js');
  return { ...actual, cleanupProcessTree: vi.fn(actual.cleanupProcessTree) };
});
let cwd: string;
const owned = new Set<number>();
beforeEach(async () => {
  cwd = await mkdtemp(path.join(tmpdir(), 'fleet-opencode-cleanup-'));
  vi.mocked(cleanupProcessTree).mockClear();
  const actual = await vi.importActual<typeof import('node:child_process')>('node:child_process');
  vi.mocked(spawn).mockImplementation(((bin: string, args: string[], opts: unknown) => {
    if (bin !== 'taskkill.exe') return actual.spawn(bin, args, opts as Parameters<typeof spawn>[2]);
    // Sandbox blocks WMI/taskkill. Replace only the last termination primitive;
    // the real Toolhelp ancestry/birth check and runner lifecycle still execute.
    const pid = Number(args[1]); expect(owned.has(pid)).toBe(true);
    return actual.spawn(process.execPath, ['-e', `process.kill(${pid})`], { windowsHide: true });
  }) as typeof spawn);
});
afterEach(async () => {
  for (const pid of owned) if (isAlive(pid)) process.kill(pid);
  for (const pid of owned) await vi.waitFor(() => expect(isAlive(pid)).toBe(false));
  owned.clear(); vi.restoreAllMocks();
  await rm(cwd, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
});

test.each([0, 7])('OpenCode exit %s reaps its detached child before returning the outcome', async code => {
  const script = `const child=require('node:child_process').spawn(process.execPath,['-e','global.buffer=Buffer.alloc(64*1024*1024,1);setInterval(()=>{},1000)'],{detached:true,stdio:'ignore',windowsHide:true});console.log(JSON.stringify({type:'message',text:'CHILD='+child.pid}));child.unref();process.exitCode=${code};`;
  const adapter = { ...getAdapter('fake'), id: 'opencode' as const, headless: () => ({ cmd: process.execPath, args: ['-e', script] }) };
  let childPid = 0;
  const result = await runAttempt({ adapter, bin: process.execPath, extraArgs: [], brief: 'fixture', briefFile: path.join(cwd, 'brief.md'), cwd,
    timeouts: { totalMs: 20000, idleMs: 10000 }, checkCmd: null, signal: new AbortController().signal,
    onSpawn: pid => { owned.add(pid); },
    onEvent: event => { if (event.kind === 'message' && /^CHILD=\d+$/.test(event.text)) { childPid = Number(event.text.slice(6)); owned.add(childPid); } },
  });
  expect(result.status).toBe(code === 0 ? 'done' : 'failed');
  expect(childPid).toBeGreaterThan(0);
  expect(isAlive(childPid)).toBe(false);
  expect(cleanupProcessTree).toHaveBeenCalledOnce();
}, 25000);

async function simpleRun(id: 'opencode' | 'fake') {
  return runAttempt({ adapter: { ...getAdapter('fake'), id, headless: () => ({ cmd: process.execPath, args: ['-e', 'console.log(JSON.stringify({type:"message",text:"DONE"}))'] }) },
    bin: process.execPath, extraArgs: [], brief: 'fixture', briefFile: path.join(cwd, 'brief.md'), cwd,
    timeouts: { totalMs: 20000, idleMs: 10000 }, checkCmd: null, signal: new AbortController().signal,
    onSpawn: pid => { owned.add(pid); }, onEvent: () => {},
  });
}
test('a failed cleanup is a system failure rather than a successful job', async () => {
  vi.mocked(cleanupProcessTree).mockRejectedValueOnce(new Error('fixture cleanup denied'));
  expect(await simpleRun('opencode')).toMatchObject({ status: 'failed', errorCategory: 'system' });
});
test('other agents keep their own process lifetime policy', async () => {
  expect((await simpleRun('fake')).status).toBe('done');
  expect(cleanupProcessTree).not.toHaveBeenCalled();
});
