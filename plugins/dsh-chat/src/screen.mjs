import { safeText } from './core.mjs';
import { pixelBrand } from './pixel.mjs';

const ESC = '\x1b[';
const segmenter = new Intl.Segmenter(undefined, { granularity: 'grapheme' });
export const graphemes = text => [...segmenter.segment(text)].map(s => s.segment);
function glyphWidth(char) {
  const cp = char.codePointAt(0);
  if (/^\p{Mark}+$/u.test(char)) return 0;
  if (/\p{Extended_Pictographic}/u.test(char) || cp >= 0x1100 && (cp <= 0x115f || cp >= 0x2e80 && cp <= 0xa4cf || cp >= 0xac00 && cp <= 0xd7a3 || cp >= 0xf900 && cp <= 0xfaff || cp >= 0xfe10 && cp <= 0xfe6f || cp >= 0xff01 && cp <= 0xff60 || cp >= 0x1f1e6 && cp <= 0x1f1ff || cp >= 0x20000)) return 2;
  return 1;
}
export const cellWidth = text => graphemes(safeText(text).replaceAll('\t', '    ')).reduce((n, c) => n + glyphWidth(c), 0);
export function fit(text, width) {
  let out = '', size = 0;
  for (const c of graphemes(safeText(text).replaceAll('\t', '    ').replaceAll('\n', ' '))) { const n = glyphWidth(c); if (size + n > width) break; out += c; size += n; }
  return out + ' '.repeat(Math.max(0, width - size));
}
export function elide(text, width) { return cellWidth(text) <= width ? safeText(text) : fit(text, Math.max(0, width - 1)).trimEnd() + '…'; }
export function wrap(text, width) {
  width = Math.max(1, width); const out = []; let row = '', size = 0;
  for (const c of graphemes(safeText(text).replaceAll('\t', '    '))) {
    if (c === '\n') { out.push(row); row = ''; size = 0; continue; }
    const n = glyphWidth(c); if (size + n > width) { out.push(row); row = ''; size = 0; }
    if (n <= width) { row += c; size += n; }
  }
  out.push(row); return out;
}
const normalize = text => safeText(text).normalize('NFD').replace(/\p{Mark}/gu, '').toLowerCase();
export function filteredMenu(dialog, menu = {}) {
  const query = normalize(menu.query ?? '').trim(), terms = query.split(/\s+/).filter(Boolean);
  const rank = item => !query ? 1 : [normalize(item.id).replace(/^\//, ''), normalize(item.label)].includes(query) ? 0 : normalize(item.label).startsWith(query) ? 1 : 2;
  return (dialog?.items ?? []).filter(item => terms.every(term => normalize([item.label, item.id, item.group, item.description].join(' ')).includes(term)))
    .map((item, index) => ({ ...item, originalOrder: index }))
    .sort((a, b) => rank(a) - rank(b) || Number(Boolean(b.favorite)) - Number(Boolean(a.favorite)) || a.originalOrder - b.originalOrder);
}
const palettes = {
  dark: { bg: '48;2;10;12;16', panel: '48;2;24;28;36', selected: '48;2;83;137;250', fg: '38;2;230;233;240', muted: '38;2;131;143;163', accent: '38;2;99;158;255', error: '38;2;255;139;155', success: '38;2;124;210;173', selectedFg: '38;2;8;14;24' },
  light: { bg: '48;2;248;250;253', panel: '48;2;233;239;248', selected: '48;2;47;104;221', fg: '38;2;28;40;58', muted: '38;2;93;110;136', accent: '38;2;38;94;202', error: '38;2;181;43;64', success: '38;2;22;125;91', selectedFg: '38;2;255;255;255' },
};
const roles = { user: 'YOU', assistant: 'DEEPSEEK', thinking: 'THINKING', tool: 'TOOL', result: 'RESULT', error: 'ERROR', system: 'DSH' };
const number = n => Number.isFinite(n) ? n.toLocaleString('en-US') : '—';

/** The same fixed-cell renderer drives native terminals and the visual QA previews. */
export function renderScreen(state, { cols = 80, rows = 24, draft = '', cursor = draft.length, scroll = 0, menu = {}, details = false } = {}) {
  cols = Math.max(8, Math.floor(cols)); rows = Math.max(5, Math.floor(rows));
  const p = palettes[state.theme] ?? palettes.dark;
  const paint = (text, kind = 'fg', background = 'bg') => `${ESC}0;${p[background]};${p[kind]}m${text}${ESC}0m`;
  const line = (text, kind = 'fg', bg = 'bg') => paint(fit(text, cols), kind, bg);
  const canvas = Array.from({ length: rows }, () => line(''));
  const put = (y, text, kind = 'fg', bg = 'bg') => { if (y >= 0 && y < rows) canvas[y] = line(text, kind, bg); };
  const band = (y, text, left, width, kind = 'fg', bg = 'panel') => {
    if (y >= 0 && y < rows) canvas[y] = paint(' '.repeat(left)) + paint(fit(text, width), kind, bg) + paint(' '.repeat(Math.max(0, cols - left - width)));
  };
  const centered = (y, text, kind) => put(y, ' '.repeat(Math.max(0, Math.floor((cols - cellWidth(text)) / 2))) + text, kind);
  const draftRows = wrap(draft, Math.max(1, Math.min(cols - 10, 90)));
  const home = state.home !== false && !(state.messages ?? []).some(m => !['system'].includes(m.role)) && !state.liveText;
  let caret = { row: rows - 2, col: 4, visible: true }, maxScroll = 0, maxDetailScroll = 0;
  const composer = (top, left, width, homeMode) => {
    const inner = Math.max(1, width - 4), input = wrap(draft, inner), before = wrap(draft.slice(0, cursor), inner);
    const inputCount = Math.min(5, Math.max(homeMode ? 2 : 1, input.length));
    const offset = Math.max(0, before.length - inputCount);
    band(top, `╭${'─'.repeat(Math.max(0, width - 2))}╮`, left, width, 'muted', 'bg');
    for (let i = 0; i < inputCount; i++) band(top + 1 + i, `│ ${fit(input[offset + i] || (i === 0 && !draft ? 'Ask DeepSeek…' : ''), inner)} │`, left, width, draft ? 'fg' : 'muted');
    const model = state.modelName ?? state.model ?? 'Loading models…';
    const mode = state.mode === 'plan' ? 'Plan' : 'Build';
    const modeRow = top + 1 + inputCount;
    band(modeRow, `│ ${fit(`${mode}  ·  ${elide(model, Math.max(1, inner - mode.length - 5))}`, inner)} │`, left, width, 'accent');
    const routeRow = modeRow + 1;
    band(routeRow, `│ ${fit(`${state.providerName ?? ''}${state.providerName ? '  ·  ' : ''}Thinking: ${state.effort ?? 'auto'}`, inner)} │`, left, width, 'muted');
    const attachmentRow = state.attachments?.length ? routeRow + 1 : routeRow;
    if (state.attachments?.length) band(attachmentRow, `│ ${fit(`+ ${state.attachments.length} attached · ${state.attachments.join(', ')}`, inner)} │`, left, width, 'success');
    band(attachmentRow + 1, `╰${'─'.repeat(Math.max(0, width - 2))}╯`, left, width, 'muted', 'bg');
    caret = { row: top + 2 + Math.min(inputCount - 1, before.length - 1 - offset), col: left + 3 + cellWidth(before.at(-1) ?? ''), visible: true };
    return attachmentRow + 2;
  };
  if (home && rows >= 18 && cols >= 30) {
    const width = Math.min(96, cols - 6), left = Math.floor((cols - width) / 2);
    const logoTop = Math.max(2, Math.floor(rows * 0.22) - 2);
    const brand = pixelBrand(width, rows - 13 - logoTop);
    for (let i = 0; i < brand.length; i++) centered(logoTop + i, brand[i], 'accent');
    centered(logoTop + brand.length + 1, 'Your project. Your models. Your terminal.', 'muted');
    const top = Math.min(rows - 11, logoTop + brand.length + 4);
    const after = composer(top, left, width, true);
    band(after + 1, elide(state.cwd ?? '', width), left, width, 'muted', 'bg');
    band(after + 2, cols < 65 ? 'F2 Models   Ctrl+P Commands' : 'F2 Models   Ctrl+P Commands   Ctrl+O Sessions   @ Files', left, width, 'muted', 'bg');
    if (after + 3 < rows - 2) band(after + 3, cols < 65 ? 'Shift+Tab Build / Plan' : 'Shift+Tab Build / Plan   ·   Enter send', left, width, 'muted', 'bg');
  } else {
    put(0, `  DEEPSEEK   ${elide(state.modelName ?? state.model ?? '', Math.max(1, cols - 17))}`, 'accent');
    put(1, `  ${elide(state.cwd ?? '', Math.max(1, cols - 4))}`, 'muted');
    const inputHeight = Math.min(5, Math.max(1, draftRows.length));
    const composerTop = Math.max(3, rows - inputHeight - 8 - (state.attachments?.length ? 1 : 0));
    const available = Math.max(0, composerTop - 3), transcript = [];
    const add = (text, kind = 'fg') => { for (const row of wrap(text, Math.max(1, cols - 6))) transcript.push({ text: `  ${row}`, kind }); };
    for (const message of (state.messages ?? []).slice(-150)) {
      if (message.role === 'thinking' && !state.showThinking) continue;
      add('');
      const kind = message.role === 'error' ? 'error' : ['tool', 'result', 'thinking', 'system'].includes(message.role) ? 'muted' : 'fg';
      add(roles[message.role] ?? message.role, ['user', 'assistant'].includes(message.role) ? 'accent' : kind);
      let body = message.text;
      if (!details && message.role === 'tool') {
        const [name, ...args] = body.split('\n'); let preview = args.join(' ');
        try { const value = JSON.parse(preview); preview = value.command ?? value.file_path ?? value.filePath ?? value.description ?? preview; } catch { /* Unstructured tool preview. */ }
        body = `${name}  ${preview}`.slice(0, 350);
      }
      if (!details && ['result', 'thinking'].includes(message.role)) body = body.split('\n').slice(0, message.role === 'thinking' ? 3 : 6).join('\n').slice(0, 1000);
      for (const row of safeText(body).slice(-30000).split('\n')) add(row.replace(/^#{1,6}\s/, ''), /^#{1,6}\s|^\+/.test(row) ? 'success' : kind);
    }
    if (state.showThinking && state.liveReasoning) { add(''); add('THINKING · live', 'muted'); add(state.liveReasoning.slice(-1500), 'muted'); }
    if (state.liveText) { add(''); add('DEEPSEEK · live', 'accent'); add(state.liveText); }
    maxScroll = Math.max(0, transcript.length - available);
    const end = transcript.length - Math.max(0, Math.min(scroll, maxScroll));
    const visible = transcript.slice(Math.max(0, end - available), end);
    visible.forEach((row, i) => put(i + 3, row.text, row.kind));
    composer(composerTop, 1, Math.max(6, cols - 2), false);
  }
  const status = state.interaction ? 'Waiting for you' : state.status === 'working' ? 'Working…  Esc stop' : state.status === 'starting' ? 'Starting DSH…' : 'Ready';
  const usage = state.usage ? ` · ${number(state.usage.inputTokens)} in / ${number(state.usage.outputTokens)} out` : '';
  put(rows - 2, `  ${elide(state.notice || status + usage, Math.max(1, cols - 4))}`, state.status === 'working' ? 'accent' : 'muted');
  put(rows - 1, cols < 65 ? '  F2 Model · Ctrl+P Menu · Ctrl+J ↵' : `  F2 Model  Ctrl+P Commands  Ctrl+J Newline  Ctrl+X Q Queue  F4 Details    DSH ${state.version ?? '0.3.0'}`, 'muted');

  let dialog = state.dialog;
  if (state.interaction) dialog = { kind: 'interaction', title: state.interaction.kind === 'approval' ? 'Permission required' : 'DeepSeek asks', text: state.interaction.text, items: state.interaction.choices?.map((label, i) => ({ id: String(i + 1), label })), interaction: true };
  if (dialog && cols >= 20 && rows >= 10) {
    const width = Math.min(94, cols - 4), left = Math.floor((cols - width) / 2), inner = width - 6;
    const groups = new Set((dialog.items ?? []).map(i => i.favorite ? 'Favorites' : i.group).filter(Boolean)).size;
    const height = Math.min(rows - 4, dialog.interaction ? 26 : Math.max(13, Math.min(24, (dialog.items?.length ?? 0) + groups + 10)));
    const top = Math.max(1, Math.floor((rows - height) / 2));
    const box = (y, text = '', kind = 'fg', selected = false) => band(y, `  ${fit(text, width - 4)}  `, left, width, kind, selected ? 'selected' : 'panel');
    for (let i = 0; i < height; i++) box(top + i);
    box(top + 1, `${dialog.title}${' '.repeat(Math.max(1, inner - cellWidth(dialog.title) - 3))}esc`, 'accent');
    if (dialog.path) box(top + 2, elide(dialog.path, inner), 'muted');
    box(top + 3, `${dialog.interaction ? 'Answer: ' : 'Search: '}${elide(menu.query ?? '', Math.max(1, inner - 9))}`, 'muted');
    let body = [], selectable = filteredMenu(dialog, menu);
    const selectedIndex = Math.max(0, Math.min(menu.selected ?? 0, selectable.length - 1));
    let previousGroup;
    for (let i = 0; i < selectable.length; i++) {
      const item = selectable[i], group = item.favorite ? 'Favorites' : item.group;
      if (group && group !== previousGroup) { body.push({ text: group, kind: 'accent' }); previousGroup = group; }
      body.push({ text: `${item.current ? '●' : item.favorite ? '★' : ' '} ${item.label}`, kind: 'fg', index: i, item });
    }
    if (dialog.interaction) body = wrap(dialog.text ?? '', inner).map(text => ({ text, kind: 'fg' }));
    const warning = dialog.error || dialog.warning;
    const bodyHeight = height - (warning ? 10 : 9);
    const selectedRow = body.findIndex(row => row.index === selectedIndex);
    maxDetailScroll = Math.max(0, body.length - Math.max(1, bodyHeight));
    const viewOffset = dialog.interaction ? Math.min(maxDetailScroll, menu.detailScroll ?? 0) : Math.max(0, selectedRow - bodyHeight + 1);
    const content = body.slice(viewOffset, viewOffset + Math.max(1, bodyHeight));
    if (dialog.loading) box(top + 5, 'Loading…', 'muted');
    else if (!body.length) box(top + 5, menu.query ? 'No matches. Change search or Ctrl+R to retry.' : dialog.emptyText ?? 'No entries. Press Ctrl+R to retry.', 'muted');
    else content.forEach((row, i) => box(top + 5 + i, row.text, row.index === selectedIndex && !dialog.interaction ? 'selectedFg' : row.kind, row.index === selectedIndex && !dialog.interaction));
    if (warning) box(top + height - 4, elide(warning, inner), 'error');
    if (!dialog.interaction && selectable[selectedIndex]) box(top + height - 3, elide(selectable[selectedIndex].id, inner), 'muted');
    box(top + height - 2, dialog.busy ? 'Applying…' : dialog.interaction ? width < 60 ? 'Enter answer · PgUp/PgDn read' : 'Enter answer · PgUp/PgDn read · Esc cancel' : dialog.kind === 'model' ? width < 60 ? '↑↓ Enter · ^F ★ · ^R retry' : '↑↓ select · Enter apply · Ctrl+F ★ · Ctrl+R retry' : '↑↓ Enter choose · Esc close', 'muted');
    caret = { row: top + 4, col: Math.min(cols - 2, left + 3 + (dialog.interaction ? 8 : 8) + cellWidth(menu.query ?? '')), visible: !dialog.loading };
  }
  return { lines: canvas, cursor: { ...caret, row: Math.max(1, Math.min(rows, caret.row)), col: Math.max(1, Math.min(cols, caret.col)) }, maxScroll, maxDetailScroll };
}
