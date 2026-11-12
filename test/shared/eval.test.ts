import { describe, expect, test } from 'vitest';
import { canonicalModel, estimateCost, evalIdentity, median, rankScore, tokensPerSecond, type ModelPrices } from '../../shared/eval.js';

describe('evaluation contract', () => {
  test('cached input is charged once and absent rates remain unknown', () => {
    const t = { input: 1_000_000, cached: 800_000, output: 100_000, total: 1_100_000 };
    expect(estimateCost(t, { input: 10, cachedInput: 1, output: 50 })).toBeCloseTo(7.8);
    expect(estimateCost(t, { input: null, cachedInput: 1, output: 50 })).toBeNull();
    expect(estimateCost({ ...t, cached: null }, { input: 10, cachedInput: 1, output: 50 })).toBeNull();
    expect(estimateCost({ ...t, cached: 2_000_000 }, { input: 10, cachedInput: 1, output: 50 })).toBeNull();
    expect(estimateCost(t, { input: null, cachedInput: null, output: null, billing: 'included' })).toBe(0);
    expect(estimateCost({ input: 0, cached: null, output: 0, total: 0 }, { input: null, cachedInput: null, output: null })).toBe(0);
  });
  test('a form-entered price reproduces the plan example cost', () => {
    const price = { input: 0.3, cachedInput: 0.006, output: 1.2 };
    expect(estimateCost({ input: 1_000_000, cached: 500_000, output: 100_000, total: 1_100_000 }, price)).toBeCloseTo(0.273);
  });
  test('effective throughput excludes tiny samples and preserves unknown versus zero', () => {
    expect(tokensPerSecond(100, 50, 4999).outTps).toBeNull();
    expect(tokensPerSecond(100, 50, 5000)).toEqual({ outTps: 10, totalTps: 30 });
    expect(tokensPerSecond(null, 0, 5000)).toEqual({ outTps: 0, totalTps: null });
    expect(median([1, 3, 2, 100])).toBe(2.5);
    expect(median([])).toBeNull();
  });
  test('ranking redistributes missing components without turning zero into missing', () => {
    expect(rankScore({ review: .8 })).toBe(8);
    expect(rankScore({ review: .8, success: 0 })).toBeCloseTo(5.333333);
    expect(rankScore({})).toBeNull();
  });
  test('only explicit aliases normalize and runners keep separate identities', () => {
    const prices: ModelPrices = { currency: 'USD', models: { concrete: { input: null, cachedInput: null, output: null, aliases: ['route/concrete'] } }, credits: {}, rankWeights: { review: .5, success: .25, speed: .15, cost: .1 } };
    expect(canonicalModel('route/concrete', prices)).toBe('concrete');
    expect(canonicalModel('qmodel_latest', prices)).toBe('qmodel_latest');
    expect(evalIdentity('opencode', null, 'concrete')).not.toBe(evalIdentity('dsh', null, 'concrete'));
  });
});
