import { readFile } from 'node:fs/promises';
import path from 'node:path';
import { expect, test, type Page } from '@playwright/test';
import type { Plan, Run, StoredEvent, Task } from '../../shared/types.js';
import { referenceFixture } from './reference-fixture.js';

/**
 * The Jobs list groups jobs into one batch per plan. These tests pin the batch
 * header, the collapse memory, the filter-before-group rule and the ↑/↓ order.
 */

const NOW = Date.parse('2026-11-12T09:00:00Z');

async function stubGroupJobs(page: Page) {
  const plans: Plan[] = [
    { id: 'p-batch-new', name: 'batch-new', slug: 'batch-new', repoPath: 'C:\\fixture', baseBranch: 'main', createdAt: NOW },
    { id: 'p-batch-old', name: 'batch-old', slug: 'batch-old', repoPath: 'C:\\fixture', baseBranch: 'main', createdAt: NOW - 86_400_000 },
  ];
  const tasks: Task[] = [
    { id: 't-grp-1', planId: 'p-batch-new', title: 'New merged job', agent: 'codex', status: 'merged', branch: 'fleet/grp/1', worktreePath: 'C:\\fixture\\grp\\1', checkCmd: null, createdAt: NOW, finishedAt: NOW - 1000 },
    { id: 't-grp-2', planId: 'p-batch-new', title: 'New failed job', agent: 'qodercli', status: 'failed', branch: 'fleet/grp/2', worktreePath: 'C:\\fixture\\grp\\2', checkCmd: null, createdAt: NOW - 60_000, finishedAt: NOW - 30_000 },
    { id: 't-grp-3', planId: 'p-batch-old', title: 'Old merged job', agent: 'agy', status: 'merged', branch: 'fleet/grp/3', worktreePath: 'C:\\fixture\\grp\\3', checkCmd: null, createdAt: NOW - 3_600_000, finishedAt: NOW - 3_500_000 },
    { id: 't-grp-4', planId: 'p-deleted', title: 'Orphan review job', agent: 'opencode', status: 'review', branch: 'fleet/grp/4', worktreePath: 'C:\\fixture\\grp\\4', checkCmd: null, createdAt: NOW - 7_200_000, finishedAt: null },
  ];
  const runs: Run[] = tasks.map((task, index) => ({
    id: `r-grp-${index + 1}`, taskId: task.id, agent: task.agent, model: null, attempt: 1, brief: 'Group fixture', note: null,
    status: task.status === 'review' ? 'done' : task.status as Run['status'], pid: null, exitCode: 0, startedAt: task.createdAt,
    endedAt: task.finishedAt, durationMs: 60_000, checkPassed: null, inputTokens: 1000, outputTokens: 100,
    costUsd: null, finalMessage: null, errorCategory: null, sessionId: null,
  }));
  const events = (runId: string): StoredEvent[] => [{ runId, seq: 1, ts: NOW, event: { kind: 'message', text: `log for ${runId}` } }];
  const counts = Object.fromEntries(tasks.map(task => [task.id, { files: 1, binary: 0, added: 2, removed: 1, at: NOW, source: 'live' as const }]));
  await page.route('**/api/plans', route => route.fulfill({ json: plans }));
  await page.route(/\/api\/tasks(?:\?.*)?$/, route => route.fulfill({ json: tasks }));
  await page.route(/\/api\/runs(?:\?.*)?$/, route => route.fulfill({ json: runs }));
  await page.route(/\/api\/tasks\/t-grp-\d+\/runs$/, route => route.fulfill({ json: runs.filter(run => route.request().url().includes(run.taskId)) }));
  await page.route(/\/api\/runs\/r-grp-\d+\/events(?:\?.*)?$/, route => route.fulfill({ json: events(/r-grp-\d+/.exec(route.request().url())![0]) }));
  await page.route(/\/api\/tasks\/t-grp-\d+\/diff$/, route => route.fulfill({ json: { files: [{ path: 'src/a.ts', added: 1, removed: 0 }], patch: 'diff --git a/src/a.ts b/src/a.ts\n' } }));
  await page.route(/\/api\/tasks\/file-counts(?:\?.*)?$/, route => route.fulfill({ json: { counts } }));
  return { plans, tasks, runs };
}

async function openGroupedJobs(page: Page) {
  await page.setViewportSize({ width: 1440, height: 800 });
  await page.addInitScript(() => {
    localStorage.setItem('fleet.language', 'en');
    localStorage.setItem('fleet.theme', 'light');
    // Clear the grouping preferences once; a reload must see the saved state.
    if (!sessionStorage.getItem('fleet.e2e.groups')) {
      localStorage.removeItem('fleet.jobs.collapsedGroups');
      localStorage.removeItem('fleet.jobs.groupByPlan');
      sessionStorage.setItem('fleet.e2e.groups', '1');
    }
  });
  await referenceFixture(page);
  const fixture = await stubGroupJobs(page);
  const token = (await readFile(path.join(process.env.FLEET_DATA_DIR!, 'token'), 'utf8')).trim();
  await page.goto(`/auth?token=${encodeURIComponent(token)}`);
  await page.getByRole('button', { name: 'Jobs', exact: true }).click();
  await expect(page.locator('.jobs-page .rows tr.job-row')).toHaveCount(4);
  await expect(page.locator('.jobs-page .rows tr.job-group')).toHaveCount(3);
  return fixture;
}

test('batches follow the newest job and jobs with a deleted plan stay visible', async ({ page }) => {
  await openGroupedJobs(page);
  const names = await page.locator('.jobs-page .job-group-name').allTextContents();
  expect(names).toEqual(['batch-new', 'batch-old', 'Unknown batch']);
  const unknown = page.locator('.jobs-page .rows tr.job-group[data-plan="__unknown-plan__"]');
  await expect(unknown.locator('.job-group-toggle')).toHaveAttribute('aria-expanded', 'true');
  await expect(page.locator('.jobs-page .rows tr.job-row[data-task-id="t-grp-4"]')).toBeVisible();
  await expect(page.locator('.jobs-page .rows tr.job-group').first().locator('.job-group-summary')).toHaveText('1 merged · 1 failed');
  const border = await page.locator('.jobs-page .rows tr.job-row.grouped').first().evaluate(row => getComputedStyle((row as HTMLTableRowElement).cells[0]).borderLeftStyle);
  expect(border).toBe('solid');
});

test('collapsing a batch hides its jobs and the choice survives a reload', async ({ page }) => {
  await openGroupedJobs(page);
  await page.locator('.jobs-page .job-group-toggle').first().click();
  await expect(page.locator('.jobs-page .rows tr.job-row')).toHaveCount(2);
  await expect(page.locator('.jobs-page .job-group-toggle').first()).toHaveAttribute('aria-expanded', 'false');
  const saved = await page.evaluate(() => localStorage.getItem('fleet.jobs.collapsedGroups'));
  expect(saved).toContain('p-batch-new');

  await page.reload();
  await page.getByRole('button', { name: 'Jobs', exact: true }).click();
  await expect(page.locator('.jobs-page .rows tr.job-row')).toHaveCount(2);
  await expect(page.locator('.jobs-page .job-group-toggle').first()).toHaveAttribute('aria-expanded', 'false');
});

test('the Group by batch switch flattens the list and is remembered', async ({ page }) => {
  await openGroupedJobs(page);
  const toggle = page.locator('.jobs-page .group-toggle');
  await expect(toggle).toHaveAttribute('aria-pressed', 'true');
  await toggle.click();
  await expect(toggle).toHaveAttribute('aria-pressed', 'false');
  await expect(page.locator('.jobs-page .rows tr.job-group')).toHaveCount(0);
  await expect(page.locator('.jobs-page .rows tr.job-row')).toHaveCount(4);
  expect(await page.evaluate(() => localStorage.getItem('fleet.jobs.groupByPlan'))).toBe('0');
});

test('filtering first hides batches with no matching job', async ({ page }) => {
  await openGroupedJobs(page);
  await page.locator('.jobs-page .chip', { hasText: 'Failed' }).click();
  await expect(page.locator('.jobs-page .rows tr.job-group')).toHaveCount(1);
  await expect(page.locator('.jobs-page .job-group-name')).toHaveText('batch-new');
  await expect(page.locator('.jobs-page .rows tr.job-row')).toHaveCount(1);
  await page.locator('.jobs-page .chip', { hasText: 'All' }).click();
  const search = page.locator('.jobs-page .job-search input');
  await search.fill('t-grp-3');
  await expect(page.locator('.jobs-page .rows tr.job-group')).toHaveCount(1);
  await expect(page.locator('.jobs-page .job-group-name')).toHaveText('batch-old');
});

test('arrow keys follow the visible order of the open batches', async ({ page }) => {
  await openGroupedJobs(page);
  await page.locator('.jobs-page .rows tr.job-row').first().click();
  await expect(page.locator('.jobs-page .rows tr.sel')).toHaveAttribute('data-task-id', 't-grp-1');
  await page.keyboard.press('ArrowDown');
  await expect(page.locator('.jobs-page .rows tr.sel')).toHaveAttribute('data-task-id', 't-grp-2');
  await page.keyboard.press('ArrowDown');
  await expect(page.locator('.jobs-page .rows tr.sel')).toHaveAttribute('data-task-id', 't-grp-3');

  // Closing the first batch removes its hidden jobs from the keyboard order.
  await page.locator('.jobs-page .job-group-toggle').first().click();
  await page.keyboard.press('ArrowDown');
  await expect(page.locator('.jobs-page .rows tr.sel')).toHaveAttribute('data-task-id', 't-grp-4');
});
