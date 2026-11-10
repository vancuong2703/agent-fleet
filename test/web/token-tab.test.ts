import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, test } from 'vitest';

import type { RunModelUsage } from '../../shared/model-data.js';
import { TokenTab, formatTokenValue, mergeUsageRows } from '../../web/src/ui/TokenTab.js';

function row(over: Partial<RunModelUsage> = {}): RunModelUsage {
  return {
    runId: 'r-1', taskId: 't-1', agent: 'qodercli', model: 'qfmodel', provider: null, day: '2026-11-09',
    inputTokens: 100, cachedInputTokens: null, outputTokens: 40, reasoningTokens: null,
    tokenSource: 'reported', credits: null, billable: null, creditSource: null, updatedAt: 0, ...over,
  };
}

describe('formatTokenValue', () => {
  test('renders a missing token count as an em dash, never a zero', () => {
    expect(formatTokenValue(null)).toBe('—');
    expect(formatTokenValue(0)).toBe('0');
    expect(formatTokenValue(1500)).toBe('1.5K');
  });
});

describe('TokenTab markup', () => {
  test('marks measured tokens with a heavy approximation sign', () => {
    const html = renderToStaticMarkup(createElement(TokenTab, { agent: 'qodercli', rows: [row({ tokenSource: 'measured' })], loading: false, error: null }));
    expect(html).toContain('≈');
    expect(html).toContain('Fleet đo');
  });

  test('source header shares the cell alignment class so the column lines up', () => {
    const html = renderToStaticMarkup(createElement(TokenTab, { agent: 'opencode', rows: [row({ agent: 'opencode' })], loading: false, error: null }));
    expect(html).toContain('<th class="token-source">Nguồn</th>');
    expect(html).toMatch(/<td class="token-source"[^>]*>/);
  });

  test('renders a converted credit in italics with its tooltip', () => {
    const html = renderToStaticMarkup(createElement(TokenTab, {
      agent: 'qodercli',
      rows: [row({ credits: 0.2, creditSource: 'converted' })],
      loading: false, error: null,
    }));
    expect(html).toContain('token-converted');
    expect(html).toContain('Quy đổi từ tỉ lệ / 1M token.');
  });

  test('renders a null cell as an em dash and keeps the reported credit plain', () => {
    const html = renderToStaticMarkup(createElement(TokenTab, {
      agent: 'qodercli',
      rows: [row({ inputTokens: null, credits: 1, creditSource: 'reported' })],
      loading: false, error: null,
    }));
    expect(html).toContain('—');
    expect(html).not.toContain('token-converted');
  });

  test('never hides a failure behind an empty table', () => {
    const html = renderToStaticMarkup(createElement(TokenTab, { agent: 'codex', rows: [], loading: false, error: 'boom' }));
    expect(html).toContain('boom');
  });
});

describe('mergeUsageRows', () => {
  test('keeps one row per run and model with the incoming value winning', () => {
    const merged = mergeUsageRows(
      [row({ inputTokens: 10 })],
      [row({ inputTokens: 25, updatedAt: 5 })],
    );
    expect(merged).toHaveLength(1);
    expect(merged[0]!.inputTokens).toBe(25);
  });

  test('keeps rows for different models of the same run', () => {
    const merged = mergeUsageRows([row()], [row({ model: 'Qwen3.8-Flash' })]);
    expect(merged.map((entry) => entry.model).sort()).toEqual(['Qwen3.8-Flash', 'qfmodel']);
  });
});
