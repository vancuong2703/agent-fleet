import { describe, expect, test } from 'vitest';
import type { EvalRow, ModelPrices } from '../../shared/eval.js';
import { benchAgeDays, DASH, DEFAULT_SORT, isBenchStale, mergeEvalRowsByModel, num, pct, score, sortEvalRows, tok, tps, usd, validatePrices } from '../../web/src/ui/Eval.js';

function row(id: string, overrides: Partial<EvalRow> = {}): EvalRow {
  return {
    id, model: id, agent: 'codex', provider: null, identityVerified: true, runs: 4, successRate: 0.5, avgDurationMs: 10_000,
    tokens: { input: 100, cached: 20, output: 50, total: 150 },
    speed: { outTps: 5, totalTps: 15, samples: 2 },
    review: { count: 2, scored: 2, avgScore: 5, defects: 1, pass: 1, partial: 1, fail: 0 },
    bench: [], cost: { usd: 1, equivalentUsd: 1, basis: 'price', perRunUsd: 0.25, coverage: 1, totalRuns: 4 },
    rank: 1, rankScore: 5, provisional: false, warnings: [], ...overrides,
  };
}

describe('formatters keep unknown apart from a real zero', () => {
  test('unknown is a dash; zero prints as a value', () => {
    expect(num(null)).toBe(DASH); expect(num(undefined)).toBe(DASH); expect(num(NaN)).toBe(DASH);
    expect(num(0)).toBe('0'); expect(pct(0)).toBe('0%'); expect(usd(0)).toBe('$0.00');
    expect(tok(0)).toBe('0'); expect(tps(0)).toBe('0.0'); expect(score(0)).toBe('0.0');
  });
  test('real values are formatted without inventing data', () => {
    expect(pct(0.916)).toBe('91.6%'); expect(usd(1.2345)).toBe('$1.23'); expect(usd(0.004)).toBe('$0.0040');
    expect(tok(1_560_000)).toBe('1.56M'); expect(tok(2_400)).toBe('2.4k'); expect(tok(999)).toBe('999');
    expect(num(12.34, 1)).toBe('12.3');
  });
});

describe('sortEvalRows is stable and sinks unknown values', () => {
  const rows = [
    row('a', { rank: 2, userScore: 80, review: { count: 1, scored: 1, avgScore: 8, defects: 0, pass: 1, partial: 0, fail: 0 } }),
    row('b', { rank: null, userScore: null, review: { count: 0, scored: 0, avgScore: null, defects: 0, pass: 0, partial: 0, fail: 0 } }),
    row('c', { rank: 1, userScore: 40, review: { count: 1, scored: 1, avgScore: 4, defects: 3, pass: 0, partial: 0, fail: 1 } }),
    row('d', { rank: null, userScore: null, review: { count: 0, scored: 0, avgScore: null, defects: 0, pass: 0, partial: 0, fail: 0 } }),
  ];
  test('rank ascending keeps the provisional rows last', () => {
    expect(sortEvalRows(rows, { key: 'rank', dir: 'asc' }).map(item => item.id)).toEqual(['c', 'a', 'b', 'd']);
  });
  test('score descending puts a real score above an unknown one', () => {
    expect(sortEvalRows(rows, { key: 'score', dir: 'desc' }).map(item => item.id)).toEqual(['a', 'c', 'b', 'd']);
  });
  test('a second sort of the same list is still deterministic', () => {
    const once = sortEvalRows(rows, { key: 'success', dir: 'desc' });
    const twice = sortEvalRows(once, { key: 'success', dir: 'desc' });
    expect(twice.map(item => item.id)).toEqual(once.map(item => item.id));
  });
  test('every column has a default direction', () => {
    expect(Object.keys(DEFAULT_SORT)).toHaveLength(9);
  });
});

describe('bench freshness', () => {
  const now = Date.parse('2026-11-11T00:00:00Z');
  test('an old web score is flagged, a recent one is not', () => {
    expect(isBenchStale(now - 30 * 86_400_000, now)).toBe(false);
    expect(isBenchStale(now - 120 * 86_400_000, now)).toBe(true);
    expect(benchAgeDays(now - 120 * 86_400_000, now)).toBe(120);
  });
  test('an unknown measuredAt cannot read as fresh', () => {
    expect(isBenchStale(null, now)).toBe(true); expect(benchAgeDays(null, now)).toBeNull();
  });
});

describe('validatePrices rejects a partial or malformed file before PUT', () => {
  const valid = { currency: 'USD' as const, models: { 'a/b': { input: 1, cachedInput: 0, output: 2 } }, credits: {}, rankWeights: { review: 0.5, success: 0.25, speed: 0.15, cost: 0.1 } };
  test('a complete file passes through', () => {
    expect(validatePrices(valid)).toBe(valid);
  });
  test('null rates are allowed (unknown price stays unknown)', () => {
    const partial = { ...valid, models: { 'a/b': { input: null, cachedInput: null, output: null } } };
    expect(validatePrices(partial)).toBe(partial);
  });
  test('a wrong currency, weights or rate type throws', () => {
    expect(() => validatePrices({ ...valid, currency: 'EUR' })).toThrow();
    expect(() => validatePrices({ ...valid, rankWeights: { review: 0.5 } })).toThrow();
    expect(() => validatePrices({ ...valid, models: { 'a/b': { input: 'free', cachedInput: 0, output: 1 } } })).toThrow();
    expect(() => validatePrices('not json')).toThrow();
  });
});

describe('mergeEvalRowsByModel unifies shared non-generic models and preserves generic placeholders', () => {
  test('merges opencode and dsh rows for the same canonical model while keeping unknown and dsh-profile distinct', () => {
    const prices: ModelPrices = {
      currency: 'USD',
      models: {
        'deepseek-flash': { input: 0.3, cachedInput: 0.006, output: 1.2, aliases: ['opencode/deepseek-flash'], userScore: 92 },
      },
      credits: {},
      rankWeights: { review: 0.5, success: 0.25, speed: 0.15, cost: 0.1 },
    };
    const input: EvalRow[] = [
      row('opencode-ds', {
        agent: 'opencode',
        model: 'opencode/deepseek-flash',
        runs: 2,
        tokens: { input: 1000, cached: 200, output: 300, total: 1300 },
        review: { count: 1, scored: 1, avgScore: 8, defects: 1, pass: 1, partial: 0, fail: 0 },
        cost: { usd: 0.5, equivalentUsd: 0.5, basis: 'price', perRunUsd: 0.25, coverage: 2, totalRuns: 2 },
        rank: 2,
      }),
      row('dsh-ds', {
        agent: 'dsh',
        model: 'deepseek-flash',
        runs: 4,
        tokens: { input: 2000, cached: 500, output: 700, total: 2700 },
        review: { count: 2, scored: 2, avgScore: 9.5, defects: 0, pass: 2, partial: 0, fail: 0 },
        cost: { usd: 1.0, equivalentUsd: 1.0, basis: 'price', perRunUsd: 0.25, coverage: 4, totalRuns: 4 },
        rank: 1,
      }),
      row('codex-unknown', { agent: 'codex', model: 'unknown', runs: 3 }),
      row('dsh-profile', { agent: 'dsh', model: 'dsh-profile', runs: 1 }),
    ];

    const merged = mergeEvalRowsByModel(input, prices);
    expect(merged).toHaveLength(3);
    const ds = merged.find(item => item.model === 'deepseek-flash')!;
    expect(ds.agents).toEqual(['opencode', 'dsh']);
    expect(ds.runs).toBe(6);
    expect(ds.tokens).toEqual({ input: 3000, cached: 700, output: 1000, total: 4000 });
    expect(ds.review.avgScore).toBeCloseTo((8 * 1 + 9.5 * 2) / 3, 6);
    expect(ds.cost.usd).toBeCloseTo(1.5, 6);
    expect(ds.userScore).toBe(92);
    expect(ds.rank).toBe(1);

    expect(merged.some(item => item.agent === 'codex' && item.model === 'unknown')).toBe(true);
    expect(merged.some(item => item.agent === 'dsh' && item.model === 'dsh-profile')).toBe(true);
  });
});
