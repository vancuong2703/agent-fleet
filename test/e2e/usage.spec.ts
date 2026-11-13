import { expect, test, type Page } from '@playwright/test';
import type { DashboardSnapshot } from '../../shared/dashboard.js';
import type { ObservabilitySnapshot } from '../../shared/observability.js';
import { dashboardFixture, login, navigate, stubDashboard, USAGE_PLAN, usageRuns, usageSnapshot } from './dashboard-fixture.js';
import { setTheme } from './nav-helpers.js';
import { emptyUsageReport, usageReportDays } from './usage-report-fixture.js';

interface UsageOptions { populated?: boolean; dashboard?: DashboardSnapshot; failed?: { value: boolean }; gate?: Promise<void>; snapshot?: ObservabilitySnapshot; }
async function openUsage(page: Page, options: UsageOptions = {}) {
  const populated = options.populated ?? true;
  await stubDashboard(page, options.dashboard ?? dashboardFixture());
  const fixture = usageRuns();
  await page.route('**/api/plans', route => route.fulfill({ json: [USAGE_PLAN] }));
  await page.route(/\/api\/tasks(?:\?.*)?$/, route => route.fulfill({ json: populated ? fixture.tasks : [] }));
  await page.route(/\/api\/runs(?:\?.*)?$/, route => route.fulfill({ json: Object.values(fixture.runs).flat() }));
  await page.route(/\/api\/tasks\/[^/]+\/runs$/, route => { const id = new URL(route.request().url()).pathname.split('/')[3]; return route.fulfill({ json: fixture.runs[id] ?? [] }); });
  await page.route(/\/api\/observability(?:\?.*)?$/, async route => {
    if (options.gate) await options.gate;
    if (options.failed?.value) return route.fulfill({ status: 500, json: { message: 'Synthetic usage unavailable' } });
    return route.fulfill({ json: options.snapshot ?? usageSnapshot(populated) });
  });
  await page.route(/\/api\/stats(?:\?.*)?$/, route => {
    if (options.failed?.value) return route.fulfill({ status: 500, json: { message: 'Synthetic stats unavailable' } });
    const days = Number(new URL(route.request().url()).searchParams.get('sinceDays'));
    return route.fulfill({ json: populated ? [{ agent: 'codex', runs: days === 30 ? 4 : 2, successRate: 1, avgDurationMs: days === 30 ? 2500 : 1000, retryRate: 0, mergeRate: 1, costUsd: null }] : [] });
  });
  await page.route(url => url.pathname === '/api/usage-report', async route => {
    if (options.gate) await options.gate;
    if (options.failed?.value) return route.fulfill({ status: 500, body: 'Synthetic usage report unavailable' });
    const days = Number(new URL(route.request().url()).searchParams.get('days') ?? 7);
    return route.fulfill({ json: populated ? usageReportDays(days) : emptyUsageReport(days) });
  });
  await login(page); await navigate(page, 'Tài nguyên', 'Tài nguyên & sử dụng');
}

test('empty usage explains how to populate the report and draws no flat token line', async ({ page }) => {
  const snapshot = dashboardFixture(); snapshot.tools.forEach(tool => { tool.lastCheck = null; });
  await openUsage(page, { populated: false, dashboard: snapshot });
  const usage = page.locator('.resources-page');
  await expect(usage.locator('.usage-report .ur-empty')).toContainText('Chưa có mức sử dụng trong khoảng này');
  await expect(usage.locator('.ur-chart')).toHaveCount(0);
  await expect(usage.locator('.kpis .panel').first().locator('.kpi b')).toHaveText('—');
  await expect(usage.locator('.ur-table')).toHaveCount(0);
  await expect(usage.locator('.ur-kpi.cost')).toHaveCount(0);
  await usage.locator('.diagnostics > summary').click();
  await expect(usage.locator('.diagnostics .chart-empty.cpu')).toContainText('Chưa có mẫu CPU');
  await expect(usage.locator('.diagnostics .chart-empty.memory')).toContainText('Chưa có mẫu bộ nhớ');
});

test('usage time range filters the split report and stats but preserves current plan credits', async ({ page }) => {
  const requestedDays: string[] = [];
  page.on('request', request => { if (new URL(request.url()).pathname === '/api/stats') requestedDays.push(new URL(request.url()).searchParams.get('sinceDays') ?? ''); });
  await openUsage(page);
  const usage = page.locator('.resources-page');
  const tokenKpi = usage.locator('.ur-kpi.in .v');
  const creditKpi = usage.locator('.kpis .panel').nth(0).locator('.kpi');
  await expect(tokenKpi).toHaveText('1.1M');
  await expect(usage.locator('.ur-kpi.cache .v')).toHaveText('600K');
  await expect(usage.locator('.ur-kpi.out .v')).toHaveText('90K');
  await expect(usage.locator('.kpis .panel').nth(1).locator('.kpi b')).toHaveText('2');
  await expect(creditKpi).toContainText('1.240');
  await expect(creditKpi).not.toContainText('2.000');
  await expect(usage.getByRole('img', { name: 'Token input, cache và output theo ngày' })).toBeVisible();
  await expect(usage.locator('.ur-chart .b-in')).toHaveCount(6);
  await usage.getByRole('button', { name: '30 ngày', exact: true }).click();
  await expect(tokenKpi).toHaveText('4.2M');
  await expect(usage.locator('.kpis .panel').nth(1).locator('.kpi b')).toHaveText('4');
  await expect(usage.locator('.ur-chart .b-in')).toHaveCount(29);
  await expect(creditKpi).toContainText('1.240');
  expect(requestedDays).toContain('7'); expect(requestedDays).toContain('30');
});

test('usage follows recorded model identities and keeps free market value distinct from unknown prices', async ({ page }) => {
  const dashboard = dashboardFixture();
  dashboard.tools[1].lastCheck!.currentModel = { id: 'current-model-not-in-history', label: 'Current model not in history' };
  await openUsage(page, { dashboard });
  await page.locator('.ur-model-details > summary').click();
  const table = page.getByRole('table', { name: 'Chia theo model' });
  await expect(table).not.toContainText('current-model-not-in-history');
  const free = table.getByRole('row').filter({ hasText: 'deepseek-v4.1-flash:free' });
  await expect(free.locator('td').nth(4)).toContainText('7.761');
  const unknown = table.getByRole('row').filter({ hasText: 'qwen4-max-preview' });
  await expect(unknown.locator('td').nth(4)).toHaveText('—');
  await expect(page.locator('.kpis .panel').first()).toContainText('1.240');
  await expect(table).not.toContainText('undefined');
  await expect(table).not.toContainText('NaN');
});

test('usage diagnostics preserve reported/configured and unattributed model buckets and export the actual snapshot', async ({ page }) => {
  const snapshot = usageSnapshot();
  await openUsage(page, { snapshot });
  await page.locator('.resources-page .diagnostics > summary').click();
  const models = page.getByRole('table', { name: 'Mức sử dụng theo model' });
  await expect(models).toContainText('gpt-fixture');
  await expect(models).toContainText('qfmodel');
  await expect(models).toContainText('Chưa gán được model');
  await expect(models).toContainText('reported');
  await expect(models).toContainText('configured');
  await expect(models.locator('tbody tr')).toHaveCount(3);
  const download = page.waitForEvent('download');
  await page.getByRole('button', { name: 'Xuất báo cáo', exact: true }).click();
  const file = await download; expect(file.suggestedFilename()).toMatch(/\.json$/);
  const stream = await file.createReadStream(); if (!stream) throw new Error('Missing exported report stream');
  let text = ''; for await (const chunk of stream) text += chunk.toString();
  const report = JSON.parse(text);
  expect(report.usageByModel).toEqual(snapshot.usageByModel);
  expect(report.sampledAt).toBe(snapshot.sampledAt);
  expect(text).not.toMatch(/eyJ|sk-[A-Za-z0-9]/);
});

test('a failed report read offers retry and refreshes both usage and statistics', async ({ page }) => {
  const failed = { value: true };
  await openUsage(page, { failed });
  const error = page.locator('.resources-page .notice.error');
  await expect(error).toHaveAttribute('role', 'alert');
  await expect(error.getByRole('button', { name: 'Thử lại', exact: true })).toBeVisible();
  failed.value = false;
  await error.getByRole('button', { name: 'Thử lại', exact: true }).click();
  await expect(error).toHaveCount(0);
  await expect(page.locator('.resources-page .kpis .panel').nth(1).locator('.kpi b')).toHaveText('2');
  await expect(page.locator('.usage-report .ur-kpi.in .v')).toHaveText('1.1M');
});

test('a delayed first report remains loading until data arrives rather than claiming an empty report', async ({ page }) => {
  let release!: () => void; const gate = new Promise<void>(resolve => { release = resolve; });
  await openUsage(page, { gate, populated: false });
  await expect(page.locator('.resources-page .ur-loading')).toContainText('Đang tải mức sử dụng');
  await expect(page.locator('.resources-page')).not.toContainText('Chưa có mức sử dụng trong khoảng này');
  await expect(page.getByRole('button', { name: 'Xuất báo cáo', exact: true })).toBeDisabled();
  release();
  await expect(page.locator('.resources-page .ur-empty')).toContainText('Chưa có mức sử dụng trong khoảng này');
  await expect(page.getByRole('button', { name: 'Xuất báo cáo', exact: true })).toBeEnabled();
});

for (const theme of ['light', 'dark'] as const) {
  test(`usage empty and populated reports fit phone/tablet/desktop in ${theme}`, async ({ page }) => {
    for (const populated of [false, true]) {
    await openUsage(page, { populated }); await setTheme(page, theme);
    for (const width of [375, 768, 1440]) {
      await page.setViewportSize({ width, height: 1000 });
      const layout = await page.locator('.resources-page').evaluate(el => ({ document: document.documentElement.scrollWidth, viewport: innerWidth, client: el.clientWidth, scroll: el.scrollWidth }));
      expect(layout.document, JSON.stringify(layout)).toBeLessThanOrEqual(width);
      expect(layout.scroll, JSON.stringify(layout)).toBeLessThanOrEqual(layout.client + 1);
      if (populated) await expect(page.getByRole('table', { name: 'Chia theo agent' })).toBeVisible();
      else await expect(page.locator('.usage-report .ur-empty')).toBeVisible();
    }
    }
  });
}
