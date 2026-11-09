import type { AgentId } from '../shared/types.js';
import type { CalibratedRate, ModelRates, RateUnit } from '../shared/model-data.js';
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
    return (['5h', 'week'] as const).map((window) => {
      const usable = samples.filter((sample) => sample.window === window && !sample.excluded);
      const deltaPct = usable.reduce((total, sample) => total + sample.deltaPct, 0);
      const tokens = usable.reduce((total, sample) => total + sample.tokens, 0);
      const count = usable.filter((sample) => sample.deltaPct > 0).length;
      const unit: RateUnit = window === '5h' ? 'pct5h' : 'pctWeek';
      return { unit, per1M: per1M(deltaPct, tokens), samples: count, enough: count >= QUOTA_MIN_SAMPLES };
    });
  }

  return [];
}

export function effectiveRate(manual: ModelRates, calibrated: CalibratedRate[], unit: RateUnit): number | null {
  const typed = manual[unit];
  if (typeof typed === 'number' && Number.isFinite(typed)) return typed;
  const rate = calibrated.find((entry) => entry.unit === unit);
  return rate?.enough ? rate.per1M : null;
}
