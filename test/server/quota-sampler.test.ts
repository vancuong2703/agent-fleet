import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';

vi.mock('../../server/agy-status.js', async () => ({ ...await vi.importActual<typeof import('../../server/agy-status.js')>('../../server/agy-status.js'), agyVersion: vi.fn(async () => '1.5.8'), agyStatusReports: vi.fn() }));

import { agyStatusReports } from '../../server/agy-status.js';
import { agyQuotaSnapshot, buildQuotaSamples, readCodexRollout } from '../../server/quota-sampler.js';
import type { QuotaSample } from '../../shared/model-data.js';

const fixture = (name: string) => readFileSync(new URL(`../../server/adapters/__fixtures__/codex/${name}`, import.meta.url), 'utf8');
const NOW = Date.parse('2026-11-09T12:00:00');
const SESSION = 'sess-20261109';

let savedDataDir: string | undefined;
let dir: string;

beforeEach(() => {
  savedDataDir = process.env.FLEET_DATA_DIR;
  dir = mkdtempSync(path.join(tmpdir(), 'fleet-quota-'));
  process.env.FLEET_DATA_DIR = dir;
  vi.mocked(agyStatusReports).mockReset();
});

afterEach(() => {
  if (savedDataDir === undefined) delete process.env.FLEET_DATA_DIR;
  else process.env.FLEET_DATA_DIR = savedDataDir;
  rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
});

describe('readCodexRollout', () => {
  test('reads first and last used_percent per window from the session file', () => {
    const dayDir = path.join(dir, 'sessions', '2026', '11', '09');
    mkdirSync(dayDir, { recursive: true });
    writeFileSync(path.join(dayDir, `rollout-2026-11-09T08-00-00-${SESSION}.jsonl`), fixture('rollout-sample.jsonl'));

    const windows = readCodexRollout(SESSION, path.join(dir, 'sessions'));

    expect(windows).toEqual([
      {
        window: '5h', beforeUsedPct: 37, afterUsedPct: 44,
        beforeAt: Date.parse('2026-11-09T08:00:00Z'), afterAt: Date.parse('2026-11-09T08:20:00Z'),
        resetAt: 1794234004 * 1000,
      },
      {
        window: 'week', beforeUsedPct: 76, afterUsedPct: 78.5,
        beforeAt: Date.parse('2026-11-09T08:00:00Z'), afterAt: Date.parse('2026-11-09T08:20:00Z'),
        resetAt: 1794391133 * 1000,
      },
    ]);
  });

  test('missing rollout → null', () => {
    expect(readCodexRollout('missing-session', path.join(dir, 'sessions'))).toBeNull();
  });
});

describe('buildQuotaSamples', () => {
  test('splits delta by overlapping tokens', () => {
    const samples = buildQuotaSamples({
      runId: 'r1', agent: 'codex', model: 'gpt-x', tokens: 100,
      startedAt: NOW - 60_000, endedAt: NOW, overlappingTokens: 300,
      windows: [{ group: 'Codex', window: '5h', beforeUsedPct: 10, afterUsedPct: 14, beforeAt: NOW - 60_000, afterAt: NOW, resetAt: null }],
      history: [],
    });

    expect(samples).toHaveLength(1);
    expect(samples[0]).toMatchObject({
      runId: 'r1', agent: 'codex', model: 'gpt-x', group: 'Codex', window: '5h',
      beforeUsedPct: 10, afterUsedPct: 14, deltaPct: 1, tokens: 100,
      beforeAt: NOW - 60_000, afterAt: NOW, resetAt: null, excluded: false, reason: null,
    });
  });

  test('marks reset/negative/outlier', () => {
    const history: QuotaSample[] = Array.from({ length: 3 }, (_, index) => ({
      id: `h${index}`, runId: `h${index}`, agent: 'codex', model: 'gpt-x', group: 'Codex', window: '5h',
      beforeUsedPct: 1, afterUsedPct: 1.01, deltaPct: 0.01, tokens: 100_000,
      beforeAt: NOW - 120_000, afterAt: NOW - 90_000, resetAt: null, excluded: false, reason: null,
    }));

    const samples = buildQuotaSamples({
      runId: 'r2', agent: 'codex', model: 'gpt-x', tokens: 100_000,
      startedAt: NOW - 60_000, endedAt: NOW, overlappingTokens: 0,
      windows: [
        { group: 'Codex', window: '5h', beforeUsedPct: 10, afterUsedPct: 12, beforeAt: NOW - 60_000, afterAt: NOW, resetAt: NOW - 30_000 },
        { group: 'Codex', window: '5h', beforeUsedPct: 50, afterUsedPct: 48, beforeAt: NOW - 60_000, afterAt: NOW, resetAt: null },
        { group: 'Codex', window: '5h', beforeUsedPct: 20, afterUsedPct: 30, beforeAt: NOW - 60_000, afterAt: NOW, resetAt: null },
      ],
      history,
    });

    expect(samples[0]).toMatchObject({ excluded: true, reason: 'reset' });
    expect(samples[1]).toMatchObject({ excluded: true, reason: 'negative' });
    expect(samples[2]).toMatchObject({ excluded: true, reason: 'outlier' });
  });
});

describe('agyQuotaSnapshot', () => {
  const agyStatus = {
    command: 'agy.exe → /help → /usage → /credits',
    kind: 'status' as const,
    ok: true,
    exitCode: 0,
    stdout: [
      'GEMINI MODELS',
      'Five Hour Limit Remaining',
      '80%',
      'Refreshes in 2h',
      'Weekly Limit Remaining',
      '42%',
      'Refreshes in 3d',
    ].join('\n'),
    stderr: '',
  };

  test('maps quota windows from usage-only reports', async () => {
    vi.mocked(agyStatusReports).mockResolvedValue([agyStatus]);

    const windows = await agyQuotaSnapshot(path.join(dir, 'agy-snapshot.exe'), NOW);

    expect(agyStatusReports).toHaveBeenCalledWith(expect.any(String), expect.any(String), '1.5.8', { usageOnly: true });
    expect(windows).toEqual([
      { group: 'GEMINI MODELS', window: '5h', remainingPct: 80, unit: 'percent', resetAt: 'Làm mới sau 2h' },
      { group: 'GEMINI MODELS', window: 'week', remainingPct: 42, unit: 'percent', resetAt: 'Làm mới sau 3d' },
    ]);
  });

  test('reuses a snapshot younger than 60 seconds', async () => {
    vi.mocked(agyStatusReports).mockResolvedValue([agyStatus]);
    const bin = path.join(dir, 'agy-cache.exe');

    await agyQuotaSnapshot(bin, NOW);
    await agyQuotaSnapshot(bin, NOW + 59_000);
    expect(agyStatusReports).toHaveBeenCalledTimes(1);

    await agyQuotaSnapshot(bin, NOW + 61_000);
    expect(agyStatusReports).toHaveBeenCalledTimes(2);
  });
});
