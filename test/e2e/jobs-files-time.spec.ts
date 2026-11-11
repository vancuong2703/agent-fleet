import { expect, test } from '@playwright/test';
import { openJobs } from './jobs-fixture.js';

/**
 * The Jobs list must show, on every row, when the job was handed over and how
 * long it has been running, plus the changed-file count even for rows that are
 * not selected. The running row's clock comes from one shared 1s tick.
 */
const size = { width: 1440, height: 800 };

test('every row shows a file count and a handover time', async ({ page }) => {
  await openJobs(page, size);
  await expect(page.locator('.jobs-page table.jobs thead th', { hasText: 'Time' })).toBeVisible();

  const rows = page.locator('.jobs-page .rows tr');
  await expect(rows).toHaveCount(18);

  // The Files column is filled for rows other than the selected one (the batched poll).
  const fileCells = page.locator('.jobs-page .rows tr td.job-files');
  await expect(fileCells).toHaveCount(18);
  const texts = await fileCells.allTextContents();
  expect(texts.every(text => /\d/.test(text) && text.trim() !== '—'), JSON.stringify(texts)).toBe(true);
  // At least one fixture task has binary files, shown as a small suffix.
  expect(texts.some(text => / bin$/.test(text.trim())), JSON.stringify(texts)).toBe(true);

  // The Time column's first line is the local handover clock.
  const assigned = page.locator('.jobs-page .rows tr td.job-time .job-assigned');
  await expect(assigned).toHaveCount(18);
  for (const text of await assigned.allTextContents()) expect(text).toMatch(/^(?:\d{2}\/\d{2} )?\d{2}:\d{2}$/);
});

test('the running row clock counts up while the others stay put', async ({ page }) => {
  await openJobs(page, size);
  const running = page.locator('.jobs-page .rows tr').filter({ hasText: 't-lay-100' });
  const clock = running.locator('.job-run');
  const before = (await clock.textContent())?.trim() ?? '';
  expect(before).toMatch(/^\d+s$/);
  await page.waitForTimeout(1600);
  const after = (await clock.textContent())?.trim() ?? '';
  expect(after).not.toBe(before);
  expect(after).toMatch(/^\d+s$/);

  // A queued task reads "waiting" instead of a clock.
  await expect(page.locator('.jobs-page .rows tr').filter({ hasText: 't-lay-103' }).locator('.job-run')).toHaveText('waiting');
});

test('a task file count updates from a poll without the row being selected', async ({ page }) => {
  let calls = 0;
  await openJobs(page, size, { setup: async p => {
    await p.route(/\/api\/tasks\/file-counts(?:\?.*)?$/, route => {
      calls += 1;
      return route.fulfill({ json: { counts: { 't-lay-101': { files: 7, binary: 2, added: 9, removed: 1, at: Date.now(), source: 'live' } } } });
    });
  } });
  await expect(page.locator('.jobs-page .rows tr').filter({ hasText: 't-lay-101' }).locator('.job-files')).toContainText('7 · 2 bin');
  const first = calls;
  await expect.poll(() => calls, { timeout: 15_000 }).toBeGreaterThan(first);
});