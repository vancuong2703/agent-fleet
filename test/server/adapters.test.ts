import { describe, expect, test } from 'vitest';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

import type { AgentId, FleetEvent } from '../../shared/types.js';
import { getAdapter } from '../../server/adapters/index.js';
import { codexSandboxArgs } from '../../server/adapters/codex.js';
import { QODER_NO_MCP_ARGS } from '../../server/adapters/qodercli.js';
import { opencodeNoMcpEnv } from '../../server/adapters/opencode.js';

const NET = ['-c', 'sandbox_workspace_write.network_access=true'];
const CACHE = ['--add-dir', 'C:\\tmp\\npm-cache', '-c', 'shell_environment_policy.set.NPM_CONFIG_CACHE="C:\\\\tmp\\\\npm-cache"'];

const AGENTS: AgentId[] = ['codex', 'qodercli', 'agy', 'opencode'];

function fixtureLines(agent: string): string[] {
  const file = fileURLToPath(
    new URL(
      `../../server/adapters/__fixtures__/${agent}/success.stdout.txt`,
      import.meta.url,
    ),
  );
  return readFileSync(file, 'utf8')
    .split(/\r?\n/)
    .filter((line) => line.length > 0);
}

function parseAll(agent: AgentId): FleetEvent[] {
  const parse = getAdapter(agent).createParser();
  return fixtureLines(agent).flatMap((line) => parse(line, 'stdout'));
}

function ofKind<K extends FleetEvent['kind']>(
  events: FleetEvent[],
  kind: K,
): Extract<FleetEvent, { kind: K }>[] {
  return events.filter((event): event is Extract<FleetEvent, { kind: K }> => event.kind === kind);
}

const cfg = (bin: string | null) => ({ bin, maxParallel: 2, extraArgs: [] });

const headlessInput = {
  bin: 'C:\\bin\\agent.exe',
  brief: 'Sửa "lỗi" ở \'đây\'\nDòng 2 — ✓',
  briefFile: 'C:\\tmp\\brief.md',
  cwd: 'C:\\wt\\repo',
  extraArgs: [] as string[],
};

describe('fixture parsing (recorded real output)', () => {
  for (const agent of AGENTS) {
    test(`${agent}: every fixture line produces at least one event`, () => {
      const parse = getAdapter(agent).createParser();
      for (const line of fixtureLines(agent)) {
        expect(parse(line, 'stdout').length, `lost line: ${line.slice(0, 90)}`).toBeGreaterThanOrEqual(1);
      }
    });

    test(`${agent}: fixture yields a message, an edit/command to hello.txt, usage and a session`, () => {
      const events = parseAll(agent);
      const messages = ofKind(events, 'message').map((event) => event.text);

      expect(messages.length).toBeGreaterThanOrEqual(1);
      expect(messages.some((text) => text.includes('hello.txt'))).toBe(true);
      expect(
        events.some(
          (event) =>
            (event.kind === 'file_edit' && event.path.includes('hello.txt')) ||
            (event.kind === 'command' && event.cmd.includes('hello.txt')),
        ),
      ).toBe(true);
      expect(events.some((event) => event.kind === 'usage')).toBe(true);
      expect(events.some((event) => event.kind === 'session')).toBe(true);
      expect(getAdapter(agent).finalMessage(events)).toBeTruthy();
    });
  }
});

describe('codex parser', () => {
  test('maps thread.started, command_execution and turn.completed', () => {
    const events = parseAll('codex');

    expect(ofKind(events, 'session').map((event) => event.id)).toEqual([
      '01a19c1e-996a-7123-8eea-0129c3ae74be',
    ]);

    const commands = ofKind(events, 'command');
    expect(commands.some((event) => event.cmd.includes('hello.txt'))).toBe(true);
    // item.started carries no exit code, item.completed does.
    expect(commands.some((event) => event.exitCode === undefined)).toBe(true);
    expect(commands.some((event) => event.exitCode === 0)).toBe(true);

    const usage = ofKind(events, 'usage');
    expect(usage).toHaveLength(1);
    expect(usage[0]).toMatchObject({ inputTokens: 37828, outputTokens: 158 });
  });

  test('maps cached and reasoning tokens', () => {
    const usage = ofKind(parseAll('codex'), 'usage');
    expect(usage).toHaveLength(1);
    expect(usage[0]).toMatchObject({
      inputTokens: 37828,
      cachedInputTokens: 26880,
      outputTokens: 158,
      reasoningTokens: 56,
      tokenSource: 'reported',
    });
  });

  test('keeps unknown lines as raw', () => {
    const parse = getAdapter('codex').createParser();
    expect(parse('{"type":"turn.started"}', 'stdout')).toEqual([
      { kind: 'raw', stream: 'stdout', text: '{"type":"turn.started"}' },
    ]);
  });
});

describe('qodercli parser', () => {
  test('maps init session, Write tool to file_edit and result usage', () => {
    const events = parseAll('qodercli');

    expect(ofKind(events, 'session').map((event) => event.id)).toEqual([
      '2d64b2da-b792-46ee-a31d-260f8a1c9612',
    ]);

    const edits = ofKind(events, 'file_edit');
    expect(edits).toHaveLength(1);
    expect(edits[0].path).toContain('hello.txt');

    const usage = ofKind(events, 'usage');
    expect(usage).toHaveLength(1);
    expect(usage[0].costUsd).toBe(0);
  });

  test('zero tokens are not reported', () => {
    const usage = ofKind(parseAll('qodercli'), 'usage');
    expect(usage.length).toBeGreaterThan(0);
    for (const event of usage) {
      if (event.tokenSource !== 'reported') continue;
      expect((event.inputTokens ?? 0) + (event.outputTokens ?? 0)).toBeGreaterThan(0);
    }
  });

  test('maps a non-file tool_use to a tool event', () => {
    const parse = getAdapter('qodercli').createParser();
    const line = JSON.stringify({
      type: 'assistant',
      message: {
        content: [{ type: 'tool_use', name: 'Bash', input: { command: 'npm test' } }],
      },
    });
    expect(parse(line, 'stdout')).toEqual([{ kind: 'tool', name: 'Bash', detail: 'npm test' }]);
  });
});

describe('agy parser', () => {
  test('surfaces a headless permission denial as an error and preserves its raw diagnostic', () => {
    const parse = getAdapter('agy').createParser();
    const message = 'permission check failed for unsandboxed "node check.cjs": user denied permission to run command';
    const line = JSON.stringify({ event: 'step_update', step_update: {
      state: 'ERROR', step_type: 'tool', tool_name: 'run_command',
      tool_info: { error: { type: 'TOOL_ERROR', message } },
    } });
    // One denied command is a warning: the runner decides at the end whether the turn failed.
    expect(parse(line, 'stdout')).toEqual([
      { kind: 'raw', stream: 'stdout', text: line },
      { kind: 'warning', code: 'command_denied', text: message },
    ]);
    const withCommand = JSON.stringify({ event: 'step_update', step_update: {
      state: 'ERROR', step_type: 'tool', tool_name: 'run_command',
      tool_info: { parameters: { CommandLine: 'node check.cjs' }, error: { type: 'TOOL_ERROR', message } },
    } });
    expect(parse(withCommand, 'stdout')).toContainEqual(expect.objectContaining({ kind: 'warning', code: 'command_denied', command: 'node check.cjs' }));
    const stderr = 'jetski: no output produced — a tool required the "command" permission that headless mode cannot prompt for, so it was auto-denied.';
    expect(parse(stderr, 'stderr')).toContainEqual({ kind: 'warning', code: 'denied_turn_end', text: stderr });
    // Quoted content on stdout is not a CLI permission diagnostic.
    expect(parse(stderr, 'stdout')).toEqual([{ kind: 'raw', stream: 'stdout', text: stderr }]);
  });

  test('failed result cannot be mistaken for success even without a tool error', () => {
    const parse = getAdapter('agy').createParser();
    expect(parse(JSON.stringify({ event: 'result', result: {
      status: 'ERROR', error: { message: 'Backend unavailable' },
    } }), 'stdout')).toContainEqual({ kind: 'error', category: 'agent', text: 'Backend unavailable' });
  });

  test('keeps recoverable non-permission tool failures raw and exposes command details on completion', () => {
    const parse = getAdapter('agy').createParser();
    const line = JSON.stringify({ event: 'step_update', step_update: {
      state: 'ERROR', step_type: 'tool', tool_info: { error: { message: 'File not found' } },
    } });
    expect(parse(line, 'stdout')).toEqual([{ kind: 'raw', stream: 'stdout', text: line }]);
    expect(parse(JSON.stringify({ event: 'step_update', step_update: {
      state: 'DONE', step_type: 'tool', tool_name: 'run_command',
      tool_info: { parameters: { CommandLine: 'node check.cjs' } },
    } }), 'stdout')).toEqual([{ kind: 'tool', name: 'run_command', detail: 'node check.cjs' }]);
    const out = 'Created At: x\nCommand exited with code 1.\n\nFAIL';
    expect(parse(JSON.stringify({ event: 'step_update', step_update: {
      state: 'DONE', step_type: 'tool', tool_name: 'run_command',
      tool_info: { parameters: { CommandLine: 'npm test' }, output: out },
    } }), 'stdout')).toEqual([{ kind: 'command', cmd: 'npm test', exitCode: 1, output: out }]);
  });

  test('accumulates text deltas into one message and still keeps every chunk', () => {
    const events = parseAll('agy');

    const messages = ofKind(events, 'message');
    expect(messages).toHaveLength(1);
    expect(messages[0].text).toContain('hello.txt');
    expect(messages[0].text).toContain('xin chào');

    expect(ofKind(events, 'file_edit').map((event) => event.path)).toEqual([
      expect.stringContaining('hello.txt'),
    ]);
    expect(ofKind(events, 'session').map((event) => event.id)).toEqual([
      '3db1ffa4-e9f8-42de-83c8-c0143265ffe3',
    ]);

    const usage = ofKind(events, 'usage');
    expect(usage).toHaveLength(3);
    expect(usage.find((event) => event.usageScope === 'cumulative')).toMatchObject({
      inputTokens: 21326,
      outputTokens: 304,
    });
  });

  test('maps cache_read and thinking tokens from step_update without double counting result', () => {
    const usage = ofKind(parseAll('agy'), 'usage');
    const deltas = usage.filter((event) => event.usageScope === 'delta');
    expect(deltas).toHaveLength(2);
    expect(new Set(deltas.map((event) => event.usageId)).size).toBe(2);
    expect(deltas.every((event) => event.tokenSource === 'reported')).toBe(true);
    expect(deltas[0]).toMatchObject({
      inputTokens: 10523,
      outputTokens: 199,
      cachedInputTokens: 0,
      reasoningTokens: 98,
    });
    expect(deltas[1]).toMatchObject({
      inputTokens: 10803,
      outputTokens: 105,
      cachedInputTokens: 8469,
      reasoningTokens: 14,
    });

    const cumulative = usage.filter((event) => event.usageScope === 'cumulative');
    expect(cumulative).toHaveLength(1);
    expect(cumulative[0]).toMatchObject({
      inputTokens: 21326,
      outputTokens: 304,
      cachedInputTokens: 8469,
      reasoningTokens: 112,
    });

    // runner.ts adds deltas and overwrites on cumulative: result must not be counted twice.
    let totalInput = 0;
    for (const event of usage) {
      totalInput = event.usageScope === 'cumulative'
        ? (event.inputTokens ?? totalInput)
        : totalInput + (event.inputTokens ?? 0);
    }
    expect(totalInput).toBe(cumulative[0]?.inputTokens);
    expect(totalInput).toBeLessThanOrEqual(21326);
  });
});

describe('opencode parser', () => {
  test('emits the session once, maps write tool and sums step_finish tokens', () => {
    const events = parseAll('opencode');

    expect(ofKind(events, 'session').map((event) => event.id)).toEqual([
      'ses_e63e04c94ffeQVQI4p1bC8qFkA',
    ]);

    expect(ofKind(events, 'file_edit').map((event) => event.path)).toEqual(['hello.txt']);

    const usage = ofKind(events, 'usage');
    expect(usage).toHaveLength(2);
    expect(usage.reduce((sum, event) => sum + (event.inputTokens ?? 0), 0)).toBe(15530);
    expect(usage.every((event) => event.costUsd === 0)).toBe(true);
  });

  test('maps cache.read and reasoning tokens', () => {
    const usage = ofKind(parseAll('opencode'), 'usage');
    expect(usage[0]).toMatchObject({
      inputTokens: 7728,
      outputTokens: 57,
      cachedInputTokens: 256,
      reasoningTokens: 0,
      tokenSource: 'reported',
    });
    expect(usage[1]).toMatchObject({ cachedInputTokens: 2048, reasoningTokens: 0 });
  });

  test('opencode provider quota error is categorised as quota, not agent', () => {
    const parse = getAdapter('opencode').createParser();
    const quota = parse(JSON.stringify({ type: 'error', error: { type: 'provider.quota', message: 'Your Pass allowance for this period is used up' } }), 'stdout');
    expect(quota).toEqual([{ kind: 'error', text: 'Your Pass allowance for this period is used up', category: 'quota' }]);
    const other = parse(JSON.stringify({ type: 'error', error: { type: 'tool.failed', message: 'boom' } }), 'stdout');
    expect(other).toEqual([{ kind: 'error', text: 'boom', category: 'agent' }]);
  });

  test('opencode input includes cache.read; cached equals cache.read', () => {
    const parse = getAdapter('opencode').createParser();
    const usage = ofKind(parse(JSON.stringify({ type: 'step_finish', part: { tokens: { input: 8512, cache: { read: 8832 } } } }), 'stdout'), 'usage');
    expect(usage).toEqual([{ kind: 'usage', inputIncludesCache: true, inputTokens: 17344, cachedInputTokens: 8832, tokenSource: 'reported' }]);
  });

  test.each([
    [{ input: 12 }, { inputTokens: 12, tokenSource: 'reported' }],
    [{ cache: { read: 9 } }, { inputTokens: 9, cachedInputTokens: 9, tokenSource: 'reported' }],
    [{ input: 0, cache: { read: 0 } }, { inputTokens: 0, cachedInputTokens: 0 }],
    [{}, {}],
  ])('opencode input preserves available values when fields are absent (%j)', (tokens, expected) => {
    const parse = getAdapter('opencode').createParser();
    const usage = ofKind(parse(JSON.stringify({ type: 'step_finish', part: { tokens } }), 'stdout'), 'usage');
    expect(usage).toEqual([{ kind: 'usage', inputIncludesCache: true, ...expected }]);
  });

  test('maps a non-write tool_use to a tool event', () => {
    const parse = getAdapter('opencode').createParser();
    const line = JSON.stringify({
      type: 'tool_use',
      sessionID: 'ses_x',
      part: { tool: 'bash', state: { title: 'npm test', input: { command: 'npm test' } } },
    });
    // First line declares the session, the tool event follows it.
    expect(parse(line, 'stdout')).toEqual([
      { kind: 'session', id: 'ses_x' },
      { kind: 'tool', name: 'bash', detail: 'npm test' },
    ]);
  });
});

describe('headless command lines', () => {
  test('codex uses a writable npm cache outside the tracked worktree', () => {
    const spec = getAdapter('codex').headless(headlessInput);
    expect(spec.env?.NPM_CONFIG_CACHE).toBe('C:\\tmp\\npm-cache');
    expect(spec.args).toContain('C:\\tmp\\npm-cache');
  });
  test('codex sends the brief on stdin and reads it with -', () => {
    expect(getAdapter('codex').headless(headlessInput)).toEqual({
      cmd: 'C:\\bin\\agent.exe',
      args: ['exec', '--json', '-s', 'workspace-write', '-C', 'C:\\wt\\repo', ...NET, ...CACHE, '-'],
      stdin: headlessInput.brief,
      env: { NPM_CONFIG_CACHE: 'C:\\tmp\\npm-cache' },
    });
  });

  test('codex inserts extraArgs before the final -', () => {
    const spec = getAdapter('codex').headless({ ...headlessInput, extraArgs: ['--foo'] });
    expect(spec.args).toEqual([
      'exec',
      '--json',
      '-s',
      'workspace-write',
      '-C',
      'C:\\wt\\repo',
      ...NET,
      ...CACHE,
      '--foo',
      '-',
    ]);
  });

  test('codex without a resolved Git directory retains the legacy sandbox settings', () => {
    expect(codexSandboxArgs()).toEqual(NET);
  });

  test('qodercli passes the brief as the last positional argument', () => {
    expect(getAdapter('qodercli').headless(headlessInput)).toEqual({
      cmd: 'C:\\bin\\agent.exe',
      args: [
        '-p',
        '-o',
        'stream-json',
        '--permission-mode',
        'auto',
        '-w',
        'C:\\wt\\repo',
        ...QODER_NO_MCP_ARGS,
        '--',
        headlessInput.brief,
      ],
    });
  });

  test('qodercli loads no MCP servers unless extraArgs bring their own --mcp-config', () => {
    expect(QODER_NO_MCP_ARGS).toEqual(['--strict-mcp-config', '--mcp-config', '{"mcpServers":{}}']);
    const own = getAdapter('qodercli').headless({ ...headlessInput, extraArgs: ['--mcp-config', 'mine.json'] });
    expect(own.args).not.toContain('--strict-mcp-config');
    expect(own.args).toContain('mine.json');
  });

  test('qodercli normalizes Qwen4-Max-Preview and case variants to qmodel_latest across arg styles', () => {
    const qoder = getAdapter('qodercli');

    const flagSpace = qoder.headless({ ...headlessInput, extraArgs: ['--model', 'Qwen4-Max-Preview', '--foo'] });
    expect(flagSpace.args).toContain('--foo');
    const modelIdx1 = flagSpace.args.indexOf('--model');
    expect(flagSpace.args[modelIdx1 + 1]).toBe('qmodel_latest');

    const shortFlag = qoder.headless({ ...headlessInput, extraArgs: ['-m', 'qwen4-max-preview', '--bar', 'baz'] });
    expect(shortFlag.args).toContain('--bar');
    expect(shortFlag.args).toContain('baz');
    const modelIdx2 = shortFlag.args.indexOf('-m');
    expect(shortFlag.args[modelIdx2 + 1]).toBe('qmodel_latest');

    const equalsFlag = qoder.headless({ ...headlessInput, extraArgs: ['--model=Qwen4-Max-Preview'] });
    expect(equalsFlag.args).toContain('--model=qmodel_latest');

    const mixedCase = qoder.headless({ ...headlessInput, extraArgs: ['--model=qWEN4-mAx-PREview'] });
    expect(mixedCase.args).toContain('--model=qmodel_latest');

    const otherModel = qoder.headless({ ...headlessInput, extraArgs: ['-m', 'Qwen3.8-Flash', '--model=Qwen3.8-Flash'] });
    const otherIdx = otherModel.args.indexOf('-m');
    expect(otherModel.args[otherIdx + 1]).toBe('Qwen3.8-Flash');
    expect(otherModel.args).toContain('--model=Qwen3.8-Flash');
  });

  test('opencode disables every configured MCP server for the run only', () => {
    const config = JSON.stringify({ model: 'x', mcp: { blender: { type: 'local', command: ['uvx', 'mcp-for-blender'], enabled: true }, off: { type: 'local', command: ['y'], enabled: false } } });
    const env = opencodeNoMcpEnv({ USERPROFILE: 'C:\\Users\\u' }, () => config);
    expect(JSON.parse(env!.OPENCODE_CONFIG_CONTENT!)).toEqual({ mcp: { blender: { type: 'local', command: ['uvx', 'mcp-for-blender'], enabled: false } } });
    // An explicit override, a config without MCP, or an unreadable file add nothing.
    expect(opencodeNoMcpEnv({ OPENCODE_CONFIG_CONTENT: '{}' }, () => config)).toBeUndefined();
    expect(opencodeNoMcpEnv({}, () => JSON.stringify({ model: 'x' }))).toBeUndefined();
    expect(opencodeNoMcpEnv({}, () => { throw new Error('missing'); })).toBeUndefined();
  });

  test('agy gives the brief to -p with nothing after it', () => {
    const spec = getAdapter('agy').headless({ ...headlessInput, extraArgs: ['--verbose'] });
    expect(spec).toEqual({
      cmd: 'C:\\bin\\agent.exe',
      args: [
        '--output-format',
        'stream-json',
        '--mode',
        'accept-edits',
        '--verbose',
        '-p',
        headlessInput.brief,
      ],
    });
    expect(spec.args[spec.args.length - 1]).toBe(headlessInput.brief);
  });

  test('opencode puts extraArgs before the brief', () => {
    const spec = getAdapter('opencode').headless({
      ...headlessInput,
      extraArgs: ['-m', 'harbor-pool/deepseek-v4.1-flash:free'],
    });
    // `env` depends on the machine's opencode.json (MCP switch-off); covered separately.
    expect({ cmd: spec.cmd, args: spec.args }).toEqual({
      cmd: 'C:\\bin\\agent.exe',
      args: [
        'run',
        '--standalone',
        '--format',
        'json',
        '--auto',
        '-m',
        'harbor-pool/deepseek-v4.1-flash:free',
        '--',
        headlessInput.brief,
      ],
    });
  });

  test('all real adapters support headless mode', () => {
    for (const agent of AGENTS) {
      expect(getAdapter(agent).headlessSupported, agent).toBe(true);
    }
  });
});

describe('detect', () => {
  for (const agent of AGENTS) {
    test(`${agent} reports "chưa cài" without a usable bin`, async () => {
      await expect(getAdapter(agent).detect(cfg(null))).resolves.toEqual({
        ok: false,
        reason: 'chưa cài',
      });
      await expect(getAdapter(agent).detect(cfg('C:\\nope\\missing.exe'))).resolves.toEqual({
        ok: false,
        reason: 'chưa cài',
      });
    });
  }

  test('returns the first --version line when the bin runs', async () => {
    for (const agent of AGENTS) {
      const result = await getAdapter(agent).detect(cfg(process.execPath));
      expect(result.ok, agent).toBe(true);
      expect(result.version, agent).toMatch(/^v\d/);
    }
  });
});

describe('interactive resume commands', () => {
  test('codex', () => {
    expect(
      getAdapter('codex').interactive({ bin: 'C:\\codex.exe', cwd: 'C:\\wt', sessionId: 's1' }),
    ).toEqual({ cmd: 'C:\\codex.exe', args: ['resume', 's1'] });
    expect(
      getAdapter('codex').interactive({ bin: 'C:\\codex.exe', cwd: 'C:\\wt', sessionId: null }),
    ).toEqual({ cmd: 'C:\\codex.exe', args: [] });
  });

  test('qodercli', () => {
    expect(
      getAdapter('qodercli').interactive({ bin: 'C:\\q.exe', cwd: 'C:\\wt', sessionId: 's1' }),
    ).toEqual({ cmd: 'C:\\q.exe', args: ['-r', 's1'] });
    expect(
      getAdapter('qodercli').interactive({ bin: 'C:\\q.exe', cwd: 'C:\\wt', sessionId: null }),
    ).toEqual({ cmd: 'C:\\q.exe', args: [] });
  });

  test('agy', () => {
    expect(
      getAdapter('agy').interactive({ bin: 'C:\\a.exe', cwd: 'C:\\wt', sessionId: 's1' }),
    ).toEqual({ cmd: 'C:\\a.exe', args: ['--conversation', 's1'] });
    expect(
      getAdapter('agy').interactive({ bin: 'C:\\a.exe', cwd: 'C:\\wt', sessionId: null }),
    ).toEqual({ cmd: 'C:\\a.exe', args: [] });
  });

  test('opencode', () => {
    expect(
      getAdapter('opencode').interactive({ bin: 'C:\\o.exe', cwd: 'C:\\wt', sessionId: 's1' }),
    ).toEqual({ cmd: 'C:\\o.exe', args: ['--session', 's1'] });
    expect(
      getAdapter('opencode').interactive({ bin: 'C:\\o.exe', cwd: 'C:\\wt', sessionId: null }),
    ).toEqual({ cmd: 'C:\\o.exe', args: [] });
  });
});

describe('headless session resumption', () => {
  test('codex resumes session in headless mode', () => {
    const spec = getAdapter('codex').headless({ ...headlessInput, sessionId: 'sess-123' });
    expect(spec.args).toEqual([
      'exec',
      '--json',
      '-s',
      'workspace-write',
      '-C',
      headlessInput.cwd,
      ...NET,
      ...CACHE,
      'resume',
      'sess-123',
      '-',
    ]);
  });

  test('agy resumes conversation in headless mode', () => {
    const spec = getAdapter('agy').headless({ ...headlessInput, sessionId: 'sess-123' });
    expect(spec.args).toEqual([
      '--output-format',
      'stream-json',
      '--mode',
      'accept-edits',
      '--conversation',
      'sess-123',
      '-p',
      headlessInput.brief,
    ]);
  });

  test('qodercli resumes session in headless mode', () => {
    const spec = getAdapter('qodercli').headless({ ...headlessInput, sessionId: 'sess-123' });
    expect(spec.args).toEqual([
      '-p',
      '-o',
      'stream-json',
      '--permission-mode',
      'auto',
      '-r',
      'sess-123',
      '-w',
      headlessInput.cwd,
      ...QODER_NO_MCP_ARGS,
      '--',
      headlessInput.brief,
    ]);
  });

  test('opencode resumes session in headless mode', () => {
    const spec = getAdapter('opencode').headless({ ...headlessInput, sessionId: 'sess-123' });
    expect(spec.args).toEqual([
      'run',
      '--standalone',
      '--format',
      'json',
      '--auto',
      '--session',
      'sess-123',
      '--',
      headlessInput.brief,
    ]);
  });
});
