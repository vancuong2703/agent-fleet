import { describe, expect, test } from 'vitest';
import { estimateCost, type ModelPrices } from '../../shared/eval.js';
import { parsePriceField, upsertModelPrice } from '../../web/src/ui/PriceEditor.js';

const prices: ModelPrices = {
  currency: 'USD',
  models: {
    concrete: {
      input: 1, cachedInput: 0.1, output: 2, billing: 'api', aliases: ['route/concrete'],
      equivalentOf: 'other', source: 'https://example.com/pricing', updatedAt: '2026-11-01', note: 'old note',
    },
  },
  credits: {},
  rankWeights: { review: 0.5, success: 0.25, speed: 0.15, cost: 0.1 },
};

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
});
