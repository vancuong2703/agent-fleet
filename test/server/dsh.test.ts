import { describe, expect, test } from 'vitest';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

import type { FleetEvent } from '../../shared/types.js';
import { getAdapter } from '../../server/adapters/index.js';
import { createDshParser, dshCliArgs, profileModel } from '../../server/adapters/dsh.js';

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
    expect(usage.reduce((sum, event) => sum + (event.inputTokens ?? 0), 0)).toBe(3883);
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
});

describe('dsh headless command line', () => {
  test('runs the Electron exe as Node against the bundled CLI, brief on stdin', () => {
    expect(getAdapter('dsh').headless(headlessInput)).toEqual({
      cmd: 'C:\\bin\\agent.exe',
      args: [
        '--expose-internals', ENTRY,
        '--profile', 'headless',
        '--json',
        '--permission-mode', 'workspace-write',
        '--approval-policy', 'never',
        '-',
      ],
      env: { ELECTRON_RUN_AS_NODE: '1' },
      stdin: headlessInput.brief,
    });
  });

  test('inserts --session-id and extraArgs before the final -', () => {
    const spec = getAdapter('dsh').headless({ ...headlessInput, sessionId: 'sess-123', extraArgs: ['--foo'] });
    expect(spec.args).toEqual([
      '--expose-internals', ENTRY,
      '--profile', 'headless',
      '--json',
      '--permission-mode', 'workspace-write',
      '--approval-policy', 'never',
      '--session-id', 'sess-123',
      '--foo',
      '-',
    ]);
  });

  test('dshCliArgs derives the CLI entry from the bin directory', () => {
    expect(dshCliArgs('C:\\bin\\agent.exe')).toEqual(['--expose-internals', ENTRY]);
  });

  test('interactive opens the desktop app with no args', () => {
    expect(getAdapter('dsh').interactive({ bin: 'C:\\bin\\agent.exe', cwd: 'C:\\wt', sessionId: 's1' }))
      .toEqual({ cmd: 'C:\\bin\\agent.exe', args: [] });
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