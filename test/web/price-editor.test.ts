import { describe, expect, test } from 'vitest';
import { estimateCost, type EvalRow, type ModelPrices } from '../../shared/eval.js';
import {
  aggregateUsageByModel,
  assignModelAlias,
  createModelEntry,
  parsePriceField,
  parseUserScoreField,
  PriceEditor,
  removeModelAlias,
  renameModelKey,
  upsertModelPrice,
} from '../../web/src/ui/PriceEditor.js';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';

const prices: ModelPrices = {
  currency: 'USD',
  models: {
    concrete: {
      input: 1, cachedInput: 0.1, output: 2, billing: 'api', aliases: ['route/concrete'],
      equivalentOf: 'other', source: 'https://example.com/pricing', updatedAt: '2026-11-01', note: 'old note',
      userScore: 85,
    },
  },
  credits: {},
  rankWeights: { review: 0.5, success: 0.25, speed: 0.15, cost: 0.1 },
};

function makeEvalRow(overrides: Partial<EvalRow> = {}): EvalRow {
  return {
    id: JSON.stringify(['opencode', null, 'concrete']),
    model: 'concrete',
    agent: 'opencode',
    provider: null,
    identityVerified: true,
    runs: 2,
    successRate: 1,
    avgDurationMs: 10_000,
    tokens: { input: 1_000_000, cached: 0, output: 100_000, total: 1_100_000 },
    speed: { outTps: 10, totalTps: 20, samples: 2 },
    review: { count: 0, scored: 0, avgScore: null, defects: 0, pass: 0, partial: 0, fail: 0 },
    bench: [],
    cost: { usd: null, equivalentUsd: null, basis: 'none', perRunUsd: null, coverage: 0, totalRuns: 2 },
    rank: null,
    rankScore: null,
    provisional: true,
    warnings: [],
    ...overrides,
  };
}

describe('parsePriceField keeps blank apart from zero', () => {
  test('a blank field is unknown, not free', () => {
    expect(parsePriceField('')).toBeNull();
    expect(parsePriceField('   ')).toBeNull();
  });
  test('numbers parse as typed, including zero', () => {
    expect(parsePriceField('0.3')).toBe(0.3);
    expect(parsePriceField('0')).toBe(0);
    expect(parsePriceField(' 12.5 ')).toBe(12.5);
  });
  test('negative and non-numeric rates throw instead of saving garbage', () => {
    expect(() => parsePriceField('-1')).toThrow('Giá phải ≥ 0');
    expect(() => parsePriceField('abc')).toThrow('Giá phải ≥ 0');
    expect(() => parsePriceField('NaN')).toThrow('Giá phải ≥ 0');
  });
});

describe('upsertModelPrice patches one key without losing its metadata', () => {
  test('editing rates removes legacy free billing and the form offers no free/included mode', () => {
    const next = upsertModelPrice(prices, 'concrete', { input: .3, cachedInput: .0015, output: .6, billing: 'free' });
    expect(next.models.concrete!.billing).toBe('api');
    const html = renderToStaticMarkup(createElement(PriceEditor, { value: next, onChange() {}, language: 'en' }));
    expect(html).not.toContain('<select');
    expect(html).not.toContain('Free');
    expect(html).not.toContain('Included');
  });
  test('editing an aliased key keeps aliases, equivalentOf and source', () => {
    const next = upsertModelPrice(prices, 'concrete', { input: 2, cachedInput: 0.2, output: 4, billing: 'api' });
    expect(next.models.concrete).toMatchObject({
      input: 2, cachedInput: 0.2, output: 4, billing: 'api',
      aliases: ['route/concrete'], equivalentOf: 'other', source: 'https://example.com/pricing',
    });
    expect(next.models.concrete!.updatedAt).toBe(new Date().toISOString().slice(0, 10));
    expect(prices.models.concrete!.input).toBe(1);
  });
  test('a new key is added with null rates and never merges into an alias row', () => {
    const next = upsertModelPrice(prices, 'tokenharbor/deepseek-v4.1-flash-1017', { input: null, cachedInput: null, output: null });
    expect(next.models['tokenharbor/deepseek-v4.1-flash-1017']).toMatchObject({ input: null, cachedInput: null, output: null });
    expect(next.models['route/concrete']).toBeUndefined();
    expect(next.models.concrete!.aliases).toEqual(['route/concrete']);
  });
  test('the resulting price feeds estimateCost at the documented rates', () => {
    const next = upsertModelPrice(prices, 'deepseek-flash', { input: 0.3, cachedInput: 0.006, output: 1.2, billing: 'api' });
    const cost = estimateCost(
      { input: 1_000_000, cached: 500_000, output: 100_000, total: 1_100_000 },
      next.models['deepseek-flash'],
    );
    expect(cost).toBeCloseTo(0.273, 6);
  });
  test('editing price preserves existing userScore unless updated', () => {
    const next = upsertModelPrice(prices, 'concrete', { input: 2, cachedInput: 0.2, output: 4 });
    expect(next.models.concrete!.userScore).toBe(85);
    const updated = upsertModelPrice(next, 'concrete', { userScore: 91.5 });
    expect(updated.models.concrete!.userScore).toBe(91.5);
  });
});

describe('parseUserScoreField validates 0..100 self-rating score', () => {
  test('blank stays null; valid scores round to 1 decimal place', () => {
    expect(parseUserScoreField('')).toBeNull();
    expect(parseUserScoreField('   ')).toBeNull();
    expect(parseUserScoreField('0')).toBe(0);
    expect(parseUserScoreField('88.54')).toBe(88.5);
    expect(parseUserScoreField('100')).toBe(100);
  });
  test('out-of-range or non-numeric scores throw', () => {
    expect(() => parseUserScoreField('-1')).toThrow('Điểm phải từ 0 đến 100');
    expect(() => parseUserScoreField('101')).toThrow('Điểm phải từ 0 đến 100');
    expect(() => parseUserScoreField('NaN')).toThrow('Điểm phải từ 0 đến 100');
    expect(() => parseUserScoreField('abc')).toThrow('Điểm phải từ 0 đến 100');
  });
});

describe('assignModelAlias, removeModelAlias and createModelEntry manage aliases cleanly', () => {
  test('assignModelAlias merges aliases, deletes source key and rewrites equivalentOf', () => {
    const base: ModelPrices = {
      ...prices,
      models: {
        ...prices.models,
        'alias-route': { input: null, cachedInput: null, output: null, aliases: ['legacy/route'] },
        follower: { input: null, cachedInput: null, output: null, equivalentOf: 'alias-route' },
      },
    };
    const next = assignModelAlias(base, 'alias-route', 'concrete');
    expect(next.models['alias-route']).toBeUndefined();
    expect(next.models.concrete!.aliases).toEqual(['route/concrete', 'alias-route', 'legacy/route']);
    expect(next.models.follower!.equivalentOf).toBe('concrete');
  });

  test('removeModelAlias removes only the chosen alias', () => {
    const next = removeModelAlias(prices, 'concrete', 'route/concrete');
    expect(next.models.concrete!.aliases).toBeUndefined();
  });

  test('createModelEntry creates a new model and maps aliasToMap onto it', () => {
    const next = createModelEntry(prices, 'deepseek-v4.1-flash', { userScore: 90 }, 'dsh:dsh-profile');
    expect(next.models['deepseek-v4.1-flash']).toMatchObject({
      input: null,
      cachedInput: null,
      output: null,
      billing: 'api',
      userScore: 90,
      aliases: ['dsh:dsh-profile'],
    });
  });

  test('renameModelKey renames model, merges existing target, keeps aliases and updates equivalentOf', () => {
    const base: ModelPrices = {
      ...prices,
      models: {
        'provider/long-model-name:free': {
          input: 0.3,
          cachedInput: 0.006,
          output: 1.2,
          userScore: 92,
          note: 'fast',
          source: 'https://example.com/ds',
          equivalentOf: 'concrete',
          aliases: ['short-ds', 'provider/long-model-name:free'],
        },
        'short-ds': {
          input: null,
          cachedInput: null,
          output: null,
          aliases: ['legacy-ds'],
        },
        follower: {
          input: null,
          cachedInput: null,
          output: null,
          equivalentOf: 'provider/long-model-name:free',
        },
      },
    };
    const next = renameModelKey(base, 'provider/long-model-name:free', 'short-ds');
    expect(next.models['provider/long-model-name:free']).toBeUndefined();
    expect(next.models['short-ds']).toMatchObject({
      input: 0.3,
      cachedInput: 0.006,
      output: 1.2,
      userScore: 92,
      note: 'fast',
      source: 'https://example.com/ds',
      equivalentOf: 'concrete',
      aliases: ['legacy-ds', 'provider/long-model-name:free'],
    });
    expect(next.models.follower!.equivalentOf).toBe('short-ds');
  });
});

describe('aggregateUsageByModel unifies mapped models across agents and separates generic placeholders', () => {
  test('sums tokens and live cost across opencode + dsh while keeping codex:unknown and dsh:dsh-profile separate', () => {
    const evalRows: EvalRow[] = [
      makeEvalRow({
        id: 'r1',
        agent: 'opencode',
        model: 'concrete',
        runs: 2,
        tokens: { input: 1_000_000, cached: 0, output: 100_000, total: 1_100_000 },
      }),
      makeEvalRow({
        id: 'r2',
        agent: 'dsh',
        model: 'route/concrete',
        priceKey: 'route/concrete',
        runs: 3,
        tokens: { input: 2_000_000, cached: 1_000_000, output: 200_000, total: 2_200_000 },
      }),
      makeEvalRow({
        id: 'r3',
        agent: 'codex',
        model: 'unknown',
        runs: 4,
        tokens: { input: 500_000, cached: 0, output: 50_000, total: 550_000 },
      }),
      makeEvalRow({
        id: 'r4',
        agent: 'dsh',
        model: 'dsh-profile',
        runs: 1,
        tokens: { input: 300_000, cached: 0, output: 30_000, total: 330_000 },
      }),
      makeEvalRow({
        id: 'r5',
        agent: 'agy',
        model: 'gemini-3.8-flash-high',
        runs: 2,
        tokens: { input: 400_000, cached: 0, output: 40_000, total: 440_000 },
      }),
    ];

    const agg = aggregateUsageByModel(evalRows, prices);
    expect(agg.byModel.concrete).toMatchObject({
      key: 'concrete',
      runs: 5,
      agents: ['opencode', 'dsh'],
      tokens: { input: 3_000_000, cached: 1_000_000, output: 300_000, total: 3_300_000 },
    });
    // opencode: 1*1 + 0.1*2 = $1.20; dsh: 1*1 + 1*0.1 + 0.2*2 = $1.50 -> $2.70
    expect(agg.byModel.concrete!.totalCostUsd).toBeCloseTo(2.7, 6);
    expect(agg.totalCostUsd).toBeCloseTo(2.7, 6);
    expect(agg.totalTokens).toBe(4_620_000);
    expect(agg.unmapped.map(u => u.aliasId)).toEqual(['codex:unknown', 'dsh:dsh-profile', 'gemini-3.8-flash-high']);
  });

  test('keeps stray unpriced or priced generic keys from swallowing generic usage rows', () => {
    const withStrayGeneric: ModelPrices = {
      ...prices,
      models: {
        ...prices.models,
        unknown: { input: null, cachedInput: null, output: null },
        'dsh-profile': { input: 1, cachedInput: 0.1, output: 2 },
      },
    };
    const evalRows: EvalRow[] = [
      makeEvalRow({ id: 'r-u', agent: 'codex', model: 'unknown', runs: 2 }),
      makeEvalRow({ id: 'r-d', agent: 'dsh', model: 'dsh-profile', runs: 1 }),
    ];
    const agg = aggregateUsageByModel(evalRows, withStrayGeneric);
    expect(agg.byModel.unknown).toBeUndefined();
    expect(agg.byModel['dsh-profile']).toBeUndefined();
    expect(agg.unmapped.map(u => u.aliasId)).toEqual(['codex:unknown', 'dsh:dsh-profile']);
  });
});

describe('PriceEditor SSR unified 5-column layout', () => {
  test('renders score/100 input, tokens, unit prices, live USD total, pre-filled unmapped inputs, rename button and filters unpriced generic rows', () => {
    const withStrayUnknown: ModelPrices = {
      ...prices,
      models: {
        ...prices.models,
        unknown: { input: null, cachedInput: null, output: null },
      },
    };
    const evalRows: EvalRow[] = [
      makeEvalRow({
        id: 'r1',
        agent: 'opencode',
        model: 'concrete',
        runs: 2,
        tokens: { input: 1_000_000, cached: 0, output: 100_000, total: 1_100_000 },
      }),
      makeEvalRow({
        id: 'r2',
        agent: 'dsh',
        model: 'dsh-profile',
        runs: 1,
        tokens: { input: 500_000, cached: 0, output: 50_000, total: 550_000 },
      }),
      makeEvalRow({
        id: 'r3',
        agent: 'agy',
        model: 'gemini-3.8-flash-high',
        runs: 1,
        tokens: { input: 200_000, cached: 0, output: 20_000, total: 220_000 },
      }),
    ];
    const html = renderToStaticMarkup(createElement(PriceEditor, {
      value: withStrayUnknown,
      onChange() {},
      language: 'en',
      evalRows,
    }));
    expect(html).toContain('concrete · Score /100');
    expect(html).toContain('concrete · Input USD/1M');
    expect(html).toContain('1.1M');
    expect(html).toContain('$1.20');
    expect(html).toContain('dsh-profile');
    expect(html).toContain('value="gemini-3.8-flash-high"');
    expect(html).toContain('Create &amp; map');
    expect(html).toContain('Rename');
    expect(html).not.toContain('data-price-key="unknown"');
    expect(html).not.toContain('<select');
    expect(html).not.toContain('Free');
    expect(html).not.toContain('Included');
  });
});
