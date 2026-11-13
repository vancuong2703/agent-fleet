import { spawn } from 'node:child_process';
import { ChatController } from './core.mjs';
import { TerminalUI } from './terminal.mjs';
import { Preferences } from './preferences.mjs';

export const name = 'fleet-terminal-chat';
export const inject = ['agents', 'sessions', 'agentDefaultModel', 'commands', 'llm'];

export function apply(ctx) {
  let controller, ui, closing, stateTimer;
  const exit = ctx.get('appExit');
  const finish = (code = 0) => closing ??= (async () => {
    clearTimeout(stateTimer);
    ui?.close();
    try { await controller?.close(); }
    catch (error) { process.stderr.write(`DSH Chat: save/close failed: ${String(error.message)}\n`); code = 1; }
    if (process.connected) process.disconnect();
    exit(code);
  })();
  ctx.on('dispose', () => { ui?.close(); return controller?.close(); });
  async function run() {
    await ctx.get('loader')?.await();
    const options = JSON.parse(process.env.DSH_CHAT_OPTIONS ?? '{}');
    // Model-free startup smoke: mounts real provider/tool plugins, submits no prompt.
    if (options.doctor) {
      const required = ['fs', 'shell', 'tools', 'workingDirectory', 'subagents', 'permissionPresets', 'userQuestions'];
      const missing = required.filter(name => !ctx.get(name));
      if (missing.length) throw new Error(`Runtime capabilities did not activate: ${missing.join(', ')}`);
      const providers = ctx.get('llm').listProviders().map(p => p.id);
      process.stdout.write(`DSH Chat runtime ready\nProfile: ${options.profile}\nProviders: ${providers.join(', ')}\nDefault: ${JSON.stringify(ctx.get('agentDefaultModel').currentSelection())}\nCapabilities: ${required.join(', ')}\nNo model request submitted.\n`);
      await finish(); return;
    }
    const ipc = typeof process.send === 'function';
    if (!ipc) ui = new TerminalUI();
    // Install answerers before any session can start work.
    controller = new ChatController(ctx, {
      ...options,
      preferences: new Preferences({ profile: options.profile }),
      openDesktop: async () => {
        const childEnv = { ...process.env }; delete childEnv.ELECTRON_RUN_AS_NODE;
        const child = spawn(process.execPath, [], { detached: true, stdio: 'ignore', windowsHide: true, env: childEnv });
        await new Promise((resolve, reject) => { child.once('spawn', resolve); child.once('error', reject); }); child.unref();
      },
    });
    let controllerReady = false;
    controller.on('change', state => {
      if (ipc) {
        stateTimer ??= setTimeout(() => { stateTimer = undefined; if (controllerReady && process.connected) process.send({ type: 'state', state: controller.state }); }, 33);
      }
      else ui.setState(state);
    });
    controller.on('quit', () => { void finish(); });
    controller.on('event', event => { if (ipc && process.connected) process.send({ type: 'event', event }); });
    const report = error => {
      controller.message('error', error?.message ?? String(error));
      if (process.connected) process.send({ type: 'fatal', message: String(error?.message ?? error) });
    };
    if (['models', 'sessions', 'commands'].includes(options.operation)) {
      try { controller.preferences = await controller.options.preferences.load(); } catch { controller.preferences = {}; }
      let data;
      if (options.operation === 'models') data = await controller.catalog();
      else if (options.operation === 'commands') data = { items: controller.commandDescriptors() };
      else {
        const rows = await ctx.get('sessionQuery')?.listSessions() ?? [];
        data = { items: rows.filter(s => s.header.origin !== 'subagent').map(s => ({ id: s.header.id, label: s.header.title ?? s.header.cwd ?? '', group: s.header.cwd ?? '' })) };
      }
      if (process.connected) process.send({ type: 'listing', data });
      await finish(); return;
    }
    let bootstrapped = false;
    const bootstrap = async message => {
      if (bootstrapped) return; bootstrapped = true;
      try {
        for (const file of message.files ?? []) {
          if (typeof file !== 'string') throw new Error('Invalid attachment path');
          await controller.command(`/attach "${file}"`);
        }
        if (options.operation === 'run') {
          const prompt = String(message.prompt ?? '');
          const command = !options.fleet && /^\/[^\s]+/.test(prompt);
          if (command) await controller.command(prompt);
          else await controller.sendPrompt(prompt);
          await controller.waitForIdle(controller.agent);
          const last = controller.lastResult;
          const failure = last.error ?? last.reason?.error?.message;
          const reason = failure ? 'error' : last.reason?.kind ?? (command ? 'completed' : 'error');
          const result = { sessionId: controller.agent.id, model: controller.state.selection, text: last.text ?? (command ? controller.state.notice ?? controller.state.messages.at(-1)?.text ?? '' : ''), finishReason: reason, usage: controller.state.usage, ...failure ? { error: failure, errorCode: last.errorCode ?? last.reason?.error?.code } : {} };
          if (process.connected) process.send({ type: 'final', result });
          await finish(reason === 'completed' ? 0 : 1);
        } else if (message.prompt?.trim()) await controller.submit(message.prompt);
      } catch (error) {
        if (options.operation === 'run') {
          if (process.connected) process.send({ type: 'final', result: { sessionId: controller.agent?.id, finishReason: 'error', error: String(error.message) } });
          await finish(1);
        } else report(error);
      }
    };
    if (ipc) {
      const receive = message => {
        if (!message || typeof message !== 'object') return;
        if (message.type === 'submit' && typeof message.text === 'string') void controller.submit(message.text, { delivery: message.delivery });
        if (message.type === 'bootstrap') void bootstrap(message);
        if (message.type === 'action' && typeof message.action === 'string') void controller.action(message.action).catch(report);
        if (message.type === 'select' && typeof message.kind === 'string' && typeof message.id === 'string') void controller.selectDialog(message.kind, message.id).catch(report);
        if (message.type === 'favorite' && typeof message.id === 'string') void controller.favorite(message.id).catch(report);
        if (message.type === 'answer' && typeof message.text === 'string') controller.answer(message.text);
        if (message.type === 'stop') controller.stop();
        if (message.type === 'shutdown') void finish();
      };
      process.on('message', receive);
      process.once('disconnect', () => { void finish(); });
      ctx.on('dispose', () => process.off('message', receive));
    } else {
      ui.on('submit', text => { void controller.submit(text); });
      ui.on('queue', text => { void controller.submit(text, { delivery: 'queue' }); });
      ui.on('action', action => { void controller.action(action).catch(report); });
      ui.on('select', ({ kind, id }) => { void controller.selectDialog(kind, id).catch(report); });
      ui.on('favorite', id => { void controller.favorite(id).catch(report); });
      ui.on('answer', text => controller.answer(text));
      ui.on('stop', () => controller.stop());
      ui.on('quit', () => { void finish(); });
      ui.on('suggest', text => controller.message('system', text));
      ui.start();
    }
    await controller.start();
    controllerReady = true;
    if (ipc && process.connected) { process.send({ type: 'state', state: controller.state }); process.send({ type: 'ready' }); }
    const onSignal = () => { void finish(); };
    process.once('SIGTERM', onSignal);
    ctx.on('dispose', () => process.off('SIGTERM', onSignal));
  }
  void run().catch(error => {
    ui?.close(); process.stderr.write(`DSH Chat: ${String(error.message)}\n`); void finish(1);
  });
}
