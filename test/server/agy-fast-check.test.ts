import { execFile } from 'node:child_process';
import { PassThrough } from 'node:stream';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { beforeEach, afterEach, expect, test, vi } from 'vitest';
import { defaultDashboardProbe, buildDashboardCheck } from '../../server/dashboard.js';
import { terminalStatus } from '../../server/terminal-status.js';
import { spawn as spawnPty } from '@lydell/node-pty';
vi.mock('node:child_process', async () => ({ ...await vi.importActual<typeof import('node:child_process')>('node:child_process'), execFile: vi.fn() }));
vi.mock('../../server/terminal-status.js', async () => ({ ...await vi.importActual<typeof import('../../server/terminal-status.js')>('../../server/terminal-status.js'), terminalStatus: vi.fn(async () => ({ command: 'old PTY', kind: 'status', ok: false, exitCode: null, stdout: '', stderr: '' })) }));
vi.mock('@lydell/node-pty', async () => ({ ...await vi.importActual<typeof import('@lydell/node-pty')>('@lydell/node-pty'), spawn: vi.fn() }));
let root: string;
let version = '1.5.8', auth = false;
let children: { kill: ReturnType<typeof vi.fn>; stdin: PassThrough }[];
beforeEach(() => {
  vi.clearAllMocks(); version = '1.5.8'; auth = false; children = [];
  root = mkdtempSync(path.join(tmpdir(), 'fleet-agy-fast-')); vi.stubEnv('FLEET_DATA_DIR', root);
  vi.mocked(execFile).mockImplementation(((...input: unknown[]) => {
    const args = input[1] as string[], callback = input.at(-1) as Function;
    const child = { stdout: new PassThrough(), stderr: new PassThrough(), stdin: new PassThrough(), kill: vi.fn(() => true), pid: undefined };
    children.push(child);
    queueMicrotask(() => {
      if (args.includes('--version')) callback(null, version, '');
      else if (auth) {
        child.stderr.write('Authentication required. Please visit https://accounts.google.com/o/oauth2/auth?state=private');
        callback(Object.assign(new Error('stopped'), { killed: true }), '', 'Authentication required');
      } else if (args.includes('/usage')) callback(null, 'GEMINI MODELS\nWeekly Limit Remaining\n42%\n', '');
      else callback(null, 'Remaining AI Credits: 123', '');
    });
    return child;
  }) as unknown as typeof execFile);
});
afterEach(() => { vi.unstubAllEnvs(); rmSync(root, { recursive: true, force: true }); });
test('AGY check uses bounded print reports and never opens a PTY', async () => {
  const rows = await defaultDashboardProbe('agy', 'C:\\agy\\agy.exe');
  expect(terminalStatus).not.toHaveBeenCalled();
  const calls = vi.mocked(execFile).mock.calls;
  expect(calls.map(call => call[1])).toEqual(expect.arrayContaining([
    ['-p', '/usage', '--output-format', 'text', '--print-timeout', '5s'],
    ['-p', '/credits', '--output-format', 'text', '--print-timeout', '5s'],
  ]));
  for (const call of calls.slice(1)) expect(call[2]).toMatchObject({ windowsHide: true, shell: false, timeout: 20000, cwd: path.join(root, 'status-workspaces', 'agy') });
  expect(children.slice(1).every(child => child.stdin.writableEnded)).toBe(true);
  expect(buildDashboardCheck('agy', true, rows, 1).credits.remaining).toBe(123);
});
test('missing authentication stops immediately, omits OAuth data, and skips the second report', async () => {
  auth = true;
  const rows = await defaultDashboardProbe('agy', 'C:\\agy\\agy.exe');
  expect(terminalStatus).not.toHaveBeenCalled();
  expect(children[1].kill).toHaveBeenCalled();
  expect(vi.mocked(execFile).mock.calls.some(call => (call[1] as string[]).includes('/credits'))).toBe(false);
  expect(JSON.stringify(rows)).not.toContain('state=private');
  expect(rows.at(-1)?.ok).toBe(false);
});
test('older CLI versions return a clear unknown balance without opening a terminal or sending a prompt', async () => {
  version = '1.4.12';
  const rows = await defaultDashboardProbe('agy', 'C:\\agy\\agy.exe');
  expect(terminalStatus).not.toHaveBeenCalled(); expect(execFile).toHaveBeenCalledOnce();
  expect(buildDashboardCheck('agy', true, rows, 1).credits.remaining).toBeNull();
});
test('quota sampling through terminalStatus also uses print reports, with no PTY fallback', async () => {
  const actual = await vi.importActual<typeof import('../../server/terminal-status.js')>('../../server/terminal-status.js');
  const row = await actual.terminalStatus('agy', 'C:\\agy\\agy.exe', root);
  expect(spawnPty).not.toHaveBeenCalled();
  expect(row.ok).toBe(true); expect(row.stdout).toContain('Remaining AI Credits: 123');
});
