import { canonicalModel, estimateMarketCost, evalIdentity, type EvalTokens, type ModelPrices } from '../shared/eval.js';
import type { AgentId } from '../shared/types.js';
import type { UsageReport, UsageReportAgent, UsageReportMetrics, UsageReportModel } from '../shared/usage-report.js';
import type { Store } from './store.js';
import { usageDay } from './usage-recorder.js';

interface Entry {
  runId: string; agent: AgentId; model: string; provider: string | null; day: string; tokens: EvalTokens;
}
interface Aggregate {
  tokens: EvalTokens; runs: Set<string>; marketSum: number; pricedEntries: number; totalEntries: number;
  uncachedInput: number | null; incompleteInputEntries: number;
}
const emptyTokens = (): EvalTokens => ({ input: null, cached: null, output: null, total: null });
const aggregate = (): Aggregate => ({ tokens: emptyTokens(), runs: new Set(), marketSum: 0, pricedEntries: 0, totalEntries: 0, uncachedInput: null, incompleteInputEntries: 0 });
const tokensOf = (input: number | null, cached: number | null, output: number | null): EvalTokens => ({
  input, cached, output, total: input !== null && output !== null ? input + output : null,
});
const addKnown = (a: number | null, b: number | null): number | null => a === null && b === null ? null : (a ?? 0) + (b ?? 0);

function accumulate(agg: Aggregate, entry: Entry, marketUsd: number | null): void {
  const { input, cached } = entry.tokens;
  const uncached = input === 0 && cached === null ? 0 : input !== null && cached !== null && cached >= 0 && cached <= input ? input - cached : null;
  agg.uncachedInput = addKnown(agg.uncachedInput, uncached);
  if (uncached === null) agg.incompleteInputEntries += 1;
  for (const key of ['input', 'cached', 'output', 'total'] as const) agg.tokens[key] = addKnown(agg.tokens[key], entry.tokens[key]);
  agg.runs.add(entry.runId);
  agg.totalEntries += 1;
  if (marketUsd !== null) { agg.marketSum += marketUsd; agg.pricedEntries += 1; }
}
function metrics(agg: Aggregate): UsageReportMetrics {
  return {
    tokens: { ...agg.tokens, uncachedInput: agg.uncachedInput }, runs: agg.runs.size,
    ...(agg.incompleteInputEntries > 0 ? { incompleteInputEntries: agg.incompleteInputEntries } : {}),
    cost: { marketUsd: agg.pricedEntries > 0 ? agg.marketSum : null, pricedEntries: agg.pricedEntries, totalEntries: agg.totalEntries },
  };
}

type AgentMap = Map<AgentId, Aggregate>;
type ModelMap = Map<string, { agent: AgentId; model: string; provider: string | null; agg: Aggregate }>;
interface DayBucket {
  agg: Aggregate;
  byAgent: AgentMap;
  byModel: ModelMap;
}
const emptyDayBucket = (): DayBucket => ({ agg: aggregate(), byAgent: new Map(), byModel: new Map() });
const formatAgents = (map: AgentMap): UsageReportAgent[] =>
  [...map].sort(([a], [b]) => a.localeCompare(b)).map(([agent, agg]) => ({ agent, ...metrics(agg) }));
const formatModels = (map: ModelMap): UsageReportModel[] =>
  [...map].sort(([a], [b]) => a.localeCompare(b)).map(([, { agent, model, provider, agg }]) => ({ agent, model, provider, ...metrics(agg) }));

/** Calendar-day usage attribution; never joins review/benchmark or writes billed costs. */
export function computeUsageReport(store: Store, prices: ModelPrices, days: number, now = Date.now()): UsageReport {
  if (!Number.isInteger(days) || days < 1 || days > 365) throw new RangeError('days must be an integer between 1 and 365');
  const daily = new Map<string, DayBucket>();
  const date = new Date(now);
  // Calendar arithmetic preserves local dates across daylight saving changes.
  date.setHours(12, 0, 0, 0);
  date.setDate(date.getDate() - days + 1);
  for (let i = 0; i < days; i += 1) {
    daily.set(usageDay(date.getTime()), emptyDayBucket());
    date.setDate(date.getDate() + 1);
  }
  const totals = aggregate();
  const byAgent: AgentMap = new Map();
  const byModel: ModelMap = new Map();
  const add = (entry: Entry): void => {
    const day = daily.get(entry.day);
    if (!day) return;
    // Price before aggregation: missing cache in one entry cannot borrow another's breakdown.
    const marketUsd = estimateMarketCost(entry.tokens, entry.model, prices, entry.agent);
    const model = canonicalModel(entry.model, prices, entry.agent);
    let agent = byAgent.get(entry.agent);
    if (!agent) { agent = aggregate(); byAgent.set(entry.agent, agent); }
    const key = evalIdentity(entry.agent, entry.provider, model);
    let group = byModel.get(key);
    if (!group) {
      group = { agent: entry.agent, model, provider: entry.provider, agg: aggregate() };
      byModel.set(key, group);
    }
    let dayAgent = day.byAgent.get(entry.agent);
    if (!dayAgent) { dayAgent = aggregate(); day.byAgent.set(entry.agent, dayAgent); }
    let dayGroup = day.byModel.get(key);
    if (!dayGroup) {
      dayGroup = { agent: entry.agent, model, provider: entry.provider, agg: aggregate() };
      day.byModel.set(key, dayGroup);
    }
    for (const target of [totals, day.agg, agent, group.agg, dayAgent, dayGroup.agg]) accumulate(target, entry, marketUsd);
  };

  // Fetch all usage, including out-of-range rows, to decide whether run fallback is allowed.
  const usageRuns = new Set<string>();
  for (const row of store.listModelUsage({})) {
    usageRuns.add(row.runId);
    add({ runId: row.runId, agent: row.agent, model: row.model, provider: row.provider, day: row.day,
      tokens: tokensOf(row.inputTokens, row.cachedInputTokens, row.outputTokens) });
  }
  for (const run of store.listRuns()) {
    if (usageRuns.has(run.id)) continue;
    const timestamp = run.endedAt ?? run.startedAt;
    if (timestamp === null || timestamp > now) continue;
    add({ runId: run.id, agent: run.agent, model: run.model ?? 'unknown', provider: null, day: usageDay(timestamp),
      tokens: tokensOf(run.inputTokens, null, run.outputTokens) });
  }
  return {
    days, generatedAt: now, totals: metrics(totals),
    byAgent: formatAgents(byAgent),
    byModel: formatModels(byModel),
    daily: [...daily].map(([day, bucket]) => ({
      day,
      ...metrics(bucket.agg),
      ...(bucket.agg.totalEntries > 0 ? {
        byAgent: formatAgents(bucket.byAgent),
        byModel: formatModels(bucket.byModel),
      } : {}),
    })),
  };
}
