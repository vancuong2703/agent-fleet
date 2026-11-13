import { execFile } from 'node:child_process';
import { mkdtempSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { PassThrough } from 'node:stream';
import { afterEach, expect, test, vi } from 'vitest';
import { applyReasoningArg, reasoningOptions } from '../../server/reasoning.js';
vi.mock('node:child_process', async () => ({ ...await vi.importActual<typeof import('node:child_process')>('node:child_process'), execFile: vi.fn() }));
const dirs: string[] = [];
afterEach(() => { vi.unstubAllEnvs(); vi.clearAllMocks(); for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true }); });

test('Codex thinking levels come from that exact model, including max/ultra only where advertised', async () => {
  const dir = mkdtempSync(path.join(tmpdir(), 'fleet-effort-')); dirs.push(dir); vi.stubEnv('CODEX_HOME', dir);
  writeFileSync(path.join(dir, 'models_cache.json'), JSON.stringify({ models: [
    { slug: 'sample-sol', default_reasoning_level: 'low', supported_reasoning_levels: [{ effort: 'high' }, { effort: 'ultra' }] },
    { slug: 'sample-luna', supported_reasoning_levels: [{ effort: 'high' }] },
  ] }));
  expect(await reasoningOptions('codex', '', 'sample-sol')).toMatchObject({ levels: ['high', 'ultra'], current: 'low' });
  expect(await reasoningOptions('codex', '', 'sample-luna')).toMatchObject({ levels: ['high'] });
  expect(await reasoningOptions('codex', '', 'unknown')).toMatchObject({ levels: [] });
  expect(execFile).not.toHaveBeenCalled();
});

test('AGY /effort is read-only, cached and returns only supported tiers', async () => {
  const dir = mkdtempSync(path.join(tmpdir(), 'fleet-effort-')); dirs.push(dir); vi.stubEnv('FLEET_DATA_DIR', dir);
  vi.mocked(execFile).mockImplementation(((...args: unknown[]) => {
    const child = { stdin: new PassThrough() };
    queueMicrotask(() => (args.at(-1) as Function)(null, JSON.stringify({ command: { name: 'effort', data: { adjustable: true, current: 'medium', available: ['low', 'medium', 'high', 'bad'] } }, private: 'sk-private-token' }), ''));
    return child;
  }) as unknown as typeof execFile);
  const data = await reasoningOptions('agy', 'synthetic-agy', 'sample');
  expect(data).toMatchObject({ levels: ['low', 'medium', 'high'], current: 'medium' });
  expect(JSON.stringify(data)).not.toContain('sk-');
  await reasoningOptions('agy', 'synthetic-agy', 'sample');
  expect(execFile).toHaveBeenCalledOnce();
  expect(execFile).toHaveBeenCalledWith('synthetic-agy', ['--model', 'sample', '-p', '/effort', '--output-format', 'json', '--print-timeout', '5s'], expect.objectContaining({ windowsHide: true, shell: false, timeout: 20000 }), expect.any(Function));
});

test.each([
  ['codex', ['-c', 'model_reasoning_effort="high"']], ['agy', ['--effort', 'high']],
  ['qodercli', ['--reasoning-effort', 'high']], ['dsh', ['--effort', 'high']],
] as const)('%s sends a session-only thinking override and removes earlier overrides', (agent, tail) => {
  const old = ['--effort', 'low', '--reasoning-effort=max', '-c', 'model_reasoning_effort="low"', '--x'];
  expect(applyReasoningArg(agent, old, 'high', 'sample')).toEqual(['--x', ...tail]);
  expect(old).toContain('low');
  expect(applyReasoningArg(agent, old, null, null)).toBe(old);
});
test('OpenCode uses its model variant suffix, preserving unrelated config', () => {
  expect(applyReasoningArg('opencode', ['--model', 'provider/sample#low', '--x'], 'high', 'provider/sample#low')).toEqual(['--x', '--model', 'provider/sample#high']);
  expect(applyReasoningArg('opencode', ['--model', 'provider/sample#low', '--x'], 'high', null)).toEqual(['--x', '--model', 'provider/sample#high']);
  expect(() => applyReasoningArg('agy', [], 'high;cmd', null)).toThrow('Invalid thinking level');
});

test('OpenCode reads configured variants without spawning or exposing provider secrets', async () => {
  const dir = mkdtempSync(path.join(tmpdir(), 'fleet-effort-')); dirs.push(dir);
  const file = path.join(dir, 'opencode.json'); vi.stubEnv('OPENCODE_CONFIG', file);
  writeFileSync(file, JSON.stringify({ model: 'test/sample', provider: { test: { options: { apiKey: 'sk-secret-key' }, models: { sample: { variants: { off: {}, high: {}, max: { disabled: true } } } } } } }));
  const result = await reasoningOptions('opencode', '', 'test/sample');
  expect(result.levels).toEqual(['off', 'high']);
  expect(JSON.stringify(result)).not.toContain('sk-'); expect(execFile).not.toHaveBeenCalled();
  expect((await reasoningOptions('opencode', '', null)).levels).toEqual([]);
});
