import type { ResourceSample } from '../../../shared/observability.js';
import { formatBytes } from '../observability.js';

export function memoryTooltip(resource: ResourceSample | null | undefined, language: string): string {
  const privateMemory = resource?.privateMemoryBytes !== undefined;
  const label = language === 'vi'
    ? privateMemory ? 'Bộ nhớ riêng · 3 tiến trình nặng nhất' : 'Working Set · 3 tiến trình nặng nhất'
    : privateMemory ? 'Private memory · Top 3 processes' : 'Working set · Top 3 processes';
  const processes = resource?.topProcesses ?? [];
  return `${label}\n${processes.length ? processes.map(process => `${process.name} (${process.pid}): ${formatBytes(process.privateMemoryBytes ?? process.memoryBytes)}`).join('\n') : language === 'vi' ? 'Chưa có dữ liệu tiến trình' : 'Process data unavailable'}`;
}

export function MemoryBreakdown({ resource }: { resource: ResourceSample | null | undefined }) {
  return <small style={{ display: 'block', marginTop: 4, fontSize: 11, lineHeight: 1.4, color: 'var(--muted)' }}>App {formatBytes(resource?.appMemoryBytes)} · Agent {formatBytes(resource?.agentMemoryBytes)}</small>;
}

