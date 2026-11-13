import { execFile } from 'node:child_process';
import { beforeEach, expect, test, vi } from 'vitest';
import { defaultDashboardProbe } from '../../server/dashboard.js';
import { cleanupProcessTree } from '../../server/process.js';
import { opencodeNoMcpEnv } from '../../server/adapters/opencode.js';

vi.mock('node:child_process', async () => ({ ...await vi.importActual<typeof import('node:child_process')>('node:child_process'), execFile: vi.fn() }));
vi.mock('../../server/process.js', async () => ({ ...await vi.importActual<typeof import('../../server/process.js')>('../../server/process.js'), cleanupProcessTree: vi.fn() }));
vi.mock('../../server/adapters/opencode.js', async () => ({ ...await vi.importActual<typeof import('../../server/adapters/opencode.js')>('../../server/adapters/opencode.js'), opencodeNoMcpEnv: vi.fn() }));
beforeEach(() => {
  vi.resetAllMocks();
  vi.mocked(opencodeNoMcpEnv).mockReturnValue({ OPENCODE_CONFIG_CONTENT: '{"mcp":{"fixture":{"enabled":false}}}' });
});
function probes(failure = false) {
  let pid = 100;
  vi.mocked(execFile).mockImplementation(((...args: unknown[]) => {
    const current = ++pid;
    queueMicrotask(() => (args.at(-1) as Function)(failure ? Object.assign(new Error('fixture failed'), { code: 7 }) : null, 'fixture output', ''));
    return { pid: current };
  }) as typeof execFile);
}
test.each([false, true])('OpenCode checks await every owned probe cleanup, including a failed check: %s', async failed => {
  probes(failed);
  const gates: (() => void)[] = [];
  vi.mocked(cleanupProcessTree).mockImplementation(() => new Promise<void>(resolve => gates.push(resolve)));
  let finished = false;
  const pending = defaultDashboardProbe('opencode', 'fixture.exe').then(value => { finished = true; return value; });
  await vi.waitFor(() => expect(gates).toHaveLength(3));
  expect(finished).toBe(false);
  gates.forEach(resolve => resolve());
  const result = await pending;
  expect(result).toHaveLength(3); expect(result.every(row => row.ok === !failed)).toBe(true);
  expect(cleanupProcessTree).toHaveBeenCalledTimes(3);
  expect(execFile).toHaveBeenCalledWith('fixture.exe', expect.any(Array), expect.objectContaining({ windowsHide: true, env: { ...process.env, ...opencodeNoMcpEnv() } }), expect.any(Function));
});
test('a cleanup error is reported by the check rather than swallowed', async () => {
  probes(); vi.mocked(cleanupProcessTree).mockRejectedValue(new Error('fixture cleanup denied'));
  const result = await defaultDashboardProbe('opencode', 'fixture.exe');
  expect(result.every(row => !row.ok && row.stderr.includes('cleanup denied'))).toBe(true);
});
test('native DSH version checks do not trigger OpenCode cleanup or MCP overrides', async () => {
  probes(); await defaultDashboardProbe('dsh', 'fixture.exe');
  expect(cleanupProcessTree).not.toHaveBeenCalled(); expect(opencodeNoMcpEnv).not.toHaveBeenCalled();
});
