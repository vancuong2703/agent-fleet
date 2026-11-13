import { readFileSync } from 'node:fs';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, test } from 'vitest';
import type { DashboardAgent, DashboardCheck, DashboardTool } from '../../shared/dashboard.js';
import { QuotaOverview, headline } from '../../web/src/ui/QuotaOverview.js';

const cache = JSON.parse(readFileSync('test/e2e/fixtures/dashboard-checks.json', 'utf8')) as { checks: Record<string, DashboardCheck> };
const tool = (agent: DashboardAgent, lastCheck: DashboardCheck | null = null): DashboardTool => ({ agent, title: agent, configuredBin: null, installed: true, lastCheck, suggestions: [] });

describe('quota headline picks the number that constrains the agent', () => {
  test('codex keeps the lowest of two percent windows', () => {
    const h = headline(tool('codex', cache.checks.codex!));
    expect(h.value).toBe(22);
    expect(h.unit).toBe('%');
    expect(h.label).toBe('5 giờ');
    expect(h.tone).toBe('warn');
    expect(h.resetAt).toBe('20:30 hôm nay');
  });

  test('agy names the model group and takes its lowest window', () => {
    const h = headline(tool('agy', cache.checks.agy!));
    // CLAUDE AND GPT MODELS · 5h · 12% is lower than every Gemini window.
    expect(h.value).toBe(12);
    expect(h.unit).toBe('%');
    expect(h.label).toContain('Claude');
    expect(h.label).toContain('5 giờ');
    expect(h.tone).toBe('bad');
  });

  test('opencode falls back to the lowest key pool when there is no percent window', () => {
    const h = headline(tool('opencode', cache.checks.opencode!));
    // harbor 74.3 vs routeway null: the pool that still reports a value wins.
    expect(h.value).toBe(74.3);
    expect(h.unit).toBe('%');
    expect(h.label).toBe('Key pool');
    expect(h.tone).toBe('ok');
  });

  test('qoder reports raw credits instead of a percent', () => {
    const h = headline(tool('qodercli', cache.checks.qodercli!));
    expect(h.value).toBe(1240);
    expect(h.unit).toBe('credits');
    expect(h.label).toBe('Credit còn lại');
    expect(h.tone).toBe('plain');
  });

  test('a tool that was never checked stays unknown', () => {
    const h = headline(tool('dsh', null));
    expect(h.value).toBeNull();
    expect(h.unit).toBe('%');
    expect(h.label).toBe('Chưa kiểm tra');
    expect(h.tone).toBe('plain');
  });
});

describe('QuotaOverview renders one tile per agent', () => {
  test('five tools produce five buttons with an accessible label', () => {
    const tools = [
      tool('codex', cache.checks.codex!),
      tool('qodercli', cache.checks.qodercli!),
      tool('agy', cache.checks.agy!),
      tool('opencode', cache.checks.opencode!),
      tool('dsh', null),
    ];
    const markup = renderToStaticMarkup(createElement(QuotaOverview, { tools, onOpen: () => {} }));
    expect(markup.match(/class="quota-tile/g)).toHaveLength(5);
    expect(markup).toContain('Codex 22% còn lại, mở Agent CLI');
    expect(markup).toContain('1.240');
    expect(markup).toContain('is-empty-quota');
    expect(markup).toContain('quota-meta');
    expect(markup).toContain('↻ 20:30 hôm nay');
  });

  test('empty quota tile uses neutral dot plain when agent health is ok', () => {
    const okNoQuota: DashboardCheck = {
      checkedAt: 1,
      status: 'ready',
      version: '1.0.0',
      account: { state: 'unknown', label: null, source: 'fixture', reason: null },
      quota: { remaining: null, unit: null, resetAt: null, source: 'fixture', reason: null },
      credits: { remaining: null, unit: null, resetAt: null, source: 'fixture', reason: null },
      quotaWindows: [],
      probes: [],
    };
    const markup = renderToStaticMarkup(
      createElement(QuotaOverview, { tools: [tool('dsh', okNoQuota)], onOpen: () => {} }),
    );
    expect(markup).toContain('is-empty-quota');
    expect(markup).toContain('dot plain');
  });
});
