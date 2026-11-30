import { mkdirSync } from 'node:fs';
import { expect, test, type Page } from '@playwright/test';
import { dashboardFixture, login, navigate, stubDashboard, usageSnapshot } from './dashboard-fixture.js';
import { setTheme } from './nav-helpers.js';
import { emptyUsageReport, stubUsageReport, usageReportDays, type UsageReportStub } from './usage-report-fixture.js';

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

test('opens compact at 1920x1010 with model details collapsed and neutral pill metrics', async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1010 });
  const report = usageReportDays(7);
  report.byAgent = ['agy', 'codex', 'dsh', 'opencode', 'qodercli'].map(agent => ({ ...report.byAgent[0], agent: agent as typeof report.byAgent[0]['agent'] }));
  report.byModel = Array.from({ length: 30 }, (_, index) => ({ ...report.byModel[0], model: `model-${index}` }));
  await openUsageReport(page, { stub: { calls: [], report } });
  const panel = page.locator('.usage-report');
  await expect(panel.locator('.ur-head')).toHaveCount(0);
  const details = panel.locator('.ur-model-details');
  await expect(details).not.toHaveAttribute('open', '');
  await expect(panel.getByRole('table', { name: 'Chia theo model' })).toBeHidden();
  const layout = await page.locator('[data-page="usage"]').evaluate(el => ({ client: el.clientHeight, scroll: el.scrollHeight, width: el.clientWidth }));
  expect(layout.width).toBeGreaterThan(1600);
  expect(layout.scroll).toBeLessThanOrEqual(layout.client + 1);
  const pill = await panel.locator('.ur-kpi.in').evaluate(el => { const s = getComputedStyle(el); return { radius: parseFloat(s.borderTopLeftRadius), height: el.clientHeight, left: s.borderLeftColor, right: s.borderRightColor, leftWidth: s.borderLeftWidth, rightWidth: s.borderRightWidth }; });
  expect(pill.radius).toBeGreaterThanOrEqual(8);
  expect(pill.radius).toBeLessThanOrEqual(20);
  expect(pill.left).toBe(pill.right); expect(pill.leftWidth).toBe(pill.rightWidth);
  await details.locator('summary').click();
  await expect(panel.getByRole('table', { name: 'Chia theo model' })).toBeVisible();
  await details.locator('summary').click();
  await expect(panel.getByRole('table', { name: 'Chia theo model' })).toBeHidden();
  await expect(page.locator('.usage-kpis .energy-bar')).toHaveCount(0);
  await expect(page.locator('.usage-kpis .ur-qoder-status')).toBeVisible();
  await panel.locator('.ur-chart .ur-day-group.is-interactive').first().hover();
  await expect(panel.locator('.ur-day-detail')).toContainText('07/11');
  const chartBottomGap = await panel.locator('.ur-daily').evaluate((daily) => {
    const chart = daily.querySelector('.ur-chart')!;
    return Math.round(daily.getBoundingClientRect().bottom - chart.getBoundingClientRect().bottom);
  });
  expect(chartBottomGap).toBeLessThanOrEqual(8);
  for (const theme of ['light', 'dark'] as const) {
    await setTheme(page, theme);
    await page.screenshot({ path: `.tmp/usage-layout-qa/compact-1920-${theme}.png`, fullPage: true });
    const fit = await page.locator('[data-page="usage"]').evaluate(el => el.scrollHeight <= el.clientHeight + 1);
    expect(fit).toBe(true);
  }
});

test('splits IN / Cache / OUT and reports a partial market total honestly', async ({ page }) => {
  await openUsageReport(page);
  const panel = page.locator('.usage-report');
  await expect(panel.locator('.ur-kpi.in .v')).toHaveText('1.1M');
  await expect(panel.locator('.ur-kpi.cache .v')).toHaveText('600K');
  await expect(panel.locator('.ur-kpi.out .v')).toHaveText('90K');
  // VI converts the stored USD at the reference rate; 4.2 USD × 25 870.
  await expect(panel.locator('.ur-kpi.cost .v')).toContainText('108.654');
  // 3 of 4 entries priced: the total must say it is incomplete.
  await expect(panel.locator('.ur-kpi.cost .n')).toContainText('Chưa đầy đủ');
  await expect(panel).not.toContainText('Input đã bao gồm Cache');
  await expect(panel).toContainText('Input (không Cache)');
  await expect(panel.getByRole('img', { name: 'Token input, cache và output theo ngày' })).toBeVisible();
  // One gap day carries no bars: three series over six populated days.
  await expect(panel.locator('.ur-chart .b-in')).toHaveCount(6);
  await expect(panel.locator('.ur-chart .b-cache')).toHaveCount(6);
  await expect(panel.locator('.ur-chart .b-out')).toHaveCount(6);
});

test('EN shows USD and the model table keeps free, priced and unknown apart', async ({ page }) => {
  await openUsageReport(page);
  await page.locator('.appearance-trigger').click();
  await page.getByRole('group', { name: 'Ngôn ngữ' }).getByRole('button', { name: 'EN' }).click();
  await page.keyboard.press('Escape');
  const panel = page.locator('.usage-report');
  await expect(panel.locator('.ur-kpi.cost .v')).toHaveText('$4.20');
  await expect(panel.locator('.ur-summary-count')).toHaveText('3 models');
  await panel.locator('.ur-model-details > summary').click();
  const models = panel.getByRole('table', { name: 'Split by model' });
  await expect(models).toContainText('gpt-6.1-sol');
  const free = models.getByRole('row').filter({ hasText: 'deepseek-v4.1-flash:free' });
  await expect(free.locator('td').nth(4)).toHaveText('$0.30');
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
  await expect(panel.locator('.ur-kpi.in .v')).toHaveText('1.1M');
  await page.getByRole('button', { name: '30 ngày', exact: true }).click();
  await expect.poll(() => stub.calls.at(-1)).toBe(30);
  await expect(panel.locator('.ur-kpi.in .v')).toHaveText('4.2M');
  expect(stub.calls).toContain(7);
});

test('a window switch hides the previous range while the new one loads', async ({ page }) => {
  const stub: UsageReportStub = { calls: [] };
  await openUsageReport(page, { stub });
  const panel = page.locator('.usage-report');
  await expect(panel.locator('.ur-kpi.in .v')).toHaveText('1.1M');
  let release!: () => void;
  stub.gate = new Promise<void>(resolve => { release = resolve; });
  await page.getByRole('button', { name: '30 ngày', exact: true }).click();
  // The 7-day number must not linger under a 30-day label.
  await expect(panel.locator('.ur-loading')).toContainText('Đang tải');
  await expect(panel.locator('.ur-kpi .v')).toHaveCount(0);
  release();
  await expect(panel.locator('.ur-kpi.in .v')).toHaveText('4.2M');
});

test('the header Refresh re-reads the usage report too', async ({ page }) => {
  const stub: UsageReportStub = { calls: [] };
  await openUsageReport(page, { stub });
  const before = stub.calls.length;
  await page.getByRole('button', { name: 'Làm mới', exact: true }).click();
  await expect.poll(() => stub.calls.length).toBeGreaterThan(before);
});

test('updating the same model usage row refreshes the report live', async ({ page }) => {
  let send: ((message: string) => void) | undefined;
  await page.routeWebSocket('**/ws', socket => { send = message => socket.send(message); });
  const stub: UsageReportStub = { calls: [] };
  await openUsageReport(page, { stub });
  await expect(page.locator('.ur-kpi.in .v')).toHaveText('1.1M');
  await expect.poll(() => Boolean(send)).toBe(true);
  const row = { runId: 'r-live-usage', taskId: 't-live-usage', agent: 'opencode',
    model: 'route/free', provider: 'pool', day: '2026-11-13', inputTokens: 350000,
    cachedInputTokens: 100000, outputTokens: 0, reasoningTokens: null,
    tokenSource: 'reported', credits: null, billable: false, creditSource: null, updatedAt: 1 };
  stub.report = usageReportDays(7);
  stub.report.totals.tokens.input = 2000000;
  send!(JSON.stringify({ type: 'modelUsage', taskId: row.taskId, row }));
  await expect(page.locator('.ur-kpi.in .v')).toHaveText('1.4M');
  stub.report.totals.tokens.input = 3000000;
  send!(JSON.stringify({ type: 'modelUsage', taskId: row.taskId, row: { ...row, inputTokens: 1350000, updatedAt: 2 } }));
  await expect(page.locator('.ur-kpi.in .v')).toHaveText('2.4M');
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
  await rate.fill('26000');
  await rate.fill('-5');
  await expect(panel.locator('.ur-fx-error')).toContainText('Nhập tỷ giá dương hợp lệ');
  await expect(panel.locator('.ur-kpi.cost .v')).toContainText('109.200');
  await expect.poll(() => page.evaluate(() => localStorage.getItem('fleet.usage.vndRate'))).toBe('26000');
});

test('export keeps the hardware snapshot and adds the selected usage report', async ({ page }) => {
  await openUsageReport(page);
  await expect(page.locator('.usage-report .ur-kpi.cost .v')).toBeVisible();
  const downloaded = page.waitForEvent('download');
  await page.getByRole('button', { name: 'Xuất báo cáo', exact: true }).click();
  const stream = await (await downloaded).createReadStream();
  if (!stream) throw new Error('Missing exported report stream');
  let content = ''; for await (const chunk of stream) content += chunk.toString();
  const report = JSON.parse(content);
  expect(report.resource).toBeDefined();
  expect(report.usageReport.days).toBe(7);
  expect(report.usageReport.totals.tokens.cached).toBe(600000);
  expect(report.usageReport.totals.cost.marketUsd).toBe(4.2);
  expect(content).not.toMatch(/eyJ|sk-[A-Za-z0-9]/);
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
  await expect(panel.locator('.ur-kpi.in .v')).toHaveText('1.1M');
});

test('an empty window explains how to populate the split', async ({ page }) => {
  await openUsageReport(page, { stub: { calls: [], report: emptyUsageReport(7) } });
  const panel = page.locator('.usage-report');
  await expect(panel.locator('.ur-empty')).toContainText('Chưa có mức sử dụng trong khoảng này');
  await expect(panel.locator('.ur-kpi')).toHaveCount(0);
});

test('daily breakdown expands newest-first, filters active days, and drills down into per-day models', async ({ page }) => {
  const report = usageReportDays(7);
  // Populate per-day model and agent breakdowns on the latest day (2026-11-13).
  const latest = report.daily[report.daily.length - 1]!;
  latest.byAgent = [
    { agent: 'codex', runs: 1, tokens: { input: 200_000, cached: 50_000, output: 7_000, total: 207_000, uncachedInput: 150_000 }, cost: { marketUsd: 0.45, pricedEntries: 1, totalEntries: 1 } },
  ];
  latest.byModel = [
    { agent: 'codex', provider: 'openai', model: 'gpt-6.1-sol', runs: 1, tokens: { input: 200_000, cached: 50_000, output: 7_000, total: 207_000, uncachedInput: 150_000 }, cost: { marketUsd: 0.45, pricedEntries: 1, totalEntries: 1 } },
    { agent: 'opencode', provider: 'tokenharbor', model: 'deepseek-v4.1-flash:free', runs: 1, tokens: { input: 70_000, cached: 40_000, output: 4_000, total: 74_000, uncachedInput: 30_000 }, cost: { marketUsd: 0.15, pricedEntries: 1, totalEntries: 1 } },
  ];

  await openUsageReport(page, { stub: { calls: [], report } });
  const panel = page.locator('.usage-report');
  const dailyDetails = panel.locator('.ur-daily-details');
  await expect(dailyDetails).not.toHaveAttribute('open', '');
  await expect(dailyDetails.locator('.ur-daily-count')).toHaveText('6/7 ngày');

  await dailyDetails.locator('> summary').click();
  const dailyTable = panel.getByRole('table', { name: 'Thống kê chi tiết theo ngày' });
  await expect(dailyTable).toBeVisible();
  // Active-only filter hides the 1 empty gap day (6 active days visible, newest first).
  await expect(dailyTable.locator('tbody > tr')).toHaveCount(6);
  await expect(dailyTable.locator('tbody > tr').first()).toContainText('13/11/2026');

  // Switch to all 7 days: gap day (08/11/2026) appears.
  await dailyDetails.getByRole('button', { name: 'Tất cả 7 ngày', exact: true }).click();
  await expect(dailyTable.locator('tbody > tr')).toHaveCount(7);
  await expect(dailyTable).toContainText('08/11/2026');

  // Expand per-day model breakdown for 13/11/2026.
  await dailyTable.getByRole('button', { name: 'Xem chi tiết ngày 13/11/2026' }).click();
  const subTable = dailyTable.getByRole('table', { name: 'Chi tiết model ngày 13/11/2026' });
  await expect(subTable).toBeVisible();
  await expect(subTable).toContainText('gpt-6.1-sol');
  await expect(subTable).toContainText('deepseek-v4.1-flash:free');
});

for (const theme of ['light', 'dark'] as const) {
  test(`the usage report fits phone/tablet/desktop in ${theme}`, async ({ page }) => {
    await openUsageReport(page);
    await setTheme(page, theme);
    const dir = 'test-results/usage-report';
    mkdirSync(dir, { recursive: true });
    for (const width of [375, 768, 1440, 1920]) {
      await page.setViewportSize({ width, height: width === 1920 ? 1010 : 1000 });
      const layout = await page.locator('.usage-report').evaluate(el => ({ document: document.documentElement.scrollWidth, viewport: innerWidth, client: el.clientWidth, scroll: el.scrollWidth }));
      expect(layout.document, JSON.stringify(layout)).toBeLessThanOrEqual(width);
      expect(layout.scroll, JSON.stringify(layout)).toBeLessThanOrEqual(layout.client + 1);
      await expect(page.locator('.usage-report .ur-kpi.cost')).toBeVisible();
      await expect(page.locator('.usage-report .ur-legend')).toBeVisible();
      await page.screenshot({ path: `${dir}/${theme}-${width}.png`, fullPage: true });
    }
  });
}
