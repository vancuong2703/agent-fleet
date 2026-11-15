import test from 'node:test';
import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { ChatController, safeText, makeOverlay, resolveLaunch, parseArgs } from '../src/core.mjs';
import { TerminalUI, renderScreen, cellWidth } from '../src/terminal.mjs';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

test('dsh command opens the same frontend and supports help without a model request', () => {
  const alias = fileURLToPath(new URL('../bin/dsh.mjs', import.meta.url));
  const result = spawnSync(process.execPath, [alias, '--help'], { encoding: 'utf8', windowsHide: true });
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /Usage: dsh/);
  assert.match(result.stdout, /DSH Chat/);
});

function fixture() {
  const bus = new EventEmitter();
  const calls = [];
  const session = { id: 'session-test', header: { id: 'session-test' }, seq: 0, eventAt() {} };
  const agent = { id: session.id, session, status: 'idle', model: { current: () => ({ provider: 'test', model: 'model' }), select: s => calls.push(['model', s]) }, followup: m => calls.push(['prompt', m]), cancel: () => calls.push(['cancel']), whenIdle: async () => {} };
  const handle = { agent, dispose: async () => calls.push(['dispose']) };
  const services = {
    agents: { get: () => undefined, list: () => [agent], create: async () => handle, resume: async () => handle },
    sessions: { flush: async () => calls.push(['flush']) },
    agentDefaultModel: { currentSelection: () => ({ provider: 'test', model: 'model' }) },
    commands: { list: () => [{ name: 'plan', description: 'Plan' }], execute: async (_a, line) => { calls.push(['command', line]); return line.startsWith('/plan') ? { result: { kind: 'success', text: 'Plan enabled' } } : undefined; } },
    sessionQuery: { readSession: async id => ({ session: { id, cwd: process.cwd() }, events: [] }), listSessions: async () => [{ header: { id: session.id, cwd: process.cwd() } }] },
    llm: { listProviders: () => [{ id: 'test' }], listModels: async () => [{ id: 'model', name: 'Model' }], resolveModelInfo: async () => ({ id: 'model' }) },
    tools: { definitions: () => [{ name: 'read' }, { name: 'subagent' }] },
  };
  const ctx = { get: k => services[k], on: (name, fn) => { bus.on(name, fn); return () => bus.off(name, fn); } };
  return { ctx, calls, agent, services, bus };
}

for (const method of ['waitForChildren', 'waitForTreeWork']) {
  test(`waits for descendant work with native ${method} API`, async () => {
    const f = fixture();
    let calls = 0;
    f.services.subagents = { [method]: async agent => { assert.equal(agent, f.agent); return ++calls === 1; } };
    const controller = new ChatController(f.ctx);
    await controller.start();
    await controller.waitForIdle(f.agent);
    assert.equal(calls, 2);
    await controller.close();
  });
}

test('unknown slash commands never consume a model request; native commands use the registry', async () => {
  const f = fixture(), c = new ChatController(f.ctx);
  await c.start();
  await c.submit('/not-a-command');
  assert.equal(f.calls.some(([kind]) => kind === 'prompt'), false);
  assert.match(c.state.messages.at(-1).text, /Unknown command/);
  await c.submit('/plan');
  assert.ok(f.calls.some(([kind, line]) => kind === 'command' && line === '/plan'));
  await c.submit('hello');
  const message = f.calls.find(([kind]) => kind === 'prompt')[1];
  assert.equal(message.role, 'user');
  assert.ok(Object.isFrozen(message.content));
  await c.close();
  assert.ok(f.calls.some(([kind]) => kind === 'flush'));
});

test('session restoration rejects a Desktop preset it cannot faithfully compose', async () => {
  const f = fixture(), c = new ChatController(f.ctx);
  await c.start();
  f.services.sessionQuery.readSession = async () => ({ session: { agentPreset: 'standard' }, events: [] });
  await assert.rejects(c.resume('desktop-session'), /preset/);
  assert.equal(c.agent, f.agent);
  await c.close();
});

test('approvals require an explicit choice, preserve drafts, and abort removes stale prompts', async () => {
  const f = fixture(), c = new ChatController(f.ctx);
  await c.start();
  const signal = new AbortController();
  const answer = c.approval({ agent: f.agent, tool: 'shell', reason: 'run command', signal: signal.signal }, () => {});
  assert.equal(c.state.interaction.kind, 'approval');
  c.answer('');
  assert.equal(await answer, 'rejected');
  const pending = c.approval({ agent: f.agent, tool: 'shell', signal: signal.signal }, () => {});
  signal.abort();
  assert.equal(await pending, 'cancelled');
  assert.equal(c.state.interaction, undefined);
  await c.close();
});

test('question choices retain the native labels and plan detail', async () => {
  const f = fixture(), c = new ChatController(f.ctx);
  await c.start();
  const pending = c.questions({ agent: f.agent, questions: [{ id: 'q', question: 'Plan?', detail: '# Full plan', options: [{ label: 'Accept' }, { label: 'Revise' }] }] }, () => {});
  assert.match(c.state.interaction.text, /Full plan/);
  c.answer('1');
  assert.deepEqual(await pending, { answers: [{ id: 'q', selected: ['Accept'] }] });
  await c.close();
});

test('model selection resolves the exact route before changing the Session', async () => {
  const f = fixture(), c = new ChatController(f.ctx);
  await c.start();
  f.services.llm.resolveModelInfo = async () => { throw new Error('Invalid model'); };
  await c.submit('/model test/invalid');
  assert.equal(f.calls.some(([kind]) => kind === 'model'), false);
  assert.match(c.state.messages.at(-1).text, /Invalid model/);
  await c.close();
});

test('terminal strips OSC, CSI, C0 and bidi controls from untrusted model/tool text', () => {
  assert.equal(safeText('\x1b]52;c;SECRET\x07safe\x1b[2J\r\u202Etext'), 'safetext');
});

test('overlay disables one-shot runner, retains profile tools and does not embed credentials', () => {
  const overlay = makeOverlay('C:/a b/plugin.mjs');
  assert.match(overlay, /headless-runner/);
  assert.match(overlay, /disabled: true/);
  assert.match(overlay, /tool-ask-user/);
  assert.doesNotMatch(overlay, /apiKey|\bsk-[a-zA-Z0-9]{10}|eyJ[a-zA-Z0-9]{10}/);
});

test('launcher uses argv, preserves Unicode paths, and rejects incompatible launch flags', () => {
  const exists = p => /DeepSeek Harness\.exe$|cli\.js$/.test(p);
  const launch = resolveLaunch({ install: 'C:/Ví dụ/DeepSeek Harness', exists });
  assert.ok(launch.args.at(-1).endsWith('cli.js'));
  assert.ok(launch.bin.includes('Ví dụ'));
  assert.throws(() => parseArgs(['--profile', 'desktop']), /desktop/);
  assert.throws(() => parseArgs(['--unknown']), /Unknown/);
});

test('TUI fits narrow and wide terminals in both themes', () => {
  for (const theme of ['dark', 'light']) for (const cols of [40, 80, 140]) {
    const view = renderScreen({ messages: [{ role: 'assistant', text: '# Hello\n你好 • tiếng Việt\n```js\nconst test = 1;\n```' }], cwd: 'C:/workspace/a very long directory', model: 'provider/model', status: 'idle', sessionId: 'session-test', theme, showThinking: true }, { cols, rows: 24, draft: 'write a test', cursor: 12 });
    assert.equal(view.lines.length, 24);
    assert.ok(view.lines.every(line => cellWidth(line) <= cols), `${theme} ${cols}`);
    assert.ok(view.cursor.col <= cols);
  }
});

test('multiline bracketed paste cannot silently submit commands', () => {
  const input = new EventEmitter();
  input.isTTY = true; input.setRawMode = () => {}; input.resume = () => {}; input.pause = () => {};
  const output = new EventEmitter(); output.columns = 80; output.rows = 24; output.write = () => {};
  const ui = new TerminalUI({ input, output });
  let submits = 0; ui.on('submit', () => submits++);
  ui.start();
  input.emit('data', Buffer.from('\x1b[200~first\n/permission danger-full-access\x1b[201~'));
  assert.equal(submits, 0);
  assert.ok(ui.draft.includes('\n'));
  ui.close();
});

test('split escape sequences and Ctrl+J preserve multiline input without submitting', () => {
  const ui = new TerminalUI();
  ui.active = true; ui.schedule = () => {};
  let submits = 0; ui.on('submit', () => submits++);
  ui.feed('\x1b'); ui.feed('[200~a\nb\x1b[201~');
  assert.equal(ui.draft, 'a\nb');
  ui.key('\x0a');
  assert.equal(ui.draft, 'a\nb\n');
  assert.equal(submits, 0);
  clearTimeout(ui.escapeTimer);
});

test('retry frames replace transient text and committed history is shown only once', async () => {
  const f = fixture(), c = new ChatController(f.ctx);
  await c.start();
  f.bus.emit('agent/assistant-stream', { agent: f.agent, frame: { type: 'chunk', chunk: { type: 'text-delta', text: 'failed attempt' } } });
  assert.equal(c.state.liveText, 'failed attempt');
  f.bus.emit('agent/assistant-stream', { agent: f.agent, frame: { type: 'start' } });
  assert.equal(c.state.liveText, '');
  f.bus.emit('session/event', f.agent.session, { type: 'assistant/message', data: { message: { content: [{ type: 'text', text: 'committed' }] } } });
  assert.equal(c.state.messages.filter(m => m.text === 'committed').length, 1);
  await c.close();
});

test('attachments are admitted through DSH and retained if prompt admission fails', async () => {
  const f = fixture(), c = new ChatController(f.ctx);
  await c.start();
  c.attachments = [{ label: 'image.png', input: { type: 'image', mediaType: 'image/png', data: 'placeholder' } }];
  f.services.attachments = { admitPromptContent: async () => { throw new Error('Attachment rejected'); } };
  await c.submit('describe');
  assert.equal(c.attachments.length, 1);
  assert.equal(f.calls.some(([kind]) => kind === 'prompt'), false);
  f.services.attachments.admitPromptContent = async parts => parts.map(p => p.type === 'image' ? { type: 'image', attachment: { id: 'stored-image' } } : p);
  await c.submit('describe');
  const sent = f.calls.find(([kind]) => kind === 'prompt')[1];
  assert.equal(sent.content[0].attachment.id, 'stored-image');
  assert.equal(c.attachments.length, 0);
  await c.close();
});

test('CLI parses and validates --approval-policy flag', () => {
  assert.equal(parseArgs(['--approval-policy', 'never']).approvalPolicy, 'never');
  assert.equal(parseArgs(['--approval-policy', 'ask']).approvalPolicy, 'ask');
  assert.throws(() => parseArgs(['--approval-policy', 'invalid']), /Unknown approval policy/);
});

test('makeOverlay configures permission and approval-policy while retaining 1-arg compatibility', () => {
  const defaultOverlay = makeOverlay('C:/test/plugin.mjs');
  assert.match(defaultOverlay, /mode: !!js process\.env\.DSH_PERMISSION_MODE \?\? 'workspace-write'/);
  assert.doesNotMatch(defaultOverlay, /- id: permission\b/);
  assert.doesNotMatch(defaultOverlay, /- id: approval\b/);

  const dangerOverlay = makeOverlay('C:/test/plugin.mjs', { permission: 'danger-full-access' });
  assert.match(dangerOverlay, /mode: 'danger-full-access'/);
  assert.match(dangerOverlay, /- id: permission\n  config:\n    defaultPreset: 'danger-full-access'/);
  assert.match(dangerOverlay, /- id: approval\n  config:\n    policy: 'never'/);
  assert.doesNotMatch(dangerOverlay, /- id: permission[\s\S]*?inject: \[\]/);
  assert.doesNotMatch(dangerOverlay, /- id: approval[\s\S]*?inject: \[\]/);

  const customOverlay = makeOverlay('C:/test/plugin.mjs', { permission: 'workspace-write', approvalPolicy: 'never' });
  assert.match(customOverlay, /mode: 'workspace-write'/);
  assert.match(customOverlay, /- id: permission\n  config:\n    defaultPreset: 'workspace-write'/);
  assert.match(customOverlay, /- id: approval\n  config:\n    policy: 'never'/);

  assert.throws(() => makeOverlay('C:/test/plugin.mjs', { permission: 'invalid' }), /Unknown permission preset/);
  assert.throws(() => makeOverlay('C:/test/plugin.mjs', { approvalPolicy: 'invalid' }), /Unknown approval policy/);
});

test('noninteractive approval rejects and suppresses interaction_required when approvalPolicy is never', async () => {
  const f = fixture();
  const events = [];
  const cNever = new ChatController(f.ctx, { noninteractive: true, approvalPolicy: 'never' });
  await cNever.start();
  cNever.on('event', ev => events.push(ev));
  const resNever = await cNever.approval({ agent: f.agent, tool: 'bash' }, () => {});
  assert.equal(resNever, 'rejected');
  assert.equal(events.filter(e => e.type === 'interaction_required').length, 0);
  await cNever.close();

  const cAsk = new ChatController(f.ctx, { noninteractive: true, approvalPolicy: 'ask' });
  await cAsk.start();
  cAsk.on('event', ev => events.push(ev));
  const resAsk = await cAsk.approval({ agent: f.agent, tool: 'bash' }, () => {});
  assert.equal(resAsk, 'rejected');
  assert.equal(events.filter(e => e.type === 'interaction_required').length, 1);
  assert.deepEqual(events.find(e => e.type === 'interaction_required'), { type: 'interaction_required', kind: 'approval', tool: 'bash' });
  await cAsk.close();
});

test('start() preserves approvalPolicy never after permission preset and skips redundant permission command', async () => {
  const f = fixture();
  let currentPreset = 'workspace-write';
  let overridePolicy = 'ask';
  const policyCalls = [];
  f.services.commands.execute = async (_a, line) => {
    f.calls.push(['command', line]);
    return { result: { kind: 'success', text: 'ok' } };
  };
  f.services.permissionPresets = {
    current: session => currentPreset,
  };
  f.services.approval = {
    overrideOf: session => overridePolicy,
    setPolicy: (agent, policy) => {
      overridePolicy = policy;
      policyCalls.push([agent, policy]);
    },
  };

  // If already currentPreset === 'workspace-write', do not run /permission command
  const c1 = new ChatController(f.ctx, { permission: 'workspace-write', approvalPolicy: 'never' });
  await c1.start();
  assert.equal(f.calls.some(([kind, line]) => kind === 'command' && line?.startsWith('/permission')), false);
  assert.deepEqual(policyCalls, [[f.agent, 'never']]);
  await c1.close();

  // If currentPreset !== 'workspace-write', run /permission workspace-write then setPolicy('never')
  f.calls.length = 0;
  policyCalls.length = 0;
  currentPreset = 'read-only';
  overridePolicy = 'ask';
  const c2 = new ChatController(f.ctx, { permission: 'workspace-write', approvalPolicy: 'never' });
  await c2.start();
  assert.ok(f.calls.some(([kind, line]) => kind === 'command' && line === '/permission workspace-write'));
  assert.deepEqual(policyCalls, [[f.agent, 'never']]);
  await c2.close();
});
