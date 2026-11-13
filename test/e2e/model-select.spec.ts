import { readFile } from 'node:fs/promises';
import path from 'node:path';
import { expect, test, type Page } from '@playwright/test';
import type { Plan } from '../../shared/types.js';
import type { AgentModel, AgentModelList } from '../../shared/model-data.js';
import { openTool, stubDashboard } from './dashboard-fixture.js';

/**
 * T8: model picker in the composer, pin/hide management on the tool page and the
 * Token tab. Every server call is mocked from a fixture so no CLI is invoked.
 */

const codexModels: AgentModel[] = [
  { id: 'gpt-5.1-codex', label: 'GPT-5.1 Codex', pinned: true, hidden: false, manualRates: { pct5h: 2, pctWeek: 0.5 }, calibrated: [{ unit: 'pct5h', per1M: 1.6, samples: 6, enough: true }], tokens7d: 1_200_000 },
  { id: 'gpt-5.1-mini', label: 'GPT-5.1 Mini', pinned: false, hidden: false, manualRates: {}, calibrated: [], tokens7d: null },
  { id: 'gpt-legacy', label: 'GPT Legacy', pinned: false, hidden: true, manualRates: {}, calibrated: [], tokens7d: null },
];

function modelList(agent: AgentModelList['agent'], models: AgentModel[] = codexModels): AgentModelList {
  return { agent, defaultModel: 'gpt-5.1-codex', verified: true, fetchedAt: Date.now(), models };
}

async function login(page: Page): Promise<void> {
  const dataDir = process.env.FLEET_DATA_DIR;
  if (!dataDir) throw new Error('The E2E setup must provide a temporary FLEET_DATA_DIR');
  const token = (await readFile(path.join(dataDir, 'token'), 'utf8')).trim();
  await page.goto(`/auth?token=${encodeURIComponent(token)}`);
  await expect(page.locator('.connection')).toHaveAttribute('title', 'Đã kết nối');
}

async function repoPathFromData(): Promise<string> {
  return (await readFile(path.join(process.env.FLEET_DATA_DIR!, 'repo-path'), 'utf8')).trim();
}

async function createPlan(page: Page, name: string, repoPath: string): Promise<Plan> {
  const response = await page.request.post('/api/plans', { data: { name, repoPath } });
  expect(response.ok()).toBeTruthy();
  return response.json() as Promise<Plan>;
}

async function openComposer(page: Page) {
  await page.getByRole('button', { name: 'Công việc', exact: true }).click();
  await page.getByRole('button', { name: /Công việc mới/ }).click();
  const dialog = page.getByRole('dialog');
  await expect(dialog).toBeVisible();
  return dialog;
}

function fakeTask(repoPath: string, body: Record<string, unknown>) {
  return {
    id: `task-${body.agent}-${Date.now()}`, planId: body.planId, title: body.title, agent: body.agent,
    status: 'queued', branch: 'fleet/model', worktreePath: repoPath, checkCmd: null, createdAt: Date.now(), finishedAt: null,
  };
}

const noPageScroll = async (page: Page, label: string) => {
  const metrics = await page.evaluate(() => ({ scrollHeight: document.scrollingElement!.scrollHeight, innerHeight, scrollWidth: document.scrollingElement!.scrollWidth, innerWidth }));
  expect(metrics.scrollHeight, `${label}: ${JSON.stringify(metrics)}`).toBeLessThanOrEqual(metrics.innerHeight);
  expect(metrics.scrollWidth, `${label}: ${JSON.stringify(metrics)}`).toBeLessThanOrEqual(metrics.innerWidth);
};

test('composer sends the picked model and omits it for the default', async ({ page }) => {
  await login(page);
  const repoPath = await repoPathFromData();
  const plan = await createPlan(page, 'Model selection plan', repoPath);
  await page.route('**/api/agents/codex/models**', (route) => route.fulfill({ json: modelList('codex') }));
  await page.route('**/api/agents/codex/reasoning**', route => route.fulfill({ json: { levels: ['low', 'high', 'ultra'], current: 'low', source: 'fixture catalog' } }));
  const bodies: Array<Record<string, unknown>> = [];
  await page.route('**/api/tasks', (route) => {
    if (route.request().method() !== 'POST') return route.fallback();
    const body = route.request().postDataJSON() as Record<string, unknown>;
    bodies.push(body);
    return route.fulfill({ json: fakeTask(repoPath, body) });
  });

  let dialog = await openComposer(page);
  await dialog.getByLabel('Dự án / plan', { exact: true }).selectOption(plan.id);
  await expect(dialog.getByRole('button', { name: /GPT-5\.1 Codex/ })).toBeVisible();
  await expect(dialog.getByRole('button', { name: /Mặc định \(theo config: gpt-5\.1-codex\)/ })).toBeVisible();
  await dialog.getByRole('button', { name: /GPT-5\.1 Codex/ }).click();
  await expect(dialog.getByLabel('Mức thinking', { exact: true })).toBeEnabled();
  await dialog.getByLabel('Mức thinking', { exact: true }).selectOption('ultra');
  await expect(dialog.getByRole('button', { name: /GPT-5\.1 Codex/ })).toHaveAttribute('aria-pressed', 'true');
  await dialog.getByRole('button', { name: 'Tiếp tục', exact: true }).click();
  await dialog.getByLabel('Tên công việc', { exact: true }).fill('Job with a picked model');
  await dialog.getByLabel('Nội dung giao việc', { exact: true }).fill('Model smoke');
  await dialog.getByRole('button', { name: 'Giao việc', exact: true }).click();
  await expect(dialog).toHaveCount(0);
  expect(bodies[0]).toMatchObject({ model: 'gpt-5.1-codex', reasoningEffort: 'ultra' });

  // The default option leaves the model out, so the configured CLI model wins.
  dialog = await openComposer(page);
  await dialog.getByLabel('Dự án / plan', { exact: true }).selectOption(plan.id);
  await expect(dialog.getByRole('button', { name: /Mặc định \(theo config: gpt-5\.1-codex\)/ })).toBeVisible();
  await dialog.getByRole('button', { name: 'Tiếp tục', exact: true }).click();
  await dialog.getByLabel('Tên công việc', { exact: true }).fill('Job with the default model');
  await dialog.getByLabel('Nội dung giao việc', { exact: true }).fill('Default smoke');
  await dialog.getByRole('button', { name: 'Giao việc', exact: true }).click();
  await expect(dialog).toHaveCount(0);
  expect(bodies[1]).not.toHaveProperty('model');
  expect(bodies[1]).not.toHaveProperty('reasoningEffort');
});

test('a model can be hidden and shown again from the tool page', async ({ page }) => {
  await stubDashboard(page);
  const patches: Array<{ model: string; body: Record<string, unknown> }> = [];
  await page.route('**/api/agents/codex/models**', (route) => {
    const url = new URL(route.request().url());
    if (route.request().method() === 'PATCH') {
      const model = decodeURIComponent(url.pathname.split('/').pop()!);
      const body = route.request().postDataJSON() as Record<string, unknown>;
      patches.push({ model, body });
      const current = codexModels.find((row) => row.id === model)!;
      return route.fulfill({ json: { ...current, hidden: Boolean(body.hidden) } });
    }
    return route.fulfill({ json: modelList('codex') });
  });
  await page.setViewportSize({ width: 1920, height: 1080 });
  await login(page);
  await openTool(page, 'codex');
  const row = page.locator('.tool-page .model-manager-row[data-model-id="gpt-5.1-codex"]');
  await expect(row).toBeVisible();
  await expect(row).toContainText('1.6');

  await row.getByRole('button', { name: 'Ẩn GPT-5.1 Codex', exact: true }).click();
  await expect(page.locator('.model-manager-row[data-model-id="gpt-5.1-codex"]').getByRole('button', { name: 'Hiện GPT-5.1 Codex', exact: true })).toBeVisible();
  expect(patches).toEqual([{ model: 'gpt-5.1-codex', body: { hidden: true } }]);

  await page.locator('.model-manager-row[data-model-id="gpt-5.1-codex"]').getByRole('button', { name: 'Hiện GPT-5.1 Codex', exact: true }).click();
  await expect(page.locator('.model-manager-row[data-model-id="gpt-5.1-codex"]').getByRole('button', { name: 'Ẩn GPT-5.1 Codex', exact: true })).toBeVisible();
  expect(patches[1]).toEqual({ model: 'gpt-5.1-codex', body: { hidden: false } });

  await noPageScroll(page, 'tool detail');
});

test('the composer with an open picker and the tool detail do not scroll the page at 1920x1080', async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await login(page);
  const repoPath = await repoPathFromData();
  const plan = await createPlan(page, 'No scroll plan', repoPath);
  await page.route('**/api/agents/codex/models**', (route) => route.fulfill({ json: modelList('codex', [...codexModels, ...Array.from({ length: 14 }, (_, index): AgentModel => ({ id: `gpt-extra-${index}`, label: `GPT Extra ${index}`, pinned: false, hidden: false, manualRates: {}, calibrated: [], tokens7d: null }))]) }));
  const dialog = await openComposer(page);
  await dialog.getByLabel('Dự án / plan', { exact: true }).selectOption(plan.id);
  await dialog.getByRole('button', { name: 'Đã ẩn (1)' }).click();
  await expect(dialog.getByRole('button', { name: /GPT Legacy/ })).toBeVisible();
  await noPageScroll(page, 'composer with picker');
});

test('the model manager wraps its rows inside a narrow panel without sideways scroll', async ({ page }) => {
  await stubDashboard(page);
  const longName = 'Gemini 4 Argon (Medium)';
  const agyModels: AgentModel[] = [
    { id: 'gemini-4-argon-medium', label: longName, pinned: true, hidden: false, manualRates: { pct5h: 2, pctWeek: 0.5 }, calibrated: [{ unit: 'pct5h', per1M: 1.6, samples: 6, enough: true }, { unit: 'pctWeek', per1M: 0.9, samples: 3, enough: false }], tokens7d: 1_200_000 },
    { id: 'gemini-4-argon-preview', label: 'Gemini 4 Argon Experimental Preview (Very Long Name)', pinned: false, hidden: false, manualRates: {}, calibrated: [], tokens7d: null },
  ];
  await page.route('**/api/agents/agy/models**', (route) => route.fulfill({ json: modelList('agy', agyModels) }));
  await login(page);
  await openTool(page, 'agy');

  const manager = page.locator('.model-manager');
  const row = page.locator('.model-manager-row[data-model-id="gemini-4-argon-medium"]');
  await expect(row).toBeVisible();

  for (const width of [360, 480, 640, 800, 1200]) {
    await page.setViewportSize({ width, height: 900 });
    const box = await manager.evaluate((el) => ({ scrollWidth: el.scrollWidth, clientWidth: el.clientWidth }));
    expect(box.scrollWidth, `manager overflow at ${width}px: ${JSON.stringify(box)}`).toBeLessThanOrEqual(box.clientWidth + 1);

    const nameBox = await row.locator('.model-name').boundingBox();
    expect(nameBox, `name box at ${width}px`).not.toBeNull();
    expect(nameBox!.width, `name width at ${width}px`).toBeGreaterThanOrEqual(120);

    const toggle = row.locator('.model-visibility');
    await expect(toggle, `toggle text at ${width}px`).toHaveText('Ẩn');
    await expect(toggle, `toggle label at ${width}px`).toHaveAttribute('aria-label', `Ẩn ${longName}`);
  }
});
