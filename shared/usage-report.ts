import type { EvalTokens } from './eval.js';
import type { AgentId } from './types.js';

/** Budget value at public/model prices, including free routes; never an invoice. */
export interface UsageMarketCost {
  marketUsd: number | null;
  /** Model/run entries with enough token breakdown and prices to calculate cost. */
  pricedEntries: number;
  totalEntries: number;
}

export interface UsageReportMetrics {
  /** Input includes cached input. Cache must not be added to input again. */
  tokens: EvalTokens & { /** Separate input without cache, calculated per entry. */ uncachedInput?: number | null };
  /** Entries excluded from uncachedInput because their cache split is unknown/invalid. */
  incompleteInputEntries?: number;
  cost: UsageMarketCost;
  runs: number;
}

export interface UsageReportAgent extends UsageReportMetrics { agent: AgentId }
export interface UsageReportModel extends UsageReportMetrics {
  agent: AgentId;
  model: string;
  provider: string | null;
}
export interface UsageReportDay extends UsageReportMetrics {
  /** Local calendar day (`YYYY-MM-DD`). */
  day: string;
  byAgent?: UsageReportAgent[];
  byModel?: UsageReportModel[];
}

/** GET /api/usage-report?days=7 (integer 1..365). Calendar days, including today. */
export interface UsageReport {
  days: number;
  generatedAt: number;
  totals: UsageReportMetrics;
  byAgent: UsageReportAgent[];
  byModel: UsageReportModel[];
  daily: UsageReportDay[];
}

/** Offline reference snapshot; users can override the display conversion rate. */
export const DEFAULT_USD_VND = {
  rate: 25870,
  updatedAt: '2026-11-13',
  source: 'https://portal.vietcombank.com.vn/Usercontrols/TVPortal.TyGia/pXML.aspx',
  label: 'Vietcombank USD selling rate',
} as const;
