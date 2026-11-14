import { readFile } from 'node:fs/promises';
import path from 'node:path';
import { expect, test, type Page } from '@playwright/test';
import type { Plan } from '../../shared/types.js';
import { setTheme } from './nav-helpers.js';

/**
 * T3: searchable workspace picker in the Terminal launch location. Every server
 * call is mocked and the terminal websocket is intercepted, so no real CLI or
 * PTY is ever started. Run with FLEET_E2E_PORT=4623.
 */

const plans: Plan[] = [
  { id: 'p-alpha', name: 'Alpha dashboard', slug: 'alpha-dashboard', repoPath: 'C:\\repos\\alpha-dashboard', baseBranch: 'main', createdAt: 1 },
  { id: 'p-beta', name: 'Kế hoạch beta', slug: 'ke-hoach-beta', repoPath: 'C:\\repos\\beta', baseBranch: 'main', createdAt: 2 },
  { id: 'p-gamma', name: 'Gamma API', slug: 'gamma-api', repoPath: 'D:\\work space\\gamma-api', baseBranch: 'main', createdAt: 3 },
  { id: 'p-shared-fe', name: 'Shared repo — frontend', slug: 'shared-frontend', repoPath: 'C:\\repos\\shared mono', baseBranch: 'main', createdAt: 4 },
  { id: 'p-shared-be', name: 'Shared repo — backend', slug: 'shared-backend', repoPath: 'C:\\repos\\shared mono', baseBranch: 'main', createdAt: 5 },
  { id: 'p-long', name: 'A very long plan name that must never overflow the picker option row even at narrow widths', slug: 'long-plan', repoPath: 'C:\\repos\\long\\nested\\deeply\\nested\\repository\\path\\that\\is\\very\\long', baseBranch: 'main', createdAt: 6 },
  { id: 'p-zeta', name: 'Zeta mobile', slug: 'zeta-mobile', repoPath: 'C:\\repos\\zeta', baseBranch: 'main', createdAt: 7 },
  { id: 'p-alpha2', name: 'Alpha backend', slug: 'alpha-backend', repoPath: 'C:\\repos\\alpha-2', baseBranch: 'main', createdAt: 8 },
];

interface LaunchBody { agent: string; planId?: string; taskId?: string }

const trigger = (page: Page) => page.getByRole('combobox', { name: 'Vị trí mở CLI' });
const listbox = (page: Page) => page.getByRole('listbox', { name: 'Vị trí mở CLI' });
const search = (page: Page) => page.getByRole('searchbox', { name: 'Tìm theo tên plan hoặc đường dẫn repo' });

async function setup(page: Page): Promise<{ launches: LaunchBody[] }> {
  const tools = ['codex', 'agy'].map(agent => ({ agent, title: agent === 'codex' ? 'Codex' : 'Antigravity (AGY)', installed: true, configuredBin: null, lastCheck: null, suggestions: [] }));
  await page.route('**/api/dashboard', route => route.fulfill({ json: { generatedAt: Date.now(), tools, terminalSessions: [] } }));
  await page.route('**/api/plans', route => route.fulfill({ json: plans }));
  await page.route(/\/api\/tasks(?:\?.*)?$/, route => route.fulfill({ json: [] }));
  await page.route(/\/api\/stats(?:\?.*)?$/, route => route.fulfill({ json: [] }));
  await page.route('**/api/dashboard/check', route => route.fulfill({ status: 500, json: { message: 'Unexpected synthetic check' } }));
  const launches: LaunchBody[] = [];
  await page.route('**/api/terminal-sessions', route => {
    const body = route.request().postDataJSON() as LaunchBody;
    launches.push(body);
    return route.fulfill({ json: { id: `session-${body.agent}-${launches.length}`, agent: body.agent, title: `${body.agent} workspace`, cwd: 'C:\\workspace', source: body.planId ? 'plan' : 'workspace', planId: body.planId ?? null, taskId: null, createdAt: Date.now(), connected: true, reconnectGraceMs: 300000 } });
  });
  await page.routeWebSocket('**/ws/terminal?**', socket => { socket.onMessage(() => {}); });
  const token = (await readFile(path.join(process.env.FLEET_DATA_DIR!, 'token'), 'utf8')).trim();
  await page.goto(`/auth?token=${encodeURIComponent(token)}`);
  await page.getByRole('button', { name: 'Terminal', exact: true }).click();
  await expect(page.locator('[data-page="terminal"]')).toBeVisible();
  return { launches };
}

test('replaces the native select with a searchable combobox', async ({ page }) => {
  await setup(page);
  await expect(page.locator('.session-picker select')).toHaveCount(0);
  await expect(trigger(page)).toBeVisible();
  await expect(trigger(page)).toContainText('Không gian riêng của công cụ');
  await trigger(page).click();
  await expect(listbox(page)).toBeVisible();
  await expect(trigger(page)).toHaveAttribute('aria-expanded', 'true');
  const options = listbox(page).getByRole('option');
  await expect(options).toHaveCount(plans.length + 1);
  await expect(options.first()).toHaveAttribute('aria-selected', 'true');
  await expect(options.first()).toContainText('Không gian riêng của công cụ');
  await expect(search(page)).toBeFocused();
  await expect(options.filter({ hasText: 'Shared repo' })).toHaveCount(2);
  await expect(options.last()).toContainText('Zeta mobile');
});

test('searches by name and repo path, diacritic-insensitive, with a no-results state', async ({ page }) => {
  await setup(page);
  await trigger(page).click();
  const options = listbox(page).getByRole('option');
  await search(page).fill('gamma');
  await expect(options).toHaveCount(1);
  await expect(options.first()).toContainText('Gamma API');
  await search(page).fill('work space');
  await expect(options).toHaveCount(1);
  await expect(options.first()).toContainText('Gamma API');
  await search(page).fill('ke hoach');
  await expect(options).toHaveCount(1);
  await expect(options.first()).toContainText('Kế hoạch beta');
  await search(page).fill('shared mono');
  await expect(options).toHaveCount(2);
  await search(page).fill('zzz-khong-co');
  await expect(options).toHaveCount(0);
  await expect(page.locator('.wp-empty-title')).toContainText('Không tìm thấy kết quả cho “zzz-khong-co”');
  await expect(search(page)).not.toHaveAttribute('aria-activedescendant', /.+/);
  await page.getByRole('button', { name: 'Xoá tìm kiếm' }).click();
  await expect(options).toHaveCount(plans.length + 1);
});

test('keyboard navigation selects a plan, returns focus, and launch keeps the planId', async ({ page }) => {
  const { launches } = await setup(page);
  await trigger(page).click();
  const options = listbox(page).getByRole('option');
  const activeText = async () => {
    const id = await search(page).getAttribute('aria-activedescendant');
    expect(id).toBeTruthy();
    return page.locator(`[id="${id}"]`).innerText();
  };
  expect(await activeText()).toContain('Không gian riêng của công cụ');
  await page.keyboard.press('ArrowDown');
  expect(await activeText()).toContain('A very long plan name');
  await expect(options.nth(1)).toHaveClass(/is-active/);
  await page.keyboard.press('End');
  expect(await activeText()).toContain('Zeta mobile');
  await page.keyboard.press('Home');
  expect(await activeText()).toContain('Không gian riêng của công cụ');
  await page.keyboard.press('ArrowUp');
  expect(await activeText()).toContain('Không gian riêng của công cụ');
  await search(page).fill('Kế hoạch');
  await page.keyboard.press('Enter');
  await expect(listbox(page)).toBeHidden();
  await expect(trigger(page)).toBeFocused();
  await expect(trigger(page)).toContainText('Kế hoạch beta');
  await expect(trigger(page)).toContainText('C:\\repos\\beta');
  await page.getByRole('button', { name: 'Mở Codex', exact: true }).click();
  await expect.poll(() => launches.length).toBe(1);
  expect(launches[0]).toMatchObject({ agent: 'codex', planId: 'p-beta' });
  await page.getByRole('button', { name: 'Phiên mới', exact: true }).click();
  await trigger(page).click();
  await expect(listbox(page)).toBeVisible();
  const selected = listbox(page).getByRole('option', { selected: true });
  await expect(selected).toHaveCount(1);
  await expect(selected).toContainText('Kế hoạch beta');
  await expect(selected.locator('.wp-check')).toBeVisible();
  expect(await activeText()).toContain('Kế hoạch beta');
});

test('Escape and outside click close the picker without changing the selection', async ({ page }) => {
  const { launches } = await setup(page);
  await trigger(page).click();
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('Escape');
  await expect(listbox(page)).toBeHidden();
  await expect(trigger(page)).toBeFocused();
  await expect(trigger(page)).toContainText('Không gian riêng của công cụ');
  await trigger(page).click();
  await expect(listbox(page)).toBeVisible();
  await page.locator('.terminal-top .title').click();
  await expect(listbox(page)).toBeHidden();
  await expect(trigger(page)).toContainText('Không gian riêng của công cụ');
  await page.getByRole('button', { name: 'Mở Codex', exact: true }).click();
  await expect.poll(() => launches.length).toBe(1);
  expect(launches[0].planId).toBeUndefined();
});

test('long names and paths ellipsize without horizontal overflow at 375px', async ({ page }) => {
  await setup(page);
  await page.setViewportSize({ width: 375, height: 740 });
  await trigger(page).click();
  await expect(listbox(page)).toBeVisible();
  const metrics = await page.evaluate(() => {
    const pop = document.querySelector('.wp-pop')!.getBoundingClientRect();
    const rows = [...document.querySelectorAll('.wp-option')];
    const outside = rows.filter(row => {
      const box = row.getBoundingClientRect();
      return box.right > pop.right + 1 || box.left < pop.left - 1;
    }).length;
    const longName = [...document.querySelectorAll('.wp-option-name')].find(el => el.textContent!.startsWith('A very long'))!;
    return { right: pop.right, innerWidth, outside, truncated: longName.scrollWidth > longName.clientWidth, hscroll: document.documentElement.scrollWidth > innerWidth };
  });
  expect(metrics.outside).toBe(0);
  expect(metrics.truncated).toBe(true);
  expect(metrics.right).toBeLessThanOrEqual(metrics.innerWidth);
  expect(metrics.hscroll).toBe(false);
  await search(page).fill('very long');
  await page.keyboard.press('Enter');
  await expect(trigger(page)).toContainText('A very long plan name');
  const after = await page.evaluate(() => ({ hscroll: document.documentElement.scrollWidth > innerWidth, triggerRight: document.querySelector('.wp-trigger')!.getBoundingClientRect().right, innerWidth }));
  expect(after.hscroll).toBe(false);
  expect(after.triggerRight).toBeLessThanOrEqual(after.innerWidth);
});

test('the option list is bounded and scrolls to the last option', async ({ page }) => {
  await setup(page);
  await trigger(page).click();
  const scroll = await page.evaluate(() => {
    const list = document.querySelector('.wp-list')!;
    const style = getComputedStyle(list);
    return { scrollHeight: list.scrollHeight, clientHeight: list.clientHeight, maxHeight: style.maxHeight, scrollbarWidth: style.scrollbarWidth, scrollbarColor: style.scrollbarColor,
      customWidth: getComputedStyle(list, '::-webkit-scrollbar').width };
  });
  expect(scroll.scrollHeight).toBeGreaterThan(scroll.clientHeight);
  expect(scroll.maxHeight).toBe('300px');
  // WebView2 needs standard properties reset to honor arrowless custom scrollbars.
  expect(scroll.scrollbarWidth).toBe('auto');
  expect(scroll.scrollbarColor).toBe('auto');
  expect(scroll.customWidth).toBe('6px');
  await page.keyboard.press('End');
  const scrolled = await page.evaluate(() => {
    const list = document.querySelector('.wp-list')!;
    const options = document.querySelectorAll('.wp-option');
    const last = options[options.length - 1].getBoundingClientRect();
    return { top: list.scrollTop, lastVisible: last.top >= list.getBoundingClientRect().top && last.bottom <= list.getBoundingClientRect().bottom + 1 };
  });
  expect(scrolled.top).toBeGreaterThan(0);
  expect(scrolled.lastVisible).toBe(true);
});

test('English labels cover trigger, search, groups and empty state', async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem('fleet.language', 'en'));
  await setup(page);
  const enTrigger = page.getByRole('combobox', { name: 'CLI location' });
  await expect(enTrigger).toContainText('Tool workspace');
  await enTrigger.click();
  const enSearch = page.getByRole('searchbox', { name: 'Search by plan name or repo path' });
  await expect(enSearch).toHaveAttribute('placeholder', 'Search plans or paths…');
  await expect(page.locator('.wp-group').first()).toHaveText('Default');
  await expect(page.locator('.wp-group').nth(1)).toContainText(`Plans · ${plans.length}`);
  await enSearch.fill('zzz');
  await expect(page.locator('.wp-empty-title')).toContainText('No matches for “zzz”');
  await expect(page.locator('.wp-footer')).toContainText('navigate');
  await page.keyboard.press('Escape');
  await expect(enTrigger).toBeFocused();
});

test('screenshots at 375/768/1440 across light and dark themes', async ({ page }) => {
  const errors: string[] = [];
  page.on('pageerror', error => errors.push(String(error)));
  await setup(page);
  for (const width of [375, 768, 1440]) {
    await page.setViewportSize({ width, height: 800 });
    for (const theme of ['light', 'dark'] as const) {
      await setTheme(page, theme);
      await trigger(page).click();
      await expect(listbox(page)).toBeVisible();
      await page.screenshot({ path: `.tmp/workspace-picker/picker-${width}-${theme}.png`, animations: 'disabled' });
      await page.keyboard.press('Escape');
      await expect(listbox(page)).toBeHidden();
    }
  }
  await page.setViewportSize({ width: 1440, height: 800 });
  await setTheme(page, 'light');
  await page.screenshot({ path: '.tmp/workspace-picker/trigger-1440-light.png', animations: 'disabled' });
  await setTheme(page, 'dark');
  await page.screenshot({ path: '.tmp/workspace-picker/trigger-1440-dark.png', animations: 'disabled' });
  expect(errors).toEqual([]);
});
