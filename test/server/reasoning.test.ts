import { execFile } from 'node:child_process';
import { mkdirSync, mkdtempSync, writeFileSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { PassThrough } from 'node:stream';
import { afterEach, expect, test, vi } from 'vitest';
import { applyReasoningArg, reasoningOptions } from '../../server/reasoning.js';
import { REASONING_LEVELS } from '../../shared/reasoning.js';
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

test.each([
  ['Qwen4-Max-Preview', ['off', 'low', 'high', 'xhigh']],
  ['Qwen3.8-Flash', ['off', 'low', 'medium', 'xhigh']],
  ['Kimi-K3.1-Pro', ['off', 'low', 'high', 'max']],
  ['Kimi-K2.8-Preview', ['off', 'low', 'high', 'max']],
  ['GLM-5.3-Flash', ['off', 'high', 'max']],
  ['DeepSeek-Flash', ['off', 'low', 'high', 'max']],
  ['MiniMax-M3.1-Flash', ['off', 'low', 'medium', 'high', 'xhigh', 'max']],
  ['Ultimate', ['off', 'low', 'medium', 'high', 'xhigh', 'max']],
])('Qoder %s exposes only verified per-model thinking levels', async (model, levels) => {
  expect((await reasoningOptions('qodercli', '', model)).levels).toEqual(levels);
  expect(execFile).not.toHaveBeenCalled();
});

test('Qoder unknown models stay conservative and off disables thinking rather than passing an invalid effort', async () => {
  expect((await reasoningOptions('qodercli', '', 'future-model')).levels).toEqual([]);
  for (const model of ['Auto', 'Fast', 'Efficient']) expect((await reasoningOptions('qodercli', '', model)).levels).toEqual([]);
  const args = ['--thinking=adaptive', '--thinking-budget', '4000', '--reasoning-effort', 'max', '--x'];
  expect(applyReasoningArg('qodercli', args, 'off', 'Qwen3.8-Flash')).toEqual(['--x', '--thinking', 'disabled']);
  expect(applyReasoningArg('qodercli', args, 'low', 'Qwen3.8-Flash')).toEqual(['--x', '--reasoning-effort', 'low']);
});

test.each(['low', 'medium', 'high', 'xhigh', 'max'])('Qoder %s does not enter fixed-budget thinking mode', effort => {
  // Qoder 1.1.86 rejects --thinking enabled without --thinking-budget before any task starts.
  const old = ['--model', 'Qwen4-Max-Preview', '--thinking', 'enabled', '--thinking-budget=8000', '--reasoning-effort', 'low'];
  const args = applyReasoningArg('qodercli', old, effort, 'Qwen4-Max-Preview');
  expect(args).toEqual(['--model', 'Qwen4-Max-Preview', '--reasoning-effort', effort]);
  expect(args).not.toContain('--thinking');
  expect(args.some(arg => arg.startsWith('--thinking-budget'))).toBe(false);
});

test('Qoder mapping matches the captured exact-model panels, excluding workflow-only Ultracode', async () => {
  const fixture = JSON.parse(readFileSync(new URL('../../server/adapters/__fixtures__/qodercli/thinking-1.1.86.json', import.meta.url), 'utf8')) as { models: Record<string, { displayedValues: string[] }> };
  for (const [model, row] of Object.entries(fixture.models)) {
    const levels = row.displayedValues.map(label => label.replace(/\s*\(Default\)/, '').trim())
      .map(label => label === 'None' ? 'off' : label === 'Extra High' ? 'xhigh' : label.toLowerCase());
    expect((await reasoningOptions('qodercli', '', model)).levels, model).toEqual(REASONING_LEVELS.filter(level => levels.includes(level)));
  }
});

test('DSH keeps exact route capabilities and advertised default from the CLI catalog', async () => {
  const dir = mkdtempSync(path.join(tmpdir(), 'fleet-effort-')); dirs.push(dir); vi.stubEnv('FLEET_DATA_DIR', dir);
  vi.mocked(execFile).mockImplementation(((...args: unknown[]) => {
    queueMicrotask(() => (args.at(-1) as Function)(null, JSON.stringify({ items: [
      { id: 'provider-a/model', reasoningLevels: ['off', 'high', 'max', 'invalid'], reasoningDefault: 'high' },
      { id: 'provider-b/model', reasoningLevels: ['low'], reasoningDefault: 'max' },
    ] }), ''));
    return { stdin: new PassThrough() };
  }) as unknown as typeof execFile);
  expect(await reasoningOptions('dsh', 'C:\\fixture\\dsh.exe', 'provider-a/model')).toMatchObject({ levels: ['off', 'high', 'max'], current: 'high' });
  expect(await reasoningOptions('dsh', 'C:\\fixture\\dsh.exe', 'provider-a/model#off')).toMatchObject({ current: 'off' });
  expect(await reasoningOptions('dsh', 'C:\\fixture\\dsh.exe', 'provider-b/model')).toMatchObject({ levels: ['low'], current: null });
  expect((await reasoningOptions('dsh', 'C:\\fixture\\dsh.exe', 'provider-a/unknown')).levels).toEqual([]);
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

test('DSH reasoning resolves the catalog default when model is null/empty/whitespace (#14)', async () => {
  const dir = mkdtempSync(path.join(tmpdir(), 'fleet-effort-')); dirs.push(dir);
  vi.stubEnv('FLEET_DATA_DIR', dir); vi.stubEnv('DSH_HOME', path.join(dir, 'dsh'));
  vi.mocked(execFile).mockImplementation(((...args: unknown[]) => {
    queueMicrotask(() => (args.at(-1) as Function)(null, JSON.stringify({ items: [
      { id: 'provider-a/model', reasoningLevels: ['off', 'high', 'max'], reasoningDefault: 'high' },
    ] }), ''));
    return { stdin: new PassThrough() };
  }) as unknown as typeof execFile);
  for (const missing of [null, undefined, '', '   ']) {
    expect(await reasoningOptions('dsh', 'C:\\fixture\\dsh.exe', missing as string | null))
      .toMatchObject({ levels: ['off', 'high', 'max'], current: 'high' });
  }
  expect(await reasoningOptions('dsh', 'C:\\fixture\\dsh.exe', 'provider-a/model#off')).toMatchObject({ current: 'off' });
});

test('DSH reasoning prefers the headless profile default over the catalog (#14)', async () => {
  const dir = mkdtempSync(path.join(tmpdir(), 'fleet-effort-')); dirs.push(dir);
  vi.stubEnv('FLEET_DATA_DIR', dir); vi.stubEnv('DSH_HOME', path.join(dir, 'dsh'));
  const headless = path.join(dir, 'dsh', 'profiles', 'headless');
  mkdirSync(headless, { recursive: true });
  writeFileSync(path.join(headless, 'cordis.patch.yml'), '- id: agent-default-model\n  provider: provider-a\n  model: model\n');
  vi.mocked(execFile).mockImplementation(((...args: unknown[]) => {
    queueMicrotask(() => (args.at(-1) as Function)(null, JSON.stringify({ items: [
      { id: 'provider-a/model', reasoningLevels: ['off', 'high'], reasoningDefault: 'high' },
    ] }), ''));
    return { stdin: new PassThrough() };
  }) as unknown as typeof execFile);
  expect(await reasoningOptions('dsh', 'C:\\fixture\\dsh.exe', null)).toMatchObject({ levels: ['off', 'high'], current: 'high' });
});

test('Codex reasoning resolves the configured default when model is null/empty (#14)', async () => {
  const dir = mkdtempSync(path.join(tmpdir(), 'fleet-effort-')); dirs.push(dir); vi.stubEnv('CODEX_HOME', dir);
  writeFileSync(path.join(dir, 'config.toml'), 'model = "sample-sol"\n');
  writeFileSync(path.join(dir, 'models_cache.json'), JSON.stringify({ models: [
    { slug: 'sample-sol', default_reasoning_level: 'low', supported_reasoning_levels: [{ effort: 'high' }, { effort: 'ultra' }] },
  ] }));
  for (const missing of [null, undefined, '', '  ']) {
    expect(await reasoningOptions('codex', '', missing as string | null)).toMatchObject({ levels: ['high', 'ultra'], current: 'low' });
  }
  expect(execFile).not.toHaveBeenCalled();
});
