/** Every unknown value renders as this dash. A measured zero stays `0`. */
export const DASH = '—';

/** Tokens per second: whole numbers from 10 up, one decimal below that. */
export function formatTps(value: number | null | undefined): string {
  if (typeof value !== 'number' || !Number.isFinite(value)) return DASH;
  return value >= 10 ? String(Math.round(value)) : value.toFixed(1);
}

/** One or two measured runs are not enough to read a speed as settled. */
export function speedConfidence(samples: number): 'low' | 'ok' {
  return Number.isFinite(samples) && samples >= 3 ? 'ok' : 'low';
}
