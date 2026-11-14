import test from 'node:test';
import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { Readable } from 'node:stream';
import { parseArgs, resolvePrompt } from '../src/cli-options.mjs';
import { Preferences } from '../src/preferences.mjs';
import { ChatController } from '../src/core.mjs';
import { TerminalUI, renderScreen, cellWidth, filteredMenu } from '../src/terminal.mjs';

function context() {
  const bus = new EventEmitter(), calls = [];
  let model = { provider: 'alpha', model: 'one' };
  const agent = { id: 'session-test', status: 'idle', session: { header: { cwd: process.cwd() } }, model: { current: () => model, select: next => { model = next; calls.push(['model', next]); } }, followup: m => calls.push(['queue', m]), steer: m => calls.push(['steer', m]), cancel() {}, whenIdle: async () => {} };
  const services = {
    agents: { create: async () => ({ agent, dispose: async () => {} }), list: () => [agent] },
    sessions: { flush: async () => {} }, agentDefaultModel: { currentSelection: () => model },
    commands: { list: () => [{ name: 'plan', description: 'Plan first' }] },
    llm: { listProviders: () => [{ id: 'alpha', name: 'Alpha Cloud' }, { id: 'broken', name: 'Offline' }], listModels: async p => { if (p === 'broken') throw new Error('Catalog offline'); return [{ id: 'one', name: 'Fast Model' }, { id: 'two', name: 'Code Model' }]; }, resolveModelInfo: async () => ({ reasoning: { efforts: [{ id: 'high', name: 'High' }] } }) },
  };
  return { ctx: { get: k => services[k], on: (n, fn) => { bus.on(n, fn); return () => bus.off(n, fn); } }, agent, services, calls };
}
const makeUI = () => { const ui = new TerminalUI(); ui.schedule = () => {}; return ui; };

test('CLI accepts direct prompt, run, model, prompt file, attachments and stdin without losing Unicode', async () => {
  const options = parseArgs(['run', '-m', 'alpha/two', '-f', 'a b.png', '--prompt-file', 'brief.md', '--json', 'Sửa lỗi']);
  assert.equal(options.operation, 'run'); assert.equal(options.model, 'alpha/two'); assert.equal(options.format, 'json');
  assert.deepEqual(options.files, ['a b.png']);
  const prompt = await resolvePrompt(options, { read: async () => 'Kế hoạch\nGiữ nguyên tiếng Việt', stdin: { isTTY: true } });
  assert.match(prompt, /Kế hoạch\nGiữ nguyên tiếng Việt/); assert.match(prompt, /Sửa lỗi/);
  assert.equal(await resolvePrompt(parseArgs(['run', '-']), { stdinText: 'piped input' }), 'piped input');
  assert.equal(await resolvePrompt(parseArgs(['run']), { stdin: Readable.from(['Dữ liệu ống']) }), 'Dữ liệu ống');
  assert.equal(parseArgs(['--', '-literal prompt']).prompt, '-literal prompt');
  assert.throws(() => parseArgs(['--format', 'xml']), /format/i);
  assert.throws(() => parseArgs(['--continue', '--resume', 'id']), /continue/i);
});

test('preferences persist model/favorites, scope by profile and discard unknown or secret fields', async () => {
  const dir = await mkdtemp(path.join(tmpdir(), 'dsh-chat-prefs-'));
  try {
    const prefs = new Preferences({ home: dir, profile: 'headless' });
    await prefs.save({ model: 'alpha/two', favorites: ['alpha/two'], theme: 'light', apiKey: 'not-a-real-secret' });
    const saved = await new Preferences({ home: dir, profile: 'headless' }).load();
    assert.equal(saved.model, 'alpha/two'); assert.deepEqual(saved.favorites, ['alpha/two']);
    assert.equal((await new Preferences({ home: dir, profile: 'other' }).load()).model, undefined);
    assert.doesNotMatch(await readFile(prefs.file, 'utf8'), /apiKey|not-a-real-secret/);
  } finally { await rm(dir, { recursive: true, force: true }); }
});

test('model picker keeps working routes when another provider fails and selecting persists the route', async () => {
  const f = context(), saved = [], c = new ChatController(f.ctx, { preferences: { load: async () => ({}), save: async p => saved.push(p) } });
  await c.start(); await c.openModels();
  assert.equal(c.state.dialog.kind, 'model');
  assert.ok(c.state.dialog.items.some(m => m.id === 'alpha/two' && m.label === 'Code Model'));
  assert.match(c.state.dialog.warning, /Catalog offline/);
  await c.selectDialog('model', 'alpha/two');
  assert.deepEqual(f.calls.at(-1), ['model', { provider: 'alpha', model: 'two' }]);
  assert.equal(saved.at(-1).model, 'alpha/two');
  assert.equal(c.state.dialog, undefined); await c.close();
});

test('searchable picker uses keyboard selection and preserves the prompt draft', () => {
  const ui = makeUI(); ui.draft = 'my draft'; ui.cursor = 8;
  ui.setState({ messages: [], dialog: { id: 'models-1', kind: 'model', title: 'Select model', items: [{ id: 'a', label: 'Fast' }, { id: 'b', label: 'Code Model' }] } });
  let selected;
  ui.on('select', choice => { selected = choice; });
  ui.key('C'); ui.key('o'); ui.key('\r');
  assert.deepEqual(selected, { kind: 'model', id: 'b' }); assert.equal(ui.draft, 'my draft');
});

test('command palette and model shortcut open menus without creating a prompt', () => {
  const ui = makeUI(), opens = []; let submitted = false;
  ui.on('action', action => opens.push(action)); ui.on('submit', () => { submitted = true; });
  ui.key('\x10'); ui.key('\x18'); ui.key('m');
  assert.deepEqual(opens, ['commands', 'models']); assert.equal(submitted, false);
});

test('typing into a loading file picker preserves the query; email addresses stay literal', () => {
  const ui = makeUI(); ui.key('@'); ui.key('a'); ui.key('u');
  ui.setState({ messages: [], dialog: { id: 'files-1', kind: 'file', title: 'Attach a file', items: [{ id: 'file:auth.ts', label: 'auth.ts' }] } });
  assert.equal(ui.menu.query, 'au'); assert.equal(ui.draft, '');
  const literal = makeUI(); for (const char of 'a@example.com') literal.key(char);
  assert.equal(literal.draft, 'a@example.com'); assert.equal(literal.dialog, undefined);
});

test('coalesced Escape and Ctrl+U close the picker and clear the original draft', () => {
  const ui = makeUI(); ui.active = true; ui.draft = 'unsent draft'; ui.cursor = ui.draft.length;
  ui.setState({ messages: [], dialog: { id: 'model-ready', kind: 'model', title: 'Select model', items: [{ id: 'a', label: 'A' }] } });
  ui.feed('\x1b\x15');
  assert.equal(ui.dialog, undefined); assert.equal(ui.draft, '');
});

test('reasoning choices persist per model and cannot leak into an incompatible model', async () => {
  const f = context(), saved = [], c = new ChatController(f.ctx, { preferences: { load: async () => ({}), save: async p => saved.push(p) } });
  await c.start(); await c.command('/effort high');
  assert.equal(saved.at(-1).efforts['alpha/one'], 'high');
  await c.selectModel('alpha/two'); assert.equal(f.calls.at(-1)[1].reasoningEffort, undefined);
  await c.selectModel('alpha/one'); assert.equal(f.calls.at(-1)[1].reasoningEffort, 'high'); await c.close();
});

test('model catalog resolves reasoning metadata missing from summary rows without selecting a model', async () => {
  const f = context(), c = new ChatController(f.ctx), resolved = [];
  f.services.llm.listProviders = () => [{ id: 'alpha' }];
  f.services.llm.resolveModelInfo = async (provider, model, signal) => {
    resolved.push([provider, model]);
    assert.ok(signal instanceof AbortSignal);
    return { reasoning: { efforts: [{ id: 'off', name: 'Off' }, { id: 'high', name: 'High' }], defaultEffort: 'high' }, apiKey: 'sk-private-fixture' };
  };
  const catalog = await c.catalog();
  assert.deepEqual(catalog.items.map(row => [row.id, row.reasoningLevels, row.reasoningDefault]), [
    ['alpha/one', ['off', 'high'], 'high'], ['alpha/two', ['off', 'high'], 'high'],
  ]);
  assert.equal(catalog.warning, '');
  assert.equal(resolved.length, 2);
  assert.equal(JSON.stringify(catalog).includes('sk-'), false);
  assert.equal(f.calls.some(([kind]) => kind === 'model' || kind === 'queue'), false);
});

test('reasoning metadata failure retains model rows and marks the catalog partial', async () => {
  const f = context(), c = new ChatController(f.ctx);
  f.services.llm.listProviders = () => [{ id: 'alpha' }];
  f.services.llm.resolveModelInfo = async () => { throw new Error('Metadata unavailable'); };
  const catalog = await c.catalog();
  assert.deepEqual(catalog.items.map(row => [row.id, row.reasoningLevels]), [['alpha/one', []], ['alpha/two', []]]);
  assert.match(catalog.warning, /Metadata unavailable/);
});

test('complete catalog reasoning metadata does not need another resolver call', async () => {
  const f = context(), c = new ChatController(f.ctx);
  f.services.llm.listProviders = () => [{ id: 'alpha' }];
  f.services.llm.listModels = async () => [{ id: 'one', reasoning: { efforts: [{ id: 'off', name: 'Off' }], defaultEffort: 'off' } }];
  f.services.llm.resolveModelInfo = async () => { throw new Error('Must not resolve a complete row'); };
  const catalog = await c.catalog();
  assert.equal(catalog.warning, '');
  assert.equal(catalog.items[0].reasoningDefault, 'off');
});

test('exact command search wins over longer command prefixes', () => {
  const result = filteredMenu({ items: [{ id: '/models', label: 'Select model' }, { id: '/mode', label: 'Build / Plan' }] }, { query: 'mode' });
  assert.equal(result[0].id, '/mode');
});

test('native runtime context is hidden while real user messages remain visible', async () => {
  const f = context(), c = new ChatController(f.ctx); await c.start();
  c.onEvent({ type: 'user/message', data: { role: 'user', source: { kind: 'runtime-context' }, content: [{ type: 'text', text: 'internal context' }] } });
  c.onEvent({ type: 'user/message', data: { role: 'user', source: { kind: 'user' }, content: [{ type: 'text', text: 'actual question' }] } });
  assert.equal(c.state.messages.filter(m => m.role === 'user').length, 1);
  assert.equal(c.state.messages.at(-1).text, 'actual question'); await c.close();
});

test('busy Enter steers; an explicit queued prompt retains followup delivery', async () => {
  const f = context(), c = new ChatController(f.ctx); await c.start();
  f.agent.status = 'running'; f.agent.whenIdle = () => new Promise(() => {});
  await c.sendPrompt('adjust this', { delivery: 'steer' });
  await c.sendPrompt('next task', { delivery: 'queue' });
  assert.deepEqual(f.calls.map(c => c[0]), ['steer', 'queue']);
  f.agent.status = 'idle'; f.agent.whenIdle = async () => {}; await c.close();
});

test('home includes a pixel brand and model shortcut; dialogs fit every supported terminal size', () => {
  for (const theme of ['dark', 'light']) for (const cols of [40, 80, 140]) {
    const state = { messages: [], theme, status: 'idle', modelName: 'Code Model', providerName: 'Alpha', cwd: 'C:/Project', mode: 'build' };
    const home = renderScreen(state, { cols, rows: 32 });
    assert.match(home.lines.join(''), /[█▀▄]/); assert.match(home.lines.join(''), /[Mm]odel/);
    const picker = renderScreen({ ...state, dialog: { kind: 'model', title: 'Select model', items: [{ id: 'test', label: 'Code Model', group: 'Alpha' }] } }, { cols, rows: 32, menu: { query: '', selected: 0 } });
    assert.match(picker.lines.join(''), /Select model/);
    assert.equal(picker.lines.length, 32); assert.ok(picker.lines.every(l => cellWidth(l) <= cols));
  }
});

test('Fleet session replay never re-emits old answers or bills old steps', async () => {
  const f = context(), c = new ChatController(f.ctx); await c.start();
  const events = []; c.on('event', e => events.push(e));
  const event = { type: 'assistant/message', data: { message: { id: 'old-message', content: [{ type: 'text', text: 'old answer' }] }, usage: { inputTokens: 64, outputTokens: 12 } } };
  c.onEvent(event, true); assert.equal(events.length, 0);
  c.onEvent({ ...event, data: { ...event.data, message: { ...event.data.message, id: 'new-message' } } });
  assert.equal(events.filter(e => e.type === 'step_end').length, 1);
  assert.equal(events.find(e => e.type === 'step_end').stepId, 'new-message');
  await c.close();
});
