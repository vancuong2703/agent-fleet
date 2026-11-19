//! HTTP/1.1 + WebSocket `/ws` server compatible with `server/api.ts` (Wave 2).

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{self, Cursor, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use serde_json::{json, Value};
use tungstenite::Message;

use crate::core::observability::{ConnectionRegistry, Observability};
use crate::core::pty_manager::{DashboardTerminals, PtyManager, PtySession, PtyTarget};
use crate::core::service::{RetryTaskOptions, RunTaskOptions, TaskService};
use crate::core::store::Store;
use crate::core::{
    now_ms, CoreBus, FleetError, adapters, dashboard_status, eval, observability, prices, quota,
    usage, worktree,
};
use crate::protocol::{
    AgentModel, AgentModelList, DashboardAccount, DashboardCheck, DashboardProbeItem, DiffFile,
    TaskFileCount, TaskFileCountsResponse,
};

/// A stream wrapper that first yields all bytes from `prefix` (the HTTP request head
/// and any early-read body/frame bytes) before delegating to `inner` (the raw `TcpStream`).
pub struct PrefixedStream {
    prefix: Cursor<Vec<u8>>,
    inner: TcpStream,
}

impl PrefixedStream {
    pub fn new(prefix: Vec<u8>, inner: TcpStream) -> Self {
        Self {
            prefix: Cursor::new(prefix),
            inner,
        }
    }

    pub fn inner(&self) -> &TcpStream {
        &self.inner
    }

    pub fn inner_mut(&mut self) -> &mut TcpStream {
        &mut self.inner
    }
}

impl Read for PrefixedStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.prefix.read(buf)?;
        if n > 0 {
            Ok(n)
        } else {
            self.inner.read(buf)
        }
    }
}

impl Write for PrefixedStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Lightweight handle to request server shutdown from any thread or signal handler.
#[derive(Clone)]
pub struct ServerHandle {
    bound_port: u16,
    shutdown_flag: Arc<AtomicBool>,
}

impl ServerHandle {
    pub fn request_shutdown(&self) {
        if !self.shutdown_flag.swap(true, Ordering::SeqCst) {
            let _ = TcpStream::connect(("127.0.0.1", self.bound_port));
        }
    }

    pub fn is_shutting_down(&self) -> bool {
        self.shutdown_flag.load(Ordering::SeqCst)
    }
}

/// HTTP/1.1 and WebSocket server compatible with `server/api.ts`.
pub struct HttpServer {
    listener: TcpListener,
    bound_port: u16,
    token: String,
    instance_id: String,
    store: Arc<Store>,
    service: Arc<TaskService>,
    pty_manager: Arc<PtyManager>,
    dashboard_terminals: Arc<DashboardTerminals>,
    connections: Arc<ConnectionRegistry>,
    observability: Arc<Observability>,
    file_counts: Arc<FileCountsCache>,
    worktree_guard_id: u64,
    bus: CoreBus,
    shutdown_flag: Arc<AtomicBool>,
    threads: Arc<Mutex<Vec<std::thread::JoinHandle<()>>>>,
}

impl HttpServer {
    pub fn bind(
        port: u16,
        token: String,
        instance_id: String,
        store: Arc<Store>,
        service: Arc<TaskService>,
        bus: CoreBus,
    ) -> io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", port))?;
        let bound_port = listener.local_addr()?.port();
        let pty_manager = Arc::new(PtyManager::new());
        let dashboard_terminals = Arc::new(DashboardTerminals::new(pty_manager.clone()));
        let connections = Arc::new(ConnectionRegistry::with_history(
            service.paths().connection_history(),
            instance_id.clone(),
        ));
        let observability = Arc::new(Observability::new(
            store.clone(),
            bus.clone(),
            service.paths().clone(),
        ));
        let file_counts = Arc::new(FileCountsCache::default());
        let guard_pty = pty_manager.clone();
        let guard_dash = dashboard_terminals.clone();
        let worktree_guard_id = service.add_worktree_guard(Arc::new(move |task_id| {
            guard_pty.kill(task_id);
            guard_dash.close_for_task(task_id);
        }));
        Ok(Self {
            listener,
            bound_port,
            token,
            instance_id,
            store,
            service,
            pty_manager,
            dashboard_terminals,
            connections,
            observability,
            file_counts,
            worktree_guard_id,
            bus,
            shutdown_flag: Arc::new(AtomicBool::new(false)),
            threads: Arc::new(Mutex::new(Vec::new())),
        })
    }

    pub fn port(&self) -> u16 {
        self.bound_port
    }

    pub fn pty_manager(&self) -> Arc<PtyManager> {
        self.pty_manager.clone()
    }

    pub fn dashboard_terminals(&self) -> Arc<DashboardTerminals> {
        self.dashboard_terminals.clone()
    }

    pub fn shutdown_flag(&self) -> Arc<AtomicBool> {
        self.shutdown_flag.clone()
    }

    pub fn handle(&self) -> ServerHandle {
        ServerHandle {
            bound_port: self.bound_port,
            shutdown_flag: self.shutdown_flag.clone(),
        }
    }

    pub fn request_shutdown(&self) {
        self.handle().request_shutdown();
    }

    /// Run the accept loop until `shutdown_flag` is set, then wait for active connection threads.
    pub fn run(&self) {
        let _ = self.listener.set_nonblocking(false);
        while !self.shutdown_flag.load(Ordering::SeqCst) {
            match self.listener.accept() {
                Ok((stream, _addr)) => {
                    if self.shutdown_flag.load(Ordering::SeqCst) {
                        break;
                    }
                    let token = self.token.clone();
                    let instance_id = self.instance_id.clone();
                    let store = self.store.clone();
                    let service = self.service.clone();
                    let pty_manager = self.pty_manager.clone();
                    let dashboard_terminals = self.dashboard_terminals.clone();
                    let connections = self.connections.clone();
                    let observability = self.observability.clone();
                    let file_counts = self.file_counts.clone();
                    let bus = self.bus.clone();
                    let shutdown_flag = self.shutdown_flag.clone();
                    let handle = self.handle();
                    let bound_port = self.bound_port;

                    let join_handle = std::thread::spawn(move || {
                        handle_connection(
                            stream,
                            bound_port,
                            &token,
                            &instance_id,
                            &store,
                            &service,
                            &bus,
                            &shutdown_flag,
                            &handle,
                            &pty_manager,
                            &dashboard_terminals,
                            &connections,
                            &observability,
                            &file_counts,
                        );
                    });

                    let mut threads = self.threads.lock().unwrap();
                    threads.retain(|h| !h.is_finished());
                    threads.push(join_handle);
                }
                Err(_e) => {
                    if self.shutdown_flag.load(Ordering::SeqCst) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
        self.wait_threads();
    }

    fn wait_threads(&self) {
        let mut threads = {
            let mut guard = self.threads.lock().unwrap();
            std::mem::take(&mut *guard)
        };
        for handle in threads.drain(..) {
            let _ = handle.join();
        }
    }

    pub fn join(self) {
        self.wait_threads();
    }
}

impl Drop for HttpServer {
    fn drop(&mut self) {
        self.observability.close();
        self.service.remove_worktree_guard(self.worktree_guard_id);
        self.pty_manager.kill_all();
        self.dashboard_terminals.close_all();
    }
}

// ---------------------------------------------------------------------------
// Helpers: Timing-safe byte comparison, URL decoding, Cookies
// ---------------------------------------------------------------------------

fn timing_safe_equal(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn url_decode(s: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(s.len());
    let mut chars = s.as_bytes().iter().copied();
    while let Some(b) = chars.next() {
        if b == b'%' {
            let h1 = chars.next()?;
            let h2 = chars.next()?;
            let v1 = hex_val(h1)?;
            let v2 = hex_val(h2)?;
            bytes.push((v1 << 4) | v2);
        } else if b == b'+' {
            bytes.push(b' ');
        } else {
            bytes.push(b);
        }
    }
    String::from_utf8(bytes).ok()
}

fn parse_query(query: &str) -> Vec<(String, String)> {
    let mut params = Vec::new();
    for part in query.split('&') {
        if part.is_empty() {
            continue;
        }
        let (k, v) = match part.find('=') {
            Some(idx) => (&part[..idx], &part[idx + 1..]),
            None => (part, ""),
        };
        let key = url_decode(k).unwrap_or_else(|| k.to_string());
        let val = url_decode(v).unwrap_or_else(|| v.to_string());
        params.push((key, val));
    }
    params
}

fn query_get<'a>(params: &'a [(String, String)], key: &str) -> Option<&'a str> {
    for (k, v) in params {
        if k == key {
            return Some(v.as_str());
        }
    }
    None
}

fn extract_fleet_cookie(cookie_header: &str) -> Option<String> {
    for part in cookie_header.split(';') {
        let trimmed = part.trim();
        if let Some(val) = trimmed.strip_prefix("fleet_token=") {
            return url_decode(val);
        }
    }
    None
}

fn get_header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    for (k, v) in headers {
        if k.eq_ignore_ascii_case(name) {
            return Some(v.as_str());
        }
    }
    None
}

// ---------------------------------------------------------------------------
// HTTP Response Sending
// ---------------------------------------------------------------------------

fn send_response(
    stream: &mut TcpStream,
    status_code: u16,
    reason_phrase: &str,
    extra_headers: &[(&str, &str)],
    body: &[u8],
    keep_alive: bool,
) -> io::Result<()> {
    let conn = if keep_alive { "keep-alive" } else { "close" };
    let mut head = format!(
        "HTTP/1.1 {status_code} {reason_phrase}\r\nConnection: {conn}\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (k, v) in extra_headers {
        head.push_str(k);
        head.push_str(": ");
        head.push_str(v);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    if !body.is_empty() {
        stream.write_all(body)?;
    }
    stream.flush()
}

fn send_json_with_headers(
    stream: &mut TcpStream,
    status_code: u16,
    reason_phrase: &str,
    extra_headers: &[(&str, &str)],
    body: &Value,
    keep_alive: bool,
) -> io::Result<()> {
    let bytes = serde_json::to_vec(body)?;
    let mut headers = Vec::with_capacity(1 + extra_headers.len());
    headers.push(("Content-Type", "application/json; charset=utf-8"));
    headers.extend_from_slice(extra_headers);
    send_response(stream, status_code, reason_phrase, &headers, &bytes, keep_alive)
}

fn send_json(
    stream: &mut TcpStream,
    status_code: u16,
    reason_phrase: &str,
    body: &Value,
    keep_alive: bool,
) -> io::Result<()> {
    send_json_with_headers(stream, status_code, reason_phrase, &[], body, keep_alive)
}

fn send_fleet_error(stream: &mut TcpStream, err: &FleetError, keep_alive: bool) -> io::Result<()> {
    let status = err.code.http_status();
    let reason = match status {
        400 => "Bad Request",
        404 => "Not Found",
        409 => "Conflict",
        503 => "Service Unavailable",
        _ => "Internal Server Error",
    };
    let body = json!({
        "error": err.code.as_str(),
        "message": err.message,
    });
    send_json(stream, status, reason, &body, keep_alive)
}

// ---------------------------------------------------------------------------
// Chunked / Fixed Body Readers
// ---------------------------------------------------------------------------

struct PrefixedReader<'a> {
    prefix: Cursor<&'a [u8]>,
    stream: &'a mut TcpStream,
}

impl<'a> Read for PrefixedReader<'a> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.prefix.read(buf)?;
        if n > 0 {
            Ok(n)
        } else {
            self.stream.read(buf)
        }
    }
}

fn read_line_from<R: Read>(reader: &mut R) -> Result<String, FleetError> {
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    while reader.read_exact(&mut byte).is_ok() {
        line.push(byte[0]);
        if line.ends_with(b"\r\n") {
            line.truncate(line.len() - 2);
            return String::from_utf8(line)
                .map_err(|_| FleetError::bad_request("Invalid UTF-8 in chunk header"));
        }
        if line.len() > 1024 {
            return Err(FleetError::bad_request("Chunk header line too long"));
        }
    }
    Err(FleetError::bad_request("Unexpected EOF reading chunk line"))
}

const MAX_BODY_BYTES: usize = 16 * 1024 * 1024; // 16 MiB

fn read_chunked_body<R: Read>(mut reader: R) -> Result<Vec<u8>, FleetError> {
    let mut body = Vec::new();
    loop {
        let line = read_line_from(&mut reader)?;
        let size_str = line.split(';').next().unwrap_or("").trim();
        let chunk_size = usize::from_str_radix(size_str, 16)
            .map_err(|_| FleetError::bad_request("Invalid chunk size in chunked encoding"))?;
        if chunk_size == 0 {
            let _ = read_line_from(&mut reader)?;
            break;
        }
        if body.len() + chunk_size > MAX_BODY_BYTES {
            return Err(FleetError::bad_request("Payload too large (> 16 MiB)"));
        }
        let start = body.len();
        body.resize(start + chunk_size, 0);
        reader
            .read_exact(&mut body[start..])
            .map_err(|_| FleetError::bad_request("Unexpected EOF reading chunk payload"))?;
        let mut crlf = [0u8; 2];
        reader
            .read_exact(&mut crlf)
            .map_err(|_| FleetError::bad_request("Unexpected EOF after chunk payload"))?;
        if &crlf != b"\r\n" {
            return Err(FleetError::bad_request("Missing CRLF after chunk payload"));
        }
    }
    Ok(body)
}

fn read_fixed_body<R: Read>(mut reader: R, len: usize) -> Result<Vec<u8>, FleetError> {
    if len > MAX_BODY_BYTES {
        return Err(FleetError::bad_request("Payload too large (> 16 MiB)"));
    }
    let mut body = vec![0u8; len];
    reader
        .read_exact(&mut body)
        .map_err(|_| FleetError::bad_request("Unexpected EOF reading body"))?;
    Ok(body)
}

// ---------------------------------------------------------------------------
// Connection Handler & HTTP Loop
// ---------------------------------------------------------------------------

fn handle_connection(
    mut stream: TcpStream,
    bound_port: u16,
    token: &str,
    instance_id: &str,
    store: &Store,
    service: &Arc<TaskService>,
    bus: &CoreBus,
    shutdown_flag: &AtomicBool,
    server_handle: &ServerHandle,
    pty_manager: &PtyManager,
    dashboard_terminals: &DashboardTerminals,
    connections: &ConnectionRegistry,
    observability: &Observability,
    file_counts: &FileCountsCache,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 2048];

    while !shutdown_flag.load(Ordering::SeqCst) {
        // 1. Read HTTP request line and headers up to "\r\n\r\n"
        let header_end = loop {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos;
            }
            if buf.len() > 65536 {
                let _ = send_json(
                    &mut stream,
                    431,
                    "Request Header Fields Too Large",
                    &json!({"error": "bad_request", "message": "Headers too large"}),
                    false,
                );
                return;
            }
            match stream.read(&mut tmp) {
                Ok(0) => return, // Client closed
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
                Err(ref e)
                    if e.kind() == io::ErrorKind::TimedOut
                        || e.kind() == io::ErrorKind::WouldBlock =>
                {
                    if buf.is_empty() {
                        return; // Keep-alive idle timeout
                    } else {
                        return; // Client timed out while sending headers
                    }
                }
                Err(_) => return,
            }
        };

        let head_bytes = &buf[..header_end];
        let head_str = match std::str::from_utf8(head_bytes) {
            Ok(s) => s,
            Err(_) => {
                let _ = send_json(
                    &mut stream,
                    400,
                    "Bad Request",
                    &json!({"error": "bad_request", "message": "Invalid UTF-8 in headers"}),
                    false,
                );
                return;
            }
        };

        let mut lines = head_str.split("\r\n");
        let request_line = match lines.next() {
            Some(l) if !l.is_empty() => l,
            _ => return,
        };

        let mut parts = request_line.split_whitespace();
        let method = match parts.next() {
            Some(m) => m.to_string(),
            None => return,
        };
        let raw_uri = match parts.next() {
            Some(u) => u.to_string(),
            None => return,
        };
        let http_version = parts.next().unwrap_or("HTTP/1.1").to_string();

        let is_http_1_0 = http_version.eq_ignore_ascii_case("HTTP/1.0");

        // Parse headers
        let mut headers: Vec<(String, String)> = Vec::new();
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                headers.push((k.trim().to_string(), v.trim().to_string()));
            }
        }

        let connection_hdr = get_header(&headers, "connection").unwrap_or("");
        let client_close = connection_hdr.eq_ignore_ascii_case("close") || is_http_1_0;
        let keep_alive = !client_close;

        // Split URI into path and query
        let (raw_path, raw_query) = match raw_uri.split_once('?') {
            Some((p, q)) => (p.to_string(), q.to_string()),
            None => (raw_uri.clone(), String::new()),
        };
        let path = match url_decode(&raw_path) {
            Some(p) => p,
            None => {
                let _ = send_json(
                    &mut stream,
                    400,
                    "Bad Request",
                    &json!({"error": "bad_request", "message": "Invalid percent encoding in path"}),
                    false,
                );
                return;
            }
        };
        // Decode only after splitting: an encoded slash belongs to its model ID.
        let segments: Vec<String> = match raw_path.trim_matches('/').split('/').map(url_decode).collect::<Option<_>>() {
            Some(segments) => segments,
            None => {
                let _ = send_fleet_error(&mut stream, &FleetError::bad_request("Invalid percent encoding in path"), false);
                return;
            }
        };
        let query_params = parse_query(&raw_query);

        // Security Gate 1: GET /api/health bypasses Host, Origin, and Auth
        let is_health = method == "GET" && path == "/api/health";

        if !is_health {
            // Security Gate 2: Host header check
            let host_hdr = get_header(&headers, "host").unwrap_or("");
            let allowed_h1 = format!("127.0.0.1:{bound_port}");
            let allowed_h2 = format!("localhost:{bound_port}");
            if host_hdr != allowed_h1 && host_hdr != allowed_h2 {
                let _ = send_json(
                    &mut stream,
                    403,
                    "Forbidden",
                    &json!({"error": "forbidden"}),
                    keep_alive,
                );
                return;
            }

            // Security Gate 3: Origin header check (if present)
            if let Some(origin_hdr) = get_header(&headers, "origin") {
                let allowed_o1 = format!("http://127.0.0.1:{bound_port}");
                let allowed_o2 = format!("http://localhost:{bound_port}");
                if origin_hdr != allowed_o1 && origin_hdr != allowed_o2 {
                    let _ = send_json(
                        &mut stream,
                        403,
                        "Forbidden",
                        &json!({"error": "forbidden"}),
                        keep_alive,
                    );
                    return;
                }
            }
        }

        // Check if path is protected
        let is_protected = path == "/api"
            || path.starts_with("/api/")
            || path == "/ws"
            || path.starts_with("/ws/");

        let mut header_auth = false;
        if is_protected && !is_health {
            let mut authenticated = false;
            // 4a. Header auth
            if let Some(token_hdr) = get_header(&headers, "x-fleet-token") {
                if timing_safe_equal(token_hdr.as_bytes(), token.as_bytes()) {
                    header_auth = true;
                    authenticated = true;
                }
            }
            // 4b. Cookie auth
            if !authenticated {
                if let Some(cookie_hdr) = get_header(&headers, "cookie") {
                    if let Some(cookie_tok) = extract_fleet_cookie(cookie_hdr) {
                        if timing_safe_equal(cookie_tok.as_bytes(), token.as_bytes()) {
                            authenticated = true;
                        }
                    }
                }
            }
            // 4c. Query auth (only for /ws or /ws/...)
            if !authenticated && (path == "/ws" || path.starts_with("/ws/")) {
                if let Some(query_tok) = query_get(&query_params, "token") {
                    if timing_safe_equal(query_tok.as_bytes(), token.as_bytes()) {
                        authenticated = true;
                    }
                }
            }

            if !authenticated {
                let _ = send_json(
                    &mut stream,
                    401,
                    "Unauthorized",
                    &json!({"error": "unauthorized", "message": "Invalid or missing fleet token"}),
                    keep_alive,
                );
                return;
            }

            if header_auth && (path == "/api" || path.starts_with("/api/")) {
                let plans = store.list_plans().unwrap_or_default();
                connections.record_with_plans(&headers, &path, &method, &plans);
            }

            // 5. Non-GET /api/ mutation without header auth requires application/json
            if method != "GET" && path.starts_with("/api/") && !header_auth {
                let content_type = get_header(&headers, "content-type").unwrap_or("");
                if !content_type.to_ascii_lowercase().starts_with("application/json") {
                    let _ = send_json(
                        &mut stream,
                        415,
                        "Unsupported Media Type",
                        &json!({"error": "unsupported_media_type"}),
                        keep_alive,
                    );
                    return;
                }
            }
        }

        // Check for WebSocket upgrade request on /ws
        let is_ws_upgrade = (path == "/ws" || path.starts_with("/ws/"))
            && method == "GET"
            && get_header(&headers, "upgrade").is_some_and(|u| u.eq_ignore_ascii_case("websocket"));

        if is_ws_upgrade {
            // Hand off full buffer (request head + whatever bytes were already read)
            let prefixed = PrefixedStream::new(buf, stream);
            match path.as_str() {
                "/ws/pty" | "/ws/terminal" => handle_terminal_websocket(
                    prefixed, &path, &query_params, store, service,
                    pty_manager, dashboard_terminals, shutdown_flag,
                ),
                "/ws" => handle_websocket(prefixed, bus, shutdown_flag),
                _ => { /* Unknown WebSocket routes must not subscribe to the event bus. */ }
            }
            return;
        }

        // Drain the headers from buf; remainder in buf is initial body bytes
        let body_remainder = buf[header_end + 4..].to_vec();
        buf.clear();

        // Read request body (chunked or fixed length)
        let body_bytes = {
            let mut reader = PrefixedReader {
                prefix: Cursor::new(&body_remainder),
                stream: &mut stream,
            };
            if let Some(te) = get_header(&headers, "transfer-encoding") {
                if te.to_ascii_lowercase().contains("chunked") {
                    match read_chunked_body(&mut reader) {
                        Ok(b) => b,
                        Err(e) => {
                            let _ = send_fleet_error(&mut stream, &e, false);
                            return;
                        }
                    }
                } else {
                    Vec::new()
                }
            } else if let Some(cl_str) = get_header(&headers, "content-length") {
                match cl_str.parse::<usize>() {
                    Ok(len) => match read_fixed_body(&mut reader, len) {
                        Ok(b) => b,
                        Err(e) => {
                            let _ = send_fleet_error(&mut stream, &e, false);
                            return;
                        }
                    },
                    Err(_) => {
                        let _ = send_json(
                            &mut stream,
                            400,
                            "Bad Request",
                            &json!({"error": "bad_request", "message": "Invalid Content-Length"}),
                            false,
                        );
                        return;
                    }
                }
            } else {
                Vec::new()
            }
        };

        // Dispatch route
        let dispatch_result = dispatch_request(
            &method,
            &path,
            &segments,
            &query_params,
            &headers,
            &body_bytes,
            bound_port,
            token,
            instance_id,
            store,
            service,
            server_handle,
            dashboard_terminals,
            connections,
            observability,
            file_counts,
            &mut stream,
            keep_alive,
        );

        match dispatch_result {
            Ok(should_keep_alive) => {
                if !should_keep_alive || client_close || shutdown_flag.load(Ordering::SeqCst) {
                    return;
                }
            }
            Err(e) => {
                let _ = send_fleet_error(&mut stream, &e, false);
                return;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// WebSocket Handling via tungstenite
// ---------------------------------------------------------------------------

fn handle_websocket(prefixed: PrefixedStream, bus: &CoreBus, shutdown_flag: &AtomicBool) {
    // Subscribe before completing the 101 handshake so immediate post-connect emissions aren't missed.
    let (sub_id, rx) = bus.subscribe();
    let mut ws = match tungstenite::accept(prefixed) {
        Ok(w) => w,
        Err(_) => {
            bus.unsubscribe(sub_id);
            return;
        }
    };

    let _ = ws
        .get_ref()
        .inner()
        .set_read_timeout(Some(Duration::from_millis(25)));
    let _ = ws.get_ref().inner().set_write_timeout(Some(Duration::from_millis(25)));

    while !shutdown_flag.load(Ordering::SeqCst) {
        match ws.read() {
            Ok(Message::Ping(data)) => {
                let _ = ws.send(Message::Pong(data));
                let _ = ws.flush();
            }
            Ok(Message::Close(_)) => break,
            Ok(_) => {}
            Err(tungstenite::Error::Io(ref e))
                if e.kind() == io::ErrorKind::WouldBlock
                    || e.kind() == io::ErrorKind::TimedOut => {}
            Err(_) => break,
        }

        match rx.recv_timeout(Duration::from_millis(25)) {
            Ok(msg) => {
                if let Ok(json_str) = serde_json::to_string(&msg) {
                    if ws.send(Message::Text(json_str.into())).is_err() {
                        break;
                    }
                    let _ = ws.flush();
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    bus.unsubscribe(sub_id);
    let _ = ws.close(None);
    let _ = ws.flush();
}

// ---------------------------------------------------------------------------
// Request Dispatcher & Route Handlers
// ---------------------------------------------------------------------------

fn ws_json(ws: &mut tungstenite::WebSocket<PrefixedStream>, value: Value) -> bool {
    ws.send(Message::Text(value.to_string().into())).is_ok()
}

fn ws_close(ws: &mut tungstenite::WebSocket<PrefixedStream>, code: u16, reason: &str) {
    let _ = ws.close(Some(tungstenite::protocol::CloseFrame {
        code: code.into(), reason: reason.to_owned().into(),
    }));
    let _ = ws.flush();
}

fn initial_dimension(query: &[(String, String)], name: &str, fallback: i16) -> i16 {
    query_get(query, name).and_then(|v| v.parse::<u16>().ok())
        .filter(|n| (1..=5000).contains(n)).map(|n| n as i16).unwrap_or(fallback)
}

fn resize_dimension(value: &Value) -> Option<i16> {
    value.as_f64().filter(|n| n.is_finite()).map(|n| n.clamp(1.0, 5000.0) as i16)
}

fn handle_terminal_websocket(
    prefixed: PrefixedStream,
    path: &str,
    query: &[(String, String)],
    store: &Store,
    service: &Arc<TaskService>,
    pty: &PtyManager,
    terminals: &DashboardTerminals,
    shutdown: &AtomicBool,
) {
    let Ok(mut ws) = tungstenite::accept(prefixed) else { return; };
    let _ = ws.get_ref().inner().set_read_timeout(Some(Duration::from_millis(25)));
    let _ = ws.get_ref().inner().set_write_timeout(Some(Duration::from_millis(25)));
    let cols = initial_dimension(query, "cols", 80);
    let rows = initial_dimension(query, "rows", 24);
    let terminal_id = query_get(query, "sessionId").unwrap_or("");
    let session = if path == "/ws/terminal" {
        match terminals.attach(terminal_id, cols, rows) {
            Ok(Some(attach)) => attach.session,
            _ => {
                ws_json(&mut ws, json!({"t":"exit","code":1}));
                ws_close(&mut ws, 1008, "Phiên terminal không hợp lệ");
                return;
            }
        }
    } else {
        let task_id = query_get(query, "taskId").unwrap_or("");
        if task_id.is_empty() {
            ws_close(&mut ws, 1008, "Thiếu task hoặc terminal không khả dụng");
            return;
        }
        let Some(task) = store.get_task(task_id).ok().flatten() else {
            ws_close(&mut ws, 1008, &format!("Task not found: {task_id}"));
            return;
        };
        if !matches!(task.status.as_str(), "taken_over" | "review" | "done" | "failed" | "timeout" | "quota" | "interrupted") {
            ws_close(&mut ws, 1008, &format!("Task {} is {}", task.id, task.status));
            return;
        }
        match pty.open_or_attach(task_id, || service.resolve_pty_target(task_id), cols, rows) {
            Ok(session) => session,
            Err(_) => {
                ws_json(&mut ws, json!({"t":"exit","code":1}));
                ws_close(&mut ws, 1011, "Terminal không khả dụng");
                return;
            }
        }
    };
    stream_terminal(&mut ws, &session, shutdown);
    if path == "/ws/terminal" {
        // Detach starts the manager's grace timer, even after socket I/O failure.
        terminals.detach(terminal_id);
    }
    let _ = ws.close(None);
    let _ = ws.flush();
}

fn stream_terminal(ws: &mut tungstenite::WebSocket<PrefixedStream>, session: &PtySession, shutdown: &AtomicBool) {
    let output = session.subscribe();
    let exit = session.subscribe_exit();
    while !shutdown.load(Ordering::SeqCst) {
        // Bound each batch so a continuously writing process cannot starve shutdown/input.
        for _ in 0..64 {
            if shutdown.load(Ordering::SeqCst) { return; }
            let Ok(bytes) = output.try_recv() else { break; };
            if !ws_json(ws, json!({"t":"out","d":String::from_utf8_lossy(&bytes)})) { return; }
        }
        if let Ok(code) = exit.try_recv() {
            // Finish draining output published before the exit notification.
            for bytes in output.try_iter() {
                if shutdown.load(Ordering::SeqCst) || !ws_json(ws, json!({"t":"out","d":String::from_utf8_lossy(&bytes)})) { return; }
            }
            ws_json(ws, json!({"t":"exit","code":code}));
            return;
        }
        match ws.read() {
            Ok(Message::Text(text)) => {
                let Ok(value) = serde_json::from_str::<Value>(&text) else { continue; };
                match value["t"].as_str() {
                    Some("in") => if let Some(data) = value["d"].as_str() { let _ = session.write(data.as_bytes()); },
                    Some("resize") => if let (Some(cols), Some(rows)) = (resize_dimension(&value["cols"]), resize_dimension(&value["rows"])) {
                        let _ = session.resize(cols, rows);
                    },
                    _ => {}
                }
            }
            Ok(Message::Close(_)) => return,
            Ok(Message::Ping(data)) => if ws.send(Message::Pong(data)).is_err() { return; },
            Ok(_) => {}
            Err(tungstenite::Error::Io(ref e)) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => {}
            Err(_) => return,
        }
    }
}

fn internal_error(error: impl std::fmt::Display) -> FleetError {
    FleetError::internal(error.to_string())
}

fn json_value(value: impl serde::Serialize) -> Result<Value, FleetError> {
    serde_json::to_value(value).map_err(internal_error)
}

const DASHBOARD_AGENTS: [&str; 5] = ["codex", "qodercli", "agy", "opencode", "dsh"];

fn validate_model_id(model: &str) -> Result<(), FleetError> {
    if model.is_empty() || model.len() > 200 || !model.as_bytes()[0].is_ascii_alphanumeric()
        || !model.bytes().all(|b| b.is_ascii_alphanumeric() || b"._:/#@+-".contains(&b)) {
        return Err(FleetError::bad_request("Invalid model id"));
    }
    Ok(())
}

fn default_model(service: &TaskService, agent: &str, cfg: &crate::core::AgentConfig) -> Option<String> {
    adapters::metadata::configured_model(&cfg.extra_args).or_else(|| match agent {
        "codex" => usage::codex_default_model(),
        "dsh" => usage::dsh_default_model_at(service.paths(), cfg.bin.as_deref().unwrap_or("")),
        _ => None,
    })
}

fn agent_models(store: &Store, service: &TaskService, agent: &str, refresh: bool) -> Result<AgentModelList, FleetError> {
    let config = service.effective_config();
    let cfg = config.agents.get(agent).cloned().unwrap_or_default();
    let now = now_ms();
    let list = usage::list_agent_models(service.paths(), agent, cfg.bin.as_deref().unwrap_or(""), refresh, now);
    let prefs = usage::read_model_prefs(service.paths(), agent);
    let default_model = default_model(service, agent, &cfg);
    let mut labels: Vec<(String, String)> = list.ids.into_iter().map(|m| (m.id, m.label)).collect();
    for id in prefs.pinned.iter().chain(&prefs.hidden).chain(prefs.rates.keys()).chain(default_model.iter()) {
        if !labels.iter().any(|(model, _)| model == id) { labels.push((id.clone(), id.clone())); }
    }
    let since_day = usage::local_day(now.saturating_sub(6 * 86_400_000));
    let rows = store.list_model_usage(None, None).map_err(internal_error)?;
    let mut models = Vec::new();
    for (id, label) in labels {
        let mut tokens = None;
        for row in rows.iter().filter(|r| r.agent == agent && r.model == id && r.day >= since_day) {
            if row.input_tokens.is_some() || row.output_tokens.is_some() {
                tokens = Some(tokens.unwrap_or(0u64).saturating_add(row.input_tokens.unwrap_or(0)).saturating_add(row.output_tokens.unwrap_or(0)));
            }
        }
        models.push(AgentModel {
            pinned: prefs.pinned.contains(&id), hidden: prefs.hidden.contains(&id),
            manual_rates: prefs.rates.get(&id).cloned().unwrap_or_default(),
            calibrated: usage::calibrated_rates(store, agent, &id, now).map_err(internal_error)?,
            id, label, tokens7d: tokens,
        });
    }
    Ok(AgentModelList { agent: agent.into(), default_model, verified: list.verified, fetched_at: list.fetched_at, models })
}

fn optional_text(body: &Value, field: &str, max: usize) -> Result<Option<String>, FleetError> {
    match body.get(field).filter(|v| !v.is_null()) {
        None => Ok(None),
        Some(Value::String(text)) if text.encode_utf16().count() <= max => Ok(Some(text.clone())),
        _ => Err(FleetError::bad_request(format!("{field} must be a string of at most {max} characters"))),
    }
}

fn parse_days(query: &[(String, String)], default: u64, usage_report: bool) -> Result<u64, FleetError> {
    let raw = query_get(query, "days");
    if raw.is_none() || (!usage_report && raw == Some("")) { return Ok(default); }
    let raw = raw.unwrap();
    let parsed = if usage_report {
        (!raw.is_empty() && raw.bytes().all(|b| b.is_ascii_digit())).then(|| raw.parse::<f64>().ok()).flatten()
    } else { raw.trim().parse::<f64>().ok() };
    parsed.filter(|n| n.is_finite() && n.fract() == 0.0 && (1.0..=365.0).contains(n)).map(|n| n as u64)
        .ok_or_else(|| FleetError::bad_request("days must be an integer between 1 and 365"))
}

fn validate_bench(body: &Value, store: &Store) -> Result<crate::core::store::BenchScoreInput, FleetError> {
    if !body.is_object() { return Err(FleetError::bad_request("bench score must be an object")); }
    let required = |field: &str| body[field].as_str().filter(|s| !s.is_empty() && s.encode_utf16().count() <= 200)
        .map(str::to_owned).ok_or_else(|| FleetError::bad_request(format!("{field} must be a non-empty string (max 200)")));
    let model = required("model")?;
    let benchmark = required("benchmark")?;
    let score = body["score"].as_f64().filter(|n| n.is_finite()).ok_or_else(|| FleetError::bad_request("score must be a finite number"))?;
    let source = body["source"].as_str().filter(|s| matches!(*s, "local" | "web"))
        .ok_or_else(|| FleetError::bad_request("source must be local or web"))?;
    let url = optional_text(body, "url", 2048)?;
    if url.as_ref().is_some_and(|s| reqwest::Url::parse(s).map_or(true, |u| !matches!(u.scheme(), "http" | "https"))) {
        return Err(FleetError::bad_request("url must be an http(s) URL"));
    }
    if source == "web" && url.is_none() { return Err(FleetError::bad_request("web bench scores require a source url")); }
    let measured_at = match body.get("measuredAt").filter(|v| !v.is_null()) {
        None if source == "web" => return Err(FleetError::bad_request("web bench scores require measuredAt")),
        None => now_ms(),
        Some(v) => v.as_f64().filter(|n| n.is_finite() && *n > 0.0).map(|n| n as u64)
            .ok_or_else(|| FleetError::bad_request("measuredAt must be a positive epoch-ms number"))?,
    };
    let agent = optional_text(body, "agent", usize::MAX).map_err(|_| FleetError::bad_request("unknown agent"))?;
    if agent.as_deref().is_some_and(|a| !DASHBOARD_AGENTS.contains(&a) && a != "fake") { return Err(FleetError::bad_request("unknown agent")); }
    let task_id = optional_text(body, "taskId", 100)?;
    if let Some(id) = task_id.as_deref() {
        if store.get_task(id).map_err(internal_error)?.is_none() { return Err(FleetError::bad_request(format!("task not found: {id}"))); }
    }
    Ok(crate::core::store::BenchScoreInput { model, benchmark, score, source: source.into(), url, measured_at, agent,
        provider: optional_text(body, "provider", 100)?, scale: optional_text(body, "scale", 32)?,
        evaluator: optional_text(body, "evaluator", 100)?, task_id, note: optional_text(body, "note", 4000)?,
    })
}

fn create_review(store: &Store, id: &str, body: &Value, headers: &[(String, String)]) -> Result<Value, FleetError> {
    let task = store.get_task(id).map_err(internal_error)?.ok_or_else(|| FleetError::not_found(format!("Task not found: {id}")))?;
    if !body.is_object() { return Err(FleetError::bad_request("review body must be an object")); }
    let verdict = body["verdict"].as_str().filter(|s| matches!(*s, "pass" | "partial" | "fail"))
        .ok_or_else(|| FleetError::bad_request("verdict must be pass, partial or fail"))?;
    let score = body.get("score").filter(|v| !v.is_null()).map(|v| v.as_f64().filter(|n| n.is_finite() && (0.0..=10.0).contains(n))
        .ok_or_else(|| FleetError::bad_request("score must be between 0 and 10"))).transpose()?;
    let defects = body.get("defects").filter(|v| !v.is_null()).map(|v| v.as_f64().filter(|n| n.is_finite() && *n >= 0.0 && n.fract() == 0.0)
        .map(|n| n as u64).ok_or_else(|| FleetError::bad_request("defects must be a non-negative integer"))).transpose()?.unwrap_or(0);
    let run = match body.get("runId").filter(|v| !v.is_null()) {
        None => store.latest_run(id),
        Some(v) => store.get_run(&v.as_str().map(str::to_owned).unwrap_or_else(|| v.to_string())),
    }.map_err(internal_error)?.ok_or_else(|| FleetError::bad_request("task has no run to review"))?;
    if run.task_id != task.id { return Err(FleetError::bad_request(format!("run {} does not belong to task {}", run.id, task.id))); }
    let rows: Vec<_> = store.list_model_usage(Some(id), None).map_err(internal_error)?.into_iter().filter(|u| u.run_id == run.id).collect();
    let model = run.model.or_else(|| (rows.len() == 1).then(|| rows[0].model.clone()));
    let provider = rows.iter().find(|r| Some(&r.model) == model.as_ref()).and_then(|r| r.provider.clone());
    let tool = get_header(headers, "x-fleet-client-tool").unwrap_or("").trim().to_lowercase();
    let reviewer = if ["agy", "codex", "qodercli", "opencode", "dsh", "claude", "powershell"].contains(&tool.as_str()) { tool } else { "user".into() };
    json_value(store.upsert_task_review(crate::core::store::TaskReviewInput {
        task_id: task.id, run_id: run.id, agent: run.agent, model, provider, score, defects, verdict: verdict.into(),
        category: optional_text(body, "category", 64)?, note: optional_text(body, "note", 4000)?, reviewer,
    }).map_err(internal_error)?)
}

fn dispatch_p4(
    method: &str, segs: &[&str], query: &[(String, String)], headers: &[(String, String)], bytes: &[u8],
    store: &Store, service: &Arc<TaskService>, terminals: &DashboardTerminals,
) -> Result<Option<(u16, Value)>, FleetError> {
    let body = || serde_json::from_slice::<Value>(bytes).map_err(|_| FleetError::bad_request("Invalid JSON body"));
    let ok = |value| Ok(Some((200, value)));
    let paths = service.paths();
    match (method, segs) {
        ("GET", ["api", "agents", id, "models"]) | ("GET", ["api", "agents", id, "reasoning"])
        | ("PATCH", ["api", "agents", id, "models", _]) if !DASHBOARD_AGENTS.contains(id) => {
            Err(FleetError::bad_request("params/id must be equal to one of the allowed values"))
        }
        ("GET", ["api", "agents", id, "models"]) => {
            let refresh = match query_get(query, "refresh") {
                None | Some("0") => false, Some("1") => true,
                _ => return Err(FleetError::bad_request("querystring/refresh must be equal to one of the allowed values")),
            };
            ok(json_value(agent_models(store, service, id, refresh)?)?)
        }
        ("PATCH", ["api", "agents", id, "models", model]) => {
            let mut patch = body()?;
            let object = patch.as_object_mut().ok_or_else(|| FleetError::bad_request("Invalid model preference patch"))?;
            if object.keys().any(|k| !matches!(k.as_str(), "pinned" | "hidden" | "rate" | "rates")) {
                return Err(FleetError::bad_request("body must NOT have additional properties"));
            }
            for field in ["pinned", "hidden"] {
                if object.get(field).is_some_and(|v| !v.is_boolean()) { return Err(FleetError::bad_request("Invalid model preference")); }
            }
            for field in ["rate", "rates"] {
                if let Some(v) = object.get(field).filter(|v| !v.is_null()) {
                    let rates = v.as_object().ok_or_else(|| FleetError::bad_request("Invalid model rate"))?;
                    if rates.iter().any(|(k, v)| !["credit", "pct5h", "pctWeek"].contains(&k.as_str()) || !v.as_f64().is_some_and(|n| n.is_finite() && n >= 0.0)) {
                        return Err(FleetError::bad_request("Invalid model rate"));
                    }
                }
            }
            if let Some(rate) = object.remove("rate") { object.entry("rates").or_insert(rate); }
            validate_model_id(model)?;
            let prefs = usage::update_model_pref(paths, id, model, &patch)?;
            let result = agent_models(store, service, id, false)?.models.into_iter().find(|m| m.id == *model)
                .unwrap_or_else(|| AgentModel { id: (*model).into(), label: (*model).into(), pinned: prefs.pinned.iter().any(|p| p == model),
                    hidden: prefs.hidden.iter().any(|p| p == model), manual_rates: prefs.rates.get(*model).cloned().unwrap_or_default(),
                    calibrated: vec![], tokens7d: None });
            ok(json_value(result)?)
        }
        ("GET", ["api", "agents", id, "reasoning"]) => {
            let requested = query_get(query, "model").map(str::trim).filter(|s| !s.is_empty());
            if let Some(model) = requested { validate_model_id(model)?; }
            let config = service.effective_config();
            let cfg = config.agents.get(*id).cloned().unwrap_or_default();
            let selected = requested.map(str::to_owned).or_else(|| default_model(service, id, &cfg));
            ok(json_value(usage::reasoning_options_full(paths, id, cfg.bin.as_deref().unwrap_or(""), selected.as_deref()))?)
        }
        ("GET", ["api", "model-prices"]) => ok(json_value(prices::load_prices(paths)?)?),
        ("PUT", ["api", "model-prices"]) => ok(json_value(prices::save_prices(paths, &body()?)?)?),
        ("POST", ["api", "tasks", id, "review"]) => ok(create_review(store, id, &body()?, headers)?),
        ("GET", ["api", "tasks", id, "reviews"]) => {
            if store.get_task(id).map_err(internal_error)?.is_none() { return Err(FleetError::not_found(format!("Task not found: {id}"))); }
            ok(json_value(store.list_task_reviews(Some(id), None).map_err(internal_error)?)?)
        }
        ("GET", ["api", "reviews"]) => {
            let mut reviews = store.list_task_reviews(None, None).map_err(internal_error)?;
            if let Some(model) = query_get(query, "model").filter(|s| !s.is_empty()) {
                let prices = prices::load_prices(paths)?;
                let canonical = eval::canonical_model(model, &prices, None);
                reviews.retain(|r| r.model.as_deref().is_some_and(|m| m == model || eval::canonical_model(m, &prices, None) == canonical));
            }
            ok(json_value(reviews)?)
        }
        ("DELETE", ["api", "reviews", id]) => {
            if !store.delete_task_review(id).map_err(internal_error)? { return Err(FleetError::not_found(format!("Review not found: {id}"))); }
            ok(json!({"ok":true}))
        }
        ("POST", ["api", "bench-scores"]) => ok(json_value(store.add_bench_score(validate_bench(&body()?, store)?).map_err(internal_error)?)?),
        ("POST", ["api", "bench-scores", "import"]) => {
            let body = body()?;
            let array = body.as_array().ok_or_else(|| FleetError::bad_request("import body must be a JSON array of bench scores"))?;
            if array.len() > 1000 { return Err(FleetError::bad_request("import is limited to 1000 items")); }
            let validated = array.iter().map(|v| validate_bench(v, store)).collect::<Result<Vec<_>, _>>()?;
            ok(json_value(store.add_bench_scores(&validated).map_err(internal_error)?)?)
        }
        ("GET", ["api", "bench-scores"]) => {
            let mut benches = store.list_bench_scores(None).map_err(internal_error)?;
            if let Some(model) = query_get(query, "model").filter(|s| !s.is_empty()) {
                let prices = prices::load_prices(paths)?;
                let canonical = eval::canonical_model(model, &prices, None);
                benches.retain(|b| b.model == model || eval::canonical_model(&b.model, &prices, None) == canonical);
            }
            ok(json_value(benches)?)
        }
        ("DELETE", ["api", "bench-scores", id]) => {
            if !store.delete_bench_score(id).map_err(internal_error)? { return Err(FleetError::not_found(format!("Bench score not found: {id}"))); }
            ok(json!({"ok":true}))
        }
        ("GET", ["api", "eval"]) | ("GET", ["api", "eval", "model"]) => {
            let detail = segs.len() == 3;
            let model = query_get(query, "model").filter(|s| !s.is_empty());
            let agent = query_get(query, "agent").filter(|s| !s.is_empty());
            if detail {
                if model.is_none() { return Err(FleetError::bad_request("model is required")); }
                if agent.is_some_and(|a| !DASHBOARD_AGENTS.contains(&a) && a != "fake") { return Err(FleetError::bad_request("unknown agent")); }
            }
            let days = parse_days(query, 30, false)?;
            let category = optional_text(&json!({"category":query_get(query, "category").filter(|s| !s.is_empty())}), "category", 64)?;
            let all = if detail { true } else { match query_get(query, "all") {
                None | Some("" | "0") => false, Some("1") => true, _ => return Err(FleetError::bad_request("all must be 0 or 1")),
            }};
            let now = now_ms();
            let prices = prices::load_prices(paths)?;
            let runs = store.list_runs(None, None).map_err(internal_error)?;
            let usage = store.list_model_usage(None, None).map_err(internal_error)?;
            let reviews = store.list_task_reviews(None, None).map_err(internal_error)?;
            let benches = store.list_bench_scores(None).map_err(internal_error)?;
            let mut events = Vec::new();
            let since = now.saturating_sub(days * 86_400_000);
            for run in runs.iter().filter(|r| r.agent == "qodercli" && r.ended_at.or(r.started_at).is_some_and(|t| t >= since)) {
                events.extend(store.read_events(&run.id, None, None).map_err(internal_error)?);
            }
            let inputs = eval::EvalInputs { runs: &runs, usage: &usage, reviews: &reviews, benches: &benches, events: &events };
            if detail {
                let model = model.unwrap();
                let result = eval::compute_eval_detail_from(&inputs, &prices, agent, query_get(query, "provider").filter(|s| !s.is_empty()), model, days, category.as_deref(), now)
                    .ok_or_else(|| FleetError::not_found(format!("No evaluation row for model {model}")))?;
                ok(json_value(result)?)
            } else { ok(json_value(eval::compute_eval_from(&inputs, &prices, days, category.as_deref(), all, now))?) }
        }
        ("GET", ["api", "usage-report"]) => {
            let days = parse_days(query, 7, true)?;
            let prices = prices::load_prices(paths)?;
            let runs = store.list_runs(None, None).map_err(internal_error)?;
            let usage = store.list_model_usage(None, None).map_err(internal_error)?;
            ok(json_value(eval::compute_usage_report_from(&eval::UsageReportInputs { runs: &runs, usage: &usage }, &prices, days, now_ms())?)?)
        }
        ("GET", ["api", "dashboard"]) => ok(json!({"generatedAt":now_ms(), "tools":dashboard_tools(service), "terminalSessions":terminals.list()})),
        ("POST", ["api", "dashboard", "check"]) => {
            let body = body()?;
            let agent = dashboard_body(&body, bytes, &["agent"])?;
            perform_dashboard_check(service, agent)?;
            ok(dashboard_tool(service, agent))
        }
        ("POST", ["api", "terminal-sessions"]) => {
            let body = body()?;
            let agent = dashboard_body(&body, bytes, &["agent", "planId", "taskId"])?;
            ok(create_terminal(store, service, terminals, agent, &body)?)
        }
        ("DELETE", ["api", "terminal-sessions", id]) => {
            if !terminals.delete(id) { return Err(FleetError::not_found(format!("Terminal session not found: {id}"))); }
            Ok(Some((204, Value::Null)))
        }
        _ => Ok(None),
    }
}

// ---------------------------------------------------------------------------
// Dashboard & terminal sessions (`server/dashboard.ts`)
// ---------------------------------------------------------------------------

const PROBE_TIMEOUT: Duration = Duration::from_secs(8);
const PROBE_MAX_OUTPUT: usize = 16_000;
static DASHBOARD_CACHE_LOCK: Mutex<()> = Mutex::new(());

fn agent_title(agent: &str) -> &'static str {
    match agent {
        "codex" => "Codex",
        "qodercli" => "Qoder CLI",
        "agy" => "Antigravity (AGY)",
        "opencode" => "OpenCode",
        _ => "DeepSeek Harness",
    }
}

fn dashboard_suggestions(agent: &str) -> Value {
    let cmd = |suffix: &str, label: &str, command: &str, context: &str, description: &str| json!({
        "id": format!("{agent}-{suffix}"), "label": label, "command": command, "context": context, "description": description,
    });
    let stop = cmd("stop", "Dừng tiến trình", "\u{3}", "interactive", "Gửi Ctrl+C để dừng agent đang chạy trong phiên.");
    let resources = |exe: &str| cmd("resources", "Xem tiến trình và RAM", &format!("tasklist /FI \"IMAGENAME eq {exe}\""), "shell",
        "Lệnh Windows đọc các tiến trình cùng tên. Biểu đồ CPU/RAM trong app cho biết phạm vi đo chi tiết hơn.");
    let list = match agent {
        "codex" => vec![stop,
            cmd("status", "Tài khoản và hạn mức", "/status", "interactive", "Đọc model, tài khoản, hạn mức 5 giờ và tuần do Codex trả về."),
            cmd("model", "Chọn model khi mở CLI", "codex --model MODEL", "shell", "Thay MODEL bằng model có quyền truy cập; mở phiên mới với model đã chọn."),
            resources("codex.exe"),
            cmd("login", "Trạng thái đăng nhập", "codex login status", "shell", "Kiểm tra đăng nhập Codex (chạy tại CMD/PowerShell)."),
            cmd("help", "Trợ giúp Codex", "codex --help", "shell", "Liệt kê lệnh và tùy chọn model của Codex."),
        ],
        "qodercli" => vec![stop, resources("qodercli.exe"),
            cmd("model", "Đổi model", "/model", "interactive", "Slash command trong phiên Qoder (CLI xác nhận có lệnh này)."),
            cmd("status", "Trạng thái phiên", "/status", "interactive", "Xem trạng thái phiên và tài khoản trong CLI."),
            cmd("usage", "Sử dụng", "/usage", "interactive", "Xem mức sử dụng do Qoder báo trong phiên."),
            cmd("models", "Liệt kê model", "qodercli --list-models", "shell", "Liệt kê model khả dụng (đã xác minh help)."),
            cmd("help", "Trợ giúp Qoder", "qodercli --help", "shell", "Liệt kê lệnh Qoder CLI hỗ trợ."),
        ],
        "agy" => vec![stop,
            cmd("credits", "Credit còn lại", "/credits", "interactive", "Đọc số AI Credits hoặc trạng thái chưa bật credit của AGY."),
            cmd("model", "Chọn model khi mở CLI", "agy --model MODEL", "shell", "Thay MODEL bằng tên từ danh sách agy models; chỉ đổi model của phiên được mở."),
            cmd("models", "Liệt kê model", "agy models", "shell", "Đọc danh sách model mà AGY cung cấp."),
            resources("agy.exe"),
            cmd("help", "Trợ giúp AGY", "agy --help", "shell", "Liệt kê lệnh AGY; dùng /help trong CLI để xem thêm các lệnh tương tác."),
        ],
        "opencode" => vec![stop,
            cmd("stats", "Thống kê hôm nay", "opencode stats --json --days 0", "shell", "Đọc thống kê phiên, model, token và chi phí do OpenCode cung cấp."),
            cmd("models", "Liệt kê model", "opencode models", "shell", "Xem model khả dụng trước khi chọn trong OpenCode."),
            resources("opencode-cli.exe"),
            cmd("help", "Trợ giúp OpenCode", "opencode --help", "shell", "Liệt kê lệnh OpenCode CLI hỗ trợ."),
        ],
        _ => vec![stop,
            cmd("model", "Đổi model", "/models", "interactive", "Mở menu model có tìm kiếm trong DSH Chat; F2 cũng mở menu này."),
            cmd("sessions", "Mở hội thoại cũ", "/sessions", "interactive", "Chọn session đã lưu trong profile DSH."),
            cmd("commands", "Bảng lệnh", "/commands", "interactive", "Các lệnh và phím tắt của DSH Chat."),
            cmd("version", "Kiểm tra version", "dsh -V", "shell", "Đọc version DeepSeek Harness (lệnh đọc, không tốn quota)."),
            cmd("app", "Mở app DeepSeek Harness", "start \"\" \"%LOCALAPPDATA%\\Programs\\DeepSeek Harness\\DeepSeek Harness.exe\"", "shell",
                "Mở ứng dụng desktop; model và tài khoản nằm trong profile của app."),
            resources("DeepSeek Harness.exe"),
        ],
    };
    Value::Array(list)
}

fn is_word(c: char) -> bool { c.is_ascii_alphanumeric() || c == '_' }

/// Mirrors `redactSensitive` in `server/dashboard.ts` without a regex dependency.
fn redact_sensitive(text: &str) -> String {
    fn run(chars: &[char], start: usize, accept: impl Fn(char) -> bool) -> usize {
        chars[start.min(chars.len())..].iter().take_while(|c| accept(**c)).count()
    }
    fn pass(text: &str, step: impl Fn(&[char], usize, &mut Vec<char>) -> Option<usize>) -> String {
        let chars: Vec<char> = text.chars().collect();
        let mut out = Vec::with_capacity(chars.len());
        let mut i = 0;
        while i < chars.len() {
            match step(&chars, i, &mut out) {
                Some(consumed) => i += consumed,
                None => { out.push(chars[i]); i += 1; }
            }
        }
        out.into_iter().collect()
    }
    let text = pass(text, |c, i, out| {
        if c[i..].starts_with(&['s', 'k', '-']) {
            let n = run(c, i + 3, |ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-');
            if n >= 6 { out.extend("sk-***".chars()); return Some(3 + n); }
        }
        None
    });
    let text = pass(&text, |c, i, out| {
        let word: String = c[i..].iter().take(6).collect();
        if !word.eq_ignore_ascii_case("bearer") { return None; }
        let ws = run(c, i + 6, char::is_whitespace);
        if ws == 0 { return None; }
        let n = run(c, i + 6 + ws, |ch| ch.is_ascii_alphanumeric() || "._~+/=-".contains(ch));
        if n < 6 { return None; }
        out.extend(c[i..i + 6 + ws].iter());
        out.extend("***".chars());
        Some(6 + ws + n)
    });
    let text = pass(&text, |c, i, out| {
        let b64 = |ch: char| ch.is_ascii_alphanumeric() || ch == '+' || ch == '/';
        if i > 0 && (b64(c[i - 1]) || is_word(c[i - 1])) { return None; }
        let n = run(c, i, b64);
        if n < 40 { return None; }
        let pad = run(c, i + n, |ch| ch == '=').min(2);
        out.extend("***".chars());
        Some(n + pad)
    });
    pass(&text, |c, i, out| {
        if c[i] != '@' { return None; }
        let local = out.iter().rev().take_while(|ch| ch.is_ascii_alphanumeric() || "._%+-".contains(**ch)).count();
        if local == 0 || (out.len() > local && is_word(out[out.len() - local - 1])) { return None; }
        let domain_run = run(c, i + 1, |ch| ch.is_ascii_alphanumeric() || ch == '.' || ch == '-');
        let domain = &c[i + 1..i + 1 + domain_run];
        let end = (1..=domain.len()).rev().find(|&end| {
            let candidate = &domain[..end];
            let next_ok = c.get(i + 1 + end).is_none_or(|ch| !is_word(*ch));
            candidate.iter().rposition(|ch| *ch == '.').is_some_and(|p| p > 0 && end - p - 1 >= 2
                && candidate[p + 1..].iter().all(char::is_ascii_alphabetic)) && next_ok
        })?;
        out.truncate(out.len() - local);
        out.extend("***@".chars());
        out.extend(domain[..end].iter());
        Some(1 + end)
    })
}

fn safe_summary(text: &str, limit: usize) -> String {
    redact_sensitive(text).lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").chars().take(limit).collect()
}

fn run_dashboard_probe(bin: &str, args: &[String], kind: &str, env: &[(String, String)]) -> quota::CommandProbeResult {
    let base = Path::new(bin).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| bin.to_owned());
    let command = format!("{base} {}", args.join(" ")).trim().to_owned();
    let mut cmd = std::process::Command::new(bin);
    cmd.args(args).stdin(std::process::Stdio::null());
    for (k, v) in env { cmd.env(k, v); }
    match quota::run_probe(&mut cmd, PROBE_TIMEOUT, PROBE_MAX_OUTPUT * 4, false) {
        Ok(out) => {
            let stdout: String = out.stdout.chars().take(PROBE_MAX_OUTPUT).collect();
            let stderr = if out.timed_out { "Probe timed out.".to_owned() } else { String::new() };
            quota::CommandProbeResult { command, kind: kind.into(), ok: out.ok && !out.timed_out, exit_code: out.exit_code, stdout, stderr }
        }
        Err(e) => quota::CommandProbeResult { command, kind: kind.into(), ok: false, exit_code: None, stdout: String::new(), stderr: e.to_string() },
    }
}

fn dashboard_probes(paths: &crate::core::CorePaths, agent: &str, bin: &str) -> Vec<quota::CommandProbeResult> {
    let s = |items: &[&str]| items.iter().map(|v| (*v).to_owned()).collect::<Vec<_>>();
    let (specs, env): (Vec<(Vec<String>, &str)>, Vec<(String, String)>) = match agent {
        "codex" => (vec![(s(&["--version"]), "version"), (s(&["login", "status"]), "status")], vec![]),
        "qodercli" => (vec![(s(&["--version"]), "version"), (s(&["status", "-o", "json"]), "status")], vec![]),
        "agy" => (vec![(s(&["--version"]), "version")], vec![]),
        "opencode" => (vec![(s(&["--version"]), "version"), (s(&["auth", "list"]), "status"), (s(&["stats", "--json", "--days", "0"]), "usage")],
            adapters::opencode::opencode_no_mcp_env()),
        _ => {
            let mut args = adapters::dsh::dsh_cli_args(bin);
            args.push("-V".into());
            (vec![(args, "version")], vec![("ELECTRON_RUN_AS_NODE".into(), "1".into())])
        }
    };
    let mut results: Vec<_> = std::thread::scope(|scope| {
        let handles: Vec<_> = specs.iter().map(|(args, kind)| scope.spawn(|| run_dashboard_probe(bin, args, kind, &env))).collect();
        handles.into_iter().filter_map(|h| h.join().ok()).collect()
    });
    match agent {
        "agy" => {
            let version = results.iter().find(|r| r.kind == "version" && r.ok)
                .map(|r| if r.stdout.is_empty() { r.stderr.clone() } else { r.stdout.clone() }).unwrap_or_default();
            results.extend(quota::agy_status_reports(bin, paths, &version, false));
        }
        "codex" => results.push(quota::codex_status(bin)),
        "qodercli" => results.push(dashboard_status::qoder_terminal_status(bin, paths)),
        _ => {}
    }
    results
}

fn contains_any(text: &str, needles: &[&str]) -> bool {
    let lower = text.to_lowercase();
    needles.iter().any(|n| lower.contains(n))
}

fn classify_account(agent: &str, results: &[quota::CommandProbeResult]) -> DashboardAccount {
    let status: Vec<_> = results.iter().filter(|r| r.kind == "status").collect();
    let Some(first) = status.first() else {
        return DashboardAccount {
            state: "unknown".into(),
            label: None,
            source: "không hỗ trợ".into(),
            reason: Some(format!(
                "{} không có lệnh trạng thái đăng nhập đã xác minh; không suy diễn tài khoản.",
                agent_title(agent)
            )),
        };
    };
    let text = status
        .iter()
        .map(|r| format!("{}\n{}", r.stdout, r.stderr))
        .collect::<Vec<_>>()
        .join("\n");
    let logged_out = contains_any(
        &text,
        &[
            "not logged in",
            "not signed in",
            "not loggedin",
            "not signedin",
            "not authenticated",
            "no active session",
            "chưa đăng nhập",
        ],
    );
    let Some(ok) = status.iter().find(|r| r.ok) else {
        if logged_out {
            return DashboardAccount {
                state: "unauthenticated".into(),
                label: Some("Chưa đăng nhập".into()),
                source: first.command.clone(),
                reason: None,
            };
        }
        let reason = Some(safe_summary(&first.stderr, 300))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "CLI không trả về trạng thái tài khoản.".into());
        return DashboardAccount {
            state: "unknown".into(),
            label: None,
            source: first.command.clone(),
            reason: Some(reason),
        };
    };
    if logged_out {
        return DashboardAccount {
            state: "unauthenticated".into(),
            label: Some("Chưa đăng nhập".into()),
            source: ok.command.clone(),
            reason: None,
        };
    }
    if contains_any(
        &text,
        &[
            "logged in",
            "loggedin",
            "signed in",
            "signedin",
            "authenticated",
            "đã đăng nhập",
        ],
    ) {
        return DashboardAccount {
            state: "authenticated".into(),
            label: Some("Đã đăng nhập".into()),
            source: ok.command.clone(),
            reason: None,
        };
    }
    let label = safe_summary(&text, 120);
    if label.is_empty() {
        DashboardAccount {
            state: "unknown".into(),
            label: None,
            source: ok.command.clone(),
            reason: Some("Không đọc được trạng thái tài khoản.".into()),
        }
    } else {
        DashboardAccount {
            state: "unknown".into(),
            label: Some(label),
            source: ok.command.clone(),
            reason: None,
        }
    }
}

/// Port of `buildDashboardCheck` using `dashboard_status::parse_cli_status`.
fn build_dashboard_check(
    agent: &str,
    installed: bool,
    results: &[quota::CommandProbeResult],
    checked_at: u64,
) -> DashboardCheck {
    let version = results
        .iter()
        .find(|r| r.kind == "version" && r.ok)
        .map(|r| safe_summary(if r.stdout.is_empty() { &r.stderr } else { &r.stdout }, 300))
        .filter(|v| !v.is_empty());
    let parsed = dashboard_status::parse_cli_status(agent, results, redact_sensitive);
    let account = parsed
        .account
        .unwrap_or_else(|| classify_account(agent, results));
    let status = if !installed {
        "unavailable"
    } else if account.state == "unauthenticated" {
        "needs-login"
    } else if agent == "agy" && results.iter().any(|r| r.kind == "status" && !r.ok) {
        "error"
    } else if version.is_some() || account.state == "authenticated" {
        "ready"
    } else if !results.is_empty() && results.iter().all(|r| !r.ok) {
        "error"
    } else {
        "unknown"
    };
    let probes: Vec<DashboardProbeItem> = results
        .iter()
        .map(|r| {
            let mut output: String = redact_sensitive(&format!("{}\n{}", r.stdout, r.stderr))
                .chars()
                .filter(|c| !matches!(*c as u32, 0..=8 | 0x0b..=0x1f | 0x7f))
                .collect();
            while output.contains("\n\n\n") {
                output = output.replace("\n\n\n", "\n\n");
            }
            let count = output.chars().count();
            let output: String = output.chars().skip(count.saturating_sub(8000)).collect();
            DashboardProbeItem {
                command: r.command.clone(),
                ok: r.ok,
                exit_code: r.exit_code,
                summary: safe_summary(if r.stderr.is_empty() { &r.stdout } else { &r.stderr }, 300),
                output: Some(output),
            }
        })
        .collect();
    DashboardCheck {
        checked_at,
        status: status.into(),
        version,
        account,
        quota: parsed.quota,
        credits: parsed.credits,
        details: Some(parsed.details),
        quotas: Some(parsed.quotas),
        plan: parsed.plan,
        current_model: parsed.current_model,
        models: parsed.models,
        quota_windows: parsed.quota_windows,
        key_pools: parsed.key_pools,
        highlights: parsed.highlights,
        probes,
    }
}

fn dashboard_cache_path(service: &TaskService) -> std::path::PathBuf {
    service.paths().data_dir.join("dashboard-checks.json")
}

fn valid_cached_check(check: &Value) -> bool {
    check["checkedAt"].is_number()
        && matches!(check["status"].as_str(), Some("ready" | "needs-login" | "unavailable" | "unknown" | "error"))
        && (check["version"].is_string() || check["version"].is_null())
        && check["account"].is_object() && check["quota"].is_object() && check["credits"].is_object()
        && check["probes"].is_array()
}

fn read_dashboard_checks(service: &TaskService) -> serde_json::Map<String, Value> {
    let saved = std::fs::read_to_string(dashboard_cache_path(service)).ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok());
    let mut checks = serde_json::Map::new();
    if let Some(saved) = saved.filter(|s| s["version"] == 1) {
        for agent in DASHBOARD_AGENTS {
            let check = &saved["checks"][agent];
            if valid_cached_check(check) { checks.insert(agent.into(), check.clone()); }
        }
    }
    checks
}

fn dashboard_tool(service: &TaskService, agent: &str) -> Value {
    let checks = read_dashboard_checks(service);
    let config = service.effective_config();
    dashboard_tool_with_config(&config, agent, &checks)
}

fn dashboard_tool_with_config(
    config: &crate::core::FleetConfig,
    agent: &str,
    checks: &serde_json::Map<String, Value>,
) -> Value {
    let bin = config.agents.get(agent).and_then(|c| c.bin.clone());
    let installed = bin.as_deref().is_some_and(|b| Path::new(b).exists());
    json!({"agent": agent, "title": agent_title(agent), "configuredBin": bin, "installed": installed,
        "lastCheck": checks.get(agent).cloned().unwrap_or(Value::Null), "suggestions": dashboard_suggestions(agent)})
}

fn dashboard_tools(service: &TaskService) -> Value {
    let checks = read_dashboard_checks(service);
    let config = service.effective_config();
    Value::Array(
        DASHBOARD_AGENTS
            .iter()
            .map(|a| dashboard_tool_with_config(&config, a, &checks))
            .collect(),
    )
}

fn perform_dashboard_check(service: &TaskService, agent: &str) -> Result<(), FleetError> {
    let config = service.effective_config();
    let bin = config.agents.get(agent).and_then(|c| c.bin.clone());
    let installed = bin.as_deref().is_some_and(|b| Path::new(b).exists());
    let results = match bin.as_deref() {
        Some(bin) if installed => dashboard_probes(service.paths(), agent, bin),
        _ => Vec::new(),
    };
    let mut check = build_dashboard_check(agent, installed, &results, now_ms());
    if installed {
        if let Some(bin) = bin.as_deref() {
            let enrichment = dashboard_status::enrich_dashboard_status(
                agent,
                service.paths(),
                &config,
                bin,
                &check,
                &results,
                redact_sensitive,
            );
            if let Some(plan) = enrichment.plan {
                check.plan = Some(plan);
            }
            if let Some(current_model) = enrichment.current_model {
                check.current_model = Some(current_model);
            }
            if let Some(models) = enrichment.models {
                check.models = Some(models);
            }
            if let Some(quota_windows) = enrichment.quota_windows {
                check.quota_windows = Some(quota_windows);
            }
            if let Some(key_pools) = enrichment.key_pools {
                check.key_pools = Some(key_pools);
            }
            if let Some(highlights) = enrichment.highlights {
                check.highlights = Some(highlights);
            }
        }
    }
    let check_val = json_value(&check)?;
    let _guard = DASHBOARD_CACHE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut checks = read_dashboard_checks(service);
    checks.insert(agent.into(), check_val);
    let path = dashboard_cache_path(service);
    let temporary = path.with_extension(format!("json.{}.tmp", std::process::id()));
    // A read-only data dir must not break the API.
    if std::fs::write(&temporary, json!({"version":1,"checks":checks}).to_string()).is_ok() {
        let _ = std::fs::rename(&temporary, &path);
    }
    Ok(())
}

/// Top-level object keys in document order; `serde_json::Map` sorts them.
struct OrderedKeys(Vec<String>);

impl<'de> serde::Deserialize<'de> for OrderedKeys {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct KeysVisitor;
        impl<'de> serde::de::Visitor<'de> for KeysVisitor {
            type Value = OrderedKeys;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { f.write_str("an object") }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<OrderedKeys, A::Error> {
                let mut keys = Vec::new();
                while let Some(key) = map.next_key::<String>()? {
                    map.next_value::<serde::de::IgnoredAny>()?;
                    if !keys.contains(&key) { keys.push(key); }
                }
                Ok(OrderedKeys(keys))
            }
        }
        deserializer.deserialize_map(KeysVisitor)
    }
}

/// Validates a dashboard body the way Fastify + `rejectUnknownKeys` do; returns the agent.
fn dashboard_body<'a>(body: &'a Value, raw: &[u8], allowed: &[&str]) -> Result<&'a str, FleetError> {
    let object = body.as_object().ok_or_else(|| FleetError::bad_request("body must be object"))?;
    let keys = serde_json::from_slice::<OrderedKeys>(raw).map(|k| k.0).unwrap_or_else(|_| object.keys().cloned().collect());
    let extra: Vec<&str> = keys.iter().map(String::as_str).filter(|k| !allowed.contains(k)).collect();
    if !extra.is_empty() { return Err(FleetError::bad_request(format!("Unexpected properties: {}", extra.join(", ")))); }
    let agent = object.get("agent").ok_or_else(|| FleetError::bad_request("body must have required property 'agent'"))?;
    let agent = agent.as_str().filter(|a| DASHBOARD_AGENTS.contains(a))
        .ok_or_else(|| FleetError::bad_request("body/agent must be equal to one of the allowed values"))?;
    for field in ["planId", "taskId"] {
        match object.get(field) {
            None => {}
            Some(Value::String(s)) if !s.is_empty() => {}
            Some(Value::String(_)) => return Err(FleetError::bad_request(format!("body/{field} must NOT have fewer than 1 characters"))),
            Some(_) => return Err(FleetError::bad_request(format!("body/{field} must be string"))),
        }
    }
    Ok(agent)
}

fn parse_command_options(
    obj: &serde_json::Map<String, Value>,
) -> Result<(Option<String>, Option<Vec<String>>, Option<Vec<String>>), FleetError> {
    let command_policy = match obj.get("commandPolicy") {
        Some(v) => {
            let s = v.as_str().ok_or_else(|| {
                FleetError::bad_request("body/commandPolicy must be string")
            })?;
            if !matches!(s, "ask" | "check-only" | "auto") {
                return Err(FleetError::bad_request(
                    "body/commandPolicy must be equal to one of the allowed values",
                ));
            }
            Some(s.to_string())
        }
        None => None,
    };
    let allowed_commands = match obj.get("allowedCommands") {
        Some(v) => {
            let arr = v.as_array().ok_or_else(|| {
                FleetError::bad_request("body/allowedCommands must be array")
            })?;
            if arr.len() > 64 {
                return Err(FleetError::bad_request("body/allowedCommands must NOT have more than 64 items"));
            }
            let mut cmds = Vec::with_capacity(arr.len());
            for (idx, item) in arr.iter().enumerate() {
                let s = item.as_str().ok_or_else(|| {
                    FleetError::bad_request(format!("body/allowedCommands/{idx} must be string"))
                })?;
                if s.is_empty() {
                    return Err(FleetError::bad_request(format!("body/allowedCommands/{idx} must NOT have fewer than 1 characters")));
                }
                if s.encode_utf16().count() > 2000 {
                    return Err(FleetError::bad_request(format!("body/allowedCommands/{idx} must NOT have more than 2000 characters")));
                }
                if s.contains(['\r', '\n', '\0']) {
                    return Err(FleetError::bad_request(format!(
                        "body/allowedCommands/{idx} must match pattern \"^[^\\r\\n\\u0000]+$\""
                    )));
                }
                cmds.push(s.to_string());
            }
            Some(cmds)
        }
        None => None,
    };
    let allowed_read_dirs = match obj.get("allowedReadDirs") {
        Some(v) => {
            let arr = v.as_array().ok_or_else(|| {
                FleetError::bad_request("body/allowedReadDirs must be array")
            })?;
            if arr.len() > 64 {
                return Err(FleetError::bad_request("body/allowedReadDirs must NOT have more than 64 items"));
            }
            let mut dirs = Vec::with_capacity(arr.len());
            for (idx, item) in arr.iter().enumerate() {
                let s = item.as_str().ok_or_else(|| {
                    FleetError::bad_request(format!("body/allowedReadDirs/{idx} must be string"))
                })?;
                if s.is_empty() || s.encode_utf16().count() > 2000 || s.contains(['\r', '\n', '\0', '(', ')', '[', ']']) {
                    return Err(FleetError::bad_request("Allowed read directories must be up to 64 nonempty single-line paths"));
                }
                dirs.push(s.to_string());
            }
            Some(dirs)
        }
        None => None,
    };
    Ok((command_policy, allowed_commands, allowed_read_dirs))
}

fn create_terminal(store: &Store, service: &TaskService, terminals: &DashboardTerminals, agent: &str, body: &Value) -> Result<Value, FleetError> {
    let plan_id = body["planId"].as_str();
    let task_id = body["taskId"].as_str();
    let title = agent_title(agent);
    let (cwd, title, plan_id, task_id) = if let Some(task_id) = task_id {
        let task = store.get_task(task_id).map_err(internal_error)?.ok_or_else(|| FleetError::not_found(format!("Task not found: {task_id}")))?;
        if plan_id.is_some_and(|p| p != task.plan_id) { return Err(FleetError::bad_request("Task không thuộc plan đã chọn.")); }
        if matches!(task.status.as_str(), "queued" | "running") {
            return Err(FleetError::conflict(format!("Task {} đang chạy; không mở terminal trùng agent.", task.id)));
        }
        if !Path::new(&task.worktree_path).exists() {
            return Err(FleetError::conflict(format!("Worktree của task {} không còn tồn tại.", task.id)));
        }
        (task.worktree_path, format!("{title} · {}", task.title), Some(task.plan_id), Some(task.id))
    } else if let Some(plan_id) = plan_id {
        let plan = store.get_plan(plan_id).map_err(internal_error)?.ok_or_else(|| FleetError::not_found(format!("Plan not found: {plan_id}")))?;
        if !Path::new(&plan.repo_path).exists() {
            return Err(FleetError::conflict(format!("Repo của plan {} không còn tồn tại.", plan.id)));
        }
        (plan.repo_path, format!("{title} · {}", plan.name), Some(plan.id), None)
    } else {
        (service.paths().terminal_workspace(agent).to_string_lossy().into_owned(), format!("{title} · Workspace"), None, None)
    };
    let bin = service.effective_config().agents.get(agent).and_then(|c| c.bin.clone())
        .filter(|b| Path::new(b).exists())
        .ok_or_else(|| FleetError::agent_unavailable(format!("Agent {agent} chưa có executable.")))?;
    let spec = adapters::get_adapter(agent).interactive(&adapters::InteractiveInput { bin: &bin, cwd: &cwd, session_id: None, model: None });
    let target = PtyTarget { cmd: spec.cmd, args: spec.args, cwd, env: Vec::new() };
    json_value(terminals.create(target, agent, &title, plan_id.as_deref(), task_id.as_deref())?)
}

fn dispatch_request(
    method: &str,
    path: &str,
    segments: &[String],
    query_params: &[(String, String)],
    headers: &[(String, String)],
    body_bytes: &[u8],
    bound_port: u16,
    token: &str,
    instance_id: &str,
    store: &Store,
    service: &Arc<TaskService>,
    server_handle: &ServerHandle,
    dashboard_terminals: &DashboardTerminals,
    connections: &ConnectionRegistry,
    observability: &Observability,
    file_counts: &FileCountsCache,
    stream: &mut TcpStream,
    keep_alive: bool,
) -> Result<bool, FleetError> {
    let segs: Vec<&str> = segments.iter().map(String::as_str).collect();

    if let Some((status, value)) = dispatch_p4(method, &segs, query_params, headers, body_bytes, store, service, dashboard_terminals)? {
        if status == 204 {
            send_response(stream, 204, "No Content", &[], &[], keep_alive)
                .map_err(internal_error)?;
        } else {
            send_json(stream, status, "OK", &value, keep_alive).map_err(internal_error)?;
        }
        return Ok(keep_alive);
    }

    // 1. GET /api/health
    if method == "GET" && path == "/api/health" {
        send_json(
            stream,
            200,
            "OK",
            &json!({"ok": true, "service": "agent-fleet", "instanceId": instance_id}),
            keep_alive,
        )
        .map_err(|e| FleetError::internal(e.to_string()))?;
        return Ok(keep_alive);
    }

    // 2. GET /auth?token=...
    if method == "GET" && segs == ["auth"] {
        let candidate = query_get(query_params, "token").unwrap_or("");
        if !timing_safe_equal(candidate.as_bytes(), token.as_bytes()) {
            send_json(
                stream,
                401,
                "Unauthorized",
                &json!({"error": "unauthorized", "message": "Invalid or missing fleet token"}),
                keep_alive,
            )
            .map_err(|e| FleetError::internal(e.to_string()))?;
            return Ok(keep_alive);
        }
        let cookie_val = format!(
            "fleet_token={}; Path=/; HttpOnly; SameSite=Strict",
            encode_uri_component(token)
        );
        send_response(
            stream,
            302,
            "Found",
            &[("Location", "/"), ("Set-Cookie", &cookie_val)],
            &[],
            keep_alive,
        )
        .map_err(|e| FleetError::internal(e.to_string()))?;
        return Ok(keep_alive);
    }

    // 3. POST /api/shutdown
    if method == "POST" && segs == ["api", "shutdown"] {
        send_json(stream, 202, "Accepted", &json!({"ok": true}), false)
            .map_err(|e| FleetError::internal(e.to_string()))?;
        let handle_clone = server_handle.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(25));
            handle_clone.request_shutdown();
        });
        return Ok(false);
    }

    // 4. GET /api/plans
    if method == "GET" && segs == ["api", "plans"] {
        let plans = store
            .list_plans()
            .map_err(|e| FleetError::internal(e.to_string()))?;
        let val = serde_json::to_value(&plans).map_err(|e| FleetError::internal(e.to_string()))?;
        send_json(stream, 200, "OK", &val, keep_alive)
            .map_err(|e| FleetError::internal(e.to_string()))?;
        return Ok(keep_alive);
    }

    // 5. POST /api/plans
    if method == "POST" && segs == ["api", "plans"] {
        let body: Value = serde_json::from_slice(body_bytes)
            .map_err(|_| FleetError::bad_request("Invalid JSON body"))?;
        let obj = body
            .as_object()
            .ok_or_else(|| FleetError::bad_request("Body must be a JSON object"))?;

        for key in obj.keys() {
            if !matches!(
                key.as_str(),
                "name" | "repoPath" | "baseBranch" | "depsMode"
            ) {
                return Err(FleetError::bad_request(
                    "body must NOT have additional properties",
                ));
            }
        }

        let name = obj
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| FleetError::bad_request("body/name must be string"))?;

        let repo_path = obj
            .get("repoPath")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| FleetError::bad_request("body/repoPath must be string"))?;

        let base_branch = match obj.get("baseBranch") {
            Some(v) => {
                let s = v
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| FleetError::bad_request("body/baseBranch must be string"))?;
                Some(s.to_string())
            }
            None => None,
        };

        let deps_mode = match obj.get("depsMode") {
            Some(v) => {
                let s = v
                    .as_str()
                    .ok_or_else(|| FleetError::bad_request("body/depsMode must be string"))?;
                if !matches!(s, "link" | "copy" | "install" | "none") {
                    return Err(FleetError::bad_request(
                        "body/depsMode must be equal to one of the allowed values",
                    ));
                }
                Some(s.to_string())
            }
            None => None,
        };

        let plan =
            service.create_plan(name, repo_path, base_branch.as_deref(), deps_mode.as_deref())?;
        let val = serde_json::to_value(&plan).map_err(|e| FleetError::internal(e.to_string()))?;
        send_json(stream, 200, "OK", &val, keep_alive)
            .map_err(|e| FleetError::internal(e.to_string()))?;
        return Ok(keep_alive);
    }

    // 6. GET /api/tasks/file-counts (IMPORTANT: static route wins over /api/tasks/:id)
    if method == "GET" && segs == ["api", "tasks", "file-counts"] {
        let resp = file_counts.collect(store)?;
        let val = serde_json::to_value(&resp).map_err(|e| FleetError::internal(e.to_string()))?;
        send_json(stream, 200, "OK", &val, keep_alive)
            .map_err(|e| FleetError::internal(e.to_string()))?;
        return Ok(keep_alive);
    }

    // 7. GET /api/tasks
    if method == "GET" && segs == ["api", "tasks"] {
        let plan_id = match query_get(query_params, "planId") {
            Some(p) => {
                if p.trim().is_empty() {
                    return Err(FleetError::bad_request(
                        "querystring/planId must NOT have fewer than 1 characters",
                    ));
                }
                Some(p.trim())
            }
            None => None,
        };
        let status = match query_get(query_params, "status") {
            Some(s) => {
                if !matches!(
                    s,
                    "queued"
                        | "running"
                        | "review"
                        | "done"
                        | "failed"
                        | "timeout"
                        | "quota"
                        | "interrupted"
                        | "taken_over"
                        | "merged"
                        | "discarded"
                ) {
                    return Err(FleetError::bad_request(
                        "querystring/status must be equal to one of the allowed values",
                    ));
                }
                Some(s)
            }
            None => None,
        };
        let tasks = store
            .list_tasks(plan_id, status)
            .map_err(|e| FleetError::internal(e.to_string()))?;
        let val = serde_json::to_value(&tasks).map_err(|e| FleetError::internal(e.to_string()))?;
        send_json(stream, 200, "OK", &val, keep_alive)
            .map_err(|e| FleetError::internal(e.to_string()))?;
        return Ok(keep_alive);
    }

    // 8. POST /api/tasks
    if method == "POST" && segs == ["api", "tasks"] {
        let body: Value = serde_json::from_slice(body_bytes)
            .map_err(|_| FleetError::bad_request("Invalid JSON body"))?;
        let obj = body
            .as_object()
            .ok_or_else(|| FleetError::bad_request("Body must be a JSON object"))?;

        for key in obj.keys() {
            if !matches!(
                key.as_str(),
                "planId"
                    | "agent"
                    | "title"
                    | "brief"
                    | "checkCmd"
                    | "model"
                    | "reasoningEffort"
                    | "depsMode"
                    | "timeoutMin"
                    | "retryOnQuota"
                    | "commandPolicy"
                    | "allowedCommands"
                    | "allowedReadDirs"
            ) {
                return Err(FleetError::bad_request(
                    "body must NOT have additional properties",
                ));
            }
        }

        // Pre-validation: model must be JSON string if present
        let model = match obj.get("model") {
            Some(v) => {
                if !v.is_string() {
                    return Err(FleetError::bad_request("Invalid model id"));
                }
                let s = v.as_str().unwrap();
                if s.is_empty() || s.len() > 200 {
                    return Err(FleetError::bad_request("Invalid model id"));
                }
                Some(s.to_string())
            }
            None => None,
        };

        // reasoningEffort
        let reasoning_effort = match obj.get("reasoningEffort") {
            Some(v) => {
                if v.is_null() {
                    Some(None)
                } else if let Some(s) = v.as_str() {
                    if !matches!(
                        s,
                        "off"
                            | "none"
                            | "minimal"
                            | "low"
                            | "medium"
                            | "high"
                            | "xhigh"
                            | "max"
                            | "ultra"
                    ) {
                        return Err(FleetError::bad_request(
                            "body/reasoningEffort must be equal to one of the allowed values, body/reasoningEffort must be null, body/reasoningEffort must match a schema in anyOf",
                        ));
                    }
                    Some(Some(s.to_string()))
                } else {
                    return Err(FleetError::bad_request(
                        "body/reasoningEffort must be equal to one of the allowed values, body/reasoningEffort must be null, body/reasoningEffort must match a schema in anyOf",
                    ));
                }
            }
            None => None,
        };

        let plan_id = obj
            .get("planId")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| FleetError::bad_request("body/planId must be string"))?;

        let agent = obj
            .get("agent")
            .and_then(|v| v.as_str())
            .ok_or_else(|| FleetError::bad_request("body/agent must be string"))?;
        if !matches!(
            agent,
            "codex" | "qodercli" | "agy" | "opencode" | "dsh" | "fake"
        ) {
            return Err(FleetError::bad_request(
                "body/agent must be equal to one of the allowed values",
            ));
        }

        let title = obj
            .get("title")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                FleetError::bad_request("body/title must NOT have fewer than 1 characters")
            })?;

        let brief = obj
            .get("brief")
            .and_then(|v| v.as_str())
            .ok_or_else(|| FleetError::bad_request("body/brief must be string"))?;

        let check_cmd = match obj.get("checkCmd") {
            Some(v) if v.is_null() => None,
            Some(v) => v.as_str().map(|s| s.to_string()),
            None => None,
        };

        let deps_mode = match obj.get("depsMode") {
            Some(v) => {
                let s = v
                    .as_str()
                    .ok_or_else(|| FleetError::bad_request("body/depsMode must be string"))?;
                if !matches!(s, "link" | "copy" | "install" | "none") {
                    return Err(FleetError::bad_request(
                        "body/depsMode must be equal to one of the allowed values",
                    ));
                }
                Some(s.to_string())
            }
            None => None,
        };

        let timeout_min = match obj.get("timeoutMin") {
            Some(v) if v.is_null() => Some(None),
            Some(v) => match v.as_f64() {
                Some(num) if num > 0.0 && num <= 1440.0 && num.is_finite() => Some(Some(num)),
                _ => {
                    return Err(FleetError::bad_request(
                        "Invalid timeout: must be a positive number up to 1440 minutes",
                    ));
                }
            },
            None => None,
        };

        let retry_on_quota = match obj.get("retryOnQuota") {
            Some(v) => {
                let b = v.as_bool().ok_or_else(|| {
                    FleetError::bad_request("body/retryOnQuota must be boolean")
                })?;
                Some(b)
            }
            None => None,
        };

        let (command_policy, allowed_commands, allowed_read_dirs) = parse_command_options(obj)?;

        let opts = RunTaskOptions {
            plan_id: plan_id.to_string(),
            agent: agent.to_string(),
            title: title.to_string(),
            brief: brief.to_string(),
            check_cmd,
            model,
            reasoning_effort,
            deps_mode,
            timeout_min,
            retry_on_quota,
            command_policy,
            allowed_commands,
            allowed_read_dirs,
        };

        let task_val = service.run(opts)?;
        send_json(stream, 200, "OK", &task_val, keep_alive)
            .map_err(|e| FleetError::internal(e.to_string()))?;
        return Ok(keep_alive);
    }

    // 9. GET /api/tasks/:id/summary
    if method == "GET" && segs.len() == 4 && segs[0] == "api" && segs[1] == "tasks" && segs[3] == "summary" {
        let id = segs[2];
        let task = store
            .get_task(id)
            .map_err(|e| FleetError::internal(e.to_string()))?
            .ok_or_else(|| FleetError::not_found(format!("Task not found: {id}")))?;
        send_json(stream, 200, "OK", &json!({"task": task}), keep_alive)
            .map_err(|e| FleetError::internal(e.to_string()))?;
        return Ok(keep_alive);
    }

    // 10. GET /api/tasks/:id/runs
    if method == "GET" && segs.len() == 4 && segs[0] == "api" && segs[1] == "tasks" && segs[3] == "runs" {
        let id = segs[2];
        let _task = store
            .get_task(id)
            .map_err(|e| FleetError::internal(e.to_string()))?
            .ok_or_else(|| FleetError::not_found(format!("Task not found: {id}")))?;
        let runs = store
            .list_runs(Some(id), None)
            .map_err(|e| FleetError::internal(e.to_string()))?;
        let val = serde_json::to_value(&runs).map_err(|e| FleetError::internal(e.to_string()))?;
        send_json(stream, 200, "OK", &val, keep_alive)
            .map_err(|e| FleetError::internal(e.to_string()))?;
        return Ok(keep_alive);
    }

    // 11. GET /api/tasks/:id/diff
    if method == "GET" && segs.len() == 4 && segs[0] == "api" && segs[1] == "tasks" && segs[3] == "diff" {
        let id = segs[2];
        let task = store
            .get_task(id)
            .map_err(|e| FleetError::internal(e.to_string()))?
            .ok_or_else(|| FleetError::not_found(format!("Task not found: {id}")))?;
        if task.status == "merged" || task.status == "discarded" {
            let val = json!({
                "files": task.files_snapshot.unwrap_or_default(),
                "patch": ""
            });
            send_json(stream, 200, "OK", &val, keep_alive)
                .map_err(|e| FleetError::internal(e.to_string()))?;
            return Ok(keep_alive);
        }
        let diff_resp = service.diff(id)?;
        let val = serde_json::to_value(&diff_resp).map_err(|e| FleetError::internal(e.to_string()))?;
        send_json(stream, 200, "OK", &val, keep_alive)
            .map_err(|e| FleetError::internal(e.to_string()))?;
        return Ok(keep_alive);
    }

    // 12. POST /api/tasks/:id/retry and POST /api/tasks/:id/continue
    if method == "POST" && segs.len() == 4 && segs[0] == "api" && segs[1] == "tasks" && (segs[3] == "retry" || segs[3] == "continue") {
        let id = segs[2];
        let is_continue = segs[3] == "continue";
        let body: Value = serde_json::from_slice(body_bytes)
            .map_err(|_| FleetError::bad_request("Invalid JSON body"))?;
        let obj = body
            .as_object()
            .ok_or_else(|| FleetError::bad_request("Body must be a JSON object"))?;

        for key in obj.keys() {
            if !matches!(
                key.as_str(),
                "agent"
                    | "note"
                    | "model"
                    | "reasoningEffort"
                    | "resumeSession"
                    | "timeoutMin"
                    | "retryOnQuota"
                    | "commandPolicy"
                    | "allowedCommands"
                    | "allowedReadDirs"
            ) {
                return Err(FleetError::bad_request(
                    "body must NOT have additional properties",
                ));
            }
        }

        let note = obj
            .get("note")
            .and_then(|v| v.as_str())
            .ok_or_else(|| FleetError::bad_request("body/note must be string"))?;

        let agent = obj
            .get("agent")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        let model = match obj.get("model") {
            Some(v) => {
                if !v.is_string() {
                    return Err(FleetError::bad_request("Invalid model id"));
                }
                let s = v.as_str().unwrap();
                if s.is_empty() || s.len() > 200 {
                    return Err(FleetError::bad_request("Invalid model id"));
                }
                Some(s.to_string())
            }
            None => None,
        };

        let reasoning_effort = match obj.get("reasoningEffort") {
            Some(v) => {
                if v.is_null() {
                    Some(None)
                } else if let Some(s) = v.as_str() {
                    if !matches!(
                        s,
                        "off"
                            | "none"
                            | "minimal"
                            | "low"
                            | "medium"
                            | "high"
                            | "xhigh"
                            | "max"
                            | "ultra"
                    ) {
                        return Err(FleetError::bad_request(
                            "body/reasoningEffort must be equal to one of the allowed values, body/reasoningEffort must be null, body/reasoningEffort must match a schema in anyOf",
                        ));
                    }
                    Some(Some(s.to_string()))
                } else {
                    return Err(FleetError::bad_request(
                        "body/reasoningEffort must be equal to one of the allowed values, body/reasoningEffort must be null, body/reasoningEffort must match a schema in anyOf",
                    ));
                }
            }
            None => None,
        };

        let resume_session = match obj.get("resumeSession") {
            Some(v) => {
                let b = v.as_bool().ok_or_else(|| {
                    FleetError::bad_request("body/resumeSession must be boolean")
                })?;
                Some(b)
            }
            None => {
                if is_continue {
                    Some(true)
                } else {
                    None
                }
            }
        };

        let timeout_min = match obj.get("timeoutMin") {
            Some(v) if v.is_null() => Some(None),
            Some(v) => match v.as_f64() {
                Some(num) if num > 0.0 && num <= 1440.0 && num.is_finite() => Some(Some(num)),
                _ => {
                    return Err(FleetError::bad_request(
                        "Invalid timeout: must be a positive number up to 1440 minutes",
                    ));
                }
            },
            None => None,
        };

        let retry_on_quota = match obj.get("retryOnQuota") {
            Some(v) => {
                let b = v.as_bool().ok_or_else(|| {
                    FleetError::bad_request("body/retryOnQuota must be boolean")
                })?;
                Some(b)
            }
            None => None,
        };

        let (command_policy, allowed_commands, allowed_read_dirs) = parse_command_options(obj)?;

        let opts = RetryTaskOptions {
            agent,
            note: note.to_string(),
            resume_session,
            model,
            reasoning_effort,
            timeout_min,
            retry_on_quota,
            command_policy,
            allowed_commands,
            allowed_read_dirs,
        };

        let run_val = service.retry(id, opts)?;
        send_json(stream, 200, "OK", &run_val, keep_alive)
            .map_err(|e| FleetError::internal(e.to_string()))?;
        return Ok(keep_alive);
    }

    // 13. POST /api/tasks/:id/{stop,takeover,done,discard}
    if method == "POST" && segs.len() == 4 && segs[0] == "api" && segs[1] == "tasks" {
        let id = segs[2];
        match segs[3] {
            "stop" => {
                service.stop(id)?;
                send_response(stream, 204, "No Content", &[], &[], keep_alive)
                    .map_err(|e| FleetError::internal(e.to_string()))?;
                return Ok(keep_alive);
            }
            "takeover" => {
                service.take_over(id)?;
                send_response(stream, 204, "No Content", &[], &[], keep_alive)
                    .map_err(|e| FleetError::internal(e.to_string()))?;
                return Ok(keep_alive);
            }
            "done" => {
                service.mark_done(id)?;
                send_response(stream, 204, "No Content", &[], &[], keep_alive)
                    .map_err(|e| FleetError::internal(e.to_string()))?;
                return Ok(keep_alive);
            }
            "discard" => {
                service.discard(id)?;
                send_response(stream, 204, "No Content", &[], &[], keep_alive)
                    .map_err(|e| FleetError::internal(e.to_string()))?;
                return Ok(keep_alive);
            }
            _ => {}
        }
    }

    // 14. POST /api/tasks/:id/merge
    if method == "POST" && segs.len() == 4 && segs[0] == "api" && segs[1] == "tasks" && segs[3] == "merge" {
        let id = segs[2];
        let mut force = false;
        let mut allow_dirty_unrelated = false;

        if !body_bytes.is_empty() {
            if let Ok(body) = serde_json::from_slice::<Value>(body_bytes) {
                if let Some(obj) = body.as_object() {
                    if let Some(f) = obj.get("force") {
                        if !f.is_boolean() {
                            return Err(FleetError::bad_request("Invalid force flag"));
                        }
                        force = f.as_bool().unwrap_or(false);
                    }
                    if let Some(a) = obj.get("allowDirtyUnrelated") {
                        if !a.is_boolean() {
                            return Err(FleetError::bad_request("Invalid allowDirtyUnrelated flag"));
                        }
                        allow_dirty_unrelated = a.as_bool().unwrap_or(false);
                    }
                }
            }
        }

        let merge_res = service.merge(id, force, allow_dirty_unrelated)?;
        let val = serde_json::to_value(&merge_res).map_err(|e| FleetError::internal(e.to_string()))?;
        send_json(stream, 200, "OK", &val, keep_alive)
            .map_err(|e| FleetError::internal(e.to_string()))?;
        return Ok(keep_alive);
    }

    // 15. GET /api/tasks/:id/model-usage
    if method == "GET" && segs.len() == 4 && segs[0] == "api" && segs[1] == "tasks" && segs[3] == "model-usage" {
        let id = segs[2];
        let _task = store
            .get_task(id)
            .map_err(|e| FleetError::internal(e.to_string()))?
            .ok_or_else(|| FleetError::not_found(format!("Task not found: {id}")))?;
        let usage = store
            .list_model_usage(Some(id), None)
            .map_err(|e| FleetError::internal(e.to_string()))?;
        let val = serde_json::to_value(&usage).map_err(|e| FleetError::internal(e.to_string()))?;
        send_json(stream, 200, "OK", &val, keep_alive)
            .map_err(|e| FleetError::internal(e.to_string()))?;
        return Ok(keep_alive);
    }

    // 17. GET /api/tasks/:id
    if method == "GET" && segs.len() == 3 && segs[0] == "api" && segs[1] == "tasks" {
        let id = segs[2];
        let res = service.result(id)?;
        let val = serde_json::to_value(&res).map_err(|e| FleetError::internal(e.to_string()))?;
        send_json(stream, 200, "OK", &val, keep_alive)
            .map_err(|e| FleetError::internal(e.to_string()))?;
        return Ok(keep_alive);
    }

    // 18. GET /api/runs
    if method == "GET" && segs == ["api", "runs"] {
        let runs = store
            .list_runs(None, None)
            .map_err(|e| FleetError::internal(e.to_string()))?;
        let val = serde_json::to_value(&runs).map_err(|e| FleetError::internal(e.to_string()))?;
        send_json(stream, 200, "OK", &val, keep_alive)
            .map_err(|e| FleetError::internal(e.to_string()))?;
        return Ok(keep_alive);
    }

    // 19. GET /api/runs/:id/events
    if method == "GET" && segs.len() == 4 && segs[0] == "api" && segs[1] == "runs" && segs[3] == "events" {
        let id = segs[2];
        let _run = store
            .get_run(id)
            .map_err(|e| FleetError::internal(e.to_string()))?
            .ok_or_else(|| FleetError::not_found(format!("Run not found: {id}")))?;

        let after_seq = match query_get(query_params, "afterSeq") {
            Some(s) => match s.parse::<u64>() {
                Ok(n) => Some(n),
                Err(_) => {
                    return Err(FleetError::bad_request("querystring/afterSeq must be integer"));
                }
            },
            None => None,
        };

        let tail = match query_get(query_params, "tail") {
            Some(s) => match s.parse::<u64>() {
                Ok(n) => Some(n),
                Err(_) => {
                    return Err(FleetError::bad_request("querystring/tail must be integer"));
                }
            },
            None => None,
        };

        let events = store
            .read_events(id, after_seq, tail.map(|t| t as usize))
            .map_err(|e| FleetError::internal(e.to_string()))?;
        let val = serde_json::to_value(&events).map_err(|e| FleetError::internal(e.to_string()))?;
        send_json(stream, 200, "OK", &val, keep_alive)
            .map_err(|e| FleetError::internal(e.to_string()))?;
        return Ok(keep_alive);
    }

    // 20. POST /api/wait
    if method == "POST" && segs == ["api", "wait"] {
        let body: Value = serde_json::from_slice(body_bytes)
            .map_err(|_| FleetError::bad_request("Invalid JSON body"))?;
        let obj = body
            .as_object()
            .ok_or_else(|| FleetError::bad_request("Body must be a JSON object"))?;

        let ids_val = obj
            .get("ids")
            .and_then(|v| v.as_array())
            .ok_or_else(|| FleetError::bad_request("body/ids must be array"))?;
        if ids_val.is_empty() {
            return Err(FleetError::bad_request(
                "body/ids must NOT have fewer than 1 items",
            ));
        }
        let mut ids = Vec::new();
        for item in ids_val {
            let s = item.as_str().map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| {
                FleetError::bad_request("body/ids items must NOT have fewer than 1 characters")
            })?;
            ids.push(s.to_string());
        }

        let timeout_ms = match obj.get("timeoutMs") {
            Some(v) => match v.as_i64() {
                Some(n) if n >= 0 && n <= 2_147_483_647 => n as u64,
                _ => return Err(FleetError::bad_request("body/timeoutMs must be integer")),
            },
            None => return Err(FleetError::bad_request("body/timeoutMs must be integer")),
        };

        let any = obj.get("any").and_then(|v| v.as_bool()).unwrap_or(false);

        let results = service.wait(&ids, timeout_ms, any)?;
        let val = serde_json::to_value(&results).map_err(|e| FleetError::internal(e.to_string()))?;
        send_json(stream, 200, "OK", &val, keep_alive)
            .map_err(|e| FleetError::internal(e.to_string()))?;
        return Ok(keep_alive);
    }

    // 21. GET /api/model-usage
    if method == "GET" && segs == ["api", "model-usage"] {
        let task_ids_raw = query_get(query_params, "taskIds")
            .ok_or_else(|| FleetError::bad_request("taskIds must not be empty"))?;
        let mut ids = Vec::new();
        for id in task_ids_raw.split(',') {
            let trimmed = id.trim();
            if !trimmed.is_empty() && !ids.contains(&trimmed.to_string()) {
                ids.push(trimmed.to_string());
            }
        }
        if ids.is_empty() {
            return Err(FleetError::bad_request("taskIds must not be empty"));
        }
        for id in &ids {
            let _task = store
                .get_task(id)
                .map_err(|e| FleetError::internal(e.to_string()))?
                .ok_or_else(|| FleetError::not_found(format!("Task not found: {id}")))?;
        }
        let summaries = store
            .summarize_task_usage(&ids)
            .map_err(|e| FleetError::internal(e.to_string()))?;
        let val = serde_json::to_value(&summaries).map_err(|e| FleetError::internal(e.to_string()))?;
        send_json(stream, 200, "OK", &val, keep_alive)
            .map_err(|e| FleetError::internal(e.to_string()))?;
        return Ok(keep_alive);
    }

    // 22. GET /api/agents
    if method == "GET" && segs == ["api", "agents"] {
        let agents = service.list_agents();
        let val = serde_json::to_value(&agents).map_err(|e| FleetError::internal(e.to_string()))?;
        send_json(stream, 200, "OK", &val, keep_alive)
            .map_err(|e| FleetError::internal(e.to_string()))?;
        return Ok(keep_alive);
    }

    // 23. POST /api/repositories/validate
    if method == "POST" && segs == ["api", "repositories", "validate"] {
        let body: Value = serde_json::from_slice(body_bytes)
            .map_err(|_| FleetError::bad_request("Invalid JSON body"))?;
        let obj = body
            .as_object()
            .ok_or_else(|| FleetError::bad_request("Body must be a JSON object"))?;
        if obj.keys().any(|k| k != "repoPath") {
            return Err(FleetError::bad_request(
                "body must NOT have additional properties",
            ));
        }
        let repo_path = match obj.get("repoPath") {
            None => {
                return Err(FleetError::bad_request(
                    "body must have required property 'repoPath'",
                ));
            }
            Some(Value::String(s)) => s,
            Some(_) => return Err(FleetError::bad_request("body/repoPath must be string")),
        };
        let len = repo_path.encode_utf16().count();
        if len == 0 {
            return Err(FleetError::bad_request(
                "body/repoPath must NOT have fewer than 1 characters",
            ));
        }
        if len > 32_767 {
            return Err(FleetError::bad_request(
                "body/repoPath must NOT have more than 32767 characters",
            ));
        }
        let val = json_value(worktree::validate_repository(repo_path))?;
        send_json(stream, 200, "OK", &val, keep_alive).map_err(internal_error)?;
        return Ok(keep_alive);
    }

    // 24. GET /api/connections
    if method == "GET" && segs == ["api", "connections"] {
        let val = json_value(connections.list())?;
        send_json(stream, 200, "OK", &val, keep_alive).map_err(internal_error)?;
        return Ok(keep_alive);
    }

    // 24a. GET /api/connections/history
    if method == "GET" && segs == ["api", "connections", "history"] {
        if query_params.iter().any(|(k, _)| k != "limit") {
            return Err(FleetError::bad_request(
                "querystring must NOT have additional properties",
            ));
        }
        let limit = match query_get(query_params, "limit") {
            Some(v) => {
                let n = v.parse::<usize>().map_err(|_| {
                    FleetError::bad_request("querystring/limit must be a valid positive integer")
                })?;
                if !(1..=200).contains(&n) {
                    return Err(FleetError::bad_request(
                        "querystring/limit must be between 1 and 200",
                    ));
                }
                Some(n)
            }
            None => None,
        };
        let val = json_value(connections.history(limit))?;
        send_json(stream, 200, "OK", &val, keep_alive).map_err(internal_error)?;
        return Ok(keep_alive);
    }

    // 24b. DELETE /api/connections/history
    if method == "DELETE" && segs == ["api", "connections", "history"] {
        if !query_params.is_empty() {
            return Err(FleetError::bad_request(
                "querystring must NOT have additional properties",
            ));
        }
        connections.clear_history();
        let val = json!({ "ok": true });
        send_json(stream, 200, "OK", &val, keep_alive).map_err(internal_error)?;
        return Ok(keep_alive);
    }

    // 25. GET /api/leader-guide
    if method == "GET" && segs == ["api", "leader-guide"] {
        let guide = observability::leader_guide(service.paths(), bound_port, instance_id);
        let val = json_value(guide)?;
        send_json_with_headers(
            stream,
            200,
            "OK",
            &[("Cache-Control", "no-store")],
            &val,
            keep_alive,
        )
        .map_err(internal_error)?;
        return Ok(keep_alive);
    }

    // 26. GET /api/observability
    if method == "GET" && segs == ["api", "observability"] {
        if query_params.iter().any(|(k, _)| k != "planId") {
            return Err(FleetError::bad_request(
                "querystring must NOT have additional properties",
            ));
        }
        let plan_id = match query_get(query_params, "planId") {
            Some(p) => {
                if p.is_empty() {
                    return Err(FleetError::bad_request(
                        "querystring/planId must NOT have fewer than 1 characters",
                    ));
                }
                if store.get_plan(p).map_err(internal_error)?.is_none() {
                    return Err(FleetError::not_found(format!("Plan not found: {p}")));
                }
                Some(p)
            }
            None => None,
        };
        observability.start();
        let snapshot = observability.snapshot(plan_id).map_err(internal_error)?;
        let val = json_value(snapshot)?;
        send_json(stream, 200, "OK", &val, keep_alive).map_err(internal_error)?;
        return Ok(keep_alive);
    }

    // 27. GET /api/stats
    if method == "GET" && segs == ["api", "stats"] {
        if query_params
            .iter()
            .any(|(k, _)| !matches!(k.as_str(), "repo" | "sinceDays"))
        {
            return Err(FleetError::bad_request(
                "querystring must NOT have additional properties",
            ));
        }
        let repo = query_get(query_params, "repo");
        let since_ms = match query_get(query_params, "sinceDays") {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err(FleetError::bad_request(
                        "querystring/sinceDays must be number",
                    ));
                }
                let days = trimmed
                    .parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite() && *n >= 0.0)
                    .ok_or_else(|| FleetError::bad_request("querystring/sinceDays must be >= 0"))?;
                let now = now_ms();
                let delta = days * 86_400_000.0;
                if delta >= now as f64 {
                    Some(0)
                } else {
                    Some(now.saturating_sub(delta.round() as u64))
                }
            }
            None => None,
        };
        let tasks = store.list_tasks(None, None).map_err(internal_error)?;
        let runs = store.list_runs(None, None).map_err(internal_error)?;
        let plans = store.list_plans().map_err(internal_error)?;
        let stats = observability::compute_stats(&tasks, &runs, &plans, repo, since_ms);
        let val = json_value(stats)?;
        send_json(stream, 200, "OK", &val, keep_alive).map_err(internal_error)?;
        return Ok(keep_alive);
    }

    // Route not found
    send_json(
        stream,
        404,
        "Not Found",
        &json!({"error": "not_found", "message": "Route not found"}),
        keep_alive,
    )
    .map_err(|e| FleetError::internal(e.to_string()))?;
    Ok(keep_alive)
}

// ---------------------------------------------------------------------------
// File Counts Logic (parity with server/file-counts.ts)
// ---------------------------------------------------------------------------

const FILE_COUNTS_RUNNING_TTL_MS: u64 = 10_000;
const FILE_COUNTS_SETTLED_TTL_MS: u64 = 300_000;
const FILE_COUNTS_WORKERS: usize = 4;

struct CachedFileCount {
    key: String,
    count: Option<TaskFileCount>,
    expires_at: u64,
}

/// Concurrent, TTL-cached file-count collector backing `GET /api/tasks/file-counts`.
#[derive(Default)]
pub struct FileCountsCache {
    entries: Mutex<HashMap<String, CachedFileCount>>,
    // Serializes cold sweeps so concurrent requests share cached results instead of duplicating git spawns.
    collect_lock: Mutex<()>,
}

fn summarize_diff_files(files: &[DiffFile], source: &str, at: u64) -> TaskFileCount {
    let mut binary = 0u64;
    let mut added = 0u64;
    let mut removed = 0u64;
    for f in files {
        if f.binary.unwrap_or(false) {
            binary += 1;
        } else {
            added += f.added;
            removed += f.removed;
        }
    }
    TaskFileCount {
        files: files.len() as u64,
        binary,
        added,
        removed,
        at,
        source: source.to_string(),
    }
}

fn ttl_for_status(status: &str) -> u64 {
    if matches!(status, "running" | "queued" | "taken_over") {
        FILE_COUNTS_RUNNING_TTL_MS
    } else {
        FILE_COUNTS_SETTLED_TTL_MS
    }
}

impl FileCountsCache {
    /// Collect per-task file counts, reusing TTL-cached entries and running stale worktree diffs concurrently.
    pub fn collect(&self, store: &Store) -> Result<TaskFileCountsResponse, FleetError> {
        let _collect_guard = self
            .collect_lock
            .lock()
            .map_err(|e| FleetError::internal(format!("file-counts lock poisoned: {e}")))?;

        let tasks = store.list_tasks(None, None).map_err(internal_error)?;
        let plans = store.list_plans().map_err(internal_error)?;
        let plan_branches: HashMap<String, String> = plans
            .into_iter()
            .map(|p| (p.id, p.base_branch))
            .collect();

        let runs = store.list_runs(None, None).map_err(internal_error)?;
        // `list_runs(None, None)` orders by `rowid ASC`, so `(run.attempt, idx)` matches `latest_run`.
        let mut latest_run_ranks: HashMap<String, (u64, usize, String)> = HashMap::new();
        for (idx, run) in runs.into_iter().enumerate() {
            let rank = (run.attempt, idx);
            match latest_run_ranks.get(&run.task_id) {
                Some((best_attempt, best_idx, _)) if rank <= (*best_attempt, *best_idx) => {}
                _ => {
                    latest_run_ranks.insert(run.task_id, (rank.0, rank.1, run.id));
                }
            }
        }
        let latest_runs: HashMap<String, String> = latest_run_ranks
            .into_iter()
            .map(|(task_id, (_, _, run_id))| (task_id, run_id))
            .collect();

        let mut counts = HashMap::new();
        let mut pending: Vec<(String, String, String, PathBuf, String)> = Vec::new();
        let mut pending_updates: Vec<(String, CachedFileCount)> = Vec::new();
        let task_ids: HashSet<String> = tasks.iter().map(|t| t.id.clone()).collect();
        let now = now_ms();

        {
            let entries = self
                .entries
                .lock()
                .map_err(|e| FleetError::internal(format!("file-counts entries poisoned: {e}")))?;

            for task in &tasks {
                if task.status == "merged" || task.status == "discarded" {
                    if let Some(ref files) = task.files_snapshot {
                        let at = task.files_snapshot_at.or(task.finished_at).unwrap_or(0);
                        counts.insert(task.id.clone(), summarize_diff_files(files, "snapshot", at));
                    }
                } else if let Some(base_branch) = plan_branches.get(&task.plan_id) {
                    let latest_run_id = latest_runs.get(&task.id).map(String::as_str).unwrap_or("");
                    let key = format!(
                        "{}:{}:{}",
                        task.status,
                        latest_run_id,
                        task.finished_at.unwrap_or(0)
                    );
                    if let Some(cached) = entries.get(&task.id) {
                        if cached.key == key && now < cached.expires_at {
                            if let Some(ref count) = cached.count {
                                counts.insert(task.id.clone(), count.clone());
                            }
                            continue;
                        }
                    }
                    let worktree_path = PathBuf::from(&task.worktree_path);
                    if worktree_path.exists() {
                        pending.push((
                            task.id.clone(),
                            task.status.clone(),
                            key,
                            worktree_path,
                            base_branch.clone(),
                        ));
                    } else {
                        let ttl = ttl_for_status(&task.status);
                        pending_updates.push((
                            task.id.clone(),
                            CachedFileCount {
                                key,
                                count: None,
                                expires_at: now + ttl,
                            },
                        ));
                    }
                }
            }
        }

        if !pending.is_empty() {
            let worker_count = pending.len().min(FILE_COUNTS_WORKERS);
            let queue = Mutex::new(VecDeque::from(pending));
            let computed: Mutex<Vec<(String, CachedFileCount)>> = Mutex::new(Vec::new());

            std::thread::scope(|s| {
                for _ in 0..worker_count {
                    s.spawn(|| loop {
                        let item = {
                            let mut q = queue.lock().unwrap();
                            q.pop_front()
                        };
                        let Some((task_id, status, key, wt, base)) = item else {
                            break;
                        };
                        let diff_res = worktree::diff_worktree_counts(&wt, &base);
                        let done_at = now_ms();
                        let ttl = ttl_for_status(&status);
                        let count = diff_res
                            .ok()
                            .map(|files| summarize_diff_files(&files, "live", done_at));
                        computed.lock().unwrap().push((
                            task_id,
                            CachedFileCount {
                                key,
                                count,
                                expires_at: done_at + ttl,
                            },
                        ));
                    });
                }
            });

            for (task_id, entry) in computed.into_inner().unwrap() {
                if let Some(ref count) = entry.count {
                    counts.insert(task_id.clone(), count.clone());
                }
                pending_updates.push((task_id, entry));
            }
        }

        {
            let mut entries = self
                .entries
                .lock()
                .map_err(|e| FleetError::internal(format!("file-counts entries poisoned: {e}")))?;
            for (task_id, entry) in pending_updates {
                entries.insert(task_id, entry);
            }
            entries.retain(|id, _| task_ids.contains(id));
        }

        Ok(TaskFileCountsResponse { counts })
    }
}

fn encode_uri_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => {
                use std::fmt::Write;
                let _ = write!(&mut out, "%{b:02X}");
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Unit / Integration Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::path::PathBuf;
    use std::sync::atomic::AtomicU64;
    use crate::protocol::BusMsg;

    static TEST_PORT_COUNTER: AtomicU64 = AtomicU64::new(100);

    struct TestFixture {
        server: Arc<HttpServer>,
        port: u16,
        token: String,
        #[allow(dead_code)]
        store: Arc<Store>,
        #[allow(dead_code)]
        service: Arc<TaskService>,
        bus: CoreBus,
        _temp_dir: PathBuf,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    impl TestFixture {
        fn seed_run(&self, agent: &str, model: &str) -> (crate::protocol::Task, crate::protocol::Run) {
            use crate::core::store::{CreatePlanInput, CreateTaskInput, CreateRunInput, RunPatch, TaskPatch};
            let plan = self.store.create_plan(CreatePlanInput {
                name: "P4 integration".into(), repo_path: self._temp_dir.to_string_lossy().into_owned(),
                base_branch: "main".into(), deps_mode: None,
            }).unwrap();
            let task = self.store.create_task(CreateTaskInput {
                id: None, plan_id: plan.id, agent: agent.into(), title: "P4 task".into(),
                branch: "p4-test".into(), worktree_path: self._temp_dir.to_string_lossy().into_owned(),
                check_cmd: None, deps_mode: None, timeout_min: None,
            }).unwrap();
            let run = self.store.create_run(CreateRunInput {
                task_id: task.id.clone(), agent: agent.into(), brief: "P4".into(), model: Some(model.into()),
                note: None, command_policy: None, allowed_commands: None, session_id: None,
                reasoning_effort: None, allowed_read_dirs: None, timeout_min: None, retry_on_quota: None,
            }).unwrap();
            let run = self.store.update_run(&run.id, RunPatch {
                status: Some("done".into()), started_at: Some(Some(now_ms() - 1000)),
                ended_at: Some(Some(now_ms())), duration_ms: Some(Some(1000)),
                input_tokens: Some(Some(100)), output_tokens: Some(Some(50)), ..Default::default()
            }).unwrap();
            let task = self.store.update_task(&task.id, TaskPatch {
                status: Some("review".into()), ..Default::default()
            }).unwrap();
            (task, run)
        }

        fn websocket(&self, path: &str) -> tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<TcpStream>> {
            let separator = if path.contains('?') { '&' } else { '?' };
            let (socket, _) = tungstenite::connect(format!("ws://127.0.0.1:{}{path}{separator}token={}", self.port, self.token)).unwrap();
            if let tungstenite::stream::MaybeTlsStream::Plain(stream) = socket.get_ref() {
                stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            }
            socket
        }

        fn new() -> Self {
            Self::with_config(crate::core::FleetConfig::default())
        }

        /// `codex` runs `cmd.exe` so terminal sessions spawn a harmless local shell.
        fn with_terminal_agents() -> Self {
            let mut config = crate::core::FleetConfig::default();
            let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
            let agent = |bin: String| crate::core::AgentConfig { bin: Some(bin), ..Default::default() };
            config.agents.insert("codex".into(), agent(format!(r"{system_root}\System32\cmd.exe")));
            config.agents.insert("agy".into(), agent(r"Z:\fleet-missing\agy.exe".into()));
            Self::with_config(config)
        }

        fn with_config(config: crate::core::FleetConfig) -> Self {
            let id = TEST_PORT_COUNTER.fetch_add(1, Ordering::SeqCst);
            let temp_dir = std::env::temp_dir().join(format!("fleet_core_test_{id}_{}", now_ms()));
            let _ = std::fs::create_dir_all(&temp_dir);
            let paths = crate::core::CorePaths::from_dir(temp_dir.clone()).unwrap();
            let store = Arc::new(Store::open(paths.clone()).unwrap());
            let bus = CoreBus::new();
            let service = TaskService::new(store.clone(), bus.clone(), paths, config, None);
            let _ = service.recover();
            let token = "test_secret_token_12345678901234".to_string();
            let instance_id = "test-instance-uuid-456".to_string();

            let server = HttpServer::bind(
                0,
                token.clone(),
                instance_id,
                store.clone(),
                service.clone(),
                bus.clone(),
            )
            .unwrap();
            let port = server.port();

            let server_ref = Arc::new(server);
            let s_clone = server_ref.clone();
            let handle = std::thread::spawn(move || {
                s_clone.run();
            });

            // Wait until listening
            let start = std::time::Instant::now();
            while start.elapsed() < Duration::from_secs(3) {
                if TcpStream::connect(("127.0.0.1", port)).is_ok() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(15));
            }

            Self {
                server: server_ref,
                port,
                token,
                store,
                service,
                bus,
                _temp_dir: temp_dir,
                handle: Some(handle),
            }
        }

        fn raw_request(&self, req_str: &str) -> (u16, HashMap<String, String>, String) {
            let mut stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
            stream.write_all(req_str.as_bytes()).unwrap();
            stream.flush().unwrap();

            let mut reader = BufReader::new(stream);
            let mut status_line = String::new();
            reader.read_line(&mut status_line).unwrap();
            let status = status_line
                .split_whitespace()
                .nth(1)
                .unwrap_or("0")
                .parse::<u16>()
                .unwrap_or(0);

            let mut headers = HashMap::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    break;
                }
                if let Some((k, v)) = trimmed.split_once(':') {
                    headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
                }
            }

            let mut body = String::new();
            if let Some(cl) = headers.get("content-length") {
                let len: usize = cl.parse().unwrap_or(0);
                let mut buf = vec![0u8; len];
                reader.read_exact(&mut buf).unwrap();
                body = String::from_utf8_lossy(&buf).to_string();
            }

            (status, headers, body)
        }

        fn request(
            &self,
            method: &str,
            path: &str,
            auth_header: bool,
            custom_headers: &[(&str, &str)],
            body: Option<&str>,
        ) -> (u16, Value) {
            let mut headers_str = format!("Host: 127.0.0.1:{}\r\n", self.port);
            if auth_header {
                headers_str.push_str(&format!("x-fleet-token: {}\r\n", self.token));
            }
            for (k, v) in custom_headers {
                headers_str.push_str(&format!("{k}: {v}\r\n"));
            }

            let (content_len, body_payload) = match body {
                Some(b) => (b.len(), b),
                None => (0, ""),
            };
            headers_str.push_str(&format!("Content-Length: {content_len}\r\n"));

            let raw = format!("{method} {path} HTTP/1.1\r\n{headers_str}\r\n{body_payload}");
            let (status, _headers, resp_body) = self.raw_request(&raw);
            let json_val = serde_json::from_str(&resp_body).unwrap_or(Value::Null);
            (status, json_val)
        }
    }

    impl Drop for TestFixture {
        fn drop(&mut self) {
            self.server.request_shutdown();
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
            let _ = std::fs::remove_dir_all(&self._temp_dir);
        }
    }

    #[test]
    fn test_p4_eval_http_validation_and_atomic_import() {
        let f = TestFixture::new();
        let (task, run) = f.seed_run("codex", "p4-model");
        let (status, value) = f.request("PUT", "/api/model-prices", true, &[], Some(r#"{"currency":"USD","models":{"p4-model":{"input":1,"output":2}},"credits":{}}"#));
        assert_eq!(status, 400);
        assert_eq!(value["message"], "price for p4-model: cachedInput must be a non-negative number or null");
        let prices = json!({"version":1,"currency":"USD","models":{"p4-model":{"input":1,"cachedInput":null,"output":2}},"credits":{}});
        let (status, saved) = f.request("PUT", "/api/model-prices", true, &[], Some(&prices.to_string()));
        assert_eq!(status, 200, "{saved}");
        assert_eq!(f.request("GET", "/api/model-prices", true, &[], None).1, saved);
        let review_url = format!("/api/tasks/{}/review", task.id);
        let (status, review) = f.request("POST", &review_url, true, &[("X-Fleet-Client-Tool", " CoDeX ")], Some(r#"{"verdict":"pass","score":8,"defects":0,"category":"code"}"#));
        assert_eq!(status, 200, "{review}");
        assert_eq!(review["runId"], run.id);
        assert_eq!(review["reviewer"], "codex");
        assert_eq!(review["model"], "p4-model");
        assert_eq!(f.request("GET", &format!("/api/tasks/{}/reviews", task.id), true, &[], None).1.as_array().unwrap().len(), 1);
        let bench = json!({"model":"p4-model","benchmark":"P4 bench","score":70,"source":"local"});
        let (status, imported) = f.request("POST", "/api/bench-scores/import", true, &[], Some(&json!([bench]).to_string()));
        assert_eq!(status, 200, "{imported}");
        let (status, _) = f.request("POST", "/api/bench-scores/import", true, &[], Some(&json!([bench,{"model":"bad"}]).to_string()));
        assert_eq!(status, 400);
        assert_eq!(f.store.list_bench_scores(None).unwrap().len(), 1);
        for path in ["/api/eval?days=30&all=0", "/api/eval?days=30&all=1", "/api/eval/model?model=p4-model&agent=codex", "/api/usage-report?days=7"] {
            let (status, value) = f.request("GET", path, true, &[], None);
            assert_eq!(status, 200, "{path}: {value}");
        }
        for (path, message) in [
            ("/api/eval?days=abc", "days must be an integer between 1 and 365"),
            ("/api/eval?all=2", "all must be 0 or 1"),
            ("/api/eval/model", "model is required"),
            ("/api/eval/model?model=x&agent=bad", "unknown agent"),
            ("/api/usage-report?days=abc", "days must be an integer between 1 and 365"),
            ("/api/usage-report?days=", "days must be an integer between 1 and 365"),
        ] {
            let (status, value) = f.request("GET", path, true, &[], None);
            assert_eq!(status, 400, "{path}: {value}");
            assert_eq!(value["message"], message);
        }
        for (body, message) in [
            (r#"[]"#, "review body must be an object"),
            (r#"{"verdict":"bad"}"#, "verdict must be pass, partial or fail"),
            (r#"{"verdict":"pass","score":11}"#, "score must be between 0 and 10"),
            (r#"{"verdict":"pass","defects":-1}"#, "defects must be a non-negative integer"),
        ] {
            let (status, value) = f.request("POST", &review_url, true, &[], Some(body));
            assert_eq!(status, 400, "{value}");
            assert_eq!(value["message"], message);
        }
        let (status, value) = f.request("GET", "/api/eval/model?model=missing", true, &[], None);
        assert_eq!(status, 404);
        assert_eq!(value["message"], "No evaluation row for model missing");
        for path in [format!("/api/reviews/{}", review["id"].as_str().unwrap()), format!("/api/bench-scores/{}", imported[0]["id"].as_str().unwrap())] {
            assert_eq!(f.request("DELETE", &path, true, &[], None), (200, json!({"ok":true})));
            assert_eq!(f.request("DELETE", &path, true, &[], None).0, 404);
        }
    }

    #[test]
    fn test_p4_encoded_model_preference() {
        let f = TestFixture::new();
        let (status, model) = f.request("PATCH", "/api/agents/codex/models/custom%2Fv2-model", true, &[], Some(r#"{"pinned":true}"#));
        assert_eq!(status, 200, "{model}");
        assert_eq!(model["id"], "custom/v2-model");
        assert_eq!(model["pinned"], true);

        let (status, list) = f.request("GET", "/api/agents/codex/models?refresh=0", true, &[], None);
        assert_eq!(status, 200, "{list}");
        assert_eq!(list["agent"], "codex");
        let pinned = list["models"].as_array().unwrap().iter().find(|m| m["id"] == "custom/v2-model").expect("pinned model listed");
        assert_eq!(pinned["pinned"], true);
        assert!(pinned["tokens7d"].is_null());

        let (status, rated) = f.request("PATCH", "/api/agents/codex/models/custom%2Fv2-model", true, &[], Some(r#"{"rate":{"credit":2}}"#));
        assert_eq!(status, 200, "{rated}");
        assert_eq!(rated["manualRates"]["credit"], 2.0);

        let (status, reasoning) = f.request("GET", "/api/agents/qodercli/reasoning", true, &[], None);
        assert_eq!(status, 200, "{reasoning}");
        assert!(reasoning.is_object() || reasoning.is_array(), "{reasoning}");
        assert_eq!(f.request("GET", "/api/agents/qodercli/reasoning?model=custom%2Fv2", true, &[], None).0, 200);

        for (method, path, body, message) in [
            ("GET", "/api/agents/bogus/models", None, "params/id must be equal to one of the allowed values"),
            ("GET", "/api/agents/codex/models?refresh=yes", None, "querystring/refresh must be equal to one of the allowed values"),
            ("GET", "/api/agents/codex/reasoning?model=-bad", None, "Invalid model id"),
            ("PATCH", "/api/agents/codex/models/x", Some(r#"{"pinned":"yes"}"#), "Invalid model preference"),
            ("PATCH", "/api/agents/codex/models/x", Some(r#"{"rates":{"credit":-1}}"#), "Invalid model rate"),
            ("PATCH", "/api/agents/codex/models/x", Some(r#"{"color":"red"}"#), "body must NOT have additional properties"),
            ("PATCH", "/api/agents/codex/models/%2Dbad", Some(r#"{"pinned":true}"#), "Invalid model id"),
        ] {
            let (status, value) = f.request(method, path, true, &[], body);
            assert_eq!(status, 400, "{path}: {value}");
            assert_eq!(value["message"], message, "{path}");
        }
    }

    fn ws_next_json(ws: &mut tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<TcpStream>>) -> Option<Value> {
        loop {
            match ws.read() {
                Ok(Message::Text(text)) => return serde_json::from_str(&text).ok(),
                Ok(Message::Close(_)) | Err(_) => return None,
                Ok(_) => {}
            }
        }
    }

    fn ws_close_code(ws: &mut tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<TcpStream>>) -> Option<u16> {
        loop {
            match ws.read() {
                Ok(Message::Close(frame)) => return frame.map(|f| u16::from(f.code)),
                Ok(_) => {}
                Err(_) => return None,
            }
        }
    }

    /// Sends a shell line and reads `out` frames until `marker` appears.
    fn ws_echo(ws: &mut tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<TcpStream>>, marker: &str) -> bool {
        let line = json!({"t":"in","d":format!("echo {marker}\r\n")}).to_string();
        ws.send(Message::Text(line.into())).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut seen = String::new();
        while std::time::Instant::now() < deadline {
            let Some(frame) = ws_next_json(ws) else { return false; };
            if frame["t"] == "out" {
                seen.push_str(frame["d"].as_str().unwrap_or(""));
                // The echoed command line also contains the marker; require it twice.
                if seen.matches(marker).count() >= 2 { return true; }
            }
        }
        false
    }

    #[test]
    fn test_p4_ws_pty_takeover_attach_and_gate() {
        let f = TestFixture::new();
        let (task, _) = f.seed_run("fake", "fake-model");

        let mut ws = f.websocket("/ws/pty?cols=100&rows=30");
        assert_eq!(ws_close_code(&mut ws), Some(1008));

        let (running, _) = f.seed_run("fake", "fake-model");
        f.store.update_task(&running.id, crate::core::store::TaskPatch { status: Some("running".into()), ..Default::default() }).unwrap();
        let mut ws = f.websocket(&format!("/ws/pty?taskId={}", running.id));
        assert_eq!(ws_close_code(&mut ws), Some(1008));
        assert!(f.server.pty_manager().get(&running.id).is_none());

        let mut ws = f.websocket(&format!("/ws/pty?taskId={}&cols=100&rows=30", task.id));
        ws.send(Message::Text(json!({"t":"resize","cols":120,"rows":40}).to_string().into())).unwrap();
        assert!(ws_echo(&mut ws, "p4ptymarker"), "takeover PTY must echo input");
        ws.close(None).unwrap();
        while ws.read().is_ok() {}
        std::thread::sleep(Duration::from_millis(150));
        let session = f.server.pty_manager().get(&task.id).expect("closing the socket must not kill the takeover PTY");
        assert!(session.exit_code().is_none());

        let mut ws = f.websocket(&format!("/ws/pty?taskId={}", task.id));
        assert!(ws_echo(&mut ws, "p4ptyagain"), "reattach must reuse the live PTY");
        drop(ws);
        f.server.pty_manager().kill_all();
    }

    #[test]
    fn test_p4_dashboard_and_terminal_sessions() {
        let f = TestFixture::with_terminal_agents();

        let (status, snapshot) = f.request("GET", "/api/dashboard", true, &[], None);
        assert_eq!(status, 200, "{snapshot}");
        let tools = snapshot["tools"].as_array().unwrap();
        assert_eq!(tools.iter().map(|t| t["agent"].as_str().unwrap()).collect::<Vec<_>>(), DASHBOARD_AGENTS);
        assert_eq!(tools[0]["installed"], true);
        assert_eq!(tools[0]["title"], "Codex");
        assert!(tools[0]["suggestions"].as_array().unwrap().iter().any(|s| s["id"] == "codex-stop"));
        assert_eq!(snapshot["terminalSessions"], json!([]));

        // An uninstalled agent never spawns a probe and persists an `unavailable` check.
        let (status, tool) = f.request("POST", "/api/dashboard/check", true, &[], Some(r#"{"agent":"agy"}"#));
        assert_eq!(status, 200, "{tool}");
        assert_eq!(tool["lastCheck"]["status"], "unavailable");
        assert_eq!(tool["lastCheck"]["probes"], json!([]));
        assert!(f._temp_dir.join("dashboard-checks.json").exists());
        let (_, snapshot) = f.request("GET", "/api/dashboard", true, &[], None);
        assert_eq!(snapshot["tools"][2]["lastCheck"]["status"], "unavailable");

        for (path, body, status, message) in [
            ("/api/dashboard/check", r#"{"agent":"codex","cmd":"calc.exe"}"#, 400, "Unexpected properties: cmd"),
            ("/api/dashboard/check", r#"{"agent":"bogus"}"#, 400, "body/agent must be equal to one of the allowed values"),
            ("/api/terminal-sessions", r#"{"agent":"codex","cwd":"C:\\","args":[]}"#, 400, "Unexpected properties: cwd, args"),
            ("/api/terminal-sessions", r#"{}"#, 400, "body must have required property 'agent'"),
            ("/api/terminal-sessions", r#"{"agent":"codex","taskId":""}"#, 400, "body/taskId must NOT have fewer than 1 characters"),
            ("/api/terminal-sessions", r#"{"agent":"codex","taskId":"missing"}"#, 404, "Task not found: missing"),
            ("/api/terminal-sessions", r#"{"agent":"codex","planId":"missing"}"#, 404, "Plan not found: missing"),
            ("/api/terminal-sessions", r#"{"agent":"agy"}"#, 409, "Agent agy chưa có executable."),
        ] {
            let (got, value) = f.request("POST", path, true, &[], Some(body));
            assert_eq!(got, status, "{body}: {value}");
            assert_eq!(value["message"], message, "{body}");
        }

        let (running, _) = f.seed_run("codex", "m");
        f.store.update_task(&running.id, crate::core::store::TaskPatch { status: Some("running".into()), ..Default::default() }).unwrap();
        let (status, value) = f.request("POST", "/api/terminal-sessions", true, &[], Some(&json!({"agent":"codex","taskId":running.id}).to_string()));
        assert_eq!(status, 409, "{value}");
        let (status, value) = f.request("POST", "/api/terminal-sessions", true, &[], Some(&json!({"agent":"codex","taskId":running.id,"planId":"other"}).to_string()));
        assert_eq!((status, value["message"].as_str()), (400, Some("Task không thuộc plan đã chọn.")));

        let (task, _) = f.seed_run("codex", "m");
        let (status, info) = f.request("POST", "/api/terminal-sessions", true, &[], Some(&json!({"agent":"codex","taskId":task.id}).to_string()));
        assert_eq!(status, 200, "{info}");
        assert_eq!(info["source"], "task");
        assert_eq!(info["title"], "Codex · P4 task");
        assert_eq!(info["planId"], task.plan_id);
        f.request("DELETE", &format!("/api/terminal-sessions/{}", info["id"].as_str().unwrap()), true, &[], None);

        let (status, info) = f.request("POST", "/api/terminal-sessions", true, &[], Some(r#"{"agent":"codex"}"#));
        assert_eq!(status, 200, "{info}");
        assert_eq!(info["source"], "workspace");
        assert_eq!(info["title"], "Codex · Workspace");
        assert!(info["cwd"].as_str().unwrap().ends_with(r"terminal-workspaces\codex"));
        let id = info["id"].as_str().unwrap().to_owned();
        let (_, snapshot) = f.request("GET", "/api/dashboard", true, &[], None);
        assert_eq!(snapshot["terminalSessions"][0]["id"], id);

        let mut ws = f.websocket(&format!("/ws/terminal?sessionId={id}&cols=100&rows=30"));
        assert!(ws_echo(&mut ws, "p4termmarker"));
        assert_eq!(f.request("GET", "/api/dashboard", true, &[], None).1["terminalSessions"][0]["connected"], true);
        ws.close(None).unwrap();
        while ws.read().is_ok() {}
        std::thread::sleep(Duration::from_millis(150));
        let (_, snapshot) = f.request("GET", "/api/dashboard", true, &[], None);
        assert_eq!(snapshot["terminalSessions"][0]["id"], id, "detach keeps the session for the reconnect grace");
        assert_eq!(snapshot["terminalSessions"][0]["connected"], false);

        let mut ws = f.websocket(&format!("/ws/terminal?sessionId={id}"));
        assert!(ws_echo(&mut ws, "p4reconnect"));
        drop(ws);

        let delete = format!("/api/terminal-sessions/{id}");
        assert_eq!(f.request("DELETE", &delete, true, &[], None).0, 204);
        let (status, value) = f.request("DELETE", &delete, true, &[], None);
        assert_eq!(status, 404);
        assert_eq!(value["message"], format!("Terminal session not found: {id}"));

        for session in [id.as_str(), "term-unknown"] {
            let mut ws = f.websocket(&format!("/ws/terminal?sessionId={session}"));
            assert_eq!(ws_next_json(&mut ws), Some(json!({"t":"exit","code":1})));
            assert_eq!(ws_close_code(&mut ws), Some(1008));
        }
    }

    #[test]
    fn test_redact_sensitive_matches_node_patterns() {
        assert_eq!(redact_sensitive("key sk-abcdef123 ok"), "key sk-*** ok");
        assert_eq!(redact_sensitive("Authorization: Bearer abc.def-123"), "Authorization: Bearer ***");
        assert_eq!(redact_sensitive(&format!("t {} x", "A".repeat(44))), "t *** x");
        assert_eq!(redact_sensitive("user jane.doe@example.com logged in"), "user ***@example.com logged in");
        assert_eq!(redact_sensitive("short sk-ab and plain text"), "short sk-ab and plain text");
    }

    #[test]
    fn test_security_gates() {
        let f = TestFixture::new();

        // 1. GET /api/health succeeds without auth, host or origin checks
        let raw_health = format!(
            "GET /api/health HTTP/1.1\r\nHost: evil.test:9999\r\nOrigin: http://evil.test:9999\r\n\r\n"
        );
        let (status, _, body) = f.raw_request(&raw_health);
        assert_eq!(status, 200);
        let health: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(health["ok"], true);
        assert_eq!(health["service"], "agent-fleet");
        assert_eq!(health["instanceId"], "test-instance-uuid-456");

        // 2. 403 on bad Host
        let raw_bad_host = format!(
            "GET /api/plans HTTP/1.1\r\nHost: evil.test:{}\r\nx-fleet-token: {}\r\n\r\n",
            f.port, f.token
        );
        let (status, _, body) = f.raw_request(&raw_bad_host);
        assert_eq!(status, 403);
        assert!(body.contains("forbidden"));

        // 3. 403 on bad Origin
        let raw_bad_origin = format!(
            "GET /api/plans HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: http://evil.test\r\nx-fleet-token: {}\r\n\r\n",
            f.port, f.token
        );
        let (status, _, body) = f.raw_request(&raw_bad_origin);
        assert_eq!(status, 403);
        assert!(body.contains("forbidden"));

        // 4. 401 on missing or wrong token
        let (status, val) = f.request("GET", "/api/plans", false, &[], None);
        assert_eq!(status, 401);
        assert_eq!(val["error"], "unauthorized");

        let (status, val) = f.request(
            "GET",
            "/api/plans",
            false,
            &[("x-fleet-token", "wrong-token")],
            None,
        );
        assert_eq!(status, 401);
        assert_eq!(val["error"], "unauthorized");

        // 5. 415 on cookie-authenticated mutation without application/json
        let cookie_header = format!("fleet_token={}", f.token);
        let raw_bad_ct = format!(
            "POST /api/plans HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nCookie: {cookie_header}\r\nContent-Type: text/plain\r\nContent-Length: 2\r\n\r\n{{}}",
            f.port
        );
        let (status, _, body) = f.raw_request(&raw_bad_ct);
        assert_eq!(status, 415);
        assert!(body.contains("unsupported_media_type"));

        // 6. /auth?token= cookie login
        let (status, headers, _) = f.raw_request(&format!(
            "GET /auth?token={} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
            f.token, f.port
        ));
        assert_eq!(status, 302);
        assert_eq!(headers.get("location").map(|s| s.as_str()), Some("/"));
        let set_cookie = headers.get("set-cookie").unwrap();
        assert!(set_cookie.contains("fleet_token="));
        assert!(set_cookie.contains("HttpOnly"));
        assert!(set_cookie.contains("SameSite=Strict"));

        // /auth?token=wrong returns 401
        let (status, _, _) = f.raw_request(&format!(
            "GET /auth?token=bogus HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
            f.port
        ));
        assert_eq!(status, 401);
    }

    #[test]
    fn test_validation_400() {
        let f = TestFixture::new();

        // 1. Unknown fields (additionalProperties: false) on POST /api/plans
        let (status, val) = f.request(
            "POST",
            "/api/plans",
            true,
            &[("Content-Type", "application/json")],
            Some(r#"{"name":"P1","repoPath":"C:\\repo","extra":"bogus"}"#),
        );
        assert_eq!(status, 400);
        assert_eq!(val["error"], "bad_request");
        assert!(val["message"]
            .as_str()
            .unwrap()
            .contains("additional properties"));

        // 2. Non-string model on POST /api/tasks
        let (status, val) = f.request(
            "POST",
            "/api/tasks",
            true,
            &[("Content-Type", "application/json")],
            Some(r#"{"planId":"p-1","agent":"fake","title":"T1","brief":"B","model":12345}"#),
        );
        assert_eq!(status, 400);
        assert_eq!(val["error"], "bad_request");
        assert_eq!(val["message"], "Invalid model id");

        // 3. Invalid reasoningEffort: "bogus" on POST /api/tasks
        let (status, val) = f.request(
            "POST",
            "/api/tasks",
            true,
            &[("Content-Type", "application/json")],
            Some(r#"{"planId":"p-1","agent":"fake","title":"T1","brief":"B","reasoningEffort":"bogus"}"#),
        );
        assert_eq!(status, 400);
        assert_eq!(val["error"], "bad_request");
        assert!(val["message"]
            .as_str()
            .unwrap()
            .contains("body/reasoningEffort must be equal to one of the allowed values"));

        // 4. Non-boolean force on POST /api/tasks/:id/merge
        let (status, val) = f.request(
            "POST",
            "/api/tasks/t-fake-missing/merge",
            true,
            &[("Content-Type", "application/json")],
            Some(r#"{"force":"not_a_bool"}"#),
        );
        assert_eq!(status, 400);
        assert_eq!(val["error"], "bad_request");
        assert_eq!(val["message"], "Invalid force flag");
    }

    #[test]
    fn test_route_behaviors() {
        let f = TestFixture::new();

        // 1. GET /api/plans returns empty list initially
        let (status, val) = f.request("GET", "/api/plans", true, &[], None);
        assert_eq!(status, 200);
        assert!(val.as_array().unwrap().is_empty());

        // 2. GET /api/tasks/file-counts returns empty HashMap
        let (status, val) = f.request("GET", "/api/tasks/file-counts", true, &[], None);
        assert_eq!(status, 200);
        assert!(val["counts"].as_object().unwrap().is_empty());

        // 3. GET /api/agents returns the 5 configurable adapters
        let (status, val) = f.request("GET", "/api/agents", true, &[], None);
        assert_eq!(status, 200);
        let agents = val.as_array().unwrap();
        assert_eq!(agents.len(), 5);

        // 4. GET /api/agents/codex/models returns AgentModelList
        let (status, val) = f.request("GET", "/api/agents/codex/models", true, &[], None);
        assert_eq!(status, 200);
        assert_eq!(val["agent"], "codex");
        // The catalog and default come from the machine's Codex install, so only the shape is fixed.
        assert!(val["models"].as_array().unwrap().iter().all(|m| m["id"].is_string() && m["calibrated"].is_array()), "{val}");

        // 5. GET /api/agents/unknown/models returns 400
        let (status, val) = f.request("GET", "/api/agents/unknown/models", true, &[], None);
        assert_eq!(status, 400);
        assert_eq!(val["error"], "bad_request");

        // 6. GET /api/tasks/:id/reviews checks task existence
        let (status, val) = f.request("GET", "/api/tasks/missing/reviews", true, &[], None);
        assert_eq!(status, 404);
        assert_eq!(val["error"], "not_found");

        // 7. GET /api/connections returns empty array
        let (status, val) = f.request("GET", "/api/connections", true, &[], None);
        assert_eq!(status, 200);
        assert!(val.as_array().unwrap().is_empty());
    }

    #[test]
    fn test_websocket_bus_receive() {
        let f = TestFixture::new();

        // Connect via tungstenite with ?token=...
        let ws_url = format!("ws://127.0.0.1:{}/ws?token={}", f.port, f.token);
        let (mut socket, _) = tungstenite::connect(ws_url).expect("WebSocket connect failed");
        if let tungstenite::stream::MaybeTlsStream::Plain(stream) = socket.get_ref() {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        }

        // Emit a bus message
        let plan = crate::protocol::Plan {
            id: "p-test123".to_string(),
            name: "WS Plan".to_string(),
            slug: "ws-plan".to_string(),
            repo_path: "C:\\test".to_string(),
            base_branch: "main".to_string(),
            created_at: 12345678,
            deps_mode: None,
        };
        f.bus.emit(BusMsg::Plan { plan: plan.clone() });

        // Read message from WebSocket
        let msg = socket.read().expect("Failed to read WS message");
        if let Message::Text(text) = msg {
            let parsed: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(parsed["type"], "plan");
            assert_eq!(parsed["plan"]["id"], "p-test123");
        } else {
            panic!("Expected text frame");
        }

        let _ = socket.close(None);
    }

    #[test]
    fn test_shutdown_endpoint() {
        let f = TestFixture::new();

        // POST /api/shutdown returns 202 {"ok": true} and triggers shutdown
        let (status, val) = f.request("POST", "/api/shutdown", true, &[], None);
        assert_eq!(status, 202);
        assert_eq!(val["ok"], true);

        // Wait up to 3 seconds for the server thread to finish gracefully
        let start = std::time::Instant::now();
        while !f.server.shutdown_flag().load(Ordering::SeqCst) && start.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(f.server.shutdown_flag().load(Ordering::SeqCst));
    }

    #[test]
    fn test_p5_repositories_validate() {
        let f = TestFixture::new();
        let repo_dir = f._temp_dir.join("repo-p5");
        std::fs::create_dir_all(&repo_dir).unwrap();
        let git_status = std::process::Command::new("git")
            .args(["init", "-b", "main"])
            .current_dir(&repo_dir)
            .status()
            .unwrap();
        assert!(git_status.success());

        let repo_str = repo_dir.to_string_lossy().into_owned();
        let unauth_payload = json!({ "repoPath": repo_str }).to_string();
        assert_eq!(
            f.request(
                "POST",
                "/api/repositories/validate",
                false,
                &[("Content-Type", "application/json")],
                Some(&unauth_payload),
            )
            .0,
            401
        );

        let (status, valid_res) = f.request(
            "POST",
            "/api/repositories/validate",
            true,
            &[],
            Some(&unauth_payload),
        );
        assert_eq!(status, 200, "{valid_res}");
        assert_eq!(valid_res["valid"], true);
        assert_eq!(valid_res["branch"], "main");
        assert!(valid_res["repoPath"].is_string());

        let missing_dir = f._temp_dir.join("missing-repo").to_string_lossy().into_owned();
        let (status, invalid_res) = f.request(
            "POST",
            "/api/repositories/validate",
            true,
            &[],
            Some(&json!({ "repoPath": missing_dir }).to_string()),
        );
        assert_eq!(status, 200, "{invalid_res}");
        assert_eq!(invalid_res["valid"], false);
        assert!(invalid_res["repoPath"].is_null());

        let too_long = json!({ "repoPath": "a".repeat(32_768) }).to_string();
        for bad_body in [
            "{}",
            r#"{"repoPath":""}"#,
            r#"{"repoPath":123}"#,
            r#"{"repoPath":"C:\\repo","extra":1}"#,
            "[]",
            too_long.as_str(),
        ] {
            let (status, val) = f.request(
                "POST",
                "/api/repositories/validate",
                true,
                &[],
                Some(bad_body),
            );
            assert_eq!(status, 400, "{bad_body}: {val}");
            assert_eq!(val["error"], "bad_request");
        }
        assert!(f.store.list_plans().unwrap().is_empty());
        assert!(f.store.list_tasks(None, None).unwrap().is_empty());
    }

    #[test]
    fn test_p5_connections_and_leader_guide() {
        let f = TestFixture::new();

        // GET /api/health must not record into ConnectionRegistry even with client headers.
        let health_req = format!(
            "GET /api/health HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nx-fleet-token: {}\r\nx-fleet-client-tool: agy\r\nx-fleet-client-cmd: health\r\n\r\n",
            f.port, f.token
        );
        let (status, _, _) = f.raw_request(&health_req);
        assert_eq!(status, 200);
        assert_eq!(
            f.request("GET", "/api/connections", true, &[], None).1,
            json!([])
        );

        let encoded_cwd = encode_uri_component(r"C:\projects\fleet");
        let encoded_cmd = encode_uri_component("fleet connection");
        let client_headers = [
            ("x-fleet-client-tool", "agy"),
            ("x-fleet-client-pid", "12345"),
            ("x-fleet-client-cwd", encoded_cwd.as_str()),
            ("x-fleet-client-cmd", encoded_cmd.as_str()),
        ];

        let (status, conns1) = f.request("GET", "/api/connections", true, &client_headers, None);
        assert_eq!(status, 200, "{conns1}");
        let arr1 = conns1.as_array().unwrap();
        assert_eq!(arr1.len(), 1);
        assert_eq!(arr1[0]["id"], r"agy:C:\projects\fleet");
        assert_eq!(arr1[0]["toolId"], "agy");
        assert_eq!(arr1[0]["toolName"], "Antigravity CLI");
        assert_eq!(arr1[0]["pid"], 12345);
        assert_eq!(arr1[0]["cwd"], r"C:\projects\fleet");
        assert_eq!(arr1[0]["lastCommand"], "fleet connection");
        assert_eq!(arr1[0]["requestCount"], 1);

        let (status, conns2) = f.request("GET", "/api/connections", true, &client_headers, None);
        assert_eq!(status, 200, "{conns2}");
        assert_eq!(conns2[0]["requestCount"], 2);

        // Leader guide: requires auth, sets Cache-Control: no-store, never leaks token.
        assert_eq!(f.request("GET", "/api/leader-guide", false, &[], None).0, 401);
        let (status, headers, raw_body) = f.raw_request(&format!(
            "GET /api/leader-guide HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nx-fleet-token: {}\r\n\r\n",
            f.port, f.token
        ));
        assert_eq!(status, 200, "{raw_body}");
        assert_eq!(headers.get("cache-control").map(String::as_str), Some("no-store"));
        assert!(!raw_body.contains(&f.token));
        let guide: Value = serde_json::from_str(&raw_body).unwrap();
        assert_eq!(guide["baseUrl"], format!("http://127.0.0.1:{}", f.port));
        assert_eq!(guide["dataDir"], f._temp_dir.to_string_lossy().as_ref());
        assert!(guide["connect"].as_str().unwrap().contains("function fleet"));
        assert!(guide["connect"].as_str().unwrap().contains("test-instance-uuid-456"));
        assert!(guide["content"].as_str().unwrap().contains("function fleet"));
    }

    #[test]
    fn test_connection_history_routes() {
        use crate::core::store::CreatePlanInput;

        let f = TestFixture::new();

        // 1. Auth required
        assert_eq!(f.request("GET", "/api/connections/history", false, &[], None).0, 401);
        assert_eq!(f.request("DELETE", "/api/connections/history", false, &[], None).0, 401);

        // 2. Query validation
        assert_eq!(f.request("GET", "/api/connections/history?bad=1", true, &[], None).0, 400);
        assert_eq!(f.request("GET", "/api/connections/history?limit=0", true, &[], None).0, 400);
        assert_eq!(f.request("GET", "/api/connections/history?limit=201", true, &[], None).0, 400);
        assert_eq!(f.request("GET", "/api/connections/history?limit=xyz", true, &[], None).0, 400);
        assert_eq!(f.request("DELETE", "/api/connections/history?extra=1", true, &[], None).0, 400);

        // Create plan in store to test projectName resolution
        f.store.create_plan(CreatePlanInput {
            name: "Fleet Repo".into(),
            repo_path: r"C:\projects\fleet".into(),
            base_branch: "main".into(),
            deps_mode: None,
        }).unwrap();

        // 3. Record across requests
        let encoded_cwd = encode_uri_component(r"C:\projects\fleet");
        let encoded_cmd = encode_uri_component("fleet test");
        let client_headers = [
            ("x-fleet-client-tool", "agy"),
            ("x-fleet-client-pid", "12345"),
            ("x-fleet-client-cwd", encoded_cwd.as_str()),
            ("x-fleet-client-cmd", encoded_cmd.as_str()),
        ];

        let (status, plans_res) = f.request("GET", "/api/plans", true, &client_headers, None);
        assert_eq!(status, 200, "{plans_res}");

        let (status, hist1) = f.request("GET", "/api/connections/history", true, &[], None);
        assert_eq!(status, 200, "{hist1}");
        let arr1 = hist1.as_array().unwrap();
        assert_eq!(arr1.len(), 1);
        assert_eq!(arr1[0]["toolId"], "agy");
        assert_eq!(arr1[0]["pid"], 12345);
        assert_eq!(arr1[0]["projectName"], "fleet");
        assert_eq!(arr1[0]["requestCount"], 1);
        let connected_at = arr1[0]["connectedAt"].as_u64().unwrap();
        assert!(connected_at > 0);

        // Second request with same tool, cwd, and dead pid -> reuses entry, increments requestCount, keeps connectedAt
        let (status, plans_res2) = f.request("GET", "/api/plans", true, &client_headers, None);
        assert_eq!(status, 200, "{plans_res2}");

        let (status, hist2) = f.request("GET", "/api/connections/history", true, &[], None);
        assert_eq!(status, 200, "{hist2}");
        let arr2 = hist2.as_array().unwrap();
        assert_eq!(arr2.len(), 1);
        assert_eq!(arr2[0]["requestCount"], 2);
        assert_eq!(arr2[0]["connectedAt"], connected_at);

        // 4. Query with ?limit=1
        let (status, hist_limit) = f.request("GET", "/api/connections/history?limit=1", true, &[], None);
        assert_eq!(status, 200, "{hist_limit}");
        assert_eq!(hist_limit.as_array().unwrap().len(), 1);

        // 5. DELETE /api/connections/history
        let (status, del_res) = f.request("DELETE", "/api/connections/history", true, &[], None);
        assert_eq!(status, 200, "{del_res}");
        assert_eq!(del_res["ok"], true);

        let (status, hist_after_del) = f.request("GET", "/api/connections/history", true, &[], None);
        assert_eq!(status, 200, "{hist_after_del}");
        assert_eq!(hist_after_del.as_array().unwrap().len(), 0);
    }

    #[test]
    fn test_p5_observability_and_stats() {
        use crate::core::store::{CreatePlanInput, CreateRunInput, CreateTaskInput, RunPatch, TaskPatch};

        let f = TestFixture::new();

        assert_eq!(f.request("GET", "/api/observability", false, &[], None).0, 401);
        assert_eq!(f.request("GET", "/api/stats", false, &[], None).0, 401);

        // Cookie auth works for /api/observability
        let (status, _, body) = f.raw_request(&format!(
            "GET /api/observability HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nCookie: fleet_token={}\r\n\r\n",
            f.port, f.token
        ));
        assert_eq!(status, 200, "{body}");
        let snap0: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(snap0["usage"]["taskCount"], 0);
        assert_eq!(snap0["activeJobs"], json!([]));

        assert_eq!(f.request("GET", "/api/observability?planId=", true, &[], None).0, 400);
        assert_eq!(f.request("GET", "/api/observability?planId=missing", true, &[], None).0, 404);

        let repo_a = f._temp_dir.join("repo-a").to_string_lossy().into_owned();
        let repo_b = f._temp_dir.join("repo-b").to_string_lossy().into_owned();
        let plan_a = f.store.create_plan(CreatePlanInput {
            name: "Plan A".into(),
            repo_path: repo_a.clone(),
            base_branch: "main".into(),
            deps_mode: None,
        }).unwrap();
        let plan_b = f.store.create_plan(CreatePlanInput {
            name: "Plan B".into(),
            repo_path: repo_b,
            base_branch: "main".into(),
            deps_mode: None,
        }).unwrap();

        let now = now_ms();
        let seed = |plan_id: &str, agent: &str, age_days: u64, input_tokens: u64, credits: f64| {
            let task = f.store.create_task(CreateTaskInput {
                id: None,
                plan_id: plan_id.into(),
                agent: agent.into(),
                title: "Obs task".into(),
                branch: "main".into(),
                worktree_path: f._temp_dir.to_string_lossy().into_owned(),
                check_cmd: None,
                deps_mode: None,
                timeout_min: None,
            }).unwrap();
            let task_id = task.id.clone();
            f.store.update_task(&task_id, TaskPatch {
                status: Some("done".into()),
                ..Default::default()
            }).unwrap();
            let db = crate::core::sqlite::SqliteDb::open(&f.service.paths().db()).unwrap();
            db.execute(
                "UPDATE tasks SET createdAt = ? WHERE id = ?",
                &[
                    crate::core::sqlite::BindVal::Int(
                        now.saturating_sub(age_days * 86_400_000) as i64,
                    ),
                    crate::core::sqlite::BindVal::Text(task_id.clone()),
                ],
            )
            .unwrap();
            let run = f.store.create_run(CreateRunInput {
                task_id,
                agent: agent.into(),
                brief: "work".into(),
                note: None,
                command_policy: None,
                allowed_commands: None,
                session_id: None,
                model: None,
                reasoning_effort: None,
                allowed_read_dirs: None,
                timeout_min: None,
                retry_on_quota: None,
            }).unwrap();
            f.store.update_run(&run.id, RunPatch {
                status: Some("done".into()),
                duration_ms: Some(Some(100)),
                input_tokens: Some(Some(input_tokens)),
                output_tokens: Some(Some(10)),
                cost_usd: Some(Some(0.1)),
                ..Default::default()
            }).unwrap();
            f.store.append_event(&run.id, json!({
                "kind": "usage",
                "inputTokens": input_tokens,
                "outputTokens": 10,
                "costUsd": 0.1,
                "credits": credits
            })).unwrap();
        };

        seed(&plan_a.id, "qodercli", 1, 100, 1.5);
        seed(&plan_a.id, "qodercli", 10, 50, 0.5);
        seed(&plan_b.id, "codex", 1, 200, 2.5);

        let (status, scoped) = f.request(
            "GET",
            &format!("/api/observability?planId={}", plan_a.id),
            true,
            &[],
            None,
        );
        assert_eq!(status, 200, "{scoped}");
        assert_eq!(scoped["usage"]["planId"], plan_a.id);
        assert_eq!(scoped["usage"]["taskCount"], 2);
        assert_eq!(scoped["usage"]["inputTokens"], 150);
        assert_eq!(scoped["usage"]["credits"], 2.0);
        assert_eq!(scoped["plans"].as_array().unwrap().len(), 2);
        assert_eq!(scoped["runs"].as_array().unwrap().len(), 2);

        let (status, all_stats) = f.request("GET", "/api/stats", true, &[], None);
        assert_eq!(status, 200, "{all_stats}");
        assert_eq!(all_stats.as_array().unwrap().len(), 2);

        let (status, filtered) = f.request(
            "GET",
            &format!("/api/stats?repo={}&sinceDays=7", encode_uri_component(&repo_a)),
            true,
            &[],
            None,
        );
        assert_eq!(status, 200, "{filtered}");
        let rows = filtered.as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["agent"], "qodercli");
        assert_eq!(rows[0]["runs"], 1);
        assert_eq!(rows[0]["successRate"], 1.0);
        assert_eq!(rows[0]["avgDurationMs"], 100.0);

        for bad in [
            "/api/stats?sinceDays=bad",
            "/api/stats?sinceDays=-1",
            "/api/stats?sinceDays=NaN",
            "/api/stats?sinceDays=Infinity",
            "/api/stats?sinceDays=",
        ] {
            assert_eq!(f.request("GET", bad, true, &[], None).0, 400, "{bad}");
        }
    }

    #[test]
    fn test_p5_build_dashboard_check_parses_structured_status() {
        let qoder_results = vec![
            quota::CommandProbeResult {
                command: "qodercli --version".into(),
                kind: "version".into(),
                ok: true,
                exit_code: Some(0),
                stdout: "1.2.3".into(),
                stderr: String::new(),
            },
            quota::CommandProbeResult {
                command: "qodercli status -o json".into(),
                kind: "status".into(),
                ok: true,
                exit_code: Some(0),
                stdout: r#"{"logged_in":true,"email":"user@example.com","user_type":"pro"}"#.into(),
                stderr: String::new(),
            },
            quota::CommandProbeResult {
                command: "qodercli → /usage → /model".into(),
                kind: "status".into(),
                ok: true,
                exit_code: Some(0),
                stdout: "Plan Credits Used: 100 / 1000\nAdd-on Credits Used: 0 / 500\nCurrent Model: Qwen4-Max-Preview\nDefault(1)\nQwen4-Max-Preview ▦ 256K 1.5x Credit".into(),
                stderr: String::new(),
            },
        ];
        let check = build_dashboard_check("qodercli", true, &qoder_results, 1_700_000_000_000);
        assert_eq!(check.status, "ready");
        assert_eq!(check.account.state, "authenticated");
        assert_eq!(check.account.label.as_deref(), Some("***@example.com"));
        assert_eq!(check.quota.remaining, Some(900.0));
        assert_eq!(check.credits.remaining, Some(1400.0));
        assert_eq!(check.plan.as_ref().map(|p| p.tier.as_str()), Some("pro"));
        assert_eq!(check.current_model.as_ref().map(|m| m.id.as_str()), Some("Qwen4-Max-Preview"));
        assert_eq!(check.models.as_ref().map(|m| m.len()), Some(1));
        assert_eq!(check.quota_windows.as_ref().map(|w| w.len()), Some(2));
        assert!(check.details.as_ref().is_some_and(|d| !d.is_empty()));
    }

    #[test]
    fn test_file_counts_cache_collect_caches_settled_and_invalidates_on_status_change() {
        use crate::core::store::{CreatePlanInput, CreateRunInput, CreateTaskInput, TaskPatch};

        let f = TestFixture::new();
        let repo_path = f._temp_dir.join("repo-fc");
        std::fs::create_dir_all(&repo_path).unwrap();

        let run_git = |cwd: &Path, args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(cwd)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        run_git(&repo_path, &["init", "-b", "main"]);
        run_git(&repo_path, &["config", "user.name", "Fleet Test"]);
        run_git(&repo_path, &["config", "user.email", "test@fleet.local"]);
        run_git(&repo_path, &["config", "commit.gpgSign", "false"]);
        std::fs::write(repo_path.join("README.md"), "# Init\n").unwrap();
        run_git(&repo_path, &["add", "README.md"]);
        run_git(&repo_path, &["commit", "-m", "init"]);

        let wt_path = f._temp_dir.join("wt-fc");
        worktree::create_worktree(&repo_path, "main", "task-fc", &wt_path, Some("none")).unwrap();
        std::fs::write(wt_path.join("notes.txt"), "line 1\nline 2\n").unwrap();

        let plan = f
            .store
            .create_plan(CreatePlanInput {
                name: "FileCounts Plan".into(),
                repo_path: repo_path.to_string_lossy().into_owned(),
                base_branch: "main".into(),
                deps_mode: None,
            })
            .unwrap();
        let task = f
            .store
            .create_task(CreateTaskInput {
                id: None,
                plan_id: plan.id.clone(),
                agent: "codex".into(),
                title: "FC task".into(),
                branch: "task-fc".into(),
                worktree_path: wt_path.to_string_lossy().into_owned(),
                check_cmd: None,
                deps_mode: None,
                timeout_min: None,
            })
            .unwrap();
        let _run = f
            .store
            .create_run(CreateRunInput {
                task_id: task.id.clone(),
                agent: "codex".into(),
                brief: "work".into(),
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
        f.store
            .update_task(
                &task.id,
                TaskPatch {
                    status: Some("review".into()),
                    ..Default::default()
                },
            )
            .unwrap();

        let cache = FileCountsCache::default();
        let first = cache.collect(&f.store).unwrap();
        let c1 = first.counts.get(&task.id).expect("first live count");
        assert_eq!(c1.files, 1);
        assert_eq!(c1.added, 2);
        assert_eq!(c1.removed, 0);
        assert_eq!(c1.binary, 0);
        assert_eq!(c1.source, "live");

        // Modify worktree without changing task status/run/finishedAt -> settled TTL cache hit must return same entry.
        std::fs::remove_file(wt_path.join("notes.txt")).unwrap();
        std::fs::write(wt_path.join("extra.txt"), "one\n").unwrap();
        let second = cache.collect(&f.store).unwrap();
        let c2 = second.counts.get(&task.id).expect("cached live count");
        assert_eq!(c2.at, c1.at);
        assert_eq!(c2.files, 1);
        assert_eq!(c2.added, 2);

        // Changing task.status invalidates cache key immediately and picks up the new worktree state.
        f.store
            .update_task(
                &task.id,
                TaskPatch {
                    status: Some("done".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        let third = cache.collect(&f.store).unwrap();
        let c3 = third.counts.get(&task.id).expect("invalidated live count");
        assert_eq!(c3.files, 1);
        assert_eq!(c3.added, 1);
        assert_eq!(c3.removed, 0);
        assert_eq!(c3.source, "live");

        // Verify GET /api/tasks/file-counts route uses the server's cache and returns 200.
        let (status, body) = f.request("GET", "/api/tasks/file-counts", true, &[], None);
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["counts"][&task.id]["files"], 1);
        assert_eq!(body["counts"][&task.id]["added"], 1);
        assert_eq!(body["counts"][&task.id]["source"], "live");

        // Snapshot path for merged tasks.
        f.store
            .update_task(
                &task.id,
                TaskPatch {
                    status: Some("merged".into()),
                    files_snapshot: Some(Some(vec![DiffFile {
                        path: "snap.txt".into(),
                        added: 5,
                        removed: 2,
                        binary: None,
                    }])),
                    files_snapshot_at: Some(Some(1_700_000_000_123)),
                    ..Default::default()
                },
            )
            .unwrap();
        let fourth = cache.collect(&f.store).unwrap();
        let c4 = fourth.counts.get(&task.id).expect("snapshot count");
        assert_eq!(c4.files, 1);
        assert_eq!(c4.added, 5);
        assert_eq!(c4.removed, 2);
        assert_eq!(c4.at, 1_700_000_000_123);
        assert_eq!(c4.source, "snapshot");

        let _ = worktree::remove_worktree(&repo_path, &wt_path, "task-fc", true);
    }

    #[test]
    fn test_list_agents_returns_canonical_order() {
        let f = TestFixture::new();
        let agents = f.service.list_agents();
        let ids: Vec<&str> = agents.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, vec!["codex", "qodercli", "agy", "opencode", "dsh"]);
    }
}
