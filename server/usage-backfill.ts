import type { ModelUsageDelta } from '../shared/model-data.js';
import type { FleetEvent, StoredEvent } from '../shared/types.js';
import type { Store } from './store.js';

type UsageEvent = Extract<FleetEvent, { kind: 'usage' }>;

interface Totals {
  day: string;
  provider: string | null;
  inputTokens: number | null;
  cachedInputTokens: number | null;
  outputTokens: number | null;
  reasoningTokens: number | null;
  credits: number | null;
  billable: boolean | null;
}

/**
 * One-time import of per-model usage from the JSONL event logs written before
 * `run_model_usage` existed. Only numbers the CLI already reported are replayed:
 * a token or credit missing from an old run stays `null`, nothing is measured
 * again, and no quota samples are created. A run that used several models gets
 * one row per (run, model) pair. Idempotent: a run that already has rows is
 * skipped. The Store gates the call on the database's `user_version`, so the
 * flag travels with the database (restore/repair included), not the data dir.
 */
export function backfillModelUsage(store: Store): { runs: number; rows: number } {
  let runs = 0;
  let rows = 0;
  for (const run of store.listRuns()) {
    if (store.listModelUsage({ runId: run.id }).length > 0) continue;
    const byModel = collectUsage(store.readEvents(run.id));
    if (byModel.size === 0) continue;
    for (const [model, totals] of byModel) {
      const delta: ModelUsageDelta = {
        runId: run.id,
        taskId: run.taskId,
        agent: run.agent,
        model,
        provider: totals.provider,
        day: totals.day,
        inputTokens: totals.inputTokens,
        cachedInputTokens: totals.cachedInputTokens,
        outputTokens: totals.outputTokens,
        reasoningTokens: totals.reasoningTokens,
        tokenSource: 'reported',
        credits: totals.credits,
        billable: totals.billable,
        creditSource: totals.credits === null ? null : 'reported',
      };
      store.addModelUsage(delta);
      rows += 1;
    }
    runs += 1;
  }
  return { runs, rows };
}

/**
 * Groups the run's delta usage events by model. Cumulative `result` events are
 * skipped so the run total is not added on top of the per-message deltas, and
 * events without a model are left unattributed (they have no row to belong to).
 */
function collectUsage(events: StoredEvent[]): Map<string, Totals> {
  const byModel = new Map<string, Totals>();
  for (const { ts, event } of events) {
    if (event.kind !== 'usage' || event.usageScope === 'cumulative') continue;
    const model = event.model;
    if (typeof model !== 'string' || model.length === 0) continue;
    let totals = byModel.get(model);
    if (!totals) {
      totals = {
        day: localDay(ts),
        provider: null,
        inputTokens: null,
        cachedInputTokens: null,
        outputTokens: null,
        reasoningTokens: null,
        credits: null,
        billable: null,
      };
      byModel.set(model, totals);
    }
    accumulate(totals, event);
  }
  return byModel;
}

function accumulate(totals: Totals, event: UsageEvent): void {
  totals.inputTokens = add(totals.inputTokens, event.inputTokens);
  totals.cachedInputTokens = add(totals.cachedInputTokens, event.cachedInputTokens);
  totals.outputTokens = add(totals.outputTokens, event.outputTokens);
  totals.reasoningTokens = add(totals.reasoningTokens, event.reasoningTokens);
  totals.credits = add(totals.credits, event.credits);
  if (totals.provider === null && typeof event.provider === 'string' && event.provider.length > 0) {
    totals.provider = event.provider;
  }
  if (typeof event.billable === 'boolean') totals.billable = event.billable;
}

/** Sums reported numbers, keeping `null` until the first real value arrives. */
function add(current: number | null, value: number | undefined): number | null {
  if (typeof value !== 'number' || !Number.isFinite(value)) return current;
  return (current ?? 0) + value;
}

/** Local calendar day (`YYYY-MM-DD`), matching the spec's "ngày theo giờ máy". */
function localDay(ts: number): string {
  const date = new Date(ts);
  return `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, '0')}-${String(
    date.getDate(),
  ).padStart(2, '0')}`;
}
