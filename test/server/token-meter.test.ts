import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { describe, expect, test } from 'vitest';

import type { FleetEvent } from '../../shared/types.js';
import { countTokens, createQoderMeter } from '../../server/token-meter.js';

type Usage = Extract<FleetEvent, { kind: 'usage' }>;

function fixtureLines(): string[] {
  const file = fileURLToPath(
    new URL('../../server/adapters/__fixtures__/qodercli/success.stdout.txt', import.meta.url),
  );
  return readFileSync(file, 'utf8')
    .split(/\r?\n/)
    .filter((line) => line.length > 0);
}

function meterEvents(brief: string, lines: string[]): Usage[] {
  const meter = createQoderMeter(brief);
  return lines.flatMap((line) => meter(line));
}

function sumField(events: Usage[], field: 'inputTokens' | 'outputTokens'): number {
  return events.reduce((total, event) => total + (event[field] ?? 0), 0);
}

const BRIEF = 'Tạo file hello.txt chứa "xin chào".';

describe('countTokens (o200k_base)', () => {
  test('empty text is zero, not null', () => {
    expect(countTokens('')).toBe(0);
  });

  test('plain text yields a positive token count', () => {
    const tokens = countTokens('hello world');
    expect(tokens).not.toBeNull();
    expect(tokens!).toBeGreaterThan(0);
  });

  test('text longer than two million characters is null instead of a guess', () => {
    expect(countTokens('x'.repeat(2_000_001))).toBeNull();
  });
});

describe('qoder stream-json meter', () => {
  test('emits measured events only, attributed per model, as deltas', () => {
    const events = meterEvents(BRIEF, fixtureLines());

    expect(events.length).toBeGreaterThan(0);
    for (const event of events) {
      expect(event.tokenSource).toBe('measured');
      expect(event.attributionOnly).toBe(true);
      expect(event.usageScope).toBe('delta');
      expect(event.usageId).toMatch(/:measured$/);
      expect(event.model).toBeTruthy();
    }
    expect(events.every((event) => event.tokenSource !== 'reported')).toBe(true);
  });

  test('attributes events to the model of the assistant message', () => {
    const events = meterEvents(BRIEF, fixtureLines());
    expect(events.some((event) => event.model === 'qfmodel')).toBe(true);
  });

  test('repeated snapshot of the same message id counts once', () => {
    const lines = fixtureLines();
    const once = meterEvents(BRIEF, lines);
    const twice = meterEvents(BRIEF, [...lines, ...lines]);

    expect(sumField(twice, 'outputTokens')).toBe(sumField(once, 'outputTokens'));
    expect(sumField(twice, 'inputTokens')).toBe(sumField(once, 'inputTokens'));
  });

  test('brief is counted once as input on the first assistant message', () => {
    const assistantOnly = fixtureLines().filter((line) => line.includes('"type":"assistant"'));
    const events = meterEvents(BRIEF, assistantOnly);
    const briefTokens = countTokens(BRIEF);

    expect(briefTokens).not.toBeNull();
    expect(events[0]!.inputTokens).toBe(briefTokens);
    expect(sumField(events, 'inputTokens')).toBe(briefTokens);
  });

  test('counts tool_result content from user messages once', () => {
    const userLines = fixtureLines().filter((line) => line.includes('"type":"tool_result"'));
    expect(userLines.length).toBeGreaterThan(0);

    const once = meterEvents(BRIEF, userLines);
    const twice = meterEvents(BRIEF, [...userLines, ...userLines]);

    expect(sumField(once, 'inputTokens')).toBeGreaterThan(0);
    expect(sumField(twice, 'inputTokens')).toBe(sumField(once, 'inputTokens'));
  });
});