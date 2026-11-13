import { EventEmitter } from 'node:events';
import { StringDecoder } from 'node:string_decoder';
import { safeText } from './core.mjs';
import { renderScreen, filteredMenu, graphemes } from './screen.mjs';
export { renderScreen, cellWidth, fit, filteredMenu } from './screen.mjs';

const ESC = '\x1b[';
const fallbackCommands = ['/models', '/sessions', '/new', '/mode', '/effort', '/files', '/tools', '/agents', '/plugins', '/help', '/thinking', '/theme', '/clear', '/desktop', '/stop', '/quit', '/plan', '/compact', '/goal', '/permission'];
const sequences = ['\x1b[A', '\x1b[B', '\x1b[C', '\x1b[D', '\x1b[H', '\x1b[F', '\x1b[1~', '\x1b[4~', '\x1b[3~', '\x1b[5~', '\x1b[6~', '\x1b[Z', '\x1bOQ', '\x1bOS', '\x1b[12~', '\x1b[14~', '\x1b\r', '\x1b[13;2u', '\x1b[13;5u', '\x1b[27;2;13~'];
const modelKey = key => ['\x1bOQ', '\x1b[12~'].includes(key);
const detailsKey = key => ['\x1bOS', '\x1b[14~'].includes(key);

/** Keyboard-first terminal workbench. Drafts never enter dialog search fields. */
export class TerminalUI extends EventEmitter {
  constructor({ input = process.stdin, output = process.stdout } = {}) {
    super(); Object.assign(this, { input, output, draft: '', cursor: 0, scroll: 0, history: [], historyIndex: 0, buffer: '', paste: '', pasting: false, active: false, details: false });
    this.state = { messages: [], theme: 'dark', home: true }; this.menu = { query: '', selected: 0 };
    this.decoder = new StringDecoder('utf8');
    this.onData = chunk => this.feed(typeof chunk === 'string' ? chunk : this.decoder.write(chunk));
    this.onResize = () => this.schedule();
  }
  setState(state) {
    const incoming = state.interaction;
    if (incoming && !this.interaction) { this.savedDraft = { draft: this.draft, cursor: this.cursor }; this.menu = { query: '', selected: 0, detailScroll: 0 }; }
    if (!incoming && this.interaction) { this.draft = this.savedDraft?.draft ?? ''; this.cursor = this.savedDraft?.cursor ?? 0; this.savedDraft = undefined; this.menu = { query: '', selected: 0 }; }
    this.interaction = incoming;
    this.state = state;
    if (state.dialog && state.dialog.id !== this.dismissedDialog) {
      const previousId = this.dialog?.id;
      const pendingSearch = previousId?.startsWith('pending-') && this.dialog.kind === state.dialog.kind ? this.menu.query : undefined;
      this.dialog = state.dialog;
      if (previousId !== state.dialog.id) {
        this.slash = false;
        this.menu = { query: pendingSearch ?? '', selected: pendingSearch ? 0 : Math.max(0, filteredMenu(this.dialog).findIndex(i => i.current)) };
      } else if (this.selectedId) {
        const index = filteredMenu(this.dialog, this.menu).findIndex(i => i.id === this.selectedId);
        if (index >= 0) this.menu.selected = index;
      }
    } else if (!this.slash && !this.dialog?.id?.startsWith('pending-')) this.dialog = undefined;
    this.schedule();
  }
  start() {
    if (this.active) return;
    if (!this.input.isTTY || !this.output.isTTY && this.output === process.stdout) throw new Error('DSH needs an interactive terminal. Use dsh run for scripts.');
    this.active = true; this.wasRaw = this.input.isRaw === true;
    this.output.write(`${ESC}?1049h${ESC}?2004h${ESC}?25l`);
    this.input.setRawMode(true); this.input.resume(); this.input.on('data', this.onData); this.output.on('resize', this.onResize); this.render();
  }
  schedule() {
    if (!this.active || this.timer) return;
    this.timer = setTimeout(() => { this.timer = undefined; this.render(); }, 33);
  }
  render() {
    if (!this.active) return;
    const view = renderScreen({ ...this.state, dialog: this.dialog }, { cols: this.output.columns ?? 80, rows: this.output.rows ?? 24, draft: this.draft, cursor: this.cursor, scroll: this.scroll, menu: this.menu, details: this.details });
    this.scroll = Math.min(this.scroll, view.maxScroll);
    this.menu.detailScroll = Math.min(this.menu.detailScroll ?? 0, view.maxDetailScroll);
    this.output.write(`${ESC}?25l${ESC}H${view.lines.join('\r\n')}${ESC}${view.cursor.row};${view.cursor.col}H${view.cursor.visible === false ? '' : `${ESC}?25h`}`);
  }
  insert(text) {
    text = safeText(text).replaceAll('\r', '').slice(0, Math.max(0, 100000 - this.draft.length));
    this.draft = this.draft.slice(0, this.cursor) + text + this.draft.slice(this.cursor); this.cursor += text.length; this.scroll = 0;
  }
  feed(text) {
    clearTimeout(this.escapeTimer); this.buffer += text;
    while (this.buffer) {
      if (this.pasting) {
        const end = this.buffer.indexOf('\x1b[201~');
        if (end < 0) { const keep = Math.min(5, this.buffer.length); this.paste = (this.paste + this.buffer.slice(0, -keep)).slice(0, 100000); this.buffer = this.buffer.slice(-keep); break; }
        this.paste += this.buffer.slice(0, end); this.buffer = this.buffer.slice(end + 6);
        const pasted = this.paste.replaceAll('\r\n', '\n').replaceAll('\r', '\n');
        if (this.dialog || this.interaction) this.menu.query += safeText(pasted).replaceAll('\n', ' '); else this.insert(pasted);
        this.paste = ''; this.pasting = false; continue;
      }
      if (this.buffer.startsWith('\x1b[200~')) { this.buffer = this.buffer.slice(6); this.pasting = true; continue; }
      if (this.buffer.startsWith('\x1b')) {
        const found = sequences.find(s => this.buffer.startsWith(s));
        if (found) { this.buffer = this.buffer.slice(found.length); this.key(found); continue; }
        if (this.buffer.length > 1 && ['\x1b[200~', ...sequences].some(s => s.startsWith(this.buffer))) break;
        if (this.buffer === '\x1b') { this.escapeTimer = setTimeout(() => { if (this.active && this.buffer === '\x1b') { this.buffer = ''; this.key('escape'); this.schedule(); } }, 45); break; }
        if (this.buffer.charCodeAt(1) < 32) { this.buffer = this.buffer.slice(1); this.key('escape'); continue; }
        const unknown = /^\x1b\[[0-?]*[ -/]*[@-~]/.exec(this.buffer);
        if (!unknown && this.buffer.startsWith('\x1b[') && this.buffer.length < 64) break;
        this.buffer = this.buffer.slice(unknown?.[0].length ?? 2); continue;
      }
      if (this.buffer.length > 1 && /[\r\n]/.test(this.buffer)) {
        const pasted = this.buffer.replaceAll('\r\n', '\n').replaceAll('\r', '\n');
        if (this.dialog || this.interaction) this.menu.query += safeText(pasted).replaceAll('\n', ' '); else this.insert(pasted);
        this.buffer = ''; break;
      }
      const char = String.fromCodePoint(this.buffer.codePointAt(0)); this.buffer = this.buffer.slice(char.length); this.key(char);
    }
    this.schedule();
  }
  dismiss() {
    this.dismissedDialog = this.dialog?.id;
    if (this.slash) { this.draft = ''; this.cursor = 0; }
    this.dialog = undefined; this.slash = false; this.menu = { query: '', selected: 0 }; this.selectedId = undefined;
    this.emit('action', 'dismiss'); this.schedule();
  }
  syncSlash() {
    if (/^\/[^\s]*$/.test(this.draft)) {
      this.slash = true;
      this.dialog = { id: 'slash-completion', kind: 'command', title: 'Commands', items: this.state.commands ?? fallbackCommands.map(id => ({ id, label: id.slice(1) })) };
      this.menu = { query: this.draft.slice(1), selected: 0 };
    } else if (this.slash) { this.dialog = undefined; this.slash = false; }
  }
  accept() {
    const items = filteredMenu(this.dialog, this.menu), item = items[Math.max(0, Math.min(this.menu.selected, items.length - 1))];
    if (this.dialog?.loading || this.dialog?.busy) return;
    if (!item) {
      if (this.slash) { this.dialog = undefined; this.slash = false; this.send(); }
      return;
    }
    if (this.dialog.kind === 'command') {
      if (this.slash) { this.draft = ''; this.cursor = 0; }
      this.dismissedDialog = this.dialog.id; this.dialog = undefined; this.slash = false;
      this.emit('action', 'dismiss');
      this.emit('submit', item.id);
    } else this.emit('select', { kind: this.dialog.kind, id: item.id });
    this.schedule();
  }
  send(delivery) {
    const text = this.draft;
    if (!text.trim()) return;
    this.draft = ''; this.cursor = 0; this.scroll = 0;
    this.history.push(text); this.historyIndex = this.history.length; this.historyDraft = '';
    this.emit(delivery === 'queue' ? 'queue' : 'submit', text);
  }
  moveMenu(delta) {
    const items = filteredMenu(this.dialog, this.menu);
    this.menu.selected = Math.max(0, Math.min(items.length - 1, this.menu.selected + delta));
    this.selectedId = items[this.menu.selected]?.id;
  }
  requestAction(action) {
    const kind = { models: 'model', sessions: 'session', commands: 'command', files: 'file', effort: 'effort' }[action];
    if (kind) {
      this.dialog = { id: `pending-${action}`, kind, title: { model: 'Select model', session: 'Switch session', command: 'Command palette', file: 'Attach a file', effort: 'Reasoning effort' }[kind], loading: true, items: [] };
      this.slash = false; this.menu = { query: '', selected: 0 }; this.selectedId = undefined;
    }
    this.emit('action', action);
  }
  key(key) {
    if (this.leader) {
      this.leader = false;
      const action = { m: 'models', p: 'commands', l: 'sessions', n: 'new', f: 'files', e: 'effort' }[key.toLowerCase()];
      if (action) { this.requestAction(action); return; }
      if (key.toLowerCase() === 'q') { this.send('queue'); return; }
    }
    if (key === '\x18') { this.leader = true; this.state.notice = 'M Models · P Commands · L Sessions · N New · F Files · Q Queue'; return; }
    if (this.interaction) {
      if (key === 'escape' || key === '\x03') { this.emit('stop'); return; }
      if (key === '\r') { const answer = this.menu.query; this.menu.query = ''; this.emit('answer', answer); return; }
      if (key === '\x1b[5~') { this.menu.detailScroll = Math.max(0, (this.menu.detailScroll ?? 0) - 6); return; }
      if (key === '\x1b[6~') { this.menu.detailScroll = (this.menu.detailScroll ?? 0) + 6; return; }
      if (key === '\x7f' || key === '\b') { this.menu.query = graphemes(this.menu.query).slice(0, -1).join(''); return; }
      if (['\x1b[A', '\x1b[B'].includes(key) && this.interaction.choiceValues?.length) {
        this.menu.selected = Math.max(0, Math.min(this.interaction.choiceValues.length - 1, this.menu.selected + (key.endsWith('B') ? 1 : -1)));
        this.menu.query = this.interaction.choiceValues[this.menu.selected]; return;
      }
      if (!/[\x00-\x1f\x7f]/.test(key)) this.menu.query += key;
      return;
    }
    if (key === '\x10') { this.requestAction('commands'); return; }
    if (key === '\x0f') { this.requestAction('sessions'); return; }
    if (modelKey(key)) { this.requestAction('models'); return; }
    if (detailsKey(key)) { this.details = !this.details; return; }
    if (this.dialog) {
      if (key === 'escape' || key === '\x03') { this.dismiss(); return; }
      if (key === '\r') { this.accept(); return; }
      if (['\x1b[A', '\x1b[B', '\t', '\x1b[Z', '\x1b[5~', '\x1b[6~'].includes(key)) { this.moveMenu(key === '\x1b[A' || key === '\x1b[Z' ? -1 : key === '\x1b[5~' ? -6 : key === '\x1b[6~' ? 6 : 1); return; }
      if (key === '\x06' && this.dialog.kind === 'model') { const item = filteredMenu(this.dialog, this.menu)[this.menu.selected]; if (item) { this.selectedId = item.id; this.emit('favorite', item.id); } return; }
      if (key === '\x01' && this.dialog.kind === 'model') { this.emit('submit', '/desktop'); return; }
      if (key === '\x12') { this.emit('action', { model: 'models', session: 'sessions', file: 'files', effort: 'effort', command: 'commands' }[this.dialog.kind]); return; }
      if (this.slash) {
        if (key === '\x7f' || key === '\b') { this.draft = graphemes(this.draft).slice(0, -1).join(''); this.cursor = this.draft.length; this.syncSlash(); return; }
        if (!/[\x00-\x1f\x7f]/.test(key)) { this.insert(key); this.syncSlash(); } return;
      }
      if (key === '\x7f' || key === '\b') this.menu.query = graphemes(this.menu.query).slice(0, -1).join('');
      else if (key === '\x15') this.menu.query = '';
      else if (!/[\x00-\x1f\x7f]/.test(key)) this.menu.query += key;
      this.menu.selected = 0; this.selectedId = undefined; return;
    }
    const charsBefore = graphemes(this.draft.slice(0, this.cursor));
    switch (key) {
      case 'escape': if (this.draft.startsWith('!')) { this.draft = ''; this.cursor = 0; } else this.emit('stop'); return;
      case '\r': this.send(); return;
      case '\x0a': case '\x1b\r': case '\x1b[13;2u': case '\x1b[13;5u': case '\x1b[27;2;13~': this.insert('\n'); return;
      case '\x03': if (this.state.status === 'working') this.emit('stop'); else if (this.draft) { this.draft = ''; this.cursor = 0; } else this.emit('quit'); return;
      case '\x04': this.emit('quit'); return;
      case '\x1b[Z': this.emit('action', 'mode'); return;
      case '\x0c': this.emit('submit', '/clear'); return;
      case '\x7f': case '\b': { const n = charsBefore.at(-1)?.length ?? 0; this.draft = this.draft.slice(0, this.cursor - n) + this.draft.slice(this.cursor); this.cursor -= n; this.syncSlash(); return; }
      case '\x1b[3~': { const n = graphemes(this.draft.slice(this.cursor))[0]?.length ?? 0; this.draft = this.draft.slice(0, this.cursor) + this.draft.slice(this.cursor + n); return; }
      case '\x1b[D': this.cursor -= charsBefore.at(-1)?.length ?? 0; return;
      case '\x1b[C': this.cursor += graphemes(this.draft.slice(this.cursor))[0]?.length ?? 0; return;
      case '\x01': case '\x1b[H': case '\x1b[1~': this.cursor = this.cursor === 0 ? 0 : this.draft.lastIndexOf('\n', this.cursor - 1) + 1; return;
      case '\x05': case '\x1b[F': case '\x1b[4~': { const end = this.draft.indexOf('\n', this.cursor); this.cursor = end < 0 ? this.draft.length : end; return; }
      case '\x15': this.draft = this.draft.slice(this.cursor); this.cursor = 0; return;
      case '\x17': { const before = this.draft.slice(0, this.cursor), trimmed = before.replace(/\s*\S+\s*$/, ''); this.draft = trimmed + this.draft.slice(this.cursor); this.cursor = trimmed.length; return; }
      case '\x1b[A': case '\x1b[B': {
        if (this.draft.includes('\n')) {
          const start = this.draft.lastIndexOf('\n', this.cursor - 1) + 1, col = this.cursor - start;
          if (key.endsWith('A') && start > 0) { const prev = this.draft.lastIndexOf('\n', start - 2) + 1; this.cursor = Math.min(start - 1, prev + col); }
          if (key.endsWith('B')) { const next = this.draft.indexOf('\n', this.cursor); if (next >= 0) { const end = this.draft.indexOf('\n', next + 1); this.cursor = Math.min(end < 0 ? this.draft.length : end, next + 1 + col); } }
        } else {
          if (this.historyIndex === this.history.length) this.historyDraft = this.draft;
          this.historyIndex = Math.max(0, Math.min(this.history.length, this.historyIndex + (key.endsWith('A') ? -1 : 1)));
          this.draft = this.history[this.historyIndex] ?? this.historyDraft ?? ''; this.cursor = this.draft.length;
        } return;
      }
      case '\x1b[5~': this.scroll += Math.max(1, (this.output.rows ?? 24) - 12); return;
      case '\x1b[6~': this.scroll = Math.max(0, this.scroll - Math.max(1, (this.output.rows ?? 24) - 12)); return;
      case '\t': if (this.draft.startsWith('/')) this.syncSlash(); else this.emit('action', 'commands'); return;
      case '@': if (this.cursor === 0 || /\s/.test(this.draft[this.cursor - 1])) this.requestAction('files'); else this.insert('@'); return;
      default: if (!/[\x00-\x1f\x7f]/.test(key)) { this.insert(key); this.syncSlash(); }
    }
  }
  close() {
    if (!this.active) return; this.active = false;
    clearTimeout(this.timer); clearTimeout(this.escapeTimer);
    this.input.off('data', this.onData); this.output.off('resize', this.onResize);
    this.input.setRawMode(this.wasRaw); this.input.pause();
    this.output.write(`${ESC}0m${ESC}?2004l${ESC}?25h${ESC}?1049l`);
  }
}
