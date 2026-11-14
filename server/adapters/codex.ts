import type { FleetEvent } from '../../shared/types.js';
import path from 'node:path';
import { defaultFinalMessage, rawEvent, type AgentAdapter, type LineParser } from './types.js';
import { asNumber, asRecord, asString, detectCli, parseJsonRecord, usageFrom } from './util.js';

/**
 * Network access lets dependency installs reach the registry. Git metadata
 * remains protected by the Windows sandbox; Fleet commits during merge.
 */
export function codexSandboxArgs(): string[] {
  return ['-c', 'sandbox_workspace_write.network_access=true'];
}

/** A reset time parsed from a quota/limit error message. */
export interface QuotaResetHint {
  /** Best-effort epoch ms of the moment the quota opens again. */
  resetAt?: number;
  /** Human text of the reset moment, e.g. `1:13 PM` or `15 minutes`. */
  resetText?: string;
}

/** Codex prints `You’ve hit your usage limit` with a U+2019 apostrophe. */
const SMART_APOSTROPHES = /[\u2018\u2019\u02BC\uFF07]/g;

function normalizeQuotaText(text: string): string {
  return text.replace(SMART_APOSTROPHES, "'").replace(/\s+/g, ' ').trim();
}

const QUOTA_PHRASES: readonly RegExp[] = [
  /\busage\s+limit\b/i,
  /\brate[\s_-]*limit/i,
  /\binsufficient[\s_-]*quota\b/i,
  /\bexceeded\s+your\s+(?:current\s+)?quota\b/i,
  /\binsufficient[\s_-]*(?:balance|funds|credits?)\b/i,
  /\b(?:quota|usage|credit)\s+(?:exceeded|exhausted|reached)\b/i,
  /\bhit\s+your\s+(?:usage|rate|monthly|weekly)\s+limit\b/i,
];

/** 402/429 only counts as a quota error when the message names a quota-ish subject. */
const HTTP_QUOTA_STATUS = /\b(?:402|429)\b|payment\s+required|too\s+many\s+requests/i;
const HTTP_QUOTA_CONTEXT = /\b(?:quota|balance|credit|billing|usage|limit)\b/i;

/**
 * True when an error message means an exhausted quota/balance (retry later)
 * rather than an agent or transport fault. Accepts ASCII and smart apostrophes.
 */
export function isQuotaErrorText(text: string): boolean {
  const source = normalizeQuotaText(text ?? '');
  if (!source) return false;
  if (QUOTA_PHRASES.some((pattern) => pattern.test(source))) return true;
  return HTTP_QUOTA_STATUS.test(source) && HTTP_QUOTA_CONTEXT.test(source);
}

const MONTH_NAMES = ['jan', 'feb', 'mar', 'apr', 'may', 'jun', 'jul', 'aug', 'sep', 'oct', 'nov', 'dec'];

function monthIndexFromName(name: string): number | undefined {
  const index = MONTH_NAMES.indexOf(name.slice(0, 3).toLowerCase());
  return index === -1 ? undefined : index;
}

const DURATION_UNITS: Readonly<Record<string, number>> = {
  s: 1_000, sec: 1_000, secs: 1_000, second: 1_000, seconds: 1_000,
  m: 60_000, min: 60_000, mins: 60_000, minute: 60_000, minutes: 60_000,
  h: 3_600_000, hr: 3_600_000, hrs: 3_600_000, hour: 3_600_000, hours: 3_600_000,
  d: 86_400_000, day: 86_400_000, days: 86_400_000,
};

/** Build the epoch of a local clock time, rolling forward when it is already past. */
function clockResetAt(hours: number, minutes: number, now: Date, day?: number, month?: number): number | null {
  if (hours > 23 || minutes > 59) return null;
  if (day !== undefined && month !== undefined) {
    if (day < 1 || day > 31) return null;
    let at = new Date(now.getFullYear(), month, day, hours, minutes, 0, 0).getTime();
    // A date more than a day in the past belongs to next year ("resets 3:17 PM on 4 Nov").
    if (at < now.getTime() - 86_400_000) at = new Date(now.getFullYear() + 1, month, day, hours, minutes, 0, 0).getTime();
    return at;
  }
  const at = new Date(now.getFullYear(), now.getMonth(), now.getDate(), hours, minutes, 0, 0).getTime();
  // A clock time already well in the past is the next occurrence of that time.
  return at < now.getTime() - 60_000 ? at + 86_400_000 : at;
}

/**
 * Extract the "try again" moment from a quota/limit error message.
 * Understands `try again at 1:13 PM`, `resets at 2026-11-14T15:00:00Z`,
 * `try again in 15 minutes` and `resets 3:17 PM on 4 Nov`.
 * Returns null when the text carries no reset hint.
 */
export function parseQuotaResetHint(text: string, now: Date = new Date()): QuotaResetHint | null {
  const source = typeof text === 'string' ? text : '';
  if (!source.trim()) return null;

  // 1. An explicit ISO-8601 timestamp is unambiguous: parse it as written.
  const iso = /\b(\d{4})-(\d{2})-(\d{2})(?:[T ]\d{2}:\d{2}(?::\d{2}(?:\.\d{1,3})?)?\s*(?:Z|[+-]\d{2}:?\d{2})?)?\b/.exec(source);
  if (iso) {
    const parsed = Date.parse(iso[0].trim());
    if (Number.isFinite(parsed)) return { resetAt: parsed, resetText: iso[0].trim() };
  }

  // 2. A relative duration: "try again in 15 minutes", "resets in 2h".
  const duration = /\b(?:in|after)\s+(\d+(?:\.\d+)?)\s*(seconds?|secs?|minutes?|mins?|hours?|hrs?|days?|s|m|h|d)\b/i.exec(source);
  if (duration) {
    const unit = DURATION_UNITS[duration[2]!.toLowerCase()];
    const amount = Number(duration[1]);
    if (unit !== undefined && Number.isFinite(amount)) {
      return { resetAt: now.getTime() + amount * unit, resetText: `${duration[1]} ${duration[2]}` };
    }
  }

  // 3. A local clock time: "try again at 1:13 PM", "resets 3:17 PM on 4 Nov".
  const clock = /\b(?:try\s+again|try\s+later|retry|resets?|reset|available|again|at)\s*(?:at|on|from)?\s*(\d{1,2}):(\d{2})(\s*([ap])\.?\s*m\.?)?/i.exec(source);
  if (clock) {
    const minutes = Number(clock[2]);
    let hours = Number(clock[1]);
    const meridiem = clock[4]?.toLowerCase();
    if (meridiem === 'p' && hours < 12) hours += 12;
    if (meridiem === 'a' && hours === 12) hours = 0;
    const tail = source.slice(clock.index + clock[0].length);
    // "on 4 Nov" or "on Nov 4".
    const dayFirst = /^\s+on\s+(\d{1,2})\s+([A-Za-z]{3,9})/i.exec(tail);
    const monthFirst = dayFirst ? null : /^\s+on\s+([A-Za-z]{3,9})\s+(\d{1,2})/i.exec(tail);
    const namedMonth = monthIndexFromName((dayFirst ?? monthFirst)?.[dayFirst ? 2 : 1] ?? '');
    const named = namedMonth === undefined ? null : (dayFirst ?? monthFirst);
    const day = named ? Number(named[dayFirst ? 1 : 2]) : undefined;
    const resetAt = clockResetAt(hours, minutes, now, day !== undefined && Number.isFinite(day) ? day : undefined, namedMonth);
    if (resetAt !== null) {
      const rawTime = clock[0].slice(clock[0].search(/\d{1,2}:\d{2}/)).trim();
      // "1:13 PM." ends a sentence: the dot is punctuation, not part of "PM".
      const time = rawTime.endsWith('.') && !/\.[a-z]\./i.test(clock[3] ?? '') ? rawTime.slice(0, -1) : rawTime;
      return { resetAt, resetText: (time + (named ? named[0] : '')).trim() };
    }
  }

  return null;
}

/** Quota errors keep the parsed reset hint; other errors stay plain agent faults. */
function codexErrorEvent(text: string): Extract<FleetEvent, { kind: 'error' }> {
  if (!isQuotaErrorText(text)) return { kind: 'error', category: 'agent', text };
  const hint = parseQuotaResetHint(text);
  return {
    kind: 'error',
    category: 'quota',
    text,
    ...(hint?.resetAt !== undefined ? { resetAt: hint.resetAt } : {}),
    ...(hint?.resetText !== undefined ? { resetText: hint.resetText } : {}),
  };
}

/**
 * codex 0.166 JSONL:
 *   thread.started{thread_id}                  → session
 *   item.started|item.completed{agent_message} → message
 *   item.started{command_execution}            → command (no exit code yet)
 *   item.completed{command_execution}          → command + exit_code/aggregated_output
 *   turn.completed{usage}                      → usage (tokens only, no cost)
 *   error|turn.failed{message}                 → error (quota when the text says so)
 */
export function parseCodexLine(line: string, stream: 'stdout' | 'stderr'): FleetEvent[] {
  const record = parseJsonRecord(line);
  if (!record) {
    // Codex prints quota/auth failures as plain stderr text, not JSONL.
    return stream === 'stderr' && isQuotaErrorText(line) ? [codexErrorEvent(line)] : [rawEvent(line, stream)];
  }

  switch (asString(record.type)) {
    case 'error': {
      const error = asRecord(record.error);
      const text = asString(record.message)
        ?? (error ? asString(error.message) : undefined)
        ?? asString(record.error);
      return text === undefined ? [rawEvent(line, stream)] : [codexErrorEvent(text)];
    }
    case 'turn.failed': {
      const error = asRecord(record.error);
      const text = (error ? asString(error.message) : undefined)
        ?? asString(record.message)
        ?? asString(record.error);
      return text === undefined ? [rawEvent(line, stream)] : [codexErrorEvent(text)];
    }
    case 'thread.started': {
      const id = asString(record.thread_id);
      return id === undefined ? [rawEvent(line, stream)] : [{ kind: 'session', id }];
    }
    case 'item.started':
    case 'item.completed': {
      const item = asRecord(record.item);
      if (!item) return [rawEvent(line, stream)];
      switch (asString(item.type)) {
        case 'agent_message': {
          const text = asString(item.text);
          return text === undefined ? [rawEvent(line, stream)] : [{ kind: 'message', text }];
        }
        case 'command_execution': {
          const cmd = asString(item.command) ?? '';
          if (record.type === 'item.started') {
            return [{ kind: 'command', cmd }];
          }
          const event: Extract<FleetEvent, { kind: 'command' }> = { kind: 'command', cmd };
          const exitCode = asNumber(item.exit_code);
          const output = asString(item.aggregated_output);
          if (exitCode !== undefined) event.exitCode = exitCode;
          if (output !== undefined) event.output = output;
          return [event];
        }
        case 'file_change': {
          const path = asString(item.path);
          return path === undefined ? [rawEvent(line, stream)] : [{ kind: 'file_edit', path }];
        }
        default:
          return [rawEvent(line, stream)];
      }
    }
    case 'turn.completed': {
      const usage = asRecord(record.usage);
      return usage === null
        ? [rawEvent(line, stream)]
        : [usageFrom(usage, {
            input: 'input_tokens',
            cached: 'cached_input_tokens',
            output: 'output_tokens',
            reasoning: 'reasoning_output_tokens',
          })];
    }
    default:
      return [rawEvent(line, stream)];
  }
}

/** Adapter for the OpenAI `codex` CLI (`codex exec --json`). */
export const codexAdapter: AgentAdapter = {
  id: 'codex',
  headlessSupported: true,

  detect(cfg) {
    return detectCli(cfg.bin);
  },

  headless(i) {
    const cache = path.win32.join(path.win32.dirname(i.briefFile), 'npm-cache');
    return {
      cmd: i.bin,
      args: [
        'exec',
        '--json',
        '-s',
        'workspace-write',
        '-C',
        i.cwd,
        ...codexSandboxArgs(),
        '--add-dir', cache,
        '-c', `shell_environment_policy.set.NPM_CONFIG_CACHE=${JSON.stringify(cache)}`,
        ...i.extraArgs,
        ...(i.sessionId ? ['resume', i.sessionId] : []),
        '-',
      ],
      stdin: i.brief,
      env: { NPM_CONFIG_CACHE: cache },
    };
  },

  createParser(): LineParser {
    return parseCodexLine;
  },

  finalMessage: defaultFinalMessage,

  interactive(i): { cmd: string; args: string[] } {
    return { cmd: i.bin, args: i.sessionId ? ['resume', i.sessionId] : [] };
  },
};
