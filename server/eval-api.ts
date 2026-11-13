import type { FastifyInstance } from 'fastify';
import type { AgentId } from '../shared/types.js';
import { canonicalModel, type BenchScore, type ReviewInput, type TaskReview } from '../shared/eval.js';
import { FleetError } from './service.js';
import type { Store } from './store.js';
import { computeEval, computeEvalDetail } from './eval.js';
import { loadPrices, savePrices } from './model-prices.js';

const AGENT_IDS: readonly AgentId[] = ['codex', 'qodercli', 'agy', 'opencode', 'dsh', 'fake'];
const REVIEWER_TOOLS = new Set(['agy', 'codex', 'qodercli', 'opencode', 'dsh', 'claude', 'powershell']);
const VERDICTS = ['pass', 'partial', 'fail'];

const isRecord = (v: unknown): v is Record<string, unknown> => typeof v === 'object' && v !== null && !Array.isArray(v);
const bad = (message: string): FleetError => new FleetError('bad_request', message);

function optionalText(value: unknown, field: string, max: number): string | null {
  if (value === undefined || value === null) return null;
  if (typeof value !== 'string' || value.length > max) throw bad(`${field} must be a string of at most ${max} characters`);
  return value;
}

function reviewerOf(raw: unknown): string {
  const tool = typeof raw === 'string' ? raw.trim().toLowerCase() : '';
  return REVIEWER_TOOLS.has(tool) ? tool : 'user';
}

function parseDays(value: unknown): number {
  if (value === undefined || value === '') return 30;
  const days = Number(value);
  if (!Number.isInteger(days) || days < 1 || days > 365) throw bad('days must be an integer between 1 and 365');
  return days;
}

function parseCategory(value: unknown): string | null {
  if (value === undefined || value === '') return null;
  if (typeof value !== 'string' || value.length > 64) throw bad('category must be a string of at most 64 characters');
  return value;
}

function parseAll(value: unknown): boolean {
  if (value === undefined || value === '' || value === '0' || value === 0) return false;
  if (value === '1' || value === 1) return true;
  throw bad('all must be 0 or 1');
}

function httpUrl(value: string): boolean {
  try { const url = new URL(value); return url.protocol === 'http:' || url.protocol === 'https:'; }
  catch { return false; }
}

/** Validates one bench item fully before anything is written; web scores need an http(s) source and a measurement date. */
function validateBenchInput(value: unknown, store: Store): Omit<BenchScore, 'id'> {
  if (!isRecord(value)) throw bad('bench score must be an object');
  const model = value.model;
  if (typeof model !== 'string' || model.length === 0 || model.length > 200) throw bad('model must be a non-empty string (max 200)');
  const benchmark = value.benchmark;
  if (typeof benchmark !== 'string' || benchmark.length === 0 || benchmark.length > 200) throw bad('benchmark must be a non-empty string (max 200)');
  if (typeof value.score !== 'number' || !Number.isFinite(value.score)) throw bad('score must be a finite number');
  if (value.source !== 'local' && value.source !== 'web') throw bad('source must be local or web');
  const url = optionalText(value.url, 'url', 2048);
  if (url !== null && !httpUrl(url)) throw bad('url must be an http(s) URL');
  if (value.source === 'web' && url === null) throw bad('web bench scores require a source url');
  let measuredAt: number;
  if (value.measuredAt === undefined || value.measuredAt === null) {
    if (value.source === 'web') throw bad('web bench scores require measuredAt');
    measuredAt = Date.now();
  } else if (typeof value.measuredAt === 'number' && Number.isFinite(value.measuredAt) && value.measuredAt > 0) {
    measuredAt = value.measuredAt;
  } else throw bad('measuredAt must be a positive epoch-ms number');
  let agent: AgentId | null = null;
  if (value.agent !== undefined && value.agent !== null) {
    if (!AGENT_IDS.includes(value.agent as AgentId)) throw bad('unknown agent');
    agent = value.agent as AgentId;
  }
  const taskId = optionalText(value.taskId, 'taskId', 100);
  if (taskId !== null && !store.getTask(taskId)) throw bad(`task not found: ${taskId}`);
  return {
    model, benchmark, score: value.score, source: value.source, url, measuredAt, agent,
    provider: optionalText(value.provider, 'provider', 100),
    scale: optionalText(value.scale, 'scale', 32),
    evaluator: optionalText(value.evaluator, 'evaluator', 100),
    taskId, note: optionalText(value.note, 'note', 4000),
  };
}

export function registerEvalRoutes(routes: FastifyInstance, o: { store: Store }): void {
  const { store } = o;

  routes.post<{ Params: { id: string }; Body: ReviewInput }>('/api/tasks/:id/review', async (request) => {
    const task = store.getTask(request.params.id);
    if (!task) throw new FleetError('not_found', `Task not found: ${request.params.id}`);
    const body: unknown = request.body;
    if (!isRecord(body)) throw bad('review body must be an object');
    if (!VERDICTS.includes(String(body.verdict))) throw bad('verdict must be pass, partial or fail');
    let score: number | null = null;
    if (body.score !== undefined && body.score !== null) {
      if (typeof body.score !== 'number' || !Number.isFinite(body.score) || body.score < 0 || body.score > 10) throw bad('score must be between 0 and 10');
      score = body.score;
    }
    const defects = body.defects ?? 0;
    if (typeof defects !== 'number' || !Number.isInteger(defects) || defects < 0) throw bad('defects must be a non-negative integer');
    const run = body.runId === undefined || body.runId === null ? store.latestRun(task.id) : store.getRun(String(body.runId));
    if (!run) throw bad('task has no run to review');
    if (run.taskId !== task.id) throw bad(`run ${run.id} does not belong to task ${task.id}`);
    const usage = store.listModelUsage({ runId: run.id });
    const model = run.model ?? (usage.length === 1 ? usage[0]!.model : null);
    const provider = usage.find(row => row.model === model)?.provider ?? null;
    return store.upsertTaskReview({
      taskId: task.id, runId: run.id, agent: run.agent, model, provider, score, defects,
      verdict: body.verdict as TaskReview['verdict'],
      category: optionalText(body.category, 'category', 64),
      note: optionalText(body.note, 'note', 4000),
      reviewer: reviewerOf(request.headers['x-fleet-client-tool']),
    });
  });

  routes.get<{ Params: { id: string } }>('/api/tasks/:id/reviews', async (request) => {
    if (!store.getTask(request.params.id)) throw new FleetError('not_found', `Task not found: ${request.params.id}`);
    return store.listTaskReviews({ taskId: request.params.id });
  });

  routes.get<{ Querystring: { model?: string } }>('/api/reviews', async (request) => {
    const reviews = store.listTaskReviews();
    const model = request.query.model;
    if (!model) return reviews;
    const prices = loadPrices();
    const canonical = canonicalModel(model, prices);
    return reviews.filter(review => review.model === model || (review.model !== null && canonicalModel(review.model, prices) === canonical));
  });

  routes.delete<{ Params: { id: string } }>('/api/reviews/:id', async (request) => {
    if (!store.deleteTaskReview(request.params.id)) throw new FleetError('not_found', `Review not found: ${request.params.id}`);
    return { ok: true };
  });

  routes.post('/api/bench-scores', async (request) => store.addBenchScore(validateBenchInput(request.body, store)));

  routes.get<{ Querystring: { model?: string } }>('/api/bench-scores', async (request) => {
    const benches = store.listBenchScores();
    const model = request.query.model;
    if (!model) return benches;
    const prices = loadPrices();
    const canonical = canonicalModel(model, prices);
    return benches.filter(bench => bench.model === model || canonicalModel(bench.model, prices) === canonical);
  });

  routes.post('/api/bench-scores/import', async (request) => {
    const body: unknown = request.body;
    if (!Array.isArray(body)) throw bad('import body must be a JSON array of bench scores');
    if (body.length > 1000) throw bad('import is limited to 1000 items');
    const validated = body.map(item => validateBenchInput(item, store));
    return store.addBenchScores(validated);
  });

  routes.delete<{ Params: { id: string } }>('/api/bench-scores/:id', async (request) => {
    if (!store.deleteBenchScore(request.params.id)) throw new FleetError('not_found', `Bench score not found: ${request.params.id}`);
    return { ok: true };
  });

  routes.get('/api/model-prices', async () => loadPrices());

  routes.put('/api/model-prices', async (request) => {
    try { return savePrices(request.body); }
    catch (error) { throw bad(error instanceof Error ? error.message : String(error)); }
  });

  routes.get<{ Querystring: { days?: string; category?: string; all?: string } }>('/api/eval', async (request) => {
    const query = { days: parseDays(request.query.days), category: parseCategory(request.query.category), all: parseAll(request.query.all) };
    return computeEval(store, loadPrices(), query);
  });

  routes.get<{ Querystring: { agent?: string; provider?: string; model?: string; days?: string; category?: string } }>('/api/eval/model', async (request) => {
    const { agent, provider, model } = request.query;
    if (!model) throw bad('model is required');
    if (agent !== undefined && agent !== '' && !AGENT_IDS.includes(agent as AgentId)) throw bad('unknown agent');
    const detail = computeEvalDetail(store, loadPrices(), {
      agent: agent ? agent as AgentId : null,
      provider: provider ? provider : null,
      model,
      days: parseDays(request.query.days),
      category: parseCategory(request.query.category),
    });
    if (!detail) throw new FleetError('not_found', `No evaluation row for model ${model}`);
    return detail;
  });
}