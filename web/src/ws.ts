import type { AgentId, BusMsg } from '../../shared/types.js';

export interface BusHandlers {
  onMessage: (message: BusMsg) => void;
  onOpen?: () => void;
  onClose?: () => void;
  onError?: (event: Event) => void;
}

const DASHBOARD_AGENTS: ReadonlySet<unknown> = new Set<Exclude<AgentId, 'fake'>>([
  'codex', 'qodercli', 'agy', 'opencode', 'dsh',
]);

function isMessage(value: unknown): value is BusMsg {
  if (!value || typeof value !== 'object') return false;
  const data = value as Record<string, unknown>;
  if (data.type === 'dashboardUpdated') {
    return data.agent === undefined || DASHBOARD_AGENTS.has(data.agent);
  }
  if (data.type === 'modelUsage') {
    const row = data.row as Record<string, unknown> | null | undefined;
    const metric = (n: unknown) => n === null || typeof n === 'number' && Number.isFinite(n) && n >= 0;
    return Boolean(row && typeof data.taskId === 'string' && row.taskId === data.taskId
      && typeof row.runId === 'string' && typeof row.model === 'string' && typeof row.day === 'string'
      && ['codex', 'qodercli', 'agy', 'opencode', 'dsh', 'fake'].includes(String(row.agent))
      && (row.tokenSource === 'reported' || row.tokenSource === 'measured')
      && ['inputTokens', 'cachedInputTokens', 'outputTokens', 'reasoningTokens', 'credits'].every(key => metric(row[key]))
      && typeof row.updatedAt === 'number' && Number.isFinite(row.updatedAt));
  }
  if (data.type === 'event') {
    const stored = data.stored as Record<string, unknown> | undefined;
    const event = stored?.event as Record<string, unknown> | undefined;
    return typeof data.taskId === 'string' && typeof stored?.runId === 'string'
      && typeof stored.seq === 'number' && Number.isSafeInteger(stored.seq) && stored.seq >= 0
      && typeof stored.ts === 'number' && Number.isFinite(stored.ts) && typeof event?.kind === 'string'
      && ['message', 'command', 'file_edit', 'tool', 'usage', 'model', 'session', 'error', 'raw', 'status', 'check'].includes(event.kind);
  }
  if (data.type !== 'task' && data.type !== 'run' && data.type !== 'plan') return false;
  const item = data[data.type] as Record<string, unknown> | undefined;
  return Boolean(item && typeof item.id === 'string');
}

/**
 * WebSocket URL for the server's event bus. Same host as the page so the
 * `fleet_token` cookie is sent along with the upgrade request.
 */
export function busUrl(location: { protocol: string; host: string } = window.location): string {
  const scheme = location.protocol === 'https:' ? 'wss:' : 'ws:';
  return `${scheme}//${location.host}/ws`;
}

/**
 * Connect to `WS /ws` and keep reconnecting until the returned function is
 * called. Messages are `BusMsg` JSON; anything unparsable is ignored so one bad
 * frame never tears the stream down.
 */
export function connectBus(handlers: BusHandlers): () => void {
  let socket: WebSocket | null = null;
  let closed = false;
  let attempt = 0;
  let reconnectTimer: number | undefined;

  const open = (): void => {
    if (closed) return;
    const current = new WebSocket(busUrl());
    socket = current;

    current.onopen = () => {
      if (closed || socket !== current) return;
      attempt = 0;
      handlers.onOpen?.();
    };

    current.onmessage = (event) => {
      if (closed || socket !== current) return;
      try {
        const message: unknown = JSON.parse(String(event.data));
        if (isMessage(message)) handlers.onMessage(message);
      } catch {
        // Ignore a malformed frame; the next one still arrives.
      }
    };

    current.onerror = (event) => {
      if (closed || socket !== current) return;
      handlers.onError?.(event);
      // A transport error may arrive without a close until the network times out.
      current.close();
    };

    current.onclose = () => {
      if (closed || socket !== current) return;
      handlers.onClose?.();
      const delay = Math.min(5_000, 500 * 2 ** attempt);
      attempt += 1;
      reconnectTimer = window.setTimeout(open, delay);
    };
  };

  const onBeforeUnload = (): void => {
    closed = true;
    window.clearTimeout(reconnectTimer);
    try {
      socket?.close();
    } catch {
      // Ignore close errors while unloading.
    }
  };
  if (typeof window.addEventListener === 'function') {
    window.addEventListener('beforeunload', onBeforeUnload);
  }

  open();

  return () => {
    closed = true;
    if (typeof window.removeEventListener === 'function') {
      window.removeEventListener('beforeunload', onBeforeUnload);
    }
    window.clearTimeout(reconnectTimer);
    try {
      socket?.close();
    } catch {
      // Ignore close errors on cleanup.
    }
  };
}
