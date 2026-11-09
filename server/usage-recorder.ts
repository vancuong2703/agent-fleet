import type { AgentId, FleetEvent } from '../shared/types.js';
import type { RunModelUsage } from '../shared/model-data.js';
import { calibratedRates, effectiveRate } from './calibration.js';
import { readModelPrefs } from './model-catalog.js';
import type { Store } from './store.js';

const fields = ['inputTokens', 'cachedInputTokens', 'outputTokens', 'reasoningTokens'] as const;
type Tokens = Pick<RunModelUsage, typeof fields[number]>;
const emptyTokens = (): Tokens => ({ inputTokens: null, cachedInputTokens: null, outputTokens: null, reasoningTokens: null });

export function usageDay(ts: number): string {
  const date = new Date(ts);
  return `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, '0')}-${String(date.getDate()).padStart(2, '0')}`;
}

export function createUsageRecorder(
  store: Store,
  ctx: { runId: string; taskId: string; agent: AgentId },
  onRow: (row: RunModelUsage) => void,
): { record(event: FleetEvent, ts: number): void; finalize(): void } {
  const models = new Map<string, { reported: Tokens; measured: Tokens; hasReport: boolean; hasMeasured: boolean }>();
  const seen = new Set<string>();
  let finalized = false;
  return {
    record(event, ts) {
      if (event.kind !== 'usage' || event.usageScope === 'cumulative') return;
      const model = event.model ?? 'unknown';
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
      const valid = (value: number | undefined): value is number => value !== undefined && Number.isFinite(value) && value >= 0;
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
    },
    finalize() {
      if (finalized) return;
      finalized = true;
      if (ctx.agent !== 'qodercli') return;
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
