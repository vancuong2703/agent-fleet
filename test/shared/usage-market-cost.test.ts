import { describe, expect, test } from 'vitest';
import { estimateCost, estimateMarketCost, type EvalTokens, type ModelPrices } from '../../shared/eval.js';

const tokens: EvalTokens = { input: 1_000_000, cached: 800_000, output: 100_000, total: 1_100_000 };
const prices: ModelPrices = {
  currency: 'USD', credits: {}, rankWeights: { review: .5, success: .25, speed: .15, cost: .1 },
  models: {
    api: { input: 10, cachedInput: 1, output: 50, aliases: ['provider/api'] },
    free: { input: 0, cachedInput: 0, output: 0, billing: 'free', equivalentOf: 'api', aliases: ['route/free'] },
    included: { input: null, cachedInput: null, output: null, billing: 'included', equivalentOf: 'free' },
    unknown: { input: null, cachedInput: null, output: null },
    equal: { input: 2, cachedInput: 2, output: 3 },
    zero: { input: 0, cachedInput: 0, output: 0 },
    'free-only': { input: 0, cachedInput: 0, output: 0, billing: 'free' },
  },
};

describe('market value is separate from billed cost', () => {
  test.each(['api', 'free', 'included'] as const)('entered rates win over equivalentOf and legacy %s billing', billing => {
    const p = structuredClone(prices);
    p.models.route = { input: .3, cachedInput: .0015, output: .6, billing, equivalentOf: 'api' };
    expect(estimateMarketCost({ input: 1000000, cached: 500000, output: 100000, total: 1100000 }, 'route', p)).toBeCloseTo(.21075);
  });
  test.each(['api', 'provider/api', 'free', 'route/free', 'included'])('resolves %s without charging cache twice', model => {
    expect(estimateMarketCost(tokens, model, prices)).toBeCloseTo(7.8);
  });
  test('does not change existing free/included billed estimates or mutate prices', () => {
    const original = structuredClone(prices);
    expect(estimateCost(tokens, prices.models.free)).toBe(0);
    expect(estimateCost(tokens, prices.models.included)).toBe(0);
    expect(estimateMarketCost(tokens, 'included', prices)).toBeCloseTo(7.8);
    expect(prices).toEqual(original);
  });
  test.each(['missing', 'unknown', 'free-only', 'constructor', '__proto__'])('keeps unpriced model %s unknown', model => {
    expect(estimateMarketCost(tokens, model, prices)).toBeNull();
  });
  test('follows explicit equivalent chains and resolves aliases on every hop', () => {
    const p = structuredClone(prices);
    p.models.included.equivalentOf = 'route/free';
    p.models.free.equivalentOf = 'provider/api';
    expect(estimateMarketCost(tokens, 'included', p)).toBeCloseTo(7.8);
  });
  test('fails closed for missing targets and cycles, including alias cycles', () => {
    const p = structuredClone(prices);
    p.models.free.equivalentOf = 'missing';
    expect(estimateMarketCost(tokens, 'free', p)).toBeNull();
    p.models.free.equivalentOf = 'included';
    expect(estimateMarketCost(tokens, 'included', p)).toBeNull();
    p.models.free.equivalentOf = 'route/free';
    expect(estimateMarketCost(tokens, 'free', p)).toBeNull();
  });
  test('unknown cache is priceable only for equal input rates or zero input', () => {
    expect(estimateMarketCost({ ...tokens, cached: null }, 'api', prices)).toBeNull();
    expect(estimateMarketCost({ ...tokens, cached: null }, 'equal', prices)).toBeCloseTo(2.3);
    expect(estimateMarketCost({ input: 0, cached: null, output: 100_000, total: 100_000 }, 'api', prices)).toBe(5);
  });
  test('preserves measured zero and requires only the rates for nonzero counts', () => {
    expect(estimateMarketCost({ input: 0, cached: null, output: 0, total: 0 }, 'unknown', prices)).toBe(0);
    expect(estimateMarketCost(tokens, 'zero', prices)).toBe(0);
    const p = structuredClone(prices);
    p.models.api.input = null;
    expect(estimateMarketCost({ ...tokens, cached: tokens.input }, 'api', p)).toBeCloseTo(6);
    expect(estimateMarketCost(tokens, 'api', p)).toBeNull();
  });
  test.each([
    { ...tokens, input: null }, { ...tokens, output: null }, { ...tokens, cached: 1_000_001 },
    { ...tokens, input: -1 }, { ...tokens, output: Number.NaN },
  ])('rejects incomplete or invalid token breakdown %j', value => {
    expect(estimateMarketCost(value, 'api', prices)).toBeNull();
  });
  test.each([-1, Number.NaN, Number.POSITIVE_INFINITY])('invalid cache %s is not a missing breakdown', cached => {
    expect(estimateMarketCost({ ...tokens, cached }, 'equal', prices)).toBeNull();
  });
});
