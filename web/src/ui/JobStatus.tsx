import type { Task } from '../../../shared/types.js';
import { statusTone } from '../store.js';
import { useLanguage } from './language.js';

export function Status({ task }: { task: Task }) {
  const { t } = useLanguage();
  const label = task.status === 'review' ? t('Review', 'Chờ duyệt') : task.status === 'done' ? t('Done', 'Hoàn tất') : task.status === 'merged' ? t('Merged', 'Đã merge') : task.status === 'running' ? t('Running', 'Đang chạy') : task.status === 'queued' ? t('Queued', 'Đang chờ') : task.status === 'taken_over' ? t('Waiting', 'Tiếp quản') : task.status === 'failed' ? t('Failed', 'Lỗi') : task.status;
  return <span className={`badge ${statusTone(task.status)}`}>{label}</span>;
}

