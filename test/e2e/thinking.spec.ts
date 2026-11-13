import { expect, test } from '@playwright/test';
import { openJobs } from './jobs-fixture.js';
import { setTheme } from './nav-helpers.js';
import { login, stubDashboard } from './dashboard-fixture.js';

test('Dashboard defers Jobs and secondary pages until navigation', async ({ page }) => {
  const scripts: string[] = [];
  page.on('request', request => { if (request.resourceType() === 'script') scripts.push(new URL(request.url()).pathname); });
  await stubDashboard(page); await login(page);
  expect(scripts.some(file => /\/(?:Jobs|TaskComposer|Resources|Compare)-/.test(file))).toBe(false);
  await page.getByRole('button', { name: 'Công việc', exact: true }).click();
  await expect(page.locator('.jobs-page')).toBeVisible();
  expect(scripts.some(file => /\/Jobs-/.test(file))).toBe(true);
});

for (const theme of ['light', 'dark'] as const) {
  test(`Jobs shows selected thinking and retry options at three widths in ${theme}`, async ({ page }, testInfo) => {
    const errors: string[] = []; page.on('pageerror', error => errors.push(error.message));
    const fixture = await openJobs(page, { width: 1440, height: 1000 }, { events: 5 });
    fixture.runs.forEach(run => { run.model = 'sample-model'; run.reasoningEffort = 'high'; });
    await page.route('**/api/runs', route => route.fulfill({ json: fixture.runs }));
    await page.route('**/api/agents/*/models**', route => route.fulfill({ json: { agent: 'qodercli', verified: true, fetchedAt: Date.now(), defaultModel: 'sample-model', models: [{ id: 'sample-model', label: 'Sample', pinned: false, hidden: false, manualRates: {}, calibrated: [], tokens7d: null }] } }));
    await page.route('**/api/agents/*/reasoning**', route => route.fulfill({ json: { levels: ['low', 'high'], current: 'low', source: 'fixture' } }));
    await page.reload();
    await page.getByRole('button', { name: 'Jobs', exact: true }).click();
    await expect(page.locator('.job-thinking').first()).toContainText('thinking high');
    for (const width of [375, 768, 1440]) {
      await page.setViewportSize({ width, height: 1000 }); await setTheme(page, theme);
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
      await page.screenshot({ path: testInfo.outputPath(`jobs-thinking-${width}-${theme}.png`) });
    }
    await page.locator('[data-task-id="t-lay-101"] .task-row').click();
    const retry = page.getByRole('button', { name: /Retry|Try again/ }).first();
    await retry.click();
    const picker = page.getByLabel('Thinking level', { exact: true });
    await expect(picker).toHaveValue('high');
    await picker.selectOption('low');
    let sent: unknown;
    await page.route('**/api/tasks/t-lay-101/retry', route => { sent = route.request().postDataJSON(); return route.fulfill({ json: fixture.runs[1] }); });
    await page.getByRole('button', { name: 'Chạy lại agent', exact: true }).click();
    await expect.poll(() => sent).toMatchObject({ model: 'sample-model', reasoningEffort: 'low' });
    expect(errors).toEqual([]);
  });
}
