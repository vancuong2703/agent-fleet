import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { expect, test } from '@playwright/test';
import { Store } from '../../server/store.js';
import { TaskService } from '../../server/service.js';
import { Bus } from '../../server/bus.js';
import { buildServer } from '../../server/api.js';
import { usageDay } from '../../server/usage-recorder.js';
import { setTheme } from './nav-helpers.js';

test('entered rates reprice a zero-charge key through the real API and show incomplete usage honestly', async ({ page }) => {
  const previous = process.env.FLEET_DATA_DIR;
  const root = mkdtempSync(path.join(os.tmpdir(), 'fleet-entered-price-'));
  process.env.FLEET_DATA_DIR = root;
  const store = new Store(':memory:');
  const cfg = { bin: null, maxParallel: 1, extraArgs: [] };
  const bus = new Bus();
  const service = new TaskService({ store, bus, config: { port: 4500, agents: { codex: cfg, agy: cfg, qodercli: cfg, opencode: cfg, dsh: cfg }, maxParallelTotal: 0, timeouts: { totalMin: 1, idleMin: 1 } } });
  const app = buildServer({ store, bus, service, token: 'pricing-test-only', webDist: path.resolve('web/dist') });
  const key = 'provider/free-key';
  const plan = store.createPlan({ name: 'Pricing regression', repoPath: root, baseBranch: 'main' });
  const seed = (model: string, inputTokens: number | null, cachedInputTokens: number | null, outputTokens: number | null) => {
    const task = store.createTask({ planId: plan.id, agent: 'opencode', title: 'Pricing only', branch: 'main', worktreePath: path.join(root, 'unused-worktree'), checkCmd: null });
    const run = store.createRun({ taskId: task.id, agent: 'opencode', model, brief: '', note: null });
    store.updateRun(run.id, { status: 'done', startedAt: Date.now() - 10000, endedAt: Date.now(), durationMs: 10000, costUsd: 0 });
    store.updateTask(task.id, { status: 'review' });
    store.addModelUsage({ runId: run.id, taskId: task.id, agent: 'opencode', model, provider: 'provider', day: usageDay(Date.now()), inputTokens, cachedInputTokens, outputTokens, reasoningTokens: null, tokenSource: 'reported', credits: null, billable: false, creditSource: null });
    return run.id;
  };
  const valid = seed(key, 1000000, 500000, 100000);
  seed(key, 100, 1000, 100);
  seed('missing-usage', null, null, null);
  writeFileSync(path.join(root, 'model-prices.json'), JSON.stringify({ currency: 'USD', credits: {}, models: {
    reference: { input: 2, cachedInput: 1, output: 4 },
    [key]: { input: 0, cachedInput: 0, output: 0, billing: 'free', equivalentOf: 'reference' },
    'missing-usage': { input: 2, cachedInput: 1, output: 4 },
  } }));
  const errors: string[] = [];
  page.on('pageerror', error => errors.push(error.message));
  try {
    const base = await app.listen({ port: 0, host: '127.0.0.1' });
    await page.context().addCookies([{ name: 'fleet_token', value: 'pricing-test-only', url: base, httpOnly: true, sameSite: 'Strict' }]);
    await page.addInitScript(() => localStorage.setItem('fleet.language', 'en'));
    await page.route(url => url.pathname === '/api/tasks/file-counts', route => route.fulfill({ json: { counts: {} } }));
    await page.goto(base);
    await page.getByRole('button', { name: 'Evaluate', exact: true }).click();
    const row = page.locator('.eval-table tbody tr').filter({ hasText: key });
    const cost = row.locator('td').nth(7);
    await expect(cost).toContainText('$1.90');
    await expect(cost).toContainText('Partial · 1/2');
    const missing = page.locator('.eval-table tbody tr').filter({ hasText: 'missing-usage' });
    await expect(missing).toContainText('Usage incomplete');
    await expect(missing.getByRole('button', { name: 'Set price', exact: true })).toHaveCount(0);
    await page.getByRole('button', { name: 'Edit prices', exact: true }).click();
    const dialog = page.getByRole('dialog', { name: 'Edit model prices' });
    await expect(dialog.locator('.eval-price-row select')).toHaveCount(0);
    await expect(dialog.getByLabel(`${key} · Input USD/1M`)).toHaveValue('2');
    await dialog.getByLabel(`${key} · Input USD/1M`).fill('0.3');
    await dialog.getByLabel(`${key} · Cache read USD/1M`).fill('0.0015');
    await dialog.getByLabel(`${key} · Output USD/1M`).fill('0.6');
    await dialog.getByRole('button', { name: 'Save prices', exact: true }).click();
    await expect(dialog.getByRole('status')).toContainText('Prices saved');
    await expect(cost).toContainText('$0.21');
    await expect(cost).not.toContainText('reported');
    expect(store.getRun(valid)!.costUsd).toBe(0);
    const saved = JSON.parse(await import('node:fs/promises').then(fs => fs.readFile(path.join(root, 'model-prices.json'), 'utf8')));
    expect(saved.models[key]).toMatchObject({ input: .3, cachedInput: .0015, output: .6, billing: 'api' });
    await dialog.locator('.eval-form-actions').getByRole('button', { name: 'Close', exact: true }).click();
    await page.locator('.appearance-trigger').click();
    const settingsModal = page.locator('.appearance-popover');
    await expect(settingsModal).toBeVisible();
    await settingsModal.getByRole('group', { name: 'Language' }).getByRole('button', { name: 'VI', exact: true }).click();
    await page.keyboard.press('Escape');
    await expect(settingsModal).toBeHidden();
    for (const width of [375, 768, 1440]) for (const theme of ['light', 'dark'] as const) {
      await page.setViewportSize({ width, height: 1000 });
      await setTheme(page, theme);
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
      await page.screenshot({ path: `.tmp/eval-price-qa/ranking-${width}-${theme}.png`, animations: 'disabled', fullPage: true });
      await page.getByRole('button', { name: 'Sửa giá', exact: true }).first().click();
      const form = page.getByRole('dialog', { name: 'Sửa giá model' });
      await expect(form.locator('.eval-price-row select')).toHaveCount(0);
      expect(await form.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
      await page.screenshot({ path: `.tmp/eval-price-qa/form-${width}-${theme}.png`, animations: 'disabled', fullPage: true });
      await form.locator('.eval-form-actions').getByRole('button', { name: 'Đóng', exact: true }).click();
    }
    expect(errors).toEqual([]);
  } finally {
    await page.close(); await app.close(); await service.close(); store.close();
    if (previous === undefined) delete process.env.FLEET_DATA_DIR; else process.env.FLEET_DATA_DIR = previous;
    rmSync(root, { recursive: true, force: true, maxRetries: 5 });
  }
});
