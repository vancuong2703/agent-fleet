export type ConnectedToolId =
  | 'agy'
  | 'codex'
  | 'qodercli'
  | 'opencode'
  | 'dsh'
  | 'claude'
  | 'powershell'
  | 'unknown';

export interface ConnectedClient {
  id: string;
  toolId: ConnectedToolId;
  toolName: string;
  pid: number | null;
  projectName?: string | null;
  cwd: string | null;
  lastCommand: string;
  connectedAt: number;
  lastSeenAt: number;
  requestCount: number;
}

export interface ConnectionHistoryEntry {
  id: string;
  toolId: ConnectedToolId;
  toolName: string;
  pid: number | null;
  projectName?: string | null;
  cwd: string | null;
  lastCommand: string;
  connectedAt: number;
  lastSeenAt: number;
  requestCount: number;
  instanceId?: string | null;
}

export interface ConnectionDailyToolStat {
  toolId: ConnectedToolId;
  toolName: string;
  sessions: number;
  requests: number;
}

export interface ConnectionDailyStat {
  /** Local calendar day YYYY-MM-DD */
  day: string;
  sessions: number;
  requests: number;
  firstSeenAt: number | null;
  lastSeenAt: number | null;
  tools: ConnectionDailyToolStat[];
  projects: string[];
}
