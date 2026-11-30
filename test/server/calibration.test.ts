import { afterEach, beforeEach, describe, expect, test } from 'vitest';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';

import { Store } from '../../server/store.js';
import { files } from '../../server/paths.js';
import {
  calibratedRates,
  effectiveRate,
  estimateRemainingTokens,
  groupCalibratedRates,
  quotaConversionRate,
} from '../../server/calibration.js';
import type { CalibratedRate, ModelRates, ModelUsageDelta, QuotaSample } from '../../shared/model-data.js';

const NOW = Date.parse('2026-11-09T12:00:00');

let savedDataDir: string | undefined;
let dir: string;
let stores: Store[];

beforeEach(() => {
  savedDataDir = process.env.FLEET_DATA_DIR;
  dir = mkdtempSync(path.join(tmpdir(), 'fleet-calibration-'));
  process.env.FLEET_DATA_DIR = dir;
  stores = [];
});

afterEach(() => {
  for (const store of stores) {
    try {
      store.close();
    } catch {
      /* already closed */
    }
  }
  if (savedDataDir === undefined) delete process.env.FLEET_DATA_DIR;
  else process.env.FLEET_DATA_DIR = savedDataDir;
  rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
});

function makeStore(): Store {
  const store = new Store(files.db());
  stores.push(store);
  return store;
}

function usage(patch: Partial<ModelUsageDelta> & Pick<ModelUsageDelta, 'runId' | 'model'>): ModelUsageDelta {
  return {
    taskId: 't1', agent: 'qodercli', provider: null, day: '2026-11-09',
    inputTokens: null, cachedInputTokens: null, outputTokens: null, reasoningTokens: null,
    tokenSource: 'measured', credits: null, billable: null, creditSource: null,
    ...patch,
  };
}

function quota(patch: Partial<QuotaSample> & Pick<QuotaSample, 'window' | 'deltaPct' | 'tokens'>): Omit<QuotaSample, 'id'> {
  return {
    runId: 'r1', agent: 'codex', model: 'gpt-x', group: 'Codex',
    beforeUsedPct: 10, afterUsedPct: 12, beforeAt: NOW - 60_000, afterAt: NOW - 30_000,
    resetAt: null, excluded: false, reason: null,
    ...patch,
  };
}

describe('calibratedRates', () => {
  test('qoder rate = credits/tokens*1e6', () => {
    const store = makeStore();
    store.addModelUsage(usage({ runId: 'r1', model: 'qmodel', inputTokens: 100_000, outputTokens: 0, credits: 0.2, creditSource: 'reported' }));
    store.addModelUsage(usage({ runId: 'r2', model: 'qmodel', inputTokens: 150_000, outputTokens: 50_000, credits: 0.4, creditSource: 'reported' }));

    const rates = calibratedRates(store, 'qodercli', 'qmodel', NOW);

    expect(rates).toHaveLength(1);
    expect(rates[0]).toMatchObject({ unit: 'credit', samples: 2, enough: false });
    expect(rates[0]!.per1M).toBeCloseTo(2, 9);
  });

  test('measured rows without reported credits are ignored for qoder', () => {
    const store = makeStore();
    store.addModelUsage(usage({ runId: 'r1', model: 'qmodel', inputTokens: 100_000, credits: 0.2, creditSource: 'reported' }));
    store.addModelUsage(usage({ runId: 'r2', model: 'qmodel', inputTokens: 200_000, credits: 0.4, creditSource: 'reported' }));
    store.addModelUsage(usage({ runId: 'r3', model: 'qmodel', inputTokens: 10_000_000 }));
    store.addModelUsage(usage({ runId: 'r4', model: 'qmodel', inputTokens: 10_000_000, credits: 9, creditSource: 'converted' }));

    const [rate] = calibratedRates(store, 'qodercli', 'qmodel', NOW);

    expect(rate!.per1M).toBeCloseTo(2, 9);
    expect(rate!.samples).toBe(2);
  });

  test('qoder is enough once three runs report credits', () => {
    const store = makeStore();
    for (const runId of ['r1', 'r2', 'r3']) {
      store.addModelUsage(usage({ runId, model: 'qmodel', inputTokens: 100_000, credits: 0.2, creditSource: 'reported' }));
    }

    expect(calibratedRates(store, 'qodercli', 'qmodel', NOW)[0]).toMatchObject({ samples: 3, enough: true });
  });

  test('codex pct5h from samples; excluded ignored', () => {
    const store = makeStore();
    for (let index = 0; index < 5; index++) {
      store.addQuotaSample(quota({ runId: `r${index}`, window: '5h', deltaPct: 2.5, tokens: 100_000 }));
    }
    store.addQuotaSample(quota({ runId: 'r-excluded', window: '5h', deltaPct: 40, tokens: 100_000, excluded: true, reason: 'outlier' }));
    store.addQuotaSample(quota({ runId: 'r-week', window: 'week', deltaPct: 10, tokens: 1_000_000 }));

    const rates = calibratedRates(store, 'codex', 'gpt-x', NOW);
    const byUnit = new Map(rates.map((rate) => [rate.unit, rate]));

    expect(byUnit.get('pct5h')).toMatchObject({ samples: 5, enough: true, tokensPerPct: 40_000 });
    expect(byUnit.get('pct5h')!.provisional).toBeUndefined();
    expect(byUnit.get('pct5h')!.per1M).toBeCloseTo(25, 9);
    expect(byUnit.get('pctWeek')).toMatchObject({ samples: 1, enough: false, tokensPerPct: 100_000, provisional: true });
    expect(byUnit.get('pctWeek')!.per1M).toBeCloseTo(10, 9);
  });

  test('samples === 0 omits optional tokensPerPct and provisional keys', () => {
    const store = makeStore();
    const rates = calibratedRates(store, 'codex', 'gpt-empty', NOW);
    expect(rates).toEqual([
      { unit: 'pct5h', per1M: null, samples: 0, enough: false },
      { unit: 'pctWeek', per1M: null, samples: 0, enough: false },
    ]);
    for (const rate of rates) {
      expect(Object.keys(rate).sort()).toEqual(['enough', 'per1M', 'samples', 'unit']);
    }
  });

  test('opencode has no rates', () => {
    expect(calibratedRates(makeStore(), 'opencode', 'whatever', NOW)).toEqual([]);
  });
});

describe('effectiveRate', () => {
  test('effectiveRate prefers manual', () => {
    const calibrated: CalibratedRate[] = [{ unit: 'credit', per1M: 2, samples: 5, enough: true }];
    const manual: ModelRates = { credit: 3.5 };

    expect(effectiveRate(manual, calibrated, 'credit')).toBe(3.5);
    expect(effectiveRate({}, calibrated, 'credit')).toBe(2);
  });

  test('effectiveRate null when not enough', () => {
    expect(effectiveRate({}, [{ unit: 'pct5h', per1M: 2, samples: 4, enough: false }], 'pct5h')).toBeNull();
    expect(effectiveRate({}, [], 'pctWeek')).toBeNull();
  });
});

describe('quotaConversionRate & groupCalibratedRates & estimateRemainingTokens', () => {
  test('quotaConversionRate handles manual, calibrated, provisional (1 sample), and null', () => {
    const provisionalCal: CalibratedRate[] = [
      { unit: 'pct5h', per1M: 20, samples: 1, enough: false, tokensPerPct: 50_000, provisional: true },
    ];
    const fullCal: CalibratedRate[] = [
      { unit: 'pct5h', per1M: 25, samples: 5, enough: true, tokensPerPct: 40_000 },
    ];

    expect(quotaConversionRate({ pct5h: 10 }, provisionalCal, 'pct5h')).toEqual({
      unit: 'pct5h',
      per1M: 10,
      tokensPerPct: 100_000,
      samples: 1,
      source: 'manual',
      enough: true,
    });
    expect(quotaConversionRate({}, fullCal, 'pct5h')).toEqual({
      unit: 'pct5h',
      per1M: 25,
      tokensPerPct: 40_000,
      samples: 5,
      source: 'calibrated',
      enough: true,
    });
    expect(quotaConversionRate({}, provisionalCal, 'pct5h')).toEqual({
      unit: 'pct5h',
      per1M: 20,
      tokensPerPct: 50_000,
      samples: 1,
      source: 'provisional',
      enough: false,
    });
    expect(quotaConversionRate({}, [], 'pctWeek')).toBeNull();
    expect(quotaConversionRate({}, [{ unit: 'pctWeek', per1M: null, samples: 0, enough: false }], 'pctWeek')).toBeNull();
  });

  test('groupCalibratedRates aggregates case-insensitively and ignores excluded samples', () => {
    const store = makeStore();
    store.addQuotaSample(quota({ runId: 'g1', agent: 'agy', model: 'gemini-a', group: 'GEMINI MODELS', window: '5h', deltaPct: 2, tokens: 100_000 }));
    store.addQuotaSample(quota({ runId: 'g2', agent: 'agy', model: 'gemini-b', group: 'GEMINI MODELS', window: '5h', deltaPct: 3, tokens: 150_000 }));
    store.addQuotaSample(quota({ runId: 'g3', agent: 'agy', model: 'gemini-c', group: 'GEMINI MODELS', window: '5h', deltaPct: 50, tokens: 100_000, excluded: true, reason: 'outlier' }));

    const rates = groupCalibratedRates(store, 'agy', 'gemini models', NOW);
    expect(rates[0]).toEqual({
      unit: 'pct5h',
      per1M: 20,
      samples: 2,
      enough: false,
      tokensPerPct: 50_000,
      provisional: true,
    });
    expect(rates[1]).toEqual({
      unit: 'pctWeek',
      per1M: null,
      samples: 0,
      enough: false,
    });
  });

  test('estimateRemainingTokens computes non-negative rounded tokens or null', () => {
    const rate = quotaConversionRate({}, [{ unit: 'pct5h', per1M: 20, samples: 1, enough: false, tokensPerPct: 50_000, provisional: true }], 'pct5h');
    expect(estimateRemainingTokens(80, rate)).toBe(4_000_000);
    expect(estimateRemainingTokens(0, rate)).toBe(0);
    expect(estimateRemainingTokens(null, rate)).toBeNull();
    expect(estimateRemainingTokens(80, null)).toBeNull();
  });
});
