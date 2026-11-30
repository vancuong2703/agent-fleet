import type { Run, TaskStatus } from '../../shared/types.js';
import type { MergeResult } from './api.js';
import type { IconName } from './components/Icon.js';

// ── status display ──────────────────────────────────────────────────────────

/**
 * Status glyphs are lucide icon names, never Unicode symbols: the old `◐ ○ ⑂ ⏱`
 * characters render unevenly in Segoe UI and carry no accessible name.
 */
const STATUS_META: Record<TaskStatus, { label: string; icon: IconName }> = {
  queued: { label: 'đang chờ', icon: 'status-queued' },
  running: { label: 'đang chạy', icon: 'status-running' },
  waiting_capacity: { label: 'chờ chỗ', icon: 'status-waiting-capacity' },
  review: { label: 'chờ duyệt', icon: 'status-review' },
  done: { label: 'xong', icon: 'status-done' },
  failed: { label: 'lỗi', icon: 'status-failed' },
  timeout: { label: 'quá hạn', icon: 'status-timeout' },
  quota: { label: 'hết quota', icon: 'status-failed' },
  interrupted: { label: 'bị dừng', icon: 'status-interrupted' },
  taken_over: { label: 'tiếp quản', icon: 'status-taken-over' },
  merged: { label: 'đã merge', icon: 'status-merged' },
  discarded: { label: 'đã huỷ', icon: 'status-discarded' },
};

export function statusLabel(status: TaskStatus): string {
  return STATUS_META[status].label;
}

export function statusIcon(status: TaskStatus): IconName {
  return STATUS_META[status].icon;
}

/** Badge tone: review stays neutral, distinct from done (warn) and failed (bad). */
export type StatusTone = 'ok' | 'warn' | 'bad' | 'plain';

export function statusTone(status: TaskStatus): StatusTone {
  switch (status) {
    case 'running':
    case 'merged':
      return 'ok';
    case 'done':
    case 'taken_over':
    case 'waiting_capacity':
      return 'warn';
    case 'failed':
    case 'timeout':
    case 'quota':
      return 'bad';
    case 'interrupted':
    case 'queued':
      return 'plain';
    default:
      return 'plain';
  }
}

/**
 * Outcome chip shown next to a `review` task. A failed check wins over an agent
 * error because it is the concrete reason the run did not pass.
 */
export function runOutcomeChip(run: Run | null | undefined, t: (en: string, vi: string) => string): { text: string; tone: StatusTone } {
  if (!run) return { text: t('No check', 'Không có check'), tone: 'plain' };
  if (run.status === 'timeout') return { text: `⏱ ${t('Timed out', 'Hết giờ')}`, tone: 'warn' };
  if (run.checkPassed === false) return { text: `✗ ${t('Check failed', 'Check lỗi')}`, tone: 'bad' };
  if (run.errorCategory !== null) return { text: `⚠ ${t('Agent error', 'Lỗi agent')}`, tone: 'bad' };
  if (run.checkPassed === true) return { text: `✓ ${t('Check passed', 'Check đạt')}`, tone: 'ok' };
  return { text: t('No check', 'Không có check'), tone: 'plain' };
}

/** The merge gate: a failed check, an agent error or a non-`done` run needs explicit force. */
export function needsForceMerge(run: Run | null | undefined): boolean {
  return run != null && (run.checkPassed === false || run.errorCategory !== null || run.status !== 'done');
}

// ── task actions ────────────────────────────────────────────────────────────

/** Action buttons the detail panel offers for a task status. */
export type TaskAction = 'stop' | 'markDone' | 'merge' | 'discard';

/**
 * Which actions apply to a status:
 * running → Dừng; waiting_capacity → Dừng/Huỷ; taken_over → Đánh dấu xong;
 * review (and legacy done) → Merge/Huỷ; failed/timeout/interrupted → Huỷ.
 * Queued/merged/discarded → none.
 */
export function taskActions(status: TaskStatus): TaskAction[] {
  switch (status) {
    case 'running':
      return ['stop'];
    case 'waiting_capacity':
      return ['stop', 'discard'];
    case 'taken_over':
      return ['markDone'];
    case 'review':
    case 'done':
    case 'failed':
    case 'timeout':
    case 'quota':
      return ['merge', 'discard'];
    case 'interrupted':
      return ['discard'];
    default:
      return [];
  }
}

/** Vietnamese message for a rejected merge, including the base branch name. */
export function mergeErrorMessage(result: MergeResult, baseBranch: string): string {
  if (result.ok) return '';
  switch (result.reason) {
    case 'error':
      return `Merge lỗi: ${result.message ?? ''}`;
    case 'dirty': {
      if (result.overlapping && result.overlapping.length > 0) {
        return `Repo gốc còn file chưa commit trùng với thay đổi của task: ${result.overlapping.join(', ')}`;
      }
      if (result.files && result.files.length > 0) {
        return `Repo gốc còn thay đổi chưa commit: ${result.files.join(', ')}`;
      }
      return result.message || 'Repo gốc còn thay đổi chưa commit';
    }
    case 'wrong_branch':
      return `Repo gốc không ở nhánh ${baseBranch}`;
    case 'conflict': {
      const files = result.files ?? [];
      return files.length > 0 ? `Xung đột: ${files.join(', ')}` : 'Xung đột';
    }
  }
}
