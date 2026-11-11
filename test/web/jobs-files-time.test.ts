import { describe, expect, test } from 'vitest';
import { assignedAt, elapsed, fileCountLabel, fileCountTitle, runClock } from '../../web/src/ui/model.js';
import type { TaskFileCount } from '../../shared/file-counts.js';

/**
 * The Jobs list Time column shows when a job was handed over (`assignedAt`) and
 * how long it ran (`runClock`/`elapsed`); the Files column shows the changed
 * file count plus a small binary count (`fileCountLabel`/`fileCountTitle`).
 */
describe('assignedAt', () => {
  const now = new Date(2026, 10, 11, 20, 0).getTime();

  test('today shows only HH:MM', () => {
    expect(assignedAt(new Date(2026, 10, 11, 14, 3).getTime(), now)).toBe('14:03');
  });

  test('another day is prefixed with dd/MM', () => {
    expect(assignedAt(new Date(2026, 10, 9, 9, 7).getTime(), now)).toBe('09/11 09:07');
  });

  test('a missing timestamp is a dash', () => {
    expect(assignedAt(null, now)).toBe('—');
  });
});

describe('elapsed / runClock', () => {
  const now = new Date(2026, 10, 11, 12, 0, 0).getTime();

  test('a running job counts up from its start', () => {
    expect(elapsed(now - 12_000, now)).toBe('12s');
    expect(elapsed(now - (4 * 60_000 + 12_000), now)).toBe('4m 12s');
    expect(elapsed(now - (3_600_000 + 4 * 60_000), now)).toBe('1h 04m');
  });

  test('a finished job shows its recorded duration', () => {
    expect(runClock('done', now - 8000, 4100, now)).toBe('4.1 s');
    expect(runClock('merged', now - 8000, 4100, now)).toBe('4.1 s');
  });

  test('a running job uses the live clock and a queued one has no clock', () => {
    expect(runClock('running', now - 12_000, null, now)).toBe('12s');
    expect(runClock('queued', null, null, now)).toBeNull();
  });
});

describe('files cell', () => {
  const count = (files: number, binary: number): TaskFileCount => ({ files, binary, added: 5, removed: 2, at: new Date(2026, 10, 11, 14, 3, 5).getTime(), source: 'live' });

  test('shows the count, and binary only when there is one', () => {
    expect(fileCountLabel(null)).toBe('—');
    expect(fileCountLabel(count(12, 0))).toBe('12');
    expect(fileCountLabel(count(12, 3))).toBe('12 · 3 bin');
  });

  test('the tooltip adds the line counts, update time and source', () => {
    const t = (en: string) => en;
    expect(fileCountTitle(count(12, 3), t)).toBe('+5 −2 · updated 14:03:05 (live)');
    expect(fileCountTitle({ ...count(1, 0), source: 'snapshot' }, t)).toBe('+5 −2 · updated 14:03:05 (snapshot at merge)');
  });
});
