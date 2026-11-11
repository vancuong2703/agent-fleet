import { expect, test } from '@playwright/test';
import { dashboardFixture, login, stubDashboard } from './dashboard-fixture.js';
import { openAgents } from './nav-helpers.js';

test('nav opens Agent CLI with 5 cards while Dashboard keeps only the overview panels', async ({ page }) => {
  const snapshot = dashboardFixture();
  snapshot.tools.push({ agent: 'dsh', title: 'DeepSeek Harness', installed: false, configuredBin: null, suggestions: [], lastCheck: null });
  await stubDashboard(page, snapshot);
  await login(page);
  await expect(page.locator('.dashboard-page .zones > .card')).toHaveCount(0);
  await expect(page.locator('.dashboard-page .row3 > .panel')).toHaveCount(6);
  await expect(page.locator('.dashboard-page')).toContainText('Token theo ngày');
  await expect(page.locator('.dashboard-page')).toContainText('Hôm nay');
  await expect(page.locator('.dashboard-page')).toContainText('Đang chạy');
  await expect(page.locator('.dashboard-page')).toContainText('Hiệu suất 7 ngày');
  await expect(page.locator('.dashboard-page')).toContainText('Việc gần đây');
  await expect(page.locator('.dashboard-page')).toContainText('Cần chú ý');
  const nav = page.getByRole('navigation', { name: 'Điều hướng chính' });
  await expect(nav.getByRole('button', { name: 'Agent CLI', exact: true })).toBeVisible();
  await nav.getByRole('button', { name: 'Agent CLI', exact: true }).click();
  await expect(page.locator('.agents-page')).toBeVisible();
  await expect(page.locator('.agents-page .zones > .card[data-tool]')).toHaveCount(5);
  for (const agent of ['codex', 'qodercli', 'agy', 'opencode', 'dsh']) {
    await expect(page.locator(`.agents-page .zones > .card[data-tool="${agent}"]`)).toBeVisible();
  }
  await expect(nav.getByRole('button', { name: 'Agent CLI', exact: true })).toHaveAttribute('aria-current', 'page');
  await expect(page.locator('.agents-page .check-all')).toBeVisible();
});

test('Details opens ToolDetail and Back returns to Agent CLI', async ({ page }) => {
  await stubDashboard(page);
  await login(page);
  await openAgents(page);
  await page.locator('.agents-page article[data-tool="codex"]').getByRole('button', { name: 'Chi tiết', exact: false }).click();
  await expect(page.locator('.tool-page')).toBeVisible();
  const nav = page.getByRole('navigation', { name: 'Điều hướng chính' });
  await expect(nav.getByRole('button', { name: 'Agent CLI', exact: true })).toHaveAttribute('aria-current', 'page');
  await page.locator('.tool-page').getByRole('button', { name: 'Agent CLI', exact: false }).click();
  await expect(page.locator('.agents-page')).toBeVisible();
  await expect(page.locator('.tool-page')).toHaveCount(0);
});