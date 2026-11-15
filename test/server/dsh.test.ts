import { afterEach, describe, expect, test, vi } from 'vitest';
import { readFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import type { FleetEvent } from '../../shared/types.js';
import { getAdapter } from '../../server/adapters/index.js';
import { createDshParser, dshCliArgs, profileModel, readHeadlessModel } from '../../server/adapters/dsh.js';
import { dshChatEntry } from '../../server/dsh-chat.js';

const ENTRY = 'C:\\bin\\resources\\app.asar\\dsh\\node_modules\\@deepseek-ai\\dsh-desktop-host\\lib\\cli.js';

function fixtureLines(): string[] {
  const file = fileURLToPath(new URL('../../server/adapters/__fixtures__/dsh/basic.jsonl', import.meta.url));
  return readFileSync(file, 'utf8').split(/\r?\n/).filter((line) => line.length > 0);
}

const MODEL = 'tokenharbor/deepseek-v4.1-flash:free';

function parseAll(): FleetEvent[] {
  // A fixed model: the adapter's own parser reads the real ~/.dsh profile of this machine.
  const parse = createDshParser(MODEL);
  return fixtureLines().flatMap((line) => parse(line, 'stdout'));
}

function ofKind<K extends FleetEvent['kind']>(events: FleetEvent[], kind: K): Extract<FleetEvent, { kind: K }>[] {
  return events.filter((event): event is Extract<FleetEvent, { kind: K }> => event.kind === kind);
}

const headlessInput = {
  bin: 'C:\\bin\\agent.exe',
  brief: 'Sửa "lỗi" ở \'đây\'\nDòng 2 — ✓',
  briefFile: 'C:\\tmp\\brief.md',
  cwd: 'C:\\wt\\repo',
  extraArgs: [] as string[],
};

describe('dsh fixture parsing', () => {
  test('every fixture line produces at least one event', () => {
    const parse = getAdapter('dsh').createParser();
    for (const line of fixtureLines()) {
      expect(parse(line, 'stdout').length, `lost line: ${line.slice(0, 90)}`).toBeGreaterThanOrEqual(1);
    }
  });

  test('emits the session once', () => {
    expect(ofKind(parseAll(), 'session').map((event) => event.id)).toEqual([
      'session-3af6c485-bb78-49e6-b484-41338e5a7af0',
    ]);
  });

  test('maps two tool calls: write to file_edit, read to tool', () => {
    const events = parseAll();
    expect(ofKind(events, 'file_edit').map((event) => event.path)).toEqual(['C:\\work\\repo\\hello.txt']);
    const tools = ofKind(events, 'tool');
    expect(tools).toHaveLength(1);
    expect(tools[0]).toMatchObject({ name: 'read', detail: 'C:\\work\\repo\\hello.txt' });
  });

  test('sums step_end usage as countable tokens of the profile model', () => {
    const usage = ofKind(parseAll(), 'usage');
    expect(usage).toHaveLength(3);
    expect(usage.reduce((sum, event) => sum + (event.inputTokens ?? 0), 0)).toBe(29227);
    expect(usage.reduce((sum, event) => sum + (event.outputTokens ?? 0), 0)).toBe(241);
    expect(usage.reduce((sum, event) => sum + (event.cachedInputTokens ?? 0), 0)).toBe(25344);
    for (const event of usage) {
      expect(event).toMatchObject({ model: MODEL, usageScope: 'delta', tokenSource: 'reported' });
      // attributionOnly events never reach the run totals (runner skips them); dsh tokens must.
      expect(event.attributionOnly).toBeUndefined();
    }
    expect(usage.map((event) => event.usageId)).toEqual(['step-1-1', 'step-1-2', 'step-1-3']);
  });

  test('thinking stays raw; the answer is one message (final does not repeat text)', () => {
    const events = parseAll();
    const messages = ofKind(events, 'message').map((event) => event.text);
    expect(messages).toHaveLength(1);
    expect(messages[0]).toMatch(/^DONE/);
    expect(messages[0]).toContain('hello.txt');
    expect(getAdapter('dsh').finalMessage(events)).toContain('DONE');
    const parse = getAdapter('dsh').createParser();
    const thinking = '{"type":"thinking","text":"Let me verify."}';
    expect(parse(thinking, 'stdout')).toEqual([{ kind: 'raw', stream: 'stdout', text: thinking }]);
  });

  test('final text that differs from the last text is still emitted', () => {
    const parse = createDshParser(MODEL);
    parse('{"type":"text","text":"step note"}', 'stdout');
    expect(parse('{"type":"final","reason":{"kind":"completed"},"text":"summary"}', 'stdout')).toEqual([{ kind: 'message', text: 'summary' }]);
  });

  test('profileModel reads provider/model from the headless patch layer', () => {
    const yaml = [
      '- insert:',
      '    - id: th-key',
      '      name: ../../th-key/plugin/index.js',
      '- id: agent-default-model',
      "  name: '@deepseek-ai/dsh-agent-default-model'",
      '  config:',
      '    provider: tokenharbor',
      '    model: "deepseek-v4.1-flash:free"',
      '- id: llm-pi-ai',
      '  config:',
      '    model: other',
    ].join('\n');
    expect(profileModel(yaml)).toBe('tokenharbor/deepseek-v4.1-flash:free');
    expect(profileModel('- id: llm-pi-ai\n  config: {}\n')).toBeNull();
  });

  test('readHeadlessModel stays exported and always resolves to a label', () => {
    // Other modules import it to label usage when the profile cannot be read.
    expect(readHeadlessModel()).toMatch(/\S/);
  });

  test('non-JSON stderr stays raw', () => {
    const parse = getAdapter('dsh').createParser();
    expect(parse('not json', 'stderr')).toEqual([{ kind: 'raw', stream: 'stderr', text: 'not json' }]);
  });
});

describe('dsh final error', () => {
  test('SERVER/503 key-pool exhaustion is a retryable system error, not agent', () => {
    const parse = getAdapter('dsh').createParser();
    const line = JSON.stringify({
      type: 'final', sessionId: 'session-x',
      reason: { kind: 'error', error: { message: '503: key-pool[th]: all keys exhausted or cooling', code: 'SERVER' } },
      text: '',
    });
    const events = parse(line, 'stdout');
    expect(ofKind(events, 'error')).toEqual([
      { kind: 'error', text: '503: key-pool[th]: all keys exhausted or cooling', category: 'system' },
    ]);
    expect(ofKind(events, 'message')).toHaveLength(0);
  });

  test('a non-provider failure stays an agent error', () => {
    const parse = getAdapter('dsh').createParser();
    const line = JSON.stringify({ type: 'final', reason: { kind: 'error', error: { message: 'boom', code: 'TOOL' } }, text: '' });
    expect(ofKind(parse(line, 'stdout'), 'error')).toEqual([{ kind: 'error', text: 'boom', category: 'agent' }]);
  });

  test('an exhausted quota or balance is its own category, never agent/system', () => {
    const parse = getAdapter('dsh').createParser();
    const exhausted = JSON.stringify({
      type: 'final',
      reason: { kind: 'error', error: { message: '402: insufficient balance for this key', code: 'QUOTA' } },
      text: '',
    });
    expect(ofKind(parse(exhausted, 'stdout'), 'error')).toEqual([
      { kind: 'error', text: '402: insufficient balance for this key', category: 'quota' },
    ]);
    const limited = JSON.stringify({ type: 'final', finishReason: 'error', error: '429: rate limit reached for this key' });
    expect(ofKind(parse(limited, 'stdout'), 'error')).toEqual([
      { kind: 'error', text: '429: rate limit reached for this key', category: 'quota' },
    ]);
  });

  test('a quota error carries the reset moment it names', () => {
    const parse = getAdapter('dsh').createParser();
    const text = 'You\u2019ve hit your usage limit. Please try again at 1:13 PM.';
    const line = JSON.stringify({ type: 'final', reason: { kind: 'error', error: { message: text, code: 'QUOTA' } }, text: '' });
    const [error] = ofKind(parse(line, 'stdout'), 'error');
    expect(error).toMatchObject({ kind: 'error', text, category: 'quota', resetText: '1:13 PM' });
    expect(error?.resetAt).toBeTypeOf('number');
  });
});

function isOutsideCwd(dir: string | undefined, cwd: string): boolean {
  if (!dir) return false;
  const rel = path.relative(path.resolve(cwd), path.resolve(dir));
  return rel.startsWith('..') || path.isAbsolute(rel);
}

describe('dsh headless command line', () => {
  afterEach(() => {
    vi.unstubAllEnvs();
  });

  test('runs DSH Chat through Node, keeping brief on stdin', () => {
    expect(getAdapter('dsh').headless(headlessInput)).toEqual({
      cmd: process.execPath,
      args: [
        dshChatEntry(), 'run', '--install', 'C:\\bin',
        '--json', '--permission', 'workspace-write', '--approval-policy', 'never', '--cwd', headlessInput.cwd,
        '-',
      ],
      env: expect.objectContaining({
        DSH_CHAT_FLEET: '1',
        TMP: expect.any(String),
        TEMP: expect.any(String),
        TMPDIR: expect.any(String),
      }),
      stdin: headlessInput.brief,
    });
  });

  test('places TMP, TEMP and TMPDIR strictly outside the workspace cwd', () => {
    for (const cwd of [headlessInput.cwd, path.join(os.tmpdir(), 'nested-wt'), path.resolve(os.tmpdir())]) {
      const env = getAdapter('dsh').headless({ ...headlessInput, cwd }).env ?? {};
      expect(isOutsideCwd(env.TMP, cwd), `TMP=${env.TMP} cwd=${cwd}`).toBe(true);
      expect(env.TEMP).toBe(env.TMP);
      expect(env.TMPDIR).toBe(env.TMP);
    }
  });

  test('ignores parent env TMP/TEMP/TMPDIR pointing inside the workspace cwd', () => {
    const inside = path.join(headlessInput.cwd, '.fleet-tmp', 'tmp');
    vi.stubEnv('TMP', inside);
    vi.stubEnv('TEMP', inside);
    vi.stubEnv('TMPDIR', inside);
    const env = getAdapter('dsh').headless(headlessInput).env ?? {};
    expect(isOutsideCwd(env.TMP, headlessInput.cwd)).toBe(true);
    expect(env.TEMP).toBe(env.TMP);
    expect(env.TMPDIR).toBe(env.TMP);
  });

  test('inserts --session and extraArgs before the final -', () => {
    const spec = getAdapter('dsh').headless({ ...headlessInput, sessionId: 'sess-123', extraArgs: ['--foo'] });
    expect(spec.args).toEqual([
      dshChatEntry(), 'run', '--install', 'C:\\bin',
      '--json', '--permission', 'workspace-write', '--approval-policy', 'never', '--cwd', headlessInput.cwd,
      '--foo',
      '--session', 'sess-123',
      '-',
    ]);
  });

  test('extraArgs with --permission danger-full-access appears after default workspace-write', () => {
    const spec = getAdapter('dsh').headless({ ...headlessInput, extraArgs: ['--permission', 'danger-full-access'] });
    expect(spec.args).toEqual([
      dshChatEntry(), 'run', '--install', 'C:\\bin',
      '--json', '--permission', 'workspace-write', '--approval-policy', 'never', '--cwd', headlessInput.cwd,
      '--permission', 'danger-full-access',
      '-',
    ]);
  });

  test('dshCliArgs derives the CLI entry from the bin directory', () => {
    expect(dshCliArgs('C:\\bin\\agent.exe')).toEqual(['--expose-internals', ENTRY]);
  });

  test('interactive opens DSH Chat in the task worktree and resumes the session', () => {
    expect(getAdapter('dsh').interactive({ bin: 'C:\\bin\\agent.exe', cwd: 'C:\\wt', sessionId: 's1' }))
      .toEqual({ cmd: process.execPath, args: [dshChatEntry(), '--install', 'C:\\bin', '--cwd', 'C:\\wt', '--session', 's1'] });
  });

  test('supports headless mode', () => {
    expect(getAdapter('dsh').headlessSupported).toBe(true);
  });
});

describe('dsh detect', () => {
  test('reports "chưa cài" without a usable bin', async () => {
    const cfg = (bin: string | null) => ({ bin, maxParallel: 2, extraArgs: [] });
    await expect(getAdapter('dsh').detect(cfg(null))).resolves.toEqual({ ok: false, reason: 'chưa cài' });
    await expect(getAdapter('dsh').detect(cfg('C:\\nope\\missing.exe'))).resolves.toEqual({ ok: false, reason: 'chưa cài' });
  });
});

describe('DSH Chat bridge', () => {
  test('uses the bundled Node frontend with a run-specific model and saved session', () => {
    const spec = getAdapter('dsh').headless({ ...headlessInput, sessionId: 'session-old', extraArgs: ['--model', 'local-test/code#high'] });
    expect(spec.cmd).toBe(process.execPath);
    expect(spec.args[0]).toMatch(/plugins[\\/]dsh-chat[\\/]bin[\\/]dsh-chat\.mjs$/);
    expect(spec.args).toEqual(expect.arrayContaining(['run', '--json', '--install', 'C:\\bin', '--model', 'local-test/code#high', '--session', 'session-old', '-']));
    expect(spec.env).toMatchObject({ DSH_CHAT_FLEET: '1' });
    expect(spec.stdin).toBe(headlessInput.brief);
    expect(getAdapter('dsh').interactive({ bin: headlessInput.bin, cwd: headlessInput.cwd, sessionId: 'session-old', model: 'local-test/code#high' }).args)
      .toEqual(expect.arrayContaining(['--model', 'local-test/code#high', '--session', 'session-old']));
  });

  test('counts committed steps once, ignores streaming/final usage, and reads tool arguments', () => {
    const parse = createDshParser(MODEL);
    const step = { type: 'step_end', stepId: 'message-1', model: 'local-test/code', usage: { inputTokens: 64, cacheReadTokens: 32, outputTokens: 12 } };
    const events = [
      { type: 'usage', usage: step.usage }, step, step,
      { type: 'tool_call', tool: 'write', arguments: JSON.stringify({ file_path: 'C:\\work\\hello.txt' }) },
      { type: 'final', finishReason: 'completed', text: 'DONE', usage: step.usage },
    ].flatMap(line => parse(JSON.stringify(line), 'stdout'));
    expect(ofKind(events, 'usage')).toEqual([expect.objectContaining({ inputTokens: 96, cachedInputTokens: 32, outputTokens: 12, model: 'local-test/code', usageScope: 'delta' })]);
    expect(ofKind(events, 'file_edit')).toEqual([{ kind: 'file_edit', path: 'C:\\work\\hello.txt' }]);
    expect(ofKind(events, 'message')).toEqual([{ kind: 'message', text: 'DONE' }]);
  });

  test('a failed or cancelled frontend final cannot become a successful Fleet run', () => {
    const parse = createDshParser(MODEL);
    expect(ofKind(parse(JSON.stringify({ type: 'final', finishReason: 'error', error: '503 heavy load' }), 'stdout'), 'error'))
      .toEqual([{ kind: 'error', category: 'system', text: '503 heavy load' }]);
    expect(ofKind(parse(JSON.stringify({ type: 'final', finishReason: 'cancelled' }), 'stdout'), 'error')).toHaveLength(1);
  });
});
