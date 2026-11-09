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

export function runDiagnostic(run: Run | null): string | null {
  if (run?.errorCategory === 'permission') {
    return 'Agent bị từ chối quyền chạy lệnh. Mở terminal để tiếp tục phiên và duyệt quyền, hoặc cấp permissions.allow cho đúng lệnh rồi retry.';
  }
  if (run?.checkPassed === false || run?.errorCategory === 'check') {
    return 'Kiểm tra thất bại. Xem log check, sửa lỗi và retry trước khi merge.';
  }
  if (run?.errorCategory) return `Agent gặp lỗi (${run.errorCategory}). Xem log để xử lý và retry.`;
  return null;
}
