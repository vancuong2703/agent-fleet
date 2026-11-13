import type { Page } from '@playwright/test';
import type { BenchScore, EvalDaily, EvalDetail, EvalResponse, EvalRow, ModelPrices, TaskReview } from '../../shared/eval.js';

/** A fixed clock so stale-bench and "measuredAt" guards are deterministic. */
export const EVAL_NOW = Date.parse('2026-11-11T10:00:00Z');
const DAY = 86_400_000;
const AGENTS = ['codex', 'qodercli', 'agy', 'opencode'] as const;
const MODELS = ['gpt-6.1-sol', 'Qwen4-Max-Preview', 'gemini-4-argon', 'tokenharbor/deepseek-v4.1-flash:free'];

export function bench(overrides: Partial<BenchScore> = {}): BenchScore {
  return {
    id: 'b-1', model: MODELS[0]!, agent: 'codex', provider: 'openai', benchmark: 'SWE-bench Verified', score: 62.4, scale: '%',
    source: 'web', url: 'https://example.com/swe-bench', evaluator: 'leader', taskId: null, note: null, measuredAt: EVAL_NOW - 10 * DAY, ...overrides,
  };
}

export function evalRow(index: number, overrides: Partial<EvalRow> = {}): EvalRow {
  const agent = AGENTS[index % AGENTS.length]!;
  const model = index < 4 ? MODELS[index]! : `${MODELS[index % MODELS.length]}-v${index}`;
  return {
    id: JSON.stringify([agent, 'prov', model]), model, agent, provider: 'prov', identityVerified: true, runs: 5 + index,
    successRate: 0.9 - index * 0.02, avgDurationMs: 30_000 + index * 1_000,
    tokens: { input: 100_000 + index * 1_000, cached: 20_000, output: 5_000, total: 105_000 + index * 1_000 },
    speed: { outTps: 20 - index, totalTps: 45, samples: 4 },
    review: { count: 2, scored: 2, avgScore: 8 - index * 0.3, defects: index % 3, pass: 2, partial: 0, fail: 0 },
    bench: index === 0 ? [bench(), bench({ id: 'b-2', benchmark: 'Local slime', source: 'local', taskId: 't-eval-bench', url: null, measuredAt: EVAL_NOW - 200 * DAY, evaluator: 'codex' })] : [],
    cost: { usd: 0.5 + index * 0.1, equivalentUsd: 0.9 + index * 0.1, basis: 'price', perRunUsd: 0.1, coverage: 1, totalRuns: 5 + index },
    userScore: 85 - index * 3,
    rank: index + 1, rankScore: 8 - index * 0.3, provisional: false, warnings: [], ...overrides,
  };
}

export function rows(): EvalRow[] {
  const list = Array.from({ length: 10 }, (_, index) => evalRow(index));
  list[4] = evalRow(4, { rank: null, rankScore: null, provisional: true, warnings: ['Chưa đủ 3 run'] });
  return list;
}

export function evalResponse(list: EvalRow[] = rows(), filters: { days?: number; category?: string | null; all?: number } = {}): EvalResponse {
  return { rows: list, days: filters.days ?? 30, category: filters.category ?? null, categories: ['code', 'ui', 'image'], generatedAt: EVAL_NOW, rankWeights: { review: 0.5, success: 0.25, speed: 0.15, cost: 0.1 } };
}

export function reviews(): TaskReview[] {
  return [
    { id: 'rv-1', taskId: 't-eval-1', runId: 'r-eval-1', agent: 'codex', model: MODELS[0]!, provider: 'prov', score: 8.5, defects: 1, verdict: 'pass', category: 'code', note: 'Good plan and check; trimmed the diff well.', reviewer: 'leader', createdAt: EVAL_NOW - DAY },
    { id: 'rv-2', taskId: 't-eval-2', runId: 'r-eval-2', agent: 'codex', model: MODELS[0]!, provider: 'prov', score: null, defects: 2, verdict: 'partial', category: 'ui', note: 'Layout regressed on mobile.', reviewer: 'user', createdAt: EVAL_NOW - 2 * DAY },
  ];
}

export function daily(): EvalDaily[] {
  return [
    { day: '2026-11-09', tokens: { input: 40_000, cached: 10_000, output: 2_000, total: 42_000 }, costUsd: 0.4, equivalentUsd: 0.7 },
    { day: '2026-11-10', tokens: { input: 60_000, cached: 10_000, output: 3_000, total: 63_000 }, costUsd: 0.6, equivalentUsd: 1.1 },
  ];
}

export const PRICES: ModelPrices = {
  currency: 'USD',
  models: { [MODELS[0]!]: { input: 2, cachedInput: 0.5, output: 8, billing: 'api', source: 'https://example.com/pricing', updatedAt: '2026-11-01', aliases: ['gpt-6.1-sol-alias'] } },
  credits: {},
  rankWeights: { review: 0.5, success: 0.25, speed: 0.15, cost: 0.1 },
};

export interface EvalStub {
  /** Rows returned for a plain /api/eval (the "used only" default). */
  list?: EvalRow[];
  /** Rows returned when the request carries all=1. */
  allList?: EvalRow[];
  /** Force a failed first read; set to false to let a retry succeed. */
  fail?: boolean;
  /** Capture of the query strings /api/eval was called with. */
  calls?: URLSearchParams[];
  /** Bodies captured from POST /api/bench-scores. */
  benchPosts?: unknown[];
  /** Bodies captured from PUT /api/model-prices. */
  pricePuts?: unknown[];
  /** Optional hook run after a price PUT so a test can update the rows the next read returns. */
  priceEffect?: (body: ModelPrices) => void;
}

/** Route mocks for every `/api/eval*`, bench and price route (the backend lands with P2). */
export async function stubEval(page: Page, stub: EvalStub = {}): Promise<void> {
  stub.calls ??= [];
  stub.benchPosts ??= [];
  stub.pricePuts ??= [];
  const list = stub.list ?? rows();
  const allList = stub.allList ?? [...list, evalRow(20, { agent: null, provider: null, model: 'bench-only/model', runs: 0, successRate: null })];

  await page.route(url => url.pathname === '/api/eval', route => {
    const query = new URL(route.request().url()).searchParams;
    stub.calls!.push(query);
    if (stub.fail) return route.fulfill({ status: 500, body: 'eval down' });
    const useAll = query.get('all') === '1';
    return route.fulfill({ json: evalResponse(useAll ? allList : list, { days: Number(query.get('days') ?? 30), category: query.get('category'), all: useAll ? 1 : undefined }) });
  });
  await page.route(url => url.pathname === '/api/eval/model', route => {
    const query = new URL(route.request().url()).searchParams;
    const model = query.get('model') ?? MODELS[0]!;
    const base = list.find(entry => entry.model === model) ?? list[0]!;
    const detail: EvalDetail = { row: { ...base, model }, reviews: reviews(), daily: daily() };
    return route.fulfill({ json: detail });
  });
  await page.route(url => url.pathname === '/api/bench-scores', route => {
    if (route.request().method() === 'POST') {
      stub.benchPosts!.push(JSON.parse(route.request().postData() ?? '{}'));
      return route.fulfill({ json: bench({ id: 'b-new' }) });
    }
    return route.fulfill({ json: list.flatMap(entry => entry.bench) });
  });
  await page.route(url => url.pathname === '/api/model-prices', route => {
    if (route.request().method() === 'PUT') {
      const body = JSON.parse(route.request().postData() ?? '{}');
      stub.pricePuts!.push(body);
      stub.priceEffect?.(body as ModelPrices);
      return route.fulfill({ json: body });
    }
    return route.fulfill({ json: PRICES });
  });
  (page as Page & { evalStub?: EvalStub }).evalStub = stub;
}

export function evalStub(page: Page): EvalStub {
  const stub = (page as Page & { evalStub?: EvalStub }).evalStub;
  if (!stub) throw new Error('stubEval() must run before evalStub(page)');
  return stub;
}
