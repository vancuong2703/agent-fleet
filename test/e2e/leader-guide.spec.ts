import { mkdirSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import path from 'node:path';
import { expect, test, type Page } from '@playwright/test';
import type {
  ConnectedClient,
  ConnectionDailyStat,
  ConnectionHistoryEntry,
} from '../../shared/connections.js';
import { setTheme } from './nav-helpers.js';

function localDayKey(ts: number): string {
  const date = new Date(ts);
  return `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, '0')}-${String(date.getDate()).padStart(2, '0')}`;
}

function formatDayShort(day: string): string {
  const [, month, date] = day.split('-');
  return month && date ? `${date}/${month}` : day;
}

const NOW = Date.now();
const YESTERDAY = NOW - 86_400_000;
const TODAY_KEY = localDayKey(NOW);
const YESTERDAY_KEY = localDayKey(YESTERDAY);

const MOCK_CLIENTS: ConnectedClient[] = [
  {
    id: 'conn-agy-1',
    toolId: 'agy',
    toolName: 'Antigravity CLI',
    pid: 12345,
    projectName: 'my-project',
    cwd: 'C:\\repos\\my-project',
    lastCommand: 'fleet connection',
    connectedAt: NOW - 60_000,
    lastSeenAt: NOW - 15_000,
    requestCount: 5,
  },
  {
    id: 'conn-codex-1',
    toolId: 'codex',
    toolName: 'Codex CLI',
    pid: 67890,
    projectName: 'agent-fleet',
    cwd: 'C:\\repos\\agent-fleet',
    lastCommand: 'fleet connection',
    connectedAt: NOW - 120_000,
    lastSeenAt: NOW - 25_000,
    requestCount: 12,
  },
];

const MOCK_HISTORY: ConnectionHistoryEntry[] = [
  {
    id: 'ch-today-1',
    toolId: 'agy',
    toolName: 'Antigravity CLI',
    pid: 12345,
    projectName: 'my-project',
    cwd: 'C:\\repos\\my-project',
    lastCommand: 'fleet connection',
    connectedAt: NOW - 60_000,
    lastSeenAt: NOW - 15_000,
    requestCount: 5,
    instanceId: 'inst-1',
  },
  {
    id: 'ch-today-2',
    toolId: 'codex',
    toolName: 'Codex CLI',
    pid: 67890,
    projectName: 'agent-fleet',
    cwd: 'C:\\repos\\agent-fleet',
    lastCommand: 'fleet connection',
    connectedAt: NOW - 120_000,
    lastSeenAt: NOW - 25_000,
    requestCount: 12,
    instanceId: 'inst-1',
  },
  {
    id: 'ch-yesterday-1',
    toolId: 'qodercli',
    toolName: 'Qoder CLI',
    pid: 4455,
    projectName: 'agent-fleet',
    cwd: 'C:\\repos\\agent-fleet',
    lastCommand: 'fleet status',
    connectedAt: YESTERDAY - 300_000,
    lastSeenAt: YESTERDAY,
    requestCount: 4,
    instanceId: 'inst-0',
  },
];

function buildMockDaily(days: number, cleared: boolean): ConnectionDailyStat[] {
  const rows: ConnectionDailyStat[] = [];
  for (let offset = -(days - 1); offset <= 0; offset += 1) {
    const d = new Date(NOW);
    d.setHours(12, 0, 0, 0);
    d.setDate(d.getDate() + offset);
    const day = localDayKey(d.getTime());
    if (!cleared && day === TODAY_KEY) {
      rows.push({
        day,
        sessions: 2,
        requests: 17,
        firstSeenAt: NOW - 120_000,
        lastSeenAt: NOW - 15_000,
        tools: [
          { toolId: 'codex', toolName: 'Codex CLI', sessions: 1, requests: 12 },
          { toolId: 'agy', toolName: 'Antigravity CLI', sessions: 1, requests: 5 },
        ],
        projects: ['my-project', 'agent-fleet'],
      });
    } else if (!cleared && day === YESTERDAY_KEY) {
      rows.push({
        day,
        sessions: 1,
        requests: 4,
        firstSeenAt: YESTERDAY - 300_000,
        lastSeenAt: YESTERDAY,
        tools: [
          { toolId: 'qodercli', toolName: 'Qoder CLI', sessions: 1, requests: 4 },
        ],
        projects: ['agent-fleet'],
      });
    } else {
      rows.push({
        day,
        sessions: 0,
        requests: 0,
        firstSeenAt: null,
        lastSeenAt: null,
        tools: [],
        projects: [],
      });
    }
  }
  return rows;
}

async function navigateToConnections(page: Page): Promise<void> {
  await page.keyboard.press('Control+k');
  await page.getByRole('combobox', { name: 'Tìm lệnh' }).fill('Công cụ kết nối');
  await page.keyboard.press('Enter');
  await expect(page.locator('.connections-page')).toBeVisible();
}

test.beforeEach(async ({ page }) => {
  let clientsState = [...MOCK_CLIENTS];
  let historyState = [...MOCK_HISTORY];
  let clearedState = false;

  await page.route('**/api/connections', async (route) => {
    await route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify(clientsState),
    });
  });

  await page.route('**/api/connections/history*', async (route) => {
    if (route.request().method() === 'DELETE') {
      clientsState = [];
      historyState = [];
      clearedState = true;
      await route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({ ok: true }),
      });
      return;
    }
    await route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify(historyState),
    });
  });

  await page.route('**/api/connections/daily*', async (route) => {
    const reqUrl = new URL(route.request().url());
    const days = Number(reqUrl.searchParams.get('days') ?? '14');
    await route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify(buildMockDaily(Number.isFinite(days) && days > 0 ? days : 14, clearedState)),
    });
  });

  const token = (await readFile(path.join(process.env.FLEET_DATA_DIR!, 'token'), 'utf8')).trim();
  await page.goto(`/auth?token=${encodeURIComponent(token)}`);
  await expect(page.locator('.connection')).toHaveAttribute('title', 'Đã kết nối');
});

test('navigates to connected tools screen and displays active tools with details', async ({ page }) => {
  await navigateToConnections(page);

  await expect(page.getByRole('heading', { name: 'Công cụ kết nối' })).toBeVisible();

  const agyCard = page.locator('.conn-card').filter({ hasText: 'Antigravity CLI' });
  await expect(agyCard).toBeVisible();
  await expect(agyCard.locator('.badge.ok')).toHaveText('Đang kết nối');
  await expect(agyCard.locator('.conn-cmd')).toHaveText('fleet connection');
  await expect(agyCard.locator('.conn-cwd')).toHaveText('C:\\repos\\my-project');
  await expect(agyCard).toContainText('PID 12345');
  await expect(agyCard).toContainText('5 lệnh');

  const codexCard = page.locator('.conn-card').filter({ hasText: 'Codex CLI' });
  await expect(codexCard).toBeVisible();
  await expect(codexCard.locator('.badge.ok')).toHaveText('Đang kết nối');
  await expect(codexCard.locator('.conn-cmd')).toHaveText('fleet connection');
  await expect(codexCard.locator('.conn-cwd')).toHaveText('C:\\repos\\agent-fleet');
  await expect(codexCard).toContainText('PID 67890');
  await expect(codexCard).toContainText('12 lệnh');
});

test('displays daily statistics, filters history by tool and day, and clears history in two steps', async ({ page }) => {
  await navigateToConnections(page);

  await expect(page.getByRole('heading', { name: 'Thống kê kết nối theo ngày' })).toBeVisible();
  await expect(page.getByRole('heading', { name: 'Lịch sử leader kết nối' })).toBeVisible();

  // Window switch to 7 days
  await page.getByRole('button', { name: '7 ngày' }).click();
  await expect(page.locator('.conn-daily-bar')).toHaveCount(7);

  // History table shows all 3 entries initially
  const historyTable = page.getByRole('table', { name: 'Lịch sử leader kết nối' });
  await expect(historyTable.locator('tbody tr')).toHaveCount(3);

  // Filter by tool chip (Codex)
  await page.getByRole('group', { name: 'Lọc theo công cụ leader' }).getByRole('button', { name: 'Codex' }).click();
  await expect(historyTable.locator('tbody tr')).toHaveCount(1);
  await expect(historyTable).toContainText('Codex CLI');

  // Reset tool filter to All
  await page.getByRole('group', { name: 'Lọc theo công cụ leader' }).getByRole('button', { name: 'Tất cả' }).click();
  await expect(historyTable.locator('tbody tr')).toHaveCount(3);

  // Filter by clicking yesterday's bar in Daily Stats
  const yesterdayShort = formatDayShort(YESTERDAY_KEY);
  await page.locator('.conn-daily-bar').filter({ hasText: yesterdayShort }).click();
  await expect(page.locator('.conn-day-badge')).toContainText(`Ngày ${yesterdayShort}`);
  await expect(historyTable.locator('tbody tr')).toHaveCount(1);
  await expect(historyTable).toContainText('Qoder CLI');

  // Clear day filter via badge
  await page.locator('.conn-day-badge').click();
  await expect(historyTable.locator('tbody tr')).toHaveCount(3);

  // 2-step Clear History
  await page.getByRole('button', { name: 'Xoá lịch sử' }).click();
  await expect(page.getByRole('button', { name: 'Xác nhận xoá' })).toBeVisible();
  await page.getByRole('button', { name: 'Xác nhận xoá' }).click();
  await expect(historyTable).toContainText('Chưa có lịch sử kết nối leader nào.');
});

for (const theme of ['light', 'dark'] as const) {
  test(`connected tools screen fits 375/768/1440 in ${theme} without horizontal overflow`, async ({ page }) => {
    await navigateToConnections(page);
    await setTheme(page, theme);

    const scratchDir = '.tmp/connections-qa';
    mkdirSync(scratchDir, { recursive: true });

    for (const width of [375, 768, 1440]) {
      await page.setViewportSize({ width, height: 1000 });
      await page.waitForTimeout(100);

      const noOverflow = await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth);
      expect(noOverflow, `Expected no horizontal overflow at width ${width}px in ${theme} theme`).toBe(true);

      const screenshotPath = `${scratchDir}/connections-${width}-${theme}.png`;
      await page.screenshot({ path: screenshotPath, fullPage: true });
    }
  });
}
