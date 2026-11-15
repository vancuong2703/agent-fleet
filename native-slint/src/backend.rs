use anyhow::{Context, Result, bail};
use reqwest::{blocking::Client, redirect::Policy, header};
use serde_json::Value;
use std::{path::Path, time::Duration};
pub use crate::protocol::Task;
use crate::protocol::{EventEnvelope, RunRef};

#[derive(Clone)]
pub struct Backend {
    pub base: String,
    client: Client,
    token: String,
}

impl Backend {
    pub fn from_directory(directory: &Path) -> Result<Self> {
        let config: Value = serde_json::from_slice(&std::fs::read(directory.join("fleet.config.json"))
            .context("Không đọc được fleet.config.json; hãy mở server Fleet trước.")?)?;
        let port = config["port"].as_u64().filter(|p| *p > 0 && *p <= 65535)
            .context("Cổng Fleet không hợp lệ")?;
        let token = std::fs::read_to_string(directory.join("token"))
            .context("Không đọc được token của server Fleet")?;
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
        let mut request = self.client.request(method, format!("{}{path}", self.base));
        if let Some(body) = body { request = request.json(body); }
        let response = request.send().map_err(|_| anyhow::anyhow!("Không kết nối được server Fleet. Kiểm tra server rồi bấm Tải lại."))?;
        let status = response.status();
        if !status.is_success() {
            // Server error bodies may contain command output; show only the status.
            bail!("Fleet HTTP {}{}", status.as_u16(), if status.as_u16() == 401 { ": token đã đổi, hãy khởi động lại bản thử" } else { "" });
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

pub fn segment(value: &str) -> String {
    value.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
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
    fn instance_id_requires_non_empty_string_and_builds_ws_request() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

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
}
