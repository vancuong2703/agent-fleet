import { spawn } from 'node:child_process';
import { EventEmitter } from 'node:events';
import { PassThrough } from 'node:stream';
import { expect, test, vi } from 'vitest';
import { codexQuotaData, codexStatus } from '../../server/codex-status.js';
import { buildDashboardCheck } from '../../server/dashboard.js';
vi.mock('node:child_process', async () => ({ ...await vi.importActual<typeof import('node:child_process')>('node:child_process'), spawn: vi.fn() }));
const bucket = { primary: { usedPercent: 100, windowDurationMins: 300, resetsAt: 1794588042 }, secondary: { usedPercent: 47, windowDurationMins: 10080 }, credits: { balance: '0' } };
test('keeps separate buckets, zero quota/credits and strips account/reset-credit identifiers', () => {
  const result = codexQuotaData({ accountId: 'private', rateLimits: bucket, rateLimitsByLimitId: { codex: bucket, other: bucket }, rateLimitResetCredits: { credits: [{ id: 'secret' }] } });
  expect(result.windows).toHaveLength(4); expect(result.credits).toBe(0);
  expect(result.windows[0]).toMatchObject({ remainingPct: 0, group: 'Codex', window: '5h' });
  expect(result.windows[2]?.group).toBe('other');
  expect(JSON.stringify(result)).not.toMatch(/private|secret/);
  expect(codexQuotaData({ rateLimits: { primary: { usedPercent: 110, windowDurationMins: 300 } } }).windows).toEqual([]);
  expect(codexQuotaData({ rateLimits: { credits: { balance: '' } } }).credits).toBeNull();
});
test('extracts planType, limit status, unlimited credits and reset count safely without leaking ids', () => {
  const result = codexQuotaData({
    accountId: 'private-account',
    email: 'private@example.invalid',
    ordinaryUsageAllowed: false,
    rateLimits: {
      ...bucket,
      planType: 'plus',
      rateLimitReachedType: 'rate_limit_reached',
      credits: { balance: '0', unlimited: true },
    },
    rateLimitResetCredits: {
      availableCount: 3,
      credits: [{ id: 'secret-reset-credit-id' }],
    },
  });
  expect(result).toMatchObject({
    planType: 'plus',
    ordinaryUsageAllowed: false,
    rateLimitReachedType: 'rate_limit_reached',
    creditsUnlimited: true,
    resetCreditsAvailable: 3,
  });
  const serialized = JSON.stringify(result);
  expect(serialized).not.toMatch(/private-account|private@example\.invalid|secret-reset-credit-id/);
  expect(codexQuotaData({
    ordinaryUsageAllowed: 'no',
    rateLimits: { planType: 'sk-secret', rateLimitReachedType: 'invalid with spaces', credits: { unlimited: 'yes' } },
    rateLimitResetCredits: { availableCount: -1 },
  })).toMatchObject({
    planType: null,
    ordinaryUsageAllowed: null,
    rateLimitReachedType: null,
    creditsUnlimited: null,
    resetCreditsAvailable: null,
  });
  expect(codexQuotaData({
    rateLimitsByLimitId: { codex: { planType: 'pro' } },
  }).planType).toBe('pro');
  expect(codexQuotaData({
    rateLimits: { planType: 'eyJ0eXAiOiJKV1QifQ' },
  }).planType).toBeNull();
});
test('initializes stdio, reads only quota and closes the child without a PTY or thread', async () => {
  const child = Object.assign(new EventEmitter(), { stdin: new PassThrough(), stdout: new PassThrough(), stderr: new PassThrough(), kill: vi.fn(() => { queueMicrotask(() => child.emit('close', 0)); return true; }) });
  vi.mocked(spawn).mockReturnValue(child as unknown as ReturnType<typeof spawn>);
  const sent: string[] = []; child.stdin.on('data', data => sent.push(String(data)));
  const pending = codexStatus('codex-test.exe');
  child.stdout.write('{"id":1,"result":{}}\n');
  const reply = JSON.stringify({
    id: 2,
    result: {
      rateLimits: { ...bucket, planType: 'pro', rateLimitReachedType: 'rate_limit_reached', credits: { balance: '0', unlimited: false } },
      ordinaryUsageAllowed: false,
      rateLimitResetCredits: { availableCount: 2, credits: [{ id: 'secret-reset-id' }] },
      accountId: 'private-account',
      email: 'private@example.invalid',
    },
  });
  child.stdout.write(reply.slice(0, 15)); child.stdout.write(reply.slice(15) + '\n');
  const row = await pending;
  expect(sent.join('')).toContain('account/rateLimits/read');
  expect(sent.join('')).not.toMatch(/thread\/start|login/);
  expect(spawn).toHaveBeenCalledWith('codex-test.exe', ['app-server'], expect.objectContaining({ windowsHide: true, shell: false }));
  expect(child.kill).toHaveBeenCalledOnce();
  expect(JSON.stringify(row)).not.toMatch(/private-account|private@example\.invalid|secret-reset-id/);
  const check = buildDashboardCheck('codex', true, [row], 1);
  expect(check.quotaWindows).toHaveLength(2);
  expect(check.quota.remaining).toBe(0);
  expect(check.plan).toMatchObject({ name: 'ChatGPT Pro', tier: 'pro', source: 'codex app-server' });
  expect(check.details).toEqual(expect.arrayContaining([
    { label: 'Trạng thái hạn mức', value: 'Đã chạm giới hạn — chờ reset' },
    { label: 'Lượt reset miễn phí', value: '2' },
  ]));
});
