// Visual QA uses the production ANSI renderer inside an actual xterm.js terminal.
import { chromium } from '@playwright/test';
import { createRequire } from 'node:module';
import { readFileSync, mkdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import assert from 'node:assert/strict';
import { renderScreen, cellWidth } from '../src/terminal.mjs';

const require = createRequire(import.meta.url);
const dest = fileURLToPath(new URL('../../../docs/images/dsh-chat/v0.3.0/', import.meta.url));
mkdirSync(dest, { recursive: true });
const browser = await chromium.launch({ headless: true });
const models = [
  { id: 'tokenharbor/deepseek-v4.1-flash:free', label: 'DeepSeek V4.1 Flash (free)', group: 'Token Harbor', current: true },
  { id: 'tokenharbor/deepseek-v4.1-flash-1017', label: 'DeepSeek V4.1 Flash 1017', group: 'Token Harbor' },
  { id: 'deepseek-official/deepseek-flash', label: 'DeepSeek Flash', group: 'DeepSeek Official' },
  { id: 'deepseek-account/deepseek-pro', label: 'DeepSeek Pro', group: 'DeepSeek Account' },
];
try {
  for (const theme of ['dark', 'light']) for (const width of [375, 768, 1440]) {
    const page = await browser.newPage({ viewport: { width, height: 820 }, deviceScaleFactor: 1 });
    await page.setContent(`<html><head><style>html,body{margin:0;width:100%;height:100%;overflow:hidden;background:${theme === 'dark' ? '#0a0c10' : '#f8fafd'}}#terminal{padding:12px;box-sizing:border-box;height:100vh;width:100vw}.xterm-viewport{scrollbar-width:none!important}.xterm-viewport::-webkit-scrollbar{display:none}</style></head><body><div id="terminal"></div></body></html>`);
    await page.addStyleTag({ content: readFileSync(path.join(path.dirname(require.resolve('@xterm/xterm/package.json')), 'css/xterm.css'), 'utf8') });
    await page.addScriptTag({ path: require.resolve('@xterm/xterm') });
    const dimensions = await page.evaluate(() => {
      window.term = new window.Terminal({ cols: 80, rows: 24, fontFamily: 'Consolas, monospace', fontSize: 15, lineHeight: 1.2, cursorBlink: false, allowProposedApi: true });
      window.term.open(document.getElementById('terminal'));
      const rect = window.term.element.querySelector('.xterm-screen').getBoundingClientRect();
      const cols = Math.floor((innerWidth - 24) / (rect.width / 80)), rows = Math.floor((innerHeight - 24) / (rect.height / 24));
      window.term.resize(cols, rows); return { cols, rows };
    });
    const base = { version: '0.3.0', theme, home: true, status: 'idle', mode: 'build', cwd: 'C:\\Projects\\my-app', modelName: 'DeepSeek V4.1 Flash (free)', providerName: 'Token Harbor', effort: 'high', notice: 'UI preview · sample data', selection: { provider: 'tokenharbor', model: 'deepseek-v4.1-flash:free' }, showThinking: true, messages: [] };
    const cases = [
      { name: 'home', state: base, draft: '' },
      { name: 'models', state: { ...base, dialog: { kind: 'model', title: 'Select model', items: models } }, draft: '', menu: { query: '', selected: 0 } },
      { name: 'chat', state: { ...base, home: false, notice: undefined, usage: { inputTokens: 16400, outputTokens: 860 }, messages: [
        { role: 'user', text: 'Kiểm tra luồng đăng nhập và đề xuất cách sửa.' },
        { role: 'thinking', text: 'Tôi sẽ kiểm tra luồng xác thực, sau đó đối chiếu trạng thái session.' },
        { role: 'tool', text: 'read\n{"file_path":"src/auth/session.ts"}' },
        { role: 'result', text: 'File content loaded. (Preview data)' },
        { role: 'assistant', text: '# Kế hoạch sửa\n\n1. Kiểm tra token hết hạn trước khi khôi phục phiên.\n2. Hiển thị lỗi đăng nhập trong form.\n3. Thêm kiểm tra cho trường hợp session đã hết hạn.\n\nBạn có thể chuyển sang Plan bằng Shift+Tab.' },
      ] }, draft: 'Thêm kiểm tra cho trường hợp hết hạn' },
    ];
    for (const item of cases) {
      const screen = renderScreen(item.state, { ...dimensions, draft: item.draft, menu: item.menu });
      assert.ok(screen.lines.every(l => cellWidth(l) <= dimensions.cols));
      await page.evaluate(async ({ lines, cursor }) => {
        await new Promise(resolve => window.term.write(`\x1b[2J\x1b[H${lines.join('\r\n')}\x1b[${cursor.row};${cursor.col}H`, resolve));
      }, screen);
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
      await page.screenshot({ path: path.join(dest, `${item.name}-${width}-${theme}.png`) });
    }
    await page.close();
  }
  process.stdout.write('18 previews verified: home/model picker/chat, 375/768/1440 px, dark/light; no horizontal overflow.\n');
} finally { await browser.close(); }
