import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, test } from 'vitest';

import type { AgentModel } from '../../shared/model-data.js';
import {
  ModelPicker,
  customModelCandidate,
  isCustomModel,
  modelCostLabel,
  modelTokensLabel,
  partitionModels,
} from '../../web/src/components/ModelPicker.js';

function model(id: string, over: Partial<AgentModel> = {}): AgentModel {
  return { id, label: id, pinned: false, hidden: false, manualRates: {}, calibrated: [], tokens7d: null, ...over };
}

const models: AgentModel[] = [
  model('alpha', { pinned: true, tokens7d: 1_500_000 }),
  model('beta'),
  model('gamma', { hidden: true }),
  model('delta', { pinned: true }),
];

describe('partitionModels', () => {
  test('lists pinned first and leaves hidden collapsed until expanded', () => {
    const collapsed = partitionModels(models, '', false);
    expect(collapsed.pinned.map((row) => row.id)).toEqual(['alpha', 'delta']);
    expect(collapsed.others.map((row) => row.id)).toEqual(['beta']);
    expect(collapsed.hidden).toEqual([]);
    expect(collapsed.hiddenCount).toBe(1);

    const expanded = partitionModels(models, '', true);
    expect(expanded.hidden.map((row) => row.id)).toEqual(['gamma']);
  });

  test('search covers every model, including hidden ones', () => {
    const result = partitionModels(models, 'gam', false);
    expect(result.pinned).toEqual([]);
    expect(result.others.map((row) => row.id)).toEqual(['gamma']);
    expect(result.hidden).toEqual([]);
    expect(result.hiddenCount).toBe(1);
  });
});

describe('model cost and token labels', () => {
  test('never renders a cost column for OpenCode', () => {
    expect(modelCostLabel('opencode', model('x', { manualRates: { credit: 2 } }))).toBeNull();
  });

  test('uses credit/1M for Qoder and the two quota columns for Codex and AGY', () => {
    expect(modelCostLabel('qodercli', model('q', { manualRates: { credit: 2.5 } }))).toBe('2.5 credit/1M');
    expect(modelCostLabel('codex', model('c', { manualRates: { pct5h: 1, pctWeek: 2 } }))).toBe('1 %5h/1M · 2 %tuần/1M');
    expect(modelCostLabel('agy', model('a'))).toBeNull();
  });

  test('tokens used in seven days read as null when missing', () => {
    expect(modelTokensLabel(null)).toBeNull();
    expect(modelTokensLabel(1_500_000)).toBe('1.5M token/7 ngày');
    expect(modelTokensLabel(2500)).toBe('2.5K token/7 ngày');
  });
});

describe('ModelPicker markup', () => {
  test('marks the default option and renders model rows', () => {
    const html = renderToStaticMarkup(createElement(ModelPicker, {
      agent: 'qodercli',
      list: { agent: 'qodercli', defaultModel: 'auto', verified: true, fetchedAt: Date.now(), models },
      value: null,
      onChange: () => undefined,
    }));
    expect(html).toContain('Mặc định (theo config: auto)');
    expect(html).toContain('Đã ẩn (1)');
  });
});

describe('custom model ids', () => {
  test('offers a typed id that is valid and not listed', () => {
    expect(customModelCandidate(models, '  gpt-6.2-sol ')).toBe('gpt-6.2-sol');
    expect(customModelCandidate(models, 'tokenharbor/deepseek-v4.1-flash:free#off')).toBe('tokenharbor/deepseek-v4.1-flash:free#off');
  });

  test('does not offer listed ids, empty text or invalid ids', () => {
    expect(customModelCandidate(models, 'alpha')).toBeNull();
    expect(customModelCandidate(models, '')).toBeNull();
    expect(customModelCandidate(models, 'two words')).toBeNull();
    expect(customModelCandidate(models, '-starts-with-dash')).toBeNull();
  });

  test('marks a selected id outside the list as custom', () => {
    expect(isCustomModel(models, 'gpt-6.2-sol')).toBe(true);
    expect(isCustomModel(models, 'beta')).toBe(false);
    expect(isCustomModel(models, null)).toBe(false);
  });

  test('renders the selected custom model as active with a badge', () => {
    const html = renderToStaticMarkup(createElement(ModelPicker, {
      agent: 'codex',
      list: { agent: 'codex', models, defaultModel: 'alpha', verified: true } as never,
      value: 'gpt-6.2-sol',
      onChange: () => {},
    }));
    expect(html).toContain('data-model-id="gpt-6.2-sol"');
    expect(html).toContain('nhập tay');
    expect(html).toContain('--model');
  });
});
