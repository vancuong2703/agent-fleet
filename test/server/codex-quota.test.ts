import { describe, expect, test } from 'vitest';

import type { FleetEvent } from '../../shared/types.js';
import { getAdapter } from '../../server/adapters/index.js';
import { isQuotaErrorText, parseQuotaResetHint } from '../../server/adapters/codex.js';

const HOUR = 3_600_000;
const DAY = 24 * HOUR;

function ofKind<K extends FleetEvent['kind']>(events: FleetEvent[], kind: K): Extract<FleetEvent, { kind: K }>[] {
  return events.filter((event): event is Extract<FleetEvent, { kind: K }> => event.kind === kind);
}

const SMART = '\u2019';

describe('isQuotaErrorText', () => {
  test.each([
    `You${SMART}ve hit your usage limit. Please try again at 1:13 PM.`,
    "You've hit your usage limit.",
    'rate limit reached for gpt-6',
    'rate_limit_exceeded',
    'error: insufficient_quota',
    'You exceeded your current quota, please check your plan.',
    'insufficient balance',
    'HTTP 429: rate limit reached',
    'HTTP 402 Payment Required: insufficient balance',
  ])('treats %j as an exhausted quota', (text) => {
    expect(isQuotaErrorText(text)).toBe(true);
  });

  test.each([
    '',
    'boom',
    'Internal server error',
    '503: key-pool[th]: all keys exhausted or cooling',
    'Connection reset by peer',
    'invalid api key',
  ])('does not treat %j as a quota error', (text) => {
    expect(isQuotaErrorText(text)).toBe(false);
  });
});

describe('parseQuotaResetHint', () => {
  test('parses a 12-hour clock time on the same local day', () => {
    const now = new Date(2026, 10, 14, 9, 0, 0);
    expect(parseQuotaResetHint(`You${SMART}ve hit your usage limit. Please try again at 1:13 PM.`, now)).toEqual({
      resetText: '1:13 PM',
      resetAt: new Date(2026, 10, 14, 13, 13, 0).getTime(),
    });
  });

  test('rolls a clock time already in the past forward to the next day', () => {
    const now = new Date(2026, 10, 14, 15, 0, 0);
    expect(parseQuotaResetHint('Your quota is exhausted; try again at 1:13 PM.', now)).toEqual({
      resetText: '1:13 PM',
      resetAt: new Date(2026, 10, 15, 13, 13, 0).getTime(),
    });
  });

  test('parses an ISO timestamp as written', () => {
    const iso = '2026-11-14T15:00:00Z';
    expect(parseQuotaResetHint(`quota reached; resets at ${iso}`, new Date(2026, 10, 14, 9))).toEqual({
      resetText: iso,
      resetAt: Date.parse(iso),
    });
  });

  test('parses a relative duration from now', () => {
    const now = new Date(2026, 10, 14, 9, 0, 0);
    expect(parseQuotaResetHint('rate limit reached, try again in 15 minutes', now)).toEqual({
      resetText: '15 minutes',
      resetAt: now.getTime() + 15 * 60_000,
    });
    expect(parseQuotaResetHint('usage limit hit, resets in 2 hours', now)?.resetAt).toBe(now.getTime() + 2 * HOUR);
  });

  test('parses a clock time with a day and month', () => {
    const now = new Date(2026, 10, 1, 9, 0, 0);
    expect(parseQuotaResetHint('usage limit reached; resets 3:17 PM on 4 Nov', now)).toMatchObject({
      resetText: '3:17 PM on 4 Nov',
      resetAt: new Date(2026, 10, 4, 15, 17, 0).getTime(),
    });
  });

  test('returns null when the message carries no reset hint', () => {
    expect(parseQuotaResetHint('Your quota is exhausted.')).toBeNull();
    expect(parseQuotaResetHint('   ')).toBeNull();
  });
});

describe('codex quota error events', () => {
  test('type=error with a usage limit message becomes a quota error with a reset hint', () => {
    const parse = getAdapter('codex').createParser();
    const text = `You${SMART}ve hit your usage limit. Please try again at 1:13 PM.`;
    const events = parse(JSON.stringify({ type: 'error', message: text }), 'stdout');
    const [error] = ofKind(events, 'error');
    expect(error).toMatchObject({ kind: 'error', category: 'quota', text });
    expect(error?.resetText).toBe('1:13 PM');
    // Same local day, or the next one once 1:13 PM has passed.
    const sameDay = new Date();
    sameDay.setHours(13, 13, 0, 0);
    expect([sameDay.getTime(), sameDay.getTime() + DAY].includes(error?.resetAt ?? NaN)).toBe(true);
  });

  test('type=error reads a nested error.message', () => {
    const parse = getAdapter('codex').createParser();
    expect(parse(JSON.stringify({ type: 'error', error: { message: 'insufficient balance' } }), 'stdout')).toEqual([
      { kind: 'error', category: 'quota', text: 'insufficient balance' },
    ]);
  });

  test('type=turn.failed reads error.message and classifies non-quota failures as agent errors', () => {
    const parse = getAdapter('codex').createParser();
    expect(parse(JSON.stringify({ type: 'turn.failed', error: { message: 'rate_limit_exceeded' } }), 'stdout')).toEqual([
      { kind: 'error', category: 'quota', text: 'rate_limit_exceeded' },
    ]);
    expect(parse(JSON.stringify({ type: 'turn.failed', error: { message: 'model crashed' } }), 'stdout')).toEqual([
      { kind: 'error', category: 'agent', text: 'model crashed' },
    ]);
    expect(parse(JSON.stringify({ type: 'turn.failed', message: 'tool exploded' }), 'stdout')).toEqual([
      { kind: 'error', category: 'agent', text: 'tool exploded' },
    ]);
  });

  test('a JSON error record without any message stays raw', () => {
    const parse = getAdapter('codex').createParser();
    const line = '{"type":"turn.failed","error":{}}';
    expect(parse(line, 'stdout')).toEqual([{ kind: 'raw', stream: 'stdout', text: line }]);
  });

  test('a quota message on stderr is an error, other stderr text stays raw', () => {
    const parse = getAdapter('codex').createParser();
    expect(parse('HTTP 402: insufficient balance', 'stderr')).toEqual([
      { kind: 'error', category: 'quota', text: 'HTTP 402: insufficient balance' },
    ]);
    expect(parse('reading prompt from stdin...', 'stderr')).toEqual([
      { kind: 'raw', stream: 'stderr', text: 'reading prompt from stdin...' },
    ]);
  });
});