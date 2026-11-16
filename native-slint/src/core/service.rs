//! Task service, FIFO scheduler, crash recovery, and fake-agent JobGuard runner (Worker C).

use serde_json::Value;
use std::collections::HashMap;
use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::core::store::{
    CreatePlanInput, CreateRunInput, CreateTaskInput, ModelUsageDelta, RunPatch, Store, TaskPatch,
};
use crate::core::worktree;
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
}

#[repr(C)]
struct WinSystemTime {
    w_year: u16,
    w_month: u16,
    w_day_of_week: u16,
    w_day: u16,
    w_hour: u16,
    w_minute: u16,
    w_second: u16,
    w_milliseconds: u16,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn OpenProcess(dwDesiredAccess: u32, bInheritHandle: i32, dwProcessId: u32) -> *mut c_void;
    fn TerminateProcess(hProcess: *mut c_void, uExitCode: u32) -> i32;
    fn QueryFullProcessImageNameW(
        hProcess: *mut c_void,
        dwFlags: u32,
        lpExeName: *mut u16,
        lpdwSize: *mut u32,
    ) -> i32;
    fn CloseHandle(hObject: *mut c_void) -> i32;
    fn GetLocalTime(lpSystemTime: *mut WinSystemTime);
}

fn local_usage_day() -> String {
    let mut st = WinSystemTime {
        w_year: 0,
        w_month: 0,
        w_day_of_week: 0,
        w_day: 0,
        w_hour: 0,
        w_minute: 0,
        w_second: 0,
        w_milliseconds: 0,
    };
    unsafe {
        GetLocalTime(&mut st);
    }
    format!("{:04}-{:02}-{:02}", st.w_year, st.w_month, st.w_day)
}

const PROCESS_TERMINATE: u32 = 0x0001;
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;

fn get_process_image_name(pid: u32) -> Option<String> {
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }
    let mut buffer = [0u16; 1024];
    let mut size = buffer.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut size) };
    unsafe {
        CloseHandle(handle);
    }
    if ok == 0 || size == 0 {
        return None;
    }
    let full = String::from_utf16_lossy(&buffer[..size as usize]);
    Path::new(&full)
        .file_name()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
}

fn kill_pid(pid: u32) {
    let handle = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
    if !handle.is_null() {
        unsafe {
            TerminateProcess(handle, 1);
            CloseHandle(handle);
        }
    }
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
    if let Some(m) = model {
        if m.is_empty() || m.len() > 200 {
            return Err(FleetError::bad_request("Invalid model id"));
        }
        let mut chars = m.chars();
        let first = chars.next().unwrap();
        if !first.is_ascii_alphanumeric() {
            return Err(FleetError::bad_request("Invalid model id"));
        }
        for c in chars {
            if !c.is_ascii_alphanumeric()
                && !matches!(c, '.' | '_' | ':' | '/' | '#' | '@' | '+' | '-')
            {
                return Err(FleetError::bad_request("Invalid model id"));
            }
        }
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

fn validate_command_options(
    command_policy: Option<&str>,
    allowed_commands: Option<&[String]>,
    allowed_read_dirs: Option<&[String]>,
) -> Result<(), FleetError> {
    if let Some(policy) = command_policy {
        if !matches!(policy, "ask" | "check-only" | "auto") {
            return Err(FleetError::bad_request("Invalid command policy"));
        }
    }
    if let Some(cmds) = allowed_commands {
        if cmds.len() > 64 {
            return Err(FleetError::bad_request(
                "Allowed commands must be up to 64 nonempty single-line commands",
            ));
        }
        for cmd in cmds {
            let trimmed = cmd.trim();
            if trimmed.is_empty()
                || cmd.len() > 2000
                || cmd.contains('\r')
                || cmd.contains('\n')
                || cmd.contains('\0')
            {
                return Err(FleetError::bad_request(
                    "Allowed commands must be up to 64 nonempty single-line commands",
                ));
            }
        }
    }
    if let Some(dirs) = allowed_read_dirs {
        validate_allowed_read_dirs(dirs)?;
    }
    Ok(())
}

fn validate_allowed_read_dirs(dirs: &[String]) -> Result<Vec<String>, FleetError> {
    if dirs.len() > 64 {
        return Err(FleetError::bad_request(
            "Allowed read directories must be up to 64 paths",
        ));
    }
    let mut allowed = Vec::new();
    for dir in dirs {
        let trimmed = dir.trim();
        if trimmed.is_empty()
            || dir.len() > 2000
            || dir
                .chars()
                .any(|c| matches!(c, '\r' | '\n' | '\0' | '(' | ')' | '[' | ']'))
        {
            return Err(FleetError::bad_request(
                "Allowed read directories must be up to 64 nonempty single-line paths",
            ));
        }
        if !allowed.contains(&trimmed.to_string()) {
            allowed.push(trimmed.to_string());
        }
    }
    Ok(allowed)
}

fn validate_agent_command_policy(
    agent: &str,
    command_policy: Option<&str>,
    allowed_commands: Option<&[String]>,
    allowed_read_dirs: &[String],
) -> Result<(), FleetError> {
    if agent == "agy" {
        return Ok(());
    }
    if !allowed_read_dirs.is_empty() {
        return Err(FleetError::bad_request(
            "Extra read directories are currently supported by AGY only",
        ));
    }
    if agent == "dsh" {
        let has_allowed_commands = allowed_commands.is_some_and(|c| !c.is_empty());
        if command_policy == Some("check-only") || has_allowed_commands {
            return Err(FleetError::bad_request(
                "DSH supports ask and auto command policies without explicit allowlists",
            ));
        }
        return Ok(());
    }
    let policy_not_ask = command_policy.is_some_and(|p| p != "ask");
    let has_allowed_commands = allowed_commands.is_some_and(|c| !c.is_empty());
    if policy_not_ask || has_allowed_commands {
        return Err(FleetError::bad_request(
            "Command approval policies are supported by AGY and DSH only",
        ));
    }
    Ok(())
}

fn is_reasoning_level(value: &str) -> bool {
    matches!(
        value,
        "off" | "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max" | "ultra"
    )
}

fn extract_scenario(brief: &str) -> String {
    if let Some(start) = brief.find("[[") {
        if let Some(end) = brief[start + 2..].find("]]") {
            let sc = &brief[start + 2..start + 2 + end];
            if !sc.contains('\r') && !sc.contains('\n') && !sc.is_empty() {
                return sc.to_string();
            }
        }
    }
    "success".to_string()
}

fn run_check_command(check_cmd: &str, cwd: &str) -> (bool, String) {
    use std::os::windows::process::CommandExt;
    let mut cmd = std::process::Command::new("cmd.exe");
    cmd.args(["/d", "/s", "/c", &format!("\"{check_cmd}\"")]);
    cmd.current_dir(cwd);
    cmd.stdin(std::process::Stdio::null());
    cmd.stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::piped());
    cmd.creation_flags(0x0800_0000);

    match cmd.output() {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            let mut combined = format!("{stdout}{stderr}");
            if combined.len() > 20_000 {
                combined.truncate(20_000);
            }
            (out.status.success(), combined)
        }
        Err(e) => (false, format!("Execution failed: {e}")),
    }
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
        if agent == "fake" {
            if self.resolve_fake_agent_script().is_none() {
                return Err(FleetError::agent_unavailable("fake-agent script not found"));
            }
            return Ok(());
        }
        let cfg = self.config.agents.get(agent);
        let bin = cfg.and_then(|c| c.bin.as_deref());
        match bin {
            Some(bin_path) => {
                if Path::new(bin_path).is_file() {
                    Ok(())
                } else {
                    Err(FleetError::agent_unavailable(format!(
                        "Agent {agent} is unavailable"
                    )))
                }
            }
            None => Err(FleetError::agent_unavailable(format!(
                "Agent {agent} has no executable"
            ))),
        }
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
        if !opts.levels.is_empty() && !opts.levels.iter().any(|l| l == effort) {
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

    fn append_event(&self, run_id: &str, event: Value) -> Result<(), FleetError> {
        let stored = self.store.append_event(run_id, event)?;
        let run = self
            .store
            .get_run(run_id)?
            .ok_or_else(|| FleetError::not_found("Run not found"))?;
        self.bus.emit(BusMsg::Event {
            task_id: run.task_id,
            stored,
        });
        Ok(())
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
        let Some(pid) = run.pid else {
            return false;
        };
        let Some(image) = get_process_image_name(pid as u32) else {
            return false;
        };
        if run.agent == "fake" || run.agent == "dsh" {
            if image == "node.exe" {
                return true;
            }
        }
        if let Some(cfg) = self.config.agents.get(&run.agent) {
            if let Some(bin) = cfg.bin.as_deref() {
                if let Some(name) = Path::new(bin).file_name().and_then(|s| s.to_str()) {
                    if image == name.to_ascii_lowercase() {
                        return true;
                    }
                }
            }
        }
        false
    }

    fn stop_attempt(&self, task: &Task) -> Result<(), FleetError> {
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
                if crate::win_pty::is_pid_alive(pid) {
                    kill_pid(pid);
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

        Ok(())
    }

    fn execute_run(
        &self,
        run: &Run,
        task: &Task,
        attempt: &ActiveAttempt,
    ) -> Result<(), FleetError> {
        let brief_file = self.paths.brief_file(&run.id);
        let _ = fs::write(&brief_file, &run.brief);

        let _ = self.append_event(
            &run.id,
            serde_json::json!({ "kind": "status", "status": "running" }),
        );
        if run.model.is_some() {
            let _ = self.append_event(
                &run.id,
                serde_json::json!({
                    "kind": "model",
                    "model": run.model,
                    "source": "configured"
                }),
            );
        }

        let scenario = extract_scenario(&run.brief);
        let node_bin = self.resolve_node_bin();
        let script = self
            .resolve_fake_agent_script()
            .unwrap_or_else(|| PathBuf::from("fake-agent.mjs"));

        let job = crate::win_pty::JobGuard::new_kill_on_close()
            .map_err(|e| FleetError::internal(format!("CreateJobObject failed: {e}")))?;

        use std::os::windows::process::CommandExt;
        let mut cmd = std::process::Command::new(&node_bin);
        cmd.arg(&script);
        cmd.arg(&scenario);
        cmd.current_dir(&task.worktree_path);
        cmd.stdin(std::process::Stdio::piped());
        cmd.stdout(std::process::Stdio::piped());
        cmd.stderr(std::process::Stdio::piped());
        cmd.creation_flags(0x0800_0000);

        let mut child = cmd
            .spawn()
            .map_err(|e| FleetError::internal(format!("Failed to spawn child: {e}")))?;
        let pid = child.id();
        let _ = job.assign_pid(pid);
        *attempt.job.lock().unwrap() = Some(job);

        let started_at = now_ms();
        self.update_run(
            &run.id,
            RunPatch {
                pid: Some(Some(pid as u64)),
                started_at: Some(Some(started_at)),
                status: Some("running".to_string()),
                ..Default::default()
            },
        )?;
        self.update_task(
            &task.id,
            TaskPatch {
                status: Some("running".to_string()),
                finished_at: Some(None),
                ..Default::default()
            },
        )?;

        if let Some(mut stdin) = child.stdin.take() {
            use std::io::Write;
            let _ = stdin.write_all(run.brief.as_bytes());
            let _ = stdin.flush();
            drop(stdin);
        }

        let (tx, rx) = std::sync::mpsc::channel();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        if let Some(stdout) = stdout {
            let tx_out = tx.clone();
            std::thread::spawn(move || {
                use std::io::{BufRead, BufReader};
                let reader = BufReader::new(stdout);
                for line in reader.lines().map_while(Result::ok) {
                    let _ = tx_out.send((line, "stdout"));
                }
            });
        }

        if let Some(stderr) = stderr {
            let tx_err = tx.clone();
            std::thread::spawn(move || {
                use std::io::{BufRead, BufReader};
                let reader = BufReader::new(stderr);
                for line in reader.lines().map_while(Result::ok) {
                    let _ = tx_err.send((line, "stderr"));
                }
            });
        }
        drop(tx);

        let total_timeout = Duration::from_secs_f64(
            (run.timeout_min.unwrap_or(self.config.timeouts.total_min) * 60.0).max(0.1),
        );
        let idle_timeout =
            Duration::from_secs_f64((self.config.timeouts.idle_min * 60.0).max(0.1));
        let start_instant = Instant::now();
        let mut last_activity = Instant::now();

        let mut has_usage = false;
        let mut total_input_tokens: Option<u64> = None;
        let mut total_output_tokens: Option<u64> = None;
        let mut total_cost_usd: Option<f64> = None;
        let mut session_id: Option<String> = None;
        let mut final_message: Option<String> = None;
        let mut last_error_category: Option<String> = None;
        let mut timed_out = false;
        let mut interrupted = false;

        loop {
            if attempt.aborted.load(Ordering::SeqCst) {
                interrupted = true;
                if let Some(job) = attempt.job.lock().unwrap().as_ref() {
                    let _ = job.terminate(1);
                }
                break;
            }

            if start_instant.elapsed() >= total_timeout || last_activity.elapsed() >= idle_timeout {
                timed_out = true;
                if let Some(job) = attempt.job.lock().unwrap().as_ref() {
                    let _ = job.terminate(1);
                }
                break;
            }

            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok((line, stream)) => {
                    last_activity = Instant::now();
                    let parsed: Result<Value, _> = serde_json::from_str(&line);
                    match parsed {
                        Ok(val) if val.is_object() => {
                            let type_str = val["type"].as_str().unwrap_or("");
                            match type_str {
                                "message" => {
                                    let text = val["text"].as_str().unwrap_or("");
                                    final_message = Some(text.to_string());
                                    let _ = self.append_event(
                                        &run.id,
                                        serde_json::json!({
                                            "kind": "message",
                                            "text": text,
                                        }),
                                    );
                                }
                                "command" => {
                                    let mut ev = serde_json::json!({
                                        "kind": "command",
                                        "cmd": val["cmd"].as_str().unwrap_or(""),
                                    });
                                    if let Some(code) = val["exitCode"].as_i64() {
                                        ev.as_object_mut()
                                            .unwrap()
                                            .insert("exitCode".into(), Value::from(code));
                                    }
                                    if let Some(out) = val["output"].as_str() {
                                        ev.as_object_mut()
                                            .unwrap()
                                            .insert("output".into(), Value::from(out));
                                    }
                                    let _ = self.append_event(&run.id, ev);
                                }
                                "edit" => {
                                    let mut ev = serde_json::json!({
                                        "kind": "file_edit",
                                        "path": val["path"].as_str().unwrap_or(""),
                                    });
                                    if let Some(a) = val["added"].as_u64() {
                                        ev.as_object_mut()
                                            .unwrap()
                                            .insert("added".into(), Value::from(a));
                                    }
                                    if let Some(r) = val["removed"].as_u64() {
                                        ev.as_object_mut()
                                            .unwrap()
                                            .insert("removed".into(), Value::from(r));
                                    }
                                    let _ = self.append_event(&run.id, ev);
                                }
                                "usage" => {
                                    has_usage = true;
                                    let mut ev = serde_json::json!({ "kind": "usage" });
                                    let obj = ev.as_object_mut().unwrap();
                                    let inp = val["inputTokens"].as_u64();
                                    if let Some(v) = inp {
                                        obj.insert("inputTokens".into(), Value::from(v));
                                        total_input_tokens =
                                            Some(total_input_tokens.unwrap_or(0) + v);
                                    }
                                    let cached = val["cachedInputTokens"].as_u64();
                                    if let Some(v) = cached {
                                        obj.insert("cachedInputTokens".into(), Value::from(v));
                                    }
                                    let out = val["outputTokens"].as_u64();
                                    if let Some(v) = out {
                                        obj.insert("outputTokens".into(), Value::from(v));
                                        total_output_tokens =
                                            Some(total_output_tokens.unwrap_or(0) + v);
                                    }
                                    let reasoning = val["reasoningTokens"].as_u64();
                                    if let Some(v) = reasoning {
                                        obj.insert("reasoningTokens".into(), Value::from(v));
                                    }
                                    if let Some(cost) = val["costUsd"].as_f64() {
                                        obj.insert("costUsd".into(), Value::from(cost));
                                        total_cost_usd =
                                            Some(total_cost_usd.unwrap_or(0.0) + cost);
                                    }
                                    let credits = val["credits"]
                                        .as_f64()
                                        .filter(|c| c.is_finite() && *c >= 0.0);
                                    let _ = self.append_event(&run.id, ev);
                                    if inp.is_some()
                                        || cached.is_some()
                                        || out.is_some()
                                        || reasoning.is_some()
                                        || credits.is_some()
                                    {
                                        let model_name = val["model"]
                                            .as_str()
                                            .filter(|s| !s.trim().is_empty())
                                            .unwrap_or("unknown")
                                            .to_string();
                                        let token_source = val["tokenSource"]
                                            .as_str()
                                            .filter(|s| matches!(*s, "reported" | "measured"))
                                            .unwrap_or("reported")
                                            .to_string();
                                        let delta = ModelUsageDelta {
                                            run_id: run.id.clone(),
                                            task_id: task.id.clone(),
                                            agent: run.agent.clone(),
                                            model: model_name,
                                            provider: val["provider"].as_str().map(str::to_string),
                                            day: local_usage_day(),
                                            input_tokens: inp,
                                            cached_input_tokens: cached,
                                            output_tokens: out,
                                            reasoning_tokens: reasoning,
                                            token_source,
                                            credits,
                                            billable: val["billable"].as_bool(),
                                            credit_source: credits.map(|_| "reported".to_string()),
                                        };
                                        if let Ok(row) = self.store.add_model_usage(delta) {
                                            self.bus.emit(BusMsg::ModelUsage {
                                                task_id: task.id.clone(),
                                                row,
                                            });
                                        }
                                    }
                                }
                                "session" => {
                                    if let Some(id) = val["id"].as_str() {
                                        session_id = Some(id.to_string());
                                        let _ = self.append_event(
                                            &run.id,
                                            serde_json::json!({
                                                "kind": "session",
                                                "id": id,
                                            }),
                                        );
                                    }
                                }
                                "error" => {
                                    let text = val["text"].as_str().unwrap_or("");
                                    let cat = if let Some(c) = val["category"].as_str() {
                                        if matches!(c, "quota" | "auth" | "agent" | "system") {
                                            c.to_string()
                                        } else if text.to_lowercase().contains("rate limit") {
                                            "quota".to_string()
                                        } else {
                                            "agent".to_string()
                                        }
                                    } else if text.to_lowercase().contains("rate limit") {
                                        "quota".to_string()
                                    } else {
                                        "agent".to_string()
                                    };
                                    last_error_category = Some(cat.clone());
                                    let _ = self.append_event(
                                        &run.id,
                                        serde_json::json!({
                                            "kind": "error",
                                            "category": cat,
                                            "text": text,
                                        }),
                                    );
                                }
                                _ => {
                                    let _ = self.append_event(
                                        &run.id,
                                        serde_json::json!({
                                            "kind": "raw",
                                            "stream": stream,
                                            "text": line,
                                        }),
                                    );
                                }
                            }
                        }
                        _ => {
                            let _ = self.append_event(
                                &run.id,
                                serde_json::json!({
                                    "kind": "raw",
                                    "stream": stream,
                                    "text": line,
                                }),
                            );
                        }
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    if let Ok(Some(_)) = child.try_wait() {
                        while let Ok((line, stream)) = rx.try_recv() {
                            let _ = self.append_event(
                                &run.id,
                                serde_json::json!({
                                    "kind": "raw",
                                    "stream": stream,
                                    "text": line,
                                }),
                            );
                        }
                        break;
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    break;
                }
            }
        }

        let exit_status = child.wait().ok();
        let exit_code = exit_status.and_then(|s| s.code().map(|c| c as i64));

        let outcome_status = if interrupted || attempt.aborted.load(Ordering::SeqCst) {
            "interrupted"
        } else if timed_out {
            "timeout"
        } else if exit_code != Some(0) || last_error_category.is_some() {
            "failed"
        } else {
            "done"
        };

        let mut check_passed = None;
        let mut final_status = outcome_status.to_string();
        if final_status == "done" && exit_code == Some(0) && task.check_cmd.is_some() {
            let check_cmd = task.check_cmd.as_ref().unwrap();
            let (passed, output) = run_check_command(check_cmd, &task.worktree_path);
            check_passed = Some(passed);
            let _ = self.append_event(
                &run.id,
                serde_json::json!({
                    "kind": "check",
                    "cmd": check_cmd,
                    "passed": passed,
                    "output": output,
                }),
            );
            if !passed {
                final_status = "failed".to_string();
                last_error_category = Some("check".to_string());
                let _ = self.append_event(
                    &run.id,
                    serde_json::json!({
                        "kind": "error",
                        "category": "check",
                        "text": format!("Check failed: {check_cmd}"),
                    }),
                );
            }
        }

        let worktree_dir = PathBuf::from(&task.worktree_path);
        if worktree_dir.exists()
            && final_status != "interrupted"
            && final_status != "taken_over"
            && !interrupted
        {
            if let Ok(plan) = self.plan(&task.plan_id) {
                let _ = worktree::reconcile_worktree_on_finish(
                    Path::new(&plan.repo_path),
                    &worktree_dir,
                    &plan.base_branch,
                    &task.branch,
                    final_status == "timeout",
                    &format!("fleet: {}", task.title),
                );
            }
        }

        let patch = RunPatch {
            status: Some(final_status.clone()),
            exit_code: Some(exit_code),
            ended_at: Some(Some(now_ms())),
            duration_ms: Some(Some(now_ms().saturating_sub(started_at))),
            check_passed: Some(check_passed),
            input_tokens: if has_usage {
                Some(total_input_tokens)
            } else {
                None
            },
            output_tokens: if has_usage {
                Some(total_output_tokens)
            } else {
                None
            },
            cost_usd: if has_usage { Some(total_cost_usd) } else { None },
            final_message: Some(final_message),
            error_category: if final_status == "failed" {
                Some(last_error_category.or_else(|| Some("agent".to_string())))
            } else {
                None
            },
            session_id: Some(session_id),
            ..Default::default()
        };
        self.finish(run, patch)?;

        Ok(())
    }

    fn schedule_queued(self: &Arc<Self>) {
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

        let mut attempts = self.active_attempts.lock().unwrap();
        let max_total = self.config.max_parallel_total;

        for run in queued_runs {
            if attempts.len() >= max_total {
                break;
            }
            let agent_active = attempts.values().filter(|a| a.agent == run.agent).count();
            let agent_limit = self
                .config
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
                let _ = service.execute_run(&run_clone, &task_clone, &attempt_clone);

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
                if crate::win_pty::is_pid_alive(pid_u32) && self.owns_pid(&run) {
                    kill_pid(pid_u32);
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
        let attempts = {
            let guard = self.active_attempts.lock().unwrap();
            guard.values().cloned().collect::<Vec<_>>()
        };
        for attempt in attempts {
            attempt.aborted.store(true, Ordering::SeqCst);
            if let Some(job) = attempt.job.lock().unwrap().as_ref() {
                let _ = job.terminate(1);
            }
        }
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
        validate_command_options(
            input.command_policy.as_deref(),
            input.allowed_commands.as_deref(),
            input.allowed_read_dirs.as_deref(),
        )?;
        let allowed_read_dirs =
            validate_allowed_read_dirs(input.allowed_read_dirs.as_deref().unwrap_or(&[]))?;
        validate_agent_command_policy(
            &input.agent,
            input.command_policy.as_deref(),
            input.allowed_commands.as_deref(),
            &allowed_read_dirs,
        )?;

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
                obj.insert("verified".to_string(), Value::Bool(false));
            }
        }
        Ok(val)
    }

    pub fn retry(
        self: &Arc<Self>,
        task_id: &str,
        input: RetryTaskOptions,
    ) -> Result<Value, FleetError> {
        self.assert_open()?;
        assert_model_id(input.model.as_deref())?;
        assert_timeout_min(input.timeout_min)?;
        validate_command_options(
            input.command_policy.as_deref(),
            input.allowed_commands.as_deref(),
            input.allowed_read_dirs.as_deref(),
        )?;

        self.with_task(task_id, || {
            let task = self.task(task_id)?;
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
            self.verify_reasoning(&agent, model.as_deref(), reasoning_effort.as_deref(), true)?;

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
            let allowed_read_dirs = validate_allowed_read_dirs(raw_dirs)?;
            validate_agent_command_policy(
                &agent,
                input.command_policy.as_deref(),
                input.allowed_commands.as_deref(),
                &allowed_read_dirs,
            )?;
            self.available(&agent)?;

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
                command_policy: input.command_policy.or(if previous.agent == agent {
                    previous.command_policy.clone()
                } else {
                    Some("ask".to_string())
                }),
                allowed_commands: input.allowed_commands.or(if previous.agent == agent {
                    previous.allowed_commands.clone()
                } else {
                    Some(Vec::new())
                }),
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
                    obj.insert("verified".to_string(), Value::Bool(false));
                }
            }
            Ok(val)
        })
    }

    pub fn stop(&self, task_id: &str) -> Result<(), FleetError> {
        self.with_task(task_id, || {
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
        let unknown = ReasoningOptions {
            levels: Vec::new(),
            current: None,
            source: "Chưa có metadata thinking cho model này; dùng mặc định CLI.".to_string(),
        };
        let Some(model) = model.map(str::trim).filter(|s| !s.is_empty()) else {
            return unknown;
        };
        if agent == "fake" {
            return unknown;
        }
        if agent == "qodercli" {
            let name = model
                .to_lowercase()
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .collect::<String>();
            match name.as_str() {
                "ultimate" | "sonus" | "cantus" => ReasoningOptions {
                    levels: vec![
                        "off".into(),
                        "low".into(),
                        "medium".into(),
                        "high".into(),
                        "xhigh".into(),
                        "max".into(),
                    ],
                    current: None,
                    source: "Qoder 1.1.86 /effort · 2026-11-14".into(),
                },
                "qwen4maxpreview" => ReasoningOptions {
                    levels: vec!["off".into(), "low".into(), "high".into(), "xhigh".into()],
                    current: None,
                    source: "Qoder 1.1.86 /effort · 2026-11-14".into(),
                },
                "qwen38max" | "qwen38flash" => ReasoningOptions {
                    levels: vec![
                        "off".into(),
                        "low".into(),
                        "medium".into(),
                        "xhigh".into(),
                    ],
                    current: None,
                    source: "Qoder 1.1.86 /effort · 2026-11-14".into(),
                },
                "kimik31pro" | "kimik28preview" | "glm53" => ReasoningOptions {
                    levels: vec!["off".into(), "low".into(), "high".into(), "max".into()],
                    current: None,
                    source: "Qoder 1.1.86 /effort · 2026-11-14".into(),
                },
                "glm53flash" | "deepseekv4pro" => ReasoningOptions {
                    levels: vec!["off".into(), "high".into(), "max".into()],
                    current: None,
                    source: "Qoder 1.1.86 /effort · 2026-11-14".into(),
                },
                "deepseekflash" => ReasoningOptions {
                    levels: vec!["off".into(), "low".into(), "high".into(), "max".into()],
                    current: None,
                    source: "Qoder 1.1.86 /effort · 2026-11-14".into(),
                },
                "minimaxm31flash" => ReasoningOptions {
                    levels: vec![
                        "off".into(),
                        "low".into(),
                        "medium".into(),
                        "high".into(),
                        "xhigh".into(),
                        "max".into(),
                    ],
                    current: None,
                    source: "Qoder 1.1.86 /effort · 2026-11-14".into(),
                },
                "kimik3" | "deepseekv4flash" => ReasoningOptions {
                    levels: vec!["low".into(), "high".into(), "max".into()],
                    current: None,
                    source: "docs.qoder.com/cli/model · 2026-11-14".into(),
                },
                "glm52" => ReasoningOptions {
                    levels: vec!["high".into(), "max".into()],
                    current: None,
                    source: "docs.qoder.com/cli/model · 2026-11-14".into(),
                },
                _ => unknown,
            }
        } else if agent == "codex" {
            let home = std::env::var("CODEX_HOME")
                .map(PathBuf::from)
                .or_else(|_| {
                    std::env::var("USERPROFILE").map(|u| PathBuf::from(u).join(".codex"))
                })
                .or_else(|_| std::env::var("HOME").map(|h| PathBuf::from(h).join(".codex")));
            if let Ok(home) = home {
                let file = home.join("models_cache.json");
                if file.is_file() {
                    if let Ok(raw) = fs::read_to_string(&file) {
                        if let Ok(json) = serde_json::from_str::<Value>(&raw) {
                            if let Some(models) = json["models"].as_array() {
                                if let Some(row) =
                                    models.iter().find(|m| m["slug"].as_str() == Some(model))
                                {
                                    let levels: Vec<String> = row["supported_reasoning_levels"]
                                        .as_array()
                                        .map(|arr| {
                                            arr.iter()
                                                .filter_map(|x| x["effort"].as_str())
                                                .filter(|e| is_reasoning_level(e))
                                                .map(|e| e.to_string())
                                                .collect()
                                        })
                                        .unwrap_or_default();
                                    let current = row["default_reasoning_level"]
                                        .as_str()
                                        .filter(|e| is_reasoning_level(e))
                                        .map(|e| e.to_string());
                                    return ReasoningOptions {
                                        levels,
                                        current,
                                        source: "Codex models_cache.json".into(),
                                    };
                                }
                            }
                        }
                    }
                }
            }
            unknown
        } else if agent == "opencode" {
            let file = std::env::var("OPENCODE_CONFIG")
                .map(PathBuf::from)
                .or_else(|_| {
                    std::env::var("USERPROFILE")
                        .map(|u| PathBuf::from(u).join(".config").join("opencode").join("opencode.json"))
                })
                .or_else(|_| {
                    std::env::var("HOME")
                        .map(|h| PathBuf::from(h).join(".config").join("opencode").join("opencode.json"))
                });
            if let Ok(file) = file {
                if file.is_file() {
                    if let Ok(raw) = fs::read_to_string(&file) {
                        if let Ok(config) = serde_json::from_str::<Value>(&raw) {
                            if let Some(slash) = model.find('/') {
                                let provider = &model[..slash];
                                let name = model[slash + 1..].split('#').next().unwrap_or("");
                                let variants = config
                                    .get("providers")
                                    .or_else(|| config.get("provider"))
                                    .and_then(|p| p.get(provider))
                                    .and_then(|p| p.get("models"))
                                    .and_then(|m| m.get(name))
                                    .and_then(|m| m.get("variants"));
                                if let Some(vars) = variants {
                                    let mut levels = Vec::new();
                                    if let Some(arr) = vars.as_array() {
                                        for item in arr {
                                            if item["disabled"].as_bool() != Some(true) {
                                                if let Some(id) = item["id"].as_str() {
                                                    if is_reasoning_level(id) {
                                                        levels.push(id.to_string());
                                                    }
                                                }
                                            }
                                        }
                                    } else if let Some(obj) = vars.as_object() {
                                        for (id, val) in obj {
                                            if val["disabled"].as_bool() != Some(true)
                                                && is_reasoning_level(id)
                                            {
                                                levels.push(id.to_string());
                                            }
                                        }
                                    }
                                    if !levels.is_empty() {
                                        return ReasoningOptions {
                                            levels,
                                            current: None,
                                            source: "OpenCode configured model variants".into(),
                                        };
                                    }
                                }
                            }
                        }
                    }
                }
            }
            unknown
        } else {
            unknown
        }
    }

    pub fn list_agents(&self) -> Vec<AgentInfo> {
        let mut list = Vec::new();
        for id in ["codex", "qodercli", "agy", "opencode", "dsh", "fake"] {
            if id == "fake" {
                list.push(AgentInfo {
                    id: "fake".to_string(),
                    ok: true,
                    version: Some("1.0.0".to_string()),
                    reason: None,
                    max_parallel: 2,
                });
            } else {
                let cfg = self.config.agents.get(id);
                let bin = cfg.and_then(|c| c.bin.as_deref());
                let ok = bin.is_some_and(|b| Path::new(b).is_file());
                let max_parallel = cfg.map(|c| c.max_parallel as u64).unwrap_or(2);
                list.push(AgentInfo {
                    id: id.to_string(),
                    ok,
                    version: None,
                    reason: if !ok {
                        Some("Agent has no executable".to_string())
                    } else {
                        None
                    },
                    max_parallel,
                });
            }
        }
        list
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

        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let fixture_script = manifest
            .parent()
            .unwrap()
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

        assert!(crate::win_pty::is_pid_alive(parent_pid), "parent must be alive");
        assert!(crate::win_pty::is_pid_alive(child_pid), "child must be alive");

        // Stop attempt
        service.stop(&task_id).unwrap();

        // Give JobGuard a moment to terminate entire tree
        std::thread::sleep(Duration::from_millis(300));

        // BOTH parent and child PID must be dead!
        assert!(
            !crate::win_pty::is_pid_alive(parent_pid),
            "parent process must be killed by JobGuard"
        );
        assert!(
            !crate::win_pty::is_pid_alive(child_pid),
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
        assert!(crate::win_pty::is_pid_alive(orphan_pid));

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
            !crate::win_pty::is_pid_alive(orphan_pid),
            "orphan process should be killed"
        );

        let rec_task = service.task(&task.id).unwrap();
        assert_eq!(rec_task.status, "interrupted");
        let rec_run = service.store.get_run(&run.id).unwrap().unwrap();
        assert_eq!(rec_run.status, "interrupted");

        let _ = child.kill();
    }
}
