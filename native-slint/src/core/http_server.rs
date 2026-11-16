//! HTTP/1.1 + WebSocket `/ws` server compatible with `server/api.ts` (Wave 2).

use std::collections::HashMap;
use std::io::{self, Cursor, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use serde_json::{json, Value};
use tungstenite::Message;

use crate::core::service::{RetryTaskOptions, RunTaskOptions, TaskService};
use crate::core::store::Store;
use crate::core::{now_ms, CoreBus, FleetError};
use crate::protocol::{
    AgentModelList, TaskFileCount, TaskFileCountsResponse,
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
        Ok(Self {
            listener,
            bound_port,
            token,
            instance_id,
            store,
            service,
            bus,
            shutdown_flag: Arc::new(AtomicBool::new(false)),
            threads: Arc::new(Mutex::new(Vec::new())),
        })
    }

    pub fn port(&self) -> u16 {
        self.bound_port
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

fn send_json(
    stream: &mut TcpStream,
    status_code: u16,
    reason_phrase: &str,
    body: &Value,
    keep_alive: bool,
) -> io::Result<()> {
    let bytes = serde_json::to_vec(body)?;
    send_response(
        stream,
        status_code,
        reason_phrase,
        &[("Content-Type", "application/json; charset=utf-8")],
        &bytes,
        keep_alive,
    )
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
            handle_websocket(prefixed, bus, shutdown_flag);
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
            &query_params,
            &body_bytes,
            token,
            instance_id,
            store,
            service,
            server_handle,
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
        .set_read_timeout(Some(Duration::from_millis(50)));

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

        match rx.recv_timeout(Duration::from_millis(100)) {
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

fn dispatch_request(
    method: &str,
    path: &str,
    query_params: &[(String, String)],
    body_bytes: &[u8],
    token: &str,
    instance_id: &str,
    store: &Store,
    service: &Arc<TaskService>,
    server_handle: &ServerHandle,
    stream: &mut TcpStream,
    keep_alive: bool,
) -> Result<bool, FleetError> {
    let segs: Vec<&str> = path.trim_matches('/').split('/').collect();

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
        let resp = get_file_counts(store)?;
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

        let command_policy = match obj.get("commandPolicy") {
            Some(v) => {
                let s = v.as_str().ok_or_else(|| {
                    FleetError::bad_request("body/commandPolicy must be string")
                })?;
                if !matches!(s, "ask" | "check-only" | "auto") {
                    return Err(FleetError::bad_request("Invalid command policy"));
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
                let mut cmds = Vec::new();
                for item in arr {
                    let s = item.as_str().ok_or_else(|| {
                        FleetError::bad_request(
                            "Allowed commands must be up to 64 nonempty single-line commands",
                        )
                    })?;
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
                let mut dirs = Vec::new();
                for item in arr {
                    let s = item.as_str().ok_or_else(|| {
                        FleetError::bad_request(
                            "Allowed read directories must be up to 64 paths",
                        )
                    })?;
                    dirs.push(s.to_string());
                }
                Some(dirs)
            }
            None => None,
        };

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

        let command_policy = match obj.get("commandPolicy") {
            Some(v) => {
                let s = v.as_str().ok_or_else(|| {
                    FleetError::bad_request("body/commandPolicy must be string")
                })?;
                if !matches!(s, "ask" | "check-only" | "auto") {
                    return Err(FleetError::bad_request("Invalid command policy"));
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
                let mut cmds = Vec::new();
                for item in arr {
                    let s = item.as_str().ok_or_else(|| {
                        FleetError::bad_request(
                            "Allowed commands must be up to 64 nonempty single-line commands",
                        )
                    })?;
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
                let mut dirs = Vec::new();
                for item in arr {
                    let s = item.as_str().ok_or_else(|| {
                        FleetError::bad_request(
                            "Allowed read directories must be up to 64 paths",
                        )
                    })?;
                    dirs.push(s.to_string());
                }
                Some(dirs)
            }
            None => None,
        };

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

    // 16. GET /api/tasks/:id/reviews
    if method == "GET" && segs.len() == 4 && segs[0] == "api" && segs[1] == "tasks" && segs[3] == "reviews" {
        let id = segs[2];
        let _task = store
            .get_task(id)
            .map_err(|e| FleetError::internal(e.to_string()))?
            .ok_or_else(|| FleetError::not_found(format!("Task not found: {id}")))?;
        send_json(stream, 200, "OK", &json!([]), keep_alive)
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

    // 23. GET /api/agents/:id/models
    if method == "GET" && segs.len() == 4 && segs[0] == "api" && segs[1] == "agents" && segs[3] == "models" {
        let id = segs[2];
        if !matches!(id, "codex" | "qodercli" | "agy" | "opencode" | "dsh") {
            return Err(FleetError::bad_request(
                "params/id must be equal to one of the allowed values",
            ));
        }
        let list = AgentModelList {
            agent: id.to_string(),
            default_model: None,
            verified: false,
            fetched_at: None,
            models: vec![],
        };
        let val = serde_json::to_value(&list).map_err(|e| FleetError::internal(e.to_string()))?;
        send_json(stream, 200, "OK", &val, keep_alive)
            .map_err(|e| FleetError::internal(e.to_string()))?;
        return Ok(keep_alive);
    }

    // 24. GET /api/agents/:id/reasoning
    if method == "GET" && segs.len() == 4 && segs[0] == "api" && segs[1] == "agents" && segs[3] == "reasoning" {
        let id = segs[2];
        if !matches!(id, "codex" | "qodercli" | "agy" | "opencode" | "dsh") {
            return Err(FleetError::bad_request(
                "params/id must be equal to one of the allowed values",
            ));
        }
        let model = query_get(query_params, "model")
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let reasoning = service.reasoning_options(id, model);
        let val = serde_json::to_value(&reasoning).map_err(|e| FleetError::internal(e.to_string()))?;
        send_json(stream, 200, "OK", &val, keep_alive)
            .map_err(|e| FleetError::internal(e.to_string()))?;
        return Ok(keep_alive);
    }

    // 25. GET /api/connections
    if method == "GET" && segs == ["api", "connections"] {
        send_json(stream, 200, "OK", &json!([]), keep_alive)
            .map_err(|e| FleetError::internal(e.to_string()))?;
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

fn get_file_counts(store: &Store) -> Result<TaskFileCountsResponse, FleetError> {
    let tasks = store
        .list_tasks(None, None)
        .map_err(|e| FleetError::internal(e.to_string()))?;
    let mut counts = HashMap::new();

    for task in tasks {
        if task.status == "merged" || task.status == "discarded" {
            if let Some(ref files) = task.files_snapshot {
                let at = task.files_snapshot_at.or(task.finished_at).unwrap_or(0);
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
                counts.insert(
                    task.id.clone(),
                    TaskFileCount {
                        files: files.len() as u64,
                        binary,
                        added,
                        removed,
                        at,
                        source: "snapshot".to_string(),
                    },
                );
            }
        } else if let Ok(Some(plan)) = store.get_plan(&task.plan_id) {
            let worktree_dir = Path::new(&task.worktree_path);
            if worktree_dir.exists() {
                if let Ok((files, _patch)) =
                    crate::core::worktree::diff_worktree(worktree_dir, &plan.base_branch)
                {
                    let mut binary = 0u64;
                    let mut added = 0u64;
                    let mut removed = 0u64;
                    for f in &files {
                        if f.binary.unwrap_or(false) {
                            binary += 1;
                        } else {
                            added += f.added;
                            removed += f.removed;
                        }
                    }
                    counts.insert(
                        task.id.clone(),
                        TaskFileCount {
                            files: files.len() as u64,
                            binary,
                            added,
                            removed,
                            at: now_ms(),
                            source: "live".to_string(),
                        },
                    );
                }
            }
        }
    }

    Ok(TaskFileCountsResponse { counts })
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
        fn new() -> Self {
            let id = TEST_PORT_COUNTER.fetch_add(1, Ordering::SeqCst);
            let temp_dir = std::env::temp_dir().join(format!("fleet_core_test_{id}_{}", now_ms()));
            let _ = std::fs::create_dir_all(&temp_dir);
            let paths = crate::core::CorePaths::from_dir(temp_dir.clone()).unwrap();
            let store = Arc::new(Store::open(paths.clone()).unwrap());
            let bus = CoreBus::new();
            let config = crate::core::FleetConfig::default();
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

        // 3. GET /api/agents returns adapters
        let (status, val) = f.request("GET", "/api/agents", true, &[], None);
        assert_eq!(status, 200);
        let agents = val.as_array().unwrap();
        assert_eq!(agents.len(), 6);

        // 4. GET /api/agents/codex/models returns AgentModelList
        let (status, val) = f.request("GET", "/api/agents/codex/models", true, &[], None);
        assert_eq!(status, 200);
        assert_eq!(val["agent"], "codex");
        assert!(val["models"].as_array().unwrap().is_empty());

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
}
