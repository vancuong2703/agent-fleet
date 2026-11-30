import type { AgentId } from '../shared/types.js';
import type { CalibratedRate, ModelRates, QuotaSample, QuotaTokenRate, RateUnit } from '../shared/model-data.js';
import type { Store } from './store.js';

const WINDOW_MS = 30 * 24 * 60 * 60 * 1000;
const QODER_MIN_RUNS = 3;
const QUOTA_MIN_SAMPLES = 5;

function localDay(ms: number): string {
  const date = new Date(ms);
  const pad = (value: number) => String(value).padStart(2, '0');
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
}

function per1M(numerator: number, tokens: number): number | null {
  return tokens > 0 ? (numerator / tokens) * 1_000_000 : null;
}

function summarizeQuotaRates(samples: readonly QuotaSample[]): CalibratedRate[] {
  return (['5h', 'week'] as const).map((window) => {
    const usable = samples.filter((sample) => sample.window === window && !sample.excluded);
    const deltaPct = usable.reduce((total, sample) => total + sample.deltaPct, 0);
    const tokens = usable.reduce((total, sample) => total + sample.tokens, 0);
    const count = usable.filter((sample) => sample.deltaPct > 0).length;
    const unit: RateUnit = window === '5h' ? 'pct5h' : 'pctWeek';
    const tokensPerPct = deltaPct > 0 && tokens > 0 ? Math.round(tokens / deltaPct) : null;
    const provisional = count > 0 && count < QUOTA_MIN_SAMPLES;
    return {
      unit,
      per1M: per1M(deltaPct, tokens),
      samples: count,
      enough: count >= QUOTA_MIN_SAMPLES,
      ...(tokensPerPct !== null ? { tokensPerPct } : {}),
      ...(provisional ? { provisional: true } : {}),
    };
  });
}

export function calibratedRates(store: Store, agent: AgentId, model: string, nowMs: number): CalibratedRate[] {
  if (agent === 'qodercli') {
    // Only real reported credits count; measured tokens on rows without them
    // would deflate the rate, so those rows are ignored entirely.
    const rows = store
      .listModelUsage({ agent, sinceDay: localDay(nowMs - WINDOW_MS) })
      .filter((row) => row.model === model);
    const runs = new Set<string>();
    let credits = 0;
    let tokens = 0;
    for (const row of rows) {
      if (row.creditSource !== 'reported' || row.credits === null) continue;
      runs.add(row.runId);
      credits += row.credits;
      tokens += (row.inputTokens ?? 0) + (row.outputTokens ?? 0);
    }
    return [{ unit: 'credit', per1M: per1M(credits, tokens), samples: runs.size, enough: runs.size >= QODER_MIN_RUNS }];
  }

  if (agent === 'codex' || agent === 'agy') {
    const samples = store
      .listQuotaSamples({ agent, sinceMs: nowMs - WINDOW_MS })
      .filter((sample) => sample.model === model);
    return summarizeQuotaRates(samples);
  }

  return [];
}

/** Aggregates non-excluded quota samples across an entire quota group (e.g. `Codex` or `GEMINI MODELS`). */
export function groupCalibratedRates(
  store: Store,
  agent: 'codex' | 'agy',
  group: string,
  nowMs: number,
): CalibratedRate[] {
  const target = group.toLowerCase();
  const samples = store
    .listQuotaSamples({ agent, sinceMs: nowMs - WINDOW_MS })
    .filter((sample) => !sample.excluded && sample.group.toLowerCase() === target);
  return summarizeQuotaRates(samples);
}

/**
 * Resolves a quota conversion rate for UI estimates, preferring manual rates,
 * then calibrated (>= 5 samples), then provisional (>= 1 sample).
 */
export function quotaConversionRate(
  manual: ModelRates,
  calibrated: readonly CalibratedRate[],
  unit: 'pct5h' | 'pctWeek',
): QuotaTokenRate | null {
  const manualRate = manual[unit];
  if (typeof manualRate === 'number' && Number.isFinite(manualRate) && manualRate > 0) {
    return {
      unit,
      per1M: manualRate,
      tokensPerPct: Math.round(1_000_000 / manualRate),
      samples: calibrated.find((c) => c.unit === unit)?.samples ?? 0,
      source: 'manual',
      enough: true,
    };
  }
  const entry = calibrated.find((c) => c.unit === unit);
  if (entry && entry.per1M !== null && Number.isFinite(entry.per1M) && entry.per1M > 0 && entry.samples >= 1) {
    return {
      unit,
      per1M: entry.per1M,
      tokensPerPct: entry.tokensPerPct ?? Math.round(1_000_000 / entry.per1M),
      samples: entry.samples,
      source: entry.enough ? 'calibrated' : 'provisional',
      enough: entry.enough,
    };
  }
  return null;
}

/** Estimates remaining tokens from a remaining quota percentage and conversion rate. */
export function estimateRemainingTokens(remainingPct: number | null, rate: QuotaTokenRate | null): number | null {
  if (
    remainingPct === null
    || !Number.isFinite(remainingPct)
    || rate === null
    || !Number.isFinite(rate.tokensPerPct)
    || rate.tokensPerPct <= 0
  ) {
    return null;
  }
  return Math.max(0, Math.round(remainingPct * rate.tokensPerPct));
}

export function effectiveRate(manual: ModelRates, calibrated: CalibratedRate[], unit: RateUnit): number | null {
  const typed = manual[unit];
  if (typeof typed === 'number' && Number.isFinite(typed)) return typed;
  const rate = calibrated.find((entry) => entry.unit === unit);
  return rate?.enough ? rate.per1M : null;
}
