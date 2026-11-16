#![allow(dead_code)]

use anyhow::{Context, Result, bail};
use reqwest::{blocking::Client, redirect::Policy, header};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};
pub use crate::protocol::Task;
use crate::protocol::{
    AgentInfo, AgentModelList, CreatePlanRequest, CreateTaskRequest, EventEnvelope, MergeResult,
    MergeTaskRequest, Plan, ReasoningOptions, ReviewInput, RetryTaskRequest, Run, RunModelUsage,
    RunRef, StoredEvent,
    TaskDiffResponse, TaskFileCountsResponse, TaskResult, TaskReview, TaskUsageSummary,
    TerminalSessionInfo,
};

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);
const LONG_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Clone)]
pub struct Backend {
    pub base: String,
    client: Client,
    token: String,
}

impl Backend {
    pub fn from_directory(directory: &Path) -> Result<Self> {
        let token = std::fs::read_to_string(directory.join("token"))
            .context("Không đọc được token của server Fleet")?;
        if let Ok(bytes) = std::fs::read(directory.join("server.json")) {
            if let Ok(info) = serde_json::from_slice::<Value>(&bytes) {
                let alive = info["pid"]
                    .as_u64()
                    .and_then(|p| u32::try_from(p).ok())
                    .is_none_or(agent_fleet_core::win_pty::is_pid_alive);
                if alive {
                    if let Some(port) = info["port"].as_u64().filter(|p| *p > 0 && *p <= 65535) {
                        return Self::new(&format!("http://127.0.0.1:{port}"), token.trim());
                    }
                    if let Some(url) = info["url"].as_str() {
                        if let Ok(backend) = Self::new(url, token.trim()) {
                            return Ok(backend);
                        }
                    }
                }
            }
        }
        let config: Value = serde_json::from_slice(&std::fs::read(directory.join("fleet.config.json"))
            .context("Không đọc được fleet.config.json; hãy mở server Fleet trước.")?)?;
        let port = config["port"].as_u64().filter(|p| *p > 0 && *p <= 65535)
            .context("Cổng Fleet không hợp lệ")?;
        Self::new(&format!("http://127.0.0.1:{port}"), token.trim())
    }

    pub fn new(base: &str, token: &str) -> Result<Self> {
        let url = reqwest::Url::parse(base)?;
        // Do not forward local credentials to DNS hosts, proxies or redirects.
        if url.scheme() != "http" || url.host_str() != Some("127.0.0.1")
            || !url.username().is_empty() || url.password().is_some()
            || url.query().is_some() || url.fragment().is_some() || url.path() != "/" {
            bail!("Chỉ hỗ trợ server HTTP tại 127.0.0.1");
        }
        let mut headers = header::HeaderMap::new();
        let mut auth = header::HeaderValue::from_str(token).context("Token không hợp lệ")?;
        auth.set_sensitive(true);
        headers.insert("x-fleet-token", auth);
        let client = Client::builder().default_headers(headers).no_proxy()
            .redirect(Policy::none()).connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(4)).build()?;
        Ok(Self { base: base.trim_end_matches('/').into(), client, token: token.into() })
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
        let health = self.request(reqwest::Method::GET, "/api/health", None)?;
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
        serde_json::from_value(
            self.request(reqwest::Method::GET, "/api/tasks/file-counts", None)?,
        )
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
}
