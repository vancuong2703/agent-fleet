import { describe, expect, test } from 'vitest';
import {
  canonicalModel, estimateCost, estimateMarketCost, evalIdentity, hasConfiguredPrice, isGenericModelName,
  median, rankScore, resolveMarketPrice, tokensPerSecond, type ModelPrices,
} from '../../shared/eval.js';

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
  test('agent-scoped aliases resolve generic placeholders per agent without affecting others', () => {
    const prices: ModelPrices = {
      currency: 'USD',
      models: {
        'gpt-5': { input: 2, cachedInput: 0.5, output: 8, aliases: ['codex:unknown'] },
        'dsh:dsh-profile': { input: 1, cachedInput: 0.25, output: 4 },
        unknown: { input: 99, cachedInput: 99, output: 99 },
      },
      credits: {},
      rankWeights: { review: .5, success: .25, speed: .15, cost: .1 },
    };
    expect(canonicalModel('unknown', prices, 'codex')).toBe('gpt-5');
    expect(canonicalModel('unknown', prices, 'dsh')).toBe('unknown');
    expect(canonicalModel('unknown', prices)).toBe('unknown');
    expect(canonicalModel('dsh-profile', prices, 'dsh')).toBe('dsh:dsh-profile');
    expect(resolveMarketPrice('unknown', prices, 'codex')?.output).toBe(8);
    expect(resolveMarketPrice('unknown', prices, 'dsh')?.output).toBe(99);
    const tokens = { input: 1_000_000, cached: 0, output: 0, total: 1_000_000 };
    expect(estimateMarketCost(tokens, 'unknown', prices, 'codex')).toBeCloseTo(2);
    expect(estimateMarketCost(tokens, 'unknown', prices, 'dsh')).toBeCloseTo(99);
  });
  test('isGenericModelName detects generic placeholder names', () => {
    expect(isGenericModelName('unknown')).toBe(true);
    expect(isGenericModelName(' AUTO ')).toBe(true);
    expect(isGenericModelName('dsh-profile')).toBe(true);
    expect(isGenericModelName('qmodel_38max')).toBe(true);
    expect(isGenericModelName('gpt-5')).toBe(false);
    expect(isGenericModelName('dsh')).toBe(false);
  });
  test('stray unpriced generic entries do not hijack canonicalModel alias resolution', () => {
    const prices: ModelPrices = {
      currency: 'USD',
      models: {
        unknown: { input: null, cachedInput: null, output: null },
        'gpt-5': { input: 2, cachedInput: 0.5, output: 8, aliases: ['codex:unknown'] },
        'dsh-profile': { input: null, cachedInput: null, output: null },
        'deepseek-v4': { input: 0.3, cachedInput: 0.006, output: 1.2, aliases: ['dsh-profile'] },
      },
      credits: {},
      rankWeights: { review: .5, success: .25, speed: .15, cost: .1 },
    };
    expect(canonicalModel('unknown', prices, 'codex')).toBe('gpt-5');
    expect(canonicalModel('unknown', prices, 'opencode')).toBe('unknown');
    expect(canonicalModel('dsh-profile', prices, 'dsh')).toBe('deepseek-v4');
    expect(hasConfiguredPrice(prices.models.unknown)).toBe(false);
    expect(hasConfiguredPrice({ input: null, cachedInput: null, output: null, userScore: 80 })).toBe(true);
    expect(hasConfiguredPrice({ input: null, cachedInput: null, output: null, equivalentOf: 'gpt-5' })).toBe(true);
  });
});
