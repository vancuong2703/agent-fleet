import { readFile } from 'node:fs/promises';
import path from 'node:path';
import { expect, test, type Page } from '@playwright/test';
import { evalResponse, evalRow, PRICES, rows, stubEval, type EvalStub } from './eval-fixture.js';
import { setTheme } from './nav-helpers.js';

let token: string;
test.beforeEach(async () => { token = (await readFile(path.join(process.env.FLEET_DATA_DIR!, 'token'), 'utf8')).trim(); });

async function openEvaluate(page: Page): Promise<void> {
  await page.goto(`/auth?token=${encodeURIComponent(token)}`);
  await page.getByRole('button', { name: 'Đánh giá', exact: true }).click();
  await expect(page.locator('.compare-page')).toBeVisible();
}

test('ranks the used models, hides quota gauges and only expands the full list in an overlay', async ({ page }) => {
  await stubEval(page);
  await openEvaluate(page);
  await expect(page.locator('.eval-table tbody tr')).toHaveCount(8);
  // The old usage/credit widgets are gone from this screen.
  await expect(page.locator('.compare-page .gbar, .compare-page .donut, .compare-page .cmp')).toHaveCount(0);
  await expect(page.locator('.eval-bench')).toBeVisible();
  await expect(page.locator('.eval-speed')).toBeVisible();

  await page.getByRole('button', { name: 'Mở rộng', exact: true }).click();
  const overlay = page.getByRole('dialog', { name: 'Bảng xếp hạng đầy đủ' });
  await expect(overlay.locator('.eval-table tbody tr')).toHaveCount(10);
  // A row below the official threshold shows the provisional label, not a rank.
  await expect(overlay.locator('.eval-table').getByText('tạm thời')).toHaveCount(1);
  // Only the expanded panel may scroll; the ranked row is what overflows it.
  await page.setViewportSize({ width: 1280, height: 300 });
  const expanded = await overlay.locator('.eval-table-wrap').evaluate(el => el.scrollHeight > el.clientHeight);
  expect(expanded).toBe(true);
});

test('sorts by column and sends the day window and category to the API', async ({ page }) => {
  const stub: EvalStub = {};
  await stubEval(page, stub);
  await openEvaluate(page);
  await page.getByRole('button', { name: 'Lỗi', exact: true }).click();
  await expect(page.locator('.eval-table tbody tr').first().locator('td').nth(3)).toHaveText('0');
  await page.getByRole('button', { name: '7 ngày', exact: true }).click();
  await expect.poll(() => stub.calls?.at(-1)?.get('days')).toBe('7');
  await page.getByRole('combobox', { name: 'Danh mục' }).selectOption('ui');
  await expect.poll(() => stub.calls?.at(-1)?.get('category')).toBe('ui');
});

test('shows the self-rated score as a plain single number and hides unverified tags', async ({ page }) => {
  const row = evalRow(0, { userScore: 85, identityVerified: false, review: { ...evalRow(0).review, count: 3, scored: 1, avgScore: 9, defects: 0 } });
  const unrated = evalRow(1, { userScore: null, identityVerified: false });
  await stubEval(page, { list: [row, unrated] });
  await openEvaluate(page);
  const firstRow = page.locator('.eval-table tbody tr').first();
  const scoreCell = firstRow.locator('td').nth(2);
  await expect(scoreCell).toHaveText('85');
  await expect(scoreCell.locator('.eval-score-pill, .eval-score-bar')).toHaveCount(0);
  await expect(firstRow).not.toContainText(/chưa xác minh|unverified/i);
  await expect(page.locator('.eval-table tbody tr').nth(1).locator('td').nth(2)).toHaveText('—');
  for (const theme of ['light', 'dark'] as const) {
    await page.setViewportSize({ width: 1920, height: 1010 }); await setTheme(page, theme);
    await page.screenshot({ path: `.tmp/usage-layout-qa/score-1920-${theme}.png`, fullPage: true });
  }
});

test('unused bench-only models are hidden by default and shown on request', async ({ page }) => {
  const stub: EvalStub = {};
  await stubEval(page, stub);
  await openEvaluate(page);
  await expect(page.locator('.eval-bench').getByText('bench-only/model')).toHaveCount(0);
  expect(stub.calls?.[0]?.has('all')).toBe(false);
  await page.getByRole('button', { name: 'Hiện cả model chưa dùng', exact: true }).click();
  await expect.poll(() => stub.calls?.at(-1)?.get('all')).toBe('1');
  await expect(page.locator('.eval-bench').getByText('bench-only/model')).toHaveCount(1);
});

test('a row opens the model detail with reviews, task links and the attribution-day caveat', async ({ page }) => {
  await stubEval(page);
  await openEvaluate(page);
  await page.locator('.eval-table tbody tr').first().click();
  const detail = page.getByRole('dialog', { name: 'Chi tiết model' });
  await expect(detail).toBeVisible();
  await expect(detail).toContainText('Good plan and check');
  await expect(detail).toContainText('2026-11-09');
  await expect(detail).toContainText('ngày ghi nhận usage');
  await expect(detail.getByRole('button', { name: 't-eval-1', exact: true })).toBeVisible();
});

test('adds a bench score through a validated form', async ({ page }) => {
  const stub: EvalStub = {};
  await stubEval(page, stub);
  await openEvaluate(page);
  await page.getByRole('button', { name: 'Thêm điểm', exact: true }).click();
  const form = page.getByRole('dialog', { name: 'Thêm điểm bench' });
  await form.getByLabel('Benchmark').fill('');
  await form.getByLabel('Điểm').fill('62.4');
  await form.getByRole('button', { name: 'Lưu điểm', exact: true }).click();
  await expect(form.getByRole('alert')).toContainText('Cần model và tên benchmark');
  await form.getByLabel('Benchmark').fill('SWE-bench Verified');
  await form.getByLabel('Nguồn').selectOption('web');
  await form.getByLabel('URL').fill('https://example.com/bench');
  await form.getByLabel('Ngày đo').fill('2026-11-01');
  await form.getByRole('button', { name: 'Lưu điểm', exact: true }).click();
  await expect.poll(() => stub.benchPosts?.length).toBe(1);
  expect(stub.benchPosts?.[0]).toMatchObject({ benchmark: 'SWE-bench Verified', score: 62.4, source: 'web', measuredAt: Date.parse('2026-11-01') });
});

test('edits model prices as JSON and reports a validation error before saving', async ({ page }) => {
  const stub: EvalStub = {};
  await stubEval(page, stub);
  await openEvaluate(page);
  await page.getByRole('button', { name: 'Sửa giá', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Sửa giá model' });
  await dialog.getByRole('button', { name: 'Sửa JSON nâng cao', exact: true }).click();
  const area = dialog.getByRole('textbox', { name: 'JSON giá model' });
  await expect(area).toHaveValue(/rankWeights/);
  await area.fill('{"currency":"EUR"}');
  await dialog.getByRole('button', { name: 'Lưu giá', exact: true }).click();
  await expect(dialog.getByRole('alert')).toContainText('currency');
  await area.fill(JSON.stringify(PRICES, null, 2));
  const readsBeforeSave = stub.calls!.length;
  await dialog.getByRole('button', { name: 'Lưu giá', exact: true }).click();
  await expect(dialog.getByRole('status')).toContainText('Đã lưu giá');
  await expect.poll(() => stub.calls!.length).toBeGreaterThan(readsBeforeSave);
});

test('a single measured run reads as weak speed without n=x clutter', async ({ page }) => {
  const list = rows();
  list[0] = evalRow(0, { speed: { outTps: 63.04, totalTps: 100, samples: 1 } });
  await stubEval(page, { list });
  await openEvaluate(page);
  const cell = page.locator('.eval-table tbody tr').first().locator('.eval-speed-cell');
  await expect(cell).toHaveClass(/is-low/);
  await expect(cell).toContainText('63 tok/s');
  await expect(cell).not.toContainText('n=');
  await expect(cell).toHaveAttribute('title', /1 lần chạy|1 measured run/);
});

test('enters a per-model price in the form and turns the blank cost cell into a priced estimate', async ({ page }) => {
  const key = 'tokenharbor/deepseek-v4.1-flash-1017';
  const list = rows();
  list[0] = evalRow(0, {
    priceKey: key,
    cost: { usd: null, equivalentUsd: null, basis: 'none', perRunUsd: null, coverage: 0, totalRuns: 5 },
  });
  const stub: EvalStub = { list };
  stub.priceEffect = () => { list[0] = { ...list[0]!, cost: { ...list[0]!.cost, usd: 0.273, basis: 'price' } }; };
  await stubEval(page, stub);
  await openEvaluate(page);
  const costCell = page.locator('.eval-table tbody tr').first().locator('td').nth(7);
  await expect(costCell).toContainText('Đặt giá');
  await page.getByRole('button', { name: 'Đặt giá', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Sửa giá model' });
  await expect(dialog.locator(`[data-price-key="${key}"]`)).toBeVisible();
  await dialog.getByLabel(`${key} · Input USD/1M`).fill('0.3');
  await dialog.getByLabel(`${key} · Cache đọc USD/1M`).fill('0.006');
  await dialog.getByLabel(`${key} · Output USD/1M`).fill('1.2');
  await dialog.getByRole('button', { name: 'Lưu giá', exact: true }).click();
  await expect.poll(() => stub.pricePuts?.length).toBe(1);
  const body = stub.pricePuts![0] as { models: Record<string, unknown> };
  expect(body.models[key]).toMatchObject({ input: 0.3, cachedInput: 0.006, output: 1.2, billing: 'api' });
  await expect(costCell).toContainText('$0.27');
  await expect(costCell).not.toContainText('Đặt giá');
  for (const [width, theme] of [[375, 'light'], [1440, 'dark']] as const) {
    await page.setViewportSize({ width, height: 900 });
    await setTheme(page, theme);
    expect(await dialog.evaluate(el => el.scrollWidth <= el.clientWidth + 1), `price form overflow at ${width}`).toBe(true);
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `sideways scroll at ${width}`).toBe(true);
    await page.screenshot({ path: `.tmp/eval-qa/prices-${width}-${theme}.png`, animations: 'disabled' });
  }
});

test('a blank price field stays unknown and negative rates are rejected inline', async ({ page }) => {
  await stubEval(page);
  await openEvaluate(page);
  await page.getByRole('button', { name: 'Sửa giá', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Sửa giá model' });
  const input = dialog.getByLabel('gpt-6.1-sol · Input USD/1M');
  await input.fill('-1');
  await expect(dialog.getByRole('alert')).toContainText('Giá phải ≥ 0');
  await input.fill('');
  await expect(dialog.getByRole('alert')).toHaveCount(0);
});

test('shows a skeleton while the ranking loads', async ({ page }) => {
  await page.route(url => url.pathname === '/api/eval', async route => { await new Promise(resolve => setTimeout(resolve, 1200)); await route.fulfill({ json: evalResponse() }); });
  await openEvaluate(page);
  await expect(page.locator('.eval-skeleton').first()).toBeVisible();
  await expect(page.locator('.eval-table')).toBeVisible();
});

test('offers helpful commands when there is no evaluation data yet', async ({ page }) => {
  await stubEval(page, { list: [], allList: [] });
  await openEvaluate(page);
  await expect(page.getByRole('heading', { name: 'Chưa có dữ liệu đánh giá' })).toBeVisible();
  await expect(page.locator('.compare-page')).toContainText('fleet review');
  await expect(page.locator('.compare-page')).toContainText('fleet bench add');
});

test('fits one window on desktop and never scrolls sideways on mobile', async ({ page }) => {
  await stubEval(page);
  await openEvaluate(page);
  for (const [width, height] of [[1920, 1010], [1440, 900], [1280, 720]] as const) {
    await page.setViewportSize({ width, height });
    const overflow = await page.locator('.compare-page').evaluate(el => el.scrollHeight - el.clientHeight);
    expect(overflow, `page scroll at ${width}x${height}`).toBeLessThanOrEqual(1);
  }
  for (const width of [375, 768, 1440]) for (const theme of ['light', 'dark'] as const) {
    await page.setViewportSize({ width, height: 900 });
    await setTheme(page, theme);
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `sideways scroll at ${width}`).toBe(true);
    await page.screenshot({ path: `.tmp/eval-qa/eval-${width}-${theme}.png`, animations: 'disabled' });
  }
});

test('mobile ranking metrics and benchmark actions stay inside the visible viewport', async ({ page }) => {
  await stubEval(page); await openEvaluate(page);
  await page.setViewportSize({ width: 375, height: 900 });
  const right = await page.locator('.eval-table tbody tr').first().locator('td').last().evaluate(el => el.getBoundingClientRect().right);
  expect(right).toBeLessThanOrEqual(375);
  const action = await page.getByRole('button', { name: 'Thêm điểm', exact: true }).boundingBox();
  expect(action!.x + action!.width).toBeLessThanOrEqual(375);
});

test('short desktop windows retain the effective speed caveat', async ({ page }) => {
  await stubEval(page); await openEvaluate(page);
  await page.setViewportSize({ width: 1280, height: 720 });
  await expect(page.locator('.eval-speed .tablenote')).toBeVisible();
});

test('empty evaluation still offers benchmark and price actions', async ({ page }) => {
  await stubEval(page, { list: [] }); await openEvaluate(page);
  await expect(page.getByRole('button', { name: 'Hiện cả model chưa dùng', exact: true })).toBeVisible();
  await page.getByRole('button', { name: 'Hiện cả model chưa dùng', exact: true }).click();
  await expect(page.locator('.eval-table tbody tr')).toHaveCount(1);
});
