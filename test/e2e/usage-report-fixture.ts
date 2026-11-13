import type { Page } from '@playwright/test';
import type { UsageMarketCost, UsageReport, UsageReportDay } from '../../shared/usage-report.js';

/** Fixed dates so chart labels and the day range are deterministic. */
export const REPORT_END = '2026-11-13';
const DAY = 86_400_000;
const END_MS = Date.UTC(2026, 10, 13);

function isoDay(offsetFromEnd: number): string {
  return new Date(END_MS - offsetFromEnd * DAY).toISOString().slice(0, 10);
}

function cost(over: Partial<UsageMarketCost> = {}): UsageMarketCost {
  return { marketUsd: 4.2, pricedEntries: 3, totalEntries: 3, ...over };
}

/**
 * A 7-day window with real numbers, one empty day and a deliberate coverage gap
 * so the UI must show a partial total instead of pretending it is complete.
 * A 30-day request scales the totals and repeats the daily shape.
 */
export function usageReportDays(days: number): UsageReport {
  const scale = days === 7 ? 1 : 4;
  const daily: UsageReportDay[] = Array.from({ length: days }, (_, index) => {
    const offsetFromEnd = days - 1 - index;
    const day = isoDay(offsetFromEnd);
    // index 1 is a gap: no usage that day.
    if (index === 1) return { day, tokens: { input: null, cached: null, output: null, total: null }, cost: cost({ marketUsd: null, pricedEntries: 0, totalEntries: 0 }), runs: 0 };
    const input = 150_000 + index * 20_000;
    const cached = 60_000 + index * 5_000;
    const output = 8_000 + index * 500;
    return { day, tokens: { input, cached, output, total: input + output }, cost: cost({ marketUsd: 0.6, pricedEntries: 1, totalEntries: 1 }), runs: 1 + index % 3 };
  });
  return {
    days,
    generatedAt: END_MS,
    totals: {
      tokens: { input: 1_650_000 * scale, cached: 600_000 * scale, output: 90_000 * scale, total: 1_740_000 * scale },
      // 3 of 4 entries priced: the total is a real but incomplete sum.
      cost: cost({ marketUsd: 4.2 * scale, pricedEntries: 3, totalEntries: 4 }),
      runs: 5 * scale,
    },
    byAgent: [
      { agent: 'codex', tokens: { input: 1_100_000 * scale, cached: 400_000 * scale, output: 60_000 * scale, total: 1_160_000 * scale }, cost: cost({ marketUsd: 3.9 * scale, pricedEntries: 2, totalEntries: 2 }), runs: 3 * scale },
      { agent: 'opencode', tokens: { input: 550_000 * scale, cached: 200_000 * scale, output: 30_000 * scale, total: 580_000 * scale }, cost: cost({ marketUsd: 0.3 * scale, pricedEntries: 1, totalEntries: 2 }), runs: 2 * scale },
    ],
    byModel: [
      { agent: 'codex', provider: 'openai', model: 'gpt-6.1-sol', tokens: { input: 1_100_000 * scale, cached: 400_000 * scale, output: 60_000 * scale, total: 1_160_000 * scale }, cost: cost({ marketUsd: 3.9 * scale, pricedEntries: 2, totalEntries: 2 }), runs: 3 * scale },
      { agent: 'opencode', provider: 'tokenharbor', model: 'tokenharbor/deepseek-v4.1-flash:free', tokens: { input: 350_000 * scale, cached: 150_000 * scale, output: 20_000 * scale, total: 370_000 * scale }, cost: cost({ marketUsd: 0.3 * scale, pricedEntries: 1, totalEntries: 1 }), runs: 1 * scale },
      { agent: 'opencode', provider: null, model: 'qwen4-max-preview', tokens: { input: 200_000 * scale, cached: 50_000 * scale, output: 10_000 * scale, total: 210_000 * scale }, cost: cost({ marketUsd: null, pricedEntries: 0, totalEntries: 1 }), runs: 1 * scale },
    ],
    daily,
  };
}

/** A report with nothing in range: no runs, no entries, empty days. */
export function emptyUsageReport(days = 7): UsageReport {
  return {
    days,
    generatedAt: END_MS,
    totals: { tokens: { input: null, cached: null, output: null, total: null }, cost: cost({ marketUsd: null, pricedEntries: 0, totalEntries: 0 }), runs: 0 },
    byAgent: [],
    byModel: [],
    daily: Array.from({ length: days }, (_, index) => ({ day: isoDay(days - 1 - index), tokens: { input: null, cached: null, output: null, total: null }, cost: cost({ marketUsd: null, pricedEntries: 0, totalEntries: 0 }), runs: 0 })),
  };
}

export interface UsageReportStub {
  /** Query `days` values seen by the route, in order. */
  calls: number[];
  /** Return 500 while true; set false to let a retry succeed. */
  fail?: boolean;
  /** Override the payload; when unset the route derives one from `days`. */
  report?: UsageReport;
  /** Await this before answering, to hold a request in flight. */
  gate?: Promise<void>;
}

/** Route mock for `GET /api/usage-report`; T1 owns the real backend. */
export async function stubUsageReport(page: Page, stub: UsageReportStub = { calls: [] }): Promise<void> {
  await page.route(url => url.pathname === '/api/usage-report', async route => {
    const days = Number(new URL(route.request().url()).searchParams.get('days') ?? '7');
    stub.calls.push(days);
    if (stub.gate) await stub.gate;
    if (stub.fail) return route.fulfill({ status: 500, body: 'usage report down' });
    return route.fulfill({ json: stub.report ?? usageReportDays(days) });
  });
}
