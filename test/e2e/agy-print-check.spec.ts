import { readFileSync } from 'node:fs';
import { expect, test } from '@playwright/test';
import { buildDashboardCheck, type CommandProbeResult } from '../../server/dashboard.js';
import { card, dashboardFixture, login, stubDashboard } from './dashboard-fixture.js';
import { openAgents, setTheme } from './nav-helpers.js';

const report = (name: string): CommandProbeResult => ({
  command: `agy -p /${name}`, kind: 'status', ok: true, exitCode: 0, stderr: '',
  stdout: readFileSync(`server/adapters/__fixtures__/agy/print-${name}-1.5.8.txt`, 'utf8'),
});

for (const theme of ['light', 'dark'] as const) {
  test(`AGY CHECK renders real print-report buckets in ${theme}`, async ({ page }, testInfo) => {
    const errors: string[] = [];
    page.on('pageerror', error => errors.push(error.message));
    const snapshot = dashboardFixture();
    const tool = snapshot.tools.find(row => row.agent === 'agy')!;
    tool.installed = true;
    tool.lastCheck = null;
    await stubDashboard(page, snapshot);
    const check = buildDashboardCheck('agy', true, [report('usage'), report('credits')], Date.now());
    await page.route('**/api/dashboard/check', route => route.fulfill({ json: { ...tool, lastCheck: check } }));
    await login(page); await openAgents(page); await setTheme(page, theme);
    await card(page, 'agy').getByRole('button', { name: /Kiểm tra Antigravity/ }).click();
    const matrix = card(page, 'agy').getByRole('table', { name: 'Hạn mức theo model' });
    await expect(matrix).toBeVisible();
    await expect(matrix.locator('.donut')).toHaveCount(6);
    for (const value of ['62%', '85%', '99%', '100%', '7%']) await expect(matrix.getByText(value, { exact: true })).toBeVisible();
    await expect(card(page, 'agy')).not.toContainText('Lệnh trạng thái chưa trả hạn mức còn lại.');
    for (const width of [375, 768, 1440]) {
      await page.setViewportSize({ width, height: 1000 });
      await card(page, 'agy').scrollIntoViewIfNeeded();
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
      await card(page, 'agy').screenshot({ path: testInfo.outputPath(`agy-${width}-${theme}.png`) });
    }
    expect(errors).toEqual([]);
  });
}
