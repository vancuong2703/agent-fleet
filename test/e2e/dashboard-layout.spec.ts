import { expect, test, type Page } from '@playwright/test';
import type { AgentStats } from '../../web/src/api.js';
import type { Task, Run, TaskStatus } from '../../shared/types.js';
import { dashboardFixture, login, stubDashboard, USAGE_PLAN } from './dashboard-fixture.js';

/** Seeded tasks covering every new panel: running, queued, review, merged, failed, old. */
function seed() {
  const now = Date.now();
  const mk = (id: string, status: TaskStatus, title: string, agent: Task['agent'], createdAt: number, finishedAt: number | null): Task => ({
    id, planId: USAGE_PLAN.id, title, agent, status, branch: `fleet/${id}`, worktreePath: `C:\\fixtures\\${id}`, checkCmd: null, createdAt, finishedAt,
  });
  const tasks: Task[] = [
    mk('t-run', 'running', 'Build live sync', 'codex', now - 120_000, null),
    mk('t-queue', 'queued', 'Write release notes', 'qodercli', now - 60_000, null),
    mk('t-rev', 'review', 'Refactor quota parser', 'agy', now - 3_600_000, now - 1_800_000),
    mk('t-merged', 'merged', 'Fix context overflow', 'codex', now - 7_200_000, now - 3_600_000),
    mk('t-fail', 'failed', 'Migrate auth store', 'opencode', now - 5_400_000, now - 900_000),
    mk('t-old', 'done', 'Docs cleanup', 'qodercli', now - 2 * 86_400_000, now - 2 * 86_400_000 + 60_000),
  ];
  const run = (task: Task, overrides: Partial<Run>): Run => ({
    id: `r-${task.id}`, taskId: task.id, attempt: 1, agent: task.agent, model: null, brief: 'Synthetic brief', note: null,
    status: task.status === 'review' || task.status === 'merged' ? 'done' : task.status as Run['status'],
    pid: null, exitCode: task.status === 'failed' ? 1 : 0, startedAt: task.createdAt, endedAt: task.finishedAt,
    durationMs: task.finishedAt !== null ? 240_000 : null, checkPassed: task.status !== 'failed',
    inputTokens: null, outputTokens: null, costUsd: null, finalMessage: null, errorCategory: null, sessionId: null, ...overrides,
  });
  const runs: Run[] = tasks.map(task => run(task, task.id === 't-run' ? { model: 'gpt-5.2-codex', startedAt: now - 90_000, endedAt: null, exitCode: null, durationMs: null, checkPassed: null, inputTokens: 12_000, outputTokens: 3_000 } : task.id === 't-rev' ? { model: 'gemini-4-argon' } : {}));
  const stats: AgentStats[] = [
    { agent: 'codex', runs: 12, successRate: 0.92, avgDurationMs: 65_000, retryRate: null, mergeRate: null, costUsd: null },
    { agent: 'qodercli', runs: 7, successRate: 0.86, avgDurationMs: 90_000, retryRate: null, mergeRate: null, costUsd: null },
  ];
  const counts = {
    't-run': { files: 3, binary: 0, added: 40, removed: 5, at: now, source: 'live' },
    't-rev': { files: 2, binary: 0, added: 18, removed: 4, at: now, source: 'live' },
    't-fail': { files: 5, binary: 0, added: 61, removed: 12, at: now, source: 'snapshot' },
    't-merged': { files: 4, binary: 0, added: 33, removed: 9, at: now, source: 'snapshot' },
  };
  return { tasks, runs, stats, counts };
}

async function stubSeeded(page: Page) {
  const { tasks, runs, stats, counts } = seed();
  await stubDashboard(page);
  await page.route('**/api/plans', route => route.fulfill({ json: [USAGE_PLAN] }));
  await page.route(/\/api\/tasks(?:\?.*)?$/, route => route.fulfill({ json: tasks }));
  await page.route(/\/api\/runs(?:\?.*)?$/, route => route.fulfill({ json: runs }));
  await page.route(/\/api\/stats(?:\?.*)?$/, route => route.fulfill({ json: stats }));
  await page.route('**/api/tasks/file-counts', route => route.fulfill({ json: { counts } }));
  await page.route(/\/api\/tasks\/t-[a-z]+\/runs$/, route => {
    const id = /\/api\/tasks\/(t-[a-z]+)\/runs/.exec(route.request().url())![1];
    return route.fulfill({ json: runs.filter(entry => entry.taskId === id) });
  });
  await page.route(/\/api\/runs\/r-t-[a-z]+\/events(?:\?.*)?$/, route => route.fulfill({ json: [] }));
  await page.route(/\/api\/tasks\/t-[a-z]+\/diff$/, route => route.fulfill({ json: { files: [], patch: '' } }));
  return { tasks, runs, stats, counts };
}

test('dashboard shows Today, Running, Performance, Recent and Attention panels with live data', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await stubSeeded(page);
  await login(page);

  const dash = page.locator('.dashboard-page');
  for (const id of ['today', 'running', 'tokens', 'perf', 'recent', 'attention']) {
    await expect(dash.locator(`[data-card-id="${id}"]`)).toBeVisible();
  }
  await expect(dash.locator('[data-card-id="today"] h4')).toContainText('Hôm nay');
  await expect(dash.locator('[data-card-id="running"] h4')).toContainText('Đang chạy');
  await expect(dash.locator('[data-card-id="perf"] h4')).toContainText('Hiệu suất 7 ngày');
  await expect(dash.locator('[data-card-id="recent"] h4')).toContainText('Việc gần đây');
  await expect(dash.locator('[data-card-id="attention"] h4')).toContainText('Cần chú ý');

  // Today KPIs: 5 tasks created today, 1 running, 1 review, 1 merged, 1 failed, 14 files.
  const today = dash.locator('[data-card-id="today"]');
  await expect(today.locator('.dkpi-hero b')).toHaveText('5');
  const cells = today.locator('.dkpi');
  await expect(cells.nth(0)).toContainText('1');
  await expect(cells.nth(1)).toContainText('1');
  await expect(cells.nth(2)).toContainText('1');
  await expect(cells.nth(3)).toContainText('1');
  await expect(cells.nth(4)).toContainText('15K');
  await expect(cells.nth(5)).toContainText('14');

  // Running list: running row first with model + file count, then the queued row.
  const running = dash.locator('[data-card-id="running"] .dash-task');
  await expect(running).toHaveCount(2);
  await expect(running.nth(0)).toContainText('Build live sync');
  await expect(running.nth(0)).toContainText('gpt-5.2-codex');
  await expect(running.nth(0)).toContainText('3 file');
  await expect(running.nth(1)).toContainText('Write release notes');

  // Performance table rows from /api/stats.
  const perfRows = dash.locator('[data-card-id="perf"] .perf-table tbody tr');
  await expect(perfRows).toHaveCount(2);
  await expect(perfRows.nth(0)).toContainText('Codex');
  await expect(perfRows.nth(0)).toContainText('92%');

  // Recent: finished tasks only, newest first, with +/- line counts.
  const recent = dash.locator('[data-card-id="recent"] .dash-task');
  await expect(recent).toHaveCount(4);
  await expect(recent.nth(0)).toContainText('Migrate auth store');
  await expect(recent.nth(0)).toContainText('+61 −12');

  // Attention: the failed task within 24h and the review backlog.
  const attention = dash.locator('[data-card-id="attention"]');
  await expect(attention).toContainText('Migrate auth store');
  await expect(attention).toContainText('việc chờ duyệt');
  await expect(attention.getByRole('button', { name: 'Mở Jobs' })).toBeVisible();
});

test('clicking a recent job opens the Jobs page with that task selected', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await stubSeeded(page);
  await login(page);
  await page.locator('.dashboard-page [data-card-id="recent"] .dash-task').first().click();
  await expect(page.locator('.jobs-page')).toBeVisible();
  await expect(page.locator('.detail-title h2')).toHaveText('Migrate auth store');
});

test('clicking a running job opens the Jobs page with that task selected', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await stubSeeded(page);
  await login(page);
  await page.locator('.dashboard-page [data-card-id="running"] .dash-task').first().click();
  await expect(page.locator('.jobs-page')).toBeVisible();
  await expect(page.locator('.detail-title h2')).toHaveText('Build live sync');
});

test('empty dashboard shows compact empty states, 100% green merged bar, and the last finished time', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const { tasks, runs } = seed();
  const finishedOnly = tasks.filter(task => task.id === 't-merged');
  await stubDashboard(page, { generatedAt: Date.now(), terminalSessions: [], tools: [] });
  await page.route(/\/api\/tasks(?:\?.*)?$/, route => route.fulfill({ json: finishedOnly }));
  await page.route(/\/api\/runs(?:\?.*)?$/, route => route.fulfill({ json: runs.filter(run => run.taskId === 't-merged') }));
  await login(page);
  const running = page.locator('.dashboard-page [data-card-id="running"]');
  await expect(running).toHaveClass(/is-idle/);
  await expect(running).toContainText('Không có việc nào đang chạy');
  await expect(running).toContainText('Lần chạy gần nhất kết thúc lúc');
  const attention = page.locator('.dashboard-page [data-card-id="attention"]');
  await expect(attention).toHaveClass(/is-compact/);
  await expect(attention).toContainText('Mọi thứ ổn');
  const today = page.locator('.dashboard-page [data-card-id="today"]');
  await expect(today.locator('.minilegend')).toContainText('1 xong');
  await expect(today.locator('.minilegend')).not.toContainText('1 việc');
  await expect(today.locator('.stackbar .sg.ok')).toHaveCount(1);
  await expect(today.locator('.stackbar .sg.plain')).toHaveCount(0);
  await expect(page.locator('.topbar .crumb')).toBeHidden();
});

for (const width of [375, 768, 1440]) {
  test(`dashboard layout has no horizontal overflow at ${width}px`, async ({ page }) => {
    await stubSeeded(page);
    await login(page);
    await page.setViewportSize({ width, height: 900 });
    await page.evaluate(() => document.fonts.ready);
    const metrics = await page.locator('.dashboard-page').evaluate(root => ({
      viewport: innerWidth,
      document: document.documentElement.scrollWidth,
      client: root.clientWidth,
      scroll: root.scrollWidth,
    }));
    expect(metrics.document, JSON.stringify(metrics)).toBeLessThanOrEqual(width);
    expect(metrics.scroll, JSON.stringify(metrics)).toBeLessThanOrEqual(metrics.client + 1);
    // Every panel stays reachable and the quota row keeps a gap above the info rows.
    for (const id of ['today', 'running', 'tokens', 'perf', 'recent', 'attention']) {
      await expect(page.locator(`.dashboard-page [data-card-id="${id}"]`)).toBeVisible();
    }
    const gap = await page.evaluate(() => {
      const quota = document.querySelector('.dashboard-page .quota-overview')!.getBoundingClientRect();
      const row = document.querySelector('.dashboard-page .dash-row-a')!.getBoundingClientRect();
      return row.top - quota.bottom;
    });
    expect(gap).toBeGreaterThanOrEqual(12);
  });
}

test('desktop 1920x1010 keeps Dashboard outer page non-scrollable and scrolls only inside cards', async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1010 });
  await stubSeeded(page);
  await login(page);
  await page.evaluate(() => document.fonts.ready);
  const metrics = await page.locator('.dashboard-page').evaluate((root) => {
    const recent = root.querySelector('[data-card-id="recent"] .dash-scroll') as HTMLElement;
    return {
      overflowY: getComputedStyle(root).overflowY,
      pageScrollY: root.scrollHeight - root.clientHeight,
      recentOverflowY: getComputedStyle(recent).overflowY,
      scrollbarWidth: getComputedStyle(recent).scrollbarWidth,
      customScrollbarWidth: getComputedStyle(recent, '::-webkit-scrollbar').width,
    };
  });
  expect(metrics.overflowY).toBe('hidden');
  expect(metrics.pageScrollY).toBeLessThanOrEqual(1);
  expect(metrics.recentOverflowY).toBe('auto');
  // Chromium needs auto here to use the shared arrowless scrollbar renderer.
  expect(metrics.scrollbarWidth).toBe('auto');
  expect(metrics.customScrollbarWidth).toBe('6px');
});
