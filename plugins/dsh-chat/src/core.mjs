import { EventEmitter } from 'node:events';
import { randomUUID } from 'node:crypto';
import path from 'node:path';
import { existsSync } from 'node:fs';
import { readFile, stat, readdir } from 'node:fs/promises';

/** Remove terminal commands, control characters and text-direction overrides. */
export function safeText(value) {
  return String(value ?? '')
    .replace(/\x1b\][\s\S]*?(?:\x07|\x1b\\|$)/g, '')
    .replace(/\x1b[P_^][\s\S]*?(?:\x1b\\|$)/g, '')
    .replace(/\x1b\[[0-?]*[ -/]*[@-~]/g, '')
    .replace(/[\x00-\x08\x0b-\x1f\x7f-\x9f\u202a-\u202e\u2066-\u2069]/g, '');
}

export { parseArgs } from './cli-options.mjs';

export function resolveLaunch({ install, exists = existsSync, env = process.env } = {}) {
  const roots = [install, env.DSH_CHAT_INSTALL,
    env.USERPROFILE && path.join(env.USERPROFILE, 'AppData', 'Local', 'Programs', 'DeepSeek Harness'),
    env.LOCALAPPDATA && path.join(env.LOCALAPPDATA, 'Programs', 'DeepSeek Harness')].filter(Boolean);
  for (const root of roots) {
    const bin = path.join(root, 'DeepSeek Harness.exe');
    const modules = path.join(root, 'resources', 'app.asar', 'dsh', 'node_modules');
    const entry = path.join(modules, '@deepseek-ai', 'dsh-desktop-host', 'lib', 'cli.js');
    // Ordinary Node cannot traverse ASAR; the carrier itself validates entry resolution.
    if (exists(bin)) return { bin, modules, args: ['--expose-internals', entry] };
  }
  throw new Error('DeepSeek Harness Desktop not found. Pass --install "C:\\path\\to\\DeepSeek Harness".');
}

/** Later patch layers retain provider/tool settings and replace only the frontend. */
export function makeOverlay(pluginPath, options = {}) {
  if (options.permission && !['read-only', 'workspace-write', 'danger-full-access'].includes(options.permission)) {
    throw new Error('Unknown permission preset');
  }
  if (options.approvalPolicy && !['ask', 'never'].includes(options.approvalPolicy)) {
    throw new Error('Unknown approval policy');
  }
  const effectiveApproval = options.approvalPolicy ?? (options.permission === 'danger-full-access' ? 'never' : undefined);
  const sandboxMode = options.permission ? `'${options.permission}'` : "!!js process.env.DSH_PERMISSION_MODE ?? 'workspace-write'";
  const permissionBlock = options.permission ? `- id: permission\n  config:\n    defaultPreset: '${options.permission}'\n` : '';
  const approvalBlock = effectiveApproval ? `- id: approval\n  config:\n    policy: '${effectiveApproval}'\n` : '';
  return `# Generated DSH Chat frontend overlay. Contains no credentials.\n
- id: headless-startup
  disabled: true
- id: headless-runner
  disabled: true
- id: sandbox-policy
  inject: []
  config:
    mode: ${sandboxMode}
    workspaceRoot: !!js process.cwd()
${permissionBlock}${approvalBlock}- id: sdk-app-startup
  disabled: true
- id: sdk-jsonrpc-server
  disabled: true
- id: hmr
  disabled: true
- id: credentials
  disabled: false
- id: authorization
  disabled: false
- id: deepseek-account
  disabled: false
- insert:
    - id: fleet-terminal-ask-user
      name: '@deepseek-ai/dsh-tool-ask-user'
    - id: fleet-terminal-time-context
      name: '@deepseek-ai/dsh-time-context'
    - id: fleet-terminal-chat
      name: ${JSON.stringify(pluginPath.replaceAll('\\', '/'))}
`;
}

function freezeDeep(value) {
  if (value && typeof value === 'object') { Object.values(value).forEach(freezeDeep); Object.freeze(value); }
  return value;
}
const userMessage = text => freezeDeep({ id: randomUUID(), role: 'user', source: { kind: 'user' }, content: [{ type: 'text', text }] });
const textBlocks = blocks => (blocks ?? []).filter(b => b.type === 'text').map(b => b.text).join('');
const LOCAL_HELP = [
  'F2 or Ctrl+X M           Search and select a model',
  'Ctrl+P                   Command palette',
  'Ctrl+O                   Search sessions',
  '@                        Browse files to attach',
  'Shift+Tab                Switch Build / Plan',
  'Ctrl+X E                 Reasoning effort picker',
  'Ctrl+X Q                 Queue the current draft while working',
  'Enter                    Send, or steer active work',
  'Ctrl+J                   New line',
  'F4                       Expand/collapse tool output',
  '',
  '/help                     All terminal + native plugin commands',
  '/new                      New conversation in this workspace',
  '/sessions                 List recent persisted sessions',
  '/resume <id or number>    Resume a compatible session',
  '/models                  Searchable model picker (also: /model)',
  '/model provider/model    Select a route directly',
  '/commands                Command palette',
  '/files                   Browse attachments',
  '/mode                    Switch Build / Plan',
  '/effort [auto|value]      View or change reasoning effort',
  '/tools                    Show active tool names',
  '/plugins                  Show the loaded profile plugins',
  '/agents                   Show live agents and their status',
  '/attach <file>            Attach an image or file to your next prompt',
  '/attachments clear        Remove pending attachments',
  '/thinking                 Show/hide streamed reasoning',
  '/theme [dark|light]       Change the terminal palette',
  '/desktop                  Open DSH Desktop for settings/previews',
  '/clear                    Clear terminal view (history is retained)',
  '/stop                     Cancel active work',
  '/quit                     Flush session and exit',
].join('\n');

/** A thin frontend over public Agent, Commands and Session services, no model loop. */
export class ChatController extends EventEmitter {
  constructor(ctx, options = {}) {
    super(); this.ctx = ctx; this.options = options; this.stops = []; this.handles = new Set();
    this.state = { messages: [], status: 'starting', cwd: process.cwd(), theme: options.theme ?? 'dark', showThinking: true, model: '', sessionId: '', liveText: '', liveReasoning: '' };
    this.closed = false; this.transitioning = false; this.sessionList = []; this.attachments = [];
    this.preferences = {}; this.dialogSerial = 0; this.stepSerial = 0; this.cachedModels = []; this.lastResult = {};
    this.state.mode = options.mode ?? 'build'; this.state.home = true;
    this.state.version = options.version ?? '0.3.0';
  }
  changed() { this.emit('change', this.state); }
  message(role, text) {
    if (role !== 'system' || !String(text).startsWith('Ready.')) this.state.home = false;
    this.state.messages.push({ role, text: safeText(text).slice(0, 120000) });
    if (this.state.messages.length > 500) this.state.messages.splice(0, this.state.messages.length - 500);
    this.changed();
  }
  get service() { return name => this.ctx.get(name); }
  async start() {
    for (const name of ['agents', 'sessions', 'agentDefaultModel', 'llm', 'commands']) {
      if (!this.ctx.get(name)) throw new Error(`DSH Chat requires the ${name} service. Use a dsh-base profile.`);
    }
    try { this.preferences = this.options.fleet ? {} : await this.options.preferences?.load() ?? {}; }
    catch (error) { this.state.notice = `Preferences unavailable: ${safeText(error.message)}`; }
    this.state.theme = this.options.theme ?? this.preferences.theme ?? 'dark';
    this.stops.push(this.ctx.on('session/event', (session, event) => {
      if (this.agent?.session === session) this.onEvent(event);
    }));
    this.stops.push(this.ctx.on('agent/assistant-stream', ({ agent, frame }) => {
      if (agent !== this.agent) return;
      if (frame.type === 'start') { this.state.liveText = ''; this.state.liveReasoning = ''; }
      const chunk = frame.chunk;
      if (chunk?.type === 'text-delta') this.state.liveText = (this.state.liveText + safeText(chunk.text)).slice(-120000);
      if (chunk?.type === 'reasoning-delta') this.state.liveReasoning = (this.state.liveReasoning + safeText(chunk.text)).slice(-20000);
      if (chunk?.type === 'usage') this.state.usage = chunk.usage;
      if (chunk?.type === 'text-delta') this.emit('event', { type: 'text_delta', text: safeText(chunk.text) });
      if (chunk?.type === 'reasoning-delta') this.emit('event', { type: 'thinking_delta', text: safeText(chunk.text) });
      if (chunk?.type === 'usage') this.emit('event', { type: 'usage', usage: chunk.usage });
      this.changed();
    }));
    this.stops.push(this.ctx.on('agent/error', ({ agent, error }) => {
      if (agent === this.agent) { this.lastResult.error = error?.message ?? String(error); this.lastResult.errorCode = error?.code; this.message('error', error?.message ?? error); }
    }));
    this.stops.push(this.ctx.on('approval/request', (req, next) => this.approval(req, next)));
    this.stops.push(this.ctx.on('user-questions/request', (req, next) => this.questions(req, next)));
    if (this.options.continue) {
      const sessions = await this.ctx.get('sessionQuery')?.listSessions() ?? [];
      const cwd = path.resolve(process.cwd()).toLowerCase();
      const latest = sessions.find(s => s.header.origin !== 'subagent' && !s.header.agentPreset && s.header.cwd && path.resolve(s.header.cwd).toLowerCase() === cwd);
      if (!latest) throw new Error('No compatible session for this project. Start dsh or choose one with dsh sessions.');
      await this.resume(latest.header.id);
    } else if (this.options.resume) await this.resume(this.options.resume); else await this.newSession();
    if (this.options.model) await this.selectModel(this.options.model, { persist: false, effort: this.options.effort });
    if (this.options.effort && !this.options.model) await this.setEffort(this.options.effort, { persist: false });
    if (this.options.permission) {
      const currentPreset = this.ctx.get?.('permissionPresets')?.current?.(this.agent?.session);
      if (currentPreset !== this.options.permission) await this.command(`/permission ${this.options.permission}`);
    }
    if (this.options.approvalPolicy) {
      const approval = this.ctx.get?.('approval');
      if (approval?.setPolicy && approval.overrideOf?.(this.agent?.session) !== this.options.approvalPolicy) {
        approval.setPolicy(this.agent, this.options.approvalPolicy);
      }
    }
    if (this.options.mode === 'plan') await this.command('/plan');
    this.state.commands = this.commandDescriptors();
    this.changed();
    return this;
  }
  get busy() { return this.transitioning || (this.agent && this.agent.status !== 'idle'); }
  modelLabel() {
    const s = this.agent?.model.current() ?? this.ctx.get('agentDefaultModel').currentSelection();
    this.state.model = `${s.provider}/${s.model}${s.reasoningEffort ? ` · ${s.reasoningEffort}` : ''}`;
    this.state.selection = { ...s };
    const entry = this.cachedModels.find(m => m.id === `${s.provider}/${s.model}`);
    this.state.modelName = entry?.label ?? s.model;
    this.state.providerName = entry?.group ?? this.ctx.get('llm').listProviders().find(p => p.id === s.provider)?.name ?? s.provider;
    this.state.effort = s.reasoningEffort ?? 'auto';
  }
  commandDescriptors() {
    const own = [
      ['models', 'Select model', 'Search by model name or provider', 'Ctrl+X M'],
      ['sessions', 'Switch session', 'Search recent conversations', 'Ctrl+O'],
      ['new', 'New conversation', 'Start a fresh session', 'Ctrl+X N'],
      ['mode', 'Build / Plan', 'Switch working mode', 'Shift+Tab'],
      ['effort', 'Reasoning effort', 'Choose adapter-supported thinking effort'],
      ['files', 'Attach file', 'Browse files and images', '@'],
      ['attachments clear', 'Clear attachments', 'Remove files queued for the next message'],
      ['tools', 'Available tools', 'Inspect tools in this profile'],
      ['agents', 'Live agents', 'Inspect child agents'],
      ['plugins', 'Loaded plugins', 'Inspect this profile'],
      ['thinking', 'Toggle thinking', 'Show or hide reasoning'],
      ['theme', 'Switch theme', 'Dark / Light'],
      ['clear', 'Clear view', 'Keep saved history'],
      ['desktop', 'Open Desktop', 'Settings, accounts and graphical previews'],
      ['help', 'Help', 'Commands and keyboard shortcuts'],
      ['stop', 'Stop current work', 'Cancel this turn and its children', 'Esc'],
      ['quit', 'Quit', 'Save session and exit', 'Ctrl+C'],
    ].map(([name, label, description, shortcut]) => ({ id: `/${name}`, label, description, shortcut, group: 'Workspace' }));
    const ids = new Set(own.map(c => c.id));
    for (const c of this.ctx.get('commands')?.list(this.agent) ?? []) if (!ids.has(`/${c.name}`)) own.push({ id: `/${c.name}`, label: c.name, description: c.description ?? '', group: 'DSH commands' });
    return own;
  }
  async persist(patch) {
    this.preferences = { ...this.preferences, ...patch };
    try { await this.options.preferences?.save(this.preferences); }
    catch (error) { this.state.notice = `Changed for this session; could not save preference: ${safeText(error.message)}`; this.changed(); }
  }
  async catalog() {
    const llm = this.ctx.get('llm'), warnings = [];
    const groups = await Promise.all(llm.listProviders().map(async provider => {
      try {
        const models = await Promise.race([llm.listModels(provider.id), new Promise((_, reject) => { const timer = setTimeout(() => reject(new Error('Model catalog timed out')), 10000); timer.unref?.(); })]);
        return await Promise.all(models.map(async model => {
          let reasoning = model.reasoning;
          // Native listModels() returns display summaries; capabilities belong to the
          // exact route's resolved metadata. This query never selects/calls a model.
          if (!Array.isArray(reasoning?.efforts)) {
            try { reasoning = (await llm.resolveModelInfo(provider.id, model.id, AbortSignal.timeout(10000))).reasoning; }
            catch (error) { warnings.push(`${provider.id}/${model.id}: ${safeText(error.message)}`); }
          }
          return { id: `${provider.id}/${model.id}`, label: model.name ?? model.id, description: model.description ?? model.id,
            group: provider.name ?? provider.id, provider: provider.id, model: model.id,
            reasoningLevels: reasoning?.efforts?.map(e => e.id) ?? [],
            ...(reasoning?.defaultEffort ? { reasoningDefault: reasoning.defaultEffort } : {}),
            favorite: this.preferences.favorites?.includes(`${provider.id}/${model.id}`) === true };
        }));
      } catch (error) { warnings.push(`${provider.name ?? provider.id}: ${safeText(error.message)}`); return []; }
    }));
    this.cachedModels = groups.flat();
    return { items: this.cachedModels, warning: warnings.join('\n') };
  }
  openDialog(kind, title) {
    const dialog = { id: `dialog-${++this.dialogSerial}`, kind, title, items: [], loading: true };
    this.state.dialog = dialog; this.changed(); return dialog;
  }
  async openModels() {
    const dialog = this.openDialog('model', 'Select model');
    dialog.emptyText = 'No models. Ctrl+A: add provider.';
    const catalog = await this.catalog();
    if (this.state.dialog !== dialog) return;
    const route = `${this.state.selection?.provider}/${this.state.selection?.model}`;
    dialog.items = catalog.items.map(item => ({ ...item, current: item.id === route }));
    dialog.warning = catalog.warning; dialog.loading = false;
    this.modelLabel(); this.changed();
  }
  async selectModel(route, { persist = true, effort } = {}) {
    const slash = route.indexOf('/');
    if (slash < 1 || slash === route.length - 1) throw new Error('Use provider/model, or open /models.');
    const chosenEffort = effort ?? this.preferences.efforts?.[route];
    const selection = { provider: route.slice(0, slash), model: route.slice(slash + 1), ...chosenEffort && chosenEffort !== 'auto' ? { reasoningEffort: chosenEffort } : {} };
    const info = await this.ctx.get('llm').resolveModelInfo(selection.provider, selection.model, AbortSignal.timeout(10000));
    if (selection.reasoningEffort && !info.reasoning?.efforts?.some(e => e.id === selection.reasoningEffort)) {
      if (effort) throw new Error('Reasoning effort is not supported by this model.');
      delete selection.reasoningEffort;
    }
    this.agent.model.select(selection); this.modelLabel();
    this.state.modelName = info.name ?? this.state.modelName;
    this.state.notice = `Model: ${this.state.modelName}`;
    if (persist) await this.persist({ model: route, recentModels: [route, ...(this.preferences.recentModels ?? []).filter(m => m !== route)].slice(0, 10) });
    this.changed();
  }
  async openEfforts() {
    const dialog = this.openDialog('effort', 'Reasoning effort');
    const s = this.state.selection, info = await this.ctx.get('llm').resolveModelInfo(s.provider, s.model, AbortSignal.timeout(10000));
    if (this.state.dialog !== dialog) return;
    dialog.items = [{ id: 'auto', label: 'Auto', description: 'Use the model default', current: !s.reasoningEffort }, ...(info.reasoning?.efforts ?? []).map(e => ({ id: e.id, label: e.name, description: e.description ?? '', current: s.reasoningEffort === e.id }))];
    dialog.loading = false; this.changed();
  }
  async setEffort(effort, { persist = true } = {}) {
    const s = this.state.selection ?? this.agent.model.current();
    const route = `${s.provider}/${s.model}`;
    await this.selectModel(route, { persist: false, effort });
    if (persist) await this.persist({ efforts: { ...(this.preferences.efforts ?? {}), [route]: effort } });
  }
  async openSessions() {
    const dialog = this.openDialog('session', 'Switch session');
    const query = this.ctx.get('sessionQuery');
    if (!query) throw new Error('This profile has no session query service.');
    this.sessionList = (await query.listSessions()).filter(s => s.header.origin !== 'subagent').slice(0, 40);
    dialog.items = await Promise.all(this.sessionList.map(async s => {
      let title = s.header.title;
      try { title ??= await query.readTitle?.(s.header.id); } catch { /* Exact session remains selectable. */ }
      return { id: s.header.id, label: title || s.header.id, description: s.header.cwd ?? '(no workspace)', group: s.header.cwd === this.state.cwd ? 'This project' : 'Other projects', current: s.header.id === this.agent?.id };
    }));
    dialog.loading = false; this.changed();
  }
  async openFiles(directory = this.state.cwd) {
    const dialog = this.openDialog('file', 'Attach a file'); dialog.path = path.resolve(directory);
    const entries = await readdir(dialog.path, { withFileTypes: true });
    if (this.state.dialog !== dialog) return;
    const parent = path.dirname(dialog.path);
    dialog.items = [
      ...parent !== dialog.path ? [{ id: `dir:${parent}`, label: '..', description: 'Parent directory', group: 'Folders' }] : [],
      ...entries.filter(e => !['.git', 'node_modules'].includes(e.name) && (e.isDirectory() || e.isFile())).sort((a, b) => Number(b.isDirectory()) - Number(a.isDirectory()) || a.name.localeCompare(b.name)).slice(0, 300).map(e => ({ id: `${e.isDirectory() ? 'dir' : 'file'}:${path.join(dialog.path, e.name)}`, label: e.name + (e.isDirectory() ? '/' : ''), group: e.isDirectory() ? 'Folders' : 'Files', description: e.isDirectory() ? 'Open folder' : 'Attach to next prompt' })),
    ];
    dialog.loading = false; this.changed();
  }
  async selectDialog(kind, id) {
    const dialog = this.state.dialog;
    if (dialog?.busy) return;
    if (dialog) { dialog.busy = true; dialog.error = undefined; this.changed(); }
    try {
      if (kind === 'model') await this.selectModel(id);
      else if (kind === 'effort') await this.setEffort(id);
      else if (kind === 'session') await this.resume(id);
      else if (kind === 'file') {
        if (id.startsWith('dir:')) return this.openFiles(id.slice(4));
        if (!id.startsWith('file:')) throw new Error('Invalid file selection');
        await this.command(`/attach "${id.slice(5)}"`);
      }
      if (this.state.dialog === dialog) this.state.dialog = undefined; this.changed();
    } catch (error) {
      if (this.state.dialog === dialog && dialog) { dialog.loading = false; dialog.busy = false; dialog.error = safeText(error.message); this.changed(); }
      else throw error;
    }
  }
  async action(action) {
    try {
      if (action === 'models') return await this.openModels();
      if (action === 'sessions') return await this.openSessions();
      if (action === 'files') return await this.openFiles();
      if (action === 'effort') return await this.openEfforts();
      if (action === 'commands') { this.state.dialog = { id: `dialog-${++this.dialogSerial}`, kind: 'command', title: 'Command palette', items: this.commandDescriptors() }; this.changed(); return; }
      if (action === 'dismiss') { this.state.dialog = undefined; this.changed(); return; }
      if (action === 'mode') return await this.command('/mode');
      if (action === 'new') return await this.newSession();
    } catch (error) { if (this.state.dialog) { this.state.dialog.loading = false; this.state.dialog.error = safeText(error.message); this.changed(); } else this.message('error', error.message); }
  }
  async favorite(id) {
    const favorites = new Set(this.preferences.favorites ?? []);
    if (favorites.has(id)) favorites.delete(id); else favorites.add(id);
    await this.persist({ favorites: [...favorites] });
    if (this.state.dialog?.kind === 'model') { this.state.dialog.items = this.state.dialog.items.map(item => ({ ...item, favorite: favorites.has(item.id) })); this.changed(); }
  }
  async activate(handle, history = []) {
    const old = this.handle;
    if (old && old !== handle) {
      try { await this.ctx.get('sessions').flush(old.agent.session); await old.dispose(); }
      catch (error) { await handle.dispose(); throw error; }
      this.handles.delete(old);
    }
    this.handle = handle; this.handles.add(handle); this.agent = handle.agent;
    this.state.sessionId = this.agent.id;
    this.state.cwd = this.agent.session.header.cwd ?? process.cwd();
    this.state.messages = []; this.state.liveText = ''; this.state.liveReasoning = '';
    this.state.notice = undefined; this.state.mode = 'build';
    this.state.home = history.length === 0; this.state.dialog = undefined;
    this.attachments = []; this.state.attachments = [];
    for (const event of history) this.onEvent(event, true);
    this.state.status = this.agent.status; this.modelLabel(); this.changed();
  }
  async newSession() {
    if (this.busy) throw new Error('Stop the current turn before creating a session.');
    this.transitioning = true;
    try {
      const handle = await this.ctx.get('agents').create({
        sessionId: `session-${randomUUID()}`, meta: { cwd: process.cwd() },
        agentOptions: this.ctx.get('agentDefaultModel').currentSelection(), setup: this.options.setup,
      });
      await this.activate(handle);
      let notice = 'Ready · New conversation';
      if (this.preferences.model) {
        try { await this.selectModel(this.preferences.model, { persist: false }); }
        catch (error) { notice = `Saved model unavailable: ${safeText(error.message)}`; }
      }
      this.message('system', 'Ready. Ask DSH to explore, plan or edit your project. /help shows all commands.');
      this.state.notice = notice; this.changed();
    } finally { this.transitioning = false; }
  }
  async resume(id) {
    if (this.busy) throw new Error('Stop the current turn before switching sessions.');
    if (/^\d+$/.test(id)) id = this.sessionList[Number(id) - 1]?.header.id ?? id;
    if (id === this.agent?.id) return;
    const query = this.ctx.get('sessionQuery');
    if (!query) throw new Error('This profile has no session query service.');
    this.transitioning = true;
    try {
      const stored = await query.readSession(id);
      const preset = stored.events.filter(e => e.type === 'agent-preset/selected').at(-1)?.data?.agentPreset ?? stored.session.agentPreset;
      if (preset) throw new Error(`Session uses Desktop preset "${safeText(preset)}". Open it in /desktop; this base-backed profile cannot faithfully restore that preset.`);
      if (stored.session.origin === 'subagent') throw new Error('Resume the parent session instead of a subagent.');
      // A preset-free Desktop/CLI session can be resumed through the native factory.
      const handle = await this.ctx.get('agents').resume({ resumeSessionId: id, agentOptions: this.ctx.get('agentDefaultModel').currentSelection(), setup: this.options.setup });
      await this.activate(handle, stored.events);
      this.message('system', `Resumed ${id}.`);
    } finally { this.transitioning = false; }
  }
  onEvent(event, replay = false) {
    const data = event.data ?? {};
    if (event.type === 'user/message') {
      const message = data.message ?? data;
      if (['user', 'user-question-reply'].includes(message.source?.kind)) this.message('user', textBlocks(message.content));
    }
    if (event.type === 'assistant/message') {
      this.lastResult.text = textBlocks(data.message?.content);
      this.state.liveText = ''; this.state.liveReasoning = '';
      for (const block of data.message?.content ?? []) {
        if (block.type === 'text') this.message('assistant', block.text);
        if (block.type === 'reasoning') this.message('thinking', block.text);
      }
      if (data.usage) this.state.usage = data.usage;
      if (!replay) {
        this.emit('event', { type: 'text', text: this.lastResult.text });
        const usage = data.usage ?? data.message?.usage;
        if (usage) {
          const selection = this.agent.model.current();
          this.emit('event', { type: 'step_end', stepId: data.message?.id ?? `step-${++this.stepSerial}`, model: `${selection.provider}/${selection.model}`, usage });
        }
      }
    }
    if (event.type === 'tool/call') this.message('tool', `${data.name}\n${data.arguments ?? ''}`);
    if (!replay && event.type === 'tool/call') this.emit('event', { type: 'tool_call', tool: data.name, callId: data.callId, arguments: data.arguments });
    if (!replay && event.type === 'tool/result') this.emit('event', { type: 'tool_result', callId: data.message?.toolCallId, text: textBlocks(data.message?.content), isError: data.message?.isError === true });
    if (event.type === 'tool/result' && event.surfaceOp === 'append') this.message(data.message?.isError ? 'error' : 'result', textBlocks(data.message?.content).slice(0, 12000));
    if (event.type === 'turn/start') { this.state.status = 'working'; this.state.notice = undefined; }
    if (event.type === 'turn/end') {
      this.lastResult.reason = data.reason;
      this.state.liveText = ''; this.state.liveReasoning = '';
      if (data.reason?.kind === 'error') this.message('error', data.reason.error?.message ?? 'Turn failed');
      if (!replay) void this.ctx.get('sessions').flush(this.agent.session).catch(e => this.message('error', `Save failed: ${e.message}`));
    }
    if (event.type === 'model/selection') this.modelLabel();
    const plan = this.ctx.get('planMode');
    if (this.agent && typeof plan?.selectedActive === 'function') this.state.mode = plan.selectedActive(this.agent.session) ? 'plan' : 'build';
    this.changed();
  }
  waitForAnswer(interaction, signal) {
    if (signal?.aborted || this.closed) return Promise.resolve(undefined);
    if (this.pending) return Promise.reject(new Error('Another human interaction is already active.'));
    this.state.interaction = interaction;
    this.changed();
    return new Promise(resolve => {
      const settle = value => {
        signal?.removeEventListener('abort', abort);
        if (this.pending?.settle !== settle) return;
        this.pending = undefined; this.state.interaction = undefined; this.changed(); resolve(value);
      };
      const abort = () => settle(undefined);
      this.pending = { settle }; signal?.addEventListener('abort', abort, { once: true });
      if (signal?.aborted) settle(undefined);
    });
  }
  answer(text) { this.pending?.settle(text); }
  owns(req) { return req.agent === this.agent; }
  async approval(req, next) {
    if (!this.owns(req)) return next();
    if (this.options.noninteractive) {
      if (this.options.approvalPolicy !== 'never') this.emit('event', { type: 'interaction_required', kind: 'approval', tool: req.tool });
      return 'rejected';
    }
    const answer = await this.waitForAnswer({ kind: 'approval', choices: ['Reject', 'Allow once'], choiceValues: ['n', 'y'], text: `Allow once: ${safeText(req.tool)}\n${safeText(req.reason ?? '')}\n\nReject [n] / Allow once [y]\n↑↓ choose, or type y to allow once. Empty Enter rejects.` }, req.signal);
    if (answer === undefined) return 'cancelled';
    return answer.trim().toLowerCase() === 'y' ? 'allowed-once' : 'rejected';
  }
  async questions(req, next) {
    if (!this.owns(req)) return next();
    if (this.options.noninteractive) { this.emit('event', { type: 'interaction_required', kind: 'question' }); throw new Error('A user answer is required. Resume this session in interactive dsh.'); }
    const answers = [];
    for (const question of req.questions) {
      const choices = question.options ?? [];
      const text = [question.question, question.detail, ...choices.map((o, i) => `${i + 1}. ${o.label}${o.description ? ` — ${o.description}` : ''}`), question.multiSelect || question.multi_select ? 'Choose numbers separated by commas, or type an answer.' : 'Choose a number, or type an answer.'].filter(Boolean).join('\n');
      const answer = await this.waitForAnswer({ kind: question.intent?.kind ?? 'question', choices: choices.map(o => o.label), choiceValues: choices.map((_, i) => String(i + 1)), text: safeText(text) }, req.signal);
      if (answer === undefined) throw new Error('Question cancelled');
      const indices = answer.trim().split(',').map(s => Number(s.trim()) - 1);
      const multi = question.multiSelect || question.multi_select;
      const selected = answer.trim() !== '' && indices.every(i => Number.isInteger(i) && choices[i]) && (multi || indices.length === 1);
      answers.push({ id: question.id, selected: selected ? [...new Set(indices)].map(i => choices[i].label) : [], ...selected ? {} : { custom: answer } });
    }
    return { answers };
  }
  async submit(raw, options = {}) {
    if (this.closed || !raw.trim()) return;
    const line = raw.trim();
    try {
      if (line.startsWith('/')) return await this.command(line);
      await this.sendPrompt(raw, options);
      void this.waitForIdle(this.agent).catch(e => this.message('error', e.message));
    } catch (error) { this.message('error', error?.message ?? String(error)); }
  }
  async sendPrompt(raw, { delivery = 'steer' } = {}) {
      if (this.transitioning) throw new Error('Session is changing. Try again when ready.');
      if (!raw.trim()) throw new Error('A prompt is required.');
      const line = raw;
      this.lastResult = {}; this.state.home = false; this.state.notice = undefined;
      let message;
      if (this.attachments.length) {
        const store = this.ctx.get('attachments');
        if (!store) throw new Error('This profile has no attachment store.');
        const content = await store.admitPromptContent([...this.attachments.map(a => a.input), { type: 'text', text: line }]);
        message = freezeDeep({ id: randomUUID(), role: 'user', source: { kind: 'user' }, content });
      } else message = (this.options.createUserMessage ?? userMessage)(line);
      if (delivery === 'steer' && this.agent.status !== 'idle') this.agent.steer(message);
      else this.agent.followup(message);
      this.attachments = []; this.state.attachments = [];
      this.state.status = 'working'; this.changed();
  }
  async waitForIdle(agent) {
    const children = this.ctx.get('subagents');
    // rc.2 renamed the tree-drain API; rc.1 profiles still use waitForChildren.
    const waitForChildren = children?.waitForTreeWork ?? children?.waitForChildren;
    while (!this.closed) {
      await agent.whenIdle();
      const seq = agent.session.seq;
      if (!await waitForChildren?.call(children, agent) && agent.status === 'idle' && agent.session.seq === seq) break;
    }
    if (this.agent === agent && !this.closed) { this.state.status = 'idle'; await this.ctx.get('sessions').flush(agent.session); this.changed(); }
  }
  stop() {
    this.answer(undefined);
    this.agent?.cancel({ kind: 'user' });
    const registry = this.ctx.get('agents'), owned = new Set([this.agent]);
    for (let changed = true; changed;) {
      changed = false;
      for (const child of registry.list()) {
        if (owned.has(child) || ![...owned].some(parent => registry.isOwnedBy?.(child.id, parent))) continue;
        owned.add(child); child.cancel({ kind: 'user' }); changed = true;
      }
    }
    this.message('system', 'Cancellation requested.');
  }
  async command(line) {
    const split = line.indexOf(' '), name = split < 0 ? line : line.slice(0, split), args = split < 0 ? '' : line.slice(split + 1).trim();
    switch (name) {
      case '/help': return this.message('system', `${LOCAL_HELP}\n\nNative profile commands:\n${this.ctx.get('commands').list(this.agent).map(c => `/${c.name}  ${c.description ?? ''}`).join('\n')}`);
      case '/stop': return this.stop();
      case '/quit': case '/exit': this.emit('quit'); return;
      case '/clear': this.state.messages = []; this.state.liveText = ''; this.state.liveReasoning = ''; this.changed(); return;
      case '/new': return this.newSession();
      case '/resume': if (!args) return this.openSessions(); return this.resume(args);
      case '/sessions': {
        if (args !== 'list') return this.openSessions();
        if (!this.ctx.get('sessionQuery')) throw new Error('Session history is unavailable in this profile.');
        this.sessionList = (await this.ctx.get('sessionQuery').listSessions()).filter(s => s.header.origin !== 'subagent').slice(0, 30);
        return this.message('system', this.sessionList.map((s, i) => `${i + 1}. ${s.header.id}\n   ${s.header.cwd ?? '(no workspace)'}`).join('\n') || 'No sessions.');
      }
      case '/model': case '/models': if (!args) return this.openModels(); return this.selectModel(args);
      case '/effort': if (!args) return this.openEfforts(); return this.setEffort(args);
      case '/thinking': this.state.showThinking = !this.state.showThinking; return this.message('system', `Thinking ${this.state.showThinking ? 'visible' : 'hidden'}.`);
      case '/theme': this.state.theme = args || (this.state.theme === 'dark' ? 'light' : 'dark'); if (!['dark', 'light'].includes(this.state.theme)) this.state.theme = 'dark'; await this.persist({ theme: this.state.theme }); this.changed(); return;
      case '/commands': return this.action('commands');
      case '/files': return this.openFiles(args || this.state.cwd);
      case '/mode': return this.command(this.state.mode === 'plan' ? '/plan off' : '/plan');
      case '/tools': {
        const tools = this.ctx.get('tools');
        if (!tools) throw new Error('No tools service.');
        return this.message('system', tools.definitions(this.agent).map(t => t.name).join('\n') || 'No active tools.');
      }
      case '/plugins': {
        const loader = this.ctx.get('loader');
        const entries = loader?.entries;
        return this.message('system', entries ? [...(entries instanceof Map ? entries.values() : Array.isArray(entries) ? entries : Object.values(entries))].map(e => `${e.id ?? ''}  ${e.name ?? e.config?.name ?? ''}`).join('\n') : `Profile: ${this.options.profile ?? 'headless'}. Manage plugins in /desktop or dsh plugin --profile ${this.options.profile ?? 'headless'}.`);
      }
      case '/agents': return this.message('system', this.ctx.get('agents').list().map(a => `${a.id}  ${a.status}`).join('\n'));
      case '/attach': {
        const store = this.ctx.get('attachments');
        if (!store) throw new Error('This profile has no attachment store.');
        if (!args) return this.openFiles();
        const file = path.resolve(this.state.cwd, args.replace(/^"(.*)"$/, '$1'));
        const info = await stat(file);
        if (!info.isFile() || info.size > 20 * 1024 * 1024) throw new Error('Choose a file smaller than 20 MiB.');
        if (this.attachments.length >= 8) throw new Error('Send or clear the pending attachments before adding more.');
        const bytes = await readFile(file);
        if (bytes.length > 20 * 1024 * 1024) throw new Error('File grew beyond the 20 MiB limit.');
        const mediaType = { '.png': 'image/png', '.jpg': 'image/jpeg', '.jpeg': 'image/jpeg', '.webp': 'image/webp', '.gif': 'image/gif' }[path.extname(file).toLowerCase()];
        const input = mediaType ? { type: 'image', mediaType, name: path.basename(file), data: bytes.toString('base64') } : { type: 'file', attachment: await store.admitEncodedFile({ data: bytes.toString('base64'), name: path.basename(file) }) };
        this.attachments.push({ label: path.basename(file), input });
        this.state.attachments = this.attachments.map(a => a.label);
        return this.message('system', `Attached ${path.basename(file)}. Write your prompt, or /attachments clear.`);
      }
      case '/attachments': {
        if (args === 'clear') { this.attachments = []; this.state.attachments = []; }
        return this.message('system', this.state.attachments?.join('\n') || 'No pending attachments.');
      }
      case '/desktop': if (!this.options.openDesktop) throw new Error('Open DeepSeek Harness Desktop from the Start menu.'); await this.options.openDesktop(); return this.message('system', 'Opened DeepSeek Harness Desktop.');
      default: {
        if (this.attachments.length) throw new Error('Send attachments with a normal prompt, or /attachments clear before running a native command.');
        const result = await this.ctx.get('commands').execute(this.agent, line, [], new AbortController().signal);
        if (!result) throw new Error(`Unknown command: ${name}. Type /help. No model request was sent.`);
        const outcome = result.result ?? result;
        if (outcome.kind === 'error') this.lastResult.error = outcome.text ?? `${name} failed`;
        if (name === '/plan' && outcome.kind === 'success') this.state.mode = args === 'off' ? 'build' : 'plan';
        if (name === '/plan' && (!args || args === 'off') && outcome.kind === 'success') { this.state.notice = outcome.text; this.changed(); }
        else this.message(outcome.kind === 'error' ? 'error' : 'system', outcome.text ?? `${name}: ${outcome.kind}`);
        void this.waitForIdle(this.agent).catch(e => this.message('error', e.message));
      }
    }
  }
  async close() {
    if (this.closed) return; this.closed = true; this.answer(undefined);
    this.stops.splice(0).forEach(stop => stop());
    for (const handle of this.handles) {
      handle.agent.cancel({ kind: 'user' });
      await handle.agent.whenIdle();
      await this.ctx.get('sessions').flush(handle.agent.session);
      await handle.dispose();
      this.handles.delete(handle);
    }
  }
}
