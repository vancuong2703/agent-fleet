import { useEffect, useRef, useState } from 'react';
import type { ObservabilitySnapshot } from '../../shared/observability.js';

export function useObservability(planId?: string, options?: { lite?: boolean; paused?: boolean }) {
  const [snapshot, setSnapshot] = useState<ObservabilitySnapshot | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [revision, setRevision] = useState(0);
  const lite = Boolean(options?.lite);
  const paused = Boolean(options?.paused);
  const previousKeyRef = useRef<{ planId: string | undefined; revision: number }>({ planId, revision });
  useEffect(() => {
    let disposed = false;
    let timer: number | undefined;
    let controller: AbortController | null = null;
    let running = false;
    let hasSnapshot = false;
    if (previousKeyRef.current.planId !== planId || previousKeyRef.current.revision !== revision) {
      previousKeyRef.current = { planId, revision };
      setSnapshot(null);
    }
    const params = new URLSearchParams();
    if (planId) params.set('planId', planId);
    if (lite) params.set('lite', '1');
    const query = params.toString();
    const url = `/api/observability${query ? `?${query}` : ''}`;
    const refresh = async () => {
      if (disposed || running) return;
      running = true;
      controller = new AbortController();
      const requestTimeout = window.setTimeout(() => controller?.abort(), hasSnapshot ? 10_000 : 30_000);
      try {
        const response = await fetch(url, { credentials: 'same-origin', signal: controller.signal });
        if (!response.ok) throw new Error(`Không tải được số liệu (${response.status})`);
        const data = await response.json() as ObservabilitySnapshot;
        if (!disposed) { hasSnapshot = true; setSnapshot(data); setError(null); }
      } catch (cause) { if (!disposed) setError(cause instanceof Error ? cause.message : String(cause)); }
      finally { window.clearTimeout(requestTimeout); running = false; if (!disposed) timer = window.setTimeout(refresh, (document.hidden || paused) ? 20_000 : 5_000); }
    };
    void refresh();
    const resume = () => { if (!document.hidden && !paused) { window.clearTimeout(timer); void refresh(); } };
    document.addEventListener('visibilitychange', resume);
    return () => { disposed = true; controller?.abort(); window.clearTimeout(timer); document.removeEventListener('visibilitychange', resume); };
  }, [planId, revision, lite, paused]);
  return { snapshot, error, reload: () => setRevision(value => value + 1) };
}

export const formatNumber = (value: number | null | undefined) => value == null ? '—' : new Intl.NumberFormat('vi-VN').format(value);
export const formatBytes = (value: number | null | undefined) => value == null ? '—' : value >= 1024 ** 3 ? `${(value / 1024 ** 3).toFixed(2)} GB` : `${(value / 1024 ** 2).toFixed(1)} MB`;
export const formatUsd = (value: number | null | undefined) => value == null ? '—' : `$${value.toFixed(4)}`;
export function exportReport(snapshot: ObservabilitySnapshot): void {
  const blob = new Blob([JSON.stringify(snapshot, null, 2)], { type: 'application/json' });
  const url = URL.createObjectURL(blob);
  const anchor = document.createElement('a'); anchor.href = url; anchor.download = `agent-fleet-usage-${new Date(snapshot.sampledAt).toISOString().slice(0, 10)}.json`; anchor.click();
  window.setTimeout(() => URL.revokeObjectURL(url), 5_000);
}
