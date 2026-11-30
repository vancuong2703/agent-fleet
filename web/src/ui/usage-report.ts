import { useEffect, useRef, useState } from 'react';
import type { UsageMarketCost, UsageReport, UsageReportDay, UsageReportMetrics } from '../../../shared/usage-report.js';
import { DEFAULT_USD_VND } from '../../../shared/usage-report.js';
import { api } from '../api.js';

/** Unknown or missing values render as this dash; a measured zero stays visible. */
export const DASH = '—';

export function finite(value: number | null | undefined): value is number {
  return typeof value === 'number' && Number.isFinite(value);
}

/**
 * Market value in USD. Unknown stays a dash; a small positive value never
 * rounds down to a misleading zero.
 */
export function formatUsd(value: number | null | undefined): string {
  if (!finite(value)) return DASH;
  if (value === 0) return '$0.00';
  if (value > 0 && value < 0.0001) return '<$0.0001';
  if (value < 0.01) return `$${value.toFixed(4)}`;
  return `$${value.toFixed(2)}`;
}

function groupThousands(value: number): string {
  return Math.round(value).toString().replace(/\B(?=(\d{3})+(?!\d))/g, '.');
}

/** German-style grouping (`25.870 ₫`) is the Vietnamese convention. */
export function formatVnd(usd: number | null | undefined, rate: number | null | undefined): string {
  if (!finite(usd) || !finite(rate) || rate <= 0) return DASH;
  if (usd > 0 && usd * rate < 1) return '<1\u00a0₫';
  return `${groupThousands(usd * rate)}\u00a0₫`;
}

/** EN shows the original USD; VI converts for display only, never changing the stored value. */
export function formatMoney(usd: number | null | undefined, language: string, rate: number | null | undefined): string {
  return language === 'vi' ? formatVnd(usd, rate) : formatUsd(usd);
}

/**
 * A display FX rate the user may edit. Grouped thousands (`25.870`) and bare
 * numbers both parse; anything non-positive or non-numeric is rejected, so the
 * input never silently becomes a wrong rate.
 */
export function parseVndRate(input: string): number | null {
  const trimmed = input.trim();
  if (!trimmed) return null;
  const normalized = /^\d{1,3}(?:\.\d{3})+$/.test(trimmed) ? trimmed.replace(/\./g, '') : trimmed.replace(/[,\s]/g, '');
  const value = Number(normalized);
  return Number.isFinite(value) && value > 0 ? value : null;
}

export const VND_RATE_KEY = 'fleet.usage.vndRate';
type RateStore = Pick<Storage, 'getItem' | 'setItem'>;

function defaultStore(): RateStore | null {
  try {
    return typeof localStorage === 'undefined' ? null : localStorage;
  } catch {
    return null;
  }
}

export function readStoredRate(store: RateStore | null = defaultStore()): number | null {
  if (!store) return null;
  try {
    const raw = store.getItem(VND_RATE_KEY);
    return raw === null ? null : parseVndRate(raw);
  } catch {
    return null;
  }
}

export function writeStoredRate(rate: number, store: RateStore | null = defaultStore()): void {
  if (!store || !finite(rate) || rate <= 0) return;
  try {
    store.setItem(VND_RATE_KEY, String(rate));
  } catch {
    /* A blocked storage must not break the page. */
  }
}

/** The reference the currency editor starts from when the user has no saved rate. */
export const DEFAULT_RATE = DEFAULT_USD_VND.rate;

export interface CostCoverage {
  priced: number;
  total: number;
  /** Every entry in range carries a price. */
  complete: boolean;
  /** At least one entry could be priced, so the total is a real number. */
  known: boolean;
}

/** Coverage of the market cost: how many entries the total actually priced. */
export function costCoverage(cost: UsageMarketCost | null | undefined): CostCoverage {
  const total = cost && finite(cost.totalEntries) ? Math.max(0, Math.trunc(cost.totalEntries)) : 0;
  const priced = cost && finite(cost.pricedEntries) ? Math.max(0, Math.min(total, Math.trunc(cost.pricedEntries))) : 0;
  return { priced, total, complete: total > 0 && priced >= total, known: priced > 0 };
}

/** Honest coverage sentence; it never claims a partial sum is the whole bill. */
export function coverageLabel(cost: UsageMarketCost | null | undefined, t: (en: string, vi: string) => string): string {
  const { priced, total, complete, known } = costCoverage(cost);
  if (total === 0) return t('No priced entries in range', 'Không có mục nào trong khoảng để định giá');
  if (!known) return t(`No price known for ${total} entries`, `Chưa biết giá cho ${total} mục`);
  if (complete) return t(`Priced ${priced}/${total} entries`, `Đã định giá ${priced}/${total} mục`);
  return t(`Partial: only ${priced}/${total} entries priced`, `Chưa đầy đủ: mới định giá ${priced}/${total} mục`);
}

/** `2026-11-13` → `13/11` without timezone drift. */
export function shortDay(day: string): string {
  return day.length >= 10 ? `${day.slice(8, 10)}/${day.slice(5, 7)}` : day;
}

/** `2026-11-13` → `13/11/2026` without timezone drift. */
export function formatFullDay(day: string): string {
  return /^\d{4}-\d{2}-\d{2}/.test(day) ? `${day.slice(8, 10)}/${day.slice(5, 7)}/${day.slice(0, 4)}` : day;
}

/** True when a day recorded at least one run or any known token count. */
export function hasDayActivity(day: UsageReportDay): boolean {
  return day.runs > 0 || finite(day.tokens.input) || finite(day.tokens.output) || finite(day.tokens.cached);
}

export interface UsageDayBar {
  day: string;
  label: string;
  /** Input without cache; the three series are disjoint. */
  input: number | null;
  cached: number | null;
  output: number | null;
  cost: number | null;
  runs: number;
  hasData: boolean;
}

/** New servers sum the split per entry; keep older payloads readable too. */
export function uncachedInput(tokens: UsageReportMetrics['tokens'] | null | undefined): number | null {
  if (!tokens) return null;
  if (Object.hasOwn(tokens, 'uncachedInput')) return finite(tokens.uncachedInput) ? tokens.uncachedInput : null;
  if (tokens.input === 0 && tokens.cached === null) return 0;
  return finite(tokens.input) && finite(tokens.cached) && tokens.cached >= 0 && tokens.cached <= tokens.input ? tokens.input - tokens.cached : null;
}

/**
 * One bar group per calendar day. Days with no usage keep nulls so the chart
 * shows a gap instead of a false zero.
 */
export function buildDailyBars(daily: readonly UsageReportDay[]): UsageDayBar[] {
  return daily.map(day => {
    const { cached, output } = day.tokens;
    const hasData = hasDayActivity(day);
    return {
      day: day.day,
      label: shortDay(day.day),
      input: uncachedInput(day.tokens),
      cached: finite(cached) ? cached : null,
      output: finite(output) ? output : null,
      cost: finite(day.cost?.marketUsd) ? day.cost.marketUsd : null,
      runs: finite(day.runs) ? day.runs : 0,
      hasData,
    };
  });
}

/** Highest single IN/Cache/OUT value across the bars; 0 when there is nothing to draw. */
export function dailyBarMax(bars: readonly UsageDayBar[]): number {
  let max = 0;
  for (const bar of bars) for (const value of [bar.input, bar.cached, bar.output]) if (finite(value) && value > max) max = value;
  return max;
}

/** A report is worth rendering only when at least one entry or run landed in range. */
export function hasUsageEntries(report: UsageReport | null): boolean {
  if (!report) return false;
  return report.totals.runs > 0 || report.byModel.length > 0 || report.daily.some(day => finite(day.tokens.input) || finite(day.tokens.output));
}

/**
 * Only a report whose own window matches the requested range may be shown, so
 * an old 7-day total can never wear a 30-day label while the new one loads.
 */
export function reportForWindow(report: UsageReport | null, days: number): UsageReport | null {
  return report && report.days === days ? report : null;
}

export interface UsageReportState {
  report: UsageReport | null;
  loading: boolean;
  error: string | null;
  retry: () => void;
}

/**
 * Reads `GET /api/usage-report?days=`. It reloads on a new window and whenever
 * `revision` moves — the caller passes the run / model-usage objects themselves
 * so that editing an existing row (not only adding one) still refetches. A
 * response already superseded by a newer request is ignored.
 */
export function useUsageReport(days: number, revision: unknown, enabled = true): UsageReportState {
  const [report, setReport] = useState<UsageReport | null>(null);
  const [loading, setLoading] = useState(enabled);
  const [error, setError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const requestId = useRef(0);
  useEffect(() => {
    if (!enabled) return;
    const id = ++requestId.current;
    setLoading(true);
    api.usageReport(days)
      .then(result => {
        if (id !== requestId.current) return;
        setReport(result);
        setError(null);
        setLoading(false);
      })
      .catch((cause: unknown) => {
        if (id !== requestId.current) return;
        setLoading(false);
        setError(String(cause));
      });
    return () => {
      // Invalidate any in-flight response the moment the inputs change.
      requestId.current += 1;
    };
  }, [days, revision, attempt, enabled]);
  return { report, loading, error, retry: () => setAttempt(value => value + 1) };
}
