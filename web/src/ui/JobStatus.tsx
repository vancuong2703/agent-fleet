import type { Task } from '../../../shared/types.js';
import { statusTone } from '../store.js';
import { useLanguage } from './language.js';

function formatHourMinute(ts: number): string {
  const date = new Date(ts);
  return `${String(date.getHours()).padStart(2, '0')}:${String(date.getMinutes()).padStart(2, '0')}`;
}

export function Status({ task }: { task: Task }) {
  const { t } = useLanguage();
  let label: string;
  switch (task.status) {
    case 'review':
      label = t('Review', 'Chờ duyệt');
      break;
    case 'done':
      label = t('Done', 'Hoàn tất');
      break;
    case 'merged':
      label = t('Merged', 'Đã merge');
      break;
    case 'running':
      label = t('Running', 'Đang chạy');
      break;
    case 'queued':
      label = t('Queued', 'Đang chờ');
      break;
    case 'waiting_capacity': {
      const parts: string[] = [];
      if (task.capacityRetryCount != null) {
        parts.push(`${task.capacityRetryCount}/${task.capacityMaxRetries ?? 3}`);
      }
      if (task.capacityRetryAt != null) {
        parts.push(formatHourMinute(task.capacityRetryAt));
      }
      const suffix = parts.length ? ` (${parts.join(' · ')})` : '';
      label = `${t('Waiting capacity', 'Chờ chỗ')}${suffix}`;
      break;
    }
    case 'taken_over':
      label = t('Waiting', 'Tiếp quản');
      break;
    case 'failed':
      label = t('Failed', 'Lỗi');
      break;
    case 'timeout':
      label = t('Timed out', 'Quá hạn');
      break;
    case 'quota':
      label = t('Quota', 'Hết quota');
      break;
    case 'interrupted':
      label = t('Interrupted', 'Bị dừng');
      break;
    case 'discarded':
      label = t('Discarded', 'Đã huỷ');
      break;
    default:
      label = task.status;
  }
  return <span className={`badge ${statusTone(task.status)}`}>{label}</span>;
}

