import { execFile, spawn } from 'node:child_process';
import { EventEmitter } from 'node:events';
import { PassThrough } from 'node:stream';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { listAgentModels } from '../../server/model-list.js';
import { opencodeNoMcpEnv } from '../../server/adapters/opencode.js';
import { cleanupProcessTree } from '../../server/process.js';

vi.mock('node:child_process', async () => ({
  ...await vi.importActual<typeof import('node:child_process')>('node:child_process'),
  execFile: vi.fn(), spawn: vi.fn(),
}));
vi.mock('../../server/adapters/opencode.js', () => ({ opencodeNoMcpEnv: vi.fn() }));
vi.mock('../../server/process.js', () => ({ cleanupProcessTree: vi.fn() }));

beforeEach(() => {
  vi.resetAllMocks();
  vi.mocked(opencodeNoMcpEnv).mockReturnValue({ OPENCODE_CONFIG_CONTENT: '{"mcp":{"fixture":{"enabled":false}}}' });
});
afterEach(() => vi.restoreAllMocks());

function listing(error: Error | null = null) {
  vi.mocked(execFile).mockImplementation(((...args: unknown[]) => {
    queueMicrotask(() => (args.at(-1) as Function)(error, 'provider/model\n', ''));
    return { pid: 12345 };
  }) as typeof execFile);
}

test('OpenCode model discovery merges no-MCP overrides with the inherited environment', async () => {
  listing();
  expect(await listAgentModels('opencode', 'fixture-opencode', { refresh: true })).toMatchObject({ verified: true });
  expect(opencodeNoMcpEnv).toHaveBeenCalledOnce();
  expect(execFile).toHaveBeenCalledWith('fixture-opencode', ['models'], expect.objectContaining({
    shell: false, windowsHide: true,
    env: { ...process.env, ...opencodeNoMcpEnv() },
  }), expect.any(Function));
  expect(cleanupProcessTree).toHaveBeenCalledWith(12345, expect.any(Number));
});

test.each([null, new Error('timeout'), new Error('spawn failed')])('cleans the listing tree on completion: %s', async error => {
  listing(error);
  let finish!: () => void;
  vi.mocked(cleanupProcessTree).mockReturnValue(new Promise<void>(resolve => { finish = resolve; }));
  const result = listAgentModels('opencode', 'fixture-cleanup', { refresh: true });
  let settled = false;
  void result.then(() => { settled = true; });
  await vi.waitFor(() => expect(cleanupProcessTree).toHaveBeenCalledOnce());
  expect(settled).toBe(false);
  finish();
  expect((await result).verified).toBe(error === null);
});

test('a cleanup failure does not verify the model list or reject the request', async () => {
  listing();
  vi.mocked(cleanupProcessTree).mockRejectedValue(new Error('cleanup unavailable'));
  expect(await listAgentModels('opencode', 'fixture-cleanup-error', { refresh: true })).toMatchObject({ verified: false });
});

test('other agents do not receive OpenCode environment overrides', async () => {
  listing();
  await listAgentModels('qodercli', 'fixture-qoder', { refresh: true });
  expect(opencodeNoMcpEnv).not.toHaveBeenCalled();
  expect(cleanupProcessTree).not.toHaveBeenCalled();
});

test('DSH catalog comes from the bundled CLI JSON list, not Electron GUI models', async () => {
  vi.mocked(execFile).mockImplementation(((...args: unknown[]) => {
    queueMicrotask(() => (args.at(-1) as Function)(null, JSON.stringify({ items: [{ id: 'local-test/code', label: 'Local Code' }] }), ''));
    return { pid: 12345 };
  }) as typeof execFile);
  expect(await listAgentModels('dsh', 'C:\\bin\\DeepSeek Harness.exe', { refresh: true })).toMatchObject({ verified: true, ids: [{ id: 'local-test/code', label: 'Local Code' }] });
  expect(execFile).toHaveBeenCalledWith(process.execPath, expect.arrayContaining(['models', '--json', '--install', 'C:\\bin']), expect.objectContaining({ shell: false, windowsHide: true }), expect.any(Function));
});

test('a partial DSH provider catalog is usable but never authoritative for rejecting another route', async () => {
  vi.mocked(execFile).mockImplementation(((...args: unknown[]) => {
    queueMicrotask(() => (args.at(-1) as Function)(null, JSON.stringify({ items: [{ id: 'local-test/code' }], warning: 'Another provider unavailable' }), ''));
    return { pid: 12345 };
  }) as typeof execFile);
  expect(await listAgentModels('dsh', 'C:\\partial\\DeepSeek Harness.exe', { refresh: true })).toMatchObject({ verified: false, ids: [{ id: 'local-test/code' }] });
});

test('native cleanup finds a surviving child after the launcher exited and leaves unrelated processes alone', async () => {
  const actual = await vi.importActual<typeof import('node:child_process')>('node:child_process');
  const { cleanupProcessTree: cleanup, isAlive } = await vi.importActual<typeof import('../../server/process.js')>('../../server/process.js');
  vi.mocked(execFile).mockImplementation(actual.execFile);
  const killed: number[] = [];
  // Exercise the real Toolhelp snapshot. taskkill uses WMI, which this sandbox
  // denies; replace only the final kill with Node's native termination call.
  vi.mocked(spawn).mockImplementation(((bin: string, args: string[]) => {
    expect(bin).toBe('taskkill.exe');
    const pid = Number(args[1]);
    killed.push(pid);
    const child = Object.assign(new EventEmitter(), { stdout: new PassThrough(), stderr: new PassThrough() });
    queueMicrotask(() => { process.kill(pid); child.emit('close', 0); });
    return child;
  }) as unknown as typeof spawn);
  const unrelated = actual.spawn(process.execPath, ['-e', 'setTimeout(()=>{},20000)'], { stdio: 'ignore', windowsHide: true });
  let orphan: number | undefined;
  try {
    const startedAt = Date.now();
    let launcherPid: number | undefined;
    const output = await new Promise<string>((resolve, reject) => {
      const launcher = actual.execFile(process.execPath, ['-e', `const {spawn}=require('node:child_process');const child=spawn(process.execPath,['-e','setTimeout(()=>{},20000)'],{detached:true,stdio:'ignore',windowsHide:true});console.log(child.pid);child.unref();`],
        { windowsHide: true }, (error, stdout) => error ? reject(error) : resolve(stdout));
      launcherPid = launcher.pid;
    });
    orphan = Number(output.trim());
    expect(isAlive(launcherPid!)).toBe(false);
    expect(isAlive(orphan)).toBe(true);
    await cleanup(launcherPid!, Date.now() + 1_000);
    expect(killed).toEqual([]);
    expect(isAlive(orphan)).toBe(true);
    await cleanup(launcherPid!, startedAt);
    expect(killed).toEqual([orphan]);
    await vi.waitFor(() => expect(isAlive(orphan!)).toBe(false));
    expect(isAlive(unrelated.pid!)).toBe(true);
  } finally {
    unrelated.kill();
    if (orphan && isAlive(orphan)) process.kill(orphan);
  }
}, 15_000);
