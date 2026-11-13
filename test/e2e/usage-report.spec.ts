import { mkdirSync } from 'node:fs';
import { expect, test, type Page } from '@playwright/test';
import { dashboardFixture, login, navigate, stubDashboard, usageSnapshot } from './dashboard-fixture.js';
import { setTheme } from './nav-helpers.js';
import { emptyUsageReport, stubUsageReport, type UsageReportStub } from './usage-report-fixture.js';

interface OpenOptions {
  /** Route stub for GET /api/usage-report (T1 owns the real endpoint). */
  stub?: UsageReportStub;
}

/** Logs in, mocks every read the Resources page makes, and opens the report. */
async function openUsageReport(page: Page, options: OpenOptions = {}): Promise<void> {
  await stubDashboard(page, dashboardFixture());
  await page.route(/\/api\/runs(?:\?.*)?$/, route => route.fulfill({ json: [] }));
  await page.route(/\/api\/observability(?:\?.*)?$/, route => route.fulfill({ json: usageSnapshot(false) }));
  await stubUsageReport(page, options.stub ?? { calls: [] });
  await login(page);
  await navigate(page, 'Tài nguyên', 'Tài nguyên & sử dụng');
  await expect(page.locator('.usage-report')).toBeVisible();
}

test('splits IN / Cache / OUT and reports a partial market total honestly', async ({ page }) => {
  await openUsageReport(page);
  const panel = page.locator('.usage-report');
  await expect(panel.locator('.ur-kpi.in .v')).toHaveText('1.6M');
  await expect(panel.locator('.ur-kpi.cache .v')).toHaveText('600K');
  await expect(panel.locator('.ur-kpi.out .v')).toHaveText('90K');
  // VI converts the stored USD at the reference rate; 4.2 USD × 25 870.
  await expect(panel.locator('.ur-kpi.cost .v')).toContainText('108.654');
  // 3 of 4 entries priced: the total must say it is incomplete.
  await expect(panel.locator('.ur-kpi.cost .n')).toContainText('Chưa đầy đủ');
  await expect(panel).toContainText('Input đã bao gồm Cache');
  await expect(panel).toContainText('không cộng Cache lần hai');
  await expect(panel.getByRole('img', { name: 'Token input, cache và output theo ngày' })).toBeVisible();
  // One gap day carries no bars: three series over six populated days.
  await expect(panel.locator('.ur-chart .b-in')).toHaveCount(6);
  await expect(panel.locator('.ur-chart .b-cache')).toHaveCount(6);
  await expect(panel.locator('.ur-chart .b-out')).toHaveCount(6);
});

test('EN shows USD and the model table keeps free, priced and unknown apart', async ({ page }) => {
  await openUsageReport(page);
  await page.getByRole('group', { name: 'Ngôn ngữ' }).getByRole('button', { name: 'EN' }).click();
  const panel = page.locator('.usage-report');
  await expect(panel.locator('.ur-kpi.cost .v')).toHaveText('$4.20');
  const models = panel.getByRole('table', { name: 'Split by model' });
  await expect(models).toContainText('gpt-6.1-sol');
  const free = models.getByRole('row').filter({ hasText: 'deepseek-v4.1-flash:free' });
  await expect(free).toContainText('$0.00');
  await expect(free.locator('td').nth(6)).toHaveText('1/1');
  const unknown = models.getByRole('row').filter({ hasText: 'qwen4-max-preview' });
  await expect(unknown.locator('td').nth(4)).toHaveText('—');
  await expect(unknown.locator('td').nth(6)).toHaveText('—');
  await expect(models).not.toContainText('NaN');
  await expect(models).not.toContainText('undefined');
});

test('a new day window re-reads the report and rescales the totals', async ({ page }) => {
  const stub: UsageReportStub = { calls: [] };
  await openUsageReport(page, { stub });
  const panel = page.locator('.usage-report');
  await expect(panel.locator('.ur-kpi.in .v')).toHaveText('1.6M');
  await page.getByRole('button', { name: '30 ngày', exact: true }).click();
  await expect.poll(() => stub.calls.at(-1)).toBe(30);
  await expect(panel.locator('.ur-kpi.in .v')).toHaveText('6.6M');
  expect(stub.calls).toContain(7);
});

test('a window switch hides the previous range while the new one loads', async ({ page }) => {
  const stub: UsageReportStub = { calls: [] };
  await openUsageReport(page, { stub });
  const panel = page.locator('.usage-report');
  await expect(panel.locator('.ur-kpi.in .v')).toHaveText('1.6M');
  let release!: () => void;
  stub.gate = new Promise<void>(resolve => { release = resolve; });
  await page.getByRole('button', { name: '30 ngày', exact: true }).click();
  // The 7-day number must not linger under a 30-day label.
  await expect(panel.locator('.ur-loading')).toContainText('Đang tải');
  await expect(panel.locator('.ur-kpi .v')).toHaveCount(0);
  release();
  await expect(panel.locator('.ur-kpi.in .v')).toHaveText('6.6M');
});

test('the header Refresh re-reads the usage report too', async ({ page }) => {
  const stub: UsageReportStub = { calls: [] };
  await openUsageReport(page, { stub });
  const before = stub.calls.length;
  await page.getByRole('button', { name: 'Làm mới', exact: true }).click();
  await expect.poll(() => stub.calls.length).toBeGreaterThan(before);
});

test('the VI display rate is editable, remembered and survives a reload', async ({ page }) => {
  await openUsageReport(page);
  const panel = page.locator('.usage-report');
  const rate = panel.getByRole('textbox', { name: 'Tỷ giá hiển thị VND trên USD' });
  await expect(rate).toHaveValue('25870');
  await rate.fill('26000');
  // 4.2 USD × 26 000 = 109 200 VND.
  await expect(panel.locator('.ur-kpi.cost .v')).toContainText('109.200');
  await expect.poll(() => page.evaluate(() => localStorage.getItem('fleet.usage.vndRate'))).toBe('26000');
  await page.reload();
  await navigate(page, 'Tài nguyên', 'Tài nguyên & sử dụng');
  await expect(page.locator('.usage-report').getByRole('textbox', { name: 'Tỷ giá hiển thị VND trên USD' })).toHaveValue('26000');
  await expect(page.locator('.usage-report .ur-kpi.cost .v')).toContainText('109.200');
});

test('an invalid rate is refused without losing the last good conversion', async ({ page }) => {
  await openUsageReport(page);
  const panel = page.locator('.usage-report');
  const rate = panel.getByRole('textbox', { name: 'Tỷ giá hiển thị VND trên USD' });
  await rate.fill('-5');
  await expect(panel.locator('.ur-fx-error')).toContainText('Nhập tỷ giá dương hợp lệ');
  // Falls back to the reference rate, still a real number.
  await expect(panel.locator('.ur-kpi.cost .v')).toContainText('108.654');
  await expect.poll(() => page.evaluate(() => localStorage.getItem('fleet.usage.vndRate'))).toBe(null);
});

test('a failed report read offers a retry and then renders the split', async ({ page }) => {
  const stub: UsageReportStub = { calls: [], fail: true };
  await openUsageReport(page, { stub });
  const panel = page.locator('.usage-report');
  const error = panel.locator('.ur-error');
  await expect(error).toHaveAttribute('role', 'alert');
  stub.fail = false;
  await error.getByRole('button', { name: 'Thử lại', exact: true }).click();
  await expect(error).toHaveCount(0);
  await expect(panel.locator('.ur-kpi.in .v')).toHaveText('1.6M');
});

test('an empty window explains how to populate the split', async ({ page }) => {
  await openUsageReport(page, { stub: { calls: [], report: emptyUsageReport(7) } });
  const panel = page.locator('.usage-report');
  await expect(panel.locator('.ur-empty')).toContainText('Chưa có mức sử dụng trong khoảng này');
  await expect(panel.locator('.ur-kpi')).toHaveCount(0);
});

for (const theme of ['light', 'dark'] as const) {
  test(`the usage report fits phone/tablet/desktop in ${theme}`, async ({ page }) => {
    await openUsageReport(page);
    await setTheme(page, theme);
    const dir = 'test-results/usage-report';
    mkdirSync(dir, { recursive: true });
    for (const width of [375, 768, 1440]) {
      await page.setViewportSize({ width, height: 1000 });
      const layout = await page.locator('.usage-report').evaluate(el => ({ document: document.documentElement.scrollWidth, viewport: innerWidth, client: el.clientWidth, scroll: el.scrollWidth }));
      expect(layout.document, JSON.stringify(layout)).toBeLessThanOrEqual(width);
      expect(layout.scroll, JSON.stringify(layout)).toBeLessThanOrEqual(layout.client + 1);
      await expect(page.locator('.usage-report .ur-kpi.cost')).toBeVisible();
      await expect(page.locator('.usage-report .ur-legend')).toBeVisible();
      await page.screenshot({ path: `${dir}/${theme}-${width}.png`, fullPage: true });
    }
  });
}
