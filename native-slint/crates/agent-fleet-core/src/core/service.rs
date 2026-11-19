//! Task service, FIFO scheduler, real runner lifecycle, and quota recovery.

use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::core::store::{
    CreatePlanInput, CreateRunInput, CreateTaskInput, RunPatch, Store, TaskPatch,
};
use crate::core::adapters::{self, AgentAdapter, HeadlessInput};
use crate::core::adapters::fake::FakeAdapter;
use crate::core::adapters::metadata::{
    is_reasoning_level, is_valid_model_id, apply_model_arg, apply_reasoning_arg,
    configured_model, reported_concrete_model, with_metadata,
};
use crate::core::adapters::permissions::{
    validate_command_options, validate_allowed_read_dirs, validate_agent_command_policy,
    agy_command_args, dsh_command_args, has_dsh_full_access, CommandArgs, CommandOptions,
};
use crate::core::process::{is_alive, process_image, kill_tree};
use crate::core::runner::{RunAttemptContext, RunAttemptInput, RunnerTimeouts, run_attempt};
use crate::core::{quota, token_meter, usage, worktree};
use crate::core::{new_id, now_ms, CoreBus, CorePaths, FleetConfig, FleetError};
use crate::protocol::{
    AgentInfo, BusMsg, MergeResult, Plan, ReasoningOptions, Run, Task, TaskDiffResponse, TaskResult,
};

#[derive(Clone, Debug, Default)]
pub struct RunTaskOptions {
    pub plan_id: String,
    pub agent: String,
    pub title: String,
    pub brief: String,
    pub check_cmd: Option<String>,
    pub model: Option<String>,
    pub reasoning_effort: Option<Option<String>>,
    pub deps_mode: Option<String>,
    pub timeout_min: Option<Option<f64>>,
    pub retry_on_quota: Option<bool>,
    pub command_policy: Option<String>,
    pub allowed_commands: Option<Vec<String>>,
    pub allowed_read_dirs: Option<Vec<String>>,
}

#[derive(Clone, Debug, Default)]
pub struct RetryTaskOptions {
    pub agent: Option<String>,
    pub note: String,
    pub resume_session: Option<bool>,
    pub model: Option<String>,
    pub reasoning_effort: Option<Option<String>>,
    pub timeout_min: Option<Option<f64>>,
    pub retry_on_quota: Option<bool>,
    pub command_policy: Option<String>,
    pub allowed_commands: Option<Vec<String>>,
    pub allowed_read_dirs: Option<Vec<String>>,
}

struct ActiveAttempt {
    #[allow(dead_code)]
    run_id: String,
    #[allow(dead_code)]
    task_id: String,
    agent: String,
    aborted: Arc<AtomicBool>,
    job: Arc<Mutex<Option<crate::win_pty::JobGuard>>>,
    finished: Arc<(Mutex<bool>, Condvar)>,
}

pub struct TaskService {
    store: Arc<Store>,
    bus: CoreBus,
    paths: CorePaths,
    config: FleetConfig,
    fake_agent_script: Option<PathBuf>,
    active_attempts: Arc<Mutex<HashMap<String, Arc<ActiveAttempt>>>>,
    task_locks: Arc<Mutex<HashMap<String, Arc<Mutex<()>>>>>,
    closed: Arc<AtomicBool>,
    weak_self: Mutex<Option<std::sync::Weak<TaskService>>>,
    worktree_guards: Arc<Mutex<Vec<(u64, Arc<dyn Fn(&str) + Send + Sync>)>>>,
    next_guard_id: Arc<AtomicU64>,
    quota_timers: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
    pending_samples: Arc<Mutex<Vec<std::thread::JoinHandle<()>>>>,
    codex_snapshot: Arc<Mutex<Option<QuotaSnapshot>>>,
}

#[derive(Clone)]
struct QuotaSnapshot {
    at: u64,
    windows: Vec<quota::QuotaWindow>,
}

fn budget_brief(agent: &str, args: &[String], minutes: f64, text: &str) -> String {
    if agent == "fake" { return text.to_string(); }
    let guidance = if agent == "dsh" && !has_dsh_full_access(args) {
        " Windows workspace-write sandbox (escalation disabled): edit inside the worktree via file tools; linked worktree .git/ sits outside and Node/Vite named pipes (e.g. vitest) fail with spawn EPERM — do not run git add/commit or vitest here, write your commit message to .fleet/commit-message.txt (UTF-8), and Fleet will commit and run the check command outside the sandbox when done."
    } else { "" };
    format!("Time budget: at most {minutes} minutes for this attempt.{guidance}\n\n{text}")
}

fn normalize_repo_path(repo_path: &str) -> PathBuf {
    let p = Path::new(repo_path);
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(p)
    } else {
        p.to_path_buf()
    };
    let mut out = PathBuf::new();
    for comp in abs.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            c => out.push(c.as_os_str()),
        }
    }
    let s = out.to_string_lossy();
    if let Some(stripped) = s.strip_prefix(r"\\?\") {
        PathBuf::from(stripped)
    } else {
        out
    }
}

fn assert_model_id(model: Option<&str>) -> Result<(), FleetError> {
    if model.is_some_and(|m| !is_valid_model_id(m)) {
        return Err(FleetError::bad_request("Invalid model id"));
    }
    Ok(())
}

fn assert_timeout_min(timeout: Option<Option<f64>>) -> Result<(), FleetError> {
    if let Some(Some(min)) = timeout {
        if min <= 0.0 || min > 1440.0 || !min.is_finite() {
            return Err(FleetError::bad_request(
                "Invalid timeout: must be a positive number up to 1440 minutes",
            ));
        }
    }
    Ok(())
}

impl TaskService {
    pub fn new(
        store: Arc<Store>,
        bus: CoreBus,
        paths: CorePaths,
        config: FleetConfig,
        fake_agent_script: Option<PathBuf>,
    ) -> Arc<Self> {
        let svc = Arc::new(Self {
            store,
            bus,
            paths,
            config,
            fake_agent_script,
            active_attempts: Arc::new(Mutex::new(HashMap::new())),
            task_locks: Arc::new(Mutex::new(HashMap::new())),
            closed: Arc::new(AtomicBool::new(false)),
            weak_self: Mutex::new(None),
            worktree_guards: Arc::new(Mutex::new(Vec::new())),
            next_guard_id: Arc::new(AtomicU64::new(1)),
            quota_timers: Arc::new(Mutex::new(HashMap::new())),
            pending_samples: Arc::new(Mutex::new(Vec::new())),
            codex_snapshot: Arc::new(Mutex::new(None)),
        });
        *svc.weak_self.lock().unwrap() = Some(Arc::downgrade(&svc));
        svc
    }

    pub fn paths(&self) -> &CorePaths {
        &self.paths
    }

    pub fn config(&self) -> &FleetConfig {
        &self.config
    }

    pub fn effective_config(&self) -> FleetConfig {
        if self.paths.config().is_file() {
            self.paths.load_config().unwrap_or_else(|_| self.config.clone())
        } else {
            self.config.clone()
        }
    }

    pub fn add_worktree_guard(&self, guard: Arc<dyn Fn(&str) + Send + Sync>) -> u64 {
        let id = self.next_guard_id.fetch_add(1, Ordering::SeqCst);
        self.worktree_guards
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((id, guard));
        id
    }

    pub fn remove_worktree_guard(&self, id: u64) {
        self.worktree_guards
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(entry_id, _)| *entry_id != id);
    }

    pub(crate) fn run_worktree_guards(&self, task_id: &str) {
        let guards: Vec<_> = self
            .worktree_guards
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(_, g)| g.clone())
            .collect();
        for guard in guards {
            guard(task_id);
        }
    }

    pub fn resolve_pty_target(
        &self,
        task_id: &str,
    ) -> Result<crate::core::pty_manager::PtyTarget, FleetError> {
        let task = self.task(task_id)?;
        let run = self
            .store
            .latest_run(task_id)
            .map_err(|e| FleetError::internal(e.to_string()))?;
        let cfg = self.effective_config();
        let bin = cfg
            .agents
            .get(&task.agent)
            .and_then(|c| c.bin.as_deref())
            .unwrap_or("");
        if task.agent == "fake" || bin.is_empty() {
            return Ok(crate::core::pty_manager::PtyTarget {
                cmd: "cmd.exe".to_string(),
                args: Vec::new(),
                cwd: task.worktree_path,
                env: Vec::new(),
            });
        }
        let adapter = crate::core::adapters::get_adapter(&task.agent);
        let model = run.as_ref().and_then(|r| r.model.as_deref());
        let effort = run.as_ref().and_then(|r| r.reasoning_effort.as_deref());
        let session_id = run.as_ref().and_then(|r| r.session_id.as_deref());
        let mut spec = adapter.interactive(&crate::core::adapters::InteractiveInput {
            bin,
            cwd: &task.worktree_path,
            session_id,
            model,
        });
        spec.args = crate::core::adapters::metadata::apply_model_arg(&spec.args, model)?;
        spec.args = crate::core::adapters::metadata::apply_reasoning_arg(
            &task.agent,
            &spec.args,
            effort,
            model,
        )?;
        let final_args = if task.agent == "agy" {
            if let Some(ref r) = run {
                let plan = self.plan(&task.plan_id)?;
                let opts = crate::core::adapters::permissions::CommandOptions {
                    command_policy: r.command_policy.clone(),
                    allowed_commands: r.allowed_commands.clone(),
                    allowed_read_dirs: r.allowed_read_dirs.clone(),
                };
                crate::core::adapters::permissions::agy_command_args(
                    &spec.args,
                    &opts,
                    task.check_cmd.as_deref(),
                    &task.worktree_path,
                    Some(&plan.repo_path),
                    r.allowed_read_dirs.as_deref(),
                )?
                .args
            } else {
                spec.args
            }
        } else if task.agent == "dsh" {
            if let Some(ref r) = run {
                let opts = crate::core::adapters::permissions::CommandOptions {
                    command_policy: r.command_policy.clone(),
                    allowed_commands: r.allowed_commands.clone(),
                    allowed_read_dirs: r.allowed_read_dirs.clone(),
                };
                crate::core::adapters::permissions::dsh_command_args(&spec.args, &opts).args
            } else {
                spec.args
            }
        } else {
            spec.args
        };
        Ok(crate::core::pty_manager::PtyTarget {
            cmd: spec.cmd,
            args: final_args,
            cwd: task.worktree_path,
            env: Vec::new(),
        })
    }

    fn schedule(&self) {
        if let Some(arc) = self
            .weak_self
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|w| w.upgrade())
        {
            arc.schedule_queued();
        }
    }

    fn assert_open(&self) -> Result<(), FleetError> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(FleetError::invalid_state("Task service is closed"));
        }
        Ok(())
    }

    fn with_task<T, F>(&self, task_id: &str, f: F) -> Result<T, FleetError>
    where
        F: FnOnce() -> Result<T, FleetError>,
    {
        let mutex = {
            let mut locks = self.task_locks.lock().unwrap();
            locks
                .entry(task_id.to_string())
                .or_insert_with(|| Arc::new(Mutex::new(())))
                .clone()
        };
        let _guard = mutex.lock().unwrap();
        f()
    }

    fn resolve_fake_agent_script(&self) -> Option<PathBuf> {
        if let Some(ref path) = self.fake_agent_script {
            if path.is_file() {
                return Some(path.clone());
            }
        }
        if let Ok(env_path) = std::env::var("FLEET_FAKE_AGENT_SCRIPT") {
            let p = PathBuf::from(env_path.trim());
            if p.is_file() {
                return Some(p);
            }
        }
        let mut anchors = Vec::new();
        if let Ok(exe) = std::env::current_exe() {
            if let Some(parent) = exe.parent() {
                anchors.push(parent.to_path_buf());
            }
        }
        if let Ok(cwd) = std::env::current_dir() {
            anchors.push(cwd);
        }
        if let Some(manifest) = option_env!("CARGO_MANIFEST_DIR") {
            if let Some(repo_root) = crate::core::find_repo_root_from(manifest) {
                anchors.push(repo_root);
            }
            anchors.push(PathBuf::from(manifest));
        }
        for anchor in anchors {
            let mut cursor = Some(anchor.as_path());
            while let Some(dir) = cursor {
                let candidate = dir.join("test").join("fixtures").join("fake-agent.mjs");
                if candidate.is_file() {
                    return Some(candidate);
                }
                let candidate_renew = dir.join("test").join("fixtures").join("renew-agent.mjs");
                if candidate_renew.is_file() {
                    return Some(candidate_renew);
                }
                cursor = dir.parent();
            }
        }
        None
    }

    fn resolve_node_bin(&self) -> PathBuf {
        if let Ok(env_bin) = std::env::var("FLEET_NODE_BIN") {
            let p = PathBuf::from(env_bin.trim());
            if p.is_file() {
                return p;
            }
        }
        if let Some(bin) = crate::win_pty::find_node_binary() {
            return bin;
        }
        PathBuf::from("node.exe")
    }

    fn available(&self, agent: &str) -> Result<(), FleetError> {
        if agent == "fake" { return Ok(()); }
        let config = self.effective_config();
        let cfg = config.agents.get(agent).cloned().unwrap_or_default();
        if cfg.bin.as_deref().is_none_or(|b| b.trim().is_empty()) {
            return Err(FleetError::agent_unavailable(format!("Agent {agent} has no executable")));
        }
        let detect = adapters::get_adapter(agent).detect(&cfg);
        if !detect.ok {
            return Err(FleetError::agent_unavailable(detect.reason.unwrap_or_else(|| format!("Agent {agent} is unavailable"))));
        }
        Ok(())
    }

    fn verify_model(&self, agent: &str, model: Option<&str>, inherited: bool) -> Result<bool, FleetError> {
        let Some(m) = model.filter(|_| agent != "fake") else { return Ok(false); };
        let config = self.effective_config();
        let bin = config.agents.get(agent).and_then(|cfg| cfg.bin.as_deref()).unwrap_or("");
        let list = usage::list_agent_models(&self.paths, agent, bin, false, now_ms());
        let route = if matches!(agent, "dsh" | "opencode") { m.split('#').next().unwrap_or(m) } else { m };
        if list.verified && !list.ids.iter().any(|id| id.id == route || id.id == m) && !inherited {
            return Err(FleetError::bad_request("Model is not in the verified list"));
        }
        Ok(list.verified)
    }

    fn verify_reasoning(
        &self,
        agent: &str,
        model: Option<&str>,
        effort: Option<&str>,
        inherited: bool,
    ) -> Result<(), FleetError> {
        let Some(effort) = effort else {
            return Ok(());
        };
        if !is_reasoning_level(effort) {
            return Err(FleetError::bad_request("Invalid thinking level"));
        }
        let opts = self.reasoning_options(agent, model);
        if inherited && opts.levels.is_empty() {
            return Ok(());
        }
        if !opts.levels.iter().any(|l| l == effort) {
            return Err(FleetError::bad_request(
                "Thinking level is not supported by the selected model",
            ));
        }
        Ok(())
    }

    fn task(&self, id: &str) -> Result<Task, FleetError> {
        self.store
            .get_task(id)?
            .ok_or_else(|| FleetError::not_found(format!("Task not found: {id}")))
    }

    fn plan(&self, id: &str) -> Result<Plan, FleetError> {
        self.store
            .get_plan(id)?
            .ok_or_else(|| FleetError::not_found(format!("Plan not found: {id}")))
    }

    fn latest(&self, task_id: &str) -> Result<Run, FleetError> {
        self.store
            .latest_run(task_id)?
            .ok_or_else(|| FleetError::invalid_state("Task has no run"))
    }

    fn append_event(&self, run_id: &str, event: Value) -> Result<u64, FleetError> {
        let stored = self.store.append_event(run_id, event)?;
        let ts = stored.ts;
        let run = self
            .store
            .get_run(run_id)?
            .ok_or_else(|| FleetError::not_found("Run not found"))?;
        self.bus.emit(BusMsg::Event {
            task_id: run.task_id,
            stored,
        });
        Ok(ts)
    }

    fn update_task(&self, id: &str, patch: TaskPatch) -> Result<Task, FleetError> {
        let task = self.store.update_task(id, patch)?;
        self.bus.emit(BusMsg::Task { task: task.clone() });
        Ok(task)
    }

    fn update_run(&self, id: &str, patch: RunPatch) -> Result<Run, FleetError> {
        let run = self.store.update_run(id, patch)?;
        self.bus.emit(BusMsg::Run { run: run.clone() });
        Ok(run)
    }

    fn capture_files(&self, task: &Task) -> Result<(), FleetError> {
        let plan = self.plan(&task.plan_id)?;
        if let Ok((files, _)) =
            worktree::diff_worktree(Path::new(&task.worktree_path), &plan.base_branch)
        {
            let _ = self.update_task(
                &task.id,
                TaskPatch {
                    files_snapshot: Some(Some(files)),
                    files_snapshot_at: Some(Some(now_ms())),
                    ..Default::default()
                },
            );
        }
        Ok(())
    }

    fn owns_pid(&self, run: &Run) -> bool {
        let Some(image) = run.pid.and_then(|pid| process_image(pid as u32)) else { return false; };
        if run.agent == "fake" && image == "node.exe" { return true; }
        if run.agent == "dsh" {
            let current = std::env::current_exe().ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
            if image == "node.exe" || current.as_deref() == Some(image.as_str()) { return true; }
        }
        self.effective_config().agents.get(&run.agent).and_then(|cfg| cfg.bin.as_deref())
            .and_then(|bin| Path::new(bin).file_name()).is_some_and(|name| image == name.to_string_lossy().to_lowercase())
    }

    fn stop_attempt(&self, task: &Task) -> Result<(), FleetError> {
        self.clear_quota_timer(&task.id);
        let run = self.latest(&task.id)?;
        let attempt = {
            let guard = self.active_attempts.lock().unwrap();
            guard.get(&run.id).cloned()
        };
        if let Some(att) = attempt {
            att.aborted.store(true, Ordering::SeqCst);
            if let Some(job) = att.job.lock().unwrap().as_ref() {
                let _ = job.terminate(1);
            }
            let (lock, cvar) = &*att.finished;
            let mut done = lock.lock().unwrap();
            while !*done {
                done = cvar.wait(done).unwrap();
            }
        } else {
            if run.status == "running" && run.pid.is_some() {
                let pid = run.pid.unwrap() as u32;
                if is_alive(pid) {
                    let _ = kill_tree(pid);
                }
            }
            self.finish(&run, RunPatch {
                status: Some("interrupted".to_string()),
                ..Default::default()
            })?;
        }
        Ok(())
    }

    fn finish(&self, run: &Run, patch: RunPatch) -> Result<(), FleetError> {
        let ended_at = patch.ended_at.unwrap_or_else(|| Some(now_ms()));
        let duration_ms = match (run.started_at, ended_at) {
            (Some(start), Some(end)) if end >= start => Some(end - start),
            _ => None,
        };
        let mut run_patch = patch.clone();
        if run_patch.ended_at.is_none() {
            run_patch.ended_at = Some(ended_at);
        }
        if run_patch.duration_ms.is_none() {
            run_patch.duration_ms = Some(duration_ms);
        }
        let updated_run = self.store.update_run(&run.id, run_patch)?;
        self.bus.emit(BusMsg::Run {
            run: updated_run.clone(),
        });

        let task = self.task(&run.task_id)?;
        let latest = self
            .store
            .latest_run(&task.id)?
            .unwrap_or_else(|| updated_run.clone());
        if latest.id == run.id && task.status != "merged" && task.status != "discarded" {
            let new_task_status = match updated_run.status.as_str() {
                "done" => "review",
                "timeout" => "timeout",
                "failed" if updated_run.error_category.as_deref() == Some("quota") => "quota",
                other => other,
            };
            let updated_task = self.store.update_task(
                &task.id,
                TaskPatch {
                    status: Some(new_task_status.to_string()),
                    finished_at: Some(ended_at),
                    ..Default::default()
                },
            )?;
            self.bus.emit(BusMsg::Task { task: updated_task });
        }

        self.append_event(
            &run.id,
            serde_json::json!({
                "kind": "status",
                "status": updated_run.status,
            }),
        )?;
        if latest.id == run.id && updated_run.retry_on_quota == Some(true) && self.task(&task.id)?.status == "quota" {
            self.arm_quota_timer(&task, &updated_run);
        }
        Ok(())
    }

    fn clear_quota_timer(&self, task_id: &str) {
        if let Some(cancel) = self.quota_timers.lock().unwrap().remove(task_id) {
            cancel.store(true, Ordering::SeqCst);
        }
    }

    fn arm_quota_timer(&self, task: &Task, run: &Run) {
        const MAX_DELAY: u64 = 12 * 3_600_000;
        let now = now_ms();
        let Some(reset_at) = run.quota_reset_at.filter(|at| *at <= now.saturating_add(MAX_DELAY)) else { return; };
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut timers = self.quota_timers.lock().unwrap();
            if self.closed.load(Ordering::SeqCst) { return; }
            if let Some(old) = timers.insert(task.id.clone(), cancel.clone()) { old.store(true, Ordering::SeqCst); }
        }
        let delay = (reset_at as i64 - now as i64 + 1000).clamp(50, MAX_DELAY as i64) as u64;
        let weak = self.weak_self.lock().unwrap().clone();
        let closed = self.closed.clone();
        let task_id = task.id.clone();
        let run_id = run.id.clone();
        std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_millis(delay);
            loop {
                if cancel.load(Ordering::SeqCst) || closed.load(Ordering::SeqCst) { return; }
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() { break; }
                std::thread::sleep(remaining.min(Duration::from_millis(50)));
            }
            if let Some(service) = weak.and_then(|w| w.upgrade()) {
                let _ = service.retry_inner(&task_id, RetryTaskOptions {
                    note: "Tự động chạy lại sau khi reset hạn mức".into(), ..Default::default()
                }, Some((&run_id, &cancel)));
                let mut timers = service.quota_timers.lock().unwrap();
                if timers.get(&task_id).is_some_and(|flag| Arc::ptr_eq(flag, &cancel)) { timers.remove(&task_id); }
            }
        });
    }

    fn quota_snapshot(paths: &CorePaths, agent: &str, bin: &str) -> Option<QuotaSnapshot> {
        let at = now_ms();
        let windows = if agent == "agy" {
            let version = quota::agy_version(bin);
            quota::agy_status_reports(bin, paths, &version, true).into_iter().filter(|report| report.ok)
                .flat_map(|report| quota::parse_agy_status(&report.stdout)).collect::<Vec<_>>()
        } else {
            let report = quota::codex_status(bin);
            if report.ok { quota::parse_codex_status(&report.stdout) } else { vec![] }
        };
        (!windows.is_empty()).then_some(QuotaSnapshot { at, windows })
    }

    fn sample_quota(&self, run: &Run, bin: &str, before: Option<QuotaSnapshot>, aborted: &AtomicBool) -> Result<(), FleetError> {
        let Some(started_at) = run.started_at else { return Ok(()); };
        let Some(ended_at) = run.ended_at else { return Ok(()); };
        if aborted.load(Ordering::SeqCst) { return Ok(()); }
        let rollout = if run.agent == "codex" {
            run.session_id.as_deref().and_then(|id| crate::core::resolve_codex_home()
                .and_then(|home| quota::read_codex_rollout(id, &home.join("sessions"))))
        } else { None };
        let windows = if let Some(rollout) = rollout {
            rollout.into_iter().map(|w| quota::QuotaWindowInput {
                group: "Codex".into(), window: w.window, before_used_pct: w.before_used_pct,
                after_used_pct: w.after_used_pct, before_at: w.before_at, after_at: w.after_at, reset_at: w.reset_at,
            }).collect::<Vec<_>>()
        } else {
            let after = Self::quota_snapshot(&self.paths, &run.agent, bin);
            if run.agent == "codex" { *self.codex_snapshot.lock().unwrap() = after.clone(); }
            // A first fallback is a baseline only; never fabricate a delta.
            let (Some(before), Some(after)) = (before, after) else { return Ok(()); };
            after.windows.iter().filter(|end| matches!(end.window.as_str(), "5h" | "week")).filter_map(|end| {
                let start = before.windows.iter().find(|start| start.group == end.group && start.window == end.window)?;
                Some(quota::QuotaWindowInput {
                    group: end.group.clone(), window: end.window.clone(), before_used_pct: 100.0 - start.remaining_pct?,
                    after_used_pct: 100.0 - end.remaining_pct?, before_at: before.at, after_at: after.at,
                    reset_at: start.reset_at.as_deref().or(end.reset_at.as_deref()).and_then(quota::parse_timestamp),
                })
            }).collect()
        };
        if aborted.load(Ordering::SeqCst) { return Ok(()); }
        let all_rows = self.store.list_model_usage(None, None)?;
        let tokens = |id: &str| all_rows.iter().filter(|row| row.run_id == id)
            .map(|row| row.input_tokens.unwrap_or(0).saturating_add(row.output_tokens.unwrap_or(0)))
            .fold(0u64, u64::saturating_add);
        let overlapping_tokens = self.store.list_runs(None, None)?.iter().filter(|other|
            other.id != run.id && other.agent == run.agent && other.started_at.is_some_and(|at| at <= ended_at)
                && other.ended_at.unwrap_or(ended_at) >= started_at)
            .map(|other| tokens(&other.id)).fold(0u64, u64::saturating_add);
        let rows = all_rows.iter().filter(|row| row.run_id == run.id).collect::<Vec<_>>();
        let history = self.store.list_quota_samples(&run.agent, ended_at.saturating_sub(30 * 86_400_000))?;
        let group = |model: &str| {
            let name = model.to_ascii_lowercase();
            if name.contains("argon") { "GEMINI 4 ARGON".to_string() }
            else if name.contains("claude") || name.contains("gpt") { "CLAUDE AND GPT MODELS".to_string() }
            else if name.contains("gemini") { "GEMINI MODELS".to_string() } else { model.to_string() }
        };
        for row in &rows {
            let tokens = row.input_tokens.unwrap_or(0).saturating_add(row.output_tokens.unwrap_or(0));
            if tokens == 0 { continue; }
            let same_group_tokens = rows.iter().filter(|other| other.model != row.model
                && (run.agent == "codex" || group(&other.model) == group(&row.model)))
                .map(|other| other.input_tokens.unwrap_or(0).saturating_add(other.output_tokens.unwrap_or(0)))
                .fold(0u64, u64::saturating_add);
            let input = quota::QuotaSamplingInput {
                run_id: run.id.clone(), agent: run.agent.clone(), model: row.model.clone(), tokens,
                started_at, ended_at, overlapping_tokens: overlapping_tokens.saturating_add(same_group_tokens),
                windows: windows.iter().filter(|w| run.agent == "codex" || w.group == group(&row.model) || w.group == row.model).cloned().collect(),
                history: history.clone(),
            };
            for sample in quota::build_quota_samples(&input) { self.store.add_quota_sample(sample)?; }
        }
        Ok(())
    }

    pub fn settle_quota_samples(&self) {
        loop {
            let batch = std::mem::take(&mut *self.pending_samples.lock().unwrap());
            if batch.is_empty() { break; }
            for handle in batch { let _ = handle.join(); }
        }
    }

    fn prepare_command(&self, run: &Run, task: &Task, plan: &Plan, args: &[String]) -> Result<CommandArgs, FleetError> {
        let options = CommandOptions {
            command_policy: run.command_policy.clone(),
            allowed_commands: run.allowed_commands.clone(),
            allowed_read_dirs: run.allowed_read_dirs.clone(),
        };
        let approval = match run.agent.as_str() {
            "agy" => agy_command_args(args, &options, task.check_cmd.as_deref(), &task.worktree_path,
                Some(&plan.repo_path), run.allowed_read_dirs.as_deref())?,
            "dsh" => dsh_command_args(args, &options),
            _ => CommandArgs { args: args.to_vec(), rules: vec![] },
        };
        if let Some(model) = &run.model {
            self.append_event(&run.id, serde_json::json!({"kind":"model", "model":model, "source":"selected"}))?;
        }
        if !approval.rules.is_empty() {
            self.append_event(&run.id, serde_json::json!({"kind":"tool", "name":"command_permissions",
                "detail":format!("{} {}: {} (session only)", if run.agent == "dsh" { "DSH" } else { "AGY" },
                    run.command_policy.as_deref().unwrap_or("ask"), approval.rules.join(", "))}))?;
        }
        Ok(approval)
    }

    fn record_reported_model(&self, run: &Run, observed: &[Value], usage_models: &[String]) -> Result<Option<String>, FleetError> {
        let reported_model = reported_concrete_model(observed, run.model.as_deref())
            .or_else(|| usage_models.first().cloned());
        let summary = crate::protocol::model_display_summary(run.model.as_deref(), reported_model.as_deref(), &[]);
        if summary.mismatch {
            self.append_event(&run.id, serde_json::json!({"kind":"warning", "code":"model_mismatch",
                "text":format!("Model yêu cầu là {}, nhưng CLI chạy thực tế bằng {}",
                    summary.requested.unwrap_or_default(), summary.actual.unwrap_or_default())}))?;
        }
        Ok(reported_model)
    }

    fn execute_run(
        &self,
        run: &Run,
        task: &Task,
        attempt: &ActiveAttempt,
    ) -> Result<(), FleetError> {
        let effective_cfg = self.effective_config();
        let cfg = effective_cfg.agents.get(&run.agent).cloned().unwrap_or_default();
        let node_bin = self.resolve_node_bin().to_string_lossy().into_owned();
        let bin = if run.agent == "fake" { node_bin.as_str() } else { cfg.bin.as_deref().unwrap_or("") };
        let args = apply_model_arg(&cfg.extra_args, run.model.as_deref())?;
        let args = apply_reasoning_arg(&run.agent, &args, run.reasoning_effort.as_deref(), run.model.as_deref())?;
        let plan = self.plan(&task.plan_id)?;
        let approval = self.prepare_command(run, task, &plan, &args)?;
        let minutes = run.timeout_min.unwrap_or(effective_cfg.timeouts.total_min);
        let brief = budget_brief(&run.agent, &approval.args, minutes, &run.brief);
        let note = run.note.as_deref().unwrap_or("");
        let prompt = budget_brief(&run.agent, &approval.args, minutes,
            if run.session_id.is_some() && !note.is_empty() && run.agent != "fake" { note } else { &run.brief });
        let brief_file = self.paths.brief_file(&run.id).to_string_lossy().into_owned();
        let input = HeadlessInput { bin, extra_args: &approval.args, brief: &prompt,
            brief_file: &brief_file, cwd: &task.worktree_path, session_id: run.session_id.as_deref() };
        let mut spec = adapters::get_adapter(&run.agent).headless(&input)?;
        if run.agent == "fake" {
            if let Some(script) = self.resolve_fake_agent_script() {
                spec.args[0] = script.to_string_lossy().into_owned();
                spec.cmd = node_bin.clone();
            }
        }
        let codex_before = self.codex_snapshot.lock().unwrap().clone()
            .filter(|snapshot| now_ms().saturating_sub(snapshot.at) < 60_000);
        let mut before = None;
        let mut spawn_error = None;
        let mut event_error = None;
        let mut observed_events = Vec::new();
        let mut recorder = usage::UsageRecorder::new(&self.store, usage::UsageContext {
            run_id: run.id.clone(), task_id: task.id.clone(), agent: run.agent.clone(), selected_model: run.model.clone(),
        });
        let mut on_row = |row| self.bus.emit(BusMsg::ModelUsage { task_id: task.id.clone(), row });
        let mut on_spawn = |pid, job| {
            *attempt.job.lock().unwrap() = Some(job);
            let result = self.update_run(&run.id, RunPatch {
                pid: Some(Some(pid as u64)), started_at: Some(Some(now_ms())), status: Some("running".into()), ..Default::default()
            }).and_then(|_| self.update_task(&task.id, TaskPatch {
                status: Some("running".into()), finished_at: Some(None), ..Default::default()
            }));
            if let Err(error) = result { spawn_error = Some(error); }
            if run.agent == "agy" {
                let paths = self.paths.clone();
                let bin = bin.to_string();
                before = Some(std::thread::spawn(move || Self::quota_snapshot(&paths, "agy", &bin)));
            }
        };
        let mut on_event = |event: Value| {
            if run.model.is_some() && event["kind"] == "model" && event["source"] == "configured" { return; }
            observed_events.push(event.clone());
            let result = self.append_event(&run.id, event.clone()).and_then(|ts|
                recorder.record(&event, ts, &mut on_row).map_err(|error| FleetError::internal(error.to_string())));
            if let Err(error) = result { event_error = Some(error); }
        };
        let agent = run.agent.clone();
        let selected_model = run.model.clone();
        let prompt_for_meter = prompt.clone();
        let outcome = run_attempt(RunAttemptInput {
            context: RunAttemptContext {
                agent: &run.agent, bin, extra_args: &approval.args, brief: &brief, prompt: Some(&prompt),
                brief_file: &brief_file, cwd: &task.worktree_path, session_id: run.session_id.as_deref(),
                check_cmd: task.check_cmd.as_deref(), aborted: attempt.aborted.clone(),
                timeouts: RunnerTimeouts {
                    total_ms: (minutes * 60_000.0) as u64,
                    idle_ms: (effective_cfg.timeouts.idle_min * 60_000.0) as u64,
                    network_ms: match effective_cfg.timeouts.network_min {
                        Some(0.0) => None,
                        value => Some((value.unwrap_or(5.0) * 60_000.0) as u64),
                    },
                },
                on_spawn: &mut on_spawn, on_event: &mut on_event,
            },
            headless_spec: spec,
            parser_factory: Box::new(move || {
                if agent == "fake" { FakeAdapter.create_parser() }
                else { with_metadata(adapters::get_adapter(&agent).create_parser(), &agent, selected_model.as_deref()) }
            }),
            meter_factory: if run.agent == "qodercli" {
                Some(Box::new(move || token_meter::create_qoder_meter(&prompt_for_meter)))
            } else { None },
            selected_model: run.model.as_deref(), retry_on_qoder_auto_fallback: run.agent == "qodercli",
            is_opencode: run.agent == "opencode",
        });
        let ended_at = now_ms();
        recorder.finalize(&mut on_row).map_err(|error| FleetError::internal(error.to_string()))?;
        let reported_model = self.record_reported_model(run, &observed_events, recorder.observed_reported_models())?;
        let mut branch_warning = None;
        let mut wip_committed = false;
        let aborted = attempt.aborted.load(Ordering::SeqCst);
        if !aborted && outcome.status != "taken_over" && outcome.status != "interrupted" && Path::new(&task.worktree_path).exists() {
            if let Ok(rec) = worktree::reconcile_worktree_on_finish(Path::new(&plan.repo_path), Path::new(&task.worktree_path),
                &plan.base_branch, &task.branch, outcome.status == "timeout", &format!("fleet: {}", task.title)) {
                if !rec.reconciled && rec.actual_branch.as_deref().is_some_and(|b| b != task.branch) {
                    self.update_task(&task.id, TaskPatch { actual_branch: Some(rec.actual_branch.clone()), ..Default::default() })?;
                } else if rec.reconciled && self.task(&task.id)?.actual_branch.is_some() {
                    self.update_task(&task.id, TaskPatch { actual_branch: Some(None), ..Default::default() })?;
                }
                if let Some(warning) = rec.warning {
                    self.append_event(&run.id, serde_json::json!({"kind":"warning", "code":"branch_mismatch", "text":warning}))?;
                    branch_warning = Some(warning);
                }
                wip_committed = outcome.status == "timeout" && rec.commit_created;
            }
        }
        let sample = !aborted && matches!(outcome.status.as_str(), "done" | "failed");
        let status = if aborted { "interrupted".to_string() } else { outcome.status.clone() };
        let current_run = self.store.get_run(&run.id)?.unwrap_or_else(|| run.clone());
        self.finish(&current_run, RunPatch {
            status: Some(status), exit_code: Some(outcome.exit_code), ended_at: Some(Some(ended_at)),
            input_tokens: Some(outcome.input_tokens), output_tokens: Some(outcome.output_tokens), cost_usd: Some(outcome.cost_usd),
            check_passed: Some(outcome.check_passed), final_message: Some(outcome.final_message),
            error_category: Some(outcome.error_category), session_id: Some(outcome.session_id),
            quota_reset_at: Some(outcome.quota_reset_at), quota_reset_text: Some(outcome.quota_reset_text),
            reported_model: Some(reported_model), branch_warning: Some(branch_warning), wip_committed: Some(Some(wip_committed)),
            ..Default::default()
        })?;
        // Register before releasing the scheduler slot so close can join every probe.
        if matches!(run.agent.as_str(), "codex" | "agy") {
            let finished = self.store.get_run(&run.id)?.unwrap_or_else(|| run.clone());
            let bin = bin.to_string();
            let aborted = attempt.aborted.clone();
            let is_codex = run.agent == "codex";
            let service = self.weak_self.lock().unwrap().as_ref().and_then(|w| w.upgrade());
            let handle = std::thread::spawn(move || {
                let before = if is_codex { codex_before } else { before.and_then(|thread| thread.join().ok().flatten()) };
                if sample {
                    if let Some(service) = service { let _ = service.sample_quota(&finished, &bin, before, &aborted); }
                }
            });
            self.pending_samples.lock().unwrap().push(handle);
        }
        // The run is already finished; surfacing these would make the scheduler finish it twice.
        if let Some(error) = spawn_error.or(event_error) {
            eprintln!("Run {} callback failed: {}", run.id, error.message);
        }
        Ok(())
    }

    fn schedule_queued(self: &Arc<Self>) {
        if self.closed.load(Ordering::SeqCst) {
            return;
        }
        let mut attempts = self.active_attempts.lock().unwrap();
        if self.closed.load(Ordering::SeqCst) {
            return;
        }
        let queued_runs = match self.store.list_runs(None, Some("queued")) {
            Ok(runs) => runs,
            Err(_) => return,
        };
        if queued_runs.is_empty() {
            return;
        }
        let effective_config = self.effective_config();
        let max_total = effective_config.max_parallel_total;

        for run in queued_runs {
            if attempts.contains_key(&run.id) {
                continue;
            }
            if attempts.len() >= max_total {
                break;
            }
            let agent_active = attempts.values().filter(|a| a.agent == run.agent).count();
            let agent_limit = effective_config
                .agents
                .get(&run.agent)
                .map(|c| c.max_parallel)
                .unwrap_or(2);
            if agent_active >= agent_limit {
                continue;
            }

            let task = match self.store.get_task(&run.task_id) {
                Ok(Some(t)) => t,
                _ => continue,
            };

            let attempt = Arc::new(ActiveAttempt {
                run_id: run.id.clone(),
                task_id: task.id.clone(),
                agent: run.agent.clone(),
                aborted: Arc::new(AtomicBool::new(false)),
                job: Arc::new(Mutex::new(None)),
                finished: Arc::new((Mutex::new(false), Condvar::new())),
            });

            attempts.insert(run.id.clone(), attempt.clone());

            let service = Arc::clone(self);
            let run_clone = run.clone();
            let task_clone = task.clone();
            let attempt_clone = attempt.clone();

            std::thread::spawn(move || {
                if let Err(error) = service.execute_run(&run_clone, &task_clone, &attempt_clone) {
                    let _ = service.append_event(&run_clone.id, serde_json::json!({"kind":"error", "category":"system", "text":error.message}));
                    let current = service.store.get_run(&run_clone.id).ok().flatten().unwrap_or_else(|| run_clone.clone());
                    let _ = service.finish(&current, RunPatch {
                        status: Some(if attempt_clone.aborted.load(Ordering::SeqCst) { "interrupted" } else { "failed" }.into()),
                        error_category: Some(Some("system".into())), ..Default::default()
                    });
                }

                {
                    let (lock, cvar) = &*attempt_clone.finished;
                    let mut done = lock.lock().unwrap();
                    *done = true;
                    cvar.notify_all();
                }

                {
                    let mut map = service.active_attempts.lock().unwrap();
                    map.remove(&run_clone.id);
                }

                service.schedule();
            });
        }
    }

    pub fn recover(self: &Arc<Self>) -> Result<(), FleetError> {
        self.assert_open()?;
        let running_runs = self.store.list_runs(None, Some("running"))?;
        for run in running_runs {
            {
                let attempts = self.active_attempts.lock().unwrap();
                if attempts.contains_key(&run.id) {
                    continue;
                }
            }
            if let Some(pid) = run.pid {
                let pid_u32 = pid as u32;
                if is_alive(pid_u32) && self.owns_pid(&run) {
                    let _ = kill_tree(pid_u32);
                }
            }
            self.finish(
                &run,
                RunPatch {
                    status: Some("interrupted".to_string()),
                    ..Default::default()
                },
            )?;
        }
        self.schedule();
        Ok(())
    }

    pub fn close(self: &Arc<Self>) {
        self.closed.store(true, Ordering::SeqCst);
        for (_, cancel) in self.quota_timers.lock().unwrap().drain() { cancel.store(true, Ordering::SeqCst); }
        let attempts = {
            let guard = self.active_attempts.lock().unwrap();
            guard.values().cloned().collect::<Vec<_>>()
        };
        for attempt in &attempts {
            attempt.aborted.store(true, Ordering::SeqCst);
            if let Some(job) = attempt.job.lock().unwrap().as_ref() {
                let _ = job.terminate(1);
            }
        }
        for attempt in attempts {
            let (lock, cvar) = &*attempt.finished;
            let mut done = lock.lock().unwrap();
            while !*done { done = cvar.wait(done).unwrap(); }
        }
        self.settle_quota_samples();
    }

    pub fn create_plan(
        &self,
        name: &str,
        repo_path: &str,
        base_branch: Option<&str>,
        deps_mode: Option<&str>,
    ) -> Result<Plan, FleetError> {
        self.assert_open()?;
        let resolved = normalize_repo_path(repo_path);
        let current_br = worktree::current_branch(&resolved)
            .map_err(|e| FleetError::bad_request(format!("Invalid git repository: {e}")))?;
        if base_branch.is_none() && current_br.is_empty() {
            return Err(FleetError::bad_request("Repository has no current branch"));
        }
        let base = base_branch.unwrap_or(&current_br);
        let plan = self.store.create_plan(CreatePlanInput {
            name: name.to_string(),
            repo_path: resolved.to_string_lossy().to_string(),
            base_branch: base.to_string(),
            deps_mode: deps_mode.map(|s| s.to_string()),
        })?;
        self.bus.emit(BusMsg::Plan { plan: plan.clone() });
        Ok(plan)
    }

    pub fn run(self: &Arc<Self>, input: RunTaskOptions) -> Result<Value, FleetError> {
        self.assert_open()?;
        assert_model_id(input.model.as_deref())?;
        assert_timeout_min(input.timeout_min)?;
        validate_command_options(&CommandOptions {
            command_policy: input.command_policy.clone(),
            allowed_commands: input.allowed_commands.clone(),
            allowed_read_dirs: input.allowed_read_dirs.clone(),
        })?;
        let allowed_read_dirs =
            validate_allowed_read_dirs(&serde_json::json!(input.allowed_read_dirs.as_deref().unwrap_or(&[])))?;
        validate_agent_command_policy(
            &input.agent,
            input.command_policy.as_deref(),
            input.allowed_commands.as_deref(),
            &allowed_read_dirs,
        )?;

        let verified = self.verify_model(&input.agent, input.model.as_deref(), false)?;
        let plan = self.plan(&input.plan_id)?;
        self.verify_reasoning(
            &input.agent,
            input.model.as_deref(),
            input.reasoning_effort.as_ref().and_then(|o| o.as_deref()),
            false,
        )?;
        self.available(&input.agent)?;

        let mut id = new_id('t');
        for attempt in 0..6 {
            if attempt == 5 {
                return Err(FleetError::conflict("Could not generate a unique task id"));
            }
            if self.store.get_task(&id)?.is_none() {
                break;
            }
            id = new_id('t');
        }

        let branch = format!("fleet/{}/{}", plan.slug, id);
        let worktree_path = self
            .paths
            .worktree_dir(Path::new(&plan.repo_path), &id);
        let deps_mode = input
            .deps_mode
            .as_deref()
            .or(plan.deps_mode.as_deref())
            .unwrap_or("link");

        worktree::create_worktree(
            Path::new(&plan.repo_path),
            &plan.base_branch,
            &branch,
            &worktree_path,
            Some(deps_mode),
        )?;

        let task = self.store.create_task(CreateTaskInput {
            id: Some(id.clone()),
            plan_id: plan.id.clone(),
            agent: input.agent.clone(),
            title: input.title.clone(),
            branch,
            worktree_path: worktree_path.to_string_lossy().to_string(),
            check_cmd: input.check_cmd.clone(),
            deps_mode: input.deps_mode.clone(),
            timeout_min: input.timeout_min.flatten(),
        })?;
        self.bus.emit(BusMsg::Task { task: task.clone() });

        let run = self.store.create_run(CreateRunInput {
            task_id: id,
            agent: input.agent.clone(),
            brief: input.brief,
            note: None,
            command_policy: input.command_policy,
            allowed_commands: input.allowed_commands,
            session_id: None,
            model: input.model.clone(),
            reasoning_effort: input.reasoning_effort.flatten(),
            allowed_read_dirs: if allowed_read_dirs.is_empty() {
                None
            } else {
                Some(allowed_read_dirs)
            },
            timeout_min: input.timeout_min.flatten(),
            retry_on_quota: input.retry_on_quota,
        })?;
        self.bus.emit(BusMsg::Run { run });

        self.schedule();

        let mut val = serde_json::to_value(&task)
            .map_err(|e| FleetError::internal(format!("Serialization error: {e}")))?;
        if input.model.is_some() {
            if let Some(obj) = val.as_object_mut() {
                obj.insert("verified".to_string(), Value::Bool(verified));
            }
        }
        Ok(val)
    }

    pub fn retry(
        self: &Arc<Self>,
        task_id: &str,
        input: RetryTaskOptions,
    ) -> Result<Value, FleetError> {
        self.retry_inner(task_id, input, None)
    }

    fn retry_inner(
        self: &Arc<Self>,
        task_id: &str,
        input: RetryTaskOptions,
        timer: Option<(&str, &Arc<AtomicBool>)>,
    ) -> Result<Value, FleetError> {
        self.assert_open()?;
        assert_model_id(input.model.as_deref())?;
        assert_timeout_min(input.timeout_min)?;
        validate_command_options(&CommandOptions {
            command_policy: input.command_policy.clone(),
            allowed_commands: input.allowed_commands.clone(),
            allowed_read_dirs: input.allowed_read_dirs.clone(),
        })?;

        self.with_task(task_id, || {
            self.assert_open()?;
            let task = self.task(task_id)?;
            if let Some((run_id, cancel)) = timer {
                if cancel.load(Ordering::SeqCst) || task.status != "quota" || self.latest(task_id)?.id != run_id {
                    return Err(FleetError::invalid_state("Quota retry was cancelled"));
                }
            }
            self.clear_quota_timer(task_id);
            if !task.is_retryable() {
                return Err(FleetError::invalid_state(format!(
                    "Task {} is {}",
                    task.id, task.status
                )));
            }

            let previous = self.latest(task_id)?;
            let agent = input.agent.clone().unwrap_or_else(|| task.agent.clone());
            let model = input.model.clone().or_else(|| {
                if previous.agent == agent {
                    previous.model.clone()
                } else {
                    None
                }
            });
            assert_model_id(model.as_deref())?;

            let reasoning_effort = if input.reasoning_effort.is_some() {
                input.reasoning_effort.clone().flatten()
            } else if previous.agent == agent && model == previous.model {
                previous.reasoning_effort.clone()
            } else {
                None
            };
            let verified = self.verify_model(&agent, model.as_deref(), input.model.is_none())?;
            self.verify_reasoning(&agent, model.as_deref(), reasoning_effort.as_deref(),
                input.reasoning_effort.is_none() && previous.agent == agent && model == previous.model)?;

            let raw_dirs = input
                .allowed_read_dirs
                .as_deref()
                .or_else(|| {
                    if previous.agent == agent {
                        previous.allowed_read_dirs.as_deref()
                    } else {
                        None
                    }
                })
                .unwrap_or(&[]);
            let allowed_read_dirs = validate_allowed_read_dirs(&serde_json::json!(raw_dirs))?;
            let command_policy = input.command_policy.clone().or_else(|| if previous.agent == agent { previous.command_policy.clone() } else { Some("ask".into()) });
            let allowed_commands = input.allowed_commands.clone().or_else(|| if previous.agent == agent { previous.allowed_commands.clone() } else { Some(vec![]) });
            validate_agent_command_policy(
                &agent,
                command_policy.as_deref(),
                allowed_commands.as_deref(),
                &allowed_read_dirs,
            )?;
            self.available(&agent)?;
            self.run_worktree_guards(task_id);
            let plan = self.plan(&task.plan_id)?;
            let worktree_dir = PathBuf::from(&task.worktree_path);
            if !worktree_dir.exists() {
                let deps_mode = task
                    .deps_mode
                    .as_deref()
                    .or(plan.deps_mode.as_deref())
                    .unwrap_or("link");
                worktree::create_worktree(
                    Path::new(&plan.repo_path),
                    &plan.base_branch,
                    &task.branch,
                    &worktree_dir,
                    Some(deps_mode),
                )?;
            }



            let runs = self.store.list_runs(Some(task_id), None)?;
            let original = runs
                .first()
                .ok_or_else(|| FleetError::invalid_state("Task has no original run"))?;

            let attempt = previous.attempt + 1;
            let session_id = if input.resume_session != Some(false) && previous.agent == agent {
                previous.session_id.clone()
            } else {
                None
            };
            let timeout_min = input
                .timeout_min
                .or_else(|| task.timeout_min.map(Some))
                .or_else(|| previous.timeout_min.map(Some))
                .flatten();
            let retry_on_quota = input.retry_on_quota.or(previous.retry_on_quota);

            let brief = format!(
                "{}\n\n## Ghi chú lần thử {}\n{}",
                original.brief, attempt, input.note
            );

            let run = self.store.create_run(CreateRunInput {
                task_id: task_id.to_string(),
                agent: agent.clone(),
                brief,
                note: Some(input.note),
                command_policy,
                allowed_commands,
                session_id,
                model: model.clone(),
                reasoning_effort,
                allowed_read_dirs: if allowed_read_dirs.is_empty() {
                    None
                } else {
                    Some(allowed_read_dirs)
                },
                timeout_min,
                retry_on_quota,
            })?;
            self.bus.emit(BusMsg::Run { run: run.clone() });

            self.update_task(
                task_id,
                TaskPatch {
                    agent: Some(agent),
                    status: Some("queued".to_string()),
                    finished_at: Some(None),
                    timeout_min: if input.timeout_min.is_some() {
                        Some(timeout_min)
                    } else {
                        None
                    },
                    ..Default::default()
                },
            )?;

            self.schedule();

            let mut val = serde_json::to_value(&run)
                .map_err(|e| FleetError::internal(format!("Serialization error: {e}")))?;
            if model.is_some() {
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("verified".to_string(), Value::Bool(verified));
                }
            }
            Ok(val)
        })
    }

    pub fn stop(&self, task_id: &str) -> Result<(), FleetError> {
        self.with_task(task_id, || {
            self.clear_quota_timer(task_id);
            let task = self.task(task_id)?;
            if !task.is_pending() {
                return Err(FleetError::invalid_state(format!(
                    "Task {} is {}",
                    task.id, task.status
                )));
            }
            self.stop_attempt(&task)?;
            self.schedule();
            Ok(())
        })
    }

    pub fn take_over(&self, task_id: &str) -> Result<(), FleetError> {
        self.with_task(task_id, || {
            let task = self.task(task_id)?;
            if task.status != "running" {
                return Err(FleetError::invalid_state(format!(
                    "Task {} is {}",
                    task.id, task.status
                )));
            }
            self.stop_attempt(&task)?;
            let run = self.latest(task_id)?;
            self.finish(
                &run,
                RunPatch {
                    status: Some("taken_over".to_string()),
                    ..Default::default()
                },
            )?;
            Ok(())
        })
    }

    pub fn mark_done(&self, task_id: &str) -> Result<(), FleetError> {
        self.with_task(task_id, || {
            let task = self.task(task_id)?;
            if task.status != "taken_over" {
                return Err(FleetError::invalid_state(format!(
                    "Task {} is {}",
                    task.id, task.status
                )));
            }
            let run = self.latest(task_id)?;
            self.finish(
                &run,
                RunPatch {
                    status: Some("done".to_string()),
                    ..Default::default()
                },
            )?;
            Ok(())
        })
    }

    pub fn merge(
        &self,
        task_id: &str,
        force: bool,
        allow_dirty_unrelated: bool,
    ) -> Result<MergeResult, FleetError> {
        self.with_task(task_id, || {
            self.clear_quota_timer(task_id);
            self.run_worktree_guards(task_id);
            let task = self.task(task_id)?;
            if !task.is_mergeable() {
                return Err(FleetError::invalid_state(format!(
                    "Task {} is {}",
                    task.id, task.status
                )));
            }
            let run = self.latest(task_id)?;
            let risky = task.status == "failed"
                || task.status == "timeout"
                || task.status == "quota"
                || run.check_passed == Some(false)
                || run.error_category.is_some()
                || run.status != "done";
            if risky && !force {
                return Err(FleetError::invalid_state(
                    "Task has a failed check or agent error; review the run, then retry or pass --force to merge anyway",
                ));
            }
            let plan = self.plan(&task.plan_id)?;
            let _ = self.capture_files(&task);

            let mut commit_message = format!("fleet: {}", task.title);
            let msg_file = Path::new(&task.worktree_path)
                .join(".fleet")
                .join("commit-message.txt");
            if msg_file.is_file() {
                if let Ok(raw) = fs::read_to_string(&msg_file) {
                    let stripped = worktree::strip_bom(&raw).trim();
                    if !stripped.is_empty() {
                        commit_message = stripped.to_string();
                    }
                }
                let _ = fs::remove_file(&msg_file);
                let fleet_dir = Path::new(&task.worktree_path).join(".fleet");
                let _ = fs::remove_dir(&fleet_dir);
            }

            worktree::commit_all(Path::new(&task.worktree_path), &commit_message)?;
            let result = worktree::merge_branch(
                Path::new(&plan.repo_path),
                &plan.base_branch,
                &task.branch,
                allow_dirty_unrelated,
            )?;
            if result.ok {
                self.update_task(
                    task_id,
                    TaskPatch {
                        status: Some("merged".to_string()),
                        ..Default::default()
                    },
                )?;
                let _ = worktree::remove_worktree(
                    Path::new(&plan.repo_path),
                    Path::new(&task.worktree_path),
                    &task.branch,
                    true,
                );
            }
            Ok(result)
        })
    }

    pub fn discard(&self, task_id: &str) -> Result<(), FleetError> {
        self.with_task(task_id, || {
            self.clear_quota_timer(task_id);
            self.run_worktree_guards(task_id);
            let task = self.task(task_id)?;
            if !task.is_discardable() {
                return Err(FleetError::invalid_state(format!(
                    "Task is {}",
                    task.status
                )));
            }
            if task.is_pending() {
                self.stop_attempt(&task)?;
            }
            let _ = self.capture_files(&task);
            let plan = self.plan(&task.plan_id)?;
            let _ = worktree::remove_worktree(
                Path::new(&plan.repo_path),
                Path::new(&task.worktree_path),
                &task.branch,
                true,
            );
            self.update_task(
                task_id,
                TaskPatch {
                    status: Some("discarded".to_string()),
                    finished_at: Some(task.finished_at.or(Some(now_ms()))),
                    ..Default::default()
                },
            )?;
            Ok(())
        })
    }

    pub fn wait(
        &self,
        ids: &[String],
        timeout_ms: u64,
        any: bool,
    ) -> Result<Vec<TaskResult>, FleetError> {
        for id in ids {
            self.task(id)?;
        }
        let is_done = |id: &str| -> bool {
            if let Ok(task) = self.task(id) {
                !task.is_pending()
            } else {
                true
            }
        };
        let check_satisfied = || -> bool {
            if any {
                ids.iter().any(|id| is_done(id))
            } else {
                ids.iter().all(|id| is_done(id))
            }
        };

        if !check_satisfied() {
            let (sub_id, rx) = self.bus.subscribe();
            let start = Instant::now();
            let total = Duration::from_millis(timeout_ms);
            while start.elapsed() < total {
                let remaining = total.saturating_sub(start.elapsed());
                let step = remaining.min(Duration::from_millis(100));
                if let Ok(msg) = rx.recv_timeout(step) {
                    if matches!(msg, BusMsg::Task { .. }) && check_satisfied() {
                        break;
                    }
                }
                if check_satisfied() {
                    break;
                }
            }
            self.bus.unsubscribe(sub_id);
        }

        let mut results = Vec::new();
        for id in ids {
            results.push(self.result(id)?);
        }
        if any {
            let finished: Vec<_> = results
                .into_iter()
                .filter(|r| !r.task.is_pending())
                .collect();
            if !finished.is_empty() {
                return Ok(finished);
            }
            return ids.iter().map(|id| self.result(id)).collect();
        }
        Ok(results)
    }

    pub fn result(&self, task_id: &str) -> Result<TaskResult, FleetError> {
        let task = self.task(task_id)?;
        let run = self.store.latest_run(task_id)?;
        let files = if task.status == "merged" || task.status == "discarded" {
            task.files_snapshot.clone().unwrap_or_default()
        } else {
            let plan = self.plan(&task.plan_id)?;
            worktree::diff_worktree(Path::new(&task.worktree_path), &plan.base_branch)
                .map(|(f, _)| f)
                .unwrap_or_default()
        };
        Ok(TaskResult { task, run, files })
    }

    pub fn diff(&self, task_id: &str) -> Result<TaskDiffResponse, FleetError> {
        let task = self.task(task_id)?;
        let plan = self.plan(&task.plan_id)?;
        let (files, patch) =
            worktree::diff_worktree(Path::new(&task.worktree_path), &plan.base_branch)?;
        Ok(TaskDiffResponse { files, patch })
    }

    pub fn reasoning_options(&self, agent: &str, model: Option<&str>) -> ReasoningOptions {
        let config = self.effective_config();
        let cfg = config.agents.get(agent).cloned().unwrap_or_default();
        let bin = cfg.bin.as_deref().unwrap_or("");
        let selected = model.map(str::to_owned).or_else(|| configured_model(&cfg.extra_args)).or_else(|| match agent {
            "codex" => usage::codex_default_model(),
            "dsh" => usage::dsh_default_model_at(&self.paths, bin),
            _ => None,
        });
        usage::reasoning_options_full(&self.paths, agent, bin, selected.as_deref())
    }

    pub fn list_agents(&self) -> Vec<AgentInfo> {
        const AGENT_IDS: [&str; 5] = ["codex", "qodercli", "agy", "opencode", "dsh"];
        let config = self.effective_config();
        // Probe all 5 agent CLIs concurrently to match `Promise.all` latency while preserving canonical order.
        std::thread::scope(|s| {
            let handles: Vec<_> = AGENT_IDS
                .iter()
                .map(|&id| {
                    let cfg = config.agents.get(id).cloned().unwrap_or_default();
                    s.spawn(move || {
                        let detect = adapters::get_adapter(id).detect(&cfg);
                        AgentInfo {
                            id: id.into(),
                            ok: detect.ok,
                            version: detect.version,
                            reason: detect.reason,
                            max_parallel: cfg.max_parallel as u64,
                        }
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().expect("agent detect thread panicked"))
                .collect()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDirGuard {
        path: PathBuf,
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn init_test_git_repo(prefix: &str) -> (TempDirGuard, PathBuf) {
        let id = crate::core::random_hex(6).unwrap();
        let base_dir = std::env::temp_dir().join(format!("{prefix}-{id}"));
        fs::create_dir_all(&base_dir).unwrap();
        let repo_path = base_dir.join("repo-test");
        fs::create_dir_all(&repo_path).unwrap();

        let run_git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(&repo_path)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };

        run_git(&["init", "-b", "main"]);
        run_git(&["config", "user.name", "Worker C"]);
        run_git(&["config", "user.email", "worker-c@fleet.local"]);
        run_git(&["config", "commit.gpgSign", "false"]);
        run_git(&["config", "core.quotepath", "false"]);

        fs::write(repo_path.join("README.md"), "# Init repo\n").unwrap();
        run_git(&["add", "README.md"]);
        run_git(&["commit", "-m", "init commit"]);

        (TempDirGuard { path: base_dir }, repo_path)
    }

    fn setup_test_service(
        script_fixture: &str,
    ) -> (TempDirGuard, TempDirGuard, Arc<TaskService>, Plan) {
        let (repo_guard, repo_path) = init_test_git_repo("fleet-service-repo");
        let data_temp = std::env::temp_dir().join(format!(
            "fleet-service-data-{}",
            crate::core::random_hex(6).unwrap()
        ));
        fs::create_dir_all(&data_temp).unwrap();
        let data_guard = TempDirGuard {
            path: data_temp.clone(),
        };

        let paths = CorePaths::from_dir(data_temp).unwrap();
        let store = Arc::new(Store::open(paths.clone()).unwrap());
        let bus = CoreBus::new();
        let config = FleetConfig::default();

        let repo_root = crate::core::find_repo_root_from(env!("CARGO_MANIFEST_DIR"))
            .expect("repo root from CARGO_MANIFEST_DIR");
        let fixture_script = repo_root
            .join("test")
            .join("fixtures")
            .join(script_fixture);

        let service = TaskService::new(
            store,
            bus,
            paths,
            config,
            Some(fixture_script),
        );

        let plan = service
            .create_plan(
                "Test Plan",
                repo_path.to_str().unwrap(),
                Some("main"),
                Some("link"),
            )
            .unwrap();

        (repo_guard, data_guard, service, plan)
    }

    #[test]
    fn test_reasoning_options_qodercli_and_unknown() {
        let (_rg, _dg, service, _plan) = setup_test_service("renew-agent.mjs");

        let qwen = service.reasoning_options("qodercli", Some("qwen4maxpreview"));
        assert_eq!(qwen.levels, vec!["off", "low", "high", "xhigh"]);
        assert_eq!(qwen.source, "Qoder 1.1.86 /effort · 2026-11-14");

        let unknown = service.reasoning_options("fake", Some("any-model"));
        assert!(unknown.levels.is_empty());
        assert_eq!(
            unknown.source,
            "Chưa có metadata thinking cho model này; dùng mặc định CLI."
        );
    }

    #[test]
    fn test_end_to_end_renew_success_retry_and_merge() {
        let (_repo_guard, _data_guard, service, plan) = setup_test_service("renew-agent.mjs");

        // 1. Run task
        let task_val = service
            .run(RunTaskOptions {
                plan_id: plan.id.clone(),
                agent: "fake".to_string(),
                title: "Renew Step 1".to_string(),
                brief: "Run renew fixture".to_string(),
                model: Some("auto".to_string()),
                ..Default::default()
            })
            .unwrap();
        let task_id = task_val["id"].as_str().unwrap().to_string();
        assert_eq!(task_val["verified"], Value::Bool(false));

        // Wait for attempt 1 to finish
        let results = service.wait(&[task_id.clone()], 15_000, false).unwrap();
        assert_eq!(results.len(), 1);
        let res1 = &results[0];
        assert_eq!(res1.task.status, "review");
        let run1 = res1.run.as_ref().unwrap();
        assert_eq!(run1.status, "done");
        assert_eq!(run1.attempt, 1);
        assert_eq!(run1.session_id.as_deref(), Some("renew-fixture-session"));
        assert_eq!(run1.final_message.as_deref(), Some("Hoàn tất · tiếng Việt"));

        // Diff should see files modified by renew-agent.mjs: renew.txt and ảnh.bin
        let diff_res = service.diff(&task_id).unwrap();
        assert!(diff_res.files.iter().any(|f| f.path == "renew.txt"));
        assert!(diff_res.files.iter().any(|f| f.path == "ảnh.bin"));

        // 2. Retry task -> attempt 2
        let retry_val = service
            .retry(
                &task_id,
                RetryTaskOptions {
                    note: "Second attempt notes".to_string(),
                    ..Default::default()
                },
            )
            .unwrap();
        let retry_attempt = retry_val["attempt"].as_u64().unwrap();
        assert_eq!(retry_attempt, 2);

        // Wait for attempt 2 to finish
        let results2 = service.wait(&[task_id.clone()], 15_000, false).unwrap();
        let res2 = &results2[0];
        assert_eq!(res2.task.status, "review");
        let run2 = res2.run.as_ref().unwrap();
        assert_eq!(run2.attempt, 2);
        assert!(run2.brief.contains("## Ghi chú lần thử 2"));

        // 3. Merge task
        let merge_res = service.merge(&task_id, false, false).unwrap();
        assert!(merge_res.ok);

        let final_task = service.task(&task_id).unwrap();
        assert_eq!(final_task.status, "merged");
        // Worktree should be deleted on merge
        assert!(!Path::new(&final_task.worktree_path).exists());
        // files_snapshot should be preserved!
        let snapshot = final_task.files_snapshot.expect("files_snapshot must be captured");
        assert!(snapshot.iter().any(|f| f.path == "renew.txt"));
        assert!(snapshot.iter().any(|f| f.path == "ảnh.bin"));
    }

    #[test]
    fn test_scenario_fail_exit_code() {
        let (_repo_guard, _data_guard, service, plan) = setup_test_service("fake-agent.mjs");

        let task_val = service
            .run(RunTaskOptions {
                plan_id: plan.id.clone(),
                agent: "fake".to_string(),
                title: "Fail Task".to_string(),
                brief: "[[fail]] run fail scenario".to_string(),
                ..Default::default()
            })
            .unwrap();
        let task_id = task_val["id"].as_str().unwrap().to_string();

        let results = service.wait(&[task_id.clone()], 15_000, false).unwrap();
        let res = &results[0];
        assert_eq!(res.task.status, "failed");
        let run = res.run.as_ref().unwrap();
        assert_eq!(run.status, "failed");
        assert_eq!(run.exit_code, Some(3));
    }

    #[test]
    fn test_scenario_spawn_child_hang_and_stop_kills_tree() {
        let (_repo_guard, _data_guard, service, plan) = setup_test_service("fake-agent.mjs");

        let task_val = service
            .run(RunTaskOptions {
                plan_id: plan.id.clone(),
                agent: "fake".to_string(),
                title: "Hang Task".to_string(),
                brief: "[[spawn-child-hang]] spawn child then hang".to_string(),
                ..Default::default()
            })
            .unwrap();
        let task_id = task_val["id"].as_str().unwrap().to_string();
        let task = service.task(&task_id).unwrap();

        // Wait for child.pid to be written in worktree
        let child_pid_file = PathBuf::from(&task.worktree_path).join("child.pid");
        let mut child_pid: Option<u32> = None;
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(10) {
            if child_pid_file.is_file() {
                if let Ok(content) = fs::read_to_string(&child_pid_file) {
                    if let Ok(pid) = content.trim().parse::<u32>() {
                        child_pid = Some(pid);
                        break;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        }

        let child_pid = child_pid.expect("child.pid should be created");
        let run = service.latest(&task_id).unwrap();
        let parent_pid = run.pid.expect("parent PID must exist") as u32;

        assert!(is_alive(parent_pid), "parent must be alive");
        assert!(is_alive(child_pid), "child must be alive");

        // Stop attempt
        service.stop(&task_id).unwrap();

        // Give JobGuard a moment to terminate entire tree
        std::thread::sleep(Duration::from_millis(300));

        // BOTH parent and child PID must be dead!
        assert!(
            !is_alive(parent_pid),
            "parent process must be killed by JobGuard"
        );
        assert!(
            !is_alive(child_pid),
            "grandchild process must be killed by JobGuard"
        );

        let final_task = service.task(&task_id).unwrap();
        assert_eq!(final_task.status, "interrupted");
    }

    #[test]
    fn test_recover_orphan_run() {
        let (_repo_guard, _data_guard, service, plan) = setup_test_service("fake-agent.mjs");

        // Spawn a background node process that hangs
        let node_bin = service.resolve_node_bin();
        let mut child = std::process::Command::new(node_bin)
            .args(["-e", "setInterval(() => {}, 1000)"])
            .spawn()
            .unwrap();
        let orphan_pid = child.id();
        assert!(is_alive(orphan_pid));

        let task = service
            .store
            .create_task(CreateTaskInput {
                id: None,
                plan_id: plan.id.clone(),
                agent: "fake".to_string(),
                title: "Orphan Task".to_string(),
                branch: "fleet/test/orphan".to_string(),
                worktree_path: "wt".to_string(),
                check_cmd: None,
                deps_mode: None,
                timeout_min: None,
            })
            .unwrap();

        let run = service
            .store
            .create_run(CreateRunInput {
                task_id: task.id.clone(),
                agent: "fake".to_string(),
                brief: "orphan run".to_string(),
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
            .unwrap();

        service
            .store
            .update_run(
                &run.id,
                RunPatch {
                    status: Some("running".to_string()),
                    pid: Some(Some(orphan_pid as u64)),
                    ..Default::default()
                },
            )
            .unwrap();

        service
            .store
            .update_task(
                &task.id,
                TaskPatch {
                    status: Some("running".to_string()),
                    ..Default::default()
                },
            )
            .unwrap();

        // Run recovery
        service.recover().unwrap();

        // Orphan PID should be killed
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            !is_alive(orphan_pid),
            "orphan process should be killed"
        );

        let rec_task = service.task(&task.id).unwrap();
        assert_eq!(rec_task.status, "interrupted");
        let rec_run = service.store.get_run(&run.id).unwrap().unwrap();
        assert_eq!(rec_run.status, "interrupted");

        let _ = child.kill();
    }

    #[test]
    fn test_recover_never_resends_interrupted_prompt() {
        let (_repo_guard, repo_path) = init_test_git_repo("fleet-recover-noprompt");
        let id = crate::core::random_hex(6).unwrap();
        let data_dir = std::env::temp_dir().join(format!("fleet-recover-data-{id}"));
        fs::create_dir_all(&data_dir).unwrap();
        let _data_guard = TempDirGuard { path: data_dir.clone() };
        let counter_file = data_dir.join("prompt-count.txt");
        let script_path = data_dir.join("count-fake.mjs");
        fs::write(&script_path, format!(
            "import {{ appendFileSync }} from 'node:fs'; let b=''; for await (const c of process.stdin) b+=c; appendFileSync({}, b.trim() + '\\n'); console.log(JSON.stringify({{type:'message',text:'ok'}}));",
            serde_json::to_string(&counter_file.to_string_lossy().into_owned()).unwrap()
        )).unwrap();
        let paths = CorePaths::from_dir(data_dir).unwrap();
        let mut cfg = FleetConfig::default();
        cfg.max_parallel_total = 0;
        fs::write(paths.config(), serde_json::to_string(&cfg).unwrap()).unwrap();
        let store = Arc::new(Store::open(paths.clone()).unwrap());
        let service = TaskService::new(store.clone(), CoreBus::new(), paths.clone(), cfg, Some(script_path));
        let plan = service.create_plan("Recover No Resend", repo_path.to_str().unwrap(), Some("main"), Some("link")).unwrap();
        let orphan = store.create_task(CreateTaskInput {
            id: None, plan_id: plan.id.clone(), agent: "fake".into(), title: "Orphan".into(),
            branch: "fleet/test/orphan-no-resend".into(), worktree_path: "wt".into(),
            check_cmd: None, deps_mode: None, timeout_min: None,
        }).unwrap();
        let orphan_run = store.create_run(CreateRunInput {
            task_id: orphan.id.clone(), agent: "fake".into(), brief: "ORPHAN_PROMPT".into(),
            note: None, command_policy: None, allowed_commands: None, session_id: None,
            model: None, reasoning_effort: None, allowed_read_dirs: None, timeout_min: None, retry_on_quota: None,
        }).unwrap();
        store.update_run(&orphan_run.id, RunPatch { status: Some("running".into()), pid: Some(Some(999_999)), ..Default::default() }).unwrap();
        store.update_task(&orphan.id, TaskPatch { status: Some("running".into()), ..Default::default() }).unwrap();

        let queued = service.run(RunTaskOptions {
            plan_id: plan.id.clone(), agent: "fake".into(), title: "Queued".into(),
            brief: "QUEUED_PROMPT".into(), ..Default::default()
        }).unwrap();
        let queued_id = queued["id"].as_str().unwrap().to_string();

        let mut resumed_cfg = FleetConfig::default();
        resumed_cfg.max_parallel_total = 2;
        fs::write(paths.config(), serde_json::to_string(&resumed_cfg).unwrap()).unwrap();

        service.recover().unwrap();
        service.recover().unwrap();
        let waited = service.wait(&[queued_id], 15_000, false).unwrap();
        assert_eq!(waited[0].task.status, "review");
        assert_eq!(service.task(&orphan.id).unwrap().status, "interrupted");
        assert_eq!(service.store.list_runs(Some(&orphan.id), None).unwrap().len(), 1);
        let recorded = fs::read_to_string(&counter_file).unwrap_or_default();
        assert_eq!(recorded.lines().collect::<Vec<_>>(), vec!["QUEUED_PROMPT"]);
        service.close();
    }

    fn run_fake(service: &Arc<TaskService>, plan: &Plan, title: &str, brief: &str, retry_on_quota: Option<bool>) -> String {
        let task = service
            .run(RunTaskOptions {
                plan_id: plan.id.clone(),
                agent: "fake".to_string(),
                title: title.to_string(),
                brief: brief.to_string(),
                retry_on_quota,
                ..Default::default()
            })
            .unwrap();
        let id = task["id"].as_str().unwrap().to_string();
        let res = service.wait(&[id.clone()], 15_000, false).unwrap();
        assert!(!res[0].task.is_pending(), "task {id} did not finish");
        id
    }

    fn insert_run(
        service: &Arc<TaskService>,
        plan: &Plan,
        agent: &str,
        model: Option<&str>,
        command_policy: Option<&str>,
        check_cmd: Option<&str>,
    ) -> (Task, Run) {
        let task = service
            .store
            .create_task(CreateTaskInput {
                id: None,
                plan_id: plan.id.clone(),
                agent: agent.to_string(),
                title: format!("{agent} task"),
                branch: format!("fleet/test/{agent}"),
                worktree_path: plan.repo_path.clone(),
                check_cmd: check_cmd.map(str::to_owned),
                deps_mode: None,
                timeout_min: None,
            })
            .unwrap();
        let run = service
            .store
            .create_run(CreateRunInput {
                task_id: task.id.clone(),
                agent: agent.to_string(),
                brief: "brief".to_string(),
                note: None,
                command_policy: command_policy.map(str::to_owned),
                allowed_commands: None,
                session_id: None,
                model: model.map(str::to_owned),
                reasoning_effort: None,
                allowed_read_dirs: None,
                timeout_min: None,
                retry_on_quota: None,
            })
            .unwrap();
        (task, run)
    }

    fn events(service: &TaskService, run_id: &str) -> Vec<Value> {
        service
            .store
            .read_events(run_id, None, None)
            .unwrap()
            .into_iter()
            .map(|e| e.event)
            .collect()
    }

    fn arm_quota(service: &Arc<TaskService>, task_id: &str, reset_in_ms: i64) {
        let run = service.latest(task_id).unwrap();
        let reset_at = (now_ms() as i64 + reset_in_ms) as u64;
        service
            .finish(&run, RunPatch {
                status: Some("failed".into()),
                error_category: Some(Some("quota".into())),
                quota_reset_at: Some(Some(reset_at)),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(service.task(task_id).unwrap().status, "quota");
    }

    #[test]
    fn test_worktree_guards_run_before_retry_merge_and_discard() {
        let (_rg, _dg, service, plan) = setup_test_service("fake-agent.mjs");
        let calls = Arc::new(Mutex::new(Vec::<String>::new()));
        let sink = calls.clone();
        let guard_id = service.add_worktree_guard(Arc::new(move |id: &str| sink.lock().unwrap().push(id.to_string())));

        let a = run_fake(&service, &plan, "Guard A", "ok", None);
        assert!(calls.lock().unwrap().is_empty());
        service.retry(&a, RetryTaskOptions { note: "again".into(), ..Default::default() }).unwrap();
        assert_eq!(*calls.lock().unwrap(), vec![a.clone()]);
        service.wait(&[a.clone()], 15_000, false).unwrap();
        assert!(service.merge(&a, false, false).unwrap().ok);
        assert_eq!(*calls.lock().unwrap(), vec![a.clone(), a.clone()]);

        let b = run_fake(&service, &plan, "Guard B", "ok", None);
        service.discard(&b).unwrap();
        assert_eq!(*calls.lock().unwrap(), vec![a.clone(), a.clone(), b.clone()]);

        service.remove_worktree_guard(guard_id);
        let c = run_fake(&service, &plan, "Guard C", "ok", None);
        service.discard(&c).unwrap();
        assert_eq!(calls.lock().unwrap().len(), 3);
    }

    #[test]
    fn test_retry_on_quota_timer_retries_with_note() {
        let (_rg, _dg, service, plan) = setup_test_service("fake-agent.mjs");
        let id = run_fake(&service, &plan, "Quota", "[[quota]] hit limit", Some(true));
        let first = service.latest(&id).unwrap();
        assert_eq!(service.task(&id).unwrap().status, "quota");
        assert_eq!(first.retry_on_quota, Some(true));
        // No reset time reported: nothing to schedule.
        assert!(service.quota_timers.lock().unwrap().is_empty());

        arm_quota(&service, &id, -5_000);
        assert!(service.quota_timers.lock().unwrap().contains_key(&id));
        let start = Instant::now();
        while service.store.list_runs(Some(&id), None).unwrap().len() < 2 {
            assert!(start.elapsed() < Duration::from_secs(5), "auto retry did not start");
            std::thread::sleep(Duration::from_millis(20));
        }
        let res = service.wait(&[id.clone()], 15_000, false).unwrap();
        let retried = res[0].run.as_ref().unwrap();
        assert_eq!(retried.attempt, 2);
        assert_eq!(retried.note.as_deref(), Some("Tự động chạy lại sau khi reset hạn mức"));
        assert_eq!(retried.retry_on_quota, Some(true));
        assert!(service.quota_timers.lock().unwrap().is_empty());
        service.close();
    }

    #[test]
    fn test_retry_on_quota_timer_cancelled_by_stop_discard_and_close() {
        let (_rg, _dg, service, plan) = setup_test_service("fake-agent.mjs");
        let a = run_fake(&service, &plan, "Quota A", "[[quota]] a", Some(true));
        let b = run_fake(&service, &plan, "Quota B", "[[quota]] b", Some(true));

        arm_quota(&service, &a, 300);
        arm_quota(&service, &b, 300);
        assert_eq!(service.quota_timers.lock().unwrap().len(), 2);

        let err = service.stop(&a).unwrap_err();
        assert!(matches!(err.code, crate::core::ErrorCode::InvalidState));
        assert!(!service.quota_timers.lock().unwrap().contains_key(&a));
        assert_eq!(service.task(&a).unwrap().status, "quota");

        service.discard(&b).unwrap();
        assert!(service.quota_timers.lock().unwrap().is_empty());

        // A reset beyond 12 hours is never scheduled.
        arm_quota(&service, &a, 13 * 3_600_000);
        assert!(service.quota_timers.lock().unwrap().is_empty());

        arm_quota(&service, &a, 300);
        assert!(service.quota_timers.lock().unwrap().contains_key(&a));
        service.close();
        assert!(service.quota_timers.lock().unwrap().is_empty());

        std::thread::sleep(Duration::from_millis(1_800));
        assert_eq!(service.store.list_runs(Some(&a), None).unwrap().len(), 1);
        assert_eq!(service.store.list_runs(Some(&b), None).unwrap().len(), 1);
    }

    #[test]
    fn test_model_mismatch_warning_and_reported_model() {
        let (_rg, _dg, service, plan) = setup_test_service("fake-agent.mjs");
        let (_task, run) = insert_run(&service, &plan, "codex", Some("gpt-5.5"), None, None);

        let observed = vec![serde_json::json!({"kind":"model", "model":"gpt-5.4", "source":"reported"})];
        let reported = service.record_reported_model(&run, &observed, &[]).unwrap();
        assert_eq!(reported.as_deref(), Some("gpt-5.4"));
        let warnings: Vec<_> = events(&service, &run.id).into_iter().filter(|e| e["code"] == "model_mismatch").collect();
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0]["kind"], "warning");
        assert_eq!(warnings[0]["text"], "Model yêu cầu là gpt-5.5, nhưng CLI chạy thực tế bằng gpt-5.4");

        service
            .finish(&run, RunPatch { status: Some("done".into()), reported_model: Some(reported), ..Default::default() })
            .unwrap();
        assert_eq!(service.store.get_run(&run.id).unwrap().unwrap().reported_model.as_deref(), Some("gpt-5.4"));

        let (_t2, same) = insert_run(&service, &plan, "codex", Some("gpt-5.5"), None, None);
        let from_usage = service.record_reported_model(&same, &[], &["gpt-5.5".to_string()]).unwrap();
        assert_eq!(from_usage.as_deref(), Some("gpt-5.5"));
        assert!(events(&service, &same.id).iter().all(|e| e["code"] != "model_mismatch"));
    }

    #[test]
    fn test_command_permissions_and_dsh_sandbox_guidance() {
        let (_rg, _dg, service, plan) = setup_test_service("fake-agent.mjs");

        let (task, run) = insert_run(&service, &plan, "dsh", Some("deepseek-v4"), Some("auto"), None);
        let approval = service.prepare_command(&run, &task, &plan, &[]).unwrap();
        assert!(has_dsh_full_access(&approval.args));
        assert_eq!(approval.rules, vec!["danger-full-access"]);
        let evs = events(&service, &run.id);
        assert!(evs.iter().any(|e| e["kind"] == "model" && e["model"] == "deepseek-v4" && e["source"] == "selected"));
        assert!(evs.iter().any(|e| e["kind"] == "tool" && e["name"] == "command_permissions"
            && e["detail"] == "DSH auto: danger-full-access (session only)"));
        let full = budget_brief("dsh", &approval.args, 30.0, "làm việc");
        assert_eq!(full, "Time budget: at most 30 minutes for this attempt.\n\nlàm việc");

        let (task, run) = insert_run(&service, &plan, "dsh", None, Some("ask"), None);
        let approval = service.prepare_command(&run, &task, &plan, &[]).unwrap();
        assert!(approval.rules.is_empty());
        assert!(events(&service, &run.id).is_empty());
        let sandboxed = budget_brief("dsh", &approval.args, 30.0, "làm việc");
        assert!(sandboxed.starts_with("Time budget: at most 30 minutes for this attempt. Windows workspace-write sandbox"));
        assert!(sandboxed.contains(".fleet/commit-message.txt"));
        assert!(sandboxed.ends_with("\n\nlàm việc"));

        let (task, run) = insert_run(&service, &plan, "agy", None, Some("check-only"), Some("npm test"));
        let approval = service.prepare_command(&run, &task, &plan, &[]).unwrap();
        assert!(approval.rules.iter().any(|r| r == "command(npm test)"));
        assert!(approval.rules.iter().any(|r| r.starts_with("read_file(")));
        assert!(approval.args.iter().any(|a| a == "--settings"));
        assert!(events(&service, &run.id).iter().any(|e| e["kind"] == "tool"
            && e["detail"].as_str().is_some_and(|d| d.starts_with("AGY check-only: read_file("))));

        assert_eq!(budget_brief("fake", &[], 30.0, "raw"), "raw");
        assert_eq!(budget_brief("codex", &[], 12.5, "x"), "Time budget: at most 12.5 minutes for this attempt.\n\nx");

        let reject = |agent: &str, policy: Option<&str>, dirs: Option<Vec<String>>| {
            let err = service.run(RunTaskOptions {
                plan_id: plan.id.clone(), agent: agent.into(), title: "bad".into(), brief: "bad".into(),
                command_policy: policy.map(str::to_owned), allowed_read_dirs: dirs, ..Default::default()
            }).unwrap_err();
            assert!(matches!(err.code, crate::core::ErrorCode::BadRequest), "{agent}: {}", err.message);
        };
        reject("dsh", Some("check-only"), None);
        reject("fake", Some("auto"), None);
        reject("fake", Some("bogus"), None);
        reject("fake", None, Some(vec!["C:/other".into()]));
        assert!(service.store.list_tasks(None, None).unwrap().iter().all(|t| t.title != "bad"));
    }
}
