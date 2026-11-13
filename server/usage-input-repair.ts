import type { FleetEvent } from '../shared/types.js';
import type { Store } from './store.js';

type Usage = Extract<FleetEvent, { kind: 'usage' }>;
const valid = (value: number | undefined): value is number => value !== undefined && Number.isFinite(value) && value >= 0;

/** Repair only closed runs whose stored tokens match their original delta log.
 * AGY/DSH used exclusive input before the normalization marker. Old OpenCode
 * is identifiable only when a delta has cache > input; ambiguous logs stay as-is.
 * No logs, prices, credits, output tokens or reported charges are rewritten.
 */
export function repairLegacyInputTokens(store: Store): number {
  let repaired = 0;
  for (const run of store.listRuns()) {
    if (!['agy', 'dsh', 'opencode'].includes(run.agent) || ['queued', 'running'].includes(run.status)) continue;
    const rows = store.listModelUsage({ runId: run.id });
    if (!rows.length) continue;
    const groups = new Map<string, Usage[]>();
    const seen = new Set<string>();
    for (const { event } of store.readEvents(run.id)) {
      if (event.kind !== 'usage' || event.usageScope === 'cumulative' || event.tokenSource === 'measured') continue;
      const model = event.model ?? run.model ?? 'unknown';
      if (event.usageId) {
        const key = JSON.stringify([model, event.provider, event.usageId]);
        if (seen.has(key)) continue;
        seen.add(key);
      }
      const list = groups.get(model) ?? [];
      list.push(event); groups.set(model, list);
    }
    let adjustment = 0;
    const oldTotal = rows.every(row => row.inputTokens !== null) ? rows.reduce((sum, row) => sum + row.inputTokens!, 0) : null;
    for (const row of rows) {
      const events = groups.get(row.model) ?? (rows.length === 1 && groups.size === 1 ? [...groups.values()][0] : undefined);
      if (!events?.length || row.tokenSource !== 'reported' || !events.every(e => valid(e.inputTokens))) continue;
      const legacyOpenCode = events.some(e => e.inputIncludesCache !== true && valid(e.cachedInputTokens) && e.cachedInputTokens > e.inputTokens!);
      const sum = (field: 'inputTokens' | 'cachedInputTokens' | 'outputTokens') => events.some(e => valid(e[field]))
        ? events.reduce((total, e) => total + (valid(e[field]) ? e[field]! : 0), 0) : null;
      if (sum('inputTokens') !== row.inputTokens || sum('cachedInputTokens') !== row.cachedInputTokens || sum('outputTokens') !== row.outputTokens) continue;
      const delta = events.reduce((total, event) => total + (event.inputIncludesCache !== true && (run.agent !== 'opencode' || legacyOpenCode) && valid(event.cachedInputTokens) ? event.cachedInputTokens : 0), 0);
      if (delta <= 0) continue;
      store.replaceModelUsageTokens(run.id, row.model, {
        inputTokens: row.inputTokens! + delta, cachedInputTokens: row.cachedInputTokens,
        outputTokens: row.outputTokens, reasoningTokens: row.reasoningTokens, tokenSource: row.tokenSource,
      });
      adjustment += delta; repaired += 1;
    }
    if (adjustment > 0 && run.inputTokens !== null && run.inputTokens === oldTotal) store.updateRun(run.id, { inputTokens: run.inputTokens + adjustment });
  }
  return repaired;
}
