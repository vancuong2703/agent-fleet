import type { AgentId, FleetEvent } from '../shared/types.js';
import type { RunModelUsage } from '../shared/model-data.js';
import { calibratedRates, effectiveRate } from './calibration.js';
import { readModelPrefs } from './model-catalog.js';
import { isGenericModel } from './model-usage.js';
import type { Store } from './store.js';

const fields = ['inputTokens', 'cachedInputTokens', 'outputTokens', 'reasoningTokens'] as const;
type Tokens = Pick<RunModelUsage, typeof fields[number]>;
const emptyTokens = (): Tokens => ({ inputTokens: null, cachedInputTokens: null, outputTokens: null, reasoningTokens: null });
const valid = (value: number | undefined): value is number => value !== undefined && Number.isFinite(value) && value >= 0;
const isQoderAlias = (model: string): boolean => /^auto$/i.test(model) || isGenericModel(model) || /^q\w*model/i.test(model);
type UsageEvent = Extract<FleetEvent, { kind: 'usage' }>;

export function usageDay(ts: number): string {
  const date = new Date(ts);
  return `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, '0')}-${String(date.getDate()).padStart(2, '0')}`;
}

export function createUsageRecorder(
  store: Store,
  ctx: { runId: string; taskId: string; agent: AgentId; selectedModel: string | null },
  onRow: (row: RunModelUsage) => void,
): { record(event: FleetEvent, ts: number): void; finalize(): void; observedReportedModels: string[] } {
  const models = new Map<string, { reported: Tokens; measured: Tokens; hasReport: boolean; hasMeasured: boolean }>();
  const seen = new Set<string>();
  const pending: { event: UsageEvent; ts: number }[] = [];
  let firstConcrete: string | null = null;
  let lastModel = 'unknown';
  let resultCredits: number | null = null;
  let resultTs = 0;
  let finalized = false;
  const preferredModel = () => ctx.selectedModel ?? firstConcrete;
  // Concrete models the CLI reported, in observation order, for run.reportedModel.
  // Billing attribution below is unchanged; this never feeds writeUsage.
  const observedReportedModels: string[] = [];
  const noteObserved = (model: string) => {
    const name = model.trim();
    if (!name || /^(?:auto|unknown)$/i.test(name) || observedReportedModels.includes(name)) return;
    observedReportedModels.push(name);
  };
  function writeUsage(event: UsageEvent, ts: number) {
    const original = event.model ?? 'unknown';
    const model = ctx.agent === 'qodercli'
      ? ctx.selectedModel ?? (isQoderAlias(original) ? firstConcrete ?? original : original)
      : original;
    const source = event.tokenSource ?? 'reported';
    // Meter snapshots can emit multiple fresh suffixes with the same message id.
    if (event.usageId && source !== 'measured') {
      const key = JSON.stringify([model, event.provider, event.usageId]);
      if (seen.has(key)) return;
      seen.add(key);
    }
    let state = models.get(model);
    if (!state) {
      state = { reported: emptyTokens(), measured: emptyTokens(), hasReport: false, hasMeasured: false };
      models.set(model, state);
    }
    const hasTokens = fields.some(field => valid(event[field]));
    const positive = fields.some(field => (event[field] ?? 0) > 0 && valid(event[field]));
    const credits = valid(event.credits) ? event.credits : null;
    if (!hasTokens && credits === null) return;
    if (source === 'reported' && positive) state.hasReport = true;
    if (source === 'measured' && hasTokens) state.hasMeasured = true;
    const target = source === 'measured' ? state.measured : state.reported;
    if (!(source === 'measured' && state.hasReport)) {
      for (const field of fields) if (valid(event[field])) target[field] = (target[field] ?? 0) + event[field]!;
    }
    const tokenSource = state.hasReport || !state.hasMeasured ? 'reported' : 'measured';
    store.addModelUsage({
      ...ctx, model, provider: event.provider ?? null, day: usageDay(ts), ...emptyTokens(), tokenSource,
      credits, billable: event.billable ?? null, creditSource: credits === null ? null : 'reported',
    });
    const row = store.replaceModelUsageTokens(ctx.runId, model, {
      ...(tokenSource === 'reported' ? state.reported : state.measured), tokenSource,
    });
    onRow(row);
  }
  function observeModel(model: string) {
    lastModel = model;
    if (firstConcrete !== null || isQoderAlias(model)) return;
    firstConcrete = model;
    for (const item of pending.splice(0)) writeUsage(item.event, item.ts);
  }
  return {
    observedReportedModels,
    record(event, ts) {
      if (event.kind === 'model' && event.source === 'reported') noteObserved(event.model);
      if (event.kind === 'usage' && event.model !== undefined) noteObserved(event.model);
      if (ctx.agent === 'qodercli' && event.kind === 'model' && event.source === 'reported') observeModel(event.model);
      if (event.kind !== 'usage') return;
      if (event.usageScope === 'cumulative') {
        if (ctx.agent === 'qodercli' && event.usageId === 'result' && valid(event.credits)) {
          resultCredits = event.credits;
          resultTs = ts;
        }
        return;
      }
      if (ctx.agent === 'qodercli' && event.model !== undefined) {
        observeModel(event.model);
        // An alias may precede the first concrete report; resolve it once that identity is known.
        if (preferredModel() === null && isQoderAlias(event.model)) {
          pending.push({ event, ts });
          return;
        }
      }
      writeUsage(event, ts);
    },
    finalize() {
      if (finalized) return;
      finalized = true;
      if (ctx.agent !== 'qodercli') return;
      for (const item of pending.splice(0)) writeUsage(item.event, item.ts);
      const rows = store.listModelUsage({ runId: ctx.runId });
      if (resultCredits !== null && rows.every(row => row.credits === null)) {
        const tokens = (row: RunModelUsage) => (row.inputTokens ?? 0) + (row.outputTokens ?? 0);
        const totalTokens = rows.reduce((total, row) => total + tokens(row), 0);
        if (totalTokens > 0) {
          for (const row of rows) {
            onRow(store.addModelUsage({ ...row, ...emptyTokens(), credits: resultCredits * (tokens(row) / totalTokens), creditSource: 'reported' }));
          }
        } else {
          const model = preferredModel() ?? lastModel;
          const row = rows.find(row => row.model === model);
          onRow(store.addModelUsage({
            ...ctx, model, provider: row?.provider ?? null, day: row?.day ?? usageDay(resultTs),
            ...emptyTokens(), tokenSource: row?.tokenSource ?? 'reported',
            credits: resultCredits, billable: row?.billable ?? null, creditSource: 'reported',
          }));
        }
      }
      const prefs = readModelPrefs(ctx.agent);
      for (const row of store.listModelUsage({ runId: ctx.runId })) {
        if (row.credits !== null || (row.inputTokens === null && row.outputTokens === null)) continue;
        const rate = effectiveRate(prefs.rates[row.model] ?? {}, calibratedRates(store, ctx.agent, row.model, Date.now()), 'credit');
        if (rate === null) continue;
        onRow(store.addModelUsage({ ...row, ...emptyTokens(), credits: ((row.inputTokens ?? 0) + (row.outputTokens ?? 0)) * rate / 1_000_000, creditSource: 'converted' }));
      }
    },
  };
}
