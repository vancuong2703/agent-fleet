import type { Run, TaskResult } from './types.js';

/**
 * A finished run is successful when it completed and its check did not fail.
 * The task status is intentionally ignored: a fresh run leaves the task in
 * `review`, while older servers stored `done` on the task.
 */
export function successfulResult(result: TaskResult): boolean {
  return result.run?.status === 'done'
    && result.run.checkPassed !== false
    && !result.run.errorCategory;
}

function formatResetAt(ts: number): string {
  const d = new Date(ts);
  if (Number.isNaN(d.getTime())) return String(ts);
  return d.toISOString();
}

export function runDiagnostic(run: Run | null): string | null {
  if (run?.errorCategory === 'permission') {
    return 'Agent bị từ chối quyền chạy lệnh. Mở terminal để tiếp tục phiên và duyệt quyền, hoặc cấp permissions.allow cho đúng lệnh rồi retry.';
  }
  if (run?.checkPassed === false || run?.errorCategory === 'check') {
    return 'Kiểm tra thất bại. Xem log check, sửa lỗi và retry trước khi merge.';
  }
  if (run?.errorCategory === 'quota') {
    const hint = run.quotaResetText?.trim() || (typeof run.quotaResetAt === 'number' && Number.isFinite(run.quotaResetAt) ? formatResetAt(run.quotaResetAt) : null);
    if (hint) {
      return `Hết hạn mức (mở lại lúc ${hint}). Xem log để xử lý và retry.`;
    }
  }
  if (run?.errorCategory === 'server_restart') {
    return 'Máy chủ Fleet khởi động lại giữa chừng (không phải lỗi agent). Retry hoặc continue để chạy tiếp.';
  }
  if (run?.errorCategory === 'capacity') {
    const hasTokens = (run.inputTokens ?? 0) > 0 || (run.outputTokens ?? 0) > 0;
    if (hasTokens) {
      if (run.sessionId) {
        return 'Model tạm hết chỗ trên máy chủ (503) sau khi đã xử lý một phần (worktree được giữ nguyên). Gợi ý: dùng `fleet continue` để tiếp tục phiên, hoặc chọn tài khoản (--account) / model (--model) khác.';
      }
      return 'Model tạm hết chỗ trên máy chủ (503) sau khi đã có tiến triển (worktree được giữ nguyên). Gợi ý: kiểm tra thay đổi rồi `fleet retry` hoặc chọn tài khoản (--account) / model (--model) khác.';
    }
    return 'Model tạm hết chỗ trên máy chủ (503 UNAVAILABLE). Gợi ý: thử lại sau ít phút, hoặc chỉ định tài khoản (--account) / model (--model) khác.';
  }
  if (run?.errorCategory) return `Agent gặp lỗi (${run.errorCategory}). Xem log để xử lý và retry.`;
  return null;
}

export const describeRunFailure = runDiagnostic;

const isAuto = (name: string | null | undefined): boolean =>
  Boolean(name && name.trim().toLowerCase() === 'auto');

export function modelDisplaySummary(
  run: Pick<Run, 'model' | 'reportedModel'>,
  modelsFromUsage?: readonly string[],
): { requested: string | null; actual: string | null; mismatch: boolean; label: string } {
  const requested = run.model?.trim() || null;
  const reported = run.reportedModel?.trim() || null;
  const explicitAutoFallback = Boolean(requested && !isAuto(requested) && reported && isAuto(reported));
  let actual = reported;
  if (!explicitAutoFallback && (!actual || isAuto(actual)) && modelsFromUsage && modelsFromUsage.length > 0) {
    const found = modelsFromUsage.find(m => m && m.trim().length > 0 && !isAuto(m))
      ?? modelsFromUsage.find(m => m && m.trim().length > 0);
    if (found) actual = found.trim();
  }
  const mismatch = Boolean(
    requested &&
    actual &&
    !isAuto(requested) &&
    requested !== actual,
  );
  const label = (actual && (!isAuto(actual) || !requested))
    ? actual
    : (requested || actual || '');
  return { requested, actual, mismatch, label };
}

export function parseDurationMinutes(raw: string | number): number | null {
  if (typeof raw === 'number') {
    return Number.isFinite(raw) && raw > 0 ? raw : null;
  }
  if (typeof raw !== 'string') return null;
  const s = raw.trim();
  if (!s) return null;

  if (/^[0-9]+(?:\.[0-9]+)?$/.test(s)) {
    const val = Number(s);
    return Number.isFinite(val) && val > 0 ? val : null;
  }

  const match = /^([0-9]+(?:\.[0-9]+)?)\s*([a-zA-Z]+)$/.exec(s);
  if (!match) return null;

  const val = Number(match[1]);
  if (!Number.isFinite(val) || val <= 0) return null;

  const unit = match[2]!.toLowerCase();
  let multiplier: number;
  if (unit === 's' || unit === 'sec' || unit === 'secs' || unit === 'second' || unit === 'seconds') {
    multiplier = 1 / 60;
  } else if (unit === 'm' || unit === 'min' || unit === 'mins' || unit === 'minute' || unit === 'minutes') {
    multiplier = 1;
  } else if (unit === 'h' || unit === 'hr' || unit === 'hrs' || unit === 'hour' || unit === 'hours') {
    multiplier = 60;
  } else if (unit === 'd' || unit === 'day' || unit === 'days') {
    multiplier = 1440;
  } else {
    return null;
  }

  const minutes = val * multiplier;
  return Number.isFinite(minutes) && minutes > 0 ? minutes : null;
}

/** Parse a duration in minutes allowing 0 (e.g. `0`, `0m`, `2d`) for retention thresholds. */
export function parseNonNegativeDurationMinutes(raw: string | number): number | null {
  if (typeof raw === 'number') {
    return Number.isFinite(raw) && raw >= 0 ? raw : null;
  }
  if (typeof raw !== 'string') return null;
  const s = raw.trim();
  if (!s) return null;
  if (/^0+(?:\.0+)?(?:\s*(?:s|sec|secs|second|seconds|m|min|mins|minute|minutes|h|hr|hrs|hour|hours|d|day|days))?$/i.test(s)) {
    return 0;
  }
  return parseDurationMinutes(s);
}
