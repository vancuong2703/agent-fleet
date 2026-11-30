import { expect, test } from '@playwright/test';
import type { ObservabilitySnapshot } from '../../shared/observability.js';
import type { FleetStatusResponse } from '../../shared/status.js';
import { dashboardFixture, login, stubDashboard } from './dashboard-fixture.js';
import { setTheme } from './nav-helpers.js';

function statusFixture(): FleetStatusResponse {
  return {
    generatedAt: Date.now(),
    startupCheck: {
      state: 'done',
      startedAt: Date.now() - 2_000,
      finishedAt: Date.now() - 500,
      checkedAgents: ['codex', 'agy'],
      refreshedModels: ['codex'],
    },
    session: {
      startedAt: Date.now() - 60_000,
      uptimeMs: 60_000,
      runCount: 3,
      activeRunCount: 1,
      completedRunCount: 2,
      inputTokens: 120_000,
      cachedInputTokens: 30_000,
      outputTokens: 25_000,
      reasoningTokens: 5_000,
      totalTokens: 145_000,
      tokensPerRun: 48_333,
      byAgent: [
        {
          agent: 'codex',
          runCount: 2,
          activeRunCount: 1,
          inputTokens: 100_000,
          cachedInputTokens: 25_000,
          outputTokens: 20_000,
          reasoningTokens: 5_000,
          totalTokens: 120_000,
        },
        {
          agent: 'agy',
          runCount: 1,
          activeRunCount: 0,
          inputTokens: 20_000,
          cachedInputTokens: 5_000,
          outputTokens: 5_000,
          reasoningTokens: null,
          totalTokens: 25_000,
        },
      ],
      byModel: [
        {
          agent: 'codex',
          model: 'gpt-5.4',
          runCount: 2,
          inputTokens: 100_000,
          cachedInputTokens: 25_000,
          outputTokens: 20_000,
          reasoningTokens: 5_000,
          totalTokens: 120_000,
        },
      ],
    },
    agents: [
      {
        agent: 'codex',
        title: 'Codex CLI',
        installed: true,
        status: 'ready',
        version: 'codex-cli 0.170.0',
        checkedAt: Date.now() - 1_000,
        plan: { name: 'Plus', tier: 'plus', source: 'app-server/rateLimits' },
        account: { state: 'authenticated', label: 'Plus' },
        defaultModel: 'gpt-5.4',
        currentModel: { id: 'gpt-5.4', label: 'gpt-5.4', effort: 'high' },
        quotaSummary: { remaining: 80, unit: 'percent', label: '5h', resetAt: null },
        windows: [
          {
            group: 'Codex',
            window: '5h',
            remainingPct: 80,
            resetAt: null,
            model: 'gpt-5.4',
            tokensPerPct: 20_000,
            estimatedRemainingTokens: 1_600_000,
            rateSource: 'provisional',
            samples: 1,
          },
          {
            group: 'Codex',
            window: 'week',
            remainingPct: 92,
            resetAt: null,
            model: 'gpt-5.4',
            tokensPerPct: 50_000,
            estimatedRemainingTokens: 4_600_000,
            rateSource: 'calibrated',
            samples: 6,
          },
        ],
        credits: null,
        keyPools: [],
        recommendation: 'available',
        details: [{ label: 'Reset credits', value: '2 available' }],
      },
      {
        agent: 'agy',
        title: 'Antigravity',
        installed: true,
        status: 'ready',
        version: 'agy 1.5.14',
        checkedAt: Date.now() - 1_000,
        plan: { name: 'Google AI Pro', tier: 'pro', source: 'agy -p /usage' },
        account: { state: 'authenticated', label: 'Pro' },
        defaultModel: 'gemini-3-pro',
        currentModel: { id: 'gemini-3-pro', label: 'gemini-3-pro', effort: null },
        quotaSummary: { remaining: 60, unit: 'percent', label: 'Gemini Models', resetAt: null },
        windows: [
          {
            group: 'Gemini Models',
            window: '5h',
            remainingPct: 60,
            resetAt: null,
            model: 'gemini-3-pro',
            tokensPerPct: 15_000,
            estimatedRemainingTokens: 900_000,
            rateSource: 'provisional',
            samples: 2,
          },
        ],
        credits: { remaining: 0, unit: 'credits', resetAt: null, source: 'agy -p /credits', reason: null },
        keyPools: [],
        recommendation: 'available',
        details: [],
      },
      {
        agent: 'qodercli',
        title: 'Qoder CLI',
        installed: false,
        status: 'unchecked',
        version: null,
        checkedAt: null,
        plan: null,
        account: { state: 'unknown', label: null },
        defaultModel: null,
        currentModel: null,
        quotaSummary: { remaining: null, unit: null, label: null, resetAt: null },
        windows: [],
        credits: null,
        keyPools: [],
        recommendation: 'unavailable',
        details: [],
      },
      {
        agent: 'opencode',
        title: 'OpenCode',
        installed: false,
        status: 'unchecked',
        version: null,
        checkedAt: null,
        plan: null,
        account: { state: 'unknown', label: null },
        defaultModel: null,
        currentModel: null,
        quotaSummary: { remaining: null, unit: null, label: null, resetAt: null },
        windows: [],
        credits: null,
        keyPools: [],
        recommendation: 'unavailable',
        details: [],
      },
      {
        agent: 'dsh',
        title: 'DSH',
        installed: false,
        status: 'unchecked',
        version: null,
        checkedAt: null,
        plan: null,
        account: { state: 'unknown', label: null },
        defaultModel: null,
        currentModel: null,
        quotaSummary: { remaining: null, unit: null, label: null, resetAt: null },
        windows: [],
        credits: null,
        keyPools: [],
        recommendation: 'unavailable',
        details: [],
      },
    ],
  };
}

test('startup check setting persists across reload', async ({ page }) => {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));

  await login(page);
  await page.locator('.settings-trigger').click();
  const dialog = page.getByRole('dialog');
  await expect(dialog).toBeVisible();

  const toggle = page.locator('#startupCheckToggle');
  await expect(toggle).toBeVisible();
  const initialPressed = await toggle.getAttribute('aria-pressed');
  expect(initialPressed).toBe('true');

  try {
    const patchOff = page.waitForResponse(
      (res) => res.url().includes('/api/settings') && res.request().method() === 'PATCH',
    );
    await toggle.click();
    const resOff = await patchOff;
    expect(resOff.ok()).toBe(true);
    await expect(toggle).toHaveAttribute('aria-pressed', 'false');

    await page.reload();
    await expect(page.locator('.dashboard-page')).toBeVisible();
    await page.locator('.settings-trigger').click();
    await expect(page.locator('#startupCheckToggle')).toHaveAttribute('aria-pressed', 'false');

    const patchOn = page.waitForResponse(
      (res) => res.url().includes('/api/settings') && res.request().method() === 'PATCH',
    );
    await page.locator('#startupCheckToggle').click();
    const resOn = await patchOn;
    expect(resOn.ok()).toBe(true);
    await expect(page.locator('#startupCheckToggle')).toHaveAttribute('aria-pressed', 'true');
  } finally {
    await page.request.patch('/api/settings', { data: { checkOnStartup: true } }).catch(() => {});
  }
  expect(errors).toEqual([]);
});

for (const theme of ['light', 'dark'] as const) {
  test(`quota token conversion, provisional rate badge, session strip & panel render without overflow (${theme})`, async ({ page }) => {
    const errors: string[] = [];
    page.on('pageerror', (error) => errors.push(error.message));

    const snap = dashboardFixture();
    snap.startupCheck = {
      state: 'running',
      startedAt: Date.now() - 500,
      finishedAt: null,
      checkedAgents: ['codex'],
      refreshedModels: [],
    };
    const codexTool = snap.tools.find((tool) => tool.agent === 'codex')!;
    codexTool.installed = true;
    codexTool.lastCheck = {
      checkedAt: Date.now() - 1_000,
      status: 'ready',
      version: 'codex-cli 0.170.0',
      account: { state: 'authenticated', label: 'Plus', source: 'app-server/rateLimits', reason: null },
      quota: { remaining: 80, unit: 'percent', resetAt: null, source: 'app-server/rateLimits', reason: null },
      credits: { remaining: null, unit: null, resetAt: null, source: 'none', reason: null },
      plan: { name: 'Plus', tier: 'plus', source: 'app-server/rateLimits' },
      currentModel: { id: 'gpt-5.4', label: 'gpt-5.4', effort: 'high' },
      quotaWindows: [
        { group: 'Codex', window: '5h', remainingPct: 80, limit: 100, unit: 'percent', resetAt: null },
      ],
      details: [{ label: 'Reset credits', value: '2 available' }],
      probes: [],
    };
    await stubDashboard(page, snap);

    const status = statusFixture();
    await page.route('**/api/status*', (route) => route.fulfill({ json: status }));
    await page.route('**/api/agents/codex/models*', (route) =>
      route.fulfill({
        json: {
          agent: 'codex',
          defaultModel: 'gpt-5.4',
          verified: true,
          fetchedAt: Date.now(),
          models: [
            {
              id: 'gpt-5.4',
              label: 'gpt-5.4',
              pinned: true,
              hidden: false,
              manualRates: {},
              calibrated: [
                { unit: 'pct5h', per1M: 50, samples: 1, enough: false, tokensPerPct: 20_000, provisional: true },
                { unit: 'pctWeek', per1M: 20, samples: 6, enough: true, tokensPerPct: 50_000, provisional: false },
              ],
              tokens7d: 50_000,
            },
          ],
        },
      }),
    );
    await page.route('**/api/observability*', async (route) => {
      const response = await route.fetch();
      const json = (await response.json()) as ObservabilitySnapshot;
      json.session = status.session;
      await route.fulfill({ response, json });
    });

    await login(page);
    await setTheme(page, theme);

    // Dashboard checks (including keeping 6 .dkpi tiles intact)
    await expect(page.locator('.startup-check-pill')).toBeVisible();
    await expect(page.locator('.dkpi-grid .dkpi')).toHaveCount(6);
    const sessionStrip = page.getByTestId('session-strip');
    await expect(sessionStrip).toBeVisible();
    await expect(sessionStrip).toContainText('145');

    const codexTile = page.locator('.quota-overview .quota-tile').filter({ hasText: 'Codex' });
    await expect(codexTile).toContainText('1.6M');

    for (const width of [375, 768, 1440]) {
      await page.setViewportSize({ width, height: 900 });
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
    }

    // Open ToolDetail via Codex tile -> verify per-window % -> token conversion & ModelManager badge
    await page.setViewportSize({ width: 1440, height: 900 });
    await codexTile.click();
    const toolPage = page.locator('[data-page="tool"]');
    await expect(toolPage).toBeVisible();
    await expect(toolPage.locator('.tool-quota-windows')).toContainText('20k tok');
    await expect(toolPage.locator('.tool-quota-windows')).toContainText('1.6M');
    await expect(toolPage.locator('.tool-quota-windows .model-conv-tag.is-provisional')).toBeVisible();
    await expect(toolPage.locator('.tool-source-badge.is-server')).toBeVisible();
    await expect(toolPage.locator('.model-pct-conv').first()).toContainText('1%');

    for (const width of [375, 768, 1440]) {
      await page.setViewportSize({ width, height: 900 });
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
    }

    // Open Resources & verify standalone session usage panel & existing KPI panels
    await page.keyboard.press('Control+k');
    await expect(page.getByRole('dialog', { name: 'Ô lệnh nhanh' })).toBeVisible();
    await page.getByRole('combobox', { name: 'Tìm lệnh' }).fill('Tài nguyên');
    await page.keyboard.press('Enter');
    const usagePage = page.locator('[data-page="usage"]');
    await expect(usagePage).toBeVisible();
    await expect(usagePage.locator('.kpis .panel')).toHaveCount(3);
    const sessionPanel = page.getByTestId('session-usage-panel');
    await expect(sessionPanel).toBeVisible();
    await expect(sessionPanel).toContainText('145');
    await expect(sessionPanel).toContainText('gpt-5.4');

    for (const width of [375, 768, 1440]) {
      await page.setViewportSize({ width, height: 900 });
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
    }

    expect(errors).toEqual([]);
  });
}
