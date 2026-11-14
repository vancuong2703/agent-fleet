import { readFile } from 'node:fs/promises';
import path from 'node:path';
import { expect, test, type Page } from '@playwright/test';
import { stubEval } from './eval-fixture.js';
import { openJobs } from './jobs-fixture.js';
import { setTheme } from './nav-helpers.js';
import { referenceFixture } from './reference-fixture.js';

const WARM_PREF = JSON.stringify({ style: 'warm', font: 'system', size: 'standard', motion: 'system' });

async function readToken(): Promise<string> {
  return (await readFile(path.join(process.env.FLEET_DATA_DIR!, 'token'), 'utf8')).trim();
}

async function seedWarmAppearance(page: Page, language: 'vi' | 'en' = 'vi', theme: 'light' | 'dark' = 'light'): Promise<void> {
  await page.addInitScript(({ pref, lang, thm }) => {
    localStorage.setItem('fleet.appearance', pref);
    localStorage.setItem('fleet.language', lang);
    localStorage.setItem('fleet.theme', thm);
  }, { pref: WARM_PREF, lang: language, thm: theme });
}

test.describe('Warm paper UI and redesigned forms QA', () => {
  test('populated Dashboard and TaskComposer Steps 1-2 render cleanly in Warm paper', async ({ page }, testInfo) => {
    const errors: string[] = [];
    page.on('pageerror', err => errors.push(err.message));

    await page.setViewportSize({ width: 1440, height: 900 });
    await seedWarmAppearance(page, 'vi', 'light');
    await referenceFixture(page);
    await page.route('**/api/agents/*/models**', route => route.fulfill({
      json: {
        agent: 'codex',
        verified: true,
        fetchedAt: Date.now(),
        defaultModel: 'gpt-6.1-sol',
        models: [
          { id: 'gpt-6.1-sol', label: 'GPT-6.1-SOL', pinned: true, hidden: false, manualRates: {}, calibrated: [], tokens7d: 25230000 },
          { id: 'gpt-5.4-mini', label: 'GPT-5.4-MINI', pinned: false, hidden: false, manualRates: {}, calibrated: [], tokens7d: 1200000 },
        ],
      },
    }));
    await page.route('**/api/agents/*/reasoning**', route => route.fulfill({
      json: { levels: ['low', 'medium', 'high'], current: 'high', source: 'fixture' },
    }));

    const token = await readToken();
    await page.goto(`/auth?token=${encodeURIComponent(token)}`);
    await expect(page.locator('html')).toHaveAttribute('data-style', 'warm');
    await expect(page.locator('.zones > .card')).toHaveCount(4);

    const dashCheck = await page.evaluate(() => ({
      mainBg: getComputedStyle(document.querySelector('.main')!).backgroundColor,
      panelRadius: getComputedStyle(document.querySelector('.panel')!).borderRadius,
      overflow: document.documentElement.scrollWidth - innerWidth,
    }));
    expect(dashCheck.mainBg).toBe('rgb(246, 243, 236)');
    expect(dashCheck.panelRadius).toBe('16px');
    expect(dashCheck.overflow).toBeLessThanOrEqual(0);
    await page.screenshot({ path: testInfo.outputPath('warm-dashboard-populated.png'), animations: 'disabled' });

    await page.getByRole('button', { name: 'Công việc', exact: true }).click();
    await page.getByRole('button', { name: /Công việc mới/ }).click();
    const dialog = page.getByRole('dialog');
    await expect(dialog).toBeVisible();
    await expect(dialog.locator('.composer-steps [aria-current="step"]')).toHaveText('1. Dự án');
    await expect(dialog.locator('.field-card').first()).toBeVisible();
    await page.screenshot({ path: testInfo.outputPath('warm-composer-step1.png'), animations: 'disabled' });

    const planSelect = dialog.getByLabel('Dự án / plan', { exact: true });
    await expect(planSelect.locator('option[value="p-reference"]')).toHaveCount(1);
    await planSelect.selectOption('p-reference');
    await dialog.getByRole('button', { name: 'Tiếp tục', exact: true }).click();
    await expect(dialog.locator('.composer-steps [aria-current="step"]')).toHaveText('2. Giao việc');
    await expect(dialog.getByLabel('Tên công việc', { exact: true })).toBeVisible();
    await expect(dialog.getByLabel('Nội dung giao việc', { exact: true })).toBeVisible();
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    await page.screenshot({ path: testInfo.outputPath('warm-composer-step2.png'), animations: 'disabled' });

    expect(errors).toEqual([]);
  });

  test('Jobs Retry form and Pickers render cleanly in Warm paper', async ({ page }, testInfo) => {
    const errors: string[] = [];
    page.on('pageerror', err => errors.push(err.message));

    const fixture = await openJobs(page, { width: 1440, height: 900 }, {
      events: 5,
      setup: async (p) => {
        await seedWarmAppearance(p, 'en', 'light');
      },
    });
    fixture.runs.forEach(run => { run.model = 'sample-model'; run.reasoningEffort = 'high'; });
    await page.route('**/api/runs', route => route.fulfill({ json: fixture.runs }));
    await page.route('**/api/agents/*/models**', route => route.fulfill({
      json: {
        agent: 'qodercli',
        verified: true,
        fetchedAt: Date.now(),
        defaultModel: 'sample-model',
        models: [{ id: 'sample-model', label: 'Sample Model', pinned: false, hidden: false, manualRates: {}, calibrated: [], tokens7d: 4500000 }],
      },
    }));
    await page.route('**/api/agents/*/reasoning**', route => route.fulfill({
      json: { levels: ['low', 'medium', 'high'], current: 'high', source: 'fixture' },
    }));
    await page.reload();
    await page.getByRole('button', { name: 'Jobs', exact: true }).click();
    await expect(page.locator('html')).toHaveAttribute('data-style', 'warm');

    await page.locator('[data-task-id="t-lay-101"] .task-row').click();
    await page.getByRole('button', { name: /Retry|Try again/ }).first().click();
    const retryForm = page.locator('.retry-form');
    await expect(retryForm).toBeVisible();
    await expect(retryForm.locator('.field-card').first()).toBeVisible();
    await expect(retryForm.getByLabel('Thinking level', { exact: true })).toHaveValue('high');
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    await page.screenshot({ path: testInfo.outputPath('warm-jobs-retry.png'), animations: 'disabled' });

    expect(errors).toEqual([]);
  });

  test('Evaluate BenchForm and PriceEditor render cleanly in Warm, Dark, and Mobile 375px', async ({ page }, testInfo) => {
    const errors: string[] = [];
    page.on('pageerror', err => errors.push(err.message));

    await page.setViewportSize({ width: 1440, height: 900 });
    await seedWarmAppearance(page, 'vi', 'light');
    await stubEval(page);
    const token = await readToken();
    await page.goto(`/auth?token=${encodeURIComponent(token)}`);
    await page.getByRole('button', { name: 'Đánh giá', exact: true }).click();
    await expect(page.locator('.compare-page')).toBeVisible();
    await expect(page.locator('html')).toHaveAttribute('data-style', 'warm');

    await page.getByRole('button', { name: 'Thêm điểm', exact: true }).click();
    const benchDialog = page.getByRole('dialog', { name: 'Thêm điểm bench' });
    await expect(benchDialog).toBeVisible();
    await expect(benchDialog.locator('.field-card').first()).toBeVisible();
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    await page.screenshot({ path: testInfo.outputPath('warm-bench-form.png'), animations: 'disabled' });
    await benchDialog.getByRole('button', { name: 'Đóng', exact: true }).first().click();
    await expect(benchDialog).toBeHidden();

    await page.getByRole('button', { name: 'Sửa giá', exact: true }).click();
    const priceDialog = page.getByRole('dialog', { name: 'Sửa giá model' });
    await expect(priceDialog).toBeVisible();
    await expect(priceDialog.locator('.eval-price-row select')).toHaveCount(0);
    expect(await priceDialog.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
    await page.screenshot({ path: testInfo.outputPath('warm-price-editor.png'), animations: 'disabled' });
    await priceDialog.locator('.eval-price-rows').scrollIntoViewIfNeeded();
    await page.screenshot({ path: testInfo.outputPath('warm-price-rows.png'), animations: 'disabled' });

    await setTheme(page, 'dark');
    await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark');
    expect(await priceDialog.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
    await page.screenshot({ path: testInfo.outputPath('dark-price-editor.png'), animations: 'disabled' });

    await setTheme(page, 'light');
    await page.setViewportSize({ width: 375, height: 812 });
    await expect(page.locator('html')).toHaveAttribute('data-style', 'warm');
    await priceDialog.locator('.eval-price-toolbar').scrollIntoViewIfNeeded();
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    expect(await priceDialog.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
    const toolbarBox = (await priceDialog.locator('.eval-price-toolbar').boundingBox())!;
    expect(toolbarBox.height).toBeLessThan(160);
    await page.screenshot({ path: testInfo.outputPath('mobile-price-editor.png'), animations: 'disabled' });

    expect(errors).toEqual([]);
  });
});
