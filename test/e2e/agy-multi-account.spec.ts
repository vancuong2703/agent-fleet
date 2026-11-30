import { expect, test, type Page } from '@playwright/test';
import type { AgyAccountInfo } from '../../shared/agy-accounts.js';
import type { DashboardCheck, TerminalSessionInfo } from '../../shared/dashboard.js';
import type { Plan, Task } from '../../shared/types.js';
import { dashboardFixture, login, navigate, openTool, stubDashboard } from './dashboard-fixture.js';
import { setTheme } from './nav-helpers.js';

function makeAgyCheck(status: DashboardCheck['status'], planName: string, fiveH: number, week: number): DashboardCheck {
  return {
    checkedAt: Date.now(),
    status,
    version: '1.5.8',
    account: { state: status === 'ready' ? 'authenticated' : 'unauthenticated', label: planName, source: 'cli', reason: null },
    quota: { remaining: fiveH, unit: 'percent', resetAt: null, source: 'cli', reason: null },
    credits: { remaining: null, unit: null, resetAt: null, source: 'cli', reason: null },
    plan: { name: planName, tier: 'pro', source: 'cli' },
    quotaWindows: [
      { group: 'claude', window: '5h', remainingPct: fiveH, unit: 'percent' },
      { group: 'claude', window: 'week', remainingPct: week, unit: 'percent' },
    ],
    probes: [{ command: 'agy -p /usage', ok: true, exitCode: 0, summary: 'OK' }],
  };
}

function makeAccounts(agy2FiveH = 42): AgyAccountInfo[] {
  return [
    {
      id: 'agy',
      label: 'Primary Profile',
      windowsUser: null,
      binPath: 'C:\\Tools\\agy.cmd',
      isPrimary: true,
      userCreated: false,
      installed: true,
      enabled: true,
      lastCheck: makeAgyCheck('ready', 'Pro Primary', 88, 76),
    },
    {
      id: 'agy2',
      label: 'Secondary Profile',
      windowsUser: 'agy2_user',
      binPath: 'C:\\Users\\agy2_user\\AppData\\Local\\Programs\\agy\\agy.cmd',
      isPrimary: false,
      userCreated: true,
      installed: true,
      enabled: true,
      lastCheck: makeAgyCheck('ready', 'Pro Secondary', agy2FiveH, 64),
    },
  ];
}

const TEST_PLAN: Plan = {
  id: 'p-agy-multi',
  name: 'AGY Multi Account Repo',
  slug: 'agy-multi-account-repo',
  repoPath: 'C:\\fixtures\\agy-multi',
  baseBranch: 'main',
  createdAt: Date.now() - 10_000,
};

async function setupStubs(page: Page) {
  const snapshot = dashboardFixture();
  const agyTool = snapshot.tools.find((t) => t.agent === 'agy')!;
  agyTool.installed = true;
  agyTool.configuredBin = 'C:\\Tools\\agy.cmd';
  agyTool.lastCheck = makeAgyCheck('ready', 'Pro Primary', 88, 76);

  await stubDashboard(page, snapshot);

  let accounts = makeAccounts(42);
  let checkPayloads: Array<{ account?: string }> = [];
  let managerOpened = 0;
  let createdTasks: Array<Record<string, unknown>> = [];
  let terminalPayloads: Array<Record<string, unknown>> = [];

  await page.route('**/api/plans', (route) => route.fulfill({ json: [TEST_PLAN] }));
  await page.route('**/api/agents/*/models*', (route) =>
    route.fulfill({ json: { agent: 'agy', models: [], defaultModel: null, fetchedAt: Date.now(), source: 'cache' } }),
  );
  await page.route('**/api/agy-accounts', (route) => route.fulfill({ json: accounts }));
  await page.route('**/api/agy-accounts/check', async (route) => {
    const body = (route.request().postDataJSON() ?? {}) as { account?: string };
    checkPayloads.push(body);
    accounts = makeAccounts(91);
    await route.fulfill({ json: accounts });
  });
  await page.route('**/api/agy-accounts/open-manager', async (route) => {
    managerOpened += 1;
    await route.fulfill({ json: { ok: true } });
  });
  await page.route(/\/api\/tasks(?:\?.*)?$/, async (route) => {
    if (route.request().method() === 'POST') {
      const body = route.request().postDataJSON() as Record<string, unknown>;
      createdTasks.push(body);
      const task: Task = {
        id: 't-agy2-e2e',
        planId: String(body.planId ?? TEST_PLAN.id),
        title: String(body.title ?? 'AGY2 Task'),
        agent: 'agy',
        account: typeof body.account === 'string' ? body.account : null,
        status: 'queued',
        branch: 'fleet/t-agy2-e2e',
        worktreePath: 'C:\\fixtures\\agy-multi\\.worktrees\\t-agy2-e2e',
        checkCmd: null,
        createdAt: Date.now(),
        finishedAt: null,
      };
      await route.fulfill({ status: 201, json: task });
      return;
    }
    await route.fulfill({ json: [] });
  });
  await page.route('**/api/terminal-sessions', async (route) => {
    const body = route.request().postDataJSON() as Record<string, unknown>;
    terminalPayloads.push(body);
    const session: TerminalSessionInfo = {
      id: `term-${Date.now()}`,
      agent: 'agy',
      account: typeof body.account === 'string' ? body.account : null,
      title: body.account ? `Antigravity (${body.account})` : 'Antigravity (AGY)',
      cwd: TEST_PLAN.repoPath,
      source: 'workspace',
      planId: null,
      taskId: null,
      createdAt: Date.now(),
      connected: false,
      reconnectGraceMs: 30_000,
    };
    await route.fulfill({ status: 201, json: session });
  });

  return {
    getCheckPayloads: () => checkPayloads,
    getManagerOpened: () => managerOpened,
    getCreatedTasks: () => createdTasks,
    getTerminalPayloads: () => terminalPayloads,
  };
}

for (const theme of ['light', 'dark'] as const) {
  test(`AGY multi-account discovery, composer selection, and terminal launch in ${theme}`, async ({ page }) => {
    const errors: string[] = [];
    page.on('pageerror', (error) => errors.push(error.message));

    const tracker = await setupStubs(page);
    await login(page);
    await setTheme(page, theme);

    // 1. Agent CLI -> AGY -> Details shows both agy and agy2 with quotas, check agy2, and open manager
    await openTool(page, 'agy');
    const panel = page.locator('.agy-accounts-panel');
    await expect(panel).toBeVisible();

    const rowAgy = panel.locator('.agy-account-row[data-account="agy"]');
    const rowAgy2 = panel.locator('.agy-account-row[data-account="agy2"]');
    await expect(rowAgy).toBeVisible();
    await expect(rowAgy2).toBeVisible();
    await expect(rowAgy).toContainText('5h: 88%');
    await expect(rowAgy).toContainText('Tuần: 76%');
    await expect(rowAgy2).toContainText('5h: 42%');
    await expect(rowAgy2).toContainText('Tuần: 64%');

    await rowAgy2.getByRole('button', { name: 'Kiểm tra' }).click();
    await expect.poll(() => tracker.getCheckPayloads().length).toBe(1);
    expect(tracker.getCheckPayloads()[0]).toEqual({ account: 'agy2' });
    await expect(rowAgy2).toContainText('5h: 91%');

    await panel.getByRole('button', { name: 'Mở AGY Account Manager' }).click();
    await expect.poll(() => tracker.getManagerOpened()).toBe(1);

    for (const width of [375, 768, 1440]) {
      await page.setViewportSize({ width, height: 900 });
      await expect(panel).toBeVisible();
      const fits = await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth);
      expect(fits).toBe(true);
    }

    // 2. Open New job composer -> select agy -> #composer-agy-account has agy & agy2 (no auto) -> submit sends account: 'agy2'
    await page.setViewportSize({ width: 1440, height: 900 });
    await navigate(page, 'Công việc', 'Công việc');
    await page.getByRole('button', { name: 'Công việc mới' }).click();
    const dialog = page.getByRole('dialog');
    await expect(dialog).toBeVisible();

    await dialog.locator('#composer-agent-select').selectOption('agy');
    const accountSelect = dialog.locator('#composer-agy-account');
    await expect(accountSelect).toBeVisible();
    const optionValues = await accountSelect.locator('option').evaluateAll((opts) =>
      opts.map((opt) => (opt as HTMLOptionElement).value),
    );
    expect(optionValues).toEqual(['agy', 'agy2']);
    expect(optionValues).not.toContain('auto');

    await accountSelect.selectOption('agy2');
    await dialog.getByRole('button', { name: 'Tiếp tục' }).click();
    await dialog.locator('#composer-task-title').fill('Run on secondary AGY');
    await dialog.locator('#composer-task-brief').fill('Verify explicit agy2 account dispatch');
    await dialog.getByRole('button', { name: 'Giao việc' }).click();

    await expect.poll(() => tracker.getCreatedTasks().length).toBe(1);
    expect(tracker.getCreatedTasks()[0]).toMatchObject({
      agent: 'agy',
      account: 'agy2',
      title: 'Run on secondary AGY',
    });

    // 3. Open Terminal -> shows Antigravity (agy2) button and clicking sends { agent: 'agy', account: 'agy2' }
    await page.getByRole('navigation', { name: 'Điều hướng chính' }).getByRole('button', { name: 'Terminal', exact: true }).click();
    await expect(page.getByRole('heading', { name: 'Terminal CLI', exact: true })).toBeVisible();
    const agy2TerminalBtn = page.locator('.session-shortcuts').getByRole('button', { name: /Antigravity \(agy2\)/ });
    await expect(agy2TerminalBtn).toBeVisible();
    await agy2TerminalBtn.click();

    await expect.poll(() => tracker.getTerminalPayloads().length).toBe(1);
    expect(tracker.getTerminalPayloads()[0]).toEqual({ agent: 'agy', account: 'agy2' });

    for (const width of [375, 768, 1440]) {
      await page.setViewportSize({ width, height: 900 });
      const fits = await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth);
      expect(fits).toBe(true);
    }

    expect(errors).toEqual([]);
  });
}
