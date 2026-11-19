#![allow(dead_code)]

use anyhow::{Context, Result, bail};
use reqwest::{blocking::Client, redirect::Policy, header};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
    time::{Duration, Instant},
};
pub use crate::protocol::Task;
use crate::protocol::{
    AgentInfo, AgentModel, AgentModelList, BenchScore, ConnectedClient, ConnectionHistoryEntry,
    CreatePlanRequest, CreateTaskRequest, DashboardSnapshot, DashboardTool, EvalResponse,
    EventEnvelope, LeaderGuideResponse, MergeResult, MergeTaskRequest, ModelPrices,
    ObservabilitySnapshot, Plan, ReasoningOptions, RepositoryValidation, ReviewInput,
    RetryTaskRequest, Run, RunModelUsage, RunRef, StoredEvent, TaskDiffResponse,
    TaskFileCountsResponse, TaskResult, TaskReview, TaskUsageSummary, TerminalSessionInfo,
    UsageReport,
};

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);
const LONG_TIMEOUT: Duration = Duration::from_secs(20);
const CORE_START_TIMEOUT: Duration = Duration::from_secs(8);
const PROBE_TCP_TIMEOUT: Duration = Duration::from_millis(60);
const PROBE_HTTP_TIMEOUT: Duration = Duration::from_millis(1_500);
const SPAWN_POLL_INTERVAL: Duration = Duration::from_millis(25);
const SPAWN_FALLBACK_PROBE_DELAY: Duration = Duration::from_millis(400);
const SPAWN_FALLBACK_PROBE_INTERVAL: Duration = Duration::from_millis(120);

static CLI_SERVER_URL: OnceLock<String> = OnceLock::new();
static CLI_TOKEN_FILE: OnceLock<PathBuf> = OnceLock::new();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoreAttachmentMode {
    Attached,
    Detached,
}

impl CoreAttachmentMode {
    pub fn as_label(self) -> &'static str {
        match self {
            Self::Attached => "ATTACHED",
            Self::Detached => "DETACHED",
        }
    }
}

/// Ownership handle for an `agent-fleet-core` process spawned by the UI in Mode A (`Attached`).
/// Holding the Windows `JobGuard` (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) guarantees the core
/// process tree is terminated even if the UI exits abruptly or crashes.
pub struct OwnedCoreHandle {
    child: Option<std::process::Child>,
    #[cfg(windows)]
    job: Option<agent_fleet_core::win_pty::JobGuard>,
}

impl OwnedCoreHandle {
    pub fn pid(&self) -> u32 {
        self.child.as_ref().map_or(0, std::process::Child::id)
    }

    pub fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        match self.child.as_mut() {
            Some(child) => child.try_wait(),
            None => Ok(None),
        }
    }

    /// Force-terminates the owned core process tree and reaps the child handle.
    pub fn terminate_tree(&mut self) {
        #[cfg(windows)]
        if let Some(job) = self.job.take() {
            let _ = job.terminate(1);
            drop(job);
        }
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    /// Drops the handle cleanly without terminating the underlying detached process.
    fn detach(mut self) {
        #[cfg(windows)]
        {
            let _ = self.job.take();
        }
        drop(self.child.take());
    }
}

impl Drop for OwnedCoreHandle {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            match child.try_wait() {
                Ok(Some(_)) => {
                    #[cfg(windows)]
                    {
                        let _ = self.job.take();
                    }
                }
                _ => {
                    self.child = Some(child);
                    self.terminate_tree();
                }
            }
        }
    }
}

/// Validates `--server-url` / `--token-file` CLI flags once at startup so every worker thread
/// (`Backend::from_directory`) inherits the pinned external server without mutating process env.
pub fn configure_cli_overrides(server_url: Option<&str>, token_file: Option<&str>) -> Result<()> {
    if let Some(raw_url) = server_url.map(str::trim).filter(|s| !s.is_empty()) {
        let normalized = validate_loopback_origin(raw_url)?;
        let _ = CLI_SERVER_URL.set(normalized);
    }
    if let Some(raw_token) = token_file.map(str::trim).filter(|s| !s.is_empty()) {
        let _ = CLI_TOKEN_FILE.set(PathBuf::from(raw_token));
    }
    Ok(())
}

fn validate_loopback_origin(base: &str) -> Result<String> {
    let url = reqwest::Url::parse(base).context("URL server Fleet không hợp lệ")?;
    // Do not forward local credentials to DNS hosts, proxies or redirects.
    if url.scheme() != "http"
        || url.host_str() != Some("127.0.0.1")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.path() != "/"
    {
        bail!("Chỉ hỗ trợ server HTTP tại 127.0.0.1");
    }
    Ok(base.trim_end_matches('/').to_string())
}

fn pinned_server_url(explicit_override: Option<&str>) -> Result<Option<String>> {
    if let Some(raw) = explicit_override.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(Some(validate_loopback_origin(raw)?));
    }
    if let Some(cli) = CLI_SERVER_URL.get() {
        return Ok(Some(cli.clone()));
    }
    if let Ok(raw) = std::env::var("FLEET_SERVER_URL") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Ok(Some(validate_loopback_origin(trimmed)?));
        }
    }
    Ok(None)
}

fn read_token_for_directory(directory: &Path) -> Result<String> {
    let token_path = if let Some(cli_path) = CLI_TOKEN_FILE.get() {
        cli_path.clone()
    } else if let Some(env_path) = std::env::var_os("FLEET_TOKEN_FILE")
        .map(|s| s.to_string_lossy().trim().to_string())
        .filter(|s| !s.is_empty())
    {
        PathBuf::from(env_path)
    } else {
        directory.join("token")
    };
    let raw = std::fs::read_to_string(&token_path)
        .with_context(|| format!("Không đọc được token của server Fleet ({})", token_path.display()))?;
    Ok(raw.trim().to_string())
}

fn resolve_directory_endpoint(directory: &Path) -> Result<(String, String)> {
    let token = read_token_for_directory(directory)?;
    if let Some(pinned) = pinned_server_url(None)? {
        return Ok((pinned, token));
    }
    if let Ok(bytes) = std::fs::read(directory.join("server.json")) {
        if let Ok(info) = serde_json::from_slice::<Value>(&bytes) {
            let alive = info["pid"]
                .as_u64()
                .and_then(|p| u32::try_from(p).ok())
                .is_none_or(agent_fleet_core::win_pty::is_pid_alive);
            if alive {
                if let Some(port) = info["port"].as_u64().filter(|p| *p > 0 && *p <= 65535) {
                    return Ok((format!("http://127.0.0.1:{port}"), token));
                }
                if let Some(url) = info["url"].as_str() {
                    if let Ok(normalized) = validate_loopback_origin(url) {
                        return Ok((normalized, token));
                    }
                }
            }
        }
    }
    let config: Value = serde_json::from_slice(
        &std::fs::read(directory.join("fleet.config.json"))
            .context("Không đọc được fleet.config.json; hãy mở server Fleet trước.")?,
    )?;
    let port = config["port"]
        .as_u64()
        .filter(|p| *p > 0 && *p <= 65535)
        .context("Cổng Fleet không hợp lệ")?;
    Ok((format!("http://127.0.0.1:{port}"), token))
}

#[derive(Clone)]
pub struct Backend {
    pub base: String,
    client: Client,
    token: String,
}

impl Backend {
    pub fn from_directory(directory: &Path) -> Result<Self> {
        let (url, token) = resolve_directory_endpoint(directory)?;
        Self::new(&url, &token)
    }

    pub fn ensure_core_running(directory: &Path) -> Result<Self> {
        Self::connect_or_spawn(directory, true).map(|(backend, _, _)| backend)
    }

    pub fn connect_or_spawn(
        directory: &Path,
        explicit_detached: bool,
    ) -> Result<(Self, CoreAttachmentMode, Option<OwnedCoreHandle>)> {
        Self::connect_or_spawn_with(directory, None, None, explicit_detached, CORE_START_TIMEOUT)
    }

    pub(crate) fn connect_or_spawn_with(
        directory: &Path,
        pinned_url: Option<&str>,
        core_bin: Option<&Path>,
        explicit_detached: bool,
        timeout: Duration,
    ) -> Result<(Self, CoreAttachmentMode, Option<OwnedCoreHandle>)> {
        if let Some(url) = pinned_server_url(pinned_url)? {
            let token = read_token_for_directory(directory)?;
            let backend = Self::new(&url, &token)?;
            let id = backend.instance_id()?;
            verify_pinned_instance_id(&id)?;
            return Ok((backend, CoreAttachmentMode::Detached, None));
        }
        if let Ok((backend, id)) = probe_directory(directory) {
            verify_pinned_instance_id(&id)?;
            return Ok((backend, CoreAttachmentMode::Detached, None));
        }
        let resolved_bin = match core_bin {
            Some(path) => path.to_path_buf(),
            None => locate_core_binary()?,
        };
        Self::spawn_core_process(directory, &resolved_bin, timeout, !explicit_detached)
    }

    fn ensure_core_running_with(directory: &Path, core_bin: &Path, timeout: Duration) -> Result<Self> {
        Self::spawn_core_process(directory, core_bin, timeout, false).map(|(backend, _, _)| backend)
    }

    fn spawn_core_process(
        directory: &Path,
        core_bin: &Path,
        timeout: Duration,
        attach_job: bool,
    ) -> Result<(Self, CoreAttachmentMode, Option<OwnedCoreHandle>)> {
        std::fs::create_dir_all(directory)
            .with_context(|| format!("Không tạo được thư mục dữ liệu {}", directory.display()))?;
        let pre_spawn_server_info = std::fs::read(directory.join("server.json")).ok();

        #[cfg(windows)]
        let job = if attach_job {
            Some(
                agent_fleet_core::win_pty::JobGuard::new_kill_on_close()
                    .context("Không tạo được Windows Job Object cho agent-fleet-core")?,
            )
        } else {
            None
        };

        let mut cmd = std::process::Command::new(core_bin);
        cmd.arg("--data-dir")
            .arg(directory)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            if attach_job {
                cmd.creation_flags(CREATE_NO_WINDOW);
            } else {
                cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
            }
        }
        let mut child = cmd
            .spawn()
            .with_context(|| format!("Không khởi chạy được {}", core_bin.display()))?;

        #[cfg(windows)]
        if let Some(ref guard) = job {
            if let Err(err) = guard.assign_pid(child.id()) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(err).context("Không gán được agent-fleet-core vào Windows Job Object");
            }
        }

        let mut owned = if attach_job {
            Some(OwnedCoreHandle {
                child: Some(child),
                #[cfg(windows)]
                job,
            })
        } else {
            // In detached mode we keep a temporary `Child` handle only to detect premature exit
            // during startup; once ready it is dropped without killing the detached server.
            Some(OwnedCoreHandle {
                child: Some(child),
                #[cfg(windows)]
                job: None,
            })
        };

        let spawn_started = Instant::now();
        let mut last_fallback_probe: Option<Instant> = None;
        let deadline = spawn_started + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            std::thread::sleep(remaining.min(SPAWN_POLL_INTERVAL));

            let exited = owned
                .as_mut()
                .and_then(|h| h.try_wait().ok().flatten());

            let server_info_changed = std::fs::read(directory.join("server.json"))
                .ok()
                .is_some_and(|bytes| pre_spawn_server_info.as_ref() != Some(&bytes));
            let should_probe = server_info_changed
                || exited.is_some()
                || (spawn_started.elapsed() >= SPAWN_FALLBACK_PROBE_DELAY
                    && last_fallback_probe
                        .is_none_or(|t| t.elapsed() >= SPAWN_FALLBACK_PROBE_INTERVAL));

            if should_probe {
                if !server_info_changed {
                    last_fallback_probe = Some(Instant::now());
                }
                if let Ok((backend, id)) = probe_directory(directory) {
                    verify_pinned_instance_id(&id)?;
                    if exited.is_some() || !attach_job {
                        // Either a concurrent core won the profile lock (our spawned child exited)
                        // or detached mode was requested: detach cleanly without keeping a Job handle.
                        if let Some(handle) = owned.take() {
                            handle.detach();
                        }
                        return Ok((backend, CoreAttachmentMode::Detached, None));
                    }
                    return Ok((backend, CoreAttachmentMode::Attached, owned));
                }
            }

            if let Some(status) = exited {
                if let Some(handle) = owned.take() {
                    handle.detach();
                }
                bail!("agent-fleet-core thoát sớm với mã {status}");
            }
        }

        // Timed out before core became healthy: clean up any stuck spawned child.
        if let Some(mut handle) = owned.take() {
            handle.terminate_tree();
        }
        bail!(
            "Server Fleet không phản hồi trong {} giây sau khi khởi chạy {}",
            timeout.as_secs().max(1),
            core_bin.display()
        )
    }

    /// Gracefully shuts down an owned core (`POST /api/shutdown` + wait exit, fallback
    /// terminate process tree). When `owned` is `None` (Mode B / external core), this is a
    /// strict no-op and never calls `/api/shutdown`.
    pub fn shutdown_core_gracefully(&self, owned: Option<OwnedCoreHandle>, timeout: Duration) {
        let Some(mut handle) = owned else {
            return;
        };
        if matches!(handle.try_wait(), Ok(Some(_))) {
            return;
        }
        let deadline = Instant::now() + timeout;
        let req_timeout = timeout
            .min(Duration::from_secs(3))
            .max(Duration::from_millis(50));
        let shutdown_ok = self
            .request_with_timeout(reqwest::Method::POST, "/api/shutdown", None, req_timeout)
            .is_ok();
        if shutdown_ok {
            while Instant::now() < deadline {
                if matches!(handle.try_wait(), Ok(Some(_))) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
        } else if matches!(handle.try_wait(), Ok(Some(_))) {
            return;
        }
        handle.terminate_tree();
    }

    /// Force-terminates an owned core handle directly without HTTP shutdown.
    pub fn terminate_owned_core(mut owned: OwnedCoreHandle) {
        owned.terminate_tree();
    }

    pub fn new(base: &str, token: &str) -> Result<Self> {
        Self::new_with_timeouts(base, token, Duration::from_secs(2), Duration::from_secs(4))
    }

    fn new_with_timeouts(
        base: &str,
        token: &str,
        connect_timeout: Duration,
        timeout: Duration,
    ) -> Result<Self> {
        let normalized = validate_loopback_origin(base)?;
        let mut headers = header::HeaderMap::new();
        let mut auth = header::HeaderValue::from_str(token).context("Token không hợp lệ")?;
        auth.set_sensitive(true);
        headers.insert("x-fleet-token", auth);
        let client = Client::builder()
            .default_headers(headers)
            .no_proxy()
            .redirect(Policy::none())
            .connect_timeout(connect_timeout)
            .timeout(timeout)
            .build()?;
        Ok(Self { base: normalized, client, token: token.into() })
    }

    pub fn request(&self, method: reqwest::Method, path: &str, body: Option<&Value>) -> Result<Value> {
        self.request_with_timeout(method, path, body, DEFAULT_TIMEOUT)
    }

    /// Same as [`Backend::request`] but allows a longer timeout for slow endpoints
    /// (model refresh, merge) without widening the default loopback budget.
    pub fn request_with_timeout(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
        timeout: Duration,
    ) -> Result<Value> {
        let mut request = self.client.request(method, format!("{}{path}", self.base)).timeout(timeout);
        if let Some(body) = body { request = request.json(body); }
        let response = request.send().map_err(|_| anyhow::anyhow!("Không kết nối được server Fleet. Kiểm tra server rồi bấm Tải lại."))?;
        let status = response.status();
        if !status.is_success() {
            let code = status.as_u16();
            if code == 401 {
                bail!("Fleet HTTP 401: token đã đổi, hãy khởi động lại bản thử");
            }
            // Server error bodies may contain command output; keep only a short,
            // single-line `message` and never echo the token.
            let raw = response.text().unwrap_or_default();
            let message = serde_json::from_str::<Value>(&raw).ok()
                .and_then(|value| value["message"].as_str().map(str::to_owned))
                .map(|text| sanitize_message(&text, &self.token))
                .filter(|text| !text.is_empty());
            match message {
                Some(message) => bail!("Fleet HTTP {code}: {message}"),
                None => bail!("Fleet HTTP {code}"),
            }
        }
        if status.as_u16() == 204 { return Ok(Value::Null); }
        response.json().context("Server trả JSON không hợp lệ")
    }

    pub fn instance_id(&self) -> Result<String> {
        self.instance_id_with_timeout(DEFAULT_TIMEOUT)
    }

    pub fn instance_id_with_timeout(&self, timeout: Duration) -> Result<String> {
        let health = self.request_with_timeout(reqwest::Method::GET, "/api/health", None, timeout)?;
        let id = health["instanceId"]
            .as_str()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .context("Server không trả instanceId hợp lệ")?;
        Ok(id.to_string())
    }

    pub fn tasks(&self) -> Result<Vec<Task>> {
        serde_json::from_value(self.request(reqwest::Method::GET, "/api/tasks", None)?)
            .context("Danh sách công việc không hợp lệ")
    }

    pub fn plans(&self) -> Result<Vec<Plan>> {
        serde_json::from_value(self.request(reqwest::Method::GET, "/api/plans", None)?)
            .context("Danh sách kế hoạch không hợp lệ")
    }

    pub fn create_plan(&self, req: &CreatePlanRequest) -> Result<Plan> {
        let body = serde_json::to_value(req)?;
        serde_json::from_value(self.request(reqwest::Method::POST, "/api/plans", Some(&body))?)
            .context("Kế hoạch trả về không hợp lệ")
    }

    pub fn tasks_for_plan(&self, plan_id: Option<&str>) -> Result<Vec<Task>> {
        let path = match plan_id.map(str::trim).filter(|id| !id.is_empty()) {
            Some(id) => format!("/api/tasks?planId={}", segment(id)),
            None => "/api/tasks".into(),
        };
        serde_json::from_value(self.request(reqwest::Method::GET, &path, None)?)
            .context("Danh sách công việc không hợp lệ")
    }

    pub fn task_result(&self, task_id: &str) -> Result<TaskResult> {
        let path = format!("/api/tasks/{}", segment(task_id));
        serde_json::from_value(self.request(reqwest::Method::GET, &path, None)?)
            .context("Kết quả công việc không hợp lệ")
    }

    pub fn task_runs(&self, task_id: &str) -> Result<Vec<Run>> {
        let path = format!("/api/tasks/{}/runs", segment(task_id));
        serde_json::from_value(self.request(reqwest::Method::GET, &path, None)?)
            .context("Danh sách lượt chạy không hợp lệ")
    }

    pub fn run_events_after(
        &self,
        run_id: &str,
        after_seq: Option<u64>,
        tail: Option<u64>,
    ) -> Result<Vec<StoredEvent>> {
        let mut query: Vec<String> = Vec::new();
        if let Some(after_seq) = after_seq { query.push(format!("afterSeq={after_seq}")); }
        if let Some(tail) = tail { query.push(format!("tail={tail}")); }
        let path = if query.is_empty() {
            format!("/api/runs/{}/events", segment(run_id))
        } else {
            format!("/api/runs/{}/events?{}", segment(run_id), query.join("&"))
        };
        serde_json::from_value(self.request(reqwest::Method::GET, &path, None)?)
            .context("Nhật ký không hợp lệ")
    }

    pub fn create_task(&self, req: &CreateTaskRequest) -> Result<Task> {
        let body = serde_json::to_value(req)?;
        // `server/service.ts:155` returns `Task & { verified?: boolean }`; the
        // extra field is intentionally ignored by the shared `Task` type.
        serde_json::from_value(self.request(reqwest::Method::POST, "/api/tasks", Some(&body))?)
            .context("Công việc trả về không hợp lệ")
    }

    pub fn retry_task(
        &self,
        task_id: &str,
        is_continue: bool,
        req: &RetryTaskRequest,
    ) -> Result<Run> {
        let action = if is_continue { "continue" } else { "retry" };
        let path = format!("/api/tasks/{}/{action}", segment(task_id));
        let body = serde_json::to_value(req)?;
        // `server/service.ts:214` returns `Run & { verified?: boolean }`.
        serde_json::from_value(self.request(reqwest::Method::POST, &path, Some(&body))?)
            .context("Lượt chạy trả về không hợp lệ")
    }

    pub fn stop_task(&self, task_id: &str) -> Result<()> {
        self.action_204("stop", task_id)
    }

    pub fn takeover_task(&self, task_id: &str) -> Result<()> {
        self.action_204("takeover", task_id)
    }

    pub fn mark_task_done(&self, task_id: &str) -> Result<()> {
        self.action_204("done", task_id)
    }

    pub fn discard_task(&self, task_id: &str) -> Result<()> {
        self.action_204("discard", task_id)
    }

    fn action_204(&self, action: &str, task_id: &str) -> Result<()> {
        let path = format!("/api/tasks/{}/{action}", segment(task_id));
        self.request(reqwest::Method::POST, &path, None)?;
        Ok(())
    }

    pub fn merge_task(&self, task_id: &str, req: &MergeTaskRequest) -> Result<MergeResult> {
        let path = format!("/api/tasks/{}/merge", segment(task_id));
        let body = serde_json::to_value(req)?;
        serde_json::from_value(self.request_with_timeout(
            reqwest::Method::POST,
            &path,
            Some(&body),
            LONG_TIMEOUT,
        )?)
        .context("Kết quả merge không hợp lệ")
    }

    pub fn task_diff(&self, task_id: &str) -> Result<TaskDiffResponse> {
        let path = format!("/api/tasks/{}/diff", segment(task_id));
        serde_json::from_value(self.request(reqwest::Method::GET, &path, None)?)
            .context("Diff công việc không hợp lệ")
    }

    pub fn task_file_counts(&self) -> Result<TaskFileCountsResponse> {
        self.task_file_counts_with_timeout(DEFAULT_TIMEOUT)
    }

    /// Fetch git file counts across task worktrees using a caller-supplied timeout
    /// so slow background refreshes do not prematurely abort on large profiles.
    pub fn task_file_counts_with_timeout(&self, timeout: Duration) -> Result<TaskFileCountsResponse> {
        serde_json::from_value(self.request_with_timeout(
            reqwest::Method::GET,
            "/api/tasks/file-counts",
            None,
            timeout,
        )?)
        .context("Số liệu tệp không hợp lệ")
    }

    pub fn task_model_usage(&self, task_id: &str) -> Result<Vec<RunModelUsage>> {
        let path = format!("/api/tasks/{}/model-usage", segment(task_id));
        serde_json::from_value(self.request(reqwest::Method::GET, &path, None)?)
            .context("Sử dụng model không hợp lệ")
    }

    pub fn batch_usage_summary(&self, task_ids: &[String]) -> Result<Vec<TaskUsageSummary>> {
        // The server rejects an empty `taskIds` with 400 (`server/api.ts:261`).
        let ids: Vec<String> = task_ids.iter()
            .map(|id| id.trim())
            .filter(|id| !id.is_empty())
            .map(segment)
            .collect();
        if ids.is_empty() { return Ok(Vec::new()); }
        let path = format!("/api/model-usage?taskIds={}", ids.join(","));
        serde_json::from_value(self.request(reqwest::Method::GET, &path, None)?)
            .context("Tổng hợp sử dụng không hợp lệ")
    }

    pub fn task_reviews(&self, task_id: &str) -> Result<Vec<TaskReview>> {
        let path = format!("/api/tasks/{}/reviews", segment(task_id));
        serde_json::from_value(self.request(reqwest::Method::GET, &path, None)?)
            .context("Đánh giá công việc không hợp lệ")
    }

    pub fn upsert_review(&self, task_id: &str, req: &ReviewInput) -> Result<TaskReview> {
        let path = format!("/api/tasks/{}/review", segment(task_id));
        let body = serde_json::to_value(req)?;
        serde_json::from_value(self.request(reqwest::Method::POST, &path, Some(&body))?)
            .context("Đánh giá trả về không hợp lệ")
    }

    pub fn delete_review(&self, review_id: &str) -> Result<()> {
        let path = format!("/api/reviews/{}", segment(review_id));
        self.request(reqwest::Method::DELETE, &path, None)?;
        Ok(())
    }

    pub fn agents(&self) -> Result<Vec<AgentInfo>> {
        serde_json::from_value(self.request(reqwest::Method::GET, "/api/agents", None)?)
            .context("Danh sách agent không hợp lệ")
    }

    pub fn agent_models(&self, agent_id: &str, refresh: bool) -> Result<AgentModelList> {
        let path = format!(
            "/api/agents/{}/models?refresh={}",
            segment(agent_id),
            if refresh { 1 } else { 0 }
        );
        // Refreshing probes the agent CLI; give it more room than a plain read.
        let timeout = if refresh { LONG_TIMEOUT } else { DEFAULT_TIMEOUT };
        serde_json::from_value(
            self.request_with_timeout(reqwest::Method::GET, &path, None, timeout)?,
        )
        .context("Danh sách model không hợp lệ")
    }

    pub fn agent_reasoning(
        &self,
        agent_id: &str,
        model: Option<&str>,
    ) -> Result<ReasoningOptions> {
        let mut path = format!("/api/agents/{}/reasoning", segment(agent_id));
        if let Some(model) = model.map(str::trim).filter(|model| !model.is_empty()) {
            path.push_str(&format!("?model={}", segment(model)));
        }
        serde_json::from_value(self.request(reqwest::Method::GET, &path, None)?)
            .context("Tuỳ chọn reasoning không hợp lệ")
    }

    pub fn create_terminal_session(
        &self,
        agent: &str,
        plan_id: Option<&str>,
        task_id: Option<&str>,
    ) -> Result<TerminalSessionInfo> {
        let mut body = json!({ "agent": agent });
        if let Some(plan_id) = plan_id { body["planId"] = json!(plan_id); }
        if let Some(task_id) = task_id { body["taskId"] = json!(task_id); }
        serde_json::from_value(
            self.request(reqwest::Method::POST, "/api/terminal-sessions", Some(&body))?,
        )
        .context("Phiên terminal không hợp lệ")
    }

    pub fn close_terminal_session(&self, session_id: &str) -> Result<()> {
        let path = format!("/api/terminal-sessions/{}", segment(session_id));
        self.request(reqwest::Method::DELETE, &path, None)?;
        Ok(())
    }

    pub fn dashboard(&self) -> Result<DashboardSnapshot> {
        serde_json::from_value(self.request(reqwest::Method::GET, "/api/dashboard", None)?)
            .context("Dữ liệu tổng quan không hợp lệ")
    }

    pub fn check_dashboard_agent(&self, agent: &str) -> Result<DashboardTool> {
        let body = json!({ "agent": agent });
        serde_json::from_value(self.request_with_timeout(
            reqwest::Method::POST,
            "/api/dashboard/check",
            Some(&body),
            LONG_TIMEOUT,
        )?)
        .context("Kết quả kiểm tra CLI không hợp lệ")
    }

    pub fn patch_agent_model(
        &self,
        agent: &str,
        model: &str,
        pinned: Option<bool>,
        hidden: Option<bool>,
    ) -> Result<AgentModel> {
        let path = format!("/api/agents/{}/models/{}", segment(agent), segment(model));
        let mut obj = serde_json::Map::new();
        if let Some(p) = pinned {
            obj.insert("pinned".into(), json!(p));
        }
        if let Some(h) = hidden {
            obj.insert("hidden".into(), json!(h));
        }
        let body = Value::Object(obj);
        serde_json::from_value(self.request(reqwest::Method::PATCH, &path, Some(&body))?)
            .context("Tuỳ chỉnh model trả về không hợp lệ")
    }

    pub fn eval_summary(&self, days: u64, all: bool) -> Result<EvalResponse> {
        let path = format!("/api/eval?days={days}&all={}", if all { 1 } else { 0 });
        serde_json::from_value(self.request(reqwest::Method::GET, &path, None)?)
            .context("Dữ liệu đánh giá model không hợp lệ")
    }

    pub fn model_prices(&self) -> Result<ModelPrices> {
        serde_json::from_value(self.request(reqwest::Method::GET, "/api/model-prices", None)?)
            .context("Bảng giá model không hợp lệ")
    }

    pub fn save_model_prices(&self, prices: &ModelPrices) -> Result<ModelPrices> {
        let body = serde_json::to_value(prices)?;
        serde_json::from_value(self.request(reqwest::Method::PUT, "/api/model-prices", Some(&body))?)
            .context("Bảng giá model lưu về không hợp lệ")
    }

    pub fn bench_scores(&self) -> Result<Vec<BenchScore>> {
        serde_json::from_value(self.request(reqwest::Method::GET, "/api/bench-scores", None)?)
            .context("Danh sách điểm bench không hợp lệ")
    }

    pub fn add_bench_score(&self, body: &Value) -> Result<BenchScore> {
        serde_json::from_value(self.request(reqwest::Method::POST, "/api/bench-scores", Some(body))?)
            .context("Điểm bench trả về không hợp lệ")
    }

    pub fn delete_bench_score(&self, id: &str) -> Result<()> {
        let path = format!("/api/bench-scores/{}", segment(id));
        self.request(reqwest::Method::DELETE, &path, None)?;
        Ok(())
    }

    pub fn usage_report(&self, days: u64) -> Result<UsageReport> {
        let path = format!("/api/usage-report?days={days}");
        serde_json::from_value(self.request(reqwest::Method::GET, &path, None)?)
            .context("Báo cáo sử dụng token không hợp lệ")
    }

    pub fn observability(&self, plan_id: Option<&str>) -> Result<ObservabilitySnapshot> {
        self.observability_with_timeout(plan_id, DEFAULT_TIMEOUT)
    }

    /// Fetch system/log observability using a caller-supplied timeout so an uncached
    /// cold log scan (>10s) does not fail with the default loopback budget.
    pub fn observability_with_timeout(
        &self,
        plan_id: Option<&str>,
        timeout: Duration,
    ) -> Result<ObservabilitySnapshot> {
        let path = match plan_id.map(str::trim).filter(|id| !id.is_empty()) {
            Some(id) => format!("/api/observability?planId={}", segment(id)),
            None => "/api/observability".into(),
        };
        serde_json::from_value(self.request_with_timeout(
            reqwest::Method::GET,
            &path,
            None,
            timeout,
        )?)
        .context("Dữ liệu tài nguyên hệ thống không hợp lệ")
    }

    pub fn connections(&self) -> Result<Vec<ConnectedClient>> {
        serde_json::from_value(self.request(reqwest::Method::GET, "/api/connections", None)?)
            .context("Danh sách công cụ kết nối không hợp lệ")
    }

    pub fn connection_history(&self) -> Result<Vec<ConnectionHistoryEntry>> {
        let response = self
            .client
            .request(reqwest::Method::GET, format!("{}/api/connections/history", self.base))
            .timeout(DEFAULT_TIMEOUT)
            .send()
            .map_err(|_| anyhow::anyhow!("Không kết nối được server Fleet. Kiểm tra server rồi bấm Tải lại."))?;
        let status = response.status();
        if status.as_u16() == 404 {
            return Ok(Vec::new());
        }
        if !status.is_success() {
            let code = status.as_u16();
            if code == 401 {
                bail!("Fleet HTTP 401: token đã đổi, hãy khởi động lại bản thử");
            }
            let raw = response.text().unwrap_or_default();
            let message = serde_json::from_str::<Value>(&raw)
                .ok()
                .and_then(|value| value["message"].as_str().map(str::to_owned))
                .map(|text| sanitize_message(&text, &self.token))
                .filter(|text| !text.is_empty());
            match message {
                Some(message) => bail!("Fleet HTTP {code}: {message}"),
                None => bail!("Fleet HTTP {code}"),
            }
        }
        response
            .json()
            .context("Danh sách lịch sử kết nối không hợp lệ")
    }

    pub fn clear_connection_history(&self) -> Result<()> {
        let response = self
            .client
            .request(reqwest::Method::DELETE, format!("{}/api/connections/history", self.base))
            .timeout(DEFAULT_TIMEOUT)
            .send()
            .map_err(|_| anyhow::anyhow!("Không kết nối được server Fleet. Kiểm tra server rồi bấm Tải lại."))?;
        let status = response.status();
        if status.as_u16() == 404 {
            return Ok(());
        }
        if !status.is_success() {
            let code = status.as_u16();
            if code == 401 {
                bail!("Fleet HTTP 401: token đã đổi, hãy khởi động lại bản thử");
            }
            let raw = response.text().unwrap_or_default();
            let message = serde_json::from_str::<Value>(&raw)
                .ok()
                .and_then(|value| value["message"].as_str().map(str::to_owned))
                .map(|text| sanitize_message(&text, &self.token))
                .filter(|text| !text.is_empty());
            match message {
                Some(message) => bail!("Fleet HTTP {code}: {message}"),
                None => bail!("Fleet HTTP {code}"),
            }
        }
        Ok(())
    }

    pub fn leader_guide(&self) -> Result<LeaderGuideResponse> {
        serde_json::from_value(self.request(reqwest::Method::GET, "/api/leader-guide", None)?)
            .context("Hướng dẫn leader không hợp lệ")
    }

    pub fn validate_repository(&self, repo_path: &str) -> Result<RepositoryValidation> {
        let body = json!({ "repoPath": repo_path });
        serde_json::from_value(self.request(
            reqwest::Method::POST,
            "/api/repositories/validate",
            Some(&body),
        )?)
        .context("Kết quả kiểm tra repo không hợp lệ")
    }

    pub fn logs(&self, task: &str) -> Result<String> {
        let path = format!("/api/tasks/{}/runs", segment(task));
        let runs: Vec<RunRef> = serde_json::from_value(self.request(reqwest::Method::GET, &path, None)?)
            .context("Danh sách lượt chạy không hợp lệ")?;
        let Some(run) = runs.iter().max_by_key(|run| run.attempt) else { return Ok("Chưa có lượt chạy.".into()); };
        let events: Vec<EventEnvelope> = serde_json::from_value(self.request(reqwest::Method::GET, &format!("/api/runs/{}/events?tail=250", segment(&run.id)), None)?)
            .context("Nhật ký không hợp lệ")?;
        let lines: Vec<String> = events.iter().map(|entry| {
            let event = &entry.event;
            let text = event["text"].as_str().or(event["output"].as_str()).or(event["status"].as_str());
            format!("[{}] {}", event["kind"].as_str().unwrap_or("event"), text.map(str::to_owned).unwrap_or_else(|| event.to_string()))
        }).collect();
        if lines.is_empty() { Ok("Chưa có nhật ký.".into()) } else { Ok(lines.join("\n")) }
    }

    pub fn websocket_request(&self, session: &str, cols: u16, rows: u16) -> Result<tungstenite::handshake::client::Request> {
        self.ws_request(&format!("/ws/terminal?sessionId={}&cols={cols}&rows={rows}", segment(session)))
    }

    #[allow(dead_code)]
    pub fn pty_websocket_request(&self, task_id: &str, cols: u16, rows: u16) -> Result<tungstenite::handshake::client::Request> {
        self.ws_request(&format!("/ws/pty?taskId={}&cols={cols}&rows={rows}", segment(task_id)))
    }

    #[allow(dead_code)]
    pub fn bus_websocket_request(&self) -> Result<tungstenite::handshake::client::Request> {
        self.ws_request("/ws")
    }

    fn ws_request(&self, path_and_query: &str) -> Result<tungstenite::handshake::client::Request> {
        use tungstenite::client::IntoClientRequest;
        let url = format!("{}{path_and_query}", self.base.replace("http://", "ws://"));
        let mut request = url.into_client_request()?;
        let mut token = tungstenite::http::HeaderValue::from_str(&self.token)?;
        token.set_sensitive(true);
        request.headers_mut().insert("x-fleet-token", token);
        Ok(request)
    }
}

/// Collapse a server error message to one short line and redact the token.
fn sanitize_message(text: &str, token: &str) -> String {
    let single_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let redacted = if token.is_empty() { single_line } else { single_line.replace(token, "[redacted]") };
    redacted.chars().take(160).collect()
}

/// Fast bounded TCP check on loopback so `probe_directory` avoids Windows' ~2s `reqwest` connect stall
/// when `fleet.config.json` points at a closed port.
fn tcp_port_reachable(base_url: &str, timeout: Duration) -> bool {
    let Ok(url) = reqwest::Url::parse(base_url) else {
        return false;
    };
    if url.host_str() != Some("127.0.0.1") {
        return false;
    }
    let Some(port) = url.port_or_known_default() else {
        return false;
    };
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    std::net::TcpStream::connect_timeout(&addr, timeout).is_ok()
}

fn probe_directory(directory: &Path) -> Result<(Backend, String)> {
    let (url, token) = resolve_directory_endpoint(directory)?;
    if !tcp_port_reachable(&url, PROBE_TCP_TIMEOUT) {
        bail!("Server Fleet chưa mở cổng lắng nghe tại {url}");
    }
    let probe_backend = Backend::new_with_timeouts(
        &url,
        &token,
        Duration::from_millis(250),
        PROBE_HTTP_TIMEOUT,
    )?;
    let id = probe_backend.instance_id_with_timeout(PROBE_HTTP_TIMEOUT)?;
    Ok((Backend::new(&url, &token)?, id))
}

fn verify_pinned_instance_id(actual: &str) -> Result<()> {
    if let Some(expected) = std::env::var("FLEET_SERVER_INSTANCE")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        && actual != expected
    {
        bail!("Instance mismatch: expected FLEET_SERVER_INSTANCE={expected}, got {actual}");
    }
    Ok(())
}

fn locate_core_binary() -> Result<PathBuf> {
    if let Some(explicit) = std::env::var_os("FLEET_RUST_CORE_BIN") {
        let trimmed = explicit.to_string_lossy().trim().to_string();
        if !trimmed.is_empty() {
            let p = PathBuf::from(&trimmed);
            if p.is_file() {
                return Ok(p);
            }
            bail!("FLEET_RUST_CORE_BIN không tồn tại: {}", p.display());
        }
    }
    let exe_name = if cfg!(windows) {
        "agent-fleet-core.exe"
    } else {
        "agent-fleet-core"
    };
    let beside = std::env::current_exe()
        .context("Không xác định được đường dẫn ứng dụng hiện tại")?
        .parent()
        .context("Ứng dụng không có thư mục cha")?
        .join(exe_name);
    if beside.is_file() {
        return Ok(beside);
    }
    bail!(
        "Không tìm thấy {} để khởi động server cục bộ (đặt FLEET_RUST_CORE_BIN hoặc đặt cạnh {}).",
        exe_name,
        beside.display()
    )
}

pub fn segment(value: &str) -> String {
    value.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    struct Captured {
        request_line: String,
        headers: String,
        body: String,
    }

    /// Serve one HTTP response per accepted connection, recording the raw request.
    fn serve(responses: Vec<(u16, &'static str)>) -> (String, std::thread::JoinHandle<Vec<Captured>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let mut captured = Vec::new();
            for (status, response_body) in responses {
                loop {
                    let (mut stream, _) = listener.accept().unwrap();
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 1024];
                    let header_end = loop {
                        let n = stream.read(&mut chunk).unwrap_or(0);
                        if n == 0 { break buf.len(); }
                        buf.extend_from_slice(&chunk[..n]);
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos + 4;
                        }
                    };
                    if buf.is_empty() {
                        // Ignore bare TCP reachability probes (connect + immediate close).
                        continue;
                    }
                    let headers = String::from_utf8_lossy(&buf[..header_end]).to_string();
                    let request_line = headers.lines().next().unwrap_or_default().to_string();
                    let content_length = headers.lines().find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        if name.eq_ignore_ascii_case("content-length") { value.trim().parse::<usize>().ok() } else { None }
                    }).unwrap_or(0);
                    while buf.len() < header_end + content_length {
                        let n = stream.read(&mut chunk).unwrap_or(0);
                        if n == 0 { break; }
                        buf.extend_from_slice(&chunk[..n]);
                    }
                    let body = String::from_utf8_lossy(&buf[header_end..]).to_string();
                    captured.push(Captured { request_line, headers, body });
                    let response = format!(
                        "HTTP/1.1 {status} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response_body}",
                        if status == 204 { "No Content" } else { "OK" },
                        response_body.len()
                    );
                    let _ = stream.write_all(response.as_bytes());
                    let _ = stream.flush();
                    break;
                }
            }
            captured
        });
        (format!("http://{addr}"), handle)
    }

    fn backend_for(addr: &str) -> Backend {
        Backend::new(addr, "fixture-token").unwrap()
    }

    #[test]
    fn refuses_external_urls_and_credentials_in_urls() {
        for url in ["http://example.com", "https://127.0.0.1", "http://localhost:4500", "http://secret@127.0.0.1", "http://127.0.0.1/path", "http://127.0.0.1?token=secret"] {
            assert!(Backend::new(url, "fixture-token").is_err());
        }
        assert!(Backend::new("http://127.0.0.1:4500", "fixture-token").is_ok());
    }

    #[test]
    fn encodes_untrusted_ids_as_one_path_segment() {
        assert_eq!(segment("job/../?a=1"), "job%2F..%2F%3Fa%3D1");
    }

    #[test]
    fn error_bodies_keep_status_and_concise_message_without_token() {
        let (addr, handle) = serve(vec![
            (500, r#"{"message":"git failed: fatal: could not read from remote\nsecret output"}"#),
            (403, r#"{"message":"token fixture-token leaked"}"#),
            (400, r#"not json"#),
        ]);
        let backend = backend_for(&addr);
        let error = backend.request(reqwest::Method::GET, "/api/plans", None).unwrap_err().to_string();
        assert!(error.starts_with("Fleet HTTP 500: git failed"), "{error}");
        assert!(!error.contains('\n'));
        assert!(error.len() < 220);
        let error = backend.request(reqwest::Method::GET, "/api/plans", None).unwrap_err().to_string();
        assert_eq!(error, "Fleet HTTP 403: token [redacted] leaked");
        let error = backend.request(reqwest::Method::GET, "/api/plans", None).unwrap_err().to_string();
        assert_eq!(error, "Fleet HTTP 400");
        handle.join().unwrap();
    }

    #[test]
    fn instance_id_requires_non_empty_string_and_builds_ws_request() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let bodies = [
                r#"{"ok":true,"service":"agent-fleet","instanceId":"inst-abc-123"}"#,
                r#"{"ok":true,"service":"agent-fleet","instanceId":"   "}"#,
                r#"{"ok":true,"service":"agent-fleet"}"#,
            ];
            for body in bodies {
                let (mut stream, _) = listener.accept().unwrap();
                let mut req = Vec::new();
                let mut buf = [0u8; 512];
                while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = stream.read(&mut buf).unwrap_or(0);
                    if n == 0 { break; }
                    req.extend_from_slice(&buf[..n]);
                }
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                stream.write_all(resp.as_bytes()).unwrap();
                stream.flush().unwrap();
            }
        });

        let backend = Backend::new(&format!("http://{addr}"), "fixture-token").unwrap();
        assert_eq!(backend.instance_id().unwrap(), "inst-abc-123");
        assert!(backend.instance_id().is_err());
        assert!(backend.instance_id().is_err());

        let ws_req = backend.websocket_request("sess/1", 100, 30).unwrap();
        assert_eq!(
            ws_req.uri().to_string(),
            format!("ws://{addr}/ws/terminal?sessionId=sess%2F1&cols=100&rows=30")
        );
        let token_header = ws_req.headers().get("x-fleet-token").unwrap();
        assert_eq!(token_header.to_str().unwrap(), "fixture-token");
        assert!(token_header.is_sensitive());

        handle.join().unwrap();
    }

    #[test]
    fn serializes_create_and_retry_task_requests() {
        let (addr, handle) = serve(vec![
            (200, r#"{"id":"t-1","title":"Job","agent":"codex","status":"queued","verified":true}"#),
            (200, r#"{"id":"r-2","taskId":"t-1","attempt":2,"status":"running","verified":true}"#),
            (200, r#"{"id":"r-3","taskId":"t-1","attempt":3,"status":"running","verified":true}"#),
        ]);
        let backend = backend_for(&addr);
        let created = backend.create_task(&CreateTaskRequest {
            plan_id: "p/1".into(),
            agent: "codex".into(),
            title: "Job".into(),
            brief: "Do it".into(),
            reasoning_effort: Some(None),
            ..Default::default()
        }).unwrap();
        assert_eq!(created.id, "t-1");
        assert_eq!(created.status, "queued");

        let retried = backend.retry_task(
            "t/1",
            false,
            &RetryTaskRequest { note: "again".into(), ..Default::default() },
        ).unwrap();
        assert_eq!(retried.attempt, 2);
        let continued = backend.retry_task(
            "t/1",
            true,
            &RetryTaskRequest { note: "continue".into(), ..Default::default() },
        ).unwrap();
        assert_eq!(continued.attempt, 3);

        let captured = handle.join().unwrap();
        assert_eq!(captured[0].request_line, "POST /api/tasks HTTP/1.1");
        assert!(captured[0].headers.to_ascii_lowercase().contains("x-fleet-token: fixture-token"));
        let sent: Value = serde_json::from_str(&captured[0].body).unwrap();
        assert_eq!(sent["planId"], "p/1");
        assert_eq!(sent["agent"], "codex");
        assert_eq!(sent["brief"], "Do it");
        assert!(sent["reasoningEffort"].is_null());
        assert!(sent.get("model").is_none());
        assert_eq!(captured[1].request_line, "POST /api/tasks/t%2F1/retry HTTP/1.1");
        assert_eq!(serde_json::from_str::<Value>(&captured[1].body).unwrap()["note"], "again");
        assert_eq!(captured[2].request_line, "POST /api/tasks/t%2F1/continue HTTP/1.1");
        assert_eq!(serde_json::from_str::<Value>(&captured[2].body).unwrap()["note"], "continue");
    }

    #[test]
    fn serializes_merge_review_and_reads_events_query() {
        let (addr, handle) = serve(vec![
            (200, r#"{"ok":true,"files":["a.rs"],"overlapping":[]}"#),
            (200, r#"{"id":"rev-1","taskId":"t-1","runId":"r-1","agent":"codex","verdict":"pass"}"#),
            (200, r#"[{"runId":"r/1","seq":5,"ts":1,"event":{"kind":"message","text":"five"}}]"#),
            (200, r#"{"id":"s-1","agent":"codex","title":"t","cwd":"C:/x","source":"plan"}"#),
            (204, ""),
        ]);
        let backend = backend_for(&addr);
        let merged = backend.merge_task("t-1", &MergeTaskRequest { force: Some(true), allow_dirty_unrelated: Some(false) }).unwrap();
        assert!(merged.ok);
        let review = backend.upsert_review("t-1", &ReviewInput {
            run_id: Some("r-1".into()),
            score: Some(9.0),
            defects: Some(0),
            verdict: "pass".into(),
            category: None,
            note: Some("ok".into()),
        }).unwrap();
        assert_eq!(review.id, "rev-1");
        let events = backend.run_events_after("r/1", Some(4), Some(400)).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].seq, 5);
        let session = backend.create_terminal_session("codex", Some("p-1"), None).unwrap();
        assert_eq!(session.id, "s-1");
        backend.close_terminal_session("s/1").unwrap();

        let captured = handle.join().unwrap();
        assert_eq!(captured[0].request_line, "POST /api/tasks/t-1/merge HTTP/1.1");
        let merge_body: Value = serde_json::from_str(&captured[0].body).unwrap();
        assert_eq!(merge_body["force"], true);
        assert_eq!(merge_body["allowDirtyUnrelated"], false);
        assert_eq!(captured[1].request_line, "POST /api/tasks/t-1/review HTTP/1.1");
        let review_body: Value = serde_json::from_str(&captured[1].body).unwrap();
        assert_eq!(review_body["verdict"], "pass");
        assert_eq!(review_body["score"], 9.0);
        assert_eq!(captured[2].request_line, "GET /api/runs/r%2F1/events?afterSeq=4&tail=400 HTTP/1.1");
        assert_eq!(captured[3].request_line, "POST /api/terminal-sessions HTTP/1.1");
        let session_body: Value = serde_json::from_str(&captured[3].body).unwrap();
        assert_eq!(session_body["agent"], "codex");
        assert_eq!(session_body["planId"], "p-1");
        assert!(session_body.get("taskId").is_none());
        assert_eq!(captured[4].request_line, "DELETE /api/terminal-sessions/s%2F1 HTTP/1.1");
    }

    #[test]
    fn encodes_agent_and_usage_queries_and_skips_empty_batch() {
        let (addr, handle) = serve(vec![
            (200, r#"{"agent":"codex","models":[{"id":"gpt","label":"GPT"}]}"#),
            (200, r#"{"levels":["low","high"],"current":"low","source":"flag"}"#),
            (200, r#"[{"taskId":"t-1","totalTokens":12,"measured":true,"model":"gpt"}]"#),
            (200, r#"[{"id":"codex","ok":true,"maxParallel":2}]"#),
        ]);
        let backend = backend_for(&addr);
        let models = backend.agent_models("code/x", true).unwrap();
        assert_eq!(models.models[0].id, "gpt");
        let reasoning = backend.agent_reasoning("code/x", Some("gpt/5")).unwrap();
        assert_eq!(reasoning.levels, vec!["low", "high"]);
        let usage = backend.batch_usage_summary(&["t 1".into(), "t-2".into()]).unwrap();
        assert_eq!(usage[0].task_id, "t-1");
        let agents = backend.agents().unwrap();
        assert_eq!(agents[0].max_parallel, 2);
        assert!(backend.batch_usage_summary(&[]).unwrap().is_empty());
        assert!(backend.batch_usage_summary(&["  ".into()]).unwrap().is_empty());

        let captured = handle.join().unwrap();
        assert_eq!(captured.len(), 4, "empty batch must not hit the server");
        assert_eq!(captured[0].request_line, "GET /api/agents/code%2Fx/models?refresh=1 HTTP/1.1");
        assert_eq!(captured[1].request_line, "GET /api/agents/code%2Fx/reasoning?model=gpt%2F5 HTTP/1.1");
        assert_eq!(captured[2].request_line, "GET /api/model-usage?taskIds=t%201,t-2 HTTP/1.1");
        assert_eq!(captured[3].request_line, "GET /api/agents HTTP/1.1");
    }

    #[test]
    fn sends_task_actions_as_204_and_builds_jobs_queries() {
        let (addr, handle) = serve(vec![
            (204, ""), (204, ""), (204, ""), (204, ""), (204, ""),
            (200, r#"{"counts":{"t-1":{"files":2,"binary":0,"added":3,"removed":1,"at":7,"source":"snapshot"}}}"#),
            (200, r#"{"task":{"id":"t-1","title":"J","agent":"codex","status":"review"},"run":null,"files":[]}"#),
            (200, r#"[{"id":"r-1","taskId":"t-1","attempt":1}]"#),
        ]);
        let backend = backend_for(&addr);
        backend.stop_task("t-1").unwrap();
        backend.takeover_task("t-1").unwrap();
        backend.mark_task_done("t-1").unwrap();
        backend.discard_task("t-1").unwrap();
        backend.delete_review("rev/1").unwrap();
        let counts = backend.task_file_counts().unwrap();
        assert_eq!(counts.counts["t-1"].files, 2);
        let result = backend.task_result("t-1").unwrap();
        assert_eq!(result.task.id, "t-1");
        assert!(result.run.is_none());
        let runs = backend.task_runs("t-1").unwrap();
        assert_eq!(runs[0].attempt, 1);

        let captured = handle.join().unwrap();
        for (index, action) in ["stop", "takeover", "done", "discard"].iter().enumerate() {
            assert_eq!(captured[index].request_line, format!("POST /api/tasks/t-1/{action} HTTP/1.1"));
        }
        assert_eq!(captured[4].request_line, "DELETE /api/reviews/rev%2F1 HTTP/1.1");
        assert_eq!(captured[5].request_line, "GET /api/tasks/file-counts HTTP/1.1");
        assert_eq!(captured[6].request_line, "GET /api/tasks/t-1 HTTP/1.1");
        assert_eq!(captured[7].request_line, "GET /api/tasks/t-1/runs HTTP/1.1");
    }

    #[test]
    fn from_directory_prefers_live_server_json_and_falls_back_to_config() {
        let dir = std::env::temp_dir().join(format!(
            "fleet-backend-dir-test-{}",
            agent_fleet_core::core::random_hex(6).unwrap()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("token"), "fixture-token\n").unwrap();
        std::fs::write(dir.join("fleet.config.json"), r#"{"port":4520}"#).unwrap();

        // Fallback to fleet.config.json when server.json is absent.
        let from_cfg = Backend::from_directory(&dir).unwrap();
        assert_eq!(from_cfg.base, "http://127.0.0.1:4520");

        // Live PID in server.json overrides fleet.config.json.
        let live_info = serde_json::json!({
            "url": "http://127.0.0.1:4512",
            "port": 4512,
            "instanceId": "inst-live",
            "pid": std::process::id(),
            "startedAt": 1
        });
        std::fs::write(dir.join("server.json"), live_info.to_string()).unwrap();
        let from_live = Backend::from_directory(&dir).unwrap();
        assert_eq!(from_live.base, "http://127.0.0.1:4512");

        // Exited PID in server.json falls back to fleet.config.json.
        let mut dead_child = std::process::Command::new("cmd")
            .args(["/c", "exit", "0"])
            .spawn()
            .unwrap();
        let dead_pid = dead_child.id();
        let _ = dead_child.wait();
        let dead_info = serde_json::json!({
            "url": "http://127.0.0.1:4599",
            "port": 4599,
            "instanceId": "inst-dead",
            "pid": dead_pid,
            "startedAt": 1
        });
        std::fs::write(dir.join("server.json"), dead_info.to_string()).unwrap();
        let from_fallback = Backend::from_directory(&dir).unwrap();
        assert_eq!(from_fallback.base, "http://127.0.0.1:4520");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn serializes_p5_dashboard_eval_usage_and_diagnostics_requests() {
        let (addr, handle) = serve(vec![
            (200, r#"{"generatedAt":10,"tools":[],"terminalSessions":[]}"#),
            (200, r#"{"agent":"codex","title":"Codex","configuredBin":null,"installed":true,"lastCheck":null,"suggestions":[]}"#),
            (200, r#"{"id":"openai/gpt-5.4","label":"GPT-5.4","pinned":true,"hidden":false,"manualRates":{},"calibrated":[],"tokens7d":null}"#),
            (200, r#"{"rows":[],"days":30,"category":null,"categories":[],"generatedAt":1,"rankWeights":{"review":0.5,"success":0.25,"speed":0.15,"cost":0.1}}"#),
            (200, r#"{"currency":"USD","models":{},"credits":{},"rankWeights":{"review":0.5,"success":0.25,"speed":0.15,"cost":0.1}}"#),
            (200, r#"{"currency":"USD","models":{"gpt-5.4":{"input":2.5,"cachedInput":null,"output":10}},"credits":{},"rankWeights":{"review":0.5,"success":0.25,"speed":0.15,"cost":0.1}}"#),
            (200, r#"[{"id":"b-1","model":"gpt-5.4","agent":null,"provider":null,"benchmark":"SWE","score":72.5,"scale":"%","source":"local","url":null,"evaluator":null,"taskId":null,"note":null,"measuredAt":1000}]"#),
            (200, r#"{"id":"b-2","model":"gpt-5.4","agent":null,"provider":null,"benchmark":"Aider","score":80,"scale":"%","source":"web","url":"https://example.com","evaluator":null,"taskId":null,"note":null,"measuredAt":2000}"#),
            (200, r#"{"ok":true}"#),
            (200, r#"{"days":7,"generatedAt":10,"totals":{"tokens":{"input":null,"cached":null,"output":null,"total":null,"uncachedInput":null},"runs":0,"cost":{"marketUsd":null,"pricedEntries":0,"totalEntries":0}},"byAgent":[],"byModel":[],"daily":[]}"#),
            (200, r#"{"sampledAt":10,"app":{"version":"0.5.0","platform":"win32","nodeVersion":"rust","uptimeMs":1,"desktop":true},"resource":{"sampledAt":10,"scope":"app","cpuPercent":null,"memoryBytes":100,"peakMemoryBytes":100,"cpuTimeMs":0,"processCount":1,"gpu":null},"history":[],"system":{"totalMemoryBytes":1000,"usedMemoryBytes":500,"logicalCpuCount":8},"usage":{"planId":null,"taskCount":0,"runCount":0,"completedRuns":0,"inputTokens":null,"outputTokens":null,"costUsd":null,"credits":null,"reportedCredits":null,"coverage":{"tokenRuns":0,"costRuns":0,"creditRuns":0,"totalRuns":0},"resources":{"measuredRuns":0,"peakMemoryBytes":null,"observedCpuTimeMs":null}},"plans":[],"runs":[],"activeJobs":[],"usageByTool":[],"usageByModel":[],"notes":[]}"#),
            (200, r#"[{"id":"codex:C:/repo","toolId":"codex","toolName":"Codex CLI","pid":42,"cwd":"C:/repo","lastCommand":"fleet list","connectedAt":1,"lastSeenAt":2,"requestCount":3}]"#),
            (200, r##"{"baseUrl":"http://127.0.0.1:4500","dataDir":"C:/data","connect":"fleet list","content":"# Guide"}"##),
            (200, r#"{"valid":true,"repoPath":"C:/repo","branch":"main","message":"OK"}"#),
        ]);
        let backend = backend_for(&addr);

        let dash = backend.dashboard().unwrap();
        assert_eq!(dash.generated_at, 10);
        let tool = backend.check_dashboard_agent("codex").unwrap();
        assert_eq!(tool.agent, "codex");
        let patched = backend.patch_agent_model("codex", "openai/gpt-5.4", Some(true), None).unwrap();
        assert!(patched.pinned);
        let eval = backend.eval_summary(30, true).unwrap();
        assert_eq!(eval.days, 30);
        let mut prices = backend.model_prices().unwrap();
        prices.models.insert(
            "gpt-5.4".into(),
            crate::protocol::ModelPrice {
                input: Some(2.5),
                cached_input: None,
                output: Some(10.0),
                ..Default::default()
            },
        );
        let saved = backend.save_model_prices(&prices).unwrap();
        assert_eq!(saved.models["gpt-5.4"].input, Some(2.5));
        assert!(saved.models["gpt-5.4"].cached_input.is_none());
        let benches = backend.bench_scores().unwrap();
        assert_eq!(benches.len(), 1);
        let added = backend.add_bench_score(&json!({
            "model": "gpt-5.4",
            "benchmark": "Aider",
            "score": 80,
            "source": "web",
            "url": "https://example.com",
            "measuredAt": 2000
        })).unwrap();
        assert_eq!(added.id, "b-2");
        backend.delete_bench_score("b/1").unwrap();
        let usage = backend.usage_report(7).unwrap();
        assert_eq!(usage.days, 7);
        let obs = backend.observability(Some("p/1")).unwrap();
        assert_eq!(obs.system.logical_cpu_count, 8);
        let conns = backend.connections().unwrap();
        assert_eq!(conns[0].tool_id, "codex");
        let guide = backend.leader_guide().unwrap();
        assert_eq!(guide.base_url, "http://127.0.0.1:4500");
        let val = backend.validate_repository("C:/repo").unwrap();
        assert!(val.valid);

        let captured = handle.join().unwrap();
        assert_eq!(captured[0].request_line, "GET /api/dashboard HTTP/1.1");
        assert_eq!(captured[1].request_line, "POST /api/dashboard/check HTTP/1.1");
        assert_eq!(serde_json::from_str::<Value>(&captured[1].body).unwrap(), json!({"agent": "codex"}));
        assert_eq!(captured[2].request_line, "PATCH /api/agents/codex/models/openai%2Fgpt-5.4 HTTP/1.1");
        assert_eq!(serde_json::from_str::<Value>(&captured[2].body).unwrap(), json!({"pinned": true}));
        assert_eq!(captured[3].request_line, "GET /api/eval?days=30&all=1 HTTP/1.1");
        assert_eq!(captured[4].request_line, "GET /api/model-prices HTTP/1.1");
        assert_eq!(captured[5].request_line, "PUT /api/model-prices HTTP/1.1");
        let saved_req: Value = serde_json::from_str(&captured[5].body).unwrap();
        assert_eq!(saved_req["models"]["gpt-5.4"]["input"], 2.5);
        assert!(saved_req["models"]["gpt-5.4"]["cachedInput"].is_null());
        assert_eq!(captured[6].request_line, "GET /api/bench-scores HTTP/1.1");
        assert_eq!(captured[7].request_line, "POST /api/bench-scores HTTP/1.1");
        assert_eq!(captured[8].request_line, "DELETE /api/bench-scores/b%2F1 HTTP/1.1");
        assert_eq!(captured[9].request_line, "GET /api/usage-report?days=7 HTTP/1.1");
        assert_eq!(captured[10].request_line, "GET /api/observability?planId=p%2F1 HTTP/1.1");
        assert_eq!(captured[11].request_line, "GET /api/connections HTTP/1.1");
        assert_eq!(captured[12].request_line, "GET /api/leader-guide HTTP/1.1");
        assert_eq!(captured[13].request_line, "POST /api/repositories/validate HTTP/1.1");
        assert_eq!(serde_json::from_str::<Value>(&captured[13].body).unwrap(), json!({"repoPath": "C:/repo"}));
    }

    #[test]
    fn connection_history_handles_200_and_graceful_404_fallback() {
        let (addr, handle) = serve(vec![
            (
                200,
                r#"[{"id":"ch-1","toolId":"codex","toolName":"Codex CLI","pid":42,"projectName":"fleet","cwd":"C:/repo","lastCommand":"fleet list","connectedAt":1000,"lastSeenAt":2000,"requestCount":1,"instanceId":"inst-1"}]"#,
            ),
            (200, r#"{"ok":true}"#),
            (404, r#"{"error":"not_found","message":"Not found"}"#),
            (404, r#"{"error":"not_found","message":"Not found"}"#),
        ]);
        let backend = backend_for(&addr);

        // 1. Normal 200 GET
        let history = backend.connection_history().unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].id, "ch-1");
        assert_eq!(history[0].tool_id, "codex");
        assert_eq!(history[0].project_name.as_deref(), Some("fleet"));
        assert_eq!(history[0].request_count, 1);

        // 2. Normal 200 DELETE
        backend.clear_connection_history().unwrap();

        // 3. Graceful 404 fallback on GET
        let history_empty = backend.connection_history().unwrap();
        assert!(history_empty.is_empty());

        // 4. Graceful 404 fallback on DELETE
        backend.clear_connection_history().unwrap();

        let captured = handle.join().unwrap();
        assert_eq!(captured[0].request_line, "GET /api/connections/history HTTP/1.1");
        assert_eq!(captured[1].request_line, "DELETE /api/connections/history HTTP/1.1");
        assert_eq!(captured[2].request_line, "GET /api/connections/history HTTP/1.1");
        assert_eq!(captured[3].request_line, "DELETE /api/connections/history HTTP/1.1");
    }

    #[test]
    fn ensure_core_running_reuses_live_server_and_fails_cleanly_on_exited_bin() {
        let (addr, handle) = serve(vec![
            (200, r#"{"ok":true,"service":"agent-fleet","instanceId":"inst-live-ok"}"#),
            (200, r#"{"ok":true,"service":"agent-fleet","instanceId":"inst-live-ok"}"#),
        ]);
        let port: u16 = addr.rsplit(':').next().unwrap().parse().unwrap();
        let dir = std::env::temp_dir().join(format!(
            "fleet-ensure-core-test-{}",
            agent_fleet_core::core::random_hex(6).unwrap()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("token"), "fixture-token").unwrap();
        std::fs::write(
            dir.join("server.json"),
            serde_json::json!({
                "url": addr,
                "port": port,
                "instanceId": "inst-live-ok",
                "pid": std::process::id(),
                "startedAt": 1
            })
            .to_string(),
        )
        .unwrap();

        let live = Backend::ensure_core_running(&dir).unwrap();
        assert_eq!(live.instance_id().unwrap(), "inst-live-ok");
        handle.join().unwrap();

        // When no server is listening and binary exits immediately, error surfaces cleanly.
        let dead_dir = dir.join("dead");
        std::fs::create_dir_all(&dead_dir).unwrap();
        let err = Backend::ensure_core_running_with(
            &dead_dir,
            Path::new("cmd.exe"),
            Duration::from_millis(500),
        )
        .err()
        .expect("cmd.exe without listening server should fail");
        assert!(
            err.to_string().contains("thoát sớm") || err.to_string().contains("không phản hồi"),
            "{err}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    fn wait_pid_dead(pid: u32, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if !agent_fleet_core::win_pty::is_pid_alive(pid) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        !agent_fleet_core::win_pty::is_pid_alive(pid)
    }

    #[cfg(windows)]
    fn spawn_idle_cmd_in_job() -> OwnedCoreHandle {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let job = agent_fleet_core::win_pty::JobGuard::new_kill_on_close().unwrap();
        let child = std::process::Command::new("cmd.exe")
            .args(["/c", "ping -n 60 127.0.0.1 >nul"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .unwrap();
        job.assign_pid(child.id()).unwrap();
        OwnedCoreHandle {
            child: Some(child),
            job: Some(job),
        }
    }

    #[test]
    fn connect_or_spawn_uses_detached_mode_when_server_already_running_and_never_calls_shutdown() {
        let (addr, handle) = serve(vec![
            (200, r#"{"ok":true,"service":"agent-fleet","instanceId":"inst-existing"}"#),
        ]);
        let port: u16 = addr.rsplit(':').next().unwrap().parse().unwrap();
        let dir = std::env::temp_dir().join(format!(
            "fleet-connect-existing-{}",
            agent_fleet_core::core::random_hex(6).unwrap()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("token"), "fixture-token").unwrap();
        std::fs::write(
            dir.join("server.json"),
            serde_json::json!({
                "url": addr,
                "port": port,
                "instanceId": "inst-existing",
                "pid": std::process::id(),
                "startedAt": 1
            })
            .to_string(),
        )
        .unwrap();

        let (backend, mode, owned) = Backend::connect_or_spawn(&dir, false).unwrap();
        assert_eq!(mode, CoreAttachmentMode::Detached);
        assert!(owned.is_none(), "existing server must never yield an owned handle");

        // Closing in Mode B must NEVER hit POST /api/shutdown.
        backend.shutdown_core_gracefully(owned, Duration::from_millis(300));
        let captured = handle.join().unwrap();
        assert_eq!(captured.len(), 1, "expected only health probe, no /api/shutdown");
        assert_eq!(captured[0].request_line, "GET /api/health HTTP/1.1");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn connect_or_spawn_with_pinned_url_forces_detached_and_refuses_to_spawn() {
        let (addr, handle) = serve(vec![
            (200, r#"{"ok":true,"service":"agent-fleet","instanceId":"inst-pinned"}"#),
        ]);
        let dir = std::env::temp_dir().join(format!(
            "fleet-pinned-url-{}",
            agent_fleet_core::core::random_hex(6).unwrap()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("token"), "fixture-token").unwrap();

        // Even with explicit_detached=false and no server.json, pinned URL forces Mode B (Detached).
        let (backend, mode, owned) = Backend::connect_or_spawn_with(
            &dir,
            Some(&addr),
            Some(Path::new("cmd.exe")),
            false,
            Duration::from_millis(500),
        )
        .unwrap();
        assert_eq!(mode, CoreAttachmentMode::Detached);
        assert!(owned.is_none());
        assert_eq!(backend.base, addr);
        handle.join().unwrap();

        // Unreachable pinned URL must fail cleanly without spawning a local core.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let closed_port = listener.local_addr().unwrap().port();
        drop(listener);
        let unreachable = format!("http://127.0.0.1:{closed_port}");
        assert!(
            Backend::connect_or_spawn_with(
                &dir,
                Some(&unreachable),
                Some(Path::new("cmd.exe")),
                false,
                Duration::from_millis(250),
            )
            .is_err()
        );

        // Non-loopback pinned URL is rejected.
        assert!(
            Backend::connect_or_spawn_with(
                &dir,
                Some("http://example.com:4500"),
                None,
                false,
                Duration::from_millis(250),
            )
            .is_err()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn owned_core_handle_fallback_terminates_hung_process_tree_and_drop_kills_on_crash() {
        // 1. Shutdown fallback kills child via JobGuard when POST /api/shutdown leaves process alive.
        let (addr, handle) = serve(vec![(202, r#"{"ok":true}"#)]);
        let backend = backend_for(&addr);
        let owned = spawn_idle_cmd_in_job();
        let pid = owned.pid();
        assert!(agent_fleet_core::win_pty::is_pid_alive(pid));

        backend.shutdown_core_gracefully(Some(owned), Duration::from_millis(120));
        let captured = handle.join().unwrap();
        assert_eq!(captured[0].request_line, "POST /api/shutdown HTTP/1.1");
        assert!(wait_pid_dead(pid, Duration::from_secs(3)), "hung core pid {pid} stayed alive");

        // 2. Dropping OwnedCoreHandle directly (crash / unwind) kills process tree via JobGuard.
        let owned_drop = spawn_idle_cmd_in_job();
        let drop_pid = owned_drop.pid();
        assert!(agent_fleet_core::win_pty::is_pid_alive(drop_pid));
        drop(owned_drop);
        assert!(
            wait_pid_dead(drop_pid, Duration::from_secs(3)),
            "dropped OwnedCoreHandle left pid {drop_pid} alive"
        );
    }

    #[cfg(windows)]
    fn write_mock_core_wrapper(root: &Path, node: &Path) -> PathBuf {
        let server_js = root.join("mock-core.js");
        std::fs::write(
            &server_js,
            r#"
const fs = require('node:fs');
const http = require('node:http');
const path = require('node:path');
const args = process.argv.slice(2);
const idx = args.indexOf('--data-dir');
const dir = idx >= 0 ? args[idx + 1] : process.cwd();
fs.mkdirSync(dir, { recursive: true });
fs.writeFileSync(path.join(dir, 'token'), 'fixture-token');
const srv = http.createServer((req, res) => {
  if (req.method === 'GET' && req.url === '/api/health') {
    res.writeHead(200, {'Content-Type':'application/json'});
    res.end(JSON.stringify({ok:true, service:'agent-fleet', instanceId:`inst-${process.pid}`}));
    return;
  }
  if (req.method === 'POST' && req.url === '/api/shutdown') {
    fs.writeFileSync(path.join(dir, 'shutdown-requested'), String(process.pid));
    res.writeHead(202, {'Content-Type':'application/json'});
    res.end(JSON.stringify({ok:true}));
    setTimeout(() => { srv.close(() => process.exit(0)); setTimeout(() => process.exit(0), 50); }, 10);
    return;
  }
  res.writeHead(404); res.end('{}');
});
srv.listen(0, '127.0.0.1', () => {
  const { port } = srv.address();
  fs.writeFileSync(path.join(dir, 'server.json'), JSON.stringify({
    url: `http://127.0.0.1:${port}`,
    port,
    instanceId: `inst-${process.pid}`,
    pid: process.pid,
    startedAt: Date.now()
  }));
});
"#,
        )
        .unwrap();

        let wrapper_cmd = root.join("mock-core.cmd");
        std::fs::write(
            &wrapper_cmd,
            format!("@echo off\r\n\"{}\" \"{}\" %*\r\n", node.display(), server_js.display()),
        )
        .unwrap();
        wrapper_cmd
    }

    #[cfg(windows)]
    #[test]
    fn connect_or_spawn_spawns_attached_mode_a_and_detached_mode_b_processes() {
        let Some(node) = agent_fleet_core::win_pty::find_node_binary() else {
            return;
        };
        let root = std::env::temp_dir().join(format!(
            "fleet-spawn-modes-{}",
            agent_fleet_core::core::random_hex(6).unwrap()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let wrapper_cmd = write_mock_core_wrapper(&root, &node);

        // Mode A (explicit_detached = false): Attached + OwnedCoreHandle + graceful POST /api/shutdown.
        let dir_a = root.join("mode-a");
        let (backend_a, mode_a, owned_a) = Backend::connect_or_spawn_with(
            &dir_a,
            None,
            Some(&wrapper_cmd),
            false,
            Duration::from_secs(8),
        )
        .unwrap();
        assert_eq!(mode_a, CoreAttachmentMode::Attached);
        assert!(owned_a.is_some());
        let info_a: Value =
            serde_json::from_slice(&std::fs::read(dir_a.join("server.json")).unwrap()).unwrap();
        let pid_a = info_a["pid"].as_u64().unwrap() as u32;
        assert!(agent_fleet_core::win_pty::is_pid_alive(pid_a));

        backend_a.shutdown_core_gracefully(owned_a, Duration::from_secs(5));
        assert!(wait_pid_dead(pid_a, Duration::from_secs(4)));
        assert!(dir_a.join("shutdown-requested").is_file());

        // Mode A crash / Drop (no graceful shutdown): JobGuard kills cmd.exe + child node.exe.
        let dir_crash = root.join("mode-a-crash");
        let (_backend_crash, mode_crash, owned_crash) = Backend::connect_or_spawn_with(
            &dir_crash,
            None,
            Some(&wrapper_cmd),
            false,
            Duration::from_secs(8),
        )
        .unwrap();
        assert_eq!(mode_crash, CoreAttachmentMode::Attached);
        let info_crash: Value =
            serde_json::from_slice(&std::fs::read(dir_crash.join("server.json")).unwrap()).unwrap();
        let pid_crash = info_crash["pid"].as_u64().unwrap() as u32;
        assert!(agent_fleet_core::win_pty::is_pid_alive(pid_crash));
        drop(owned_crash);
        assert!(
            wait_pid_dead(pid_crash, Duration::from_secs(4)),
            "Mode A JobGuard drop did not reap child node.exe pid {pid_crash}"
        );

        // Mode B (explicit_detached = true): Detached + no OwnedCoreHandle; survives shutdown_core_gracefully(None).
        let dir_b = root.join("mode-b");
        let (backend_b, mode_b, owned_b) = Backend::connect_or_spawn_with(
            &dir_b,
            None,
            Some(&wrapper_cmd),
            true,
            Duration::from_secs(8),
        )
        .unwrap();
        assert_eq!(mode_b, CoreAttachmentMode::Detached);
        assert!(owned_b.is_none());
        let info_b: Value =
            serde_json::from_slice(&std::fs::read(dir_b.join("server.json")).unwrap()).unwrap();
        let pid_b = info_b["pid"].as_u64().unwrap() as u32;
        assert!(agent_fleet_core::win_pty::is_pid_alive(pid_b));

        backend_b.shutdown_core_gracefully(owned_b, Duration::from_secs(1));
        assert!(agent_fleet_core::win_pty::is_pid_alive(pid_b));
        assert!(!dir_b.join("shutdown-requested").exists());

        // Clean up detached test server manually after verifying survival.
        let _ = backend_b.request(reqwest::Method::POST, "/api/shutdown", None);
        assert!(wait_pid_dead(pid_b, Duration::from_secs(4)));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn probe_directory_fails_fast_on_closed_loopback_port_with_stale_server_json() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let closed_port = listener.local_addr().unwrap().port();
        drop(listener);

        let mut dead_child = std::process::Command::new("cmd")
            .args(["/c", "exit", "0"])
            .spawn()
            .unwrap();
        let dead_pid = dead_child.id();
        let _ = dead_child.wait();

        let dir = std::env::temp_dir().join(format!(
            "fleet-probe-fast-fail-{}",
            agent_fleet_core::core::random_hex(6).unwrap()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("token"), "fixture-token").unwrap();
        std::fs::write(
            dir.join("fleet.config.json"),
            serde_json::json!({ "port": closed_port }).to_string(),
        )
        .unwrap();
        std::fs::write(
            dir.join("server.json"),
            serde_json::json!({
                "url": format!("http://127.0.0.1:{closed_port}"),
                "port": closed_port,
                "instanceId": "inst-dead",
                "pid": dead_pid,
                "startedAt": 1
            })
            .to_string(),
        )
        .unwrap();

        let started = Instant::now();
        let res = probe_directory(&dir);
        let elapsed = started.elapsed();

        assert!(res.is_err(), "probe_directory must fail on closed loopback port");
        assert!(
            elapsed < Duration::from_millis(500),
            "probe_directory stalled for {:?} on closed loopback port",
            elapsed
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn connect_or_spawn_with_stale_server_json_does_not_stall_before_spawning_core() {
        let Some(node) = agent_fleet_core::win_pty::find_node_binary() else {
            return;
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let closed_port = listener.local_addr().unwrap().port();
        drop(listener);

        let mut dead_child = std::process::Command::new("cmd")
            .args(["/c", "exit", "0"])
            .spawn()
            .unwrap();
        let dead_pid = dead_child.id();
        let _ = dead_child.wait();

        let root = std::env::temp_dir().join(format!(
            "fleet-stale-spawn-{}",
            agent_fleet_core::core::random_hex(6).unwrap()
        ));
        let data_dir = root.join("data");
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::write(data_dir.join("token"), "fixture-token").unwrap();
        std::fs::write(
            data_dir.join("fleet.config.json"),
            serde_json::json!({ "port": closed_port }).to_string(),
        )
        .unwrap();
        std::fs::write(
            data_dir.join("server.json"),
            serde_json::json!({
                "url": format!("http://127.0.0.1:{closed_port}"),
                "port": closed_port,
                "instanceId": "inst-stale",
                "pid": dead_pid,
                "startedAt": 1
            })
            .to_string(),
        )
        .unwrap();

        let wrapper_cmd = write_mock_core_wrapper(&root, &node);

        let started = Instant::now();
        let (backend, mode, owned) = Backend::connect_or_spawn_with(
            &data_dir,
            None,
            Some(&wrapper_cmd),
            false,
            Duration::from_secs(8),
        )
        .unwrap();
        let elapsed = started.elapsed();

        assert!(
            elapsed < Duration::from_millis(2500),
            "connect_or_spawn_with took {:?} with stale server.json",
            elapsed
        );
        assert_eq!(mode, CoreAttachmentMode::Attached);
        assert!(owned.is_some());

        let info: Value =
            serde_json::from_slice(&std::fs::read(data_dir.join("server.json")).unwrap()).unwrap();
        let live_pid = info["pid"].as_u64().unwrap() as u32;
        assert_ne!(live_pid, dead_pid);
        assert!(agent_fleet_core::win_pty::is_pid_alive(live_pid));

        backend.shutdown_core_gracefully(owned, Duration::from_secs(4));
        assert!(wait_pid_dead(live_pid, Duration::from_secs(4)));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn timeout_variants_forward_requests_and_enforce_caller_budget() {
        let (addr, handle) = serve(vec![
            (200, r#"{"counts":{"t-1":{"files":1,"binary":0,"added":2,"removed":0,"at":5,"source":"live"}}}"#),
            (200, r#"{"sampledAt":10,"app":{"version":"0.5.0","platform":"win32","nodeVersion":"rust","uptimeMs":1,"desktop":true},"resource":{"sampledAt":10,"scope":"app","cpuPercent":null,"memoryBytes":100,"peakMemoryBytes":100,"cpuTimeMs":0,"processCount":1,"gpu":null},"history":[],"system":{"totalMemoryBytes":1000,"usedMemoryBytes":500,"logicalCpuCount":8},"usage":{"planId":null,"taskCount":0,"runCount":0,"completedRuns":0,"inputTokens":null,"outputTokens":null,"costUsd":null,"credits":null,"reportedCredits":null,"coverage":{"tokenRuns":0,"costRuns":0,"creditRuns":0,"totalRuns":0},"resources":{"measuredRuns":0,"peakMemoryBytes":null,"observedCpuTimeMs":null}},"plans":[],"runs":[],"activeJobs":[],"usageByTool":[],"usageByModel":[],"notes":[]}"#),
        ]);
        let backend = backend_for(&addr);

        let counts = backend.task_file_counts_with_timeout(Duration::from_secs(30)).unwrap();
        assert_eq!(counts.counts["t-1"].files, 1);
        let obs = backend.observability_with_timeout(Some("p-1"), Duration::from_secs(30)).unwrap();
        assert_eq!(obs.system.logical_cpu_count, 8);

        let captured = handle.join().unwrap();
        assert_eq!(captured[0].request_line, "GET /api/tasks/file-counts HTTP/1.1");
        assert_eq!(captured[1].request_line, "GET /api/observability?planId=p-1 HTTP/1.1");

        // Verify caller timeout actually applies to slow servers.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let slow_addr = listener.local_addr().unwrap();
        let slow_server = std::thread::spawn(move || {
            let (_stream, _) = listener.accept().unwrap();
            std::thread::sleep(Duration::from_millis(350));
        });
        let slow_backend = backend_for(&format!("http://{slow_addr}"));
        let err = slow_backend.task_file_counts_with_timeout(Duration::from_millis(80));
        assert!(err.is_err());
        slow_server.join().unwrap();
    }
}
