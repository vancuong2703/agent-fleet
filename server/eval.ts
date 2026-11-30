import type { AgentId, Run } from '../shared/types.js';
import type { RunModelUsage } from '../shared/model-data.js';
import {
  canonicalModel, evalIdentity, estimateMarketCost, isGenericModelName, resolveMarketPrice, median, rankScore, tokensPerSecond,
  type BenchScore, type EvalCost, type EvalDaily, type EvalDetail, type EvalResponse,
  type EvalRow, type EvalTokens, type ModelPrices, type TaskReview,
} from '../shared/eval.js';
import type { Store } from './store.js';
import { usageDay } from './usage-recorder.js';

export interface EvalQuery { days: number; category: string | null; all: boolean }
export interface EvalModelQuery { agent: AgentId | null; provider: string | null; model: string; days: number; category: string | null }

const FINISHED: readonly Run['status'][] = ['done', 'failed', 'timeout'];
const UNKNOWN_MODEL = 'unknown';

interface Entry {
  run: Run; canonical: string; provider: string | null; tokens: EvalTokens;
  credits: number | null; reported: boolean; single: boolean; day: string;
}

interface DailyAgg { tokens: EvalTokens; usdSum: number; usdKnown: number; eqSum: number; eqKnown: number; entries: number }

interface Agg {
  agent: AgentId; provider: string | null; model: string;
  runs: number; finished: number; successDenom: number; successNum: number; durations: number[];
  tokens: EvalTokens; speedOut: number[]; speedTotal: number[]; speedSamples: number;
  reviewCount: number; scored: number; scoreSum: number; defects: number; pass: number; partial: number; fail: number;
  usdSum: number; usdKnown: number; eqSum: number; eqKnown: number; bases: Set<EvalCost['basis']>;
  verified: boolean; reviews: TaskReview[]; daily: Map<string, DailyAgg>;
}

const addKnown = (a: number | null, b: number | null): number | null => a === null && b === null ? null : (a ?? 0) + (b ?? 0);
const addTokens = (a: EvalTokens, b: EvalTokens): EvalTokens => ({
  input: addKnown(a.input, b.input), cached: addKnown(a.cached, b.cached),
  output: addKnown(a.output, b.output), total: addKnown(a.total, b.total),
});
const emptyTokens = (): EvalTokens => ({ input: null, cached: null, output: null, total: null });
const tokensOf = (input: number | null, output: number | null, cached: number | null): EvalTokens => ({
  input, cached, output, total: input !== null && output !== null ? input + output : null,
});

/** Generic placeholders never prove which model actually ran. */
function genericModel(model: string): boolean {
  const m = model.trim().toLowerCase();
  return isGenericModelName(m) || m === 'dsh' || m.startsWith('qmodel');
}

/** Per-run model entries: usage rows win; run totals are a fallback only when no usage exists. */
function runEntries(run: Run, usage: RunModelUsage[], prices: ModelPrices): Entry[] {
  if (usage.length === 0) {
    const model = run.model ?? UNKNOWN_MODEL;
    return [{
      run, canonical: canonicalModel(model, prices, run.agent), provider: null,
      tokens: tokensOf(run.inputTokens, run.outputTokens, null), credits: null,
      // A selected model is not proof of the model that actually ran.
      reported: false, single: true, day: usageDay(run.endedAt ?? run.startedAt ?? Date.now()),
    }];
  }
  const byCanonical = new Map<string, RunModelUsage[]>();
  for (const row of usage) {
    const canonical = canonicalModel(row.model, prices, run.agent);
    const key = JSON.stringify([row.provider, canonical]);
    const list = byCanonical.get(key);
    if (list) list.push(row); else byCanonical.set(key, [row]);
  }
  const single = byCanonical.size === 1;
  return [...byCanonical.values()].map(rows => {
    const canonical = canonicalModel(rows[0]!.model, prices, run.agent);
    let tokens = emptyTokens();
    let credits: number | null = null;
    for (const row of rows) {
      tokens = addTokens(tokens, tokensOf(row.inputTokens, row.outputTokens, row.cachedInputTokens));
      credits = addKnown(credits, row.credits);
    }
    return {
      run, canonical, provider: rows.find(row => row.provider !== null)?.provider ?? null,
      tokens, credits, reported: rows.every(row => row.tokenSource === 'reported'), single,
      day: rows.map(row => row.day).sort()[0]!,
    };
  });
}

function entryCost(entry: Entry, prices: ModelPrices): { usd: number | null; equivalent: number | null; basis: EvalCost['basis'] } {
  const price = prices.models[entry.canonical];
  let usd: number | null = null;
  let basis: EvalCost['basis'] = 'none';
  const creditRate = prices.credits[entry.run.agent]?.usdPerCredit;
  const priced = estimateMarketCost(entry.tokens, entry.canonical, prices, entry.run.agent);
  if (priced !== null) { usd = priced; basis = 'price'; }
  else if (entry.credits !== null && entry.credits > 0 && creditRate !== null && creditRate !== undefined && creditRate > 0) { usd = entry.credits * creditRate; basis = 'credit'; }
  else if (entry.single && entry.run.costUsd !== null && entry.run.costUsd > 0) { usd = entry.run.costUsd; basis = 'reported'; }
  const equivalent = estimateMarketCost(entry.tokens, price?.equivalentOf ?? entry.canonical, prices, entry.run.agent);
  return { usd, equivalent, basis };
}

function newAgg(agent: AgentId, provider: string | null, model: string): Agg {
  return {
    agent, provider, model, runs: 0, finished: 0, successDenom: 0, successNum: 0, durations: [],
    tokens: emptyTokens(), speedOut: [], speedTotal: [], speedSamples: 0,
    reviewCount: 0, scored: 0, scoreSum: 0, defects: 0, pass: 0, partial: 0, fail: 0,
    usdSum: 0, usdKnown: 0, eqSum: 0, eqKnown: 0, bases: new Set(),
    verified: true, reviews: [], daily: new Map(),
  };
}

function accumulate(agg: Agg, entry: Entry, review: TaskReview | undefined, prices: ModelPrices): void {
  const { run } = entry;
  agg.runs += 1;
  agg.verified = agg.verified && entry.reported && !genericModel(entry.canonical);
  agg.tokens = addTokens(agg.tokens, entry.tokens);
  if (FINISHED.includes(run.status)) {
    agg.finished += 1;
    if (run.durationMs !== null) agg.durations.push(run.durationMs);
    if (run.errorCategory !== 'quota' && run.errorCategory !== 'auth' && run.errorCategory !== 'capacity') {
      agg.successDenom += 1;
      if (run.status === 'done' && run.checkPassed !== false && run.errorCategory === null) agg.successNum += 1;
    }
  }
  if (entry.single && run.status === 'done' && run.errorCategory === null && run.checkPassed !== false) {
    const speed = tokensPerSecond(entry.tokens.input, entry.tokens.output, run.durationMs);
    if (speed.outTps !== null || speed.totalTps !== null) {
      agg.speedSamples += 1;
      if (speed.outTps !== null) agg.speedOut.push(speed.outTps);
      if (speed.totalTps !== null) agg.speedTotal.push(speed.totalTps);
    }
  }
  const cost = entryCost(entry, prices);
  if (cost.usd !== null) { agg.usdSum += cost.usd; agg.usdKnown += 1; agg.bases.add(cost.basis); }
  if (cost.equivalent !== null) { agg.eqSum += cost.equivalent; agg.eqKnown += 1; }
  if (review) {
    agg.reviews.push(review);
    agg.reviewCount += 1;
    agg.defects += review.defects;
    if (review.score !== null) { agg.scored += 1; agg.scoreSum += review.score; }
    agg[review.verdict] += 1;
  }
  let daily = agg.daily.get(entry.day);
  if (!daily) { daily = { tokens: emptyTokens(), usdSum: 0, usdKnown: 0, eqSum: 0, eqKnown: 0, entries: 0 }; agg.daily.set(entry.day, daily); }
  daily.tokens = addTokens(daily.tokens, entry.tokens);
  daily.entries += 1;
  if (cost.usd !== null) { daily.usdSum += cost.usd; daily.usdKnown += 1; }
  if (cost.equivalent !== null) { daily.eqSum += cost.equivalent; daily.eqKnown += 1; }
}

function finalizeCost(agg: Agg): EvalCost {
  const complete = agg.runs > 0 && agg.usdKnown === agg.runs;
  const usd = agg.usdKnown > 0 ? agg.usdSum : null;
  const equivalent = agg.runs > 0 && agg.eqKnown === agg.runs ? agg.eqSum : null;
  const basis: EvalCost['basis'] = agg.bases.size === 0 ? 'none' : agg.bases.size === 1 ? [...agg.bases][0]! : agg.bases.has('reported') ? 'reported' : 'price';
  return { usd, equivalentUsd: equivalent, basis, perRunUsd: complete && usd !== null ? usd / agg.runs : null, coverage: agg.usdKnown, totalRuns: agg.runs };
}

function toRow(agg: Agg, bench: BenchScore[], prices: ModelPrices): EvalRow {
  const warnings: string[] = [];
  if (!agg.verified) warnings.push('Model identity not verified');
  if (agg.usdKnown < agg.runs) warnings.push('Cost coverage is partial');
  const priceKey = canonicalModel(agg.model, prices, agg.agent);
  const resolvedPrice = resolveMarketPrice(agg.model, prices, agg.agent);
  return {
    id: evalIdentity(agg.agent, agg.provider, agg.model), model: agg.model, agent: agg.agent, provider: agg.provider,
    priceKey,
    priceConfigured: !!resolvedPrice && [resolvedPrice.input, resolvedPrice.cachedInput, resolvedPrice.output].some(value => value !== null),
    userScore: (prices.models[priceKey] ?? resolvedPrice)?.userScore ?? null,
    identityVerified: agg.verified, runs: agg.runs,
    successRate: agg.successDenom > 0 ? agg.successNum / agg.successDenom : null,
    avgDurationMs: agg.durations.length > 0 ? agg.durations.reduce((a, b) => a + b, 0) / agg.durations.length : null,
    tokens: agg.tokens,
    speed: { outTps: median(agg.speedOut), totalTps: median(agg.speedTotal), samples: agg.speedSamples },
    review: {
      count: agg.reviewCount, scored: agg.scored, avgScore: agg.scored > 0 ? agg.scoreSum / agg.scored : null,
      defects: agg.defects, pass: agg.pass, partial: agg.partial, fail: agg.fail,
    },
    bench, cost: finalizeCost(agg), rank: null, rankScore: null, provisional: true, warnings,
  };
}

function buildEval(store: Store, prices: ModelPrices, query: EvalQuery, now: number): { response: EvalResponse; details: Map<string, { reviews: TaskReview[]; daily: EvalDaily[] }> } {
  const sinceMs = now - query.days * 86_400_000;
  const allReviews = store.listTaskReviews();
  const latestByRun = new Map<string, TaskReview>();
  for (const review of allReviews) latestByRun.set(review.runId, review); // ordered oldest first, last wins
  let runs = store.listRuns().filter(run => {
    const time = run.endedAt ?? run.startedAt;
    return time !== null && time >= sinceMs;
  });
  if (query.category !== null) runs = runs.filter(run => latestByRun.get(run.id)?.category === query.category);
  const usageByRun = new Map<string, RunModelUsage[]>();
  for (const row of store.listModelUsage({})) {
    const list = usageByRun.get(row.runId);
    if (list) list.push(row); else usageByRun.set(row.runId, [row]);
  }
  const aggs = new Map<string, Agg>();
  for (const run of runs) {
    const review = latestByRun.get(run.id);
    // Qoder's recorder may label usage with the requested model even after an
    // upstream fallback. Token authority alone cannot verify model identity.
    const reportedModels = run.agent === 'qodercli' ? new Set(store.readEvents(run.id).flatMap(({ event }) =>
      event.kind === 'model' && event.source === 'reported' && !genericModel(event.model)
        ? [canonicalModel(event.model, prices, run.agent)] : [])) : null;
    for (const entry of runEntries(run, usageByRun.get(run.id) ?? [], prices)) {
      if (reportedModels !== null) entry.reported = reportedModels.has(entry.canonical) && (!entry.single || reportedModels.size === 1);
      const id = evalIdentity(run.agent, entry.provider, entry.canonical);
      let agg = aggs.get(id);
      if (!agg) { agg = newAgg(run.agent, entry.provider, entry.canonical); aggs.set(id, agg); }
      const matchingReview = review && (review.model !== null
        ? canonicalModel(review.model, prices, run.agent) === entry.canonical && review.provider === entry.provider
        : entry.single) ? review : undefined;
      accumulate(agg, entry, matchingReview, prices);
    }
  }
  const benches = store.listBenchScores().map(b => ({ ...b, model: canonicalModel(b.model, prices, b.agent) }));
  const rows: EvalRow[] = [];
  const details = new Map<string, { reviews: TaskReview[]; daily: EvalDaily[] }>();
  const finishedById = new Map<string, number>();
  for (const [id, agg] of aggs) {
    const matching = benches.filter(b => b.model === agg.model
      && (b.agent === null || b.agent === agg.agent) && (b.provider === null || b.provider === agg.provider));
    const row = toRow(agg, matching, prices);
    rows.push(row);
    finishedById.set(id, agg.finished);
    details.set(id, {
      reviews: agg.reviews.slice().sort((a, b) => b.createdAt - a.createdAt),
      daily: [...agg.daily.entries()].sort(([a], [b]) => a.localeCompare(b)).map(([day, d]) => ({
        day, tokens: d.tokens,
        costUsd: d.usdKnown === d.entries ? d.usdSum : null,
        equivalentUsd: d.eqKnown === d.entries ? d.eqSum : null,
      })),
    });
  }
  if (query.all) {
    const benchOnly = new Map<string, BenchScore[]>();
    for (const bench of benches) {
      const covered = rows.some(row => row.model === bench.model
        && (bench.agent === null || bench.agent === row.agent) && (bench.provider === null || bench.provider === row.provider));
      if (covered) continue;
      const list = benchOnly.get(bench.model);
      if (list) list.push(bench); else benchOnly.set(bench.model, [bench]);
    }
    for (const [model, list] of benchOnly) {
      const id = evalIdentity(null, null, model);
      const priceKey = canonicalModel(model, prices);
      rows.push({
        id, model, agent: null, provider: null, identityVerified: false, runs: 0, successRate: null, avgDurationMs: null,
        priceKey,
        userScore: (prices.models[priceKey] ?? resolveMarketPrice(model, prices))?.userScore ?? null,
        tokens: emptyTokens(), speed: { outTps: null, totalTps: null, samples: 0 },
        review: { count: 0, scored: 0, avgScore: null, defects: 0, pass: 0, partial: 0, fail: 0 },
        bench: list, cost: { usd: null, equivalentUsd: null, basis: 'none', perRunUsd: null, coverage: 0, totalRuns: 0 },
        rank: null, rankScore: null, provisional: true, warnings: ['Model identity not verified'],
      });
      details.set(id, { reviews: [], daily: [] });
      finishedById.set(id, 0);
    }
  }
  rankRows(rows, finishedById, prices);
  rows.sort((a, b) => {
    if (a.rank !== null && b.rank !== null) return a.rank - b.rank;
    if (a.rank !== null) return -1;
    if (b.rank !== null) return 1;
    if (a.rankScore !== b.rankScore) return (b.rankScore ?? -1) - (a.rankScore ?? -1);
    return a.id < b.id ? -1 : a.id > b.id ? 1 : 0;
  });
  const categories = [...new Set(allReviews.map(review => review.category).filter((c): c is string => c !== null))].sort();
  return {
    response: { rows, days: query.days, category: query.category, categories, generatedAt: now, rankWeights: prices.rankWeights },
    details,
  };
}

function rankRows(rows: EvalRow[], finishedById: Map<string, number>, prices: ModelPrices): void {
  const effectiveCost = (row: EvalRow): number | null =>
    row.cost.coverage === row.cost.totalRuns && row.cost.usd !== null && row.tokens.total !== null && row.tokens.total > 0
      ? row.cost.usd / row.tokens.total * 1_000_000 : null;
  const maxOut = Math.max(0, ...rows.map(row => row.speed.outTps ?? 0));
  const costs = rows.map(effectiveCost).filter((c): c is number => c !== null);
  const maxCost = costs.length > 0 ? Math.max(...costs) : null;
  for (const row of rows) {
    const cost = effectiveCost(row);
    row.rankScore = rankScore({
      review: row.review.avgScore !== null ? row.review.avgScore / 10 : null,
      success: row.successRate,
      speed: maxOut > 0 && row.speed.outTps !== null ? row.speed.outTps / maxOut : null,
      cost: cost === null || maxCost === null ? null : maxCost === 0 ? 1 : 1 - cost / maxCost,
    }, prices.rankWeights);
    row.provisional = (finishedById.get(row.id) ?? 0) < 3 || row.review.scored < 1 || !row.identityVerified;
  }
  const eligible = rows.filter(row => !row.provisional && row.rankScore !== null)
    .sort((a, b) => b.rankScore! - a.rankScore! || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0));
  eligible.forEach((row, index) => { row.rank = index + 1; });
}

export function computeEval(store: Store, prices: ModelPrices, query: EvalQuery, now = Date.now()): EvalResponse {
  return buildEval(store, prices, query, now).response;
}

export function computeEvalDetail(store: Store, prices: ModelPrices, query: EvalModelQuery, now = Date.now()): EvalDetail | null {
  const canonical = canonicalModel(query.model, prices, query.agent);
  const { response, details } = buildEval(store, prices, { days: query.days, category: query.category, all: true }, now);
  const row = response.rows.find(r => r.model === canonical && r.agent === query.agent && r.provider === query.provider);
  if (!row) return null;
  const detail = details.get(row.id)!;
  return { row, reviews: detail.reviews, daily: detail.daily };
}
