import type { AgentId } from './types.js';

export type TokenSource = 'reported' | 'measured';
export type CreditSource = 'reported' | 'converted';
export type RateUnit = 'credit' | 'pct5h' | 'pctWeek';
export interface RunModelUsage { runId: string; taskId: string; agent: AgentId; model: string; provider: string | null; day: string;
  inputTokens: number | null; cachedInputTokens: number | null; outputTokens: number | null; reasoningTokens: number | null;
  tokenSource: TokenSource; credits: number | null; billable: boolean | null; creditSource: CreditSource | null; updatedAt: number }
export type ModelUsageDelta = Omit<RunModelUsage, 'updatedAt'>;
export interface QuotaSample { id: string; runId: string; agent: AgentId; model: string; group: string; window: '5h' | 'week';
  beforeUsedPct: number; afterUsedPct: number; deltaPct: number; tokens: number; beforeAt: number; afterAt: number;
  resetAt: number | null; excluded: boolean; reason: string | null }
export type ModelRates = Partial<Record<RateUnit, number>>;
export interface CalibratedRate { unit: RateUnit; per1M: number | null; samples: number; enough: boolean }
export interface AgentModel { id: string; label: string; pinned: boolean; hidden: boolean; manualRates: ModelRates;
  calibrated: CalibratedRate[]; tokens7d: number | null }
export interface AgentModelList { agent: AgentId; defaultModel: string | null; verified: boolean; fetchedAt: number | null; models: AgentModel[] }
