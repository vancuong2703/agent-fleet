import { readFileSync } from 'node:fs';
import path from 'node:path';
import { describe, expect, test, vi } from 'vitest';
import { buildDashboardCheck, redactSensitive, type CommandProbeResult } from '../../server/dashboard.js';
import { enrichCodex, parseCodexStatus } from '../../server/dashboard/parsers/codex.js';
import { enrichAgy, parseAgyStatus } from '../../server/dashboard/parsers/agy.js';
import type { DashboardEnrichmentContext } from '../../server/dashboard/parsers/common.js';

const fixture = (agent: string, name: string) => readFileSync(new URL(`../../server/adapters/__fixtures__/${agent}/${name}`, import.meta.url), 'utf8');
const probe = (agent: string, stdout: string): CommandProbeResult => ({ command: `${agent}.exe → /usage`, kind: 'status', stdout, stderr: '', ok: true, exitCode: 0 });
function context(agent: 'codex' | 'agy', results: CommandProbeResult[] = []): DashboardEnrichmentContext {
  const settings = { bin: 'C:\\CLI\\agent.exe', maxParallel: 1, extraArgs: [] };
  return { agent, bin: settings.bin, directory: 'C:\\Fleet data',
    config: { port: 4500, maxParallelTotal: 1, timeouts: { totalMin: 1, idleMin: 1 }, agents: { codex: settings, qodercli: settings, agy: settings, opencode: settings, dsh: settings } },
    results, check: buildDashboardCheck(agent, true, results, 1), redact: redactSensitive,
    runCommand: vi.fn(async (): Promise<CommandProbeResult> => ({ command: 'agy models', kind: 'status', stdout: fixture('agy', 'models.txt'), stderr: '', ok: true, exitCode: 0 })),
  };
}
const jwt = (payload: object) => `${Buffer.from('{"alg":"none"}').toString('base64url')}.${Buffer.from(JSON.stringify(payload)).toString('base64url')}.signature`;
const local = (auth: string | null, config = '') => ({ codexHome: 'C:\\Synthetic user\\.codex', readText: vi.fn(async (file: string) => {
  if (path.basename(file) === 'auth.json' && auth !== null) return auth;
  if (path.basename(file) === 'config.toml') return config;
  throw Object.assign(new Error('missing'), { code: 'ENOENT' });
}) });

describe('Codex dashboard data', () => {
  test('maps real captured windows once, retaining zero and explicit reset labels', () => {
    const parsed = parseCodexStatus([probe('codex', fixture('codex', 'dashboard-status.txt'))], redactSensitive);
    expect(parsed.quotaWindows).toEqual([
      { group: 'Codex', window: '5h', remainingPct: 38, unit: 'percent', resetAt: '8:30 PM' },
      { group: 'Codex', window: 'week', remainingPct: 36, unit: 'percent', resetAt: '3:17 PM on 4 Nov' },
    ]);
    expect(parseCodexStatus([probe('codex', '5h limit: 0% left\nWeekly limit: 125% left')], redactSensitive).quotaWindows)
      .toEqual([{ group: 'Codex', window: '5h', remainingPct: 0, unit: 'percent', resetAt: null }]);
  });
  test('decodes only the plan claim; model and effort come from root TOML strings', async () => {
    const token = jwt({ email: 'private@example.invalid', 'https://api.openai.com/auth': { chatgpt_plan_type: 'plus', unrelated: 'secret' } });
    const options = local(JSON.stringify({ tokens: { id_token: token, access_token: 'sk-private-credential' } }),
      '# settings\nmodel = "gpt-test#variant" # comment\nmodel_reasoning_effort = \'high\' # comment\n[profiles.other]\nmodel = "wrong-model"');
    const ctx = context('codex', [probe('codex', 'Account: user@example.invalid (Plus)')]);
    const data = await enrichCodex(ctx, options);
    expect(data.plan).toMatchObject({ name: 'ChatGPT Plus', tier: 'plus' });
    expect(data.currentModel).toEqual({ id: 'gpt-test#variant', label: 'gpt-test#variant', effort: 'high' });
    const output = JSON.stringify({ ...ctx.check, ...data });
    for (const secret of [token, 'eyJ', 'sk-', 'private@example.invalid', 'unrelated']) expect(output).not.toContain(secret);
    expect(ctx.check.probes.every(p => !p.output?.includes('eyJ'))).toBe(true);
    expect(ctx.runCommand).not.toHaveBeenCalled();
  });
  test.each(['free', 'trial', 'pro', 'team'])('maps an explicit %s plan without inferring renewal from token expiry', async tier => {
    const data = await enrichCodex(context('codex'), local(JSON.stringify({ tokens: { id_token: jwt({ chatgpt_plan_type: tier, exp: 123 }) } })));
    expect(data.plan?.tier).toBe(tier);
    expect(data.plan?.renewsAt).toBeUndefined();
  });
  test.each(['{invalid', '{}', '{"tokens":{"id_token":"invalid"}}'])('missing or invalid auth stays unknown: %s', async auth => {
    const data = await enrichCodex(context('codex'), local(auth));
    expect(data.plan?.tier).toBe('unknown');
    expect(data.currentModel).toBeUndefined();
  });
  test('missing local files and secret-like or malformed strings never leak raw config', async () => {
    const missing = local(null);
    expect((await enrichCodex(context('codex'), missing)).plan?.tier).toBe('unknown');
    const data = await enrichCodex(context('codex'), local('{}', 'model="sk-secret-value"\nmodel_reasoning_effort="high"'));
    expect(data.currentModel).toBeUndefined();
    expect(JSON.stringify(data)).not.toContain('sk-');
  });
  test('supports quoted root keys, escaped strings and literal values while ignoring table values', async () => {
    const data = await enrichCodex(context('codex'), local('{}', '"model" = "gpt-\\u0074est"\n\'model_reasoning_effort\' = \'xhigh\'\n[profile]\nmodel_reasoning_effort = "low"'));
    expect(data.currentModel).toEqual({ id: 'gpt-test', label: 'gpt-test', effort: 'xhigh' });
  });
  test('keeps verified RPC plan over unverified auth.json claim and surfaces RPC limit details', async () => {
    const rpcProbe: CommandProbeResult = {
      command: 'codex app-server account/rateLimits/read',
      kind: 'status',
      ok: true,
      exitCode: 0,
      stderr: '',
      stdout: JSON.stringify({
        windows: [{ group: 'Codex', window: '5h', remainingPct: 0, unit: 'percent', resetAt: null }],
        credits: 0,
        planType: 'pro',
        ordinaryUsageAllowed: false,
        rateLimitReachedType: 'rate_limit_reached',
        creditsUnlimited: true,
        resetCreditsAvailable: 3,
      }),
    };
    const ctx = context('codex', [rpcProbe]);
    expect(ctx.check.plan).toEqual({ name: 'ChatGPT Pro', tier: 'pro', source: 'codex app-server' });
    expect(ctx.check.details).toEqual(expect.arrayContaining([
      { label: 'Trạng thái hạn mức', value: 'Đã chạm giới hạn — chờ reset' },
      { label: 'Lượt reset miễn phí', value: '3' },
      { label: 'Credit', value: 'Không giới hạn' },
    ]));
    const enriched = await enrichCodex(ctx, local(JSON.stringify({ tokens: { id_token: jwt({ chatgpt_plan_type: 'free' }) } })));
    expect(enriched.plan).toEqual({ name: 'ChatGPT Pro', tier: 'pro', source: 'codex app-server' });

    const goCtx = context('codex', [{
      ...rpcProbe,
      stdout: JSON.stringify({ windows: [], credits: null, planType: 'go' }),
    }]);
    const goEnriched = await enrichCodex(goCtx, local(JSON.stringify({ tokens: { id_token: jwt({ chatgpt_plan_type: 'plus' }) } })));
    expect(goEnriched.plan).toEqual({ name: 'ChatGPT Go', tier: 'unknown', source: 'codex app-server' });
  });
});

describe('AGY dashboard data', () => {
  test('reads the real 1.5.8 tab-separated print reports, retaining all buckets and zero credits', () => {
    const parsed = parseAgyStatus([probe('agy', fixture('agy', 'print-usage-1.5.8.txt')), probe('agy', fixture('agy', 'print-credits-1.5.8.txt'))], redactSensitive);
    expect(parsed.quotaWindows).toEqual([
      { group: 'GEMINI MODELS', window: 'week', remainingPct: 62, unit: 'percent', resetAt: '2026-11-18T15:13:20Z' },
      { group: 'GEMINI MODELS', window: '5h', remainingPct: 85, unit: 'percent', resetAt: '2026-11-13T15:14:44Z' },
      { group: 'CLAUDE AND GPT MODELS', window: 'week', remainingPct: 99, unit: 'percent', resetAt: '2026-11-19T13:46:09Z' },
      { group: 'CLAUDE AND GPT MODELS', window: '5h', remainingPct: 100, unit: 'percent', resetAt: '2026-11-13T17:35:46Z' },
      { group: 'GEMINI 4 ARGON', window: 'week', remainingPct: 7, unit: 'percent', resetAt: '2026-11-18T14:59:38Z' },
    ]);
    expect(parsed.credits.remaining).toBe(0);
  });
  test('failed AGY reports do not become ready just because --version succeeded', () => {
    const version: CommandProbeResult = { command: 'agy --version', kind: 'version', stdout: '1.5.8', stderr: '', ok: true, exitCode: 0 };
    const failure: CommandProbeResult = { command: 'agy -p /usage', kind: 'status', stdout: '', stderr: 'AGY report unavailable: timed out.', ok: false, exitCode: null };
    expect(buildDashboardCheck('agy', true, [version, failure], 1).status).toBe('error');
  });
  test('maps all five captured buckets independently and extracts only an explicit plan header', () => {
    const parsed = parseAgyStatus([probe('agy', fixture('agy', 'dashboard-status.txt'))], redactSensitive);
    expect(parsed.quotaWindows).toHaveLength(5);
    expect(parsed.quotaWindows).toContainEqual({ group: 'GEMINI 4 ARGON', window: 'week', remainingPct: 6.16, unit: 'percent', resetAt: 'Làm mới sau 67h 50m' });
    expect(parsed.plan).toMatchObject({ name: 'Google AI Pro', tier: 'pro' });
    expect(parsed.quota.remaining).toBe(6.16);
    expect(parsed.credits.remaining).toBeNull();
  });
  test('does not fabricate a plan from explanatory Pro/Ultra prose or missing buckets', () => {
    const parsed = parseAgyStatus([probe('agy', 'GEMINI 4 ARGON\nFor paid Pro plans, Argon quota is separate.\nWeekly Limit Remaining\nUnavailable')], redactSensitive);
    expect(parsed.plan?.tier).toBe('unknown');
    expect(parsed.quotaWindows).toEqual([]);
  });
  test('handles AGY 1.5.14 print mode: authenticated state, lowest quota fallback, TSV plan header and upgrade link', () => {
    const usageOut = [
      'GEMINI MODELS\tFive Hour Limit Remaining\t85%\t2026-11-13T15:14:44Z',
      'GEMINI MODELS\tWeekly Limit Remaining\t62%\t2026-11-18T15:13:20Z',
      'GEMINI 4 ARGON\tWeekly Limit Remaining\t7%\t2026-11-18T14:59:38Z',
    ].join('\n');
    const creditsOut = [
      'Tier\tGoogle AI Pro',
      'Remaining AI Credits\t0',
      'Upgrade\thttps://example.invalid/upgrade',
    ].join('\n');
    const parsed = parseAgyStatus([probe('agy', usageOut), probe('agy', creditsOut)], redactSensitive);
    expect(parsed.account).toMatchObject({ state: 'authenticated', label: 'Đã đăng nhập (AGY CLI)' });
    expect(parsed.quota).toMatchObject({ remaining: 7, unit: 'percent', resetAt: '2026-11-18T14:59:38Z' });
    expect(parsed.plan).toMatchObject({ name: 'Google AI Pro', tier: 'pro' });
    expect(parsed.details).toContainEqual({ label: 'Nâng cấp gói', value: 'https://example.invalid/upgrade' });

    const upgradeOnly = parseAgyStatus([probe('agy', 'Remaining AI Credits\t0\nUpgrade\thttps://example.invalid/upgrade')], redactSensitive);
    expect(upgradeOnly.plan?.tier).toBe('unknown');
    expect(upgradeOnly.details).toContainEqual({ label: 'Nâng cấp gói', value: 'https://example.invalid/upgrade' });
  });
  test('uses a fixed models argv; retains all model ids with unknown prices', async () => {
    const ctx = context('agy');
    const data = await enrichAgy(ctx);
    expect(ctx.runCommand).toHaveBeenCalledWith(['models']);
    expect(data.models).toHaveLength(13);
    expect(data.models?.[0]).toMatchObject({ id: 'gemini-4-argon-medium', label: 'Gemini 4 Argon (Medium)', multiplier: null, source: 'cli' });
    expect(data.models?.every(m => m.multiplier === null)).toBe(true);
  });
  test('ignores command failure and malformed model output without inventing offers', async () => {
    const ctx = context('agy');
    ctx.runCommand = vi.fn(async (): Promise<CommandProbeResult> => ({ command: 'agy models', kind: 'status', stdout: 'Error: login needed\ninvalid\nabc\t\nvalid\tA model\nvalid\tDuplicate', stderr: '', ok: true, exitCode: 0 }));
    expect((await enrichAgy(ctx)).models).toEqual([{ id: 'valid', label: 'A model', multiplier: null, source: 'cli' }]);
    ctx.runCommand = vi.fn(async (): Promise<CommandProbeResult> => ({ command: 'agy models', kind: 'status', stdout: 'valid\tA model', stderr: 'login needed', ok: false, exitCode: 1 }));
    expect((await enrichAgy(ctx)).models).toEqual([]);
    ctx.runCommand = vi.fn(async () => { throw new Error('command unavailable'); });
    expect((await enrichAgy(ctx)).models).toEqual([]);
  });
  test('an authentication failure does not start another AGY process for models', async () => {
    const ctx = context('agy', [{ command: 'agy -p /usage', kind: 'status', ok: false, exitCode: null, stdout: '', stderr: 'AGY authentication required. Open AGY and sign in, then check again.' }]);
    const result = await enrichAgy(ctx);
    expect(ctx.runCommand).not.toHaveBeenCalled(); expect(result.models).toEqual([]);
  });
  test('parses JSON /usage + /credits envelopes with high precision and warm synthetic banner Plan: Google AI Ultra + currentModel', () => {
    const usageEnvelope = JSON.stringify({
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
                { window: '5h', remaining_fraction: 0.95, reset_at: '2026-11-22T06:00:00Z' },
              ],
            },
          ],
        },
      },
    });
    const creditsEnvelope = JSON.stringify({
      status: 'SUCCESS',
      command: {
        name: 'credits',
        data: { remaining_credits: 250, upgrade_uri: null },
      },
    });
    const parsedJson = parseAgyStatus([probe('agy', usageEnvelope), probe('agy', creditsEnvelope)], redactSensitive);
    expect(parsedJson.quotaWindows).toEqual([
      { group: 'GEMINI MODELS', window: 'week', remainingPct: 80.944502, unit: 'percent', resetAt: '2026-11-25T00:00:00Z' },
      { group: 'GEMINI MODELS', window: '5h', remainingPct: 95, unit: 'percent', resetAt: '2026-11-22T06:00:00Z' },
    ]);
    expect(parsedJson.credits.remaining).toBe(250);

    const warmStdout = [
      'Account: Đã đăng nhập (AGY CLI)',
      'Plan: Google AI Ultra',
      'Gemini 4 Neon · high',
      '',
      'GEMINI MODELS',
      'Weekly Limit Remaining',
      '80.9%',
      'Refreshes in 2d',
      '',
      'Remaining AI Credits: 250',
    ].join('\n');
    const parsedWarm = parseAgyStatus([probe('agy', warmStdout)], redactSensitive);
    expect(parsedWarm.account).toMatchObject({ state: 'authenticated', label: 'Đã đăng nhập (AGY CLI)' });
    expect(parsedWarm.plan).toMatchObject({ name: 'Google AI Ultra', tier: 'pro' });
    expect(parsedWarm.currentModel).toEqual({ id: 'Gemini 4 Neon', label: 'Gemini 4 Neon', effort: 'high' });
    expect(parsedWarm.credits.remaining).toBe(250);
  });
});
