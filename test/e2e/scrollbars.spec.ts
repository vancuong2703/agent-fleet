import { expect, test, type Locator } from '@playwright/test';
import { openJobs } from './jobs-fixture.js';
import { setTheme } from './nav-helpers.js';

const thumb = (target: Locator) => target.evaluate(el => getComputedStyle(el, '::-webkit-scrollbar-thumb').backgroundColor);
const idle = (target: Locator) => expect(target).not.toHaveAttribute('data-scrolling', 'true');

test('native scrollbars stay hidden on hover, appear only on movement and hide after stopping', async ({ page }, testInfo) => {
  const errors: string[] = []; page.on('pageerror', error => errors.push(error.message));
  await openJobs(page, { width: 1440, height: 900 }, { events: 100 });
  const list = page.locator('.list .tablewrap');
  const log = page.locator('.log-scroll');
  await idle(list); await idle(log);
  await list.hover();
  await page.screenshot({ path: testInfo.outputPath('idle-hover.png') });
  expect(await thumb(list), 'hovering without scrolling keeps the thumb transparent').toBe('rgba(0, 0, 0, 0)');
  const dimensions = await list.evaluate(el => {
    const style = getComputedStyle(el);
    const button = getComputedStyle(el, '::-webkit-scrollbar-button');
    return { standardWidth: style.scrollbarWidth, standardColor: style.scrollbarColor,
      width: getComputedStyle(el, '::-webkit-scrollbar').width, button: button.display, buttonHeight: button.height };
  });
  expect(dimensions).toEqual({ standardWidth: 'auto', standardColor: 'auto', width: '6px', button: 'none', buttonHeight: '0px' });
  const before = await list.evaluate(el => ({ top: el.scrollTop, width: el.clientWidth }));
  await page.mouse.wheel(0, 180);
  await expect.poll(() => list.evaluate(el => el.scrollTop)).toBeGreaterThan(before.top);
  await expect(list).toHaveAttribute('data-scrolling', 'true');
  expect(await thumb(list)).not.toBe('rgba(0, 0, 0, 0)');
  await expect(log).not.toHaveAttribute('data-scrolling', 'true');
  expect(await list.evaluate(el => el.clientWidth)).toBe(before.width);
  await page.screenshot({ path: testInfo.outputPath('scrolling.png') });
  // Keep the pointer over the scroller while the inactivity timer expires.
  await idle(list);
  expect(await thumb(list)).toBe('rgba(0, 0, 0, 0)');
  await log.hover();
  expect(await thumb(log)).toBe('rgba(0, 0, 0, 0)');
  await log.evaluate(el => { el.scrollTop = 100; });
  await expect(log).toHaveAttribute('data-scrolling', 'true');
  await idle(log);
  expect(await thumb(log)).toBe('rgba(0, 0, 0, 0)');
  expect(errors).toEqual([]);
});

for (const theme of ['light', 'dark'] as const) {
  test(`Jobs scrollbars follow the frame edge at 375/768/1440 in ${theme}`, async ({ page }, testInfo) => {
    await openJobs(page, { width: 1440, height: 900 }, { events: 100 });
    await setTheme(page, theme);
    for (const width of [375, 768, 1440]) {
      await page.setViewportSize({ width, height: 900 });
      const geometry = await page.evaluate(() => {
        const list = document.querySelector('.list')!, scroller = list.querySelector('.tablewrap')!;
        const box = document.querySelector('.logbox')!, log = box.querySelector('.log-scroll')!;
        return { listGap: list.getBoundingClientRect().right - scroller.getBoundingClientRect().right,
          listPadding: getComputedStyle(list).padding, scrollerMargin: getComputedStyle(scroller).margin,
          scrollerPadding: getComputedStyle(scroller).padding, align: getComputedStyle(list).alignItems,
          logGap: box.getBoundingClientRect().right - log.getBoundingClientRect().right,
          pageOverflow: document.documentElement.scrollWidth - innerWidth };
      });
      expect(geometry.listGap, JSON.stringify(geometry)).toBeLessThanOrEqual(4);
      expect(geometry.listGap).toBeGreaterThanOrEqual(1);
      expect(geometry.logGap, JSON.stringify(geometry)).toBeLessThanOrEqual(4);
      expect(geometry.logGap).toBeGreaterThanOrEqual(1);
      expect(geometry.pageOverflow).toBeLessThanOrEqual(1);
      await page.locator('.list .tablewrap').evaluate(el => { el.scrollTop = el.scrollTop ? 0 : 80; });
      await page.locator('.log-scroll').evaluate(el => { el.scrollTop = el.scrollTop ? 0 : 80; });
      await expect(page.locator('.log-scroll')).toHaveAttribute('data-scrolling', 'true');
      await page.screenshot({ path: testInfo.outputPath(`scrollbars-${width}-${theme}.png`) });
    }
  });
}
