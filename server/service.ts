import { existsSync } from 'node:fs';
import { readFile, readdir, rm } from 'node:fs/promises';
import path from 'node:path';
import type { AgentId, DepsMode, FleetEvent, Plan, Run, Task, TaskResult, TaskStatus } from '../shared/types.js';
import { getAdapter, getAdapterConfig } from './adapters/index.js';
import type { AgentAdapter } from './adapters/types.js';
import type { Bus } from './bus.js';
import type { FleetConfig } from './config.js';
import { newId } from './ids.js';
import { agyCommandArgs, dshCommandArgs, hasDshFullAccess, validateAllowedReadDirs, validateCommandOptions, type CommandOptions } from './command-permissions.js';
import { dataDir, files } from './paths.js';
import { isAlive, killTree, processImage } from './process.js';
import { runAttempt, type RunOutcome } from './runner.js';
import type { Store } from './store.js';
import { applyModelArg, isValidModelId, configuredModel, reportedConcreteModel } from './adapters/metadata.js';
import { listAgentModels, codexDefaultModel, dshDefaultModel } from './model-list.js';
import { applyReasoningArg, reasoningOptions } from './reasoning.js';
import { isReasoningLevel } from '../shared/reasoning.js';
import { modelDisplaySummary } from '../shared/run-diagnostics.js';
import { codexStatus } from './codex-status.js';
import type { QuotaWindow } from '../shared/dashboard.js';
import { buildDashboardCheck } from './dashboard.js';
import { agyQuotaSnapshot, buildQuotaSamples, readCodexRollout, type QuotaWindowInput } from './quota-sampler.js';
import { createUsageRecorder } from './usage-recorder.js';
import {
  commitAll, createWorktree, currentBranch, diffWorktree, mergeBranch, reconcileWorktreeOnFinish, removeWorktree, stripBom,
  type MergeResult,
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
const retryable = new Set(['done', 'failed', 'timeout', 'interrupted', 'merged', 'review', 'quota']);
const pending = (task: Task): boolean => task.status === 'queued' || task.status === 'running';

function validateAgentCommandPolicy(
  agent: AgentId,
  commandPolicy: CommandOptions['commandPolicy'],
  allowedCommands: string[] | undefined,
  allowedReadDirs: readonly string[],
): void {
  if (agent === 'agy') return;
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
function agyQuotaGroup(model: string): string {
  if (/argon/i.test(model)) return 'GEMINI 4 ARGON';
  if (/claude|gpt/i.test(model)) return 'CLAUDE AND GPT MODELS';
  if (/gemini/i.test(model)) return 'GEMINI MODELS';
  return model;
}

export class TaskService {
  private readonly store: Store;
  private readonly bus: Bus;
  private readonly config: FleetConfig;
  private readonly adapters: (id: AgentId) => AgentAdapter;
  private readonly onBeforeWorktreeChange?: (taskId: string) => Promise<void> | void;
  // Reserve capacity before the runner's asynchronous brief write/spawn.
  private readonly active = new Map<string, ActiveAttempt>();
  private readonly taskLocks = new Map<string, Promise<void>>();
  private readonly worktreeGuards = new Set<(taskId: string) => Promise<void> | void>();
  private readonly quotaTimers = new Map<string, ReturnType<typeof setTimeout>>();
  private closed = false;
  private codexSnapshot: { at: number; windows: QuotaWindow[] } | null = null;
  private readonly pendingSamples = new Set<Promise<void>>();

  constructor(o: { store: Store; bus: Bus; config: FleetConfig; adapters?: (id: AgentId) => AgentAdapter; onBeforeWorktreeChange?: (taskId: string) => Promise<void> | void }) {
    this.store = o.store;
    this.bus = o.bus;
    this.config = o.config;
    this.adapters = o.adapters ?? getAdapter;
    this.onBeforeWorktreeChange = o.onBeforeWorktreeChange;
  }

  private clearQuotaTimer(taskId: string): void {
    const timer = this.quotaTimers.get(taskId);
    if (timer) {
      clearTimeout(timer);
      this.quotaTimers.delete(taskId);
    }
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
    title: string;
    brief: string;
    checkCmd?: string;
    model?: string;
    reasoningEffort?: string | null;
    depsMode?: DepsMode;
    timeoutMin?: number | null;
    retryOnQuota?: boolean;
  } & CommandOptions): Promise<Task & { verified?: boolean }> {
    this.assertOpen();
    this.assertModelId(i.model);
    this.assertTimeoutMin(i.timeoutMin);
    try { validateCommandOptions(i); } catch (error) { throw new FleetError('bad_request', String(error)); }
    const allowedReadDirs = validateAllowedReadDirs(i.allowedReadDirs);
    validateAgentCommandPolicy(i.agent, i.commandPolicy, i.allowedCommands, allowedReadDirs);
    const plan = this.plan(i.planId);
    const verified = await this.verifyModel(i.agent, i.model ?? null);
    await this.verifyReasoning(i.agent, i.model ?? null, i.reasoningEffort);
    await this.available(i.agent);
    this.assertOpen();
    let id = newId('t');
    for (let attempt = 0; this.store.getTask(id); attempt++) {
      if (attempt === 5) throw new FleetError('conflict', 'Could not generate a unique task id');
      id = newId('t');
    }
    const branch = `fleet/${plan.slug}/${id}`;
    const worktreePath = files.worktree(path.basename(plan.repoPath), id);
    const depsMode = i.depsMode ?? plan.depsMode ?? 'link';
    // A failed git operation must never leave a task visible in the store.
    await createWorktree({ repoPath: plan.repoPath, baseBranch: plan.baseBranch, branch, path: worktreePath, depsMode });
    const task = this.store.createTask({
      id,
      planId: plan.id,
      agent: i.agent,
      title: i.title,
      branch,
      worktreePath,
      checkCmd: i.checkCmd ?? null,
      ...(i.depsMode !== undefined ? { depsMode: i.depsMode } : {}),
      ...(i.timeoutMin !== undefined && i.timeoutMin !== null ? { timeoutMin: i.timeoutMin } : {}),
    });
    this.bus.emit({ type: 'task', task });
    this.createRun({
      taskId: id,
      agent: i.agent,
      model: i.model ?? null,
      reasoningEffort: i.reasoningEffort ?? null,
      brief: i.brief,
      note: null,
      commandPolicy: i.commandPolicy,
      allowedCommands: i.allowedCommands,
      allowedReadDirs: allowedReadDirs.length > 0 ? allowedReadDirs : undefined,
      timeoutMin: i.timeoutMin !== undefined ? i.timeoutMin : undefined,
      retryOnQuota: i.retryOnQuota ? true : undefined,
    });
    this.schedule();
    return { ...this.task(id), ...(i.model !== undefined ? { verified } : {}) };
  }

  retry(taskId: string, i: {
    agent?: AgentId;
    note: string;
    resumeSession?: boolean;
    model?: string;
    reasoningEffort?: string | null;
    timeoutMin?: number | null;
    retryOnQuota?: boolean;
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
      const task = this.task(taskId);
      this.requireState(task, retryable);
      const agent = i.agent ?? task.agent;
      const previous = this.latest(taskId);
      // A model id belongs to one CLI: switching agents without a new pick falls back to its config default.
      const model = i.model ?? (previous.agent === agent ? previous.model : null);
      this.assertModelId(model ?? undefined);
      const verified = await this.verifyModel(agent, model, i.model === undefined);
      const reasoningEffort = i.reasoningEffort !== undefined ? i.reasoningEffort : previous.agent === agent && model === previous.model ? previous.reasoningEffort ?? null : null;
      await this.verifyReasoning(agent, model, reasoningEffort, i.reasoningEffort === undefined && previous.agent === agent && model === previous.model);
      await this.prepareWorktree(taskId);
      const plan = this.plan(task.planId);
      if (!existsSync(task.worktreePath)) {
        const depsMode = task.depsMode ?? plan.depsMode ?? 'link';
        await createWorktree({ repoPath: plan.repoPath, baseBranch: plan.baseBranch, branch: task.branch, path: task.worktreePath, depsMode });
      }
      const rawAllowedReadDirs = i.allowedReadDirs !== undefined ? i.allowedReadDirs : previous.agent === agent ? previous.allowedReadDirs : undefined;
      const allowedReadDirs = validateAllowedReadDirs(rawAllowedReadDirs);
      validateAgentCommandPolicy(agent, i.commandPolicy, i.allowedCommands, allowedReadDirs);
      await this.available(agent);
      const original = this.store.listRuns({ taskId })[0];
      if (!original) throw new FleetError('invalid_state', 'Task has no original run');
      const attempt = this.latest(taskId).attempt + 1;
      const sessionId = i.resumeSession !== false && previous.agent === agent ? previous.sessionId : null;
      const timeoutMin = i.timeoutMin !== undefined ? i.timeoutMin : task.timeoutMin ?? previous.timeoutMin ?? null;
      const retryOnQuota = i.retryOnQuota !== undefined ? Boolean(i.retryOnQuota) : Boolean(previous.retryOnQuota);
      const run = this.createRun({
        taskId, agent, model, reasoningEffort, note: i.note, brief: `${original.brief}\n\n## Ghi chú lần thử ${attempt}\n${i.note}`,
        commandPolicy: i.commandPolicy ?? (previous.agent === agent ? previous.commandPolicy : 'ask'),
        allowedCommands: i.allowedCommands ?? (previous.agent === agent ? previous.allowedCommands : []),
        allowedReadDirs: allowedReadDirs.length > 0 ? allowedReadDirs : undefined,
        sessionId,
        timeoutMin,
        retryOnQuota: retryOnQuota ? true : undefined,
      });
      this.updateTask(taskId, {
        agent,
        status: 'queued',
        finishedAt: null,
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
      await this.prepareWorktree(taskId);
      const task = this.task(taskId);
      if (task.status === 'merged' || task.status === 'discarded') throw new FleetError('invalid_state', `Task is ${task.status}`);
      if (pending(task)) await this.stopAttempt(task);
      // The worktree and its changes are about to be deleted: keep the file list for the job view.
      await this.captureFiles(task);
      await this.remove(task, this.plan(task.planId));
      this.updateTask(taskId, { status: 'discarded', finishedAt: this.task(taskId).finishedAt ?? Date.now() });
    });
  }

  async wait(ids: string[], timeoutMs: number, options?: { any?: boolean }): Promise<TaskResult[]> {
    ids.forEach((id) => this.task(id));
    await new Promise<void>((resolve) => {
      let timer: ReturnType<typeof setTimeout> | undefined;
      const complete = () => { off(); clearTimeout(timer); resolve(); };
      const check = () => {
        if (options?.any ? ids.some((id) => !pending(this.task(id))) : ids.every((id) => !pending(this.task(id)))) {
          complete();
        }
      };
      const off = this.bus.on((message) => { if (message.type === 'task') check(); });
      timer = setTimeout(complete, Math.max(0, timeoutMs));
      check();
    });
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
      ? (task.filesSnapshot ?? []) : (await diffWorktree(task.worktreePath, this.plan(task.planId).baseBranch)).files;
    return { task, run, files };
  }

  recover(): void {
    this.assertOpen();
    for (const run of this.store.listRuns({ status: 'running' })) {
      if (this.active.has(run.id)) continue;
      // Nobody reads an orphan's output after a restart, so a live one is killed too, but only if the
      // pid still belongs to the agent's executable: Windows reuses pids after a reboot.
      if (run.pid !== null && isAlive(run.pid) && this.ownsPid(run)) void killTree(run.pid).catch(() => {});
      this.finish(run, { status: 'interrupted' });
    }
    this.schedule();
  }

  async close(): Promise<void> {
    this.closed = true;
    for (const timer of this.quotaTimers.values()) clearTimeout(timer);
    this.quotaTimers.clear();
    const attempts = [...this.active.values()];
    for (const attempt of attempts) attempt.controller.abort();
    await Promise.all(attempts.map((attempt) => attempt.done));
  }

  private schedule(): void {
    if (this.closed) return;
    // Store insertion order is the durable FIFO queue, including after restart.
    const busy = this.store.listRuns().filter((run) => run.status === 'running' || this.active.has(run.id));
    let total = busy.length;
    const counts = new Map<AgentId, number>();
    for (const run of busy) counts.set(run.agent, (counts.get(run.agent) ?? 0) + 1);
    for (const run of this.store.listRuns({ status: 'queued' })) {
      if (total >= this.config.maxParallelTotal) break;
      if (this.active.has(run.id)) continue;
      const task = this.task(run.taskId);
      if (task.status !== 'queued' || this.latest(task.id).id !== run.id) continue;
      const cfg = getAdapterConfig(run.agent, this.config);
      if ((counts.get(run.agent) ?? 0) >= cfg.maxParallel) continue;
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
      counts.set(run.agent, (counts.get(run.agent) ?? 0) + 1);
    }
  }

  private async execute(run: Run, task: Task, signal: AbortSignal): Promise<void> {
    const effectiveTimeoutMin = run.timeoutMin ?? this.config.timeouts.totalMin;
    const cfg = getAdapterConfig(run.agent, this.config);
    const recorder = createUsageRecorder(this.store, { runId: run.id, taskId: task.id, agent: run.agent, selectedModel: run.model }, row => {
      this.bus.emit({ type: 'modelUsage', taskId: task.id, row });
    });
    const codexBefore = this.codexSnapshot && Date.now() - this.codexSnapshot.at < 60_000 ? this.codexSnapshot : null;
    let before: Promise<{ at: number; windows: QuotaWindow[] } | null> = Promise.resolve(null);
    let outcome: RunOutcome;
    const observedEvents: FleetEvent[] = [];
    try {
      const args = applyReasoningArg(run.agent, applyModelArg(cfg.extraArgs, run.model), run.reasoningEffort, run.model);
      const approval = run.agent === 'agy'
        ? agyCommandArgs(args, run, task.checkCmd, task.worktreePath, this.store.getPlan(task.planId)!.repoPath, run.allowedReadDirs)
        : run.agent === 'dsh'
          ? dshCommandArgs(args, run)
          : { args, rules: [] };
      if (run.model !== null) this.event(run, { kind: 'model', model: run.model, source: 'selected' });
      if (approval.rules.length > 0) {
        this.event(run, {
          kind: 'tool',
          name: 'command_permissions',
          detail: `${run.agent === 'dsh' ? 'DSH' : 'AGY'} ${run.commandPolicy}: ${approval.rules.join(', ')} (session only)`,
        });
      }
      const dshSandboxGuidance = run.agent === 'dsh' && !hasDshFullAccess(approval.args)
        ? ' Windows workspace-write sandbox (escalation disabled): edit inside the worktree via file tools; linked worktree .git/ sits outside and Node/Vite named pipes (e.g. vitest) fail with spawn EPERM — do not run git add/commit or vitest here, write your commit message to .fleet/commit-message.txt (UTF-8), and Fleet will commit and run the check command outside the sandbox when done.'
        : '';
      const withBudget = (text: string) => run.agent === 'fake' ? text
        : `Time budget: at most ${effectiveTimeoutMin} minutes for this attempt.${dshSandboxGuidance}\n\n${text}`;
      outcome = await runAttempt({
        adapter: this.adapters(run.agent), bin: cfg.bin!, extraArgs: approval.args,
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
          if (run.agent === 'agy') before = this.quotaSnapshot(run, cfg.bin!);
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

    if (!signal.aborted && (outcome.status as string) !== 'taken_over' && outcome.status !== 'interrupted' && existsSync(task.worktreePath)) {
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

    const sample = !signal.aborted && (outcome.status === 'done' || outcome.status === 'failed');
    if (signal.aborted) outcome = { ...outcome, status: 'interrupted' };
    // A store failure here (for example a corrupt database) must not become an unhandled rejection.
    try {
      this.finish(this.store.getRun(run.id)!, {
        ...outcome,
        endedAt,
        reportedModel,
        ...(branchWarning ? { branchWarning } : {}),
        ...(wipCommitted ? { wipCommitted: true } : {}),
        quotaResetAt: outcome.quotaResetAt ?? null,
        quotaResetText: outcome.quotaResetText ?? null,
      });
    }
    catch (error) { console.error(`Could not record the outcome of run ${run.id}: ${error instanceof Error ? error.message : String(error)}`); }
    // Sampling may open a PTY for several seconds; it runs after the run is finished so it never
    // holds a parallel slot or delays the task status.
    if (sample) {
      const finished = { ...this.store.getRun(run.id)!, sessionId: outcome.sessionId, endedAt };
      this.pendingSamples.add((async () => {
        await this.sampleQuota(finished, cfg.bin!, run.agent === 'codex' ? codexBefore : await before, signal);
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

  private async quotaSnapshot(run: Run, bin: string): Promise<{ at: number; windows: QuotaWindow[] } | null> {
    const at = Date.now();
    try {
      const windows = run.agent === 'agy'
        ? await agyQuotaSnapshot(bin, at)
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
      const rollout = run.agent === 'codex' && run.sessionId ? readCodexRollout(run.sessionId) : null;
      if (rollout !== null) {
        windows = rollout.map(window => ({ ...window, group: 'Codex' }));
      } else {
        const after = await this.quotaSnapshot(run, bin);
        if (run.agent === 'codex') this.codexSnapshot = after;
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
      const endedAt = run.endedAt!;
      if (signal.aborted || run.startedAt === null) return;
      const tokensOf = (id: string) => this.store.listModelUsage({ runId: id }).reduce((sum, row) => sum + (row.inputTokens ?? 0) + (row.outputTokens ?? 0), 0);
      const overlappingTokens = this.store.listRuns().filter(other => other.id !== run.id && other.agent === run.agent && other.startedAt !== null
        && other.startedAt <= endedAt && (other.endedAt ?? endedAt) >= run.startedAt!).reduce((sum, other) => sum + tokensOf(other.id), 0);
      const rows = this.store.listModelUsage({ runId: run.id });
      const history = this.store.listQuotaSamples({ agent: run.agent, sinceMs: endedAt - 30 * 86_400_000 });
      for (const row of rows) {
        const tokens = (row.inputTokens ?? 0) + (row.outputTokens ?? 0);
        if (tokens <= 0) continue;
        const group = agyQuotaGroup(row.model);
        const modelWindows = run.agent === 'agy' ? windows.filter(window => window.group === group || window.group === row.model) : windows;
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
    this.requireState(task, new Set(['queued', 'running']));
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
      this.updateTask(task.id, { status, finishedAt: endedAt });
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
    sessionId?: string | null;
    model?: string | null;
    reasoningEffort?: string | null;
    allowedReadDirs?: string[];
    timeoutMin?: number | null;
    retryOnQuota?: boolean;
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

  private async verifyModel(agent: AgentId, model: string | null, inherited = false): Promise<boolean> {
    if (model === null || agent === 'fake') return false;
    const list = await listAgentModels(agent, getAdapterConfig(agent, this.config).bin ?? '');
    const route = agent === 'dsh' || agent === 'opencode' ? model.split('#')[0] : model;
    const verified = list.verified && list.ids.some(row => row.id === route || row.id === model);
    if (list.verified && !verified && !inherited) throw new FleetError('bad_request', 'Model is not in the verified list');
    return verified;
  }

  private async verifyReasoning(agent: AgentId, model: string | null, effort: string | null | undefined, inherited = false): Promise<void> {
    if (effort == null) return;
    if (!isReasoningLevel(effort)) throw new FleetError('bad_request', 'Invalid thinking level');
    const cfg = getAdapterConfig(agent, this.config);
    const selected = model ?? configuredModel(cfg.extraArgs) ?? (agent === 'codex' ? await codexDefaultModel() : agent === 'dsh' ? await dshDefaultModel(cfg.bin ?? '') : null);
    const options = await reasoningOptions(agent, cfg.bin ?? '', selected);
    if (inherited && !options.levels.length) return;
    if (!options.levels.includes(effort)) throw new FleetError('bad_request', 'Thinking level is not supported by the selected model');
  }

  private async available(id: AgentId): Promise<AgentAdapter> {
    const cfg = getAdapterConfig(id, this.config);
    if (!cfg.bin) throw new FleetError('agent_unavailable', `Agent ${id} has no executable`);
    const adapter = this.adapters(id);
    const detected = await adapter.detect(cfg);
    if (!detected.ok) throw new FleetError('agent_unavailable', detected.reason ?? `Agent ${id} is unavailable`);
    return adapter;
  }

  private ownsPid(run: Run): boolean {
    const bin = getAdapterConfig(run.agent, this.config).bin;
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

  private remove(task: Task, plan: Plan): Promise<void> {
    return removeWorktree({ repoPath: plan.repoPath, path: task.worktreePath, branch: task.branch, deleteBranch: true });
  }

  /**
   * Saves the worktree diff on the task before merge/discard removes it, so a
   * finished job still lists its changed files. A failed capture must never
   * block the merge or discard: it is logged and the action continues.
   */
  private async captureFiles(task: Task): Promise<void> {
    try {
      const { files } = await diffWorktree(task.worktreePath, this.plan(task.planId).baseBranch);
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
