import { expect, test, type Page } from '@playwright/test';
import { dashboardFixture, login, stubDashboard } from './dashboard-fixture.js';
import { openAgents, openDashboard } from './nav-helpers.js';

/**
 * Regression for the dashboard tool cards collapsing/overlapping and clipping
 * their content and footer in short or medium windows.
 *
 * The fixture is the FULL `dashboardFixture` (the six-row AGY quota matrix and
 * both OpenCode key pools) because `referenceFixture` trims AGY down to a single
 * group and would hide the tall-card case. `stubDashboard` keeps every check
 * synthetic: no probe ever starts an installed CLI.
 */

const SCREENSHOTS = 'test-results/dashboard-overflow';

function fullDashboard() {
  const snapshot = dashboardFixture();
  // Match the reported reproduction: every CLI detected.
  for (const tool of snapshot.tools) tool.installed = true;
  return snapshot;
}

interface Box {
  id: string;
  x: number;
  y: number;
  width: number;
  height: number;
  right: number;
  bottom: number;
}

async function boxes(page: Page, selector: string): Promise<Box[]> {
  return page.locator(selector).evaluateAll((els) =>
    els.map((el) => {
      const r = el.getBoundingClientRect();
      return {
        id: el.getAttribute('data-card-id') ?? '',
        x: r.x,
        y: r.y,
        width: r.width,
        height: r.height,
        right: r.right,
        bottom: r.bottom,
      };
    }),
  );
}

const overlaps = (a: Box, b: Box) =>
  a.x < b.right - 0.5 && b.x < a.right - 0.5 && a.y < b.bottom - 0.5 && b.y < a.bottom - 0.5;

/** The shared geometric contract: no collapse, no overlap, no clipped footer. */
async function expectCardsHealthy(page: Page, label: string) {
  await openAgents(page);
  const viewport = page.viewportSize()!;
  expect(await page.evaluate(() => document.documentElement.scrollWidth), `${label}: horizontal overflow`).toBeLessThanOrEqual(viewport.width);

  const cards = await boxes(page, '.zones > .card');
  expect(cards, `${label}: four tool cards`).toHaveLength(4);
  for (const card of cards) {
    expect(card.width, `${label}: ${card.id} collapsed width`).toBeGreaterThan(120);
    expect(card.height, `${label}: ${card.id} collapsed height`).toBeGreaterThan(120);
  }
  for (let i = 0; i < cards.length; i++) {
    for (let j = i + 1; j < cards.length; j++) {
      expect(overlaps(cards[i]!, cards[j]!), `${label}: ${cards[i]!.id} overlaps ${cards[j]!.id}`).toBe(false);
    }
  }

  // Every explicit/implicit grid row must be a positive, meaningful height.
  const rows = await page.locator('.zones').evaluate((el) => getComputedStyle(el).gridTemplateRows);
  const tracks = rows.split(/\s+/).map(Number.parseFloat).filter(Number.isFinite);
  expect(tracks.length, `${label}: grid rows "${rows}"`).toBeGreaterThan(0);
  for (const track of tracks) expect(track, `${label}: zero grid row track "${rows}"`).toBeGreaterThan(0);

  // The footer sits below the card border and is the piece that clips first, so
  // it is the strongest signal that content is reachable rather than cut off.
  const footers = await page.locator('.zones > .card').evaluateAll((els) =>
    els.map((card) => {
      const cr = card.getBoundingClientRect();
      const foot = card.querySelector('.foot') as HTMLElement;
      const fr = foot.getBoundingClientRect();
      return {
        id: card.getAttribute('data-card-id') ?? '',
        footTop: fr.top,
        footBottom: fr.bottom,
        cardTop: cr.top,
        cardBottom: cr.bottom,
        overflowY: getComputedStyle(card).overflowY,
        contentOverflow: card.scrollHeight - card.clientHeight,
      };
    }),
  );
  for (const f of footers) {
    expect(f.footTop, `${label}: ${f.id} footer above card`).toBeGreaterThanOrEqual(f.cardTop - 1);
    expect(f.footBottom, `${label}: ${f.id} footer clipped below card`).toBeLessThanOrEqual(f.cardBottom + 1);
    if (f.overflowY === 'hidden') {
      expect(f.contentOverflow, `${label}: ${f.id} card content clipped (scrollHeight > clientHeight)`).toBeLessThanOrEqual(2);
    }
  }

  // The overview panels now live on the Dashboard page, separate from the cards.
  await openDashboard(page);
  const panels = await boxes(page, '.row3 > [data-card-id]');
  expect(panels, `${label}: six info panels`).toHaveLength(6);
  for (let i = 0; i < panels.length; i++) {
    for (let j = i + 1; j < panels.length; j++) {
      expect(overlaps(panels[i]!, panels[j]!), `${label}: panel ${panels[i]!.id} overlaps ${panels[j]!.id}`).toBe(false);
    }
  }
  await openAgents(page);
}

async function applyTheme(page: Page, theme: 'light' | 'dark') {
  await page.evaluate((value) => document.documentElement.setAttribute('data-theme', value), theme);
  await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
}

test.describe('Dashboard card overflow and overlap', () => {
  test.beforeEach(async ({ page }) => {
    await stubDashboard(page, fullDashboard());
    await login(page);
  });

  for (const viewport of [
    { width: 375, height: 812 },
    { width: 768, height: 900 },
    { width: 1440, height: 900 },
  ]) {
    for (const theme of ['light', 'dark'] as const) {
      test(`cards stay intact at ${viewport.width}x${viewport.height} in ${theme}`, async ({ page }) => {
        await page.setViewportSize(viewport);
        await applyTheme(page, theme);
        await page.evaluate(() => document.fonts.ready);
        await expectCardsHealthy(page, `${viewport.width}x${viewport.height}/${theme}`);
        await page.screenshot({ path: `${SCREENSHOTS}/cards-${viewport.width}x${viewport.height}-${theme}.png`, fullPage: true });
      });
    }
  }

  for (const theme of ['light', 'dark'] as const) {
    test(`1024x625 two-row layout keeps both rows reachable in ${theme}`, async ({ page }) => {
      await page.setViewportSize({ width: 1024, height: 625 });
      await applyTheme(page, theme);
      await page.evaluate(() => document.fonts.ready);

      const label = `1024x625/${theme}`;
      await expectCardsHealthy(page, label);
      await page.locator('.wrap.agents-page').evaluate((el) => el.scrollTo(0, 0));
      await page.screenshot({ path: `${SCREENSHOTS}/cards-1024x625-${theme}.png`, fullPage: true });

      // A medium window must resolve to two balanced card rows.
      const containers = await page.locator('.zones').evaluate((el) => getComputedStyle(el).gridTemplateColumns.split(' ').filter(Boolean).length);
      expect(containers, `${label}: expected two columns`).toBe(2);

      // The page is allowed to scroll, but it must never clip silently.
      const scroller = await page.locator('.wrap.agents-page').evaluate((el) => ({
        overflowY: getComputedStyle(el).overflowY,
        scrollHeight: el.scrollHeight,
        clientHeight: el.clientHeight,
      }));
      expect(scroller.overflowY, `${label}: dashboard page must be scrollable, not hidden`).not.toBe('hidden');

      await page.locator('[data-card-id="cli:opencode"] .foot').scrollIntoViewIfNeeded();
      await expect(page.locator('[data-card-id="cli:opencode"] .foot'), `${label}: opencode footer reachable`).toBeInViewport();
      await openDashboard(page);
      await page.locator('.row3 > [data-card-id="attention"]').scrollIntoViewIfNeeded();
      await expect(page.locator('.row3 > [data-card-id="attention"]'), `${label}: attention panel reachable`).toBeInViewport();
    });

    test(`1440x625 single row keeps footers reachable in ${theme}`, async ({ page }) => {
      await page.setViewportSize({ width: 1440, height: 625 });
      await applyTheme(page, theme);
      await page.evaluate(() => document.fonts.ready);

      const label = `1440x625/${theme}`;
      await expectCardsHealthy(page, label);
      await page.locator('.wrap.agents-page').evaluate((el) => el.scrollTo(0, 0));
      await page.screenshot({ path: `${SCREENSHOTS}/cards-1440x625-${theme}.png`, fullPage: true });

      const columns = await page.locator('.zones').evaluate((el) => getComputedStyle(el).gridTemplateColumns.split(' ').filter(Boolean).length);
      expect(columns, `${label}: four columns at 1440`).toBe(4);

      const scroller = await page.locator('.wrap.agents-page').evaluate((el) => getComputedStyle(el).overflowY);
      expect(scroller, `${label}: dashboard page must be scrollable, not hidden`).not.toBe('hidden');

      for (const id of ['cli:codex', 'cli:agy', 'cli:opencode']) {
        await page.locator(`[data-card-id="${id}"] .foot`).scrollIntoViewIfNeeded();
        await expect(page.locator(`[data-card-id="${id}"] .foot`), `${label}: ${id} footer reachable`).toBeInViewport();
      }
      await page.screenshot({ path: `${SCREENSHOTS}/cards-1440x625-${theme}-scrolled.png`, fullPage: true });
    });
  }

  test('full AGY quota matrix and both OpenCode pools render without clipping', async ({ page }) => {
    await page.setViewportSize({ width: 1024, height: 625 });
    await page.evaluate(() => document.fonts.ready);
    await openAgents(page);

    const agy = page.locator('[data-card-id="cli:agy"]');
    await expect(agy.locator('.mtx tbody tr')).toHaveCount(3);
    await expect(agy.locator('.mtx .donut')).toHaveCount(6);
    await agy.scrollIntoViewIfNeeded();
    await expect(agy.locator('.mtx')).toBeInViewport();

    const opencode = page.locator('[data-card-id="cli:opencode"]');
    await expect(opencode.locator('.pool-overview > div')).toHaveCount(2);
    await expect(opencode.locator('.models .m').first()).toBeVisible();
    await opencode.scrollIntoViewIfNeeded();
    await expect(opencode.locator('.pool-overview')).toBeInViewport();
  });

  test('EN and VI keep the medium layout free of overlap', async ({ page }) => {
    await page.setViewportSize({ width: 1024, height: 625 });
    for (const [lang, heading] of [
      ['en', 'Dashboard'],
      ['vi', 'Bảng điều khiển'],
    ] as const) {
      await page.locator('.appearance-trigger').click();
      const modal = page.locator('.appearance-popover');
      await expect(modal).toBeVisible();
      await modal.getByRole('button', { name: lang.toUpperCase(), exact: true }).click();
      await page.keyboard.press('Escape');
      await expect(modal).toBeHidden();
      await openDashboard(page);
      await expect(page.getByRole('heading', { name: heading, exact: true })).toBeVisible();
      await expectCardsHealthy(page, `1024x625/${lang}`);
    }
  });
});
