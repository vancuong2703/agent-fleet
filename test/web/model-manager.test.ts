import { describe, expect, test, vi } from 'vitest';

import type { AgentModel, ModelRates } from '../../shared/model-data.js';
import {
  formatCompactTokens,
  formatRateConversion,
  rateUnits,
  rateView,
  replaceModel,
  toggleModelPref,
  tokensPerPctFromRate,
  visibleManagerModels,
} from '../../web/src/ui/ModelManager.js';

function model(id: string, over: Partial<AgentModel> = {}): AgentModel {
  return { id, label: id, pinned: false, hidden: false, manualRates: {}, calibrated: [], tokens7d: null, ...over };
}

describe('manager filters', () => {
  test('shows used models, hidden models or everything', () => {
    const rows = [model('used', { tokens7d: 10 }), model('idle'), model('gone', { hidden: true })];
    expect(visibleManagerModels(rows, 'all', '').map((row) => row.id)).toEqual(['used', 'idle', 'gone']);
    expect(visibleManagerModels(rows, 'used', '').map((row) => row.id)).toEqual(['used']);
    expect(visibleManagerModels(rows, 'hidden', '').map((row) => row.id)).toEqual(['gone']);
  });
});

describe('rate units per tool', () => {
  test('Qoder uses credits, Codex and AGY use both quota windows, OpenCode has none', () => {
    expect(rateUnits('qodercli')).toEqual(['credit']);
    expect(rateUnits('codex')).toEqual(['pct5h', 'pctWeek']);
    expect(rateUnits('agy')).toEqual(['pct5h', 'pctWeek']);
    expect(rateUnits('opencode')).toEqual([]);
  });
});

describe('rateView', () => {
  test('shows the manual rate, the calibrated rate, the sample count and the delta', () => {
    const row = model('m', {
      manualRates: { pct5h: 3 },
      calibrated: [{ unit: 'pct5h', per1M: 2, samples: 6, enough: true }],
    });
    expect(rateView('codex', row, 'pct5h')).toEqual({ manual: 3, calibrated: 2, enough: true, samples: 6, deltaPct: 50 });
  });

  test('keeps a null delta when either side is missing', () => {
    expect(rateView('codex', model('m'), 'pct5h')).toEqual({ manual: null, calibrated: null, enough: false, samples: 0, deltaPct: null });
  });
});

describe('toggleModelPref', () => {
  test('calls PATCH once per change and returns the updated row', async () => {
    const updated = model('m', { hidden: true });
    const client = { patchAgentModel: vi.fn().mockResolvedValue(updated) };
    const result = await toggleModelPref(client, 'qodercli', 'm', { hidden: true });
    expect(client.patchAgentModel).toHaveBeenCalledWith('qodercli', 'm', { hidden: true });
    expect(result).toBe(updated);
  });

  test('replaceModel swaps one row without reordering the rest', () => {
    const rows = [model('a'), model('b'), model('c')];
    const next = replaceModel(rows, model('b', { pinned: true }));
    expect(next.map((row) => row.id)).toEqual(['a', 'b', 'c']);
    expect(next[1]!.pinned).toBe(true);
  });

  test('sends a null when the last manual rate is cleared', async () => {
    const client = { patchAgentModel: vi.fn().mockResolvedValue(model('m')) };
    await toggleModelPref(client, 'codex', 'm', { rates: null satisfies ModelRates | null });
    expect(client.patchAgentModel).toHaveBeenCalledWith('codex', 'm', { rates: null });
  });
});

describe('tokensPerPctFromRate', () => {
  test('prefers manual rate over calibrated rate and converts per1M to tokens per 1%', () => {
    const result = tokensPerPctFromRate(50, { unit: 'pct5h', per1M: 25, samples: 8, enough: true });
    expect(result).toEqual({ tokensPerPct: 20_000, source: 'manual', samples: 8 });
  });

  test('returns provisional when calibrated has 1 to 4 samples (enough is false)', () => {
    const result = tokensPerPctFromRate(null, { unit: 'pct5h', per1M: 40, samples: 3, enough: false });
    expect(result).toEqual({ tokensPerPct: 25_000, source: 'provisional', samples: 3 });
  });

  test('uses precomputed tokensPerPct when provided on calibrated rate', () => {
    const result = tokensPerPctFromRate(null, { unit: 'pctWeek', per1M: 10, tokensPerPct: 120_000, samples: 2, enough: false });
    expect(result).toEqual({ tokensPerPct: 120_000, source: 'provisional', samples: 2 });
  });

  test('returns calibrated when enough is true (>= 5 samples)', () => {
    const result = tokensPerPctFromRate(null, { unit: 'pct5h', per1M: 2, samples: 6, enough: true });
    expect(result).toEqual({ tokensPerPct: 500_000, source: 'calibrated', samples: 6 });
  });

  test('returns null when manual is missing and calibrated has 0 samples', () => {
    expect(tokensPerPctFromRate(null, { unit: 'pct5h', per1M: 10, samples: 0, enough: false })).toBeNull();
    expect(tokensPerPctFromRate(null, null)).toBeNull();
    expect(tokensPerPctFromRate(0, undefined)).toBeNull();
  });
});

describe('formatCompactTokens & formatRateConversion', () => {
  test('formats compact tokens across ranges without trailing zeros', () => {
    expect(formatCompactTokens(850)).toBe('850');
    expect(formatCompactTokens(20_000)).toBe('20k');
    expect(formatCompactTokens(25_400)).toBe('25.4k');
    expect(formatCompactTokens(1_000_000)).toBe('1M');
    expect(formatCompactTokens(1_500_000)).toBe('1.5M');
  });

  test('formats conversion text and localized badges for manual, provisional and calibrated', () => {
    expect(formatRateConversion({ tokensPerPct: 20_000, source: 'manual' }, 'vi')).toEqual({
      rateText: '1% ≈ 20k tok',
      badgeText: 'Nhập tay',
      source: 'manual',
    });
    expect(formatRateConversion({ tokensPerPct: 25_000, source: 'provisional' }, 'vi')).toEqual({
      rateText: '1% ≈ 25k tok',
      badgeText: 'Tạm tính',
      source: 'provisional',
    });
    expect(formatRateConversion({ tokensPerPct: 500_000, source: 'calibrated' }, 'en')).toEqual({
      rateText: '1% ≈ 500k tok',
      badgeText: 'Calibrated',
      source: 'calibrated',
    });
    expect(formatRateConversion(null, 'vi')).toBeNull();
  });
});
