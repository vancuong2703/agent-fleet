//! SQLite + JSONL event store matching `server/store.ts` schema v2 (`user_version = 2`).

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Mutex;

use anyhow::{Context, Result};
use serde_json::Value;

use crate::core::sqlite::{BindVal, Row, SqliteDb};
use crate::core::{new_id, now_ms, slugify, CorePaths};
use crate::protocol::{BenchScore, DiffFile, Plan, QuotaSample, Run, RunModelUsage, StoredEvent, Task, TaskReview, TaskUsageSummary};

#[derive(Clone, Debug, Default)]
pub struct TaskReviewInput {
    pub task_id: String,
    pub run_id: String,
    pub agent: String,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub score: Option<f64>,
    pub defects: u64,
    pub verdict: String,
    pub category: Option<String>,
    pub note: Option<String>,
    pub reviewer: String,
}

#[derive(Clone, Debug, Default)]
pub struct BenchScoreInput {
    pub model: String,
    pub agent: Option<String>,
    pub provider: Option<String>,
    pub benchmark: String,
    pub score: f64,
    pub scale: Option<String>,
    pub source: String,
    pub url: Option<String>,
    pub evaluator: Option<String>,
    pub task_id: Option<String>,
    pub note: Option<String>,
    pub measured_at: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct QuotaSampleInput {
    pub run_id: String,
    pub agent: String,
    pub model: String,
    pub group: String,
    pub window: String,
    pub before_used_pct: f64,
    pub after_used_pct: f64,
    pub delta_pct: f64,
    pub tokens: u64,
    pub before_at: u64,
    pub after_at: u64,
    pub reset_at: Option<u64>,
    pub excluded: bool,
    pub reason: Option<String>,
}

#[derive(Clone, Debug)]
pub struct CreatePlanInput {
    pub name: String,
    pub repo_path: String,
    pub base_branch: String,
    pub deps_mode: Option<String>,
}

#[derive(Clone, Debug)]
pub struct CreateTaskInput {
    pub id: Option<String>,
    pub plan_id: String,
    pub agent: String,
    pub title: String,
    pub branch: String,
    pub worktree_path: String,
    pub check_cmd: Option<String>,
    pub deps_mode: Option<String>,
    pub timeout_min: Option<f64>,
}

#[derive(Clone, Debug, Default)]
pub struct TaskPatch {
    pub status: Option<String>,
    pub agent: Option<String>,
    pub finished_at: Option<Option<u64>>,
    pub files_snapshot: Option<Option<Vec<DiffFile>>>,
    pub files_snapshot_at: Option<Option<u64>>,
    pub deps_mode: Option<Option<String>>,
    pub timeout_min: Option<Option<f64>>,
    pub actual_branch: Option<Option<String>>,
}

#[derive(Clone, Debug)]
pub struct CreateRunInput {
    pub task_id: String,
    pub agent: String,
    pub brief: String,
    pub note: Option<String>,
    pub command_policy: Option<String>,
    pub allowed_commands: Option<Vec<String>>,
    pub session_id: Option<String>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub allowed_read_dirs: Option<Vec<String>>,
    pub timeout_min: Option<f64>,
    pub retry_on_quota: Option<bool>,
}

#[derive(Clone, Debug, Default)]
pub struct RunPatch {
    pub status: Option<String>,
    pub pid: Option<Option<u64>>,
    pub exit_code: Option<Option<i64>>,
    pub started_at: Option<Option<u64>>,
    pub ended_at: Option<Option<u64>>,
    pub duration_ms: Option<Option<u64>>,
    pub check_passed: Option<Option<bool>>,
    pub input_tokens: Option<Option<u64>>,
    pub output_tokens: Option<Option<u64>>,
    pub cost_usd: Option<Option<f64>>,
    pub final_message: Option<Option<String>>,
    pub error_category: Option<Option<String>>,
    pub session_id: Option<Option<String>>,
    pub quota_reset_at: Option<Option<u64>>,
    pub quota_reset_text: Option<Option<String>>,
    pub reported_model: Option<Option<String>>,
    pub branch_warning: Option<Option<String>>,
    pub wip_committed: Option<Option<bool>>,
}

#[derive(Clone, Debug, Default)]
pub struct ModelUsageDelta {
    pub run_id: String,
    pub task_id: String,
    pub agent: String,
    pub model: String,
    pub provider: Option<String>,
    pub day: String,
    pub input_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub token_source: String,
    pub credits: Option<f64>,
    pub billable: Option<bool>,
    pub credit_source: Option<String>,
}

pub struct Store {
    paths: CorePaths,
    db: Mutex<SqliteDb>,
    next_seq_by_run: Mutex<HashMap<String, u64>>,
}

impl Store {
    pub fn open(paths: CorePaths) -> Result<Self> {
        let db_path = paths.db();
        if let Some(parent) = db_path.parent() {
            fs::create_dir_all(parent)?;
        }

        let db = SqliteDb::open(&db_path)?;
        init_db_schema(&db)?;

        Ok(Self {
            paths,
            db: Mutex::new(db),
            next_seq_by_run: Mutex::new(HashMap::new()),
        })
    }

    pub fn paths(&self) -> &CorePaths {
        &self.paths
    }

    pub fn create_plan(&self, input: CreatePlanInput) -> Result<Plan> {
        let id = new_id('p');
        let slug = slugify(&input.name);
        let created_at = now_ms();

        let plan = Plan {
            id: id.clone(),
            name: input.name,
            slug,
            repo_path: input.repo_path,
            base_branch: input.base_branch,
            created_at,
            deps_mode: input.deps_mode,
        };

        let db = self.db.lock().map_err(|e| anyhow::anyhow!("mutex poisoned: {e}"))?;
        db.execute(
            "INSERT INTO plans (id, name, slug, repoPath, baseBranch, createdAt, depsMode) VALUES (?, ?, ?, ?, ?, ?, ?)",
            &[
                BindVal::Text(plan.id.clone()),
                BindVal::Text(plan.name.clone()),
                BindVal::Text(plan.slug.clone()),
                BindVal::Text(plan.repo_path.clone()),
                BindVal::Text(plan.base_branch.clone()),
                BindVal::Int(plan.created_at as i64),
                plan.deps_mode.as_ref().map(|s| BindVal::Text(s.clone())).unwrap_or(BindVal::Null),
            ],
        )?;

        Ok(plan)
    }

    pub fn get_plan(&self, id: &str) -> Result<Option<Plan>> {
        let db = self.db.lock().map_err(|e| anyhow::anyhow!("mutex poisoned: {e}"))?;
        let row = db.query_one("SELECT * FROM plans WHERE id = ?", &[BindVal::Text(id.to_string())])?;
        match row {
            Some(r) => Ok(Some(row_to_plan(&r)?)),
            None => Ok(None),
        }
    }

    pub fn list_plans(&self) -> Result<Vec<Plan>> {
        let db = self.db.lock().map_err(|e| anyhow::anyhow!("mutex poisoned: {e}"))?;
        let rows = db.query_all("SELECT * FROM plans ORDER BY createdAt ASC, id ASC", &[])?;
        let mut plans = Vec::with_capacity(rows.len());
        for r in rows {
            plans.push(row_to_plan(&r)?);
        }
        Ok(plans)
    }

    pub fn create_task(&self, input: CreateTaskInput) -> Result<Task> {
        let id = input.id.unwrap_or_else(|| new_id('t'));
        let created_at = now_ms();

        let task = Task {
            id: id.clone(),
            plan_id: input.plan_id,
            title: input.title,
            agent: input.agent,
            status: "queued".to_string(),
            branch: input.branch,
            worktree_path: input.worktree_path,
            check_cmd: input.check_cmd,
            created_at,
            finished_at: None,
            files_snapshot: None,
            files_snapshot_at: None,
            deps_mode: input.deps_mode,
            timeout_min: input.timeout_min,
            actual_branch: None,
        };

        let db = self.db.lock().map_err(|e| anyhow::anyhow!("mutex poisoned: {e}"))?;
        db.execute(
            "INSERT INTO tasks (id, planId, title, agent, status, branch, worktreePath, checkCmd, createdAt, finishedAt, filesSnapshot, filesSnapshotAt, depsMode, timeoutMin, actualBranch) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            &[
                BindVal::Text(task.id.clone()),
                BindVal::Text(task.plan_id.clone()),
                BindVal::Text(task.title.clone()),
                BindVal::Text(task.agent.clone()),
                BindVal::Text(task.status.clone()),
                BindVal::Text(task.branch.clone()),
                BindVal::Text(task.worktree_path.clone()),
                task.check_cmd.as_ref().map(|s| BindVal::Text(s.clone())).unwrap_or(BindVal::Null),
                BindVal::Int(task.created_at as i64),
                BindVal::Null,
                BindVal::Null,
                BindVal::Null,
                task.deps_mode.as_ref().map(|s| BindVal::Text(s.clone())).unwrap_or(BindVal::Null),
                task.timeout_min.map(BindVal::Real).unwrap_or(BindVal::Null),
                BindVal::Null,
            ],
        )?;

        Ok(task)
    }

    pub fn get_task(&self, id: &str) -> Result<Option<Task>> {
        let db = self.db.lock().map_err(|e| anyhow::anyhow!("mutex poisoned: {e}"))?;
        let row = db.query_one("SELECT * FROM tasks WHERE id = ?", &[BindVal::Text(id.to_string())])?;
        match row {
            Some(r) => Ok(Some(row_to_task(&r)?)),
            None => Ok(None),
        }
    }

    pub fn list_tasks(&self, plan_id: Option<&str>, status: Option<&str>) -> Result<Vec<Task>> {
        let mut where_clauses = Vec::new();
        let mut params = Vec::new();

        if let Some(pid) = plan_id {
            where_clauses.push("planId = ?");
            params.push(BindVal::Text(pid.to_string()));
        }
        if let Some(st) = status {
            where_clauses.push("status = ?");
            params.push(BindVal::Text(st.to_string()));
        }

        let mut sql = "SELECT * FROM tasks".to_string();
        if !where_clauses.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&where_clauses.join(" AND "));
        }
        sql.push_str(" ORDER BY createdAt ASC, id ASC");

        let db = self.db.lock().map_err(|e| anyhow::anyhow!("mutex poisoned: {e}"))?;
        let rows = db.query_all(&sql, &params)?;
        let mut tasks = Vec::with_capacity(rows.len());
        for r in rows {
            tasks.push(row_to_task(&r)?);
        }
        Ok(tasks)
    }

    pub fn update_task(&self, id: &str, patch: TaskPatch) -> Result<Task> {
        let mut assignments = Vec::new();
        let mut params = Vec::new();

        if let Some(status) = patch.status {
            assignments.push("status = ?");
            params.push(BindVal::Text(status));
        }
        if let Some(agent) = patch.agent {
            assignments.push("agent = ?");
            params.push(BindVal::Text(agent));
        }
        if let Some(finished_at) = patch.finished_at {
            assignments.push("finishedAt = ?");
            params.push(finished_at.map(BindVal::from).unwrap_or(BindVal::Null));
        }
        if let Some(files_snapshot) = patch.files_snapshot {
            assignments.push("filesSnapshot = ?");
            match files_snapshot {
                Some(files) => {
                    let json = serde_json::to_string(&files)?;
                    params.push(BindVal::Text(json));
                }
                None => params.push(BindVal::Null),
            }
        }
        if let Some(files_snapshot_at) = patch.files_snapshot_at {
            assignments.push("filesSnapshotAt = ?");
            params.push(files_snapshot_at.map(BindVal::from).unwrap_or(BindVal::Null));
        }
        if let Some(deps_mode) = patch.deps_mode {
            assignments.push("depsMode = ?");
            params.push(deps_mode.map(BindVal::from).unwrap_or(BindVal::Null));
        }
        if let Some(timeout_min) = patch.timeout_min {
            assignments.push("timeoutMin = ?");
            params.push(timeout_min.map(BindVal::from).unwrap_or(BindVal::Null));
        }
        if let Some(actual_branch) = patch.actual_branch {
            assignments.push("actualBranch = ?");
            params.push(actual_branch.map(BindVal::from).unwrap_or(BindVal::Null));
        }

        let db = self.db.lock().map_err(|e| anyhow::anyhow!("mutex poisoned: {e}"))?;
        if !assignments.is_empty() {
            let sql = format!("UPDATE tasks SET {} WHERE id = ?", assignments.join(", "));
            params.push(BindVal::Text(id.to_string()));
            db.execute(&sql, &params)?;
        }
        drop(db);

        self.get_task(id)?
            .with_context(|| format!("task not found: {id}"))
    }

    pub fn create_run(&self, input: CreateRunInput) -> Result<Run> {
        let db = self.db.lock().map_err(|e| anyhow::anyhow!("mutex poisoned: {e}"))?;

        let max_row = db.query_one(
            "SELECT COALESCE(MAX(attempt), 0) AS maxAttempt FROM runs WHERE taskId = ?",
            &[BindVal::Text(input.task_id.clone())],
        )?;
        let attempt = max_row
            .and_then(|r| r.get_i64("maxAttempt").ok())
            .unwrap_or(0) as u64
            + 1;

        let id = new_id('r');
        let command_policy = input.command_policy.unwrap_or_else(|| "ask".to_string());
        let allowed_commands = input.allowed_commands.unwrap_or_default();
        let allowed_commands_json = serde_json::to_string(&allowed_commands)?;
        let allowed_read_dirs_json = match &input.allowed_read_dirs {
            Some(dirs) if !dirs.is_empty() => Some(serde_json::to_string(dirs)?),
            _ => None,
        };

        let run = Run {
            id: id.clone(),
            task_id: input.task_id.clone(),
            attempt,
            agent: input.agent.clone(),
            model: input.model.clone(),
            reasoning_effort: input.reasoning_effort.clone(),
            brief: input.brief.clone(),
            note: input.note.clone(),
            status: "queued".to_string(),
            pid: None,
            exit_code: None,
            started_at: None,
            ended_at: None,
            duration_ms: None,
            check_passed: None,
            input_tokens: None,
            output_tokens: None,
            cost_usd: None,
            final_message: None,
            error_category: None,
            session_id: input.session_id.clone(),
            command_policy: Some(command_policy.clone()),
            allowed_commands: Some(allowed_commands),
            timeout_min: input.timeout_min,
            allowed_read_dirs: input.allowed_read_dirs,
            quota_reset_at: None,
            quota_reset_text: None,
            retry_on_quota: input.retry_on_quota,
            reported_model: None,
            branch_warning: None,
            wip_committed: None,
        };

        db.execute(
            "INSERT INTO runs (id, taskId, attempt, agent, brief, note, status, pid, exitCode, startedAt, endedAt, durationMs, checkPassed, inputTokens, outputTokens, costUsd, finalMessage, errorCategory, sessionId, commandPolicy, allowedCommands, model, reasoningEffort, timeoutMin, allowedReadDirs, quotaResetAt, quotaResetText, retryOnQuota, reportedModel, branchWarning, wipCommitted) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            &[
                BindVal::Text(run.id.clone()),
                BindVal::Text(run.task_id.clone()),
                BindVal::Int(run.attempt as i64),
                BindVal::Text(run.agent.clone()),
                BindVal::Text(run.brief.clone()),
                run.note.as_ref().map(|s| BindVal::Text(s.clone())).unwrap_or(BindVal::Null),
                BindVal::Text(run.status.clone()),
                BindVal::Null,
                BindVal::Null,
                BindVal::Null,
                BindVal::Null,
                BindVal::Null,
                BindVal::Null,
                BindVal::Null,
                BindVal::Null,
                BindVal::Null,
                BindVal::Null,
                BindVal::Null,
                run.session_id.as_ref().map(|s| BindVal::Text(s.clone())).unwrap_or(BindVal::Null),
                BindVal::Text(command_policy),
                BindVal::Text(allowed_commands_json),
                run.model.as_ref().map(|s| BindVal::Text(s.clone())).unwrap_or(BindVal::Null),
                run.reasoning_effort.as_ref().map(|s| BindVal::Text(s.clone())).unwrap_or(BindVal::Null),
                run.timeout_min.map(BindVal::Real).unwrap_or(BindVal::Null),
                allowed_read_dirs_json.map(BindVal::Text).unwrap_or(BindVal::Null),
                BindVal::Null,
                BindVal::Null,
                run.retry_on_quota.map(BindVal::from).unwrap_or(BindVal::Null),
                BindVal::Null,
                BindVal::Null,
                BindVal::Null,
            ],
        )?;

        Ok(run)
    }

    pub fn get_run(&self, id: &str) -> Result<Option<Run>> {
        let db = self.db.lock().map_err(|e| anyhow::anyhow!("mutex poisoned: {e}"))?;
        let row = db.query_one("SELECT * FROM runs WHERE id = ?", &[BindVal::Text(id.to_string())])?;
        match row {
            Some(r) => Ok(Some(row_to_run(&r)?)),
            None => Ok(None),
        }
    }

    pub fn list_runs(&self, task_id: Option<&str>, status: Option<&str>) -> Result<Vec<Run>> {
        let mut where_clauses = Vec::new();
        let mut params = Vec::new();

        if let Some(tid) = task_id {
            where_clauses.push("taskId = ?");
            params.push(BindVal::Text(tid.to_string()));
        }
        if let Some(st) = status {
            where_clauses.push("status = ?");
            params.push(BindVal::Text(st.to_string()));
        }

        let mut sql = "SELECT * FROM runs".to_string();
        if !where_clauses.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&where_clauses.join(" AND "));
        }
        sql.push_str(" ORDER BY rowid ASC");

        let db = self.db.lock().map_err(|e| anyhow::anyhow!("mutex poisoned: {e}"))?;
        let rows = db.query_all(&sql, &params)?;
        let mut runs = Vec::with_capacity(rows.len());
        for r in rows {
            runs.push(row_to_run(&r)?);
        }
        Ok(runs)
    }

    pub fn latest_run(&self, task_id: &str) -> Result<Option<Run>> {
        let db = self.db.lock().map_err(|e| anyhow::anyhow!("mutex poisoned: {e}"))?;
        let row = db.query_one(
            "SELECT * FROM runs WHERE taskId = ? ORDER BY attempt DESC, rowid DESC LIMIT 1",
            &[BindVal::Text(task_id.to_string())],
        )?;
        match row {
            Some(r) => Ok(Some(row_to_run(&r)?)),
            None => Ok(None),
        }
    }

    pub fn update_run(&self, id: &str, patch: RunPatch) -> Result<Run> {
        let mut assignments = Vec::new();
        let mut params = Vec::new();

        if let Some(status) = patch.status {
            assignments.push("status = ?");
            params.push(BindVal::Text(status));
        }
        if let Some(pid) = patch.pid {
            assignments.push("pid = ?");
            params.push(pid.map(BindVal::from).unwrap_or(BindVal::Null));
        }
        if let Some(exit_code) = patch.exit_code {
            assignments.push("exitCode = ?");
            params.push(exit_code.map(BindVal::from).unwrap_or(BindVal::Null));
        }
        if let Some(started_at) = patch.started_at {
            assignments.push("startedAt = ?");
            params.push(started_at.map(BindVal::from).unwrap_or(BindVal::Null));
        }
        if let Some(ended_at) = patch.ended_at {
            assignments.push("endedAt = ?");
            params.push(ended_at.map(BindVal::from).unwrap_or(BindVal::Null));
        }
        if let Some(duration_ms) = patch.duration_ms {
            assignments.push("durationMs = ?");
            params.push(duration_ms.map(BindVal::from).unwrap_or(BindVal::Null));
        }
        if let Some(check_passed) = patch.check_passed {
            assignments.push("checkPassed = ?");
            params.push(check_passed.map(BindVal::from).unwrap_or(BindVal::Null));
        }
        if let Some(input_tokens) = patch.input_tokens {
            assignments.push("inputTokens = ?");
            params.push(input_tokens.map(BindVal::from).unwrap_or(BindVal::Null));
        }
        if let Some(output_tokens) = patch.output_tokens {
            assignments.push("outputTokens = ?");
            params.push(output_tokens.map(BindVal::from).unwrap_or(BindVal::Null));
        }
        if let Some(cost_usd) = patch.cost_usd {
            assignments.push("costUsd = ?");
            params.push(cost_usd.map(BindVal::from).unwrap_or(BindVal::Null));
        }
        if let Some(final_message) = patch.final_message {
            assignments.push("finalMessage = ?");
            params.push(final_message.map(BindVal::from).unwrap_or(BindVal::Null));
        }
        if let Some(error_category) = patch.error_category {
            assignments.push("errorCategory = ?");
            params.push(error_category.map(BindVal::from).unwrap_or(BindVal::Null));
        }
        if let Some(session_id) = patch.session_id {
            assignments.push("sessionId = ?");
            params.push(session_id.map(BindVal::from).unwrap_or(BindVal::Null));
        }
        if let Some(quota_reset_at) = patch.quota_reset_at {
            assignments.push("quotaResetAt = ?");
            params.push(quota_reset_at.map(BindVal::from).unwrap_or(BindVal::Null));
        }
        if let Some(quota_reset_text) = patch.quota_reset_text {
            assignments.push("quotaResetText = ?");
            params.push(quota_reset_text.map(BindVal::from).unwrap_or(BindVal::Null));
        }
        if let Some(reported_model) = patch.reported_model {
            assignments.push("reportedModel = ?");
            params.push(reported_model.map(BindVal::from).unwrap_or(BindVal::Null));
        }
        if let Some(branch_warning) = patch.branch_warning {
            assignments.push("branchWarning = ?");
            params.push(branch_warning.map(BindVal::from).unwrap_or(BindVal::Null));
        }
        if let Some(wip_committed) = patch.wip_committed {
            assignments.push("wipCommitted = ?");
            params.push(wip_committed.map(BindVal::from).unwrap_or(BindVal::Null));
        }

        let db = self.db.lock().map_err(|e| anyhow::anyhow!("mutex poisoned: {e}"))?;
        if !assignments.is_empty() {
            let sql = format!("UPDATE runs SET {} WHERE id = ?", assignments.join(", "));
            params.push(BindVal::Text(id.to_string()));
            db.execute(&sql, &params)?;
        }
        drop(db);

        self.get_run(id)?
            .with_context(|| format!("run not found: {id}"))
    }

    pub fn append_event(&self, run_id: &str, event: Value) -> Result<StoredEvent> {
        let seq = {
            let mut map = self.next_seq_by_run.lock().map_err(|e| anyhow::anyhow!("mutex poisoned: {e}"))?;
            if let Some(next) = map.get_mut(run_id) {
                let current = *next;
                *next += 1;
                current
            } else {
                let log_file = self.paths.log_file(run_id);
                let current = last_seq_in_file(&log_file) + 1;
                map.insert(run_id.to_string(), current + 1);
                current
            }
        };

        let stored = StoredEvent {
            run_id: run_id.to_string(),
            seq,
            ts: now_ms(),
            event,
        };

        let log_file = self.paths.log_file(run_id);
        if let Some(parent) = log_file.parent() {
            fs::create_dir_all(parent)?;
        }
        let line = serde_json::to_string(&stored)?;
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_file)?;
        writeln!(file, "{line}")?;
        file.flush()?;

        Ok(stored)
    }

    pub fn read_events(
        &self,
        run_id: &str,
        after_seq: Option<u64>,
        tail: Option<usize>,
    ) -> Result<Vec<StoredEvent>> {
        let log_file = self.paths.log_file_path(run_id);
        if !log_file.exists() {
            return Ok(Vec::new());
        }
        if let Some(0) = tail {
            return Ok(Vec::new());
        }
        if let Some(n) = tail {
            read_tail_events(&log_file, n, after_seq)
        } else {
            read_all_events(&log_file, after_seq)
        }
    }

    /// Stream stored JSONL events for a run without allocating a `Vec<StoredEvent>`.
    pub fn visit_events<F>(&self, run_id: &str, after_seq: Option<u64>, f: F) -> Result<()>
    where
        F: FnMut(StoredEvent),
    {
        let log_file = self.paths.log_file_path(run_id);
        if !log_file.exists() {
            return Ok(());
        }
        visit_all_events(&log_file, after_seq, f)
    }

    pub fn add_model_usage(&self, d: ModelUsageDelta) -> Result<RunModelUsage> {
        let updated_at = now_ms();
        let db = self.db.lock().map_err(|e| anyhow::anyhow!("mutex poisoned: {e}"))?;
        db.execute(
            "INSERT INTO run_model_usage (
                runId, taskId, agent, model, provider, day,
                inputTokens, cachedInputTokens, outputTokens, reasoningTokens,
                tokenSource, credits, billable, creditSource, updatedAt
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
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
                updatedAt = excluded.updatedAt",
            &[
                BindVal::from(d.run_id.as_str()),
                BindVal::from(d.task_id.as_str()),
                BindVal::from(d.agent.as_str()),
                BindVal::from(d.model.as_str()),
                BindVal::from(d.provider.as_deref()),
                BindVal::from(d.day.as_str()),
                BindVal::from(d.input_tokens),
                BindVal::from(d.cached_input_tokens),
                BindVal::from(d.output_tokens),
                BindVal::from(d.reasoning_tokens),
                BindVal::from(d.token_source.as_str()),
                BindVal::from(d.credits),
                BindVal::from(d.billable),
                BindVal::from(d.credit_source.as_deref()),
                BindVal::from(updated_at),
            ],
        )?;
        let row = db
            .query_one(
                "SELECT * FROM run_model_usage WHERE runId = ? AND model = ?",
                &[
                    BindVal::from(d.run_id.as_str()),
                    BindVal::from(d.model.as_str()),
                ],
            )?
            .with_context(|| format!("model usage row missing after upsert: {}/{}", d.run_id, d.model))?;
        row_to_model_usage(&row)
    }

    pub fn list_model_usage(
        &self,
        task_id: Option<&str>,
        task_ids: Option<&[String]>,
    ) -> Result<Vec<RunModelUsage>> {
        let mut where_clauses = Vec::new();
        let mut params = Vec::new();

        if let Some(ids) = task_ids {
            if ids.is_empty() {
                return Ok(Vec::new());
            }
            let placeholders = ids.iter().map(|_| "?").collect::<Vec<_>>().join(", ");
            where_clauses.push(format!("taskId IN ({placeholders})"));
            for id in ids {
                params.push(BindVal::Text(id.clone()));
            }
        }

        if let Some(tid) = task_id {
            where_clauses.push("taskId = ?".to_string());
            params.push(BindVal::Text(tid.to_string()));
        }

        let mut sql = "SELECT * FROM run_model_usage".to_string();
        if !where_clauses.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&where_clauses.join(" AND "));
        }
        sql.push_str(" ORDER BY rowid ASC");

        let db = self.db.lock().map_err(|e| anyhow::anyhow!("mutex poisoned: {e}"))?;
        let rows = db.query_all(&sql, &params)?;
        let mut result = Vec::with_capacity(rows.len());
        for row in rows {
            result.push(row_to_model_usage(&row)?);
        }
        Ok(result)
    }

    /// Authoritative reports replace all token fields, including unknowns.
    #[allow(clippy::too_many_arguments)]
    pub fn replace_model_usage_tokens(
        &self, run_id: &str, model: &str, input_tokens: Option<u64>,
        cached_input_tokens: Option<u64>, output_tokens: Option<u64>,
        reasoning_tokens: Option<u64>, token_source: &str,
    ) -> Result<RunModelUsage> {
        let db = self.db.lock().map_err(|e| anyhow::anyhow!("mutex poisoned: {e}"))?;
        let row = db.query_one(
            "UPDATE run_model_usage SET inputTokens = ?, cachedInputTokens = ?, outputTokens = ?, reasoningTokens = ?, tokenSource = ?, updatedAt = ? WHERE runId = ? AND model = ? RETURNING *",
            &[input_tokens.into(), cached_input_tokens.into(), output_tokens.into(),
              reasoning_tokens.into(), token_source.into(), now_ms().into(), run_id.into(), model.into()],
        )?.with_context(|| format!("model usage not found: {run_id}/{model}"))?;
        row_to_model_usage(&row)
    }

    pub fn add_quota_sample(&self, s: QuotaSampleInput) -> Result<QuotaSample> {
        let id = crate::core::random_uuid_v4()?;
        let db = self.db.lock().map_err(|e| anyhow::anyhow!("mutex poisoned: {e}"))?;
        let row = db.query_one(
            "INSERT INTO quota_samples (id, runId, agent, model, \"group\", \"window\", beforeUsedPct, afterUsedPct, deltaPct, tokens, beforeAt, afterAt, resetAt, excluded, reason) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING *",
            &[id.into(), s.run_id.into(), s.agent.into(), s.model.into(), s.group.into(), s.window.into(),
              s.before_used_pct.into(), s.after_used_pct.into(), s.delta_pct.into(), s.tokens.into(),
              s.before_at.into(), s.after_at.into(), s.reset_at.into(), s.excluded.into(), s.reason.into()],
        )?.context("quota sample missing after insert")?;
        row_to_quota_sample(&row)
    }

    pub fn list_quota_samples(&self, agent: &str, since_ms: u64) -> Result<Vec<QuotaSample>> {
        let db = self.db.lock().map_err(|e| anyhow::anyhow!("mutex poisoned: {e}"))?;
        db.query_all("SELECT * FROM quota_samples WHERE agent = ? AND afterAt >= ? ORDER BY rowid ASC", &[agent.into(), since_ms.into()])?
            .iter().map(row_to_quota_sample).collect()
    }

    pub fn upsert_task_review(&self, r: TaskReviewInput) -> Result<TaskReview> {
        let id = format!("rv-{}", crate::core::random_uuid_v4()?);
        let db = self.db.lock().map_err(|e| anyhow::anyhow!("mutex poisoned: {e}"))?;
        let row = db.query_one(
            "INSERT INTO task_reviews (id, taskId, runId, agent, model, provider, score, defects, verdict, category, note, reviewer, createdAt)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(runId, reviewer) DO UPDATE SET
               taskId = excluded.taskId, agent = excluded.agent, model = excluded.model, provider = excluded.provider,
               score = excluded.score, defects = excluded.defects, verdict = excluded.verdict,
               category = excluded.category, note = excluded.note, createdAt = excluded.createdAt RETURNING *",
            &[id.into(), r.task_id.into(), r.run_id.into(), r.agent.into(), r.model.into(),
              r.provider.into(), r.score.into(), r.defects.into(), r.verdict.into(),
              r.category.into(), r.note.into(), r.reviewer.into(), now_ms().into()],
        )?.context("review missing after upsert")?;
        row_to_task_review(&row)
    }

    pub fn get_task_review(&self, id: &str) -> Result<Option<TaskReview>> {
        let db = self.db.lock().map_err(|e| anyhow::anyhow!("mutex poisoned: {e}"))?;
        db.query_one("SELECT * FROM task_reviews WHERE id = ?", &[id.into()])?
            .as_ref().map(row_to_task_review).transpose()
    }

    pub fn list_task_reviews(&self, task_id: Option<&str>, run_id: Option<&str>) -> Result<Vec<TaskReview>> {
        let mut filters = Vec::new();
        let mut params = Vec::new();
        for (column, value) in [("taskId", task_id), ("runId", run_id)] {
            if let Some(value) = value { filters.push(format!("{column} = ?")); params.push(value.into()); }
        }
        let mut sql = "SELECT * FROM task_reviews".to_string();
        if !filters.is_empty() { sql.push_str(&format!(" WHERE {}", filters.join(" AND "))); }
        sql.push_str(" ORDER BY createdAt ASC, rowid ASC");
        let db = self.db.lock().map_err(|e| anyhow::anyhow!("mutex poisoned: {e}"))?;
        db.query_all(&sql, &params)?.iter().map(row_to_task_review).collect()
    }

    pub fn delete_task_review(&self, id: &str) -> Result<bool> {
        let db = self.db.lock().map_err(|e| anyhow::anyhow!("mutex poisoned: {e}"))?;
        Ok(db.execute("DELETE FROM task_reviews WHERE id = ?", &[id.into()])? > 0)
    }

    pub fn add_bench_score(&self, b: BenchScoreInput) -> Result<BenchScore> {
        self.add_bench_scores(&[b])?.pop().context("bench score missing after insert")
    }

    /// Hold the connection lock for the entire import, including rollback.
    pub fn add_bench_scores(&self, list: &[BenchScoreInput]) -> Result<Vec<BenchScore>> {
        if list.is_empty() { return Ok(Vec::new()); }
        let db = self.db.lock().map_err(|e| anyhow::anyhow!("mutex poisoned: {e}"))?;
        db.exec_batch("BEGIN")?;
        let result = (|| -> Result<Vec<BenchScore>> {
            let mut created = Vec::with_capacity(list.len());
            for b in list {
                let id = format!("bs-{}", crate::core::random_uuid_v4()?);
                let row = db.query_one(
                    "INSERT INTO bench_scores (id, model, agent, provider, benchmark, score, scale, source, url, evaluator, taskId, note, measuredAt) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING *",
                    &[id.into(), b.model.as_str().into(), b.agent.as_deref().into(), b.provider.as_deref().into(),
                      b.benchmark.as_str().into(), b.score.into(), b.scale.as_deref().into(), b.source.as_str().into(),
                      b.url.as_deref().into(), b.evaluator.as_deref().into(), b.task_id.as_deref().into(),
                      b.note.as_deref().into(), b.measured_at.into()],
                )?.context("bench score missing after insert")?;
                created.push(row_to_bench_score(&row)?);
            }
            db.exec_batch("COMMIT")?;
            Ok(created)
        })();
        if result.is_err() { db.exec_batch("ROLLBACK")?; }
        result
    }

    pub fn list_bench_scores(&self, model: Option<&str>) -> Result<Vec<BenchScore>> {
        let db = self.db.lock().map_err(|e| anyhow::anyhow!("mutex poisoned: {e}"))?;
        let (sql, params) = match model {
            Some(model) => ("SELECT * FROM bench_scores WHERE model = ? ORDER BY measuredAt ASC, rowid ASC", vec![model.into()]),
            None => ("SELECT * FROM bench_scores ORDER BY measuredAt ASC, rowid ASC", vec![]),
        };
        db.query_all(sql, &params)?.iter().map(row_to_bench_score).collect()
    }

    pub fn delete_bench_score(&self, id: &str) -> Result<bool> {
        let db = self.db.lock().map_err(|e| anyhow::anyhow!("mutex poisoned: {e}"))?;
        Ok(db.execute("DELETE FROM bench_scores WHERE id = ?", &[id.into()])? > 0)
    }

    pub fn summarize_task_usage(&self, task_ids: &[String]) -> Result<Vec<TaskUsageSummary>> {
        if task_ids.is_empty() {
            return Ok(Vec::new());
        }
        let rows = self.list_model_usage(None, Some(task_ids))?;
        let mut grouped: HashMap<String, Vec<RunModelUsage>> = HashMap::new();
        for row in rows {
            grouped.entry(row.task_id.clone()).or_default().push(row);
        }

        let mut summaries = Vec::new();
        for task_id in task_ids {
            if let Some(task_rows) = grouped.get(task_id) {
                let mut total: u64 = 0;
                let mut known = false;
                let mut measured = false;
                let mut model: Option<String> = None;
                let mut model_tokens: i64 = -1;

                for row in task_rows {
                    let input = row.input_tokens.unwrap_or(0);
                    let output = row.output_tokens.unwrap_or(0);
                    let row_tokens = input + output;
                    if row.input_tokens.is_some() || row.output_tokens.is_some() {
                        known = true;
                        total += row_tokens;
                    }
                    if row.token_source == "measured" {
                        measured = true;
                    }
                    if (row_tokens as i64) > model_tokens {
                        model = Some(row.model.clone());
                        model_tokens = row_tokens as i64;
                    }
                }

                summaries.push(TaskUsageSummary {
                    task_id: task_id.clone(),
                    total_tokens: if known { Some(total) } else { None },
                    measured,
                    model: if model_tokens > 0 { model } else { None },
                });
            }
        }
        Ok(summaries)
    }
}

// ── Schema Initialization & Migrations ─────────────────────────────────────────

fn init_db_schema(db: &SqliteDb) -> Result<()> {
    db.exec_batch("PRAGMA journal_mode = WAL; PRAGMA busy_timeout = 5000;")?;

    // Initial table definitions matching server/store.ts
    db.exec_batch(
        r#"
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
    "#,
    )?;

    // Additive migrations
    let run_cols: Vec<String> = db
        .query_all("PRAGMA table_info(runs)", &[])?
        .into_iter()
        .filter_map(|r| r.get_string("name").ok())
        .collect();
    if !run_cols.iter().any(|c| c == "commandPolicy") {
        db.exec_batch("ALTER TABLE runs ADD COLUMN commandPolicy TEXT NOT NULL DEFAULT 'ask'")?;
    }
    if !run_cols.iter().any(|c| c == "allowedCommands") {
        db.exec_batch("ALTER TABLE runs ADD COLUMN allowedCommands TEXT NOT NULL DEFAULT '[]'")?;
    }
    if !run_cols.iter().any(|c| c == "model") {
        db.exec_batch("ALTER TABLE runs ADD COLUMN model TEXT")?;
    }
    if !run_cols.iter().any(|c| c == "reasoningEffort") {
        db.exec_batch("ALTER TABLE runs ADD COLUMN reasoningEffort TEXT")?;
    }
    if !run_cols.iter().any(|c| c == "timeoutMin") {
        db.exec_batch("ALTER TABLE runs ADD COLUMN timeoutMin REAL")?;
    }
    if !run_cols.iter().any(|c| c == "allowedReadDirs") {
        db.exec_batch("ALTER TABLE runs ADD COLUMN allowedReadDirs TEXT")?;
    }
    if !run_cols.iter().any(|c| c == "quotaResetAt") {
        db.exec_batch("ALTER TABLE runs ADD COLUMN quotaResetAt INTEGER")?;
    }
    if !run_cols.iter().any(|c| c == "quotaResetText") {
        db.exec_batch("ALTER TABLE runs ADD COLUMN quotaResetText TEXT")?;
    }
    if !run_cols.iter().any(|c| c == "retryOnQuota") {
        db.exec_batch("ALTER TABLE runs ADD COLUMN retryOnQuota INTEGER")?;
    }
    if !run_cols.iter().any(|c| c == "reportedModel") {
        db.exec_batch("ALTER TABLE runs ADD COLUMN reportedModel TEXT")?;
    }
    if !run_cols.iter().any(|c| c == "branchWarning") {
        db.exec_batch("ALTER TABLE runs ADD COLUMN branchWarning TEXT")?;
    }
    if !run_cols.iter().any(|c| c == "wipCommitted") {
        db.exec_batch("ALTER TABLE runs ADD COLUMN wipCommitted INTEGER")?;
    }

    let task_cols: Vec<String> = db
        .query_all("PRAGMA table_info(tasks)", &[])?
        .into_iter()
        .filter_map(|r| r.get_string("name").ok())
        .collect();
    if !task_cols.iter().any(|c| c == "filesSnapshot") {
        db.exec_batch("ALTER TABLE tasks ADD COLUMN filesSnapshot TEXT")?;
    }
    if !task_cols.iter().any(|c| c == "filesSnapshotAt") {
        db.exec_batch("ALTER TABLE tasks ADD COLUMN filesSnapshotAt INTEGER")?;
    }
    if !task_cols.iter().any(|c| c == "depsMode") {
        db.exec_batch("ALTER TABLE tasks ADD COLUMN depsMode TEXT")?;
    }
    if !task_cols.iter().any(|c| c == "timeoutMin") {
        db.exec_batch("ALTER TABLE tasks ADD COLUMN timeoutMin REAL")?;
    }
    if !task_cols.iter().any(|c| c == "actualBranch") {
        db.exec_batch("ALTER TABLE tasks ADD COLUMN actualBranch TEXT")?;
    }

    let plan_cols: Vec<String> = db
        .query_all("PRAGMA table_info(plans)", &[])?
        .into_iter()
        .filter_map(|r| r.get_string("name").ok())
        .collect();
    if !plan_cols.iter().any(|c| c == "depsMode") {
        db.exec_batch("ALTER TABLE plans ADD COLUMN depsMode TEXT")?;
    }

    // Set PRAGMA user_version = 2
    let version_row = db.query_one("PRAGMA user_version", &[])?;
    let version = version_row
        .and_then(|r| r.get_i64("user_version").ok())
        .unwrap_or(0);
    if version < 2 {
        db.exec_batch("BEGIN IMMEDIATE; PRAGMA user_version = 2; COMMIT;")?;
    }

    Ok(())
}

// ── Row Mapping Helpers ────────────────────────────────────────────────────────

fn row_to_plan(row: &Row) -> Result<Plan> {
    Ok(Plan {
        id: row.get_string("id")?,
        name: row.get_string("name")?,
        slug: row.get_string("slug")?,
        repo_path: row.get_string("repoPath")?,
        base_branch: row.get_string("baseBranch")?,
        created_at: row.get_u64("createdAt")?,
        deps_mode: row.get_opt_string("depsMode")?.filter(|s| !s.is_empty()),
    })
}

fn row_to_task(row: &Row) -> Result<Task> {
    let files_snapshot = match row.get_opt_string("filesSnapshot")? {
        Some(s) if !s.trim().is_empty() => serde_json::from_str::<Vec<DiffFile>>(&s).ok(),
        _ => None,
    };
    Ok(Task {
        id: row.get_string("id")?,
        plan_id: row.get_string("planId")?,
        title: row.get_string("title")?,
        agent: row.get_string("agent")?,
        status: row.get_string("status")?,
        branch: row.get_string("branch")?,
        worktree_path: row.get_string("worktreePath")?,
        check_cmd: row.get_opt_string("checkCmd")?,
        created_at: row.get_u64("createdAt")?,
        finished_at: row.get_opt_u64("finishedAt")?,
        files_snapshot,
        files_snapshot_at: row.get_opt_u64("filesSnapshotAt")?,
        deps_mode: row.get_opt_string("depsMode")?.filter(|s| !s.is_empty()),
        timeout_min: row.get_opt_f64("timeoutMin")?,
        actual_branch: row.get_opt_string("actualBranch")?.filter(|s| !s.is_empty()),
    })
}

fn row_to_run(row: &Row) -> Result<Run> {
    let command_policy = match row.get_opt_string("commandPolicy")? {
        Some(cp) if cp == "auto" || cp == "check-only" => cp,
        _ => "ask".to_string(),
    };
    let allowed_commands = match row.get_opt_string("allowedCommands")? {
        Some(s) if !s.trim().is_empty() => serde_json::from_str::<Vec<String>>(&s).unwrap_or_default(),
        _ => Vec::new(),
    };
    let allowed_read_dirs = match row.get_opt_string("allowedReadDirs")? {
        Some(s) if !s.trim().is_empty() => {
            let dirs = serde_json::from_str::<Vec<String>>(&s).unwrap_or_default();
            if dirs.is_empty() {
                None
            } else {
                Some(dirs)
            }
        }
        _ => None,
    };

    Ok(Run {
        id: row.get_string("id")?,
        task_id: row.get_string("taskId")?,
        attempt: row.get_u64("attempt")?,
        agent: row.get_string("agent")?,
        model: row.get_opt_string("model")?,
        reasoning_effort: row.get_opt_string("reasoningEffort")?,
        brief: row.get_string("brief")?,
        note: row.get_opt_string("note")?,
        status: row.get_string("status")?,
        pid: row.get_opt_u64("pid")?,
        exit_code: row.get_opt_i64("exitCode")?,
        started_at: row.get_opt_u64("startedAt")?,
        ended_at: row.get_opt_u64("endedAt")?,
        duration_ms: row.get_opt_u64("durationMs")?,
        check_passed: row.get_opt_bool("checkPassed")?,
        input_tokens: row.get_opt_u64("inputTokens")?,
        output_tokens: row.get_opt_u64("outputTokens")?,
        cost_usd: row.get_opt_f64("costUsd")?,
        final_message: row.get_opt_string("finalMessage")?,
        error_category: row.get_opt_string("errorCategory")?,
        session_id: row.get_opt_string("sessionId")?,
        command_policy: Some(command_policy),
        allowed_commands: Some(allowed_commands),
        timeout_min: row.get_opt_f64("timeoutMin")?,
        allowed_read_dirs,
        quota_reset_at: row.get_opt_u64("quotaResetAt")?,
        quota_reset_text: row.get_opt_string("quotaResetText")?.filter(|s| !s.is_empty()),
        retry_on_quota: row.get_opt_bool("retryOnQuota")?.filter(|b| *b),
        reported_model: row.get_opt_string("reportedModel")?.filter(|s| !s.is_empty()),
        branch_warning: row.get_opt_string("branchWarning")?.filter(|s| !s.is_empty()),
        wip_committed: row.get_opt_bool("wipCommitted")?.filter(|b| *b),
    })
}

fn row_to_model_usage(row: &Row) -> Result<RunModelUsage> {
    Ok(RunModelUsage {
        run_id: row.get_string("runId")?,
        task_id: row.get_string("taskId")?,
        agent: row.get_string("agent")?,
        model: row.get_string("model")?,
        provider: row.get_opt_string("provider")?.filter(|s| !s.is_empty()),
        day: row.get_string("day")?,
        input_tokens: row.get_opt_u64("inputTokens")?,
        cached_input_tokens: row.get_opt_u64("cachedInputTokens")?,
        output_tokens: row.get_opt_u64("outputTokens")?,
        reasoning_tokens: row.get_opt_u64("reasoningTokens")?,
        token_source: row.get_string("tokenSource")?,
        credits: row.get_opt_f64("credits")?,
        billable: row.get_opt_bool("billable")?,
        credit_source: row.get_opt_string("creditSource")?.filter(|s| !s.is_empty()),
        updated_at: row.get_u64("updatedAt")?,
    })
}

fn row_to_quota_sample(row: &Row) -> Result<QuotaSample> {
    Ok(QuotaSample {
        id: row.get_string("id")?, run_id: row.get_string("runId")?, agent: row.get_string("agent")?,
        model: row.get_string("model")?, group: row.get_string("group")?, window: row.get_string("window")?,
        before_used_pct: row.get_f64("beforeUsedPct")?, after_used_pct: row.get_f64("afterUsedPct")?,
        delta_pct: row.get_f64("deltaPct")?, tokens: row.get_u64("tokens")?, before_at: row.get_u64("beforeAt")?,
        after_at: row.get_u64("afterAt")?, reset_at: row.get_opt_u64("resetAt")?,
        excluded: row.get_bool("excluded")?, reason: row.get_opt_string("reason")?,
    })
}

fn row_to_task_review(row: &Row) -> Result<TaskReview> {
    Ok(TaskReview {
        id: row.get_string("id")?, task_id: row.get_string("taskId")?, run_id: row.get_string("runId")?,
        agent: row.get_string("agent")?, model: row.get_opt_string("model")?, provider: row.get_opt_string("provider")?,
        score: row.get_opt_f64("score")?, defects: row.get_u64("defects")?, verdict: row.get_string("verdict")?,
        category: row.get_opt_string("category")?, note: row.get_opt_string("note")?, reviewer: row.get_string("reviewer")?,
        created_at: row.get_u64("createdAt")?,
    })
}

fn row_to_bench_score(row: &Row) -> Result<BenchScore> {
    Ok(BenchScore {
        id: row.get_string("id")?, model: row.get_string("model")?, agent: row.get_opt_string("agent")?,
        provider: row.get_opt_string("provider")?, benchmark: row.get_string("benchmark")?, score: row.get_f64("score")?,
        scale: row.get_opt_string("scale")?, source: row.get_string("source")?, url: row.get_opt_string("url")?,
        evaluator: row.get_opt_string("evaluator")?, task_id: row.get_opt_string("taskId")?, note: row.get_opt_string("note")?,
        measured_at: row.get_u64("measuredAt")?,
    })
}

// ── JSONL Event Log Helpers ───────────────────────────────────────────────────

const TAIL_CHUNK: usize = 64 * 1024;

fn last_seq_in_file(log_path: &Path) -> u64 {
    if !log_path.exists() {
        return 0;
    }
    let file = match File::open(log_path) {
        Ok(f) => f,
        Err(_) => return 0,
    };
    let reader = BufReader::new(file);
    let mut max_seq: u64 = 0;
    for line_res in reader.lines() {
        let line = match line_res {
            Ok(l) => l,
            Err(_) => continue,
        };
        if line.trim().is_empty() {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<Value>(&line) {
            if let Some(seq) = val.get("seq").and_then(|s| s.as_u64()) {
                if seq > max_seq {
                    max_seq = seq;
                }
            }
        }
    }
    max_seq
}

/// Stream events from a JSONL log file using a 64 KiB buffer and single reused line string.
fn visit_all_events<F>(log_path: &Path, after_seq: Option<u64>, mut f: F) -> Result<()>
where
    F: FnMut(StoredEvent),
{
    let file = File::open(log_path)?;
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::InvalidData => continue,
            Err(err) => return Err(err.into()),
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(event) = serde_json::from_str::<StoredEvent>(trimmed) {
            if after_seq.is_none_or(|a| event.seq > a) {
                f(event);
            }
        }
    }
    Ok(())
}

fn read_all_events(log_path: &Path, after_seq: Option<u64>) -> Result<Vec<StoredEvent>> {
    let mut events = Vec::new();
    visit_all_events(log_path, after_seq, |event| events.push(event))?;
    Ok(events)
}

fn read_tail_events(log_path: &Path, tail: usize, after_seq: Option<u64>) -> Result<Vec<StoredEvent>> {
    let mut file = File::open(log_path)?;
    let mut position = file.metadata()?.len();
    let mut found: Vec<StoredEvent> = Vec::with_capacity(tail);
    let mut carry: Vec<u8> = Vec::new();

    while position > 0 && found.len() < tail {
        let length = (position as usize).min(TAIL_CHUNK);
        position -= length as u64;
        file.seek(SeekFrom::Start(position))?;
        let mut chunk = vec![0u8; length];
        file.read_exact(&mut chunk)?;

        let mut data = chunk;
        data.extend_from_slice(&carry);

        let first_break = if position == 0 {
            None
        } else {
            data.iter().position(|&b| b == b'\n')
        };

        if position > 0 && first_break.is_none() {
            carry = data;
            continue;
        }

        let slice = match first_break {
            None => {
                carry.clear();
                &data[..]
            }
            Some(idx) => {
                carry = data[..idx].to_vec();
                &data[idx + 1..]
            }
        };

        collect_tail(slice, tail, after_seq, &mut found);
    }

    found.reverse();
    Ok(found)
}

fn collect_tail(block: &[u8], tail: usize, after_seq: Option<u64>, found: &mut Vec<StoredEvent>) {
    let text = String::from_utf8_lossy(block);
    let lines: Vec<&str> = text.split('\n').collect();
    for &line in lines.iter().rev() {
        if found.len() >= tail {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(event) = serde_json::from_str::<StoredEvent>(trimmed) {
            if after_seq.is_none_or(|a| event.seq > a) {
                found.push(event);
            }
        }
    }
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn p4_review_upsert_filters_and_delete() {
        let (paths, _guard) = temp_paths("reviews");
        let store = Store::open(paths).unwrap();
        let mut input = TaskReviewInput {
            task_id: "task".into(), run_id: "run".into(), agent: "codex".into(),
            score: Some(0.0), verdict: "pass".into(), reviewer: "leader".into(),
            ..Default::default()
        };
        let first = store.upsert_task_review(input.clone()).unwrap();
        assert!(first.id.starts_with("rv-"));
        assert_eq!(first.score, Some(0.0));
        input.score = None;
        input.defects = 2;
        input.note = Some("Regraded".into());
        let second = store.upsert_task_review(input.clone()).unwrap();
        assert_eq!(first.id, second.id);
        assert_eq!(second.score, None);
        assert_eq!(second.defects, 2);
        assert_eq!(store.get_task_review(&first.id).unwrap(), Some(second));
        input.reviewer = "other".into();
        store.upsert_task_review(input).unwrap();
        assert_eq!(store.list_task_reviews(Some("task"), Some("run")).unwrap().len(), 2);
        assert!(store.list_task_reviews(Some("absent"), None).unwrap().is_empty());
        assert!(store.delete_task_review(&first.id).unwrap());
        assert!(!store.delete_task_review(&first.id).unwrap());
        assert_eq!(store.get_task_review(&first.id).unwrap(), None);
    }

    #[test]
    fn p4_bench_import_rolls_back_even_after_first_insert() {
        let (paths, _guard) = temp_paths("bench");
        let store = Store::open(paths).unwrap();
        let b = BenchScoreInput { model: "m".into(), benchmark: "bench".into(),
            score: 0.0, source: "local".into(), measured_at: 10, ..Default::default() };
        let mut bad = b.clone();
        // NaN is bound as SQLite NULL, violating the schema's NOT NULL score.
        bad.score = f64::NAN;
        assert!(store.add_bench_scores(&[b.clone(), bad]).is_err());
        assert!(store.list_bench_scores(None).unwrap().is_empty());
        let created = store.add_bench_scores(&[b.clone(), b.clone()]).unwrap();
        assert_eq!(created.len(), 2);
        assert!(created.iter().all(|s| s.id.starts_with("bs-")));
        assert_eq!(store.list_bench_scores(Some("m")).unwrap(), created);
        assert!(store.list_bench_scores(Some("absent")).unwrap().is_empty());
        assert!(store.delete_bench_score(&created[0].id).unwrap());
        assert!(!store.delete_bench_score(&created[0].id).unwrap());
        assert_eq!(store.add_bench_score(b).unwrap().score, 0.0);
        assert!(store.add_bench_scores(&[]).unwrap().is_empty());
    }

    #[test]
    fn p4_quota_since_inclusive_and_bool_roundtrip() {
        let (paths, _guard) = temp_paths("quota");
        let store = Store::open(paths).unwrap();
        let mut s = QuotaSampleInput { run_id: "r".into(), agent: "codex".into(),
            model: "m".into(), group: "Codex".into(), window: "5h".into(), after_at: 10,
            ..Default::default() };
        let first = store.add_quota_sample(s.clone()).unwrap();
        assert!(!first.excluded);
        assert_eq!(first.reset_at, None);
        s.after_at = 20; s.excluded = true; s.reason = Some("reset".into()); s.reset_at = Some(15);
        let second = store.add_quota_sample(s.clone()).unwrap();
        assert!(second.excluded);
        assert_eq!(store.list_quota_samples("codex", 20).unwrap(), vec![second]);
        assert!(store.list_quota_samples("agy", 0).unwrap().is_empty());
        s.agent = "agy".into();
        store.add_quota_sample(s).unwrap();
        assert_eq!(store.list_quota_samples("codex", 0).unwrap().len(), 2);
    }

    #[test]
    fn p4_replacement_clears_unknown_tokens_and_preserves_credits_day() {
        let (paths, _guard) = temp_paths("replace");
        let store = Store::open(paths).unwrap();
        store.add_model_usage(ModelUsageDelta {
            run_id: "r".into(), task_id: "t".into(), agent: "qodercli".into(), model: "m".into(),
            day: "2026-11-09".into(), input_tokens: Some(4), cached_input_tokens: Some(2),
            credits: Some(0.4), token_source: "measured".into(), ..Default::default()
        }).unwrap();
        let row = store.replace_model_usage_tokens("r", "m", None, None, Some(0), None, "reported").unwrap();
        assert_eq!(row.input_tokens, None);
        assert_eq!(row.cached_input_tokens, None);
        assert_eq!(row.output_tokens, Some(0));
        assert_eq!(row.day, "2026-11-09");
        assert_eq!(row.credits, Some(0.4));
        assert!(store.replace_model_usage_tokens("r", "missing", None, None, None, None, "reported").is_err());
    }

    fn temp_paths(prefix: &str) -> (CorePaths, tempfile_guard::TempDirGuard) {
        let unique = format!("agent-fleet-test-{}-{}", prefix, now_ms());
        let dir = std::env::temp_dir().join(unique);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let paths = CorePaths { data_dir: dir.clone() };
        (paths, tempfile_guard::TempDirGuard(dir))
    }

    mod tempfile_guard {
        use std::path::PathBuf;
        pub struct TempDirGuard(pub PathBuf);
        impl Drop for TempDirGuard {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
    }

    #[test]
    fn test_schema_parity_with_contract_v1() {
        let (paths, _guard) = temp_paths("schema");
        let store = Store::open(paths).expect("Store::open");
        let db = store.db.lock().unwrap();

        // 1. Verify user_version == 2
        let row = db
            .query_one("PRAGMA user_version", &[])
            .unwrap()
            .expect("user_version row");
        let user_version = row.get_i64("user_version").unwrap();
        assert_eq!(user_version, 2, "user_version must equal 2");

        // 2. Load contract-v1.json schema
        let contract_str = include_str!("../../../../../test/fixtures/renew/contract-v1.json");
        let contract_json: Value = serde_json::from_str(contract_str).expect("contract-v1.json");
        let expected_tables = contract_json["schema"]["tables"]
            .as_object()
            .expect("schema.tables");

        for (table_name, expected_cols_val) in expected_tables {
            let expected_cols = expected_cols_val.as_array().expect("columns array");
            let actual_rows = db
                .query_all(&format!("PRAGMA table_info({table_name})"), &[])
                .unwrap_or_else(|e| panic!("PRAGMA table_info for {table_name}: {e}"));

            assert_eq!(
                actual_rows.len(),
                expected_cols.len(),
                "Table {table_name} column count mismatch"
            );

            for (i, (actual, expected)) in actual_rows.iter().zip(expected_cols.iter()).enumerate() {
                let exp_cid = expected["cid"].as_i64().unwrap();
                let exp_name = expected["name"].as_str().unwrap();
                let exp_type = expected["type"].as_str().unwrap();
                let exp_notnull = expected["notnull"].as_i64().unwrap();
                let exp_dflt = expected["dflt_value"].as_str();
                let exp_pk = expected["pk"].as_i64().unwrap();

                let act_cid = actual.get_i64("cid").unwrap();
                let act_name = actual.get_string("name").unwrap();
                let act_type = actual.get_string("type").unwrap();
                let act_notnull = actual.get_i64("notnull").unwrap();
                let act_dflt = actual.get_opt_string("dflt_value").unwrap();
                let act_pk = actual.get_i64("pk").unwrap();

                assert_eq!(act_cid, exp_cid, "Table {table_name} col {i} cid mismatch");
                assert_eq!(act_name, exp_name, "Table {table_name} col {i} name mismatch");
                assert_eq!(act_type, exp_type, "Table {table_name} col {i} type mismatch");
                assert_eq!(act_notnull, exp_notnull, "Table {table_name} col {i} notnull mismatch");
                assert_eq!(act_dflt.as_deref(), exp_dflt, "Table {table_name} col {i} dflt_value mismatch");
                assert_eq!(act_pk, exp_pk, "Table {table_name} col {i} pk mismatch");
            }
        }
    }

    #[test]
    fn test_crud_roundtrip_plan_task_run() {
        let (paths, _guard) = temp_paths("crud");
        let store = Store::open(paths).expect("Store::open");

        // Plan CRUD with Vietnamese name
        let plan = store
            .create_plan(CreatePlanInput {
                name: "Kế hoạch nâng cấp · Tiếng Việt 2026".to_string(),
                repo_path: "C:\\TOOL\\repo".to_string(),
                base_branch: "main".to_string(),
                deps_mode: Some("symlink".to_string()),
            })
            .expect("create_plan");

        assert_eq!(plan.slug, "ke-hoach-nang-cap-tieng-viet-2026");
        assert!(plan.id.starts_with("p-"));

        let plan_fetched = store.get_plan(&plan.id).expect("get_plan").expect("some plan");
        assert_eq!(plan_fetched.name, plan.name);
        assert_eq!(plan_fetched.slug, plan.slug);
        assert_eq!(plan_fetched.deps_mode.as_deref(), Some("symlink"));

        let plans = store.list_plans().expect("list_plans");
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].id, plan.id);

        // Task CRUD
        let task = store
            .create_task(CreateTaskInput {
                id: None,
                plan_id: plan.id.clone(),
                agent: "codex".to_string(),
                title: "Nhiệm vụ 1".to_string(),
                branch: "feat/t1".to_string(),
                worktree_path: "C:\\wt\\t1".to_string(),
                check_cmd: Some("cargo test".to_string()),
                deps_mode: Some("junction".to_string()),
                timeout_min: Some(15.5),
            })
            .expect("create_task");

        assert!(task.id.starts_with("t-"));
        assert_eq!(task.status, "queued");
        assert_eq!(task.files_snapshot, None);

        // Update task with snapshot
        let diff_file = DiffFile {
            path: "src/main.rs".to_string(),
            added: 10,
            removed: 2,
            binary: None,
        };
        let updated_task = store
            .update_task(
                &task.id,
                TaskPatch {
                    status: Some("done".to_string()),
                    files_snapshot: Some(Some(vec![diff_file])),
                    finished_at: Some(Some(now_ms())),
                    ..Default::default()
                },
            )
            .expect("update_task");

        assert_eq!(updated_task.status, "done");
        assert_eq!(updated_task.files_snapshot.as_ref().unwrap().len(), 1);
        assert_eq!(updated_task.files_snapshot.as_ref().unwrap()[0].path, "src/main.rs");

        // Run CRUD (attempts 1, 2, 3)
        let run1 = store
            .create_run(CreateRunInput {
                task_id: task.id.clone(),
                agent: "codex".to_string(),
                brief: "Run 1".to_string(),
                note: None,
                command_policy: None,
                allowed_commands: None,
                session_id: None,
                model: Some("gpt-5".to_string()),
                reasoning_effort: None,
                allowed_read_dirs: None,
                timeout_min: None,
                retry_on_quota: None,
            })
            .expect("create_run 1");
        assert_eq!(run1.attempt, 1);
        assert_eq!(run1.command_policy.as_deref(), Some("ask"));

        let run2 = store
            .create_run(CreateRunInput {
                task_id: task.id.clone(),
                agent: "codex".to_string(),
                brief: "Run 2".to_string(),
                note: Some("second try".to_string()),
                command_policy: Some("auto".to_string()),
                allowed_commands: Some(vec!["git".to_string()]),
                session_id: Some("sess-1".to_string()),
                model: None,
                reasoning_effort: None,
                allowed_read_dirs: None,
                timeout_min: None,
                retry_on_quota: None,
            })
            .expect("create_run 2");
        assert_eq!(run2.attempt, 2);

        let run3 = store
            .create_run(CreateRunInput {
                task_id: task.id.clone(),
                agent: "codex".to_string(),
                brief: "Run 3".to_string(),
                note: None,
                command_policy: None,
                allowed_commands: None,
                session_id: None,
                model: None,
                reasoning_effort: None,
                allowed_read_dirs: None,
                timeout_min: None,
                retry_on_quota: None,
            })
            .expect("create_run 3");
        assert_eq!(run3.attempt, 3);

        let latest = store.latest_run(&task.id).expect("latest_run").expect("some run");
        assert_eq!(latest.id, run3.id);
        assert_eq!(latest.attempt, 3);

        // Update run with nullable patch fields
        let patched_run = store
            .update_run(
                &run3.id,
                RunPatch {
                    status: Some("done".to_string()),
                    pid: Some(Some(1234)),
                    exit_code: Some(Some(0)),
                    duration_ms: Some(Some(5000)),
                    check_passed: Some(Some(true)),
                    input_tokens: Some(Some(1000)),
                    output_tokens: Some(Some(200)),
                    cost_usd: Some(Some(0.015)),
                    final_message: Some(Some("Hoàn tất!".to_string())),
                    ..Default::default()
                },
            )
            .expect("update_run");

        assert_eq!(patched_run.status, "done");
        assert_eq!(patched_run.pid, Some(1234));
        assert_eq!(patched_run.exit_code, Some(0));
        assert_eq!(patched_run.check_passed, Some(true));
        assert_eq!(patched_run.cost_usd, Some(0.015));
        assert_eq!(patched_run.final_message.as_deref(), Some("Hoàn tất!"));
    }

    #[test]
    fn test_event_log_jsonl_append_tail_torn() {
        let (paths, _guard) = temp_paths("events");
        let store = Store::open(paths.clone()).expect("Store::open");
        let run_id = "r-test123";

        // Append 5 events with Vietnamese UTF-8
        for i in 1..=5 {
            let ev = store
                .append_event(
                    run_id,
                    serde_json::json!({
                        "msg": format!("Sự kiện {i} · Hoàn tất · tiếng Việt"),
                        "index": i
                    }),
                )
                .expect("append_event");
            assert_eq!(ev.seq, i);
        }

        // Test read all events
        let all = store.read_events(run_id, None, None).expect("read all");
        assert_eq!(all.len(), 5);
        assert_eq!(all[0].seq, 1);
        assert_eq!(all[4].seq, 5);

        // Test after_seq
        let after_2 = store.read_events(run_id, Some(2), None).expect("after 2");
        assert_eq!(after_2.len(), 3);
        assert_eq!(after_2[0].seq, 3);
        assert_eq!(after_2[2].seq, 5);

        // Test tail = 2
        let tail_2 = store.read_events(run_id, None, Some(2)).expect("tail 2");
        assert_eq!(tail_2.len(), 2);
        assert_eq!(tail_2[0].seq, 4);
        assert_eq!(tail_2[1].seq, 5);

        // Simulate a torn line at EOF
        let log_file = paths.log_file(run_id);
        {
            let mut file = OpenOptions::new().append(true).open(&log_file).unwrap();
            file.write_all(b"{\"runId\":\"r-test123\",\"seq\":6,\"ts\":123456,\"event\":{\"msg\":\"Torn li\n").unwrap();
            file.write_all(b"{\"runId\":\"r-test123\",\"seq\":7,\"ts\":123457,\"event\":{\"msg\":\"Proper event 7\"}}\n").unwrap();
        }

        // Read tail and ensure torn line was cleanly skipped
        let tail_after_torn = store.read_events(run_id, None, Some(3)).expect("tail after torn");
        assert_eq!(tail_after_torn.len(), 3);
        assert_eq!(tail_after_torn[0].seq, 4);
        assert_eq!(tail_after_torn[1].seq, 5);
        assert_eq!(tail_after_torn[2].seq, 7);

        // Test reopening Store picks up next seq correctly
        let store2 = Store::open(paths).expect("Store::open 2");
        let ev8 = store2
            .append_event(run_id, serde_json::json!({"msg": "event 8"}))
            .expect("append_event store2");
        assert_eq!(ev8.seq, 8);
    }

    #[test]
    fn test_model_usage_and_summarize() {
        let (paths, _guard) = temp_paths("usage");
        let store = Store::open(paths).expect("Store::open");
        let db = store.db.lock().unwrap();

        // Insert run_model_usage rows for t-1 (measured with tokens)
        db.execute(
            r#"INSERT INTO run_model_usage
               (runId, taskId, agent, model, provider, day, inputTokens, cachedInputTokens, outputTokens, reasoningTokens, tokenSource, credits, billable, creditSource, updatedAt)
               VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"#,
            &[
                "r-1".into(),
                "t-1".into(),
                "codex".into(),
                "gpt-5".into(),
                "openai".into(),
                "2026-11-15".into(),
                1000u64.into(),
                100u64.into(),
                250u64.into(),
                50u64.into(),
                "measured".into(),
                0.05f64.into(),
                true.into(),
                "converted".into(),
                now_ms().into(),
            ],
        )
        .expect("insert usage t-1 m1");

        db.execute(
            r#"INSERT INTO run_model_usage
               (runId, taskId, agent, model, provider, day, inputTokens, cachedInputTokens, outputTokens, reasoningTokens, tokenSource, credits, billable, creditSource, updatedAt)
               VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"#,
            &[
                "r-1".into(),
                "t-1".into(),
                "codex".into(),
                "gpt-5-mini".into(),
                "openai".into(),
                "2026-11-15".into(),
                200u64.into(),
                BindVal::Null,
                50u64.into(),
                BindVal::Null,
                "reported".into(),
                BindVal::Null,
                BindVal::Null,
                BindVal::Null,
                now_ms().into(),
            ],
        )
        .expect("insert usage t-1 m2");

        // Insert row for t-2 with null tokens
        db.execute(
            r#"INSERT INTO run_model_usage
               (runId, taskId, agent, model, provider, day, inputTokens, cachedInputTokens, outputTokens, reasoningTokens, tokenSource, credits, billable, creditSource, updatedAt)
               VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"#,
            &[
                "r-2".into(),
                "t-2".into(),
                "qoder".into(),
                "claude-3-7-sonnet".into(),
                BindVal::Null,
                "2026-11-15".into(),
                BindVal::Null,
                BindVal::Null,
                BindVal::Null,
                BindVal::Null,
                "reported".into(),
                BindVal::Null,
                BindVal::Null,
                BindVal::Null,
                now_ms().into(),
            ],
        )
        .expect("insert usage t-2");

        drop(db);

        // Test list_model_usage by single task_id
        let usage_t1 = store.list_model_usage(Some("t-1"), None).expect("list_model_usage t-1");
        assert_eq!(usage_t1.len(), 2);
        assert_eq!(usage_t1[0].model, "gpt-5");
        assert_eq!(usage_t1[0].input_tokens, Some(1000));
        assert_eq!(usage_t1[0].output_tokens, Some(250));

        // Test list_model_usage by task_ids slice
        let task_ids = vec!["t-1".to_string(), "t-2".to_string()];
        let usage_both = store.list_model_usage(None, Some(&task_ids)).expect("list_model_usage both");
        assert_eq!(usage_both.len(), 3);

        // Test summarize_task_usage
        let summaries = store
            .summarize_task_usage(&["t-1".to_string(), "t-2".to_string(), "t-empty".to_string()])
            .expect("summarize_task_usage");

        assert_eq!(summaries.len(), 2);

        let s1 = summaries.iter().find(|s| s.task_id == "t-1").expect("summary t-1");
        assert_eq!(s1.total_tokens, Some(1500)); // 1000+250 + 200+50 = 1500
        assert!(s1.measured);
        assert_eq!(s1.model.as_deref(), Some("gpt-5")); // 1250 tokens > 250 tokens

        let s2 = summaries.iter().find(|s| s.task_id == "t-2").expect("summary t-2");
        assert_eq!(s2.total_tokens, None); // no token-bearing rows -> None
        assert!(!s2.measured);
        assert_eq!(s2.model, None);
    }

    #[test]
    fn visit_events_streams_without_creating_logs_dir_and_matches_read_events() {
        let (paths, _guard) = temp_paths("visit-events");
        let logs_dir = paths.data_dir.join("logs");
        let store = Store::open(paths).unwrap();

        let mut missing = Vec::new();
        store
            .visit_events("r-missing", None, |ev| missing.push(ev))
            .unwrap();
        assert!(missing.is_empty());
        assert!(!logs_dir.exists(), "reading missing run must not create logs/");

        store
            .append_event("r-1", serde_json::json!({"kind":"message","text":"one"}))
            .unwrap();
        store
            .append_event("r-1", serde_json::json!({"kind":"message","text":"two"}))
            .unwrap();
        store
            .append_event("r-1", serde_json::json!({"kind":"message","text":"three"}))
            .unwrap();

        let mut visited_all = Vec::new();
        store
            .visit_events("r-1", None, |ev| visited_all.push(ev))
            .unwrap();
        let read_all = store.read_events("r-1", None, None).unwrap();
        assert_eq!(visited_all, read_all);

        let mut visited_after = Vec::new();
        store
            .visit_events("r-1", Some(1), |ev| visited_after.push(ev))
            .unwrap();
        let read_after = store.read_events("r-1", Some(1), None).unwrap();
        assert_eq!(visited_after, read_after);
        assert_eq!(visited_after.len(), 2);
    }
}
