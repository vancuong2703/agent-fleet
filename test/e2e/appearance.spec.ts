import { readFile } from 'node:fs/promises';
import path from 'node:path';
import { expect, test } from '@playwright/test';
import { referenceFixture } from './reference-fixture.js';

test.describe('Appearance preferences, settings modal, and defaults', () => {
  test.beforeEach(async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await referenceFixture(page);
  });

  test('a fresh profile defaults to plain white surface, system font, standard size, and system motion', async ({ page }) => {
    await page.addInitScript(() => {
      localStorage.removeItem('fleet.appearance');
      localStorage.removeItem('fleet.view-style');
      localStorage.removeItem('fleet.theme');
    });
    const token = (await readFile(path.join(process.env.FLEET_DATA_DIR!, 'token'), 'utf8')).trim();
    await page.goto(`/auth?token=${encodeURIComponent(token)}`);

    const html = page.locator('html');
    await expect(html).toHaveAttribute('data-theme', 'light');
    await expect(html).toHaveAttribute('data-style', 'plain');
    await expect(html).toHaveAttribute('data-font', 'system');
    await expect(html).toHaveAttribute('data-size', 'standard');
    await expect(html).toHaveAttribute('data-motion', 'system');

    const bodyBg = await page.evaluate(() => getComputedStyle(document.body).backgroundColor);
    expect(bodyBg).toBe('rgb(255, 255, 255)');
  });

  test('rotating settings trigger opens a centered modal with Language, Theme, Hardware, and Appearance controls', async ({ page }) => {
    await page.addInitScript(() => {
      localStorage.setItem('fleet.language', 'en');
      localStorage.setItem('fleet.theme', 'light');
    });
    const token = (await readFile(path.join(process.env.FLEET_DATA_DIR!, 'token'), 'utf8')).trim();
    await page.goto(`/auth?token=${encodeURIComponent(token)}`);

    // Topbar should consolidate language, hardware, and theme into the single Settings trigger
    await expect(page.locator('.topbar #resToggle')).toHaveCount(0);
    const trigger = page.locator('.appearance-trigger.settings-trigger');
    await expect(trigger).toBeVisible();
    await expect(trigger).toHaveAttribute('aria-expanded', 'false');

    const gear = trigger.locator('.settings-gear');
    await expect(gear).toBeVisible();
    const closedTransform = await gear.evaluate((el) => getComputedStyle(el).transform);
    expect(closedTransform).toBe('none');

    await trigger.click();
    await expect(trigger).toHaveAttribute('aria-expanded', 'true');

    // Wait for the 180deg gear rotation transition to settle
    await expect
      .poll(async () => gear.evaluate((el) => getComputedStyle(el).transform))
      .toMatch(/matrix\(-1,\s*0|matrix\(-1,/);

    const backdrop = page.locator('.settings-backdrop');
    const modal = page.locator('.appearance-popover.settings-modal');
    await expect(backdrop).toBeVisible();
    await expect(modal).toBeVisible();
    await expect(modal).toHaveAttribute('role', 'dialog');
    await expect(modal).toHaveAttribute('aria-modal', 'true');

    // Verify centered coordinates inside the 1440x900 viewport
    const box = await modal.boundingBox();
    expect(box).not.toBeNull();
    const centerX = box!.x + box!.width / 2;
    const centerY = box!.y + box!.height / 2;
    expect(Math.abs(centerX - 1440 / 2)).toBeLessThanOrEqual(4);
    expect(Math.abs(centerY - 900 / 2)).toBeLessThanOrEqual(4);

    // Language toggle inside modal
    const langGroup = modal.getByRole('group', { name: /Language|Ngôn ngữ/i });
    await langGroup.getByRole('button', { name: 'VI', exact: true }).click();
    await expect(page.locator('html')).toHaveAttribute('lang', 'vi');
    await langGroup.getByRole('button', { name: 'EN', exact: true }).click();
    await expect(page.locator('html')).toHaveAttribute('lang', 'en');

    // Hardware toggle inside modal controls sidebar #resStrip
    const resToggle = modal.locator('#resToggle');
    await expect(resToggle).toHaveAttribute('aria-pressed', 'true');
    await expect(page.locator('#resStrip')).toBeVisible();
    await resToggle.click();
    await expect(resToggle).toHaveAttribute('aria-pressed', 'false');
    await expect(page.locator('#resStrip')).toBeHidden();
    await resToggle.click();
    await expect(resToggle).toHaveAttribute('aria-pressed', 'true');
    await expect(page.locator('#resStrip')).toBeVisible();

    const html = page.locator('html');

    // Test style switching
    await modal.getByRole('button', { name: /Warm paper|Giấy ấm/i }).click();
    await expect(html).toHaveAttribute('data-style', 'warm');

    await modal.getByRole('button', { name: /White \(default\)|Trắng \(mặc định\)/i }).click();
    await expect(html).toHaveAttribute('data-style', 'plain');

    // Test font switching
    await modal.getByRole('button', { name: 'Inter' }).click();
    await expect(html).toHaveAttribute('data-font', 'inter');

    await modal.getByRole('button', { name: 'Bricolage' }).click();
    await expect(html).toHaveAttribute('data-font', 'bricolage');

    await modal.getByRole('button', { name: 'Segoe UI' }).click();
    await expect(html).toHaveAttribute('data-font', 'system');

    // Test size switching
    await modal.getByRole('button', { name: /Comfortable|Rộng rãi/i }).click();
    await expect(html).toHaveAttribute('data-size', 'large');

    await modal.getByRole('button', { name: /Standard|Tiêu chuẩn/i }).click();
    await expect(html).toHaveAttribute('data-size', 'standard');

    // Test motion switching (scoped to Motion group)
    const motionGroup = modal.getByRole('group', { name: /Motion|Chuyển động/i });
    await motionGroup.getByRole('button', { name: /Reduced|Giảm chuyển động/i }).click();
    await expect(html).toHaveAttribute('data-motion', 'reduced');

    await motionGroup.getByRole('button', { name: /^Off$|^Tắt$/i }).click();
    await expect(html).toHaveAttribute('data-motion', 'off');

    await motionGroup.getByRole('button', { name: /System|Theo hệ thống/i }).click();
    await expect(html).toHaveAttribute('data-motion', 'system');

    // Set non-defaults and reload to test persistence
    await modal.getByRole('button', { name: /Warm paper|Giấy ấm/i }).click();
    await modal.getByRole('button', { name: 'Bricolage' }).click();
    await modal.getByRole('button', { name: /Comfortable|Rộng rãi/i }).click();
    await motionGroup.getByRole('button', { name: /Reduced|Giảm chuyển động/i }).click();

    await page.reload();

    await expect(html).toHaveAttribute('data-style', 'warm');
    await expect(html).toHaveAttribute('data-font', 'bricolage');
    await expect(html).toHaveAttribute('data-size', 'large');
    await expect(html).toHaveAttribute('data-motion', 'reduced');
  });

  test('dark mode disables light surface buttons and preserves preference when switching back', async ({ page }) => {
    await page.addInitScript(() => {
      localStorage.setItem('fleet.language', 'en');
      localStorage.setItem('fleet.theme', 'light');
    });
    const token = (await readFile(path.join(process.env.FLEET_DATA_DIR!, 'token'), 'utf8')).trim();
    await page.goto(`/auth?token=${encodeURIComponent(token)}`);

    const trigger = page.locator('.appearance-trigger.settings-trigger');
    await trigger.click();
    const modal = page.locator('.appearance-popover.settings-modal');
    await expect(modal).toBeVisible();

    // Select warm paper first
    await modal.getByRole('button', { name: /Warm paper|Giấy ấm/i }).click();
    await expect(page.locator('html')).toHaveAttribute('data-style', 'warm');

    // Switch to Dark mode via the Theme button inside the Settings modal
    const themeBtn = modal.getByRole('button', { name: /^Theme$|^Giao diện$/i });
    await themeBtn.click();
    await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark');

    const whiteBtn = modal.getByRole('button', { name: /White \(default\)|Trắng \(mặc định\)/i });
    const warmBtn = modal.getByRole('button', { name: /Warm paper|Giấy ấm/i });
    await expect(whiteBtn).toBeDisabled();
    await expect(warmBtn).toBeDisabled();

    const note = modal.locator('.appearance-note');
    await expect(note).toBeVisible();

    // Switch back to Light mode via segmented Theme mode group
    const themeGroup = modal.getByRole('group', { name: /Theme mode|Chế độ giao diện/i });
    await themeGroup.getByRole('button', { name: /^Light$|^Sáng$/i }).click();
    await expect(page.locator('html')).toHaveAttribute('data-theme', 'light');

    // Verify warm style preference was preserved and buttons are enabled again
    await expect(page.locator('html')).toHaveAttribute('data-style', 'warm');
    await expect(whiteBtn).toBeEnabled();
    await expect(warmBtn).toBeEnabled();
  });

  test('reset to default restores appearance without wiping theme or language', async ({ page }) => {
    await page.addInitScript(() => {
      localStorage.setItem('fleet.language', 'vi');
      localStorage.setItem('fleet.theme', 'light');
    });
    const token = (await readFile(path.join(process.env.FLEET_DATA_DIR!, 'token'), 'utf8')).trim();
    await page.goto(`/auth?token=${encodeURIComponent(token)}`);

    const trigger = page.locator('.appearance-trigger.settings-trigger');
    await trigger.click();
    const modal = page.locator('.appearance-popover.settings-modal');
    await expect(modal).toBeVisible();

    // Change several settings
    await modal.getByRole('button', { name: /Giấy ấm|Warm paper/i }).click();
    await modal.getByRole('button', { name: 'Inter' }).click();
    await modal.getByRole('button', { name: /Rộng rãi|Comfortable/i }).click();
    await modal
      .getByRole('group', { name: /Chuyển động|Motion/i })
      .getByRole('button', { name: /Tắt|^Off$/i })
      .click();

    const html = page.locator('html');
    await expect(html).toHaveAttribute('data-style', 'warm');
    await expect(html).toHaveAttribute('data-font', 'inter');
    await expect(html).toHaveAttribute('data-size', 'large');
    await expect(html).toHaveAttribute('data-motion', 'off');

    // Click Reset
    const resetBtn = modal.locator('.appearance-reset');
    await expect(resetBtn).toBeVisible();
    await resetBtn.click();

    // Verify reset values
    await expect(html).toHaveAttribute('data-style', 'plain');
    await expect(html).toHaveAttribute('data-font', 'system');
    await expect(html).toHaveAttribute('data-size', 'standard');
    await expect(html).toHaveAttribute('data-motion', 'system');

    // Verify language and theme are unchanged
    const lang = await page.evaluate(() => localStorage.getItem('fleet.language'));
    const theme = await page.evaluate(() => localStorage.getItem('fleet.theme'));
    expect(lang).toBe('vi');
    expect(theme).toBe('light');
  });

  test('Escape, close button, and backdrop click close the settings modal', async ({ page }) => {
    await page.addInitScript(() => {
      localStorage.setItem('fleet.language', 'en');
      localStorage.setItem('fleet.theme', 'light');
    });
    const token = (await readFile(path.join(process.env.FLEET_DATA_DIR!, 'token'), 'utf8')).trim();
    await page.goto(`/auth?token=${encodeURIComponent(token)}`);

    const trigger = page.locator('.appearance-trigger.settings-trigger');
    await trigger.click();
    const modal = page.locator('.appearance-popover.settings-modal');
    await expect(modal).toBeVisible();

    // Press Escape -> closes and restores focus
    await page.keyboard.press('Escape');
    await expect(modal).toBeHidden();
    await expect(trigger).toBeFocused();

    // Reopen and click close button -> closes and restores focus
    await trigger.click();
    await expect(modal).toBeVisible();
    await modal.locator('.settings-close').click();
    await expect(modal).toBeHidden();
    await expect(trigger).toBeFocused();

    // Reopen and click backdrop -> closes
    await trigger.click();
    await expect(modal).toBeVisible();
    await page.locator('.settings-backdrop').click({ position: { x: 12, y: 12 } });
    await expect(modal).toBeHidden();
  });

  test('warm paper applies cream canvas, crisp white rail/cards, pill buttons, and resets cleanly in dark mode', async ({ page }, testInfo) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.addInitScript(() => {
      localStorage.setItem('fleet.language', 'en');
      localStorage.setItem('fleet.theme', 'light');
    });
    const token = (await readFile(path.join(process.env.FLEET_DATA_DIR!, 'token'), 'utf8')).trim();
    await page.goto(`/auth?token=${encodeURIComponent(token)}`);

    const trigger = page.locator('.appearance-trigger.settings-trigger');
    await trigger.click();
    const modal = page.locator('.appearance-popover.settings-modal');
    await expect(modal).toBeVisible();
    await modal.getByRole('button', { name: /Warm paper/i }).click();
    await page.screenshot({ path: testInfo.outputPath('warm-settings.png') });
    await modal.locator('.settings-close').click();
    await expect(modal).toBeHidden();
    await page.screenshot({ path: testInfo.outputPath('warm-dashboard.png') });

    const warmMetrics = await page.evaluate(() => {
      const app = document.querySelector('.app')!;
      const main = document.querySelector('.main')!;
      const navBtn = document.querySelector('.nav button')!;
      const panel = document.querySelector('.panel');
      return {
        styleAttr: document.documentElement.getAttribute('data-style'),
        appBg: getComputedStyle(app).backgroundColor,
        mainBg: getComputedStyle(main).backgroundColor,
        navTransform: getComputedStyle(navBtn).textTransform,
        panelRadius: panel ? getComputedStyle(panel).borderRadius : null,
        overflow: document.documentElement.scrollWidth - innerWidth,
      };
    });
    expect(warmMetrics.styleAttr).toBe('warm');
    expect(warmMetrics.appBg).toBe('rgb(255, 255, 255)');
    expect(warmMetrics.mainBg).toBe('rgb(246, 243, 236)');
    expect(warmMetrics.navTransform).toBe('none');
    if (warmMetrics.panelRadius !== null) expect(warmMetrics.panelRadius).toBe('16px');
    expect(warmMetrics.overflow).toBeLessThanOrEqual(0);

    // Dark mode must override all warm tokens cleanly.
    await trigger.click();
    await modal.getByRole('group', { name: /Theme mode/i }).getByRole('button', { name: /^Dark$/i }).click();
    await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark');
    const darkMetrics = await page.evaluate(() => ({
      mainBg: getComputedStyle(document.querySelector('.main')!).backgroundColor,
      navTransform: getComputedStyle(document.querySelector('.nav button')!).textTransform,
    }));
    expect(darkMetrics.mainBg).toBe('rgb(14, 20, 32)');
    expect(darkMetrics.navTransform).toBe('uppercase');
  });
});
