import { readdirSync, readFileSync, type Dirent } from 'node:fs';
import { homedir } from 'node:os';
import path from 'node:path';

import type { AgentId } from '../shared/types.js';
import type { QuotaSample } from '../shared/model-data.js';
import type { QuotaWindow } from '../shared/dashboard.js';
import { buildDashboardCheck } from './dashboard.js';
import { dataDir } from './paths.js';

export interface CodexRolloutWindow {
  window: '5h' | 'week';
  beforeUsedPct: number;
  afterUsedPct: number;
  beforeAt: number;
  afterAt: number;
  resetAt: number | null;
}

export interface QuotaWindowInput {
  group: string;
  window: '5h' | 'week';
  beforeUsedPct: number;
  afterUsedPct: number;
  beforeAt: number;
  afterAt: number;
  resetAt: number | null;
}

export interface QuotaSampleInput {
  runId: string;
  agent: AgentId;
  model: string;
  tokens: number;
  startedAt: number;
  endedAt: number;
  overlappingTokens: number;
  windows: QuotaWindowInput[];
  history: QuotaSample[];
}

const ROLLOUT_MAX_DEPTH = 6;
const AGY_SNAPSHOT_TTL_MS = 60_000;
const OUTLIER_FACTOR = 3;
const OUTLIER_MIN_HISTORY = 3;

function findRolloutFile(dir: string, suffix: string, depth = 0): string | null {
  if (depth > ROLLOUT_MAX_DEPTH) return null;
  let entries: Dirent[];
  try {
    entries = readdirSync(dir, { withFileTypes: true });
  } catch {
    return null;
  }
  for (const entry of entries) {
    if (entry.isFile() && entry.name.startsWith('rollout-') && entry.name.endsWith(suffix)) {
      return path.join(dir, entry.name);
    }
  }
  for (const entry of entries) {
    if (!entry.isDirectory()) continue;
    const found = findRolloutFile(path.join(dir, entry.name), suffix, depth + 1);
    if (found !== null) return found;
  }
  return null;
}

interface RolloutRateLimit { used_percent?: unknown; resets_at?: unknown }

/**
 * Reads the Codex session rollout written by the CLI itself: the first and last
 * `token_count` events carry the quota percentages before and after the run.
 * `primary` is the rolling 5-hour window, `secondary` the weekly one.
 */
export function readCodexRollout(
  sessionId: string,
  sessionsDir = path.join(homedir(), '.codex', 'sessions'),
): CodexRolloutWindow[] | null {
  if (sessionId.length === 0 || /[\\/]/.test(sessionId)) return null;
  const file = findRolloutFile(sessionsDir, `-${sessionId}.jsonl`);
  if (file === null) return null;
  let text: string;
  try {
    text = readFileSync(file, 'utf8');
  } catch {
    return null;
  }
  const buckets: Record<'5h' | 'week', { used: number; at: number; resetsAt: number | null }[]> = { '5h': [], week: [] };
  for (const line of text.split('\n')) {
    if (line.trim().length === 0) continue;
    let record: unknown;
    try {
      record = JSON.parse(line);
    } catch {
      continue;
    }
    const event = record as {
      timestamp?: unknown;
      type?: unknown;
      payload?: { type?: unknown; rate_limits?: { primary?: RolloutRateLimit; secondary?: RolloutRateLimit } };
    };
    if (event?.type !== 'event_msg' || event.payload?.type !== 'token_count') continue;
    const at = Date.parse(String(event.timestamp));
    if (!Number.isFinite(at)) continue;
    for (const [key, window] of [['primary', '5h'], ['secondary', 'week']] as const) {
      const limit = event.payload.rate_limits?.[key];
      if (typeof limit?.used_percent !== 'number' || !Number.isFinite(limit.used_percent)) continue;
      const resetsAt = typeof limit.resets_at === 'number' && Number.isFinite(limit.resets_at) ? limit.resets_at * 1000 : null;
      buckets[window].push({ used: limit.used_percent, at, resetsAt });
    }
  }
  const windows: CodexRolloutWindow[] = [];
  for (const window of ['5h', 'week'] as const) {
    const seen = buckets[window];
    const first = seen[0];
    const last = seen[seen.length - 1];
    if (!first || !last) continue;
    windows.push({
      window,
      beforeUsedPct: first.used,
      afterUsedPct: last.used,
      beforeAt: first.at,
      afterAt: last.at,
      resetAt: last.resetsAt,
    });
  }
  return windows.length > 0 ? windows : null;
}

let agyCache: { bin: string; at: number; windows: QuotaWindow[] } | null = null;

export function clearAgyQuotaCache(): void {
  agyCache = null;
}

export async function agyQuotaSnapshot(bin: string, now: number, options: { fresh?: boolean } = {}): Promise<QuotaWindow[]> {
  if (!options.fresh && agyCache !== null && agyCache.bin === bin && now >= agyCache.at && now - agyCache.at < AGY_SNAPSHOT_TTL_MS) {
    return agyCache.windows;
  }
  const { agyVersion, agyStatusReports } = await import('./agy-status.js');
  const reports = await agyStatusReports(bin, dataDir(), await agyVersion(bin), { usageOnly: true });
  const windows = buildDashboardCheck('agy', true, reports, now).quotaWindows ?? [];
  agyCache = { bin, at: now, windows };
  return windows;
}

/**
 * Fills in a missing pre-run baseline when a 1-turn Codex rollout only emitted
 * a single `token_count` event (causing `beforeUsedPct === afterUsedPct`).
 */
export function mergeCodexBeforeWithRollout(
  before: { at: number; windows: QuotaWindow[] } | null,
  rollout: CodexRolloutWindow[],
): CodexRolloutWindow[] {
  return rollout.map((window) => {
    if (before === null || window.beforeUsedPct !== window.afterUsedPct || before.at > window.afterAt) {
      return window;
    }
    const match = before.windows.find(
      (w) => w.group === 'Codex' && w.window === window.window
        && typeof w.remainingPct === 'number' && Number.isFinite(w.remainingPct),
    );
    if (!match) return window;
    const preUsed = 100 - match.remainingPct!;
    if (preUsed >= 0 && preUsed <= window.afterUsedPct) {
      return { ...window, beforeUsedPct: preUsed, beforeAt: before.at };
    }
    return window;
  });
}

function median(values: number[]): number | null {
  if (values.length === 0) return null;
  const sorted = [...values].sort((a, b) => a - b);
  const middle = Math.floor(sorted.length / 2);
  return sorted.length % 2 === 0 ? (sorted[middle - 1]! + sorted[middle]!) / 2 : sorted[middle]!;
}

export function buildQuotaSamples(input: QuotaSampleInput): Omit<QuotaSample, 'id'>[] {
  return input.windows.map((window) => {
    const rawDelta = window.afterUsedPct - window.beforeUsedPct;
    // A concurrent run of the same agent also moved the counter, so scale this
    // run's share by its tokens over the total tokens spent in the interval.
    const totalTokens = input.tokens + input.overlappingTokens;
    const deltaPct = totalTokens > 0 ? (rawDelta * input.tokens) / totalTokens : 0;
    let reason: string | null = null;
    if (window.resetAt !== null && window.resetAt > window.beforeAt && window.resetAt < window.afterAt) {
      reason = 'reset';
    } else if (rawDelta < 0) {
      reason = 'negative';
    } else if (input.tokens > 0) {
      const history = input.history.filter(
        (sample) =>
          !sample.excluded &&
          sample.agent === input.agent &&
          sample.model === input.model &&
          sample.window === window.window &&
          sample.tokens > 0,
      );
      if (history.length >= OUTLIER_MIN_HISTORY) {
        const typical = median(history.map((sample) => sample.deltaPct / sample.tokens));
        if (typical !== null && typical > 0 && deltaPct / input.tokens > OUTLIER_FACTOR * typical) reason = 'outlier';
      }
    }
    return {
      runId: input.runId,
      agent: input.agent,
      model: input.model,
      group: window.group,
      window: window.window,
      beforeUsedPct: window.beforeUsedPct,
      afterUsedPct: window.afterUsedPct,
      deltaPct,
      tokens: input.tokens,
      beforeAt: window.beforeAt,
      afterAt: window.afterAt,
      resetAt: window.resetAt,
      excluded: reason !== null,
      reason,
    };
  });
}
