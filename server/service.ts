import { existsSync } from 'node:fs';
import { mkdir, readFile, readdir, rm, rmdir } from 'node:fs/promises';
import { randomUUID } from 'node:crypto';
import path from 'node:path';
import type { AgentId, CommandPolicy, DepsMode, FleetEvent, ForgetMissingEntry, GcEntry, Plan, ProbeResult, Run, SyncResult, Task, TaskResult, TaskStatus } from '../shared/types.js';
import { getAdapter, getAdapterConfig } from './adapters/index.js';
import type { AgentAdapter } from './adapters/types.js';
import type { Bus } from './bus.js';
import { loadConfig, resolveCapacityConfig, type CapacityConfig, type FleetConfig } from './config.js';
import { git } from './git.js';
import { newId } from './ids.js';
import { agyCommandArgs, agyCwdPrefix, dshCommandArgs, hasDshFullAccess, validateAllowedReadDirs, validateCommandOptions, type CommandOptions } from './command-permissions.js';
import { dataDir, files, isPathInsideOrEqual } from './paths.js';
import { isAlive, killTree, processImage } from './process.js';
import { deniedCommandsIn, runAttempt, type RunOutcome } from './runner.js';
import type { Store } from './store.js';
import { applyModelArg, isValidModelId, configuredModel, reportedConcreteModel } from './adapters/metadata.js';
import { listAgentModels, codexDefaultModel, dshDefaultModel } from './model-list.js';
import { applyReasoningArg, reasoningOptions } from './reasoning.js';
import { isReasoningLevel } from '../shared/reasoning.js';
import { modelDisplaySummary, runDiagnostic } from '../shared/run-diagnostics.js';
import { codexStatus } from './codex-status.js';
import type { QuotaWindow } from '../shared/dashboard.js';
import { buildDashboardCheck } from './dashboard.js';
import { agyQuotaSnapshot, buildQuotaSamples, mergeCodexBeforeWithRollout, readCodexRollout, type QuotaWindowInput } from './quota-sampler.js';
import { createUsageRecorder } from './usage-recorder.js';
import { ensureAgyDirectoriesAcl, resolveAgyAccount } from './agy-accounts.js';
import {
  branchMergedInto, commitAll, createWorktree, currentBranch, diffWorktree, isSameWorktreeState, mergeBranch,
  parseStatusZ, reconcileWorktreeOnFinish, removeWorktree, snapshotWorktreeState, stripBom,
  type MergeResult, type WorktreeStateSnapshot,
} from './worktree.js';

export class FleetError extends Error {
  constructor(public code: 'not_found' | 'bad_request' | 'agent_unavailable' | 'conflict' | 'invalid_state', msg: string) {
    super(msg);
    this.name = 'FleetError';
  }
}

interface ActiveAttempt {
  controller: AbortController;
  done: Promise<void>;
}

/** Mirrors config.ts DEFAULT_NETWORK_MIN for injected configs that omit networkMin. */
const DEFAULT_NETWORK_MIN = 5;
export const DEFAULT_AGY_POLICY: CommandPolicy = 'check-only';
export const SERVER_RESTART_TEXT = 'Máy chủ Fleet đã khởi động lại khi lượt này đang chạy; tiến trình agent bị dừng vì không gắn lại được luồng output. Dùng `fleet retry` hoặc `fleet continue` để chạy tiếp.';
const GC_ELIGIBLE = new Set<TaskStatus>(['merged', 'discarded', 'failed', 'timeout', 'interrupted']);
const retryable = new Set(['done', 'failed', 'timeout', 'interrupted', 'merged', 'review', 'quota', 'waiting_capacity']);
const pending = (task: Task): boolean => task.status === 'queued' || task.status === 'running' || task.status === 'waiting_capacity';

/**
 * Secondary AGY accounts are separate Windows users: their PowerShell cannot
 * enter a worktree under the main user's profile (Set-Location → Access is
 * denied), so shells fall back to C:\ and Vite fails with EPERM lstat.
 */
export function worktreeInUserProfile(worktreePath: string, profile = process.env.USERPROFILE): boolean {
  return Boolean(profile) && isPathInsideOrEqual(worktreePath, profile!);
}
export const WORKTREE_IN_PROFILE_HINT = 'Worktree nằm trong %USERPROFILE%; tài khoản AGY phụ (user Windows khác) không vào được thư mục này nên lệnh shell rơi về C:\\ và Vite/Vitest lỗi EPERM. Đặt "worktreeRoot": "C:/fleet-wt" trong fleet.config.json.';

function validateAgentCommandPolicy(
  agent: AgentId,
  commandPolicy: CommandOptions['commandPolicy'],
  allowedCommands: string[] | undefined,
  allowedReadDirs: readonly string[],
): void {
  if (agent === 'agy') {
    if (commandPolicy === 'ask') {
      throw new FleetError('bad_request', 'AGY headless runs cannot use commandPolicy "ask" because unapproved commands leave the agent read-only; use "check-only" (with --check or --allow-command) or "auto"');
    }
    return;
  }
  if (allowedReadDirs.length > 0) {
    throw new FleetError('bad_request', 'Extra read directories are currently supported by AGY only');
  }
  if (agent === 'dsh') {
    if (commandPolicy === 'check-only' || (allowedCommands && allowedCommands.length > 0)) {
      throw new FleetError('bad_request', 'DSH supports ask and auto command policies without explicit allowlists');
    }
    return;
  }
  if ((commandPolicy !== undefined && commandPolicy !== 'ask') || (allowedCommands && allowedCommands.length > 0)) {
    throw new FleetError('bad_request', 'Command approval policies are supported by AGY and DSH only');
  }
}
// These are the quota groups exposed by the existing AGY status parser.
export function agyQuotaGroup(model: string): string {
  if (/argon/i.test(model)) return 'GEMINI 4 ARGON';
  if (/claude|gpt/i.test(model)) return 'CLAUDE AND GPT MODELS';
  if (/gemini/i.test(model)) return 'GEMINI MODELS';
  return model;
}

export interface ServiceClock {
  now(): number;
  setTimeout(fn: () => void, ms: number): ReturnType<typeof setTimeout>;
  clearTimeout(id: ReturnType<typeof setTimeout>): void;
}

const SYSTEM_CLOCK: ServiceClock = {
  now: () => Date.now(),
  setTimeout: (fn, ms) => setTimeout(fn, ms),
  clearTimeout: (id) => clearTimeout(id),
};

export class TaskService {
  private readonly store: Store;
  private readonly bus: Bus;
  private readonly config: FleetConfig;
  private readonly adapters: (id: AgentId) => AgentAdapter;
  private readonly onBeforeWorktreeChange?: (taskId: string) => Promise<void> | void;
  private readonly clock: ServiceClock;
  private readonly random: () => number;
  // Reserve capacity before the runner's asynchronous brief write/spawn.
  private readonly active = new Map<string, ActiveAttempt>();
  private readonly taskLocks = new Map<string, Promise<void>>();
  private readonly worktreeGuards = new Set<(taskId: string) => Promise<void> | void>();
  private readonly quotaTimers = new Map<string, ReturnType<typeof setTimeout>>();
  private readonly capacityTimers = new Map<string, ReturnType<typeof setTimeout>>();
  private readonly waitClosers = new Set<() => void>();
  private readonly agyLastLaunchByModel = new Map<string, number>();
  private readonly agyCooldownUntilByModel = new Map<string, number>();
  private scheduleWakeTimer: ReturnType<typeof setTimeout> | null = null;
  private closed = false;
  private codexSnapshot: { at: number; windows: QuotaWindow[] } | null = null;
  private readonly pendingSamples = new Set<Promise<void>>();
  private onQuotaObserved?: (agent: 'codex' | 'agy', windows: QuotaWindow[], at: number, account?: string | null) => void;

  constructor(o: {
    store: Store;
    bus: Bus;
    config: FleetConfig;
    adapters?: (id: AgentId) => AgentAdapter;
    onBeforeWorktreeChange?: (taskId: string) => Promise<void> | void;
    onQuotaObserved?: (agent: 'codex' | 'agy', windows: QuotaWindow[], at: number, account?: string | null) => void;
    clock?: ServiceClock;
    random?: () => number;
  }) {
    this.store = o.store;
    this.bus = o.bus;
    this.config = o.config;
    this.adapters = o.adapters ?? getAdapter;
    this.onBeforeWorktreeChange = o.onBeforeWorktreeChange;
    this.onQuotaObserved = o.onQuotaObserved;
    this.clock = o.clock ?? SYSTEM_CLOCK;
    this.random = o.random ?? Math.random;
  }

  setOnQuotaObserved(fn: (agent: 'codex' | 'agy', windows: QuotaWindow[], at: number, account?: string | null) => void): void {
    this.onQuotaObserved = fn;
  }

  seedCodexSnapshot(windows: QuotaWindow[], at = Date.now()): void {
    if (windows.length === 0) return;
    if (!this.codexSnapshot || at >= this.codexSnapshot.at) {
      this.codexSnapshot = { at, windows };
    }
  }

  private clearQuotaTimer(taskId: string): void {
    const timer = this.quotaTimers.get(taskId);
    if (timer) {
      clearTimeout(timer);
      this.quotaTimers.delete(taskId);
    }
  }

  private clearCapacityTimer(taskId: string): void {
    const timer = this.capacityTimers.get(taskId);
    if (timer) {
      this.clock.clearTimeout(timer);
      this.capacityTimers.delete(taskId);
    }
  }

  private clearScheduleWakeTimer(): void {
    if (this.scheduleWakeTimer) {
      this.clock.clearTimeout(this.scheduleWakeTimer);
      this.scheduleWakeTimer = null;
    }
  }

  private agyModelKey(model: string | null | undefined): string {
    return (model ?? 'default').trim().toLowerCase() || 'default';
  }

  private armCapacityTimer(taskId: string, retryAt: number | null | undefined): void {
    if (this.closed || retryAt === null || retryAt === undefined || !Number.isFinite(retryAt)) return;
    if (this.capacityTimers.has(taskId)) return;
    const delayMs = Math.max(0, retryAt - this.clock.now());
    const timer = this.clock.setTimeout(() => {
      this.capacityTimers.delete(taskId);
      if (this.closed) return;
      const current = this.store.getTask(taskId);
      if (!current || current.status !== 'waiting_capacity') return;
      const effectiveRetryAt = current.capacityRetryAt;
      if (effectiveRetryAt === undefined || effectiveRetryAt === null) return;
      const now = this.clock.now();
      if (effectiveRetryAt > now) {
        this.armCapacityTimer(taskId, effectiveRetryAt);
        return;
      }
      const claimed = this.store.claimCapacityRetry(taskId, now);
      if (!claimed) return;
      this.bus.emit({ type: 'task', task: claimed.task });
      this.bus.emit({ type: 'run', run: claimed.run });
      this.schedule();
    }, delayMs);
    this.capacityTimers.set(taskId, timer);
  }

  private assertTimeoutMin(timeoutMin: number | null | undefined): void {
    if (timeoutMin === undefined || timeoutMin === null) return;
    if (typeof timeoutMin !== 'number' || !Number.isFinite(timeoutMin) || timeoutMin <= 0 || timeoutMin > 1440) {
      throw new FleetError('bad_request', 'Invalid timeout: must be a positive number up to 1440 minutes');
    }
  }

  /** Extra terminal owners can register cleanup without replacing the task PTY hook. */
  addWorktreeGuard(guard: (taskId: string) => Promise<void> | void): () => void {
    this.worktreeGuards.add(guard);
    return () => { this.worktreeGuards.delete(guard); };
  }

  private async prepareWorktree(taskId: string): Promise<void> {
    await this.onBeforeWorktreeChange?.(taskId);
    for (const guard of this.worktreeGuards) await guard(taskId);
  }

  private resolveWorktreeRoot(plan: Plan): string | undefined {
    if (!this.config.worktreeRoot) return undefined;
    if (isPathInsideOrEqual(this.config.worktreeRoot, plan.repoPath)) {
      console.warn(`Invalid worktreeRoot "${this.config.worktreeRoot}": must not be equal to or inside plan repoPath "${plan.repoPath}"; ignoring.`);
      return undefined;
    }
    return this.config.worktreeRoot;
  }

  async createPlan(i: { name: string; repoPath: string; baseBranch?: string; depsMode?: DepsMode }): Promise<Plan> {
    this.assertOpen();
    const repoPath = path.win32.resolve(i.repoPath);
    let branch: string;
    try {
      branch = await currentBranch(repoPath);
    } catch (error) {
      throw new FleetError('bad_request', `Invalid git repository: ${String(error)}`);
    }
    if (!i.baseBranch && !branch) throw new FleetError('bad_request', 'Repository has no current branch');
    const plan = this.store.createPlan({
      name: i.name,
      repoPath,
      baseBranch: i.baseBranch ?? branch,
      ...(i.depsMode !== undefined ? { depsMode: i.depsMode } : {}),
    });
    this.bus.emit({ type: 'plan', plan });
    return plan;
  }

  async run(i: {
    planId: string;
    agent: AgentId;
    account?: string | null;
    title: string;
    brief: string;
    checkCmd?: string;
    model?: string;
    reasoningEffort?: string | null;
    depsMode?: DepsMode;
    timeoutMin?: number | null;
    retryOnQuota?: boolean;
    retryOnCapacity?: boolean;
  } & CommandOptions): Promise<Task & { verified?: boolean }> {
    this.assertOpen();
    this.assertModelId(i.model);
    this.assertTimeoutMin(i.timeoutMin);
    if (i.account != null && i.agent !== 'agy') {
      throw new FleetError('bad_request', 'Account selection is supported for AGY only');
    }
    try { validateCommandOptions(i); } catch (error) { throw new FleetError('bad_request', String(error)); }
    const allowedReadDirs = validateAllowedReadDirs(i.allowedReadDirs);
    validateAgentCommandPolicy(i.agent, i.commandPolicy, i.allowedCommands, allowedReadDirs);
    const agyAccount = i.agent === 'agy' ? resolveAgyAccount(i.account, this.config) : null;
    const plan = this.plan(i.planId);
    const verified = await this.verifyModel(i.agent, i.model ?? null, false, agyAccount?.bin);
    await this.verifyReasoning(i.agent, i.model ?? null, i.reasoningEffort, false, agyAccount?.bin);
    await this.available(i.agent, agyAccount?.bin);
    this.assertOpen();
    let id = newId('t');
    for (let attempt = 0; this.store.getTask(id); attempt++) {
      if (attempt === 5) throw new FleetError('conflict', 'Could not generate a unique task id');
      id = newId('t');
    }
    const branch = `fleet/${plan.slug}/${id}`;
    const worktreePath = files.worktree(path.basename(plan.repoPath), id, this.resolveWorktreeRoot(plan));
    const depsMode = i.depsMode ?? plan.depsMode ?? 'link';
    // A failed git operation must never leave a task visible in the store.
    await createWorktree({ repoPath: plan.repoPath, baseBranch: plan.baseBranch, branch, path: worktreePath, depsMode });
    const explicitAccount = agyAccount && !agyAccount.isPrimary ? { account: agyAccount.id } : {};
    const task = this.store.createTask({
      id,
      planId: plan.id,
      agent: i.agent,
      ...explicitAccount,
      title: i.title,
      branch,
      worktreePath,
      checkCmd: i.checkCmd ?? null,
      ...(i.depsMode !== undefined ? { depsMode: i.depsMode } : {}),
      ...(i.timeoutMin !== undefined && i.timeoutMin !== null ? { timeoutMin: i.timeoutMin } : {}),
    });
    this.bus.emit({ type: 'task', task });
    const capCfg = resolveCapacityConfig(this.config);
    const retryOnCapacity = i.retryOnCapacity !== undefined
      ? Boolean(i.retryOnCapacity)
      : (i.agent === 'agy' ? capCfg.enabled : undefined);
    this.createRun({
      taskId: id,
      agent: i.agent,
      ...explicitAccount,
      model: i.model ?? null,
      reasoningEffort: i.reasoningEffort ?? null,
      brief: i.brief,
      note: null,
      commandPolicy: i.agent === 'agy' ? (i.commandPolicy ?? DEFAULT_AGY_POLICY) : i.commandPolicy,
      allowedCommands: i.allowedCommands,
      allowedReadDirs: allowedReadDirs.length > 0 ? allowedReadDirs : undefined,
      timeoutMin: i.timeoutMin !== undefined ? i.timeoutMin : undefined,
      retryOnQuota: i.retryOnQuota ? true : undefined,
      ...(retryOnCapacity !== undefined ? { retryOnCapacity } : {}),
      baseSessionId: null,
    });
    this.schedule();
    return { ...this.task(id), ...(i.model !== undefined ? { verified } : {}) };
  }

  retry(taskId: string, i: {
    agent?: AgentId;
    account?: string | null;
    note: string;
    resumeSession?: boolean;
    model?: string;
    reasoningEffort?: string | null;
    timeoutMin?: number | null;
    retryOnQuota?: boolean;
    retryOnCapacity?: boolean;
  } & CommandOptions): Promise<Run & { verified?: boolean }> {
    try {
      this.assertModelId(i.model);
      this.assertTimeoutMin(i.timeoutMin);
      validateCommandOptions(i);
    } catch (error) {
      return Promise.reject(new FleetError('bad_request', String(error)));
    }
    return this.withTask(taskId, async () => {
      this.assertOpen();
      this.clearQuotaTimer(taskId);
      this.clearCapacityTimer(taskId);
      const task = this.task(taskId);
      this.requireState(task, retryable);
      const agent = i.agent ?? task.agent;
      if (i.account != null && agent !== 'agy') {
        throw new FleetError('bad_request', 'Account selection is supported for AGY only');
      }
      const previous = this.latest(taskId);
      const requestedAccount = agent === 'agy'
        ? (i.account !== undefined ? i.account : (previous.account ?? task.account ?? null))
        : null;
      const agyAccount = agent === 'agy' ? resolveAgyAccount(requestedAccount, this.config) : null;
      const effectiveAccount = agyAccount && !agyAccount.isPrimary ? agyAccount.id : null;
      // A model id belongs to one CLI: switching agents without a new pick falls back to its config default.
      const model = i.model ?? (previous.agent === agent ? previous.model : null);
      this.assertModelId(model ?? undefined);
      const verified = await this.verifyModel(agent, model, i.model === undefined, agyAccount?.bin);
      const reasoningEffort = i.reasoningEffort !== undefined ? i.reasoningEffort : previous.agent === agent && model === previous.model ? previous.reasoningEffort ?? null : null;
      await this.verifyReasoning(agent, model, reasoningEffort, i.reasoningEffort === undefined && previous.agent === agent && model === previous.model, agyAccount?.bin);
      await this.prepareWorktree(taskId);
      const plan = this.plan(task.planId);
      if (!existsSync(task.worktreePath)) {
        const depsMode = task.depsMode ?? plan.depsMode ?? 'link';
        await createWorktree({ repoPath: plan.repoPath, baseBranch: plan.baseBranch, branch: task.branch, path: task.worktreePath, depsMode });
      }
      const rawAllowedReadDirs = i.allowedReadDirs !== undefined ? i.allowedReadDirs : previous.agent === agent ? previous.allowedReadDirs : undefined;
      const allowedReadDirs = validateAllowedReadDirs(rawAllowedReadDirs);
      validateAgentCommandPolicy(agent, i.commandPolicy, i.allowedCommands, allowedReadDirs);
      await this.available(agent, agyAccount?.bin);
      const original = this.store.listRuns({ taskId })[0];
      if (!original) throw new FleetError('invalid_state', 'Task has no original run');
      const attempt = this.latest(taskId).attempt + 1;
      const switchingAccount = agent === 'agy' && (effectiveAccount ?? 'agy') !== (previous.account ?? 'agy');
      const sessionId = i.resumeSession !== false && previous.agent === agent && !switchingAccount ? previous.sessionId : null;
      const timeoutMin = i.timeoutMin !== undefined ? i.timeoutMin : task.timeoutMin ?? previous.timeoutMin ?? null;
      const retryOnQuota = i.retryOnQuota !== undefined ? Boolean(i.retryOnQuota) : Boolean(previous.retryOnQuota);
      const retryOnCapacity = i.retryOnCapacity !== undefined
        ? Boolean(i.retryOnCapacity)
        : (previous.agent === agent && previous.retryOnCapacity !== undefined
          ? previous.retryOnCapacity
          : (agent === 'agy' ? resolveCapacityConfig(this.config).enabled : undefined));
      const commandPolicy = agent === 'agy'
        ? (i.commandPolicy ?? (previous.agent === 'agy' && previous.commandPolicy && previous.commandPolicy !== 'ask' ? previous.commandPolicy : DEFAULT_AGY_POLICY))
        : (i.commandPolicy ?? (previous.agent === agent ? previous.commandPolicy : 'ask'));
      const run = this.createRun({
        taskId, agent,
        ...(effectiveAccount ? { account: effectiveAccount } : {}),
        model, reasoningEffort, note: i.note, brief: `${original.brief}\n\n## Ghi chú lần thử ${attempt}\n${i.note}`,
        commandPolicy,
        allowedCommands: i.allowedCommands ?? (previous.agent === agent ? previous.allowedCommands : []),
        allowedReadDirs: allowedReadDirs.length > 0 ? allowedReadDirs : undefined,
        sessionId,
        timeoutMin,
        retryOnQuota: retryOnQuota ? true : undefined,
        ...(retryOnCapacity !== undefined ? { retryOnCapacity } : {}),
        baseSessionId: sessionId,
      });
      this.updateTask(taskId, {
        agent,
        account: effectiveAccount,
        status: 'queued',
        finishedAt: null,
        capacityRetryAt: null,
        capacityRetryCount: null,
        capacityMaxRetries: null,
        capacityReason: null,
        ...(i.timeoutMin !== undefined ? { timeoutMin: i.timeoutMin } : {}),
      });
      this.schedule();
      return { ...this.store.getRun(run.id)!, ...(model !== null ? { verified } : {}) };
    });
  }

  stop(taskId: string): Promise<void> {
    return this.withTask(taskId, () => this.stopAttempt(this.task(taskId)));
  }

  takeOver(taskId: string): Promise<void> {
    return this.withTask(taskId, async () => {
      const task = this.task(taskId);
      this.requireState(task, new Set(['running']));
      await this.stopAttempt(task);
      this.finish(this.latest(taskId), { status: 'taken_over' });
    });
  }

  markDone(taskId: string): Promise<void> {
    return this.withTask(taskId, async () => {
      const task = this.task(taskId);
      this.requireState(task, new Set(['taken_over']));
      this.finish(this.latest(taskId), { status: 'done' });
    });
  }

  merge(taskId: string, options: { force?: boolean; allowDirtyUnrelated?: boolean } = {}): Promise<MergeResult> {
    return this.withTask(taskId, async () => {
      this.clearQuotaTimer(taskId);
      this.clearCapacityTimer(taskId);
      await this.prepareWorktree(taskId);
      const task = this.task(taskId);
      // `done` is accepted for tasks written by older servers.
      this.requireState(task, new Set(['review', 'done', 'failed', 'timeout', 'quota']));
      // A failed check, an agent error or a timeout must be acknowledged by a
      // person. The run keeps its true outcome; only the merge gate changes.
      const run = this.latest(taskId);
      const risky = task.status === 'failed' || task.status === 'timeout' || task.status === 'quota' || run.checkPassed === false || run.errorCategory !== null || run.status !== 'done';
      if (risky && options.force !== true) {
        throw new FleetError('invalid_state', 'Task has a failed check or agent error; review the run, then retry or pass --force to merge anyway');
      }
      const plan = this.plan(task.planId);
      // Capture the file list before the merge commit makes the branch diff empty.
      await this.captureFiles(task);
      let commitMessage = `fleet: ${task.title}`;
      const msgFile = path.join(task.worktreePath, '.fleet', 'commit-message.txt');
      try {
        if (existsSync(msgFile)) {
          const raw = stripBom(await readFile(msgFile, 'utf8')).trim();
          if (raw) commitMessage = raw;
          await rm(msgFile, { force: true });
          try {
            const fleetDir = path.join(task.worktreePath, '.fleet');
            if ((await readdir(fleetDir)).length === 0) await rm(fleetDir, { recursive: true, force: true });
          } catch { /* directory already gone */ }
        }
      } catch { /* fallback to default */ }
      await commitAll(task.worktreePath, commitMessage);
      const result = await mergeBranch({
        repoPath: plan.repoPath,
        baseBranch: plan.baseBranch,
        branch: task.branch,
        allowDirtyUnrelated: options.allowDirtyUnrelated === true,
      });
      if (result.ok) {
        this.updateTask(taskId, { status: 'merged' });
        try { await this.remove(task, plan); }
        catch (error) { console.error(`Could not remove worktree for ${taskId}`, error); }
      }
      return result;
    });
  }

  discard(taskId: string): Promise<void> {
    return this.withTask(taskId, async () => {
      this.clearQuotaTimer(taskId);
      this.clearCapacityTimer(taskId);
      await this.prepareWorktree(taskId);
      const task = this.task(taskId);
      if (task.status === 'merged' || task.status === 'discarded') throw new FleetError('invalid_state', `Task is ${task.status}`);
      if (pending(task)) await this.stopAttempt(task);
      // The worktree and its changes are about to be deleted: keep the file list for the job view.
      await this.captureFiles(task);
      await this.remove(task, this.plan(task.planId));
      this.updateTask(taskId, { status: 'discarded', finishedAt: this.task(taskId).finishedAt ?? Date.now(), capacityRetryAt: null });
    });
  }

  async syncMerged(o: { planId?: string; apply: boolean }): Promise<SyncResult[]> {
    this.assertOpen();
    if (o.planId !== undefined) this.plan(o.planId);
    const tasks = this.store
      .listTasks(o.planId !== undefined ? { planId: o.planId } : undefined)
      .filter((task) => task.status === 'review' || task.status === 'done');
    const results: SyncResult[] = [];
    for (const task of tasks) {
      // One broken plan (deleted, repo moved or unreadable) is reported, never fatal.
      let verdict: SyncResult['verdict'];
      let plan: Plan;
      try {
        const found = this.store.getPlan(task.planId);
        if (!found) throw new Error(`plan ${task.planId} not found`);
        plan = found;
        if (!existsSync(plan.repoPath)) throw new Error(`repo not found: ${plan.repoPath} (plan ${plan.id})`);
        verdict = await branchMergedInto({ repoPath: plan.repoPath, branch: task.branch, base: plan.baseBranch });
      } catch (error) {
        results.push({ taskId: task.id, branch: task.branch, verdict: 'error', marked: false, error: error instanceof Error ? error.message : String(error) });
        continue;
      }
      if (!o.apply || (verdict !== 'ancestor' && verdict !== 'equivalent')) {
        results.push({ taskId: task.id, branch: task.branch, verdict, marked: false });
        continue;
      }
      await this.withTask(task.id, async () => {
        const current = this.task(task.id);
        if (current.status !== 'review' && current.status !== 'done') {
          results.push({ taskId: current.id, branch: current.branch, verdict, marked: false });
          return;
        }
        if (existsSync(current.worktreePath)) {
          await this.captureFiles(current);
        }
        this.updateTask(current.id, { status: 'merged', finishedAt: current.finishedAt ?? this.clock.now() });
        results.push({ taskId: current.id, branch: current.branch, verdict, marked: true });
      });
    }
    return results;
  }

  /**
   * Mark tasks whose worktree no longer exists (`worktreeMissingAt`) so file counts and
   * diffs stop scanning them. Fleet DB only: branches and other git data are untouched.
   */
  forgetMissingWorktrees(o: { planId?: string; apply: boolean }): ForgetMissingEntry[] {
    this.assertOpen();
    if (o.planId !== undefined) this.plan(o.planId);
    const skip = new Set<TaskStatus>(['merged', 'discarded', 'running', 'queued', 'waiting_capacity']);
    const now = this.clock.now();
    const entries: ForgetMissingEntry[] = [];
    for (const task of this.store.listTasks(o.planId !== undefined ? { planId: o.planId } : undefined)) {
      if (skip.has(task.status) || existsSync(task.worktreePath)) continue;
      if (task.worktreeMissingAt) {
        entries.push({ taskId: task.id, path: task.worktreePath, action: 'already_marked' });
        continue;
      }
      if (o.apply) this.store.updateTask(task.id, { worktreeMissingAt: now });
      entries.push({ taskId: task.id, path: task.worktreePath, action: o.apply ? 'marked' : 'would_mark' });
    }
    return entries;
  }

  async gcWorktrees(o: { planId?: string; olderThanMin: number; apply: boolean }): Promise<GcEntry[]> {
    this.assertOpen();
    if (o.planId !== undefined) this.plan(o.planId);
    const normPath = (p: string): string => path.win32.resolve(p).replace(/\//g, '\\').replace(/\\+$/, '').toLowerCase();
    const registeredWorktreesByRepo = new Map<string, Set<string>>();
    const getRegisteredWorktrees = async (repoPath: string): Promise<Set<string>> => {
      const cached = registeredWorktreesByRepo.get(repoPath);
      if (cached) return cached;
      const set = new Set<string>();
      const res = await git(repoPath, ['-c', 'core.longpaths=true', 'worktree', 'list', '--porcelain']);
      if (res.code === 0) {
        for (const line of res.stdout.split(/\r?\n/)) {
          if (line.startsWith('worktree ')) {
            const wtPath = line.slice('worktree '.length).trim();
            if (wtPath) set.add(normPath(wtPath));
          }
        }
      }
      registeredWorktreesByRepo.set(repoPath, set);
      return set;
    };
    const hasActiveRun = (taskId: string): boolean =>
      this.store.listRuns({ taskId }).some((r) => r.status === 'queued' || r.status === 'running' || this.active.has(r.id));

    const prunedRepos = new Set<string>();
    const results: GcEntry[] = [];
    const cutoffMs = this.clock.now() - o.olderThanMin * 60_000;
    const tasks = this.store.listTasks(o.planId !== undefined ? { planId: o.planId } : undefined);

    for (const task of tasks) {
      if (pending(task) || hasActiveRun(task.id)) {
        results.push({ taskId: task.id, path: task.worktreePath, action: 'skip_active' });
        continue;
      }
      if (!GC_ELIGIBLE.has(task.status)) continue;
      const finishedAt = task.finishedAt ?? task.createdAt;
      if (finishedAt > cutoffMs) continue;

      const plan = this.plan(task.planId);
      const wt = path.win32.resolve(task.worktreePath);
      const nsWt = process.platform === 'win32' ? path.win32.toNamespacedPath(wt) : wt;
      if (!existsSync(nsWt)) {
        const registered = await getRegisteredWorktrees(plan.repoPath);
        if (registered.has(normPath(wt))) {
          if (o.apply && !prunedRepos.has(plan.repoPath)) {
            await git(plan.repoPath, ['-c', 'core.longpaths=true', 'worktree', 'prune']);
            prunedRepos.add(plan.repoPath);
          }
          results.push({ taskId: task.id, path: task.worktreePath, action: 'pruned' });
        }
        continue;
      }

      const statusRes = await git(wt, ['-c', 'core.longpaths=true', 'status', '--porcelain=v1', '-z', '-uall']);
      if (statusRes.code !== 0) {
        results.push({
          taskId: task.id,
          path: task.worktreePath,
          action: 'failed',
          detail: statusRes.stderr.trim() || 'git status failed',
        });
        continue;
      }
      const dirty = parseStatusZ(statusRes.stdout);
      if (dirty.length > 0) {
        results.push({ taskId: task.id, path: task.worktreePath, action: 'skip_dirty', detail: dirty[0] });
        continue;
      }
      if (!o.apply) {
        results.push({ taskId: task.id, path: task.worktreePath, action: 'would_remove' });
        continue;
      }

      await this.withTask(task.id, async () => {
        const current = this.task(task.id);
        if (pending(current) || hasActiveRun(current.id)) {
          results.push({ taskId: current.id, path: current.worktreePath, action: 'skip_active' });
          return;
        }
        await this.prepareWorktree(current.id);
        if (!current.filesSnapshot) {
          await this.captureFiles(current);
        }
        const removed = await removeWorktree({
          repoPath: plan.repoPath,
          path: current.worktreePath,
          branch: current.branch,
          deleteBranch: false,
        });
        if (removed.leftover !== null) {
          results.push({ taskId: current.id, path: current.worktreePath, action: 'failed', detail: removed.leftover });
        } else {
          results.push({ taskId: current.id, path: current.worktreePath, action: 'removed' });
        }
      });
    }
    return results;
  }

  async probe(o: { repoPath: string; agent: AgentId; account?: string; model?: string; check?: string }): Promise<ProbeResult> {
    this.assertOpen();
    const resolvedRepo = path.win32.resolve(o.repoPath);
    let probePlan = this.store.listPlans().find(
      (p) => p.name === 'fleet-probe' && path.win32.resolve(p.repoPath).toLowerCase() === resolvedRepo.toLowerCase(),
    );
    if (!probePlan) {
      probePlan = await this.createPlan({ name: 'fleet-probe', repoPath: resolvedRepo, depsMode: 'none' });
    }
    const extraCheckCmd = o.check?.trim() ? o.check.trim() : null;
    if (extraCheckCmd !== null && /[\r\n\0]/.test(extraCheckCmd)) throw new FleetError('bad_request', 'Probe check must be a single-line command');
    // The probe also writes an absolute side-channel copy so Fleet learns where the
    // shell really ran even when the relative file lands outside the worktree.
    const nonce = randomUUID();
    const probesDir = path.win32.join(dataDir(), 'probes');
    await mkdir(probesDir, { recursive: true });
    const sideFile = path.win32.join(probesDir, `${nonce}.json`);
    const sideFileJs = sideFile.replaceAll('\\', '/');
    const PROBE_CMD = `node -e "const f=require('fs'),d=JSON.stringify({cwd:process.cwd(),node:process.version,nonce:'${nonce}'});f.mkdirSync('.fleet',{recursive:true});f.writeFileSync('.fleet/probe.json',d);f.writeFileSync('${sideFileJs}',d)"`;
    const PROBE_BRIEF = [
      `Run \`${PROBE_CMD}\` in the current directory.`,
      ...(extraCheckCmd ? [`Then run \`${extraCheckCmd}\` once (it may take a few minutes) and report its exit code. Do not fix anything it reports.`] : []),
      'Then reply `probe done`. Do not edit any other file.',
    ].join(' ');
    const PROBE_CHECK = "node -e \"process.exit(require('fs').existsSync('.fleet/probe.json')?0:1)\"";
    const timeoutMin = extraCheckCmd ? 20 : 5;

    const task = await this.run({
      planId: probePlan.id,
      agent: o.agent,
      ...(o.account !== undefined ? { account: o.account } : {}),
      ...(o.model !== undefined ? { model: o.model } : {}),
      title: `probe: ${o.agent}`,
      brief: PROBE_BRIEF,
      checkCmd: PROBE_CHECK,
      // A real --check (vitest, npm run ...) needs the repo's node_modules like a normal task.
      depsMode: extraCheckCmd ? 'link' : 'none',
      timeoutMin,
      ...(o.agent === 'agy' ? {
        commandPolicy: DEFAULT_AGY_POLICY,
        allowedCommands: [PROBE_CMD, ...(extraCheckCmd ? [extraCheckCmd] : [])],
        allowedReadDirs: [probesDir],
        retryOnCapacity: false,
      } : {}),
    });

    try {
      await this.wait([task.id], timeoutMin * 60_000 + 15_000);
      const norm = (p: string): string => path.win32.resolve(p).replace(/\\+$/, '').toLowerCase();
      const readProbe = async (file: string): Promise<{ cwd: string; nonce?: string } | null> => {
        try {
          if (!existsSync(file)) return null;
          const data = JSON.parse(stripBom(await readFile(file, 'utf8'))) as { cwd?: unknown; nonce?: unknown } | null;
          return data && typeof data.cwd === 'string' ? { cwd: data.cwd, ...(typeof data.nonce === 'string' ? { nonce: data.nonce } : {}) } : null;
        } catch {
          return null;
        }
      };
      const probeFile = path.join(task.worktreePath, '.fleet', 'probe.json');
      const inWorktree = await readProbe(probeFile);
      const side = await readProbe(sideFile);
      await rm(sideFile, { force: true }).catch(() => {});
      const actualCwd = side?.cwd ?? inWorktree?.cwd ?? null;
      const commandRan = actualCwd !== null;
      const cwdMatches = actualCwd !== null && norm(actualCwd) === norm(task.worktreePath) && inWorktree !== null;

      // Remove our own probe file when the shell wrote it somewhere else (e.g. C:\.fleet).
      let strayFileRemoved: string | null = null;
      if (actualCwd !== null && norm(actualCwd) !== norm(task.worktreePath)) {
        const strayFile = path.win32.join(actualCwd, '.fleet', 'probe.json');
        const stray = await readProbe(strayFile);
        if (stray?.nonce === nonce) {
          await rm(strayFile, { force: true }).catch(() => {});
          await rmdir(path.win32.dirname(strayFile)).catch(() => {}); // only if now empty
          if (!existsSync(strayFile)) strayFileRemoved = strayFile;
        }
      }

      const latestRun = this.store.latestRun(task.id) ?? null;
      const events = latestRun ? this.store.readEvents(latestRun.id).map((s) => s.event) : [];
      const deniedCommands = deniedCommandsIn(events);
      let extraCheck: ProbeResult['extraCheck'] = null;
      if (extraCheckCmd) {
        const ran = [...events].reverse().find((e): e is Extract<FleetEvent, { kind: 'command' }> =>
          e.kind === 'command' && e.cmd.trim().endsWith(extraCheckCmd));
        extraCheck = ran
          ? { cmd: extraCheckCmd, ran: true, exitCode: ran.exitCode ?? null, output: (ran.output ?? '').slice(-4_000) }
          : { cmd: extraCheckCmd, ran: false, exitCode: null, output: '' };
      }
      const checkPassed = latestRun?.checkPassed ?? null;
      const reportedModel = latestRun?.reportedModel ?? null;
      const ok = commandRan && cwdMatches && checkPassed === true && latestRun?.status === 'done' && !latestRun.errorCategory
        && (extraCheck === null || extraCheck.ran);
      const diag = runDiagnostic(latestRun);
      const deniedText = deniedCommands.length ? `; denied: ${deniedCommands.join(' | ')}` : '';
      let detail: string;
      if (!commandRan) {
        const probeDenied = deniedCommands.find((c) => c.includes(nonce));
        detail = probeDenied
          ? `probe command was denied by the allow-list: ${probeDenied}`
          : `probe did not produce .fleet/probe.json${diag ? ` (${diag})` : ''}`;
      } else if (!cwdMatches) {
        const hint = o.agent === 'agy' && o.account && o.account !== 'agy' && worktreeInUserProfile(task.worktreePath) ? ` — ${WORKTREE_IN_PROFILE_HINT}` : '';
        detail = `cwd mismatch: expected ${task.worktreePath}, agent shell ran in ${actualCwd}${strayFileRemoved ? ` (removed stray ${strayFileRemoved})` : ''}${hint}`;
      } else if (extraCheck && !extraCheck.ran) {
        detail = `probe ok but --check did not run: ${extraCheck.cmd}`;
      } else if (ok) {
        detail = `probe ok (${task.worktreePath})${extraCheck ? `; check exit=${extraCheck.exitCode ?? 'unknown'}` : ''}`;
      } else {
        detail = diag ?? `probe failed (status=${latestRun?.status ?? 'unknown'}, checkPassed=${String(checkPassed)})`;
      }
      return {
        taskId: task.id,
        ok,
        cwdMatches,
        commandRan,
        checkPassed,
        reportedModel,
        detail: detail + deniedText,
        actualCwd,
        deniedCommands,
        extraCheck,
        strayFileRemoved,
      };
    } finally {
      await rm(sideFile, { force: true }).catch(() => {});
      const latestTask = this.store.getTask(task.id);
      if (latestTask && latestTask.status !== 'discarded' && latestTask.status !== 'merged') {
        await this.discard(task.id).catch(() => {});
      }
    }
  }

  async wait(ids: string[], timeoutMs: number, options?: { any?: boolean }): Promise<TaskResult[]> {
    ids.forEach((id) => this.task(id));
    await new Promise<void>((resolve) => {
      let timer: ReturnType<typeof setTimeout> | undefined;
      const complete = () => {
        this.waitClosers.delete(complete);
        off();
        clearTimeout(timer);
        resolve();
      };
      const check = () => {
        if (options?.any ? ids.some((id) => !pending(this.task(id))) : ids.every((id) => !pending(this.task(id)))) {
          complete();
        }
      };
      this.waitClosers.add(complete);
      const off = this.bus.on((message) => { if (message.type === 'task') check(); });
      timer = setTimeout(complete, Math.max(0, timeoutMs));
      if (this.closed) complete();
      else check();
    });
    if (this.closed) {
      return ids.map((id) => ({ task: this.task(id), run: this.store.latestRun(id) ?? null, files: [] }));
    }
    const results = await Promise.all(ids.map((id) => this.result(id)));
    if (options?.any) {
      const finished = results.filter((r) => !pending(r.task));
      if (finished.length > 0) return finished;
    }
    return results;
  }

  async result(taskId: string): Promise<TaskResult> {
    const task = this.task(taskId);
    const run = this.store.latestRun(taskId) ?? null;
    const files = task.status === 'merged' || task.status === 'discarded'
      // Only the file list is returned: never build (and drop) a full patch on every poll.
      ? (task.filesSnapshot ?? []) : (await diffWorktree(task.worktreePath, this.plan(task.planId).baseBranch, { includePatch: false })).files;
    return { task, run, files };
  }

  recover(): void {
    this.assertOpen();
    for (const run of this.store.listRuns({ status: 'running' })) {
      if (this.active.has(run.id)) continue;
      // Nobody reads an orphan's output after a restart, so a live one is killed too, but only if the
      // pid still belongs to the agent's executable: Windows reuses pids after a reboot.
      if (run.pid !== null && isAlive(run.pid) && this.ownsPid(run)) void killTree(run.pid).catch(() => {});
      // The agent's stdout went to the previous server process through a pipe, so its
      // stream cannot be re-attached. Say so, to tell this apart from an agent failure.
      this.event(run, { kind: 'error', category: 'server_restart', text: SERVER_RESTART_TEXT });
      this.finish(run, { status: 'interrupted', errorCategory: 'server_restart' });
    }
    for (const waiting of this.store.listTasks({ status: 'waiting_capacity' })) {
      this.armCapacityTimer(waiting.id, waiting.capacityRetryAt);
    }
    this.schedule();
  }

  async close(): Promise<void> {
    this.closed = true;
    for (const closeWait of [...this.waitClosers]) closeWait();
    for (const timer of this.quotaTimers.values()) clearTimeout(timer);
    this.quotaTimers.clear();
    for (const timer of this.capacityTimers.values()) this.clock.clearTimeout(timer);
    this.capacityTimers.clear();
    this.clearScheduleWakeTimer();
    const attempts = [...this.active.values()];
    for (const attempt of attempts) attempt.controller.abort();
    await Promise.all(attempts.map((attempt) => attempt.done));
  }

  private schedule(): void {
    if (this.closed) return;
    this.clearScheduleWakeTimer();
    const capCfg = resolveCapacityConfig(this.config);
    const now = this.clock.now();
    let nextWakeAt: number | null = null;
    // Store insertion order is the durable FIFO queue, including after restart.
    const busy = this.store.listRuns().filter((run) => run.status === 'running' || this.active.has(run.id));
    let total = busy.length;
    const slotKey = (run: Run): string => (run.agent === 'agy' ? `agy:${run.account ?? 'agy'}` : run.agent);
    const counts = new Map<string, number>();
    for (const run of busy) counts.set(slotKey(run), (counts.get(slotKey(run)) ?? 0) + 1);
    for (const run of this.store.listRuns({ status: 'queued' })) {
      if (total >= this.config.maxParallelTotal) break;
      if (this.active.has(run.id)) continue;
      const task = this.task(run.taskId);
      if (task.status !== 'queued' || this.latest(task.id).id !== run.id) continue;
      const cfg = getAdapterConfig(run.agent, this.config);
      const key = slotKey(run);
      if ((counts.get(key) ?? 0) >= cfg.maxParallel) continue;
      if (run.agent === 'agy') {
        const modelKey = this.agyModelKey(run.model);
        const lastLaunch = this.agyLastLaunchByModel.get(modelKey);
        const staggerUntil = lastLaunch !== undefined ? lastLaunch + capCfg.minLaunchGapMs : -Infinity;
        const cooldownUntil = this.agyCooldownUntilByModel.get(modelKey) ?? 0;
        const blockedUntil = Math.max(staggerUntil, cooldownUntil);
        if (blockedUntil > now) {
          if (nextWakeAt === null || blockedUntil < nextWakeAt) nextWakeAt = blockedUntil;
          continue;
        }
        this.agyLastLaunchByModel.set(modelKey, now);
      }
      const attempt: ActiveAttempt = { controller: new AbortController(), done: Promise.resolve() };
      this.active.set(run.id, attempt);
      // Deferring to a microtask ensures the reservation has its completion
      // promise before runner callbacks can emit bus messages.
      attempt.done = Promise.resolve().then(() => this.execute(run, task, attempt.controller.signal)).catch((error: unknown) => {
        console.error(`Run ${run.id} failed unexpectedly: ${error instanceof Error ? error.message : String(error)}`);
      }).finally(() => {
        this.active.delete(run.id);
        this.schedule();
      });
      total++;
      counts.set(key, (counts.get(key) ?? 0) + 1);
    }
    if (nextWakeAt !== null) {
      this.scheduleWakeTimer = this.clock.setTimeout(() => {
        this.scheduleWakeTimer = null;
        this.schedule();
      }, Math.max(0, nextWakeAt - now));
    }
  }

  private async execute(run: Run, task: Task, signal: AbortSignal): Promise<void> {
    const effectiveTimeoutMin = run.timeoutMin ?? this.config.timeouts.totalMin;
    const cfg = getAdapterConfig(run.agent, this.config);
    let effectiveBin = cfg.bin;
    const recorder = createUsageRecorder(this.store, { runId: run.id, taskId: task.id, agent: run.agent, selectedModel: run.model }, row => {
      this.bus.emit({ type: 'modelUsage', taskId: task.id, row });
    });
    const codexBefore = this.codexSnapshot && Date.now() - this.codexSnapshot.at < 15 * 60_000 ? this.codexSnapshot : null;
    let before: Promise<{ at: number; windows: QuotaWindow[] } | null> = Promise.resolve(null);
    let beforeState: WorktreeStateSnapshot | null = null;
    let outcome: RunOutcome;
    const observedEvents: FleetEvent[] = [];
    try {
      const agyAccount = run.agent === 'agy' ? resolveAgyAccount(run.account, this.config) : null;
      effectiveBin = agyAccount ? agyAccount.bin : cfg.bin;
      if (!effectiveBin) throw new FleetError('agent_unavailable', `Agent ${run.agent} has no executable`);
      const plan = this.store.getPlan(task.planId)!;
      const [, initialWorktreeState] = await Promise.all([
        agyAccount
          ? ensureAgyDirectoriesAcl(agyAccount.windowsUser, [plan.repoPath, task.worktreePath, ...(run.allowedReadDirs ?? [])])
          : Promise.resolve(),
        run.agent === 'agy'
          ? snapshotWorktreeState(task.worktreePath)
          : Promise.resolve(null),
      ]);
      beforeState = initialWorktreeState;
      const args = applyReasoningArg(run.agent, applyModelArg(cfg.extraArgs, run.model), run.reasoningEffort, run.model);
      const effectivePolicy = run.agent === 'agy' ? (run.commandPolicy ?? DEFAULT_AGY_POLICY) : run.commandPolicy;
      const approval = run.agent === 'agy'
        ? agyCommandArgs(args, { ...run, commandPolicy: effectivePolicy }, task.checkCmd, task.worktreePath, plan.repoPath, run.allowedReadDirs)
        : run.agent === 'dsh'
          ? dshCommandArgs(args, run)
          : { args, rules: [] };
      if (run.model !== null) this.event(run, { kind: 'model', model: run.model, source: 'selected' });
      if (run.agent === 'agy' && effectivePolicy === 'check-only'
        && !task.checkCmd?.trim() && !(run.allowedCommands ?? []).some(cmd => Boolean(cmd?.trim()))) {
        this.event(run, {
          kind: 'warning',
          code: 'no_commands_allowed',
          text: 'AGY check-only policy has no commands allowed (pass --check or --allow-command if shell execution is needed)',
        });
      }
      if (agyAccount && !agyAccount.isPrimary && worktreeInUserProfile(task.worktreePath)) {
        this.event(run, { kind: 'warning', code: 'worktree_in_profile', text: WORKTREE_IN_PROFILE_HINT });
      }
      if (approval.rules.length > 0) {
        this.event(run, {
          kind: 'tool',
          name: 'command_permissions',
          detail: `${run.agent === 'dsh' ? 'DSH' : 'AGY'} ${effectivePolicy}: ${approval.rules.join(', ')} (session only)`,
        });
      }
      const dshSandboxGuidance = run.agent === 'dsh' && !hasDshFullAccess(approval.args)
        ? ' Windows workspace-write sandbox (escalation disabled): edit inside the worktree via file tools; linked worktree .git/ sits outside and Node/Vite named pipes (e.g. vitest) fail with spawn EPERM — do not run git add/commit or vitest here, write your commit message to .fleet/commit-message.txt (UTF-8), and Fleet will commit and run the check command outside the sandbox when done.'
        : '';
      const agyShellGuidance = run.agent === 'agy' && effectivePolicy !== 'ask'
        ? ` Shell: run_command may start outside this worktree (e.g. C:\\), so begin EVERY run_command with \`${agyCwdPrefix(task.worktreePath)}\` followed by the command. Headless mode cannot approve new commands: anything outside the allow-list is auto-denied, so do not retry a denied command — continue with file tools and allowed commands.`
        : '';
      const withBudget = (text: string) => run.agent === 'fake' ? text
        : `Time budget: at most ${effectiveTimeoutMin} minutes for this attempt.${dshSandboxGuidance}${agyShellGuidance}\n\n${text}`;
      const spawnBin = effectiveBin;
      outcome = await runAttempt({
        adapter: this.adapters(run.agent), bin: spawnBin, extraArgs: approval.args,
        brief: withBudget(run.brief), briefFile: files.brief(run.id), cwd: task.worktreePath, checkCmd: task.checkCmd,
        timeouts: {
          totalMs: effectiveTimeoutMin * 60_000, idleMs: this.config.timeouts.idleMin * 60_000,
          networkMs: (this.config.timeouts.networkMin ?? DEFAULT_NETWORK_MIN) * 60_000,
        },
        signal,
        sessionId: run.sessionId,
        prompt: withBudget(run.sessionId && run.note && run.agent !== 'fake' ? run.note : run.brief),
        onEvent: (event) => {
          // The runner sees the injected flag as configured; selection was already recorded above.
          if (run.model !== null && event.kind === 'model' && event.source === 'configured') return;
          observedEvents.push(event);
          const stored = this.event(run, event);
          recorder.record(event, stored.ts);
        },
        onSpawn: (pid) => {
          this.updateRun(run.id, { pid, startedAt: Date.now(), status: 'running' });
          this.updateTask(task.id, { status: 'running', finishedAt: null });
          if (run.agent === 'agy' && spawnBin) {
            before = this.quotaSnapshot(run, spawnBin).catch(() => null);
          }
        },
      });
    } catch (error) {
      this.event(run, { kind: 'error', category: 'system', text: String(error) });
      outcome = { status: 'failed', errorCategory: 'system', exitCode: null, finalMessage: null, sessionId: null, inputTokens: null, outputTokens: null, costUsd: null, checkPassed: null };
    }
    const endedAt = Date.now();
    recorder.finalize();

    const reportedModel = reportedConcreteModel(observedEvents, run.model) ?? recorder.observedReportedModels[0] ?? null;
    const summary = modelDisplaySummary({ model: run.model, reportedModel });
    if (summary.mismatch) {
      this.event(run, { kind: 'warning', code: 'model_mismatch', text: `Model yêu cầu là ${summary.requested}, nhưng CLI chạy thực tế bằng ${summary.actual}` });
    }

    let branchWarning: string | null = null;
    let wipCommitted = false;
    const isCapacityFailure = !signal.aborted
      && outcome.status === 'failed'
      && outcome.errorCategory === 'capacity';

    let afterState: WorktreeStateSnapshot | null = null;
    if (isCapacityFailure) {
      afterState = await snapshotWorktreeState(task.worktreePath);
    } else if (!signal.aborted && (outcome.status as string) !== 'taken_over' && outcome.status !== 'interrupted' && existsSync(task.worktreePath)) {
      try {
        const plan = this.plan(task.planId);
        const rec = await reconcileWorktreeOnFinish({
          repoPath: plan.repoPath,
          worktreePath: task.worktreePath,
          baseBranch: plan.baseBranch,
          expectedBranch: task.branch,
          wipOnTimeout: outcome.status === 'timeout',
          fallbackMessage: `fleet: ${task.title}`,
        });
        if (!rec.reconciled && rec.actualBranch && rec.actualBranch !== task.branch) {
          this.updateTask(task.id, { actualBranch: rec.actualBranch });
        } else if (rec.reconciled && task.actualBranch) {
          this.updateTask(task.id, { actualBranch: null });
        }
        if (rec.warning) {
          branchWarning = rec.warning;
          this.event(run, { kind: 'warning', code: 'branch_mismatch', text: rec.warning });
        }
        if (outcome.status === 'timeout' && rec.commitCreated) {
          wipCommitted = true;
        }
      } catch (recError) {
        console.error(`reconcileWorktreeOnFinish failed for task ${task.id}:`, recError);
      }
    }

    const sample = !signal.aborted && (outcome.status === 'done' || outcome.status === 'failed') && !isCapacityFailure;
    if (signal.aborted) outcome = { ...outcome, status: 'interrupted' };
    // A store failure here (for example a corrupt database) must not become an unhandled rejection.
    try {
      this.finishCapacityOrNormal(run, task, outcome, {
        endedAt,
        reportedModel,
        branchWarning,
        wipCommitted,
        isCapacityFailure,
        beforeState,
        afterState,
      });
    }
    catch (error) { console.error(`Could not record the outcome of run ${run.id}: ${error instanceof Error ? error.message : String(error)}`); }
    // Sampling may open a PTY for several seconds; it runs after the run is finished so it never
    // holds a parallel slot or delays the task status.
    if (sample && effectiveBin) {
      const finished = { ...this.store.getRun(run.id)!, sessionId: outcome.sessionId, endedAt };
      const sampleBin = effectiveBin;
      this.pendingSamples.add((async () => {
        await this.sampleQuota(finished, sampleBin, run.agent === 'codex' ? codexBefore : await before, signal);
      })().catch(() => undefined));
    }
  }

  /** Resolves when quota sampling started by finished runs has settled (tests and shutdown). */
  async settleQuotaSamples(): Promise<void> {
    while (this.pendingSamples.size) {
      const batch = [...this.pendingSamples];
      this.pendingSamples.clear();
      await Promise.all(batch);
    }
  }

  private async quotaSnapshot(run: Run, bin: string, options: { fresh?: boolean } = {}): Promise<{ at: number; windows: QuotaWindow[] } | null> {
    const at = Date.now();
    try {
      const windows = run.agent === 'agy'
        ? await agyQuotaSnapshot(bin, at, { fresh: options.fresh })
        : buildDashboardCheck('codex', true, [await codexStatus(bin)], at).quotaWindows ?? [];
      if (!windows.length) {
        console.warn(`Quota snapshot unavailable for run ${run.id}; skipping quota sample`);
        return null;
      }
      return { at, windows };
    } catch {
      // Do not log probe errors: CLI output can contain account credentials.
      console.warn(`Quota snapshot failed for run ${run.id}; skipping quota sample`);
      return null;
    }
  }

  private async sampleQuota(run: Run, bin: string, before: { at: number; windows: QuotaWindow[] } | null, signal: AbortSignal): Promise<void> {
    if ((run.agent !== 'codex' && run.agent !== 'agy') || run.startedAt === null || signal.aborted) return;
    try {
      let windows: QuotaWindowInput[] = [];
      const endedAt = run.endedAt!;
      const rollout = run.agent === 'codex' && run.sessionId ? readCodexRollout(run.sessionId) : null;
      if (rollout !== null) {
        const mergedRollout = mergeCodexBeforeWithRollout(before, rollout);
        windows = mergedRollout.map(window => ({ ...window, group: 'Codex' }));
        const observed: QuotaWindow[] = rollout.map((w) => ({
          group: 'Codex',
          window: w.window,
          remainingPct: Math.max(0, 100 - w.afterUsedPct),
          unit: 'percent',
          resetAt: w.resetAt ? new Date(w.resetAt).toISOString() : null,
        }));
        this.codexSnapshot = { at: endedAt, windows: observed };
        this.onQuotaObserved?.('codex', observed, endedAt);
      } else {
        const after = await this.quotaSnapshot(run, bin, { fresh: true });
        if (after) {
          this.onQuotaObserved?.(run.agent, after.windows, after.at, run.agent === 'agy' ? (run.account ?? 'agy') : undefined);
          if (run.agent === 'codex') this.codexSnapshot = after;
        }
        // A first fallback has no baseline. Keep its snapshot for the next run,
        // but never manufacture a quota change from a single observation.
        if (!before || !after) return;
        for (const end of after.windows) {
          if (end.window !== '5h' && end.window !== 'week') continue;
          const start = before.windows.find(window => window.group === end.group && window.window === end.window);
          if (start?.remainingPct === null || start?.remainingPct === undefined || end.remainingPct === null) continue;
          const resetAt = Date.parse(start.resetAt ?? end.resetAt ?? '');
          windows.push({ group: end.group, window: end.window, beforeUsedPct: 100 - start.remainingPct, afterUsedPct: 100 - end.remainingPct,
            beforeAt: before.at, afterAt: after.at, resetAt: Number.isFinite(resetAt) ? resetAt : null });
        }
      }
      if (signal.aborted || run.startedAt === null) return;
      const tokensOf = (id: string) => this.store.listModelUsage({ runId: id }).reduce((sum, row) => sum + (row.inputTokens ?? 0) + (row.outputTokens ?? 0), 0);
      const overlappingTokens = this.store.listRuns().filter(other => other.id !== run.id && other.agent === run.agent
        && (run.agent !== 'agy' || (other.account ?? 'agy') === (run.account ?? 'agy')) && other.startedAt !== null
        && other.startedAt <= endedAt && (other.endedAt ?? endedAt) >= run.startedAt!).reduce((sum, other) => sum + tokensOf(other.id), 0);
      const rows = this.store.listModelUsage({ runId: run.id });
      const history = this.store.listQuotaSamples({ agent: run.agent, sinceMs: endedAt - 30 * 86_400_000 });
      for (const row of rows) {
        const tokens = (row.inputTokens ?? 0) + (row.outputTokens ?? 0);
        if (tokens <= 0) continue;
        const group = agyQuotaGroup(row.model);
        let modelWindows = run.agent === 'agy' ? windows.filter(window => window.group === group || window.group === row.model) : windows;
        if (run.agent === 'agy' && modelWindows.length === 0 && group === 'GEMINI 4 ARGON') {
          modelWindows = windows.filter(window => window.group === 'GEMINI MODELS');
        }
        const sameGroupTokens = rows.filter(other => other.model !== row.model && (run.agent === 'codex' || agyQuotaGroup(other.model) === group))
          .reduce((sum, other) => sum + (other.inputTokens ?? 0) + (other.outputTokens ?? 0), 0);
        for (const sample of buildQuotaSamples({ runId: run.id, agent: run.agent, model: row.model, tokens,
          startedAt: run.startedAt, endedAt, overlappingTokens: overlappingTokens + sameGroupTokens, windows: modelWindows, history })) this.store.addQuotaSample(sample);
      }
    } catch {
      console.warn(`Quota sampling failed for run ${run.id}; skipping quota sample`);
    }
  }

  private async stopAttempt(task: Task): Promise<void> {
    this.clearQuotaTimer(task.id);
    this.clearCapacityTimer(task.id);
    this.requireState(task, new Set(['queued', 'running', 'waiting_capacity']));
    if (task.status === 'waiting_capacity') {
      const endedAt = Date.now();
      this.updateTask(task.id, { status: 'interrupted', finishedAt: endedAt, capacityRetryAt: null });
      return;
    }
    const run = this.latest(task.id);
    const attempt = this.active.get(run.id);
    if (attempt) {
      attempt.controller.abort();
      await attempt.done;
    } else {
      if (run.status === 'running' && run.pid !== null && isAlive(run.pid)) await killTree(run.pid);
      this.finish(run, { status: 'interrupted' });
      this.schedule();
    }
  }

  private finishCapacityOrNormal(
    run: Run,
    task: Task,
    outcome: RunOutcome,
    ctx: {
      endedAt: number;
      reportedModel: string | null;
      branchWarning: string | null;
      wipCommitted: boolean;
      isCapacityFailure: boolean;
      beforeState: WorktreeStateSnapshot | null;
      afterState: WorktreeStateSnapshot | null;
    },
  ): void {
    const currentRun = this.store.getRun(run.id) ?? run;
    if (!ctx.isCapacityFailure) {
      this.finish(currentRun, {
        ...outcome,
        endedAt: ctx.endedAt,
        reportedModel: ctx.reportedModel,
        ...(ctx.branchWarning ? { branchWarning: ctx.branchWarning } : {}),
        ...(ctx.wipCommitted ? { wipCommitted: true } : {}),
        quotaResetAt: outcome.quotaResetAt ?? null,
        quotaResetText: outcome.quotaResetText ?? null,
      });
      return;
    }

    const capCfg = resolveCapacityConfig(this.config);
    if (currentRun.agent === 'agy' && capCfg.modelCooldownMs > 0) {
      const modelKey = this.agyModelKey(currentRun.model);
      const until = this.clock.now() + capCfg.modelCooldownMs;
      const prev = this.agyCooldownUntilByModel.get(modelKey) ?? 0;
      if (until > prev) this.agyCooldownUntilByModel.set(modelKey, until);
      this.schedule();
    }

    const currentTask = this.store.getTask(task.id) ?? task;
    const retryOnCapacityEnabled = currentRun.retryOnCapacity !== undefined
      ? currentRun.retryOnCapacity
      : (currentRun.agent === 'agy' && capCfg.enabled);
    const modelUsageTokens = this.store.listModelUsage({ runId: currentRun.id })
      .reduce((sum, row) => sum + (row.inputTokens ?? 0) + (row.outputTokens ?? 0), 0);
    const totalTokens = (outcome.inputTokens ?? 0) + (outcome.outputTokens ?? 0) + modelUsageTokens;
    const zeroTokens = totalTokens === 0;
    const cleanWorktree = isSameWorktreeState(ctx.beforeState, ctx.afterState);
    const nextCount = (currentTask.capacityRetryCount ?? 0) + 1;
    const canRetry = retryOnCapacityEnabled
      && zeroTokens
      && cleanWorktree
      && nextCount <= capCfg.maxRetries
      && !this.closed;

    const updatedRun = this.updateRun(currentRun.id, {
      ...outcome,
      endedAt: ctx.endedAt,
      durationMs: currentRun.startedAt === null ? null : ctx.endedAt - currentRun.startedAt,
      reportedModel: ctx.reportedModel,
      quotaResetAt: outcome.quotaResetAt ?? null,
      quotaResetText: outcome.quotaResetText ?? null,
    });

    if (this.latest(currentTask.id).id === currentRun.id && currentTask.status !== 'merged' && currentTask.status !== 'discarded') {
      if (canRetry) {
        const baseDelay = capCfg.retryDelaysMs[Math.min(nextCount - 1, capCfg.retryDelaysMs.length - 1)] ?? 600_000;
        const r = Math.max(0, Math.min(1, this.random()));
        const delayMs = Math.round(baseDelay * (1 + r * capCfg.jitterRatio));
        const retryAt = this.clock.now() + delayMs;
        const reason = `Model tạm hết chỗ trên máy chủ (503). Tự động thử lại lần ${nextCount}/${capCfg.maxRetries} (có thể đổi tài khoản hoặc model nếu cần).`;
        this.updateTask(currentTask.id, {
          status: 'waiting_capacity',
          finishedAt: null,
          capacityRetryAt: retryAt,
          capacityRetryCount: nextCount,
          capacityMaxRetries: capCfg.maxRetries,
          capacityReason: reason,
        });
        this.event(currentRun, { kind: 'status', status: updatedRun.status });
        this.clearCapacityTimer(currentTask.id);
        this.armCapacityTimer(currentTask.id, retryAt);
        return;
      }

      const reason = !retryOnCapacityEnabled
        ? 'Model tạm hết chỗ trên máy chủ (503). Tự động thử lại đang tắt; hãy thử lại thủ công hoặc đổi tài khoản / model.'
        : (!zeroTokens || !cleanWorktree)
          ? 'Model tạm hết chỗ trên máy chủ (503) sau khi đã có tiến triển hoặc thay đổi trong worktree, nên không tự chạy lại. Hãy dùng continue/retry hoặc đổi tài khoản / model.'
          : `Đã thử lại ${capCfg.maxRetries}/${capCfg.maxRetries} lần nhưng model vẫn hết chỗ (503). Hãy thử đổi tài khoản hoặc model khác.`;
      this.updateTask(currentTask.id, {
        status: 'failed',
        finishedAt: ctx.endedAt,
        capacityRetryAt: null,
        capacityReason: reason,
      });
    }
    this.event(currentRun, { kind: 'status', status: updatedRun.status });
  }

  private finish(run: Run, patch: Partial<Run> & Pick<Run, 'status'>): void {
    const endedAt = patch.endedAt ?? Date.now();
    const updated = this.updateRun(run.id, { ...patch, endedAt, durationMs: run.startedAt === null ? null : endedAt - run.startedAt });
    const task = this.task(run.taskId);
    let status: TaskStatus = task.status;
    if (this.latest(task.id).id === run.id && task.status !== 'merged' && task.status !== 'discarded') {
      // A listener reviews every finished result, including a failed check or a
      // timeout. A newer queued run is not touched: `latest` is that new run.
      status = updated.status === 'done'
        ? 'review'
        : updated.status === 'timeout'
          ? 'timeout'
          : updated.status === 'failed' && updated.errorCategory === 'quota'
            ? 'quota'
            : updated.status;
      this.updateTask(task.id, {
        status,
        finishedAt: endedAt,
        ...(updated.status === 'done'
          ? { capacityRetryAt: null, capacityRetryCount: null, capacityMaxRetries: null, capacityReason: null }
          : {}),
      });
    }
    this.event(run, { kind: 'status', status: updated.status });

    if (
      status === 'quota' &&
      updated.retryOnQuota &&
      typeof updated.quotaResetAt === 'number' &&
      Number.isFinite(updated.quotaResetAt) &&
      !this.closed
    ) {
      const now = Date.now();
      if (updated.quotaResetAt <= now + 12 * 3_600_000) {
        const delay = Math.max(50, Math.min(updated.quotaResetAt - now + 1_000, 12 * 3_600_000));
        this.clearQuotaTimer(task.id);
        const timer = setTimeout(() => {
          this.quotaTimers.delete(task.id);
          if (!this.closed && this.store.getTask(task.id)?.status === 'quota') {
            void this.retry(task.id, { note: 'Tự động chạy lại sau khi reset hạn mức' }).catch((err) => {
              console.error(`Auto-retry for task ${task.id} failed:`, err);
            });
          }
        }, delay);
        this.quotaTimers.set(task.id, timer);
      }
    }
  }

  private event(run: Run, event: FleetEvent) {
    const stored = this.store.appendEvent(run.id, event);
    this.bus.emit({ type: 'event', taskId: run.taskId, stored });
    return stored;
  }

  private createRun(input: Pick<Run, 'taskId' | 'agent' | 'brief' | 'note' | 'commandPolicy' | 'allowedCommands'> & {
    account?: string | null;
    sessionId?: string | null;
    model?: string | null;
    reasoningEffort?: string | null;
    allowedReadDirs?: string[];
    timeoutMin?: number | null;
    retryOnQuota?: boolean;
    retryOnCapacity?: boolean;
    baseSessionId?: string | null;
  }): Run {
    const run = this.store.createRun(input);
    this.bus.emit({ type: 'run', run });
    return run;
  }

  private updateTask(id: string, patch: Partial<Task>): Task {
    const task = this.store.updateTask(id, patch);
    this.bus.emit({ type: 'task', task });
    return task;
  }

  private updateRun(id: string, patch: Partial<Run>): Run {
    const run = this.store.updateRun(id, patch);
    this.bus.emit({ type: 'run', run });
    return run;
  }

  private task(id: string): Task {
    const task = this.store.getTask(id);
    if (!task) throw new FleetError('not_found', `Task not found: ${id}`);
    return task;
  }

  private plan(id: string): Plan {
    const plan = this.store.getPlan(id);
    if (!plan) throw new FleetError('not_found', `Plan not found: ${id}`);
    return plan;
  }

  private latest(taskId: string): Run {
    const run = this.store.latestRun(taskId);
    if (!run) throw new FleetError('invalid_state', 'Task has no run');
    return run;
  }

  private assertModelId(model: string | undefined): void {
    if (model !== undefined && !isValidModelId(model)) throw new FleetError('bad_request', 'Invalid model id');
  }

  private async verifyModel(agent: AgentId, model: string | null, inherited = false, binOverride?: string | null): Promise<boolean> {
    if (model === null || agent === 'fake') return false;
    const bin = binOverride !== undefined ? (binOverride ?? '') : (getAdapterConfig(agent, this.config).bin ?? '');
    const list = await listAgentModels(agent, bin);
    const route = agent === 'dsh' || agent === 'opencode' ? model.split('#')[0] : model;
    const verified = list.verified && list.ids.some(row => row.id === route || row.id === model);
    if (list.verified && !verified && !inherited) throw new FleetError('bad_request', 'Model is not in the verified list');
    return verified;
  }

  private async verifyReasoning(agent: AgentId, model: string | null, effort: string | null | undefined, inherited = false, binOverride?: string | null): Promise<void> {
    if (effort == null) return;
    if (!isReasoningLevel(effort)) throw new FleetError('bad_request', 'Invalid thinking level');
    const cfg = getAdapterConfig(agent, this.config);
    const bin = binOverride !== undefined ? (binOverride ?? '') : (cfg.bin ?? '');
    const selected = model ?? configuredModel(cfg.extraArgs) ?? (agent === 'codex' ? await codexDefaultModel() : agent === 'dsh' ? await dshDefaultModel(bin) : null);
    const options = await reasoningOptions(agent, bin, selected);
    if (inherited && !options.levels.length) return;
    if (!options.levels.includes(effort)) throw new FleetError('bad_request', 'Thinking level is not supported by the selected model');
  }

  private async available(id: AgentId, binOverride?: string | null): Promise<AgentAdapter> {
    const cfg = getAdapterConfig(id, this.config);
    const bin = binOverride !== undefined ? binOverride : cfg.bin;
    if (!bin) throw new FleetError('agent_unavailable', `Agent ${id} has no executable`);
    const adapter = this.adapters(id);
    const detected = await adapter.detect({ ...cfg, bin });
    if (!detected.ok) throw new FleetError('agent_unavailable', detected.reason ?? `Agent ${id} is unavailable`);
    return adapter;
  }

  private ownsPid(run: Run): boolean {
    let bin: string | null = getAdapterConfig(run.agent, this.config).bin;
    if (run.agent === 'agy') {
      try { bin = resolveAgyAccount(run.account, this.config).bin; }
      catch { return false; }
    }
    const image = processImage(run.pid!);
    return bin !== null && (image === path.win32.basename(bin).toLowerCase()
      || (run.agent === 'dsh' && image === path.win32.basename(process.execPath).toLowerCase()));
  }

  private requireState(task: Task, allowed: ReadonlySet<string>): void {
    if (!allowed.has(task.status)) throw new FleetError('invalid_state', `Task ${task.id} is ${task.status}`);
  }

  private assertOpen(): void {
    if (this.closed) throw new FleetError('invalid_state', 'Task service is closed');
  }

  private async remove(task: Task, plan: Plan): Promise<void> {
    await removeWorktree({ repoPath: plan.repoPath, path: task.worktreePath, branch: task.branch, deleteBranch: true });
  }

  /**
   * Saves the worktree diff on the task before merge/discard removes it, so a
   * finished job still lists its changed files. A failed capture must never
   * block the merge or discard: it is logged and the action continues.
   */
  private async captureFiles(task: Task): Promise<void> {
    try {
      const { files } = await diffWorktree(task.worktreePath, this.plan(task.planId).baseBranch, { includePatch: false });
      this.updateTask(task.id, { filesSnapshot: files, filesSnapshotAt: Date.now() });
    } catch (error) {
      console.error(`Could not capture the file snapshot for ${task.id}`, error);
    }
  }

  private async withTask<T>(id: string, fn: () => Promise<T>): Promise<T> {
    const previous = this.taskLocks.get(id) ?? Promise.resolve();
    let release!: () => void;
    const lock = new Promise<void>((resolve) => { release = resolve; });
    this.taskLocks.set(id, lock);
    await previous;
    try { return await fn(); }
    finally {
      release();
      if (this.taskLocks.get(id) === lock) this.taskLocks.delete(id);
    }
  }
}
