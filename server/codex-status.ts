import { spawn } from 'node:child_process';
import type { CommandProbeResult } from './dashboard.js';
import type { QuotaWindow } from '../shared/dashboard.js';

const command = 'codex app-server account/rateLimits/read';
const record = (value: unknown): Record<string, unknown> | null => value !== null && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : null;

export interface CodexQuotaResult {
  windows: QuotaWindow[];
  credits: number | null;
  planType: string | null;
  ordinaryUsageAllowed: boolean | null;
  rateLimitReachedType: string | null;
  creditsUnlimited: boolean | null;
  resetCreditsAvailable: number | null;
}

const safeToken = (value: unknown, pattern: RegExp): string | null =>
  typeof value === 'string' && pattern.test(value) && !/eyJ|sk-/i.test(value) ? value : null;

/** Keep quota fields only. The RPC also returns account IDs and opaque reset-credit IDs. */
export function codexQuotaData(value: unknown): CodexQuotaResult {
  const result = record(value);
  const buckets = record(result?.rateLimitsByLimitId);
  const entries = buckets && Object.keys(buckets).length ? Object.entries(buckets) : [['codex', result?.rateLimits]];
  const windows: QuotaWindow[] = [];
  for (const [id, value] of entries) {
    if (typeof id !== 'string' || !/^[a-z0-9_-]{1,80}$/i.test(id) || /eyJ|sk-/i.test(id)) continue;
    const bucket = record(value);
    for (const key of ['primary', 'secondary']) {
      const item = record(bucket?.[key]);
      const duration = item?.windowDurationMins;
      const used = item?.usedPercent;
      if (typeof used !== 'number' || !Number.isFinite(used) || used < 0 || used > 100 || (duration !== 300 && duration !== 10080)) continue;
      const seconds = item?.resetsAt;
      const reset = typeof seconds === 'number' && Number.isFinite(seconds) && seconds > 0 && seconds < 8.64e12 ? new Date(seconds * 1000).toISOString() : null;
      windows.push({ group: id === 'codex' ? 'Codex' : id, window: duration === 300 ? '5h' : 'week', remainingPct: 100 - used, unit: 'percent', resetAt: reset });
    }
  }
  const primaryLimits = record(result?.rateLimits);
  const firstEntryLimits = record(entries[0]?.[1]);
  const credit = record(primaryLimits?.credits);
  const rawBalance = credit?.balance;
  const balance = typeof rawBalance === 'number' || typeof rawBalance === 'string' && /^\d+(?:\.\d+)?$/.test(rawBalance) ? Number(rawBalance) : NaN;
  const planType = safeToken(primaryLimits?.planType ?? firstEntryLimits?.planType, /^[a-z0-9_-]{1,32}$/i);
  const ordinaryUsageAllowed = typeof result?.ordinaryUsageAllowed === 'boolean' ? result.ordinaryUsageAllowed : null;
  const rateLimitReachedType = safeToken(primaryLimits?.rateLimitReachedType, /^[a-z0-9_-]{1,64}$/i);
  const creditsUnlimited = typeof credit?.unlimited === 'boolean' ? credit.unlimited : null;
  const rawResetCredits = record(result?.rateLimitResetCredits)?.availableCount;
  const resetCreditsAvailable = typeof rawResetCredits === 'number' && Number.isSafeInteger(rawResetCredits) && rawResetCredits >= 0 ? rawResetCredits : null;
  return {
    windows,
    credits: Number.isFinite(balance) && balance >= 0 ? balance : null,
    planType,
    ordinaryUsageAllowed,
    rateLimitReachedType,
    creditsUnlimited,
    resetCreditsAvailable,
  };
}

/** Read quota over the documented stdio RPC. No thread, prompt, login or PTY. */
export function codexStatus(bin: string): Promise<CommandProbeResult> {
  return new Promise(resolve => {
    const child = spawn(bin, ['app-server'], { windowsHide: true, shell: false, stdio: ['pipe', 'pipe', 'pipe'] });
    let buffer = '', finished = false;
    let result: CommandProbeResult = { command, kind: 'status', ok: false, exitCode: null, stdout: '', stderr: 'Codex quota RPC unavailable. Retry the check.' };
    const finish = () => { if (!finished) { finished = true; clearTimeout(timer); resolve(result); } };
    const stop = () => { child.stdin.end(); child.kill(); };
    const timer = setTimeout(() => { stop(); finish(); }, 8000);
    child.on('error', finish);
    child.on('close', finish);
    child.stderr.resume();
    child.stdin.on('error', () => { /* Exit/timeout can close stdin before initialization finishes. */ });
    child.stdout.on('data', chunk => {
      if (finished) return;
      buffer += chunk;
      if (buffer.length > 1024 * 1024) { stop(); finish(); return; }
      let end: number;
      while ((end = buffer.indexOf('\n')) >= 0) {
        const line = buffer.slice(0, end); buffer = buffer.slice(end + 1);
        let message: Record<string, unknown> | null;
        try { message = record(JSON.parse(line)); } catch { continue; }
        if (message?.id === 1) {
          if (message.error) { stop(); return; }
          child.stdin.write(JSON.stringify({ method: 'initialized' }) + '\n' + JSON.stringify({ method: 'account/rateLimits/read', id: 2 }) + '\n');
        } else if (message?.id === 2) {
          if (!message.error) {
            const data = codexQuotaData(message.result);
            result = { ...result, ok: data.windows.length > 0, exitCode: 0, stdout: JSON.stringify(data), stderr: data.windows.length ? '' : 'Codex returned no supported quota windows.' };
          }
          stop();
        }
      }
    });
    child.stdin.write(JSON.stringify({ method: 'initialize', id: 1, params: { clientInfo: { name: 'agent_fleet', version: '1.0.0' } } }) + '\n');
  });
}
