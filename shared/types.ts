import type { RunModelUsage } from './model-data.js';

export type AgentId = 'codex' | 'qodercli' | 'agy' | 'opencode' | 'dsh' | 'fake';
export type RunStatus = 'queued' | 'running' | 'done' | 'failed' | 'timeout' | 'interrupted' | 'taken_over';
export type TaskStatus =
  | 'queued'
  | 'running'
  | 'waiting_capacity'
  | 'review'
  | 'done'
  | 'failed'
  | 'timeout'
  | 'quota'
  | 'interrupted'
  | 'taken_over'
  | 'merged'
  | 'discarded';
export type DepsMode = 'link' | 'copy' | 'install' | 'none';
export type ErrorCategory = 'quota' | 'capacity' | 'auth' | 'permission' | 'check' | 'agent' | 'system' | 'server_restart';
export type CommandPolicy = 'ask' | 'check-only' | 'auto';
export type FleetEvent =
  | { kind: 'message'; text: string }
  | { kind: 'command'; cmd: string; exitCode?: number; output?: string }
  | { kind: 'file_edit'; path: string; added?: number; removed?: number }
  | { kind: 'tool'; name: string; detail?: string }
  | { kind: 'usage'; inputTokens?: number; cachedInputTokens?: number; inputIncludesCache?: boolean; outputTokens?: number; reasoningTokens?: number; tokenSource?: 'reported' | 'measured'; costUsd?: number; credits?: number; reportedCredits?: number; model?: string; provider?: string; usageScope?: 'delta' | 'cumulative'; usageId?: string; billable?: boolean; attributionOnly?: boolean }
  | { kind: 'model'; model: string; source?: 'reported' | 'configured' | 'selected'; provider?: string }
  | { kind: 'session'; id: string }
  | { kind: 'error'; text: string; category?: ErrorCategory; resetAt?: number; resetText?: string }
  | { kind: 'warning'; code?: 'timeout_approaching' | 'branch_mismatch' | 'model_mismatch' | 'no_commands_allowed' | 'command_denied' | 'denied_turn_end' | 'denied_continue' | 'worktree_in_profile'; text: string; remainingMs?: number; command?: string }
  | { kind: 'raw'; stream: 'stdout' | 'stderr'; text: string }
  | { kind: 'status'; status: RunStatus; note?: string }
  | { kind: 'check'; cmd: string; passed: boolean; output: string };
export interface StoredEvent { runId: string; seq: number; ts: number; event: FleetEvent }
export interface Plan { id: string; name: string; slug: string; repoPath: string; baseBranch: string; createdAt: number; depsMode?: DepsMode }
export interface Task { id: string; planId: string; title: string; agent: AgentId; account?: string | null; status: TaskStatus; branch: string; worktreePath: string; checkCmd: string | null; createdAt: number; finishedAt: number | null; filesSnapshot?: DiffFile[] | null; filesSnapshotAt?: number | null; depsMode?: DepsMode; timeoutMin?: number | null; actualBranch?: string | null; capacityRetryAt?: number | null; capacityRetryCount?: number | null; capacityMaxRetries?: number | null; capacityReason?: string | null; /** Set when Fleet found the worktree gone; file counts and diffs skip it. */ worktreeMissingAt?: number | null }
export interface Run { id: string; taskId: string; attempt: number; agent: AgentId; account?: string | null; model: string | null; reasoningEffort?: string | null; brief: string; note: string | null; status: RunStatus; pid: number | null; exitCode: number | null; startedAt: number | null; endedAt: number | null; durationMs: number | null; checkPassed: boolean | null; inputTokens: number | null; outputTokens: number | null; costUsd: number | null; finalMessage: string | null; errorCategory: ErrorCategory | null; sessionId: string | null; commandPolicy?: CommandPolicy; allowedCommands?: string[]; timeoutMin?: number | null; allowedReadDirs?: string[]; quotaResetAt?: number | null; quotaResetText?: string | null; retryOnQuota?: boolean; retryOnCapacity?: boolean; baseSessionId?: string | null; reportedModel?: string | null; branchWarning?: string | null; wipCommitted?: boolean }
export interface DiffFile { path: string; added: number; removed: number; binary?: boolean }
export interface TaskResult { task: Task; run: Run | null; files: DiffFile[] }
export type MergeResult =
  | { ok: true }
  | { ok: false; reason: 'dirty' | 'wrong_branch' | 'conflict' | 'error'; files?: string[]; message?: string; overlapping?: string[] };

export interface RemoveResult {
  removed: boolean;
  leftover: string | null;
}

export type SyncVerdict = 'ancestor' | 'equivalent' | 'no' | 'missing' | 'error';

export interface SyncResult {
  taskId: string;
  branch: string;
  verdict: SyncVerdict;
  marked: boolean;
  /** Set when the task (or its plan/repo) could not be checked; the rest of the sync still runs. */
  error?: string;
}

export type GcAction = 'removed' | 'would_remove' | 'skip_dirty' | 'skip_active' | 'pruned' | 'failed';

/** One task checked by `fleet gc --forget-missing`. */
export interface ForgetMissingEntry {
  taskId: string;
  path: string;
  action: 'would_mark' | 'marked' | 'already_marked';
}

export interface GcEntry {
  taskId: string;
  path: string;
  action: GcAction;
  detail?: string;
}

export interface ProbeResult {
  taskId: string;
  ok: boolean;
  cwdMatches: boolean;
  commandRan: boolean;
  checkPassed: boolean | null;
  reportedModel: string | null;
  detail: string;
  /** Working directory the probe command actually ran in, when it ran at all. */
  actualCwd?: string | null;
  /** Commands AGY tried but the headless allow-list auto-denied. */
  deniedCommands?: string[];
  /** Result of the optional `--check` command the agent was asked to run. */
  extraCheck?: { cmd: string; ran: boolean; exitCode: number | null; output: string } | null;
  /** Probe file written outside the worktree and removed afterwards. */
  strayFileRemoved?: string | null;
}

/**
 * Messages the server pushes over `WS /ws` (Task 8 `Bus`). Shared by server,
 * cli and web so both ends agree on the wire format.
 */
export type BusMsg =
  | { type: 'event'; taskId: string; stored: StoredEvent }
  | { type: 'modelUsage'; taskId: string; row: RunModelUsage }
  | { type: 'task'; task: Task }
  | { type: 'run'; run: Run }
  | { type: 'plan'; plan: Plan }
  | { type: 'dashboardUpdated'; agent?: Exclude<AgentId, 'fake'> };
