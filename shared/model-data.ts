import type { AgentId } from './types.js';

export type TokenSource = 'reported' | 'measured';
export type CreditSource = 'reported' | 'converted';
export type RateUnit = 'credit' | 'pct5h' | 'pctWeek';
export type ConversionSource = 'manual' | 'calibrated' | 'provisional';
export interface QuotaTokenRate {
  unit: 'pct5h' | 'pctWeek';
  per1M: number;
  tokensPerPct: number;
  samples: number;
  source: ConversionSource;
  enough: boolean;
}
export interface QuotaWindowEstimate {
  group: string;
  window: '5h' | 'week';
  remainingPct: number | null;
  resetAt: string | null;
  model: string | null;
  tokensPerPct: number | null;
  estimatedRemainingTokens: number | null;
  rateSource: ConversionSource | null;
  samples: number;
}
export interface RunModelUsage { runId: string; taskId: string; agent: AgentId; model: string; provider: string | null; day: string;
  inputTokens: number | null; cachedInputTokens: number | null; outputTokens: number | null; reasoningTokens: number | null;
  tokenSource: TokenSource; credits: number | null; billable: boolean | null; creditSource: CreditSource | null; updatedAt: number }
export type ModelUsageDelta = Omit<RunModelUsage, 'updatedAt'>;

/** Compact per-task token total for the Jobs list. */
export interface TaskUsageSummary {
  taskId: string;
  /** Input + output tokens over every model row; null when no row reports tokens. */
  totalTokens: number | null;
  /** True when at least one row was measured by Fleet (rendered with ≈). */
  measured: boolean;
  /** Model with the most tokens, used only when the run has no selected model. */
  model: string | null;
}

/**
 * Group `run_model_usage` rows by task. Zero is a real measurement, so a task
 * with no token-bearing row yields `null`, never 0.
 */
export function summarizeTaskUsage(rows: readonly RunModelUsage[]): Map<string, TaskUsageSummary> {
  const grouped = new Map<string, RunModelUsage[]>();
  for (const row of rows) {
    const list = grouped.get(row.taskId);
    if (list) list.push(row);
    else grouped.set(row.taskId, [row]);
  }
  const summaries = new Map<string, TaskUsageSummary>();
  for (const [taskId, taskRows] of grouped) {
    let total = 0;
    let known = false;
    let measured = false;
    let model: string | null = null;
    let modelTokens = -1;
    for (const row of taskRows) {
      const input = row.inputTokens ?? 0;
      const output = row.outputTokens ?? 0;
      const rowTokens = input + output;
      if (row.inputTokens !== null || row.outputTokens !== null) {
        known = true;
        total += rowTokens;
      }
      if (row.tokenSource === 'measured') measured = true;
      if (rowTokens > modelTokens) { model = row.model; modelTokens = rowTokens; }
    }
    summaries.set(taskId, { taskId, totalTokens: known ? total : null, measured, model: modelTokens > 0 ? model : null });
  }
  return summaries;
}
export interface QuotaSample { id: string; runId: string; agent: AgentId; model: string; group: string; window: '5h' | 'week';
  beforeUsedPct: number; afterUsedPct: number; deltaPct: number; tokens: number; beforeAt: number; afterAt: number;
  resetAt: number | null; excluded: boolean; reason: string | null }
export type ModelRates = Partial<Record<RateUnit, number>>;
export interface CalibratedRate {
  unit: RateUnit;
  per1M: number | null;
  samples: number;
  enough: boolean;
  tokensPerPct?: number | null;
  provisional?: boolean;
}
export interface AgentModel { id: string; label: string; pinned: boolean; hidden: boolean; manualRates: ModelRates;
  calibrated: CalibratedRate[]; tokens7d: number | null }
export interface AgentModelList { agent: AgentId; defaultModel: string | null; verified: boolean; fetchedAt: number | null; models: AgentModel[] }
