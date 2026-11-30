import { describe, expect, test } from 'vitest';
import type { UsageReport, UsageReportDay, UsageMarketCost } from '../../shared/usage-report.js';
import { DEFAULT_USD_VND } from '../../shared/usage-report.js';
import {
  DASH,
  buildDailyBars,
  costCoverage,
  coverageLabel,
  dailyBarMax,
  formatFullDay,
  formatMoney,
  formatUsd,
  formatVnd,
  hasDayActivity,
  hasUsageEntries,
  parseVndRate,
  readStoredRate,
  reportForWindow,
  shortDay,
  writeStoredRate,
} from '../../web/src/ui/usage-report.js';

const t = (en: string, vi: string) => vi;

function cost(over: Partial<UsageMarketCost> = {}): UsageMarketCost {
  return { marketUsd: 1.5, pricedEntries: 3, totalEntries: 3, ...over };
}

function day(over: Partial<UsageReportDay> = {}): UsageReportDay {
  return {
    day: '2026-11-13',
    tokens: { input: 1000, cached: 400, output: 200, total: 1200 },
    cost: cost(),
    runs: 2,
    ...over,
  };
}

function report(over: Partial<UsageReport> = {}): UsageReport {
  return {
    days: 7,
    generatedAt: 0,
    totals: { tokens: { input: 1000, cached: 400, output: 200, total: 1200 }, cost: cost(), runs: 2 },
    byAgent: [{ agent: 'codex', tokens: { input: 1000, cached: 400, output: 200, total: 1200 }, cost: cost(), runs: 2 }],
    byModel: [{ agent: 'codex', provider: 'openai', model: 'gpt-x', tokens: { input: 1000, cached: 400, output: 200, total: 1200 }, cost: cost(), runs: 2 }],
    daily: [day()],
    ...over,
  };
}

describe('formatUsd keeps "not priced" apart from free', () => {
  test('null and NaN are a dash, a real zero is $0.00', () => {
    expect(formatUsd(null)).toBe(DASH);
    expect(formatUsd(undefined)).toBe(DASH);
    expect(formatUsd(Number.NaN)).toBe(DASH);
    expect(formatUsd(0)).toBe('$0.00');
  });
  test('small values keep four decimals, larger ones two', () => {
    expect(formatUsd(0.000001)).toBe('<$0.0001');
    expect(formatUsd(0.0012)).toBe('$0.0012');
    expect(formatUsd(0.5)).toBe('$0.50');
    expect(formatUsd(12.345)).toBe('$12.35');
  });
});

describe('formatVnd groups on display only', () => {
  test('converts at the given rate with the Vietnamese dot grouping', () => {
    expect(formatVnd(1, 25870)).toBe('25.870\u00a0₫');
    expect(formatVnd(0.5, DEFAULT_USD_VND.rate)).toBe('12.935\u00a0₫');
    expect(formatVnd(1000, 25870)).toBe('25.870.000\u00a0₫');
    expect(formatVnd(0.000001, 25870)).toBe('<1\u00a0₫');
    expect(formatVnd(1.234, 25870)).toBe('31.924\u00a0₫');
  });
  test('an unknown value or a non-positive rate stays a dash', () => {
    expect(formatVnd(null, 25870)).toBe(DASH);
    expect(formatVnd(1, null)).toBe(DASH);
    expect(formatVnd(1, 0)).toBe(DASH);
    expect(formatVnd(1, -5)).toBe(DASH);
  });
});

describe('formatMoney picks the presentation currency', () => {
  test('EN shows USD, VI shows VND', () => {
    expect(formatMoney(0.5, 'en', 25870)).toBe('$0.50');
    expect(formatMoney(0.5, 'vi', 25870)).toBe('12.935\u00a0₫');
    expect(formatMoney(null, 'vi', 25870)).toBe(DASH);
  });
});

describe('parseVndRate accepts only positive finite numbers', () => {
  test.each([
    ['', null], ['   ', null], ['0', null], ['-1', null], ['abc', null], ['NaN', null], ['Infinity', null],
    ['25870', 25870], ['25.870', 25870], [' 25870 ', 25870], ['25870.5', 25870.5],
  ])('parses %j as %j', (input, expected) => {
    expect(parseVndRate(input)).toBe(expected);
  });
});

describe('the remembered FX rate', () => {
  test('writes and reads a valid rate, ignoring a broken value', () => {
    const store = new Map<string, string>();
    const fake = { getItem: (key: string) => store.get(key) ?? null, setItem: (key: string, value: string) => { store.set(key, value); } };
    expect(readStoredRate(fake)).toBeNull();
    writeStoredRate(26000, fake);
    expect(readStoredRate(fake)).toBe(26000);
    store.set('fleet.usage.vndRate', 'oops');
    expect(readStoredRate(fake)).toBeNull();
    writeStoredRate(-1, fake);
    expect(readStoredRate(fake)).toBeNull();
  });
});

describe('costCoverage reports honesty', () => {
  test('a fully priced report is complete', () => {
    expect(costCoverage(cost())).toEqual({ priced: 3, total: 3, complete: true, known: true });
  });
  test('a partial report is not complete and stays known', () => {
    expect(costCoverage(cost({ pricedEntries: 1, totalEntries: 4 }))).toEqual({ priced: 1, total: 4, complete: false, known: true });
  });
  test('no priced entry means the total is unknown, not zero', () => {
    expect(costCoverage(cost({ marketUsd: null, pricedEntries: 0, totalEntries: 4 }))).toEqual({ priced: 0, total: 4, complete: false, known: false });
    expect(costCoverage(null)).toEqual({ priced: 0, total: 0, complete: false, known: false });
  });
  test('a priced count is clamped to the total', () => {
    expect(costCoverage(cost({ pricedEntries: 9, totalEntries: 2 }))).toEqual({ priced: 2, total: 2, complete: true, known: true });
  });
});

describe('coverageLabel tells the truth about partial totals', () => {
  test('complete, partial, unknown and empty ranges read differently', () => {
    expect(coverageLabel(cost(), t)).toBe('Đã định giá 3/3 mục');
    expect(coverageLabel(cost({ pricedEntries: 1, totalEntries: 3 }), t)).toContain('Chưa đầy đủ');
    expect(coverageLabel(cost({ pricedEntries: 0, totalEntries: 3, marketUsd: null }), t)).toContain('Chưa biết giá');
    expect(coverageLabel(cost({ pricedEntries: 0, totalEntries: 0, marketUsd: null }), t)).toContain('Không có mục');
  });
});

describe('buildDailyBars keeps gaps instead of false zeros', () => {
  test('a day without usage keeps null tokens but still carries its date', () => {
    const bars = buildDailyBars([
      day({ day: '2026-11-13' }),
      day({ day: '2026-11-14', tokens: { input: null, cached: null, output: null, total: null }, cost: cost({ marketUsd: null, pricedEntries: 0, totalEntries: 0 }), runs: 0 }),
    ]);
    expect(bars[0]).toMatchObject({ label: '13/11', input: 600, cached: 400, output: 200, runs: 2, hasData: true });
    expect(bars[1]).toMatchObject({ label: '14/11', input: null, cached: null, output: null, cost: null, runs: 0, hasData: false });
  });
  test('shortDay falls back to the raw value on an unexpected shape', () => {
    expect(shortDay('bad')).toBe('bad');
  });
});

describe('dailyBarMax and hasUsageEntries', () => {
  test('max only counts real IN/Cache/OUT values', () => {
    const bars = buildDailyBars([day({ tokens: { input: 100, cached: 40, output: 900, total: 1000 } })]);
    expect(dailyBarMax(bars)).toBe(900);
    expect(dailyBarMax(buildDailyBars([day({ tokens: { input: null, cached: null, output: null, total: null }, runs: 0 })]))).toBe(0);
  });
  test('a report with runs or token days counts as populated', () => {
    expect(hasUsageEntries(report())).toBe(true);
    expect(hasUsageEntries(report({ totals: { tokens: { input: null, cached: null, output: null, total: null }, cost: cost({ pricedEntries: 0, totalEntries: 0, marketUsd: null }), runs: 0 }, byModel: [], byAgent: [], daily: [day({ tokens: { input: null, cached: null, output: null, total: null }, runs: 0 })] }))).toBe(false);
    expect(hasUsageEntries(null)).toBe(false);
  });
});

describe('reportForWindow never shows a stale range', () => {
  test('a report from another window is hidden', () => {
    expect(reportForWindow(report({ days: 7 }), 7)?.days).toBe(7);
    expect(reportForWindow(report({ days: 7 }), 30)).toBeNull();
    expect(reportForWindow(null, 30)).toBeNull();
  });
});

describe('formatFullDay and hasDayActivity', () => {
  test('formatFullDay formats ISO calendar days as DD/MM/YYYY and preserves invalid strings', () => {
    expect(formatFullDay('2026-11-13')).toBe('13/11/2026');
    expect(formatFullDay('2026-01-05')).toBe('05/01/2026');
    expect(formatFullDay('bad')).toBe('bad');
  });

  test('hasDayActivity detects runs or any finite token field while excluding empty days', () => {
    expect(hasDayActivity(day())).toBe(true);
    expect(hasDayActivity(day({ runs: 1, tokens: { input: null, cached: null, output: null, total: null } }))).toBe(true);
    expect(hasDayActivity(day({ runs: 0, tokens: { input: 0, cached: null, output: null, total: null } }))).toBe(true);
    expect(hasDayActivity(day({ runs: 0, tokens: { input: null, cached: 50, output: null, total: null } }))).toBe(true);
    expect(hasDayActivity(day({ runs: 0, tokens: { input: null, cached: null, output: 10, total: null } }))).toBe(true);
    expect(hasDayActivity(day({ runs: 0, tokens: { input: null, cached: null, output: null, total: null } }))).toBe(false);
  });
});
