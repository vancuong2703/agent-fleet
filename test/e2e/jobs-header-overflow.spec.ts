import { expect, test, type Page } from '@playwright/test';
import { readFile } from 'node:fs/promises';
import path from 'node:path';
import { mockLongJobs } from './jobs-fixture.js';
import { referenceFixture } from './reference-fixture.js';

/**
 * The Jobs header once let its status chips wrap outside the header: `.jbar`
 * kept a rigid 32px height (and the head a rigid 54px above 901px) while the
 * inherited `.filters` rule allowed wrapping, so chips painted over the job
 * list at medium widths. These tests pin every header control inside the head
 * and prove the controls still work at the widths where the layout changes.
 */

const TASK_COUNT = 18;

type Language = 'en' | 'vi';
type Theme = 'light' | 'dark';

const ui = {
  en: { navigation: 'Open navigation', jobs: 'Jobs', failed: 'Failed', all: 'All' },
  vi: { navigation: 'Mở điều hướng', jobs: 'Công việc', failed: 'Lỗi', all: 'Tất cả' },
} as const;

async function openJobsPage(page: Page, size: { width: number; height: number }, language: Language, theme: Theme) {
  await page.setViewportSize(size);
  await page.addInitScript(({ language, theme }) => {
    localStorage.setItem('fleet.language', language);
    localStorage.setItem('fleet.theme', theme);
  }, { language, theme });
  await referenceFixture(page);
  await mockLongJobs(page);
  const token = (await readFile(path.join(process.env.FLEET_DATA_DIR!, 'token'), 'utf8')).trim();
  await page.goto(`/auth?token=${encodeURIComponent(token)}`);
  await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
  // Below 900px the sidebar is a closed drawer; the existing openJobs helper
  // does not open it, so navigate through the drawer toggle first.
  if (size.width <= 900) await page.getByRole('button', { name: ui[language].navigation, exact: true }).click();
  await page.getByRole('button', { name: ui[language].jobs, exact: true }).click();
  await expect(page.locator('.jobs-page .rows tr.job-row')).toHaveCount(TASK_COUNT);
  await expect(page.locator('.log-line').first()).toBeVisible();
  await page.evaluate(() => document.fonts.ready);
}

/**
 * Header geometry with a 1px tolerance. Chips may scroll sideways inside the
 * header on phones, but nothing may leave the head vertically, and the head
 * must end above the list panel.
 */
async function measureHeader(page: Page) {
  return page.evaluate(() => {
    const head = document.querySelector('.jobs-page .jobs-head') as HTMLElement;
    const jbar = head.querySelector('.jbar') as HTMLElement;
    const split = document.querySelector('.jobs-page .split') as HTMLElement;
    const headBox = head.getBoundingClientRect();
    const jbarBox = jbar.getBoundingClientRect();
    const splitBox = split.getBoundingClientRect();
    const boxes = (selector: string) => [...head.querySelectorAll(selector)].map(el => {
      const box = el.getBoundingClientRect();
      return { left: Math.round(box.left), right: Math.round(box.right), top: Math.round(box.top), bottom: Math.round(box.bottom), width: Math.round(box.width), height: Math.round(box.height) };
    });
    const insideY = (box: { top: number; bottom: number; width: number; height: number }) => box.width > 0 && box.height > 0 && box.top >= headBox.top - 1 && box.bottom <= headBox.bottom + 1;
    const insideX = (box: { left: number; right: number }) => box.left >= headBox.left - 1 && box.right <= headBox.right + 1;
    const chips = boxes('.chip');
    return {
      viewport: { width: innerWidth, height: innerHeight },
      head: { top: Math.round(headBox.top), bottom: Math.round(headBox.bottom), height: Math.round(headBox.height), left: Math.round(headBox.left), right: Math.round(headBox.right) },
      jbar: { top: Math.round(jbarBox.top), bottom: Math.round(jbarBox.bottom), height: Math.round(jbarBox.height), scrollWidth: jbar.scrollWidth, clientWidth: jbar.clientWidth },
      splitTop: Math.round(splitBox.top),
      chips,
      chipCount: chips.length,
      chipsInsideY: chips.filter(insideY).length,
      chipsInsideX: chips.filter(insideX).length,
      chipsAboveList: chips.filter(box => box.bottom <= splitBox.top + 1).length,
      countInside: boxes('.count').every(insideY),
      searchInside: boxes('.job-search').every(box => insideY(box) && insideX(box)),
      createInside: boxes('.btn.primary').every(box => insideY(box) && insideX(box)),
      headAboveList: headBox.bottom <= splitBox.top + 1,
      docScrollWidth: document.documentElement.scrollWidth,
      innerWidth,
    };
  });
}

function headerProblems(metrics: Awaited<ReturnType<typeof measureHeader>>, allowChipScrollX: boolean) {
  const problems: string[] = [];
  // 7 status chips + the "Group by batch" toggle.
  if (metrics.chipCount !== 8) problems.push(`expected 8 chips, found ${metrics.chipCount}`);
  if (metrics.chipsInsideY !== metrics.chipCount) problems.push('chips leave the head vertically');
  if (!allowChipScrollX && metrics.chipsInsideX !== metrics.chipCount) problems.push('chips leave the head horizontally');
  if (metrics.chipsAboveList !== metrics.chipCount) problems.push('chips overlap the job list');
  if (!metrics.countInside) problems.push('job count is outside the head');
  if (!metrics.searchInside) problems.push('search is outside the head');
  if (!metrics.createInside) problems.push('New job is outside the head');
  if (!metrics.headAboveList) problems.push('head overlaps the job list');
  if (metrics.docScrollWidth > metrics.innerWidth) problems.push('page scrolls horizontally');
  return problems;
}

async function expectHeaderIntact(page: Page, label: string) {
  const metrics = await measureHeader(page);
  const problems = headerProblems(metrics, metrics.innerWidth <= 560);
  expect(problems, `${label}: ${JSON.stringify(metrics)}`).toEqual([]);
  return metrics;
}

/** Clicking through the real controls proves the header stays operable. */
async function expectControlsUsable(page: Page, language: Language) {
  const rows = page.locator('.jobs-page .rows tr.job-row');
  const chips = page.locator('.jobs-head .chip');
  await chips.filter({ hasText: ui[language].failed }).click();
  await expect(chips.filter({ hasText: ui[language].failed })).toHaveAttribute('aria-pressed', 'true');
  await expect(rows).toHaveCount(3);
  await chips.filter({ hasText: ui[language].all }).click();
  await expect(rows).toHaveCount(TASK_COUNT);
  const search = page.locator('.jobs-head .job-search input');
  await search.fill('Layout job 17');
  await expect(rows).toHaveCount(1);
  await search.fill('');
  await expect(rows).toHaveCount(TASK_COUNT);
  await page.locator('.jobs-head .btn.primary').click();
  await expect(page.getByRole('dialog')).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(page.getByRole('dialog')).toBeHidden();
}

async function screenshot(page: Page, name: string) {
  await page.screenshot({ path: `test-results/jobs-header-overflow/${name}.png` });
}

const medium = [{ width: 901, height: 700 }, { width: 1024, height: 700 }, { width: 1100, height: 700 }, { width: 1120, height: 800 }, { width: 1280, height: 800 }];

for (const size of medium) {
  test(`medium width ${size.width}x${size.height} keeps every header control inside the head`, async ({ page }) => {
    await openJobsPage(page, size, 'en', 'light');
    await expectHeaderIntact(page, `${size.width}x${size.height}`);
    await screenshot(page, `jobs-header-${size.width}x${size.height}-en-light`);
  });
}

// The reproduced case: 1024x625 with the synthetic long-job fixture.
for (const language of ['en', 'vi'] as const) {
  for (const theme of ['light', 'dark'] as const) {
    test(`reproduced 1024x625 stays intact and usable in ${language} ${theme}`, async ({ page }) => {
      await openJobsPage(page, { width: 1024, height: 625 }, language, theme);
      await expectHeaderIntact(page, `1024x625 ${language} ${theme}`);
      await expectControlsUsable(page, language);
      await screenshot(page, `jobs-header-1024x625-${language}-${theme}`);
    });
  }
}

test('the stacked header stays sticky while the page scrolls', async ({ page }) => {
  await openJobsPage(page, { width: 1024, height: 625 }, 'en', 'light');
  const wrap = page.locator('.wrap.jobs-page');
  const initialHeaderTop = await page.locator('.jobs-head').evaluate(el => Math.round(el.getBoundingClientRect().top));
  await wrap.evaluate(el => { el.scrollTop = 240; });
  const state = await page.evaluate(() => {
    const scroller = document.querySelector('.wrap.jobs-page') as HTMLElement;
    const box = document.querySelector('.jobs-page .jobs-head')!.getBoundingClientRect();
    return { scrollTop: scroller.scrollTop, scrollportTop: Math.round(scroller.getBoundingClientRect().top), stickyTop: Math.round(box.top), stickyBottom: Math.round(box.bottom), innerHeight };
  });
  expect(state.scrollTop, JSON.stringify(state)).toBeGreaterThanOrEqual(200);
  // Sticky preserves the shared page inset instead of moving with the list.
  expect(state.stickyTop, JSON.stringify(state)).toBe(initialHeaderTop);
  expect(state.stickyBottom, JSON.stringify(state)).toBeLessThanOrEqual(state.innerHeight);
  await wrap.evaluate(el => { el.scrollTop = 0; });
  await expectHeaderIntact(page, 'after scrolling back to the top');
});

// Review screenshots plus edge widths: light/EN and dark/VI.
for (const width of [375, 768, 1440]) {
  for (const theme of ['light', 'dark'] as const) {
    const language: Language = theme === 'light' ? 'en' : 'vi';
    test(`jobs header fits ${width}px in ${theme} (${language})`, async ({ page }) => {
      await openJobsPage(page, { width, height: width === 1440 ? 900 : 812 }, language, theme);
      await expectHeaderIntact(page, `${width} ${theme}`);
      await expectControlsUsable(page, language);
      await screenshot(page, `jobs-header-${width}-${language}-${theme}`);
    });
  }
}

for (const width of [375, 768, 1024, 1440]) {
  for (const theme of ['light', 'dark'] as const) {
    test(`Jobs shares the page frame at ${width}px in ${theme}`, async ({ page }) => {
      await openJobsPage(page, { width, height: 812 }, 'en', theme);
      const frame = (selector: string) => page.locator(selector).evaluate(wrap => {
        const head = wrap.querySelector('.head')!;
        let surface: Element | null = head;
        let background = 'transparent';
        while (surface) {
          background = getComputedStyle(surface).backgroundColor;
          if (background !== 'transparent' && background !== 'rgba(0, 0, 0, 0)') break;
          surface = surface.parentElement;
        }
        return {
          paddingTop: getComputedStyle(wrap).paddingTop,
          headerOffset: head.getBoundingClientRect().top - wrap.getBoundingClientRect().top,
          background,
        };
      });
      const jobs = await frame('.jobs-page');
      await screenshot(page, `jobs-frame-${width}-${theme}`);
      for (const [name, selector] of [
        ['Terminal', '.terminal-page'],
        ['Evaluate', '.compare-page'],
        ['Resources & usage', '.resources-page'],
      ] as const) {
        if (width <= 900) await page.getByRole('button', { name: 'Open navigation', exact: true }).click();
        await page.getByRole('button', { name, exact: true }).click();
        await expect(page.locator(`${selector} > .head`)).toBeVisible();
        const reference = await frame(selector);
        expect.soft(jobs.paddingTop, `Jobs and ${name} use the same top spacing`).toBe(reference.paddingTop);
        expect.soft(jobs.headerOffset, `Jobs and ${name} start at the same inset`).toBeCloseTo(reference.headerOffset, 0);
        expect.soft(jobs.background, `Jobs and ${name} use the same header surface`).toBe(reference.background);
      }
    });
  }
}
