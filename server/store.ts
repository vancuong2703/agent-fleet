import { randomUUID } from 'node:crypto';
import { appendFileSync, closeSync, existsSync, fstatSync, mkdirSync, openSync, readFileSync, readSync } from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { StringDecoder } from 'node:string_decoder';

import type {
  AgentId,
  DepsMode,
  DiffFile,
  ErrorCategory,
  FleetEvent,
  Plan,
  Run,
  RunStatus,
  StoredEvent,
  Task,
  TaskStatus,
} from '../shared/types.js';
import type { ModelUsageDelta, QuotaSample, RunModelUsage } from '../shared/model-data.js';
import type { BenchScore, TaskReview } from '../shared/eval.js';
import { newId, slugify } from './ids.js';
import { files } from './paths.js';
import { backfillModelUsage } from './usage-backfill.js';
import { repairLegacyInputTokens } from './usage-input-repair.js';

/** Values `node:sqlite` accepts as bound parameters. */
type DbValue = null | number | string;
type Row = Record<string, unknown>;

const PLAN_COLUMNS = ['id', 'name', 'slug', 'repoPath', 'baseBranch', 'createdAt', 'depsMode'] as const;

const TASK_COLUMNS = [
  'id',
  'planId',
  'title',
  'agent',
  'account',
  'status',
  'branch',
  'worktreePath',
  'checkCmd',
  'createdAt',
  'finishedAt',
  'filesSnapshot',
  'filesSnapshotAt',
  'depsMode',
  'timeoutMin',
  'actualBranch',
  'capacityRetryAt',
  'capacityRetryCount',
  'capacityMaxRetries',
  'capacityReason',
  'worktreeMissingAt',
] as const;

const RUN_COLUMNS = [
  'id',
  'taskId',
  'attempt',
  'agent',
  'account',
  'model',
  'reasoningEffort',
  'brief',
  'note',
  'status',
  'pid',
  'exitCode',
  'startedAt',
  'endedAt',
  'durationMs',
  'checkPassed',
  'inputTokens',
  'outputTokens',
  'costUsd',
  'finalMessage',
  'errorCategory',
  'sessionId',
  'commandPolicy',
  'allowedCommands',
  'timeoutMin',
  'allowedReadDirs',
  'quotaResetAt',
  'quotaResetText',
  'retryOnQuota',
  'retryOnCapacity',
  'baseSessionId',
  'reportedModel',
  'branchWarning',
  'wipCommitted',
] as const;

const MODEL_USAGE_COLUMNS = [
  'runId', 'taskId', 'agent', 'model', 'provider', 'day', 'inputTokens', 'cachedInputTokens',
  'outputTokens', 'reasoningTokens', 'tokenSource', 'credits', 'billable', 'creditSource', 'updatedAt',
] as const;

const QUOTA_SAMPLE_COLUMNS = [
  'id', 'runId', 'agent', 'model', 'group', 'window', 'beforeUsedPct', 'afterUsedPct',
  'deltaPct', 'tokens', 'beforeAt', 'afterAt', 'resetAt', 'excluded', 'reason',
] as const;

/** `id` is never patched: it is the primary key used to locate the row. */
const TASK_PATCHABLE = TASK_COLUMNS.filter((c) => c !== 'id');
const RUN_PATCHABLE = RUN_COLUMNS.filter((c) => c !== 'id');

/**
 * SQLite-backed store for plans, tasks and runs, plus a JSONL event log per run
 * (`files.log(runId)`). One connection per `Store` instance; call `close()`
 * before removing the data directory on Windows.
 */
export class Store {
  private readonly db: DatabaseSync;
  /** Next seq to hand out per run; seeded from the existing log file on demand. */
  private readonly nextSeqByRun = new Map<string, number>();

  constructor(dbPath: string) {
    if (dbPath !== ':memory:') {
      mkdirSync(path.win32.dirname(dbPath), { recursive: true });
    }
    this.db = new DatabaseSync(dbPath);
    this.db.exec('PRAGMA journal_mode = WAL;');
    this.db.exec('PRAGMA busy_timeout = 5000;');
    this.db.exec(`
      CREATE TABLE IF NOT EXISTS plans (
        id          TEXT PRIMARY KEY,
        name        TEXT NOT NULL,
        slug        TEXT NOT NULL,
        repoPath    TEXT NOT NULL,
        baseBranch  TEXT NOT NULL,
        createdAt   INTEGER NOT NULL
      );
      CREATE TABLE IF NOT EXISTS tasks (
        id           TEXT PRIMARY KEY,
        planId       TEXT NOT NULL,
        title        TEXT NOT NULL,
        agent        TEXT NOT NULL,
        status       TEXT NOT NULL,
        branch       TEXT NOT NULL,
        worktreePath TEXT NOT NULL,
        checkCmd     TEXT,
        createdAt    INTEGER NOT NULL,
        finishedAt   INTEGER,
        filesSnapshot   TEXT,
        filesSnapshotAt INTEGER
      );
      CREATE TABLE IF NOT EXISTS runs (
        id            TEXT PRIMARY KEY,
        taskId        TEXT NOT NULL,
        attempt       INTEGER NOT NULL,
        agent         TEXT NOT NULL,
        brief         TEXT NOT NULL,
        note          TEXT,
        status        TEXT NOT NULL,
        pid           INTEGER,
        exitCode      INTEGER,
        startedAt     INTEGER,
        endedAt       INTEGER,
        durationMs    INTEGER,
        checkPassed   INTEGER,
        inputTokens   INTEGER,
        outputTokens  INTEGER,
        costUsd       REAL,
        finalMessage  TEXT,
        errorCategory TEXT,
        sessionId     TEXT
      );
      CREATE TABLE IF NOT EXISTS run_model_usage (
        runId             TEXT NOT NULL,
        taskId            TEXT NOT NULL,
        agent             TEXT NOT NULL,
        model             TEXT NOT NULL,
        provider          TEXT,
        day               TEXT NOT NULL,
        inputTokens       INTEGER,
        cachedInputTokens INTEGER,
        outputTokens      INTEGER,
        reasoningTokens   INTEGER,
        tokenSource       TEXT NOT NULL,
        credits           REAL,
        billable          INTEGER,
        creditSource      TEXT,
        updatedAt         INTEGER NOT NULL,
        PRIMARY KEY (runId, model)
      );
      CREATE TABLE IF NOT EXISTS quota_samples (
        id            TEXT PRIMARY KEY,
        runId         TEXT NOT NULL,
        agent         TEXT NOT NULL,
        model         TEXT NOT NULL,
        "group"       TEXT NOT NULL,
        "window"      TEXT NOT NULL,
        beforeUsedPct REAL NOT NULL,
        afterUsedPct  REAL NOT NULL,
        deltaPct      REAL NOT NULL,
        tokens        INTEGER NOT NULL,
        beforeAt      INTEGER NOT NULL,
        afterAt       INTEGER NOT NULL,
        resetAt       INTEGER,
        excluded      INTEGER NOT NULL,
        reason        TEXT
      );
      CREATE TABLE IF NOT EXISTS task_reviews (
        id        TEXT PRIMARY KEY,
        taskId    TEXT NOT NULL,
        runId     TEXT NOT NULL,
        agent     TEXT NOT NULL,
        model     TEXT,
        provider  TEXT,
        score     REAL,
        defects   INTEGER NOT NULL DEFAULT 0,
        verdict   TEXT NOT NULL,
        category  TEXT,
        note      TEXT,
        reviewer  TEXT NOT NULL,
        createdAt INTEGER NOT NULL
      );
      CREATE TABLE IF NOT EXISTS bench_scores (
        id         TEXT PRIMARY KEY,
        model      TEXT NOT NULL,
        agent      TEXT,
        provider   TEXT,
        benchmark  TEXT NOT NULL,
        score      REAL NOT NULL,
        scale      TEXT,
        source     TEXT NOT NULL,
        url        TEXT,
        evaluator  TEXT,
        taskId     TEXT,
        note       TEXT,
        measuredAt INTEGER NOT NULL
      );
      CREATE INDEX IF NOT EXISTS idx_tasks_planId ON tasks (planId);
      CREATE INDEX IF NOT EXISTS idx_tasks_status ON tasks (status);
      CREATE INDEX IF NOT EXISTS idx_runs_taskId ON runs (taskId, attempt);
      CREATE INDEX IF NOT EXISTS idx_runs_status ON runs (status);
      CREATE UNIQUE INDEX IF NOT EXISTS idx_task_reviews_run_reviewer ON task_reviews (runId, reviewer);
      CREATE INDEX IF NOT EXISTS idx_task_reviews_taskId ON task_reviews (taskId);
      CREATE INDEX IF NOT EXISTS idx_bench_scores_model ON bench_scores (model);
    `);
    // Additive migration preserves existing task/run history on desktop upgrade.
    const runColumns = this.db.prepare('PRAGMA table_info(runs)').all() as Row[];
    if (!runColumns.some(column => column.name === 'commandPolicy')) this.db.exec("ALTER TABLE runs ADD COLUMN commandPolicy TEXT NOT NULL DEFAULT 'ask'");
    if (!runColumns.some(column => column.name === 'allowedCommands')) this.db.exec("ALTER TABLE runs ADD COLUMN allowedCommands TEXT NOT NULL DEFAULT '[]'");
    if (!runColumns.some(column => column.name === 'model')) this.db.exec('ALTER TABLE runs ADD COLUMN model TEXT');
    if (!runColumns.some(column => column.name === 'reasoningEffort')) this.db.exec('ALTER TABLE runs ADD COLUMN reasoningEffort TEXT');
    if (!runColumns.some(column => column.name === 'timeoutMin')) this.db.exec('ALTER TABLE runs ADD COLUMN timeoutMin REAL');
    if (!runColumns.some(column => column.name === 'allowedReadDirs')) this.db.exec('ALTER TABLE runs ADD COLUMN allowedReadDirs TEXT');
    if (!runColumns.some(column => column.name === 'quotaResetAt')) this.db.exec('ALTER TABLE runs ADD COLUMN quotaResetAt INTEGER');
    if (!runColumns.some(column => column.name === 'quotaResetText')) this.db.exec('ALTER TABLE runs ADD COLUMN quotaResetText TEXT');
    if (!runColumns.some(column => column.name === 'retryOnQuota')) this.db.exec('ALTER TABLE runs ADD COLUMN retryOnQuota INTEGER');
    if (!runColumns.some(column => column.name === 'retryOnCapacity')) this.db.exec('ALTER TABLE runs ADD COLUMN retryOnCapacity INTEGER');
    if (!runColumns.some(column => column.name === 'baseSessionId')) this.db.exec('ALTER TABLE runs ADD COLUMN baseSessionId TEXT');
    if (!runColumns.some(column => column.name === 'reportedModel')) this.db.exec('ALTER TABLE runs ADD COLUMN reportedModel TEXT');
    if (!runColumns.some(column => column.name === 'branchWarning')) this.db.exec('ALTER TABLE runs ADD COLUMN branchWarning TEXT');
    if (!runColumns.some(column => column.name === 'wipCommitted')) this.db.exec('ALTER TABLE runs ADD COLUMN wipCommitted INTEGER');
    if (!runColumns.some(column => column.name === 'account')) this.db.exec('ALTER TABLE runs ADD COLUMN account TEXT');

    const taskColumns = this.db.prepare('PRAGMA table_info(tasks)').all() as Row[];
    if (!taskColumns.some(column => column.name === 'filesSnapshot')) this.db.exec('ALTER TABLE tasks ADD COLUMN filesSnapshot TEXT');
    if (!taskColumns.some(column => column.name === 'filesSnapshotAt')) this.db.exec('ALTER TABLE tasks ADD COLUMN filesSnapshotAt INTEGER');
    if (!taskColumns.some(column => column.name === 'depsMode')) this.db.exec('ALTER TABLE tasks ADD COLUMN depsMode TEXT');
    if (!taskColumns.some(column => column.name === 'timeoutMin')) this.db.exec('ALTER TABLE tasks ADD COLUMN timeoutMin REAL');
    if (!taskColumns.some(column => column.name === 'actualBranch')) this.db.exec('ALTER TABLE tasks ADD COLUMN actualBranch TEXT');
    if (!taskColumns.some(column => column.name === 'account')) this.db.exec('ALTER TABLE tasks ADD COLUMN account TEXT');
    if (!taskColumns.some(column => column.name === 'capacityRetryAt')) this.db.exec('ALTER TABLE tasks ADD COLUMN capacityRetryAt INTEGER');
    if (!taskColumns.some(column => column.name === 'capacityRetryCount')) this.db.exec('ALTER TABLE tasks ADD COLUMN capacityRetryCount INTEGER');
    if (!taskColumns.some(column => column.name === 'capacityMaxRetries')) this.db.exec('ALTER TABLE tasks ADD COLUMN capacityMaxRetries INTEGER');
    if (!taskColumns.some(column => column.name === 'capacityReason')) this.db.exec('ALTER TABLE tasks ADD COLUMN capacityReason TEXT');
    if (!taskColumns.some(column => column.name === 'worktreeMissingAt')) this.db.exec('ALTER TABLE tasks ADD COLUMN worktreeMissingAt INTEGER');

    const planColumns = this.db.prepare('PRAGMA table_info(plans)').all() as Row[];
    if (!planColumns.some(column => column.name === 'depsMode')) this.db.exec('ALTER TABLE plans ADD COLUMN depsMode TEXT');
    // One-time import of pre-existing usage from the JSONL logs; the flag lives in the database.
    const { user_version: version } = this.db.prepare('PRAGMA user_version').get() as { user_version: number };
    if (version < 1) {
      backfillModelUsage(this);
      this.db.exec('PRAGMA user_version = 1');
    }
    if (version < 2) {
      this.db.exec('BEGIN IMMEDIATE');
      try {
        repairLegacyInputTokens(this);
        this.db.exec('PRAGMA user_version = 2; COMMIT');
      } catch (error) { this.db.exec('ROLLBACK'); throw error; }
    }
  }

  /** Close the connection (and its WAL handles). */
  close(): void {
    this.db.close();
  }

  /** Current SQLite journal mode; `wal` on file-backed databases. */
  journalMode(): string {
    const row = this.db.prepare('PRAGMA journal_mode').get() as Row | undefined;
    return String(row?.journal_mode ?? '');
  }

  // ── plans ────────────────────────────────────────────────────────────────

  createPlan(p: Omit<Plan, 'id' | 'createdAt' | 'slug'>): Plan {
    const plan: Plan = {
      id: newId('p'),
      name: p.name,
      slug: slugify(p.name),
      repoPath: p.repoPath,
      baseBranch: p.baseBranch,
      createdAt: Date.now(),
      ...(p.depsMode ? { depsMode: p.depsMode } : {}),
    };
    this.db
      .prepare(
        `INSERT INTO plans (${PLAN_COLUMNS.join(', ')})
         VALUES (${placeholders(PLAN_COLUMNS.length)})`,
      )
      .run(...PLAN_COLUMNS.map((c) => toDb((plan as unknown as Record<string, unknown>)[c])));
    return plan;
  }

  getPlan(id: string): Plan | undefined {
    const row = this.db.prepare('SELECT * FROM plans WHERE id = ?').get(id) as Row | undefined;
    return row ? toPlan(row) : undefined;
  }

  listPlans(): Plan[] {
    const rows = this.db
      .prepare('SELECT * FROM plans ORDER BY createdAt ASC, id ASC')
      .all() as Row[];
    return rows.map(toPlan);
  }

  // ── tasks ────────────────────────────────────────────────────────────────

  createTask(t: Omit<Task, 'id' | 'createdAt' | 'finishedAt' | 'status'> & { id?: string }): Task {
    const account = t.account && t.account !== 'agy' ? t.account : undefined;
    const task: Task = {
      id: t.id ?? newId('t'),
      planId: t.planId,
      title: t.title,
      agent: t.agent,
      ...(account ? { account } : {}),
      status: 'queued',
      branch: t.branch,
      worktreePath: t.worktreePath,
      checkCmd: t.checkCmd,
      createdAt: Date.now(),
      finishedAt: null,
      filesSnapshot: t.filesSnapshot ?? null,
      filesSnapshotAt: t.filesSnapshotAt ?? null,
      ...(t.depsMode ? { depsMode: t.depsMode } : {}),
      ...(t.timeoutMin !== null && t.timeoutMin !== undefined ? { timeoutMin: t.timeoutMin } : {}),
      ...(t.actualBranch ? { actualBranch: t.actualBranch } : {}),
    };
    this.db
      .prepare(
        `INSERT INTO tasks (${TASK_COLUMNS.join(', ')})
         VALUES (${placeholders(TASK_COLUMNS.length)})`,
      )
      .run(...TASK_COLUMNS.map((c) => toDb((task as unknown as Record<string, unknown>)[c])));
    return task;
  }

  getTask(id: string): Task | undefined {
    const row = this.db.prepare('SELECT * FROM tasks WHERE id = ?').get(id) as Row | undefined;
    return row ? toTask(row) : undefined;
  }

  listTasks(f?: { planId?: string; status?: TaskStatus }): Task[] {
    const where: string[] = [];
    const params: DbValue[] = [];
    if (f?.planId !== undefined) {
      where.push('planId = ?');
      params.push(f.planId);
    }
    if (f?.status !== undefined) {
      where.push('status = ?');
      params.push(f.status);
    }
    const sql =
      'SELECT * FROM tasks' +
      (where.length > 0 ? ` WHERE ${where.join(' AND ')}` : '') +
      ' ORDER BY createdAt ASC, id ASC';
    const rows = this.db.prepare(sql).all(...params) as Row[];
    return rows.map(toTask);
  }

  updateTask(id: string, patch: Partial<Task>): Task {
    const normalized = patch.account === 'agy' ? { ...patch, account: null } : patch;
    const entries = patchEntries(normalized, TASK_PATCHABLE);
    if (entries.length > 0) {
      const assignments = entries.map(([column]) => `${column} = ?`).join(', ');
      this.db
        .prepare(`UPDATE tasks SET ${assignments} WHERE id = ?`)
        .run(...entries.map(([, value]) => toDb(value)), id);
    }
    const task = this.getTask(id);
    if (!task) throw new Error(`task not found: ${id}`);
    return task;
  }

  // ── runs ─────────────────────────────────────────────────────────────────

  createRun(
    r: Pick<Run, 'taskId' | 'agent' | 'brief' | 'note'> &
      Partial<
        Pick<
          Run,
          | 'account'
          | 'commandPolicy'
          | 'allowedCommands'
          | 'sessionId'
          | 'model'
          | 'reasoningEffort'
          | 'timeoutMin'
          | 'allowedReadDirs'
          | 'quotaResetAt'
          | 'quotaResetText'
          | 'retryOnQuota'
          | 'retryOnCapacity'
          | 'baseSessionId'
          | 'reportedModel'
          | 'branchWarning'
          | 'wipCommitted'
        >
      >,
  ): Run {
    const maxRow = this.db
      .prepare('SELECT MAX(attempt) AS maxAttempt FROM runs WHERE taskId = ?')
      .get(r.taskId) as Row | undefined;
    const attempt = Number(maxRow?.maxAttempt ?? 0) + 1;
    const account = r.account && r.account !== 'agy' ? r.account : undefined;

    const run: Run = {
      id: newId('r'),
      taskId: r.taskId,
      attempt,
      agent: r.agent,
      ...(account ? { account } : {}),
      model: r.model ?? null,
      reasoningEffort: r.reasoningEffort ?? null,
      brief: r.brief,
      note: r.note,
      status: 'queued',
      pid: null,
      exitCode: null,
      startedAt: null,
      endedAt: null,
      durationMs: null,
      checkPassed: null,
      inputTokens: null,
      outputTokens: null,
      costUsd: null,
      finalMessage: null,
      errorCategory: null,
      sessionId: r.sessionId ?? null,
      commandPolicy: r.commandPolicy ?? 'ask',
      allowedCommands: r.allowedCommands ?? [],
      ...(r.timeoutMin !== null && r.timeoutMin !== undefined ? { timeoutMin: r.timeoutMin } : {}),
      ...(r.allowedReadDirs && r.allowedReadDirs.length > 0 ? { allowedReadDirs: r.allowedReadDirs } : {}),
      ...(r.quotaResetAt !== null && r.quotaResetAt !== undefined ? { quotaResetAt: r.quotaResetAt } : {}),
      ...(r.quotaResetText ? { quotaResetText: r.quotaResetText } : {}),
      ...(r.retryOnQuota ? { retryOnQuota: true } : {}),
      ...(r.retryOnCapacity !== undefined ? { retryOnCapacity: r.retryOnCapacity } : {}),
      ...(r.baseSessionId !== undefined && r.baseSessionId !== null ? { baseSessionId: r.baseSessionId } : {}),
      ...(r.reportedModel ? { reportedModel: r.reportedModel } : {}),
      ...(r.branchWarning ? { branchWarning: r.branchWarning } : {}),
      ...(r.wipCommitted ? { wipCommitted: true } : {}),
    };
    this.db
      .prepare(
        `INSERT INTO runs (${RUN_COLUMNS.join(', ')})
         VALUES (${placeholders(RUN_COLUMNS.length)})`,
      )
      .run(...RUN_COLUMNS.map((c) => toDb((run as unknown as Record<string, unknown>)[c])));
    return run;
  }

  getRun(id: string): Run | undefined {
    const row = this.db.prepare('SELECT * FROM runs WHERE id = ?').get(id) as Row | undefined;
    return row ? toRun(row) : undefined;
  }

  /** Latest run id per task (highest attempt, then latest start) without loading run rows. */
  latestRunIds(): Map<string, string> {
    const rows = this.db.prepare(
      `SELECT taskId, id FROM runs r
       WHERE id = (SELECT id FROM runs x WHERE x.taskId = r.taskId
                   ORDER BY attempt DESC, COALESCE(startedAt, -1) DESC LIMIT 1)`,
    ).all() as Row[];
    return new Map(rows.map((row) => [String(row.taskId), String(row.id)]));
  }

  listRuns(f?: { taskId?: string; status?: RunStatus }): Run[] {
    const where: string[] = [];
    const params: DbValue[] = [];
    if (f?.taskId !== undefined) {
      where.push('taskId = ?');
      params.push(f.taskId);
    }
    if (f?.status !== undefined) {
      where.push('status = ?');
      params.push(f.status);
    }
    const sql =
      'SELECT * FROM runs' +
      (where.length > 0 ? ` WHERE ${where.join(' AND ')}` : '') +
      ' ORDER BY rowid ASC';
    const rows = this.db.prepare(sql).all(...params) as Row[];
    return rows.map(toRun);
  }

  latestRun(taskId: string): Run | undefined {
    const row = this.db
      .prepare('SELECT * FROM runs WHERE taskId = ? ORDER BY attempt DESC, rowid DESC LIMIT 1')
      .get(taskId) as Row | undefined;
    return row ? toRun(row) : undefined;
  }

  updateRun(id: string, patch: Partial<Run>): Run {
    const normalized = patch.account === 'agy' ? { ...patch, account: null } : patch;
    const entries = patchEntries(normalized, RUN_PATCHABLE);
    if (entries.length > 0) {
      const assignments = entries.map(([column]) => `${column} = ?`).join(', ');
      this.db
        .prepare(`UPDATE runs SET ${assignments} WHERE id = ?`)
        .run(...entries.map(([, value]) => toDb(value)), id);
    }
    const run = this.getRun(id);
    if (!run) throw new Error(`run not found: ${id}`);
    return run;
  }

  /** Atomically claim one waiting_capacity task when its retry time has arrived. */
  claimCapacityRetry(taskId: string, now: number): { task: Task; run: Run } | null {
    this.db.exec('BEGIN IMMEDIATE');
    try {
      const task = this.getTask(taskId);
      if (!task || task.status !== 'waiting_capacity') {
        this.db.exec('ROLLBACK');
        return null;
      }
      if (task.capacityRetryAt === undefined || task.capacityRetryAt === null || task.capacityRetryAt > now) {
        this.db.exec('ROLLBACK');
        return null;
      }
      const prev = this.latestRun(taskId);
      if (!prev) {
        this.db.exec('ROLLBACK');
        return null;
      }
      const run = this.createRun({
        taskId: prev.taskId,
        agent: prev.agent,
        ...(prev.account ? { account: prev.account } : {}),
        model: prev.model,
        reasoningEffort: prev.reasoningEffort ?? null,
        brief: prev.brief,
        note: prev.note,
        commandPolicy: prev.agent === 'agy' && prev.commandPolicy === 'ask' ? 'check-only' : prev.commandPolicy,
        allowedCommands: prev.allowedCommands,
        ...(prev.allowedReadDirs && prev.allowedReadDirs.length > 0 ? { allowedReadDirs: prev.allowedReadDirs } : {}),
        sessionId: prev.baseSessionId ?? null,
        ...(prev.timeoutMin !== undefined ? { timeoutMin: prev.timeoutMin } : {}),
        ...(prev.retryOnQuota ? { retryOnQuota: true } : {}),
        ...(prev.retryOnCapacity !== undefined ? { retryOnCapacity: prev.retryOnCapacity } : {}),
        ...(prev.baseSessionId !== undefined && prev.baseSessionId !== null ? { baseSessionId: prev.baseSessionId } : {}),
      });
      const updatedTask = this.updateTask(taskId, {
        status: 'queued',
        capacityRetryAt: null,
        finishedAt: null,
      });
      this.db.exec('COMMIT');
      return { task: updatedTask, run };
    } catch (error) {
      this.db.exec('ROLLBACK');
      throw error;
    }
  }

  // ── model usage and quota samples ────────────────────────────────────────

  addModelUsage(d: ModelUsageDelta): RunModelUsage {
    const usage: RunModelUsage = { ...d, updatedAt: Date.now() };
    const row = this.db.prepare(`
      INSERT INTO run_model_usage (${MODEL_USAGE_COLUMNS.join(', ')})
      VALUES (${placeholders(MODEL_USAGE_COLUMNS.length)})
      ON CONFLICT(runId, model) DO UPDATE SET
        taskId = excluded.taskId,
        agent = excluded.agent,
        provider = COALESCE(excluded.provider, run_model_usage.provider),
        inputTokens = CASE WHEN excluded.inputTokens IS NOT NULL THEN COALESCE(run_model_usage.inputTokens, 0) + excluded.inputTokens ELSE run_model_usage.inputTokens END,
        cachedInputTokens = CASE WHEN excluded.cachedInputTokens IS NOT NULL THEN COALESCE(run_model_usage.cachedInputTokens, 0) + excluded.cachedInputTokens ELSE run_model_usage.cachedInputTokens END,
        outputTokens = CASE WHEN excluded.outputTokens IS NOT NULL THEN COALESCE(run_model_usage.outputTokens, 0) + excluded.outputTokens ELSE run_model_usage.outputTokens END,
        reasoningTokens = CASE WHEN excluded.reasoningTokens IS NOT NULL THEN COALESCE(run_model_usage.reasoningTokens, 0) + excluded.reasoningTokens ELSE run_model_usage.reasoningTokens END,
        tokenSource = excluded.tokenSource,
        credits = CASE WHEN excluded.credits IS NOT NULL THEN COALESCE(run_model_usage.credits, 0) + excluded.credits ELSE run_model_usage.credits END,
        billable = COALESCE(excluded.billable, run_model_usage.billable),
        creditSource = COALESCE(excluded.creditSource, run_model_usage.creditSource),
        updatedAt = excluded.updatedAt
      RETURNING *
    `).get(...MODEL_USAGE_COLUMNS.map(c => toDb(usage[c]))) as Row;
    return toModelUsage(row);
  }

  /** Replace measured tokens with authoritative reports, including unknown fields. */
  replaceModelUsageTokens(runId: string, model: string, tokens: Pick<RunModelUsage, 'inputTokens' | 'cachedInputTokens' | 'outputTokens' | 'reasoningTokens' | 'tokenSource'>): RunModelUsage {
    const row = this.db.prepare(`UPDATE run_model_usage SET
      inputTokens = ?, cachedInputTokens = ?, outputTokens = ?, reasoningTokens = ?, tokenSource = ?, updatedAt = ?
      WHERE runId = ? AND model = ? RETURNING *`).get(
      tokens.inputTokens, tokens.cachedInputTokens, tokens.outputTokens, tokens.reasoningTokens, tokens.tokenSource, Date.now(), runId, model,
    ) as Row | undefined;
    if (!row) throw new Error(`model usage not found: ${runId}/${model}`);
    return toModelUsage(row);
  }

  listModelUsage(f: { runId?: string; taskId?: string; taskIds?: string[]; agent?: AgentId; sinceDay?: string }): RunModelUsage[] {
    const where: string[] = [];
    const params: DbValue[] = [];
    if (f.taskIds !== undefined) {
      if (f.taskIds.length === 0) return [];
      where.push(`taskId IN (${f.taskIds.map(() => '?').join(', ')})`);
      params.push(...f.taskIds);
    }
    for (const column of ['runId', 'taskId', 'agent'] as const) {
      if (f[column] !== undefined) {
        where.push(`${column} = ?`);
        params.push(f[column]);
      }
    }
    if (f.sinceDay !== undefined) {
      where.push('day >= ?');
      params.push(f.sinceDay);
    }
    const sql = 'SELECT * FROM run_model_usage' +
      (where.length > 0 ? ` WHERE ${where.join(' AND ')}` : '') + ' ORDER BY rowid ASC';
    return (this.db.prepare(sql).all(...params) as Row[]).map(toModelUsage);
  }

  addQuotaSample(s: Omit<QuotaSample, 'id'>): QuotaSample {
    const sample: QuotaSample = { ...s, id: randomUUID() };
    this.db.prepare(`
      INSERT INTO quota_samples (${QUOTA_SAMPLE_COLUMNS.map(c => `"${c}"`).join(', ')})
      VALUES (${placeholders(QUOTA_SAMPLE_COLUMNS.length)})
    `).run(...QUOTA_SAMPLE_COLUMNS.map(c => toDb(sample[c])));
    return sample;
  }

  /** Samples completed within the requested window, including excluded samples. */
  listQuotaSamples(f: { agent: AgentId; sinceMs: number }): QuotaSample[] {
    const rows = this.db.prepare(
      'SELECT * FROM quota_samples WHERE agent = ? AND afterAt >= ? ORDER BY rowid ASC',
    ).all(f.agent, f.sinceMs) as Row[];
    return rows.map(toQuotaSample);
  }

  // ── task reviews and bench scores ────────────────────────────────────────

  /** One review per (runId, reviewer); regrading updates in place and keeps the id. */
  upsertTaskReview(r: Omit<TaskReview, 'id' | 'createdAt'>): TaskReview {
    const row = this.db.prepare(`
      INSERT INTO task_reviews (id, taskId, runId, agent, model, provider, score, defects, verdict, category, note, reviewer, createdAt)
      VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
      ON CONFLICT(runId, reviewer) DO UPDATE SET
        taskId = excluded.taskId, agent = excluded.agent, model = excluded.model, provider = excluded.provider,
        score = excluded.score, defects = excluded.defects, verdict = excluded.verdict,
        category = excluded.category, note = excluded.note, createdAt = excluded.createdAt
      RETURNING *
    `).get(
      `rv-${randomUUID()}`, r.taskId, r.runId, r.agent, r.model, r.provider, r.score, r.defects,
      r.verdict, r.category, r.note, r.reviewer, Date.now(),
    ) as Row;
    return toTaskReview(row);
  }

  getTaskReview(id: string): TaskReview | undefined {
    const row = this.db.prepare('SELECT * FROM task_reviews WHERE id = ?').get(id) as Row | undefined;
    return row ? toTaskReview(row) : undefined;
  }

  listTaskReviews(f?: { taskId?: string; runId?: string }): TaskReview[] {
    const where: string[] = [];
    const params: DbValue[] = [];
    for (const column of ['taskId', 'runId'] as const) {
      if (f?.[column] !== undefined) { where.push(`${column} = ?`); params.push(f[column]); }
    }
    const sql = 'SELECT * FROM task_reviews' +
      (where.length > 0 ? ` WHERE ${where.join(' AND ')}` : '') + ' ORDER BY createdAt ASC, rowid ASC';
    return (this.db.prepare(sql).all(...params) as Row[]).map(toTaskReview);
  }

  deleteTaskReview(id: string): boolean {
    return this.db.prepare('DELETE FROM task_reviews WHERE id = ?').run(id).changes > 0;
  }

  addBenchScore(b: Omit<BenchScore, 'id'>): BenchScore {
    return this.addBenchScores([b])[0]!;
  }

  /** All-or-nothing insert so a bad item never leaves a partial import behind. */
  addBenchScores(list: readonly Omit<BenchScore, 'id'>[]): BenchScore[] {
    if (list.length === 0) return [];
    this.db.exec('BEGIN');
    try {
      const insert = this.db.prepare(`
        INSERT INTO bench_scores (id, model, agent, provider, benchmark, score, scale, source, url, evaluator, taskId, note, measuredAt)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
      `);
      const created = list.map(b => {
        const score: BenchScore = { ...b, id: `bs-${randomUUID()}` };
        insert.run(score.id, score.model, score.agent, score.provider, score.benchmark, score.score,
          score.scale, score.source, score.url, score.evaluator, score.taskId, score.note, score.measuredAt);
        return score;
      });
      this.db.exec('COMMIT');
      return created;
    } catch (error) {
      this.db.exec('ROLLBACK');
      throw error;
    }
  }

  listBenchScores(f?: { model?: string }): BenchScore[] {
    const sql = f?.model !== undefined
      ? 'SELECT * FROM bench_scores WHERE model = ? ORDER BY measuredAt ASC, rowid ASC'
      : 'SELECT * FROM bench_scores ORDER BY measuredAt ASC, rowid ASC';
    const rows = (f?.model !== undefined ? this.db.prepare(sql).all(f.model) : this.db.prepare(sql).all()) as Row[];
    return rows.map(toBenchScore);
  }

  deleteBenchScore(id: string): boolean {
    return this.db.prepare('DELETE FROM bench_scores WHERE id = ?').run(id).changes > 0;
  }

  // ── events (JSONL log) ───────────────────────────────────────────────────

  appendEvent(runId: string, e: FleetEvent): StoredEvent {
    const seq = this.takeSeq(runId);
    const stored: StoredEvent = { runId, seq, ts: Date.now(), event: e };
    appendFileSync(files.log(runId), `${JSON.stringify(stored)}\n`, 'utf8');
    return stored;
  }

  /** Walk history without allocating a whole log file and all its parsed events. */
  *iterateEvents(runId: string): Generator<StoredEvent> {
    const file = files.logReadOnly(runId);
    if (!existsSync(file)) return;
    const fd = openSync(file, 'r');
    const buffer = Buffer.allocUnsafe(64 * 1024);
    const decoder = new StringDecoder('utf8');
    let pending = '';
    try {
      for (;;) {
        const size = readSync(fd, buffer, 0, buffer.length, null);
        pending += size ? decoder.write(buffer.subarray(0, size)) : decoder.end();
        let end: number;
        while ((end = pending.indexOf('\n')) >= 0) {
          const line = pending.slice(0, end);
          pending = pending.slice(end + 1);
          try { if (line.trim()) yield JSON.parse(line) as StoredEvent; } catch { /* Torn log entry. */ }
        }
        if (!size) break;
      }
      try { if (pending.trim()) yield JSON.parse(pending) as StoredEvent; } catch { /* Torn final line. */ }
    } finally { closeSync(fd); }
  }

  readEvents(runId: string, o?: { afterSeq?: number; tail?: number }): StoredEvent[] {
    const logPath = files.logReadOnly(runId);
    if (!existsSync(logPath)) return [];
    // Tail reads (the live UI) only need the end of a possibly large log.
    if (o?.tail !== undefined) return o.tail <= 0 ? [] : readTailEvents(logPath, o.tail, o.afterSeq);
    // Followers (`fleet log --follow`, every 200 ms) only need events after their cursor: read the
    // file backwards and stop at the cursor instead of parsing a multi-MB log on every poll.
    if (o?.afterSeq !== undefined) {
      const afterSeq = o.afterSeq;
      const recent = readTailEvents(logPath, MAX_EVENTS_AFTER_SEQ, afterSeq);
      if (recent.length < MAX_EVENTS_AFTER_SEQ) return recent;
      // A far-behind cursor: stream forwards so no event in the middle is skipped.
      const all: StoredEvent[] = [];
      for (const event of this.iterateEvents(runId)) if (event.seq > afterSeq) all.push(event);
      return all;
    }

    // Full history: stream lines instead of holding the whole file and its split copy at once.
    // Torn lines (crash mid-write) are skipped by iterateEvents so the rest survives.
    return [...this.iterateEvents(runId)];
  }

  private takeSeq(runId: string): number {
    const cached = this.nextSeqByRun.get(runId);
    if (cached !== undefined) {
      this.nextSeqByRun.set(runId, cached + 1);
      return cached;
    }
    const next = lastSeqInFile(files.log(runId)) + 1;
    this.nextSeqByRun.set(runId, next + 1);
    return next;
  }
}

const TAIL_CHUNK = 64 * 1024;
/** Upper bound for one `afterSeq` read; a follower asks again for the rest. */
const MAX_EVENTS_AFTER_SEQ = 5_000;

/**
 * Last `tail` parsable events with seq > afterSeq, reading the file backwards in chunks. Splits on
 * the 0x0a byte so multibyte text is never cut, and skips unparsable (torn) lines like a full read.
 */
function readTailEvents(logPath: string, tail: number, afterSeq: number | undefined): StoredEvent[] {
  const fd = openSync(logPath, 'r');
  const found: StoredEvent[] = [];
  try {
    let position = fstatSync(fd).size;
    let carry = Buffer.alloc(0);
    let reachedCursor = false;
    while (position > 0 && found.length < tail && !reachedCursor) {
      const length = Math.min(TAIL_CHUNK, position);
      position -= length;
      const chunk = Buffer.alloc(length);
      readSync(fd, chunk, 0, length, position);
      const data = Buffer.concat([chunk, carry]);
      const firstBreak = position === 0 ? -1 : data.indexOf(0x0a);
      if (position > 0 && firstBreak === -1) { carry = data; continue; }
      carry = position === 0 ? Buffer.alloc(0) : data.subarray(0, firstBreak);
      reachedCursor = collectTail(data.subarray(firstBreak + 1), tail, afterSeq, found);
    }
  } finally {
    closeSync(fd);
  }
  return found.reverse();
}

/**
 * Appends the complete lines of `block`, last first, until `found` holds `tail` events.
 * Returns true once an event at or before `afterSeq` is seen: seq only grows within a log,
 * so nothing earlier in the file can match and the backwards read can stop.
 */
function collectTail(block: Buffer, tail: number, afterSeq: number | undefined, found: StoredEvent[]): boolean {
  const lines = block.toString('utf8').split('\n');
  for (let i = lines.length - 1; i >= 0 && found.length < tail; i--) {
    const line = lines[i]!;
    if (line.trim().length === 0) continue;
    try {
      const event = JSON.parse(line) as StoredEvent;
      if (afterSeq === undefined || event.seq > afterSeq) found.push(event);
      else return true;
    } catch {
      // A torn line is skipped so the rest survives.
    }
  }
  return false;
}

// ── helpers ────────────────────────────────────────────────────────────────

function placeholders(count: number): string {
  return Array.from({ length: count }, () => '?').join(', ');
}

/** Patch entries filtered to the table's mutable columns, skipping `undefined`. */
function patchEntries(patch: Record<string, unknown>, allowed: readonly string[]): [string, unknown][] {
  const entries: [string, unknown][] = [];
  for (const column of allowed) {
    if (!Object.prototype.hasOwnProperty.call(patch, column)) continue;
    const value = patch[column];
    if (value === undefined) continue;
    entries.push([column, value]);
  }
  return entries;
}

function toDb(value: unknown): DbValue {
  if (value === null || value === undefined) return null;
  if (typeof value === 'boolean') return value ? 1 : 0;
  if (typeof value === 'number' || typeof value === 'string') return value;
  if (Array.isArray(value)) return JSON.stringify(value);
  throw new TypeError(`cannot bind value of type ${typeof value} to SQLite`);
}

function toPlan(row: Row): Plan {
  const depsMode = nullableString(row.depsMode) as DepsMode | null;
  return {
    id: String(row.id),
    name: String(row.name),
    slug: String(row.slug),
    repoPath: String(row.repoPath),
    baseBranch: String(row.baseBranch),
    createdAt: Number(row.createdAt),
    ...(depsMode ? { depsMode } : {}),
  };
}

function toTask(row: Row): Task {
  const rawAccount = nullableString(row.account);
  const account = rawAccount && rawAccount !== 'agy' ? rawAccount : undefined;
  const depsMode = nullableString(row.depsMode) as DepsMode | null;
  const timeoutMin = nullableNumber(row.timeoutMin);
  const actualBranch = nullableString(row.actualBranch);
  const capacityRetryAt = nullableNumber(row.capacityRetryAt);
  const capacityRetryCount = nullableNumber(row.capacityRetryCount);
  const capacityMaxRetries = nullableNumber(row.capacityMaxRetries);
  const capacityReason = nullableString(row.capacityReason);
  const worktreeMissingAt = nullableNumber(row.worktreeMissingAt);
  return {
    id: String(row.id),
    planId: String(row.planId),
    title: String(row.title),
    agent: String(row.agent) as Task['agent'],
    ...(account ? { account } : {}),
    status: String(row.status) as TaskStatus,
    branch: String(row.branch),
    worktreePath: String(row.worktreePath),
    checkCmd: nullableString(row.checkCmd),
    createdAt: Number(row.createdAt),
    finishedAt: nullableNumber(row.finishedAt),
    filesSnapshot: parseDiffFiles(row.filesSnapshot),
    filesSnapshotAt: nullableNumber(row.filesSnapshotAt),
    ...(depsMode ? { depsMode } : {}),
    ...(timeoutMin !== null && timeoutMin !== undefined ? { timeoutMin } : {}),
    ...(actualBranch ? { actualBranch } : {}),
    ...(capacityRetryAt !== null ? { capacityRetryAt } : {}),
    ...(capacityRetryCount !== null ? { capacityRetryCount } : {}),
    ...(capacityMaxRetries !== null ? { capacityMaxRetries } : {}),
    ...(capacityReason !== null ? { capacityReason } : {}),
    ...(worktreeMissingAt !== null ? { worktreeMissingAt } : {}),
  };
}

function toRun(row: Row): Run {
  const rawAccount = nullableString(row.account);
  const account = rawAccount && rawAccount !== 'agy' ? rawAccount : undefined;
  const timeoutMin = nullableNumber(row.timeoutMin);
  const allowedReadDirs = parseCommands(row.allowedReadDirs);
  const quotaResetAt = nullableNumber(row.quotaResetAt);
  const quotaResetText = nullableString(row.quotaResetText);
  const retryOnQuota = nullableBoolean(row.retryOnQuota);
  const retryOnCapacity = nullableBoolean(row.retryOnCapacity);
  const baseSessionId = nullableString(row.baseSessionId);
  const reportedModel = nullableString(row.reportedModel);
  const branchWarning = nullableString(row.branchWarning);
  const wipCommitted = nullableBoolean(row.wipCommitted);
  return {
    id: String(row.id),
    taskId: String(row.taskId),
    attempt: Number(row.attempt),
    agent: String(row.agent) as Run['agent'],
    ...(account ? { account } : {}),
    model: nullableString(row.model),
    reasoningEffort: nullableString(row.reasoningEffort),
    brief: String(row.brief),
    note: nullableString(row.note),
    status: String(row.status) as RunStatus,
    pid: nullableNumber(row.pid),
    exitCode: nullableNumber(row.exitCode),
    startedAt: nullableNumber(row.startedAt),
    endedAt: nullableNumber(row.endedAt),
    durationMs: nullableNumber(row.durationMs),
    checkPassed: nullableBoolean(row.checkPassed),
    inputTokens: nullableNumber(row.inputTokens),
    outputTokens: nullableNumber(row.outputTokens),
    costUsd: nullableNumber(row.costUsd),
    finalMessage: nullableString(row.finalMessage),
    errorCategory: nullableString(row.errorCategory) as ErrorCategory | null,
    sessionId: nullableString(row.sessionId),
    commandPolicy: row.commandPolicy === 'auto' || row.commandPolicy === 'check-only' ? row.commandPolicy : 'ask',
    allowedCommands: parseCommands(row.allowedCommands),
    ...(timeoutMin !== null && timeoutMin !== undefined ? { timeoutMin } : {}),
    ...(allowedReadDirs.length > 0 ? { allowedReadDirs } : {}),
    ...(quotaResetAt !== null && quotaResetAt !== undefined ? { quotaResetAt } : {}),
    ...(quotaResetText ? { quotaResetText } : {}),
    ...(retryOnQuota ? { retryOnQuota: true } : {}),
    ...(retryOnCapacity !== null ? { retryOnCapacity } : {}),
    ...(baseSessionId !== null ? { baseSessionId } : {}),
    ...(reportedModel ? { reportedModel } : {}),
    ...(branchWarning ? { branchWarning } : {}),
    ...(wipCommitted ? { wipCommitted: true } : {}),
  };
}

function toModelUsage(row: Row): RunModelUsage {
  return {
    runId: String(row.runId),
    taskId: String(row.taskId),
    agent: String(row.agent) as AgentId,
    model: String(row.model),
    provider: nullableString(row.provider),
    day: String(row.day),
    inputTokens: nullableNumber(row.inputTokens),
    cachedInputTokens: nullableNumber(row.cachedInputTokens),
    outputTokens: nullableNumber(row.outputTokens),
    reasoningTokens: nullableNumber(row.reasoningTokens),
    tokenSource: String(row.tokenSource) as RunModelUsage['tokenSource'],
    credits: nullableNumber(row.credits),
    billable: nullableBoolean(row.billable),
    creditSource: nullableString(row.creditSource) as RunModelUsage['creditSource'],
    updatedAt: Number(row.updatedAt),
  };
}

function toQuotaSample(row: Row): QuotaSample {
  return {
    id: String(row.id),
    runId: String(row.runId),
    agent: String(row.agent) as AgentId,
    model: String(row.model),
    group: String(row.group),
    window: String(row.window) as QuotaSample['window'],
    beforeUsedPct: Number(row.beforeUsedPct),
    afterUsedPct: Number(row.afterUsedPct),
    deltaPct: Number(row.deltaPct),
    tokens: Number(row.tokens),
    beforeAt: Number(row.beforeAt),
    afterAt: Number(row.afterAt),
    resetAt: nullableNumber(row.resetAt),
    excluded: Boolean(row.excluded),
    reason: nullableString(row.reason),
  };
}

function toTaskReview(row: Row): TaskReview {
  return {
    id: String(row.id),
    taskId: String(row.taskId),
    runId: String(row.runId),
    agent: String(row.agent) as AgentId,
    model: nullableString(row.model),
    provider: nullableString(row.provider),
    score: nullableNumber(row.score),
    defects: Number(row.defects),
    verdict: String(row.verdict) as TaskReview['verdict'],
    category: nullableString(row.category),
    note: nullableString(row.note),
    reviewer: String(row.reviewer),
    createdAt: Number(row.createdAt),
  };
}

function toBenchScore(row: Row): BenchScore {
  return {
    id: String(row.id),
    model: String(row.model),
    agent: nullableString(row.agent) as AgentId | null,
    provider: nullableString(row.provider),
    benchmark: String(row.benchmark),
    score: Number(row.score),
    scale: nullableString(row.scale),
    source: String(row.source) as BenchScore['source'],
    url: nullableString(row.url),
    evaluator: nullableString(row.evaluator),
    taskId: nullableString(row.taskId),
    note: nullableString(row.note),
    measuredAt: Number(row.measuredAt),
  };
}

function parseCommands(value: unknown): string[] {
  try { const parsed: unknown = JSON.parse(String(value ?? '[]')); return Array.isArray(parsed) ? parsed.filter((item): item is string => typeof item === 'string') : []; }
  catch { return []; }
}

/** Diff snapshot captured before a merge/discard deletes the worktree, or null when never taken. */
function parseDiffFiles(value: unknown): DiffFile[] | null {
  if (value === null || value === undefined) return null;
  try { const parsed: unknown = JSON.parse(String(value)); return Array.isArray(parsed) ? parsed as DiffFile[] : null; }
  catch { return null; }
}

function nullableString(value: unknown): string | null {
  return value === null || value === undefined ? null : String(value);
}

function nullableNumber(value: unknown): number | null {
  return value === null || value === undefined ? null : Number(value);
}

function nullableBoolean(value: unknown): boolean | null {
  if (value === null || value === undefined) return null;
  return Number(value) !== 0;
}

/** Highest seq already present in a run's log file, or 0 when it does not exist. */
function lastSeqInFile(logPath: string): number {
  if (!existsSync(logPath)) return 0;
  let max = 0;
  for (const line of readFileSync(logPath, 'utf8').split('\n')) {
    if (line.trim().length === 0) continue;
    try {
      const parsed = JSON.parse(line) as { seq?: unknown };
      if (typeof parsed.seq === 'number' && parsed.seq > max) max = parsed.seq;
    } catch {
      // ignore torn lines
    }
  }
  return max;
}
