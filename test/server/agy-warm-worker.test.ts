import type { spawn } from '@lydell/node-pty';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { afterEach, beforeEach, describe, expect, test } from 'vitest';
import {
  AGY_AUTH_REQUIRED,
  AgyWarmWorker,
  agyModelsCached,
  agyVersionCached,
  checkAgyWarm,
  closeAgyWarmWorkers,
  normalizeAgyModelsOutput,
  parseAgyJsonEnvelope,
  runAgyConptyPrint,
  sanitizeAgyOutput,
} from '../../server/agy-warm-worker.js';
import { buildDashboardCheck, redactSensitive } from '../../server/dashboard.js';
import { parseAgyStatus } from '../../server/dashboard/parsers/agy.js';
import type { DashboardCheck } from '../../shared/dashboard.js';
import { planLabel } from '../../web/src/ui/model.js';

interface FakePtyControl {
  writes: string[];
  killed: boolean;
  disposedData: number;
  disposedExit: number;
  emitData: (chunk: string) => void;
  emitExit: (exitCode: number) => void;
}

function createFakePtySpawn(
  onSpawn: (bin: string, args: string[], ctrl: FakePtyControl) => void,
): { ptySpawn: typeof spawn; controls: FakePtyControl[] } {
  const controls: FakePtyControl[] = [];
  const ptySpawn = ((bin: string, args: string[]) => {
    const dataListeners = new Set<(chunk: string) => void>();
    const exitListeners = new Set<(ev: { exitCode: number }) => void>();
    const ctrl: FakePtyControl = {
      writes: [],
      killed: false,
      disposedData: 0,
      disposedExit: 0,
      emitData: chunk => {
        for (const cb of [...dataListeners]) cb(chunk);
      },
      emitExit: exitCode => {
        for (const cb of [...exitListeners]) cb({ exitCode });
      },
    };
    controls.push(ctrl);

    const pty = {
      onData: (cb: (chunk: string) => void) => {
        dataListeners.add(cb);
        return {
          dispose: () => {
            if (dataListeners.delete(cb)) ctrl.disposedData += 1;
          },
        };
      },
      onExit: (cb: (ev: { exitCode: number }) => void) => {
        exitListeners.add(cb);
        return {
          dispose: () => {
            if (exitListeners.delete(cb)) ctrl.disposedExit += 1;
          },
        };
      },
      write: (data: string) => {
        ctrl.writes.push(data);
        onWrite(data);
      },
      kill: () => {
        ctrl.killed = true;
      },
    };

    let writeHandler: ((data: string) => void) | null = null;
    const onWrite = (data: string) => {
      writeHandler?.(data);
    };

    (ctrl as FakePtyControl & { setWriteHandler?: (fn: (data: string) => void) => void }).setWriteHandler = fn => {
      writeHandler = fn;
    };

    queueMicrotask(() => onSpawn(bin, args, ctrl));
    return pty as unknown as ReturnType<typeof spawn>;
  }) as unknown as typeof spawn;

  return { ptySpawn, controls };
}

let dir: string;

beforeEach(() => {
  dir = mkdtempSync(path.join(tmpdir(), 'fleet-agy-warm-'));
});

afterEach(() => {
  closeAgyWarmWorkers();
  rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
});

describe('parseAgyJsonEnvelope & high-precision parseAgyStatus', () => {
  test('preserves floating-point remaining_fraction and credits while ignoring response TSV', () => {
    const usageJson = JSON.stringify({
      status: 'SUCCESS',
      command: {
        name: 'usage',
        response: 'GEMINI MODELS\tWeekly Limit Remaining\t81%\t2026-11-25T00:00:00Z',
        data: {
          groups: [
            {
              name: 'Gemini Models',
              buckets: [
                { window: 'weekly', remaining_fraction: 0.80944502, reset_at: '2026-11-25T00:00:00Z' },
                { window: '5h', remaining_fraction: 0.991234, reset_at: '2026-11-22T06:00:00Z' },
              ],
            },
            {
              name: 'Claude and GPT Models',
              buckets: [{ window: 'week', remaining_fraction: 0.5, reset_at: null }],
            },
          ],
        },
      },
    });
    const creditsJson = JSON.stringify({
      status: 'SUCCESS',
      command: {
        name: 'credits',
        data: {
          remaining_credits: 450,
          upgrade_uri: 'https://example.invalid/upgrade',
        },
      },
    });

    const parsedUsage = parseAgyJsonEnvelope(`\x1b[32m${usageJson}\x1b[0m`);
    expect(parsedUsage).toEqual({
      kind: 'usage',
      buckets: [
        { group: 'GEMINI MODELS', window: 'week', remainingPct: 80.944502, resetAt: '2026-11-25T00:00:00Z' },
        { group: 'GEMINI MODELS', window: '5h', remainingPct: 99.1234, resetAt: '2026-11-22T06:00:00Z' },
        { group: 'CLAUDE AND GPT MODELS', window: 'week', remainingPct: 50, resetAt: null },
      ],
    });

    expect(parseAgyJsonEnvelope(creditsJson)).toEqual({
      kind: 'credits',
      remainingCredits: 450,
      upgradeUri: 'https://example.invalid/upgrade',
    });

    const status = parseAgyStatus(
      [
        { command: 'agy.exe -p /usage --output-format json', kind: 'status', ok: true, exitCode: 0, stdout: usageJson, stderr: '' },
        { command: 'agy.exe -p /credits --output-format json', kind: 'status', ok: true, exitCode: 0, stdout: creditsJson, stderr: '' },
      ],
      redactSensitive,
    );

    expect(status.quotaWindows).toEqual([
      { group: 'GEMINI MODELS', window: 'week', remainingPct: 80.944502, unit: 'percent', resetAt: '2026-11-25T00:00:00Z' },
      { group: 'GEMINI MODELS', window: '5h', remainingPct: 99.1234, unit: 'percent', resetAt: '2026-11-22T06:00:00Z' },
      { group: 'CLAUDE AND GPT MODELS', window: 'week', remainingPct: 50, unit: 'percent', resetAt: null },
    ]);
    expect(status.credits.remaining).toBe(450);
    expect(status.details).toContainEqual({ label: 'Nâng cấp gói', value: 'https://example.invalid/upgrade' });
  });
});

describe('normalizeAgyModelsOutput', () => {
  test('strips spinner/header noise and converts space-padded ConPTY rows into TSV', () => {
    const raw = [
      '\x1b[2K\r⠋ Fetching available models...\r⠙ Fetching available models...',
      'ID                       Name',
      'gemini-4-neon-high             Gemini 4 Neon (High)',
      'claude-sonnet-4.5\tClaude Sonnet 4.5',
      '',
      'gemini-4-argon-medium          Gemini 4 Argon (Medium)',
    ].join('\r\n');

    expect(normalizeAgyModelsOutput(raw)).toBe([
      'gemini-4-neon-high\tGemini 4 Neon (High)',
      'claude-sonnet-4.5\tClaude Sonnet 4.5',
      'gemini-4-argon-medium\tGemini 4 Argon (Medium)',
    ].join('\n'));
  });
});

describe('sanitizeAgyOutput & runAgyConptyPrint', () => {
  test('redacts emails, OAuth secrets, API keys, bearer tokens, and JWTs', () => {
    const dirty = 'User user@example.invalid https://oauth.example/auth?state=secret123&code=abc Bearer mytoken sk-secret123456 eyJhbGciOiJub25lIn0.eyJzdWIiOiIxIn0.sig';
    const clean = sanitizeAgyOutput(dirty);
    expect(clean).not.toContain('user@example.invalid');
    expect(clean).not.toContain('secret123');
    expect(clean).not.toContain('code=abc');
    expect(clean).not.toContain('mytoken');
    expect(clean).not.toContain('sk-secret');
    expect(clean).not.toContain('eyJ');
  });

  test('kills ConPTY immediately on AUTH_REQUIRED', async () => {
    const { ptySpawn, controls } = createFakePtySpawn((_bin, _args, ctrl) => {
      ctrl.emitData('Authentication required. Open https://auth.example/oauth?token=secret');
    });

    const res = await runAgyConptyPrint('agy.exe', ['-p', '/usage'], { cwd: dir, ptySpawn });
    expect(res.ok).toBe(false);
    expect(res.stderr).toBe(AGY_AUTH_REQUIRED);
    expect(controls[0]?.killed).toBe(true);
    expect(controls[0]?.disposedData).toBe(1);
    expect(controls[0]?.disposedExit).toBe(1);
  });
});

describe('agyVersionCached & agyModelsCached binary-stat cache', () => {
  test('reuses disk cache across calls when binary stat is unchanged', async () => {
    const bin = path.join(dir, 'agy.exe');
    writeFileSync(bin, 'fake-agy-binary-v1', 'utf8');

    let spawnCount = 0;
    const { ptySpawn } = createFakePtySpawn((_bin, args, ctrl) => {
      spawnCount += 1;
      if (args.includes('--version')) {
        ctrl.emitData('agy 1.5.14\r\n');
      } else {
        ctrl.emitData('⠋ Fetching available models...\r\ngemini-4-neon-high   Gemini 4 Neon (High)\r\n');
      }
      ctrl.emitExit(0);
    });

    expect(await agyVersionCached(bin, dir, { ptySpawn })).toBe('1.5.14');
    expect(await agyVersionCached(bin, dir, { ptySpawn })).toBe('1.5.14');
    expect(spawnCount).toBe(1);

    const m1 = await agyModelsCached(bin, dir, { ptySpawn, now: 1000 });
    const m2 = await agyModelsCached(bin, dir, { ptySpawn, maxAgeMs: 60_000, now: 5000 });
    expect(m1.ok).toBe(true);
    expect(m1.stdout).toBe('gemini-4-neon-high\tGemini 4 Neon (High)');
    expect(m2.stdout).toBe('gemini-4-neon-high\tGemini 4 Neon (High)');
    expect(spawnCount).toBe(2);

    const saved = JSON.parse(readFileSync(path.join(dir, 'agy-meta-node-cache.json'), 'utf8')) as Record<string, { version: string; modelsStdout: string }>;
    expect(saved[path.resolve(bin)]?.version).toBe('1.5.14');
    expect(saved[path.resolve(bin)]?.modelsStdout).toBe('gemini-4-neon-high\tGemini 4 Neon (High)');
  });
});

describe('AgyWarmWorker lifecycle', () => {
  test('accepts trust prompt, captures delayed plan & model without leaking email, walks /usage + /credits, ignores stale scrollback on warm reuse, and cleans up', async () => {
    const bin = path.join(dir, 'agy.exe');
    let usageCall = 0;
    let creditsCall = 0;
    const { ptySpawn, controls } = createFakePtySpawn((_bin, _args, ctrl) => {
      let buffer = '';
      const setHandler = (ctrl as FakePtyControl & { setWriteHandler?: (fn: (d: string) => void) => void }).setWriteHandler;
      setHandler?.(data => {
        buffer += data;
        if (buffer.includes('\r') && !buffer.includes('/usage') && !buffer.includes('/credits')) {
          buffer = '';
          ctrl.emitData('\x1b[2J\x1b[HWelcome! ? for shortcuts\r\nauto · Gemini 4 Neon · high\r\n');
          setTimeout(() => {
            ctrl.emitData('\x1b[4;1Huser.private@example.invalid (Google AI Ultra)\r\n');
          }, 25);
          return;
        }
        if (buffer.includes('/usage\r')) {
          usageCall += 1;
          buffer = '';
          const fiveHour = usageCall === 1 ? '88.5%' : '81.25%';
          const weekly = usageCall === 1 ? '74.25%' : '68.5%';
          const clearOrScroll = usageCall === 1 ? '\x1b[2J\x1b[H' : '\r\n'.repeat(105);
          ctrl.emitData(
            `${clearOrScroll}GEMINI MODELS\r\nFive Hour Limit Remaining\r\n${fiveHour}\r\nRefreshes in 2h\r\nWeekly Limit Remaining\r\n${weekly}\r\nRefreshes in 3d\r\n`,
          );
          return;
        }
        if (buffer.includes('/credits\r')) {
          creditsCall += 1;
          buffer = '';
          const amount = creditsCall === 1 ? '320' : '295';
          const clearOrScroll = creditsCall === 1 ? '\x1b[2J\x1b[H' : '\r\n'.repeat(105);
          ctrl.emitData(`${clearOrScroll}Remaining AI Credits: ${amount}\r\n`);
          return;
        }
        if (data.includes('\x1b')) {
          ctrl.emitData(`${'\r\n'.repeat(105)}Welcome! ? for shortcuts\r\nauto · Gemini 4 Neon · high\r\n`);
        }
      });

      ctrl.emitData('Do you trust this folder?\r\n[Enter] Yes\r\n');
    });

    const results = await checkAgyWarm(bin, dir, {
      ptySpawn,
      initialPlanWaitMs: 400,
      commandSettleMs: 10,
    });

    expect(results).toHaveLength(1);
    expect(results[0]!.ok).toBe(true);
    expect(results[0]!.stdout).toContain('Account: Đã đăng nhập (AGY CLI)');
    expect(results[0]!.stdout).toContain('Plan: Google AI Ultra');
    expect(results[0]!.stdout).toContain('Gemini 4 Neon · high');
    expect(results[0]!.stdout).toContain('Remaining AI Credits: 320');
    expect(results[0]!.stdout).not.toContain('user.private@example.invalid');

    const parsed = parseAgyStatus(results, redactSensitive);
    expect(parsed.account).toMatchObject({ state: 'authenticated', label: 'Đã đăng nhập (AGY CLI)' });
    expect(parsed.plan).toMatchObject({ name: 'Google AI Ultra', tier: 'pro' });
    expect(parsed.currentModel).toEqual({ id: 'Gemini 4 Neon', label: 'Gemini 4 Neon', effort: 'high' });
    expect(parsed.credits.remaining).toBe(320);

    const warmResults = await checkAgyWarm(bin, dir, {
      ptySpawn,
      initialPlanWaitMs: 400,
      commandSettleMs: 10,
    });
    expect(warmResults).toHaveLength(1);
    expect(warmResults[0]!.ok).toBe(true);
    const parsedWarm = parseAgyStatus(warmResults, redactSensitive);
    expect(parsedWarm.quotaWindows).toEqual([
      { group: 'GEMINI MODELS', window: '5h', remainingPct: 81.25, unit: 'percent', resetAt: 'Làm mới sau 2h' },
      { group: 'GEMINI MODELS', window: 'week', remainingPct: 68.5, unit: 'percent', resetAt: 'Làm mới sau 3d' },
    ]);
    expect(parsedWarm.credits.remaining).toBe(295);
    expect(controls).toHaveLength(1);

    closeAgyWarmWorkers();
    expect(controls[0]!.killed).toBe(true);
    expect(controls[0]!.disposedData).toBe(1);
    expect(controls[0]!.disposedExit).toBe(1);
  });

  test('kills worker fast on AUTH_REQUIRED and does not leak OAuth details', async () => {
    const bin = path.join(dir, 'agy-auth.exe');
    const { ptySpawn, controls } = createFakePtySpawn((_bin, _args, ctrl) => {
      ctrl.emitData('Waiting for authentication...\r\nhttps://accounts.google.com/o/oauth2?state=secret-state\r\n');
    });

    const worker = new AgyWarmWorker({ bin, directory: dir, ptySpawn });
    const results = await worker.check();
    expect(results[0]!.ok).toBe(false);
    expect(results[0]!.stderr).toBe(AGY_AUTH_REQUIRED);
    expect(JSON.stringify(results)).not.toContain('secret-state');
    expect(controls[0]!.killed).toBe(true);
    worker.close();
  });
});

describe('planLabel', () => {
  test('returns ULTRA for Google AI Ultra and PRO for Google AI Pro', () => {
    const makeCheck = (name: string, tier: 'pro' | 'trial'): DashboardCheck => ({
      ...buildDashboardCheck('agy', true, [], 1),
      plan: { name, tier, source: 'cli' },
    });

    expect(planLabel(makeCheck('Google AI Ultra', 'pro'))).toBe('ULTRA');
    expect(planLabel(makeCheck('Google AI Pro', 'pro'))).toBe('PRO');
    expect(planLabel(makeCheck('Pro Trial', 'trial'))).toBe('PRO TRIAL');
  });
});
