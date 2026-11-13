import type { AgentId } from './types.js';

export type ReviewVerdict = 'pass' | 'partial' | 'fail';
export interface TaskReview {
  id: string; taskId: string; runId: string; agent: AgentId; model: string | null;
  provider: string | null; score: number | null; defects: number; verdict: ReviewVerdict;
  category: string | null; note: string | null; reviewer: string; createdAt: number;
}
/** POST upserts one review per run/reviewer. Regrading never inflates the sample count. */
export interface ReviewInput {
  runId?: string; score?: number | null; defects?: number; verdict: ReviewVerdict;
  category?: string | null; note?: string | null;
}
export interface BenchScore {
  id: string; model: string; agent: AgentId | null; provider: string | null;
  benchmark: string; score: number; scale: string | null; source: 'local' | 'web';
  url: string | null; evaluator: string | null; taskId: string | null;
  note: string | null; measuredAt: number;
}
export type BenchInput = Omit<BenchScore, 'id' | 'agent' | 'provider' | 'scale' | 'url' | 'evaluator' | 'taskId' | 'note' | 'measuredAt'> &
  Partial<Pick<BenchScore, 'agent' | 'provider' | 'scale' | 'url' | 'evaluator' | 'taskId' | 'note' | 'measuredAt'>>;
export interface ModelPrice {
  /** USD per million tokens; input includes cache, so subtract cached before charging. */
  input: number | null; cachedInput: number | null; output: number | null;
  billing?: 'api' | 'free' | 'included'; equivalentOf?: string; aliases?: string[];
  source?: string; updatedAt?: string | null; note?: string;
}
export interface CreditPrice { usdPerCredit: number | null; source?: string; updatedAt?: string | null; note?: string }
export interface RankWeights { review: number; success: number; speed: number; cost: number }
export interface ModelPrices {
  currency: 'USD'; models: Record<string, ModelPrice>;
  credits: Partial<Record<AgentId, CreditPrice>>; rankWeights: RankWeights;
}
export const DEFAULT_RANK_WEIGHTS: RankWeights = { review: .5, success: .25, speed: .15, cost: .1 };
export interface EvalTokens { input: number | null; cached: number | null; output: number | null; total: number | null }
export interface EvalCost {
  usd: number | null; equivalentUsd: number | null; basis: 'reported' | 'price' | 'credit' | 'free' | 'included' | 'none';
  perRunUsd: number | null; coverage: number; totalRuns: number;
}
export interface EvalRow {
  /** JSON.stringify([agent, provider, canonicalModel]); never collapse distinct runners. */
  id: string; model: string; agent: AgentId | null; provider: string | null;
  identityVerified: boolean; runs: number; successRate: number | null; avgDurationMs: number | null;
  tokens: EvalTokens; speed: { outTps: number | null; totalTps: number | null; samples: number };
  review: { count: number; scored: number; avgScore: number | null; defects: number; pass: number; partial: number; fail: number };
  bench: BenchScore[]; cost: EvalCost;
  rank: number | null; rankScore: number | null; provisional: boolean; warnings: string[];
  /** Key in ModelPrices.models to edit for this row (canonical model, or the raw model when unpriced). Filled by server/eval.ts. */
  priceKey?: string | null;
}
export interface EvalFilters { days?: number; category?: string; all?: number }
export interface EvalResponse {
  rows: EvalRow[]; days: number; category: string | null; categories: string[];
  generatedAt: number; rankWeights: RankWeights;
}
export interface EvalDaily { day: string; tokens: EvalTokens; costUsd: number | null; equivalentUsd: number | null }
/** GET /api/eval/model?agent=&provider=&model=&days=&category=; day is usage attribution day, not precise hourly billing. */
export interface EvalDetail { row: EvalRow; reviews: TaskReview[]; daily: EvalDaily[] }

export function canonicalModel(model: string, prices: ModelPrices): string {
  if (Object.hasOwn(prices.models, model)) return model;
  return Object.entries(prices.models).find(([, price]) => price.aliases?.includes(model))?.[0] ?? model;
}
export function evalIdentity(agent: AgentId | null, provider: string | null, model: string): string {
  return JSON.stringify([agent, provider, model]);
}
const finite = (v: number | null | undefined): v is number => typeof v === 'number' && Number.isFinite(v) && v >= 0;
export function median(values: readonly number[]): number | null {
  const sorted = values.filter(finite).slice().sort((a, b) => a - b);
  if (!sorted.length) return null;
  const i = Math.floor(sorted.length / 2);
  return sorted.length % 2 ? sorted[i]! : (sorted[i - 1]! + sorted[i]!) / 2;
}
export function tokensPerSecond(input: number | null, output: number | null, durationMs: number | null): { outTps: number | null; totalTps: number | null } {
  if (!finite(durationMs) || durationMs < 5_000) return { outTps: null, totalTps: null };
  return { outTps: finite(output) ? output / (durationMs / 1_000) : null,
    totalTps: finite(input) && finite(output) ? (input + output) / (durationMs / 1_000) : null };
}
export function estimateCost(tokens: EvalTokens, price: ModelPrice | undefined): number | null {
  if (!price) return null;
  if (price.billing === 'free' || price.billing === 'included') return 0;
  const { input, cached, output } = tokens;
  if (!finite(input) || !finite(output)) return null;
  // Missing cache breakdown is harmless only when the two input rates are identical (or input is zero).
  const cache = finite(cached) ? cached : input === 0 || price.input === price.cachedInput ? 0 : null;
  if (cache === null || cache > input) return null;
  const parts: [number, number | null][] = [[input - cache, price.input], [cache, price.cachedInput], [output, price.output]];
  if (parts.some(([count, rate]) => count > 0 && !finite(rate))) return null;
  return parts.reduce((sum, [count, rate]) => sum + count * (rate ?? 0), 0) / 1_000_000;
}
/** Public API replacement value, independent of reported charges or plan credits. */
export function estimateMarketCost(tokens: EvalTokens, model: string, prices: ModelPrices): number | null {
  if (tokens.cached !== null && !finite(tokens.cached)) return null;
  const seen = new Set<string>();
  let current = canonicalModel(model, prices);
  while (Object.hasOwn(prices.models, current)) {
    if (seen.has(current)) return null;
    seen.add(current);
    const price = prices.models[current];
    if (price.equivalentOf !== undefined) {
      current = canonicalModel(price.equivalentOf, prices);
      continue;
    }
    // A free/included charge alone gives no public per-token replacement price.
    if (price.billing === 'free' || price.billing === 'included') return null;
    return estimateCost(tokens, price);
  }
  return null;
}
/** Components are already normalized to [0,1]. Missing components redistribute weights. */
export function rankScore(components: Partial<Record<keyof RankWeights, number | null>>, weights: RankWeights = DEFAULT_RANK_WEIGHTS): number | null {
  let total = 0; let weight = 0;
  for (const key of Object.keys(weights) as (keyof RankWeights)[]) {
    const value = components[key]; const w = weights[key];
    if (!finite(value) || !finite(w) || w === 0) continue;
    total += Math.min(value, 1) * w; weight += w;
  }
  return weight > 0 ? total / weight * 10 : null;
}
