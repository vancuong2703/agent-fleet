use crate::backend::{Backend, segment};
use crate::term_session::{TerminalBuffer, encode_key, mouse_wheel_bytes};
use anyhow::{Context, Result, bail};
use serde_json::json;
use std::{
    collections::VecDeque,
    net::TcpStream,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};
use tungstenite::{Message, WebSocket, stream::MaybeTlsStream};

const SCROLLBACK_LINES: usize = 4000;
const REPLAY_CAP_BYTES: usize = 200 * 1024;
const RECONNECT_MAX_ATTEMPTS: usize = 3;
const RECONNECT_DELAY: Duration = Duration::from_millis(250);

pub enum Command {
    Input(String),
    Paste(String),
    Resize(u16, u16),
    Scroll(i32),
    Search(String),
    Stop,
}

pub struct TerminalState {
    pub buffer: TerminalBuffer,
    pub dirty: bool,
    pub status: String,
    pub active: bool,
    pub search_query: String,
    pub search_hits: usize,
    pub search_status: String,
    pub session_id: Option<String>,
    pub instance_id: Option<String>,
}

impl TerminalState {
    pub fn new() -> Self {
        Self {
            buffer: TerminalBuffer::new(80, 24, SCROLLBACK_LINES, REPLAY_CAP_BYTES),
            dirty: true,
            status: "Chưa mở phiên".into(),
            active: false,
            search_query: String::new(),
            search_hits: 0,
            search_status: String::new(),
            session_id: None,
            instance_id: None,
        }
    }

    pub fn screen(&self) -> &vt100::Screen {
        self.buffer.parser.screen()
    }

    pub fn apply_search(&mut self, query: String) {
        if query.is_empty() {
            self.search_query.clear();
            self.search_hits = 0;
            self.search_status.clear();
        } else {
            let hits = self.buffer.search_visible_and_scrollback(&query, false);
            self.search_query = query;
            self.search_hits = hits.len();
            self.search_status = if hits.is_empty() {
                "Không tìm thấy".into()
            } else {
                format!("{} kết quả", hits.len())
            };
        }
        self.dirty = true;
    }
}

// Always release a session created by this preview, including failed WS handshakes.
struct Session { backend: Backend, id: String }
impl Drop for Session {
    fn drop(&mut self) { let _ = self.backend.request(reqwest::Method::DELETE, &format!("/api/terminal-sessions/{}", segment(&self.id)), None); }
}

pub fn start(backend: Backend, agent: String, state: Arc<Mutex<TerminalState>>) -> mpsc::Sender<Command> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let result = run(backend, agent, &state, rx);
        let mut s = state.lock().unwrap();
        s.active = false;
        if let Err(error) = result { s.status = error.to_string(); }
        s.dirty = true;
    });
    tx
}

fn send(socket: &mut WebSocket<MaybeTlsStream<TcpStream>>, value: &serde_json::Value) -> Result<()> {
    socket.send(Message::Text(value.to_string().into())).context("Mất kết nối terminal")
}

fn connect_socket(
    backend: &Backend,
    session_id: &str,
    cols: u16,
    rows: u16,
) -> Result<WebSocket<MaybeTlsStream<TcpStream>>> {
    let request = backend.websocket_request(session_id, cols, rows)?;
    let (mut socket, _) = tungstenite::connect(request)
        .map_err(|_| anyhow::anyhow!("Không kết nối được WebSocket terminal"))?;
    if let MaybeTlsStream::Plain(stream) = socket.get_mut() {
        stream.set_read_timeout(Some(Duration::from_millis(20)))?;
        stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    }
    Ok(socket)
}

enum ReconnectOutcome {
    Reconnected(WebSocket<MaybeTlsStream<TcpStream>>),
    InstanceChanged,
    Stopped,
}

fn drain_stop_or_queue(rx: &mpsc::Receiver<Command>, pending: &mut VecDeque<Command>) -> bool {
    loop {
        match rx.try_recv() {
            Ok(Command::Stop) | Err(mpsc::TryRecvError::Disconnected) => return false,
            Ok(cmd) => pending.push_back(cmd),
            Err(mpsc::TryRecvError::Empty) => return true,
        }
    }
}

fn wait_or_stop(rx: &mpsc::Receiver<Command>, pending: &mut VecDeque<Command>, total: Duration) -> bool {
    let deadline = Instant::now() + total;
    loop {
        if !drain_stop_or_queue(rx, pending) {
            return false;
        }
        let now = Instant::now();
        if now >= deadline {
            return true;
        }
        std::thread::sleep((deadline - now).min(Duration::from_millis(25)));
    }
}

fn attempt_reconnect(
    backend: &Backend,
    agent: &str,
    session_id: &str,
    initial_instance_id: Option<&str>,
    state: &Arc<Mutex<TerminalState>>,
    rx: &mpsc::Receiver<Command>,
    pending: &mut VecDeque<Command>,
) -> Result<ReconnectOutcome> {
    for attempt in 0..RECONNECT_MAX_ATTEMPTS {
        if !drain_stop_or_queue(rx, pending) {
            state.lock().unwrap().status = "Đã dừng phiên".into();
            return Ok(ReconnectOutcome::Stopped);
        }
        if attempt > 0 && !wait_or_stop(rx, pending, RECONNECT_DELAY) {
            state.lock().unwrap().status = "Đã dừng phiên".into();
            return Ok(ReconnectOutcome::Stopped);
        }
        match backend.instance_id() {
            Ok(new_id) => {
                if let Some(orig_id) = initial_instance_id
                    && new_id != orig_id
                {
                    let mut s = state.lock().unwrap();
                    s.status = "Mất phiên · server Fleet đã đổi instance".into();
                    s.dirty = true;
                    return Ok(ReconnectOutcome::InstanceChanged);
                }
            }
            Err(_) if initial_instance_id.is_some() => continue,
            Err(_) => {}
        }
        let (cols, rows) = state.lock().unwrap().buffer.size();
        if let Ok(new_socket) = connect_socket(backend, session_id, cols, rows) {
            let mut s = state.lock().unwrap();
            let (cur_cols, cur_rows) = s.buffer.size();
            s.buffer = TerminalBuffer::new(cur_cols, cur_rows, SCROLLBACK_LINES, REPLAY_CAP_BYTES);
            s.status = format!("Đã nối lại · {agent}");
            s.dirty = true;
            return Ok(ReconnectOutcome::Reconnected(new_socket));
        }
    }
    bail!("Mất kết nối terminal; bấm Mở để tạo phiên mới")
}

fn send_with_reconnect(
    socket: &mut WebSocket<MaybeTlsStream<TcpStream>>,
    payload: &serde_json::Value,
    backend: &Backend,
    agent: &str,
    session_id: &str,
    initial_instance_id: Option<&str>,
    state: &Arc<Mutex<TerminalState>>,
    rx: &mpsc::Receiver<Command>,
    pending: &mut VecDeque<Command>,
) -> Result<bool> {
    if send(socket, payload).is_ok() {
        return Ok(true);
    }
    match attempt_reconnect(backend, agent, session_id, initial_instance_id, state, rx, pending)? {
        ReconnectOutcome::Reconnected(new_socket) => {
            *socket = new_socket;
            send(socket, payload)?;
            Ok(true)
        }
        ReconnectOutcome::InstanceChanged | ReconnectOutcome::Stopped => Ok(false),
    }
}

fn run(backend: Backend, agent: String, state: &Arc<Mutex<TerminalState>>, rx: mpsc::Receiver<Command>) -> Result<()> {
    let info = backend.request(reqwest::Method::POST, "/api/terminal-sessions", Some(&json!({"agent": agent})))?;
    let session = Session { backend: backend.clone(), id: info["id"].as_str().context("Thiếu ID phiên")?.into() };
    let initial_instance_id = backend.instance_id().ok();
    let (cols, rows) = state.lock().unwrap().buffer.size();
    let mut socket = connect_socket(&backend, &session.id, cols, rows)?;
    {
        let mut s = state.lock().unwrap();
        s.session_id = Some(session.id.clone());
        s.instance_id = initial_instance_id.clone();
        s.status = format!("Đã kết nối · {agent} · {}", info["cwd"].as_str().unwrap_or(""));
        s.dirty = true;
    }
    let mut pending = VecDeque::new();
    loop {
        loop {
            let next_cmd = if let Some(cmd) = pending.pop_front() {
                Ok(cmd)
            } else {
                rx.try_recv()
            };
            match next_cmd {
                Ok(Command::Input(data)) => {
                    {
                        let mut s = state.lock().unwrap();
                        s.buffer.scroll_lines(0);
                        s.dirty = true;
                    }
                    let payload = json!({"t":"in", "d":data});
                    if !send_with_reconnect(&mut socket, &payload, &backend, &agent, &session.id, initial_instance_id.as_deref(), state, &rx, &mut pending)? {
                        return Ok(());
                    }
                }
                Ok(Command::Paste(data)) => {
                    let data = {
                        let s = state.lock().unwrap();
                        if s.screen().bracketed_paste() { format!("\x1b[200~{data}\x1b[201~") } else { data }
                    };
                    let payload = json!({"t":"in", "d":data});
                    if !send_with_reconnect(&mut socket, &payload, &backend, &agent, &session.id, initial_instance_id.as_deref(), state, &rx, &mut pending)? {
                        return Ok(());
                    }
                }
                Ok(Command::Resize(cols, rows)) => {
                    let changed = {
                        let mut s = state.lock().unwrap();
                        let changed = s.buffer.resize_if_changed(cols, rows);
                        if changed { s.dirty = true; }
                        changed
                    };
                    if changed {
                        let payload = json!({"t":"resize", "cols":cols, "rows":rows});
                        if !send_with_reconnect(&mut socket, &payload, &backend, &agent, &session.id, initial_instance_id.as_deref(), state, &rx, &mut pending)? {
                            return Ok(());
                        }
                    }
                }
                Ok(Command::Scroll(delta)) => {
                    let wheel_data = {
                        let mut s = state.lock().unwrap();
                        let mouse_mode = s.screen().mouse_protocol_mode();
                        let alt_screen = s.screen().alternate_screen();
                        if delta != 0 && (mouse_mode != vt100::MouseProtocolMode::None || alt_screen) {
                            // Slint passes positive delta for scroll-up; mouse_wheel_bytes expects negative for up.
                            let bytes = mouse_wheel_bytes(mouse_mode, alt_screen, -delta, 1, 1);
                            String::from_utf8(bytes).ok().filter(|d| !d.is_empty())
                        } else {
                            s.buffer.scroll_lines(delta);
                            s.dirty = true;
                            None
                        }
                    };
                    if let Some(data) = wheel_data {
                        let payload = json!({"t":"in", "d":data});
                        if !send_with_reconnect(&mut socket, &payload, &backend, &agent, &session.id, initial_instance_id.as_deref(), state, &rx, &mut pending)? {
                            return Ok(());
                        }
                    }
                }
                Ok(Command::Search(query)) => {
                    state.lock().unwrap().apply_search(query);
                }
                Ok(Command::Stop) | Err(mpsc::TryRecvError::Disconnected) => {
                    let _ = socket.close(None);
                    state.lock().unwrap().status = "Đã dừng phiên".into();
                    return Ok(());
                }
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        match socket.read() {
            Ok(Message::Text(text)) => {
                let value: serde_json::Value = serde_json::from_str(text.as_str())?;
                let mut s = state.lock().unwrap();
                if value["t"] == "out" {
                    if let Some(data) = value["d"].as_str() {
                        s.buffer.feed_bytes(data.as_bytes());
                        s.dirty = true;
                    }
                } else if value["t"] == "exit" {
                    s.status = format!("Phiên đã kết thúc · {}", value["code"]);
                    return Ok(());
                }
            }
            Err(tungstenite::Error::Io(e)) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {},
            Ok(Message::Close(_)) | Err(_) => {
                match attempt_reconnect(&backend, &agent, &session.id, initial_instance_id.as_deref(), state, &rx, &mut pending)? {
                    ReconnectOutcome::Reconnected(new_socket) => socket = new_socket,
                    ReconnectOutcome::InstanceChanged | ReconnectOutcome::Stopped => return Ok(()),
                }
            }
            Ok(_) => { let _ = socket.flush(); }
        }
    }
}

pub fn key(text: &str, ctrl: bool, alt: bool, shift: bool, application: bool) -> Option<String> {
    encode_key(text, ctrl, alt, shift, application)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::num::NonZeroU16;

    fn nz(n: u16) -> NonZeroU16 { NonZeroU16::new(n.max(1)).unwrap() }

    #[test]
    fn preserves_terminal_state_across_chunk_boundaries() {
        let mut p = vt100::Parser::new(nz(4), nz(20), 10);
        p.process(b"\x1b[3"); p.process(b"1mRED\x1b[0m\r\n");
        for byte in "Tiếng Việt".as_bytes() { p.process(&[*byte]); }
        assert!(p.screen().contents().contains("Tiếng Việt"));
        assert_eq!(p.screen().cell(0, 0).unwrap().fgcolor(), vt100::Color::Idx(1));
        p.process(b"\x1b[?1049hALT"); assert!(p.screen().alternate_screen());
        p.process(b"\x1b[?1049l"); assert!(p.screen().contents().contains("RED"));
        p.set_size(nz(6), nz(30)); assert_eq!(p.screen().size(), (nz(6), nz(30)));
    }

    #[test]
    fn maps_terminal_input_and_cursor_modes() {
        assert_eq!(key("c", true, false, false, false).as_deref(), Some("\x03"));
        let up: slint::SharedString = slint::platform::Key::UpArrow.into();
        assert_eq!(key(&up, false, false, false, true).as_deref(), Some("\x1bOA"));
        assert_eq!(key(&up, false, false, false, false).as_deref(), Some("\x1b[A"));
        let tab: slint::SharedString = slint::platform::Key::Tab.into();
        assert_eq!(key(&tab, false, false, true, false).as_deref(), Some("\x1b[Z"));
        assert_eq!(key("Tiếng Việt", false, false, false, false).as_deref(), Some("Tiếng Việt"));
    }

    #[test]
    fn search_updates_hits_and_status() {
        let mut s = TerminalState::new();
        s.buffer.feed_bytes("Alpha line\r\nBeta Tiếng Việt\r\nAlpha again\r\n".as_bytes());
        s.dirty = false;
        s.apply_search("alpha".into());
        assert_eq!(s.search_hits, 2);
        assert_eq!(s.search_status, "2 kết quả");
        assert!(s.dirty);

        s.apply_search("tiếng việt".into());
        assert_eq!(s.search_hits, 1);
        assert_eq!(s.search_status, "1 kết quả");

        s.apply_search("missing".into());
        assert_eq!(s.search_hits, 0);
        assert_eq!(s.search_status, "Không tìm thấy");

        s.apply_search(String::new());
        assert_eq!(s.search_hits, 0);
        assert_eq!(s.search_status, "");
    }

    fn read_http_head(stream: &mut TcpStream) -> String {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 512];
        while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = stream.read(&mut chunk).unwrap_or(0);
            if n == 0 { break; }
            buf.extend_from_slice(&chunk[..n]);
        }
        String::from_utf8_lossy(&buf).into_owned()
    }

    fn send_http(stream: &mut TcpStream, status: &str, body: &str) {
        let resp = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = stream.write_all(resp.as_bytes());
        let _ = stream.flush();
    }

    #[test]
    fn reconnects_on_same_instance_and_replays_without_duplicating_output() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (ws_msg_tx, ws_msg_rx) = mpsc::channel::<String>();

        let server = std::thread::spawn(move || {
            let mut ws_count = 0usize;
            for incoming in listener.incoming() {
                let mut stream = match incoming {
                    Ok(s) => s,
                    Err(_) => break,
                };
                let mut peek = [0u8; 256];
                let n = stream.peek(&mut peek).unwrap_or(0);
                let head_preview = String::from_utf8_lossy(&peek[..n]);
                if head_preview.starts_with("GET /ws/terminal") {
                    ws_count += 1;
                    let idx = ws_count;
                    let tx = ws_msg_tx.clone();
                    std::thread::spawn(move || {
                        let mut ws = tungstenite::accept(stream).unwrap();
                        if idx == 1 {
                            ws.send(Message::Text(r#"{"t":"out","d":"LINE1\r\n"}"#.into())).unwrap();
                            std::thread::sleep(Duration::from_millis(50));
                            // Abruptly close socket to trigger unexpected disconnect.
                            drop(ws);
                        } else {
                            // Replay entire buffer on reconnect, then switch to alt-screen on demand.
                            ws.send(Message::Text(r#"{"t":"out","d":"LINE1\r\nLINE2\r\n"}"#.into())).unwrap();
                            let _ = ws.get_mut().set_read_timeout(Some(Duration::from_millis(50)));
                            let deadline = Instant::now() + Duration::from_secs(3);
                            while Instant::now() < deadline {
                                match ws.read() {
                                    Ok(Message::Text(t)) => {
                                        let text = t.to_string();
                                        if text.contains("go-alt") {
                                            let _ = ws.send(Message::Text(r#"{"t":"out","d":"\u001b[?1049hALT"}"#.into()));
                                        }
                                        let _ = tx.send(text);
                                    }
                                    Ok(Message::Close(_)) => break,
                                    Err(tungstenite::Error::Io(e))
                                        if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
                                    Err(_) => break,
                                    _ => {}
                                }
                            }
                        }
                    });
                } else {
                    let req = read_http_head(&mut stream);
                    if req.starts_with("POST /api/terminal-sessions") {
                        send_http(&mut stream, "200 OK", r#"{"id":"sess-1","cwd":"C:\\tmp"}"#);
                    } else if req.starts_with("GET /api/health") {
                        send_http(&mut stream, "200 OK", r#"{"ok":true,"instanceId":"inst-same"}"#);
                    } else if req.starts_with("DELETE /api/terminal-sessions/sess-1") {
                        send_http(&mut stream, "204 No Content", "");
                        break;
                    } else {
                        send_http(&mut stream, "404 Not Found", "{}");
                    }
                }
            }
        });

        let backend = Backend::new(&format!("http://{addr}"), "fixture-token").unwrap();
        let state = Arc::new(Mutex::new(TerminalState::new()));
        state.lock().unwrap().active = true;
        let tx = start(backend, "codex".into(), state.clone());

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let s = state.lock().unwrap();
            if s.status == "Đã nối lại · codex" && s.screen().contents().contains("LINE2") {
                assert_eq!(s.session_id.as_deref(), Some("sess-1"));
                assert_eq!(s.instance_id.as_deref(), Some("inst-same"));
                // Replay must not duplicate LINE1.
                assert_eq!(s.screen().contents().matches("LINE1").count(), 1);
                break;
            }
            assert!(Instant::now() < deadline, "Timed out waiting for reconnect; status={}", s.status);
            drop(s);
            std::thread::sleep(Duration::from_millis(20));
        }

        tx.send(Command::Input("go-alt".into())).unwrap();
        loop {
            let s = state.lock().unwrap();
            if s.screen().alternate_screen() {
                break;
            }
            assert!(Instant::now() < deadline, "Timed out waiting for alternate screen");
            drop(s);
            std::thread::sleep(Duration::from_millis(20));
        }

        // Scroll in alternate screen sends mouse_wheel_bytes (Up arrow on positive delta),
        // and duplicate resize is skipped.
        tx.send(Command::Resize(80, 24)).unwrap();
        tx.send(Command::Resize(90, 28)).unwrap();
        tx.send(Command::Resize(90, 28)).unwrap();
        tx.send(Command::Scroll(1)).unwrap();

        let mut received = Vec::new();
        let msg_deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < msg_deadline {
            if let Ok(msg) = ws_msg_rx.recv_timeout(Duration::from_millis(50)) {
                received.push(msg);
                if received.iter().any(|m| m.contains(r#""t":"resize""#))
                    && received.iter().any(|m| m.contains(r#""t":"in""#) && m.contains(r#"\u001b[A"#))
                {
                    break;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(50));
        while let Ok(msg) = ws_msg_rx.try_recv() {
            received.push(msg);
        }
        assert_eq!(received.iter().filter(|m| m.contains(r#""t":"resize""#)).count(), 1);
        assert!(received.iter().any(|m| m.contains(r#""t":"in""#) && m.contains(r#"\u001b[A"#)));

        tx.send(Command::Stop).unwrap();
        while state.lock().unwrap().active && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!state.lock().unwrap().active);
        server.join().unwrap();
    }

    #[test]
    fn exits_cleanly_when_server_instance_id_changes() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        let server = std::thread::spawn(move || {
            let mut health_calls = 0usize;
            for incoming in listener.incoming() {
                let mut stream = match incoming {
                    Ok(s) => s,
                    Err(_) => break,
                };
                let mut peek = [0u8; 256];
                let n = stream.peek(&mut peek).unwrap_or(0);
                let head_preview = String::from_utf8_lossy(&peek[..n]);
                if head_preview.starts_with("GET /ws/terminal") {
                    let mut ws = tungstenite::accept(stream).unwrap();
                    ws.send(Message::Text(r#"{"t":"out","d":"hi"}"#.into())).unwrap();
                    std::thread::sleep(Duration::from_millis(40));
                    drop(ws);
                } else {
                    let req = read_http_head(&mut stream);
                    if req.starts_with("POST /api/terminal-sessions") {
                        send_http(&mut stream, "200 OK", r#"{"id":"sess-2","cwd":"C:\\tmp"}"#);
                    } else if req.starts_with("GET /api/health") {
                        health_calls += 1;
                        let body = if health_calls == 1 {
                            r#"{"ok":true,"instanceId":"inst-old"}"#
                        } else {
                            r#"{"ok":true,"instanceId":"inst-new"}"#
                        };
                        send_http(&mut stream, "200 OK", body);
                    } else if req.starts_with("DELETE /api/terminal-sessions/sess-2") {
                        send_http(&mut stream, "204 No Content", "");
                        break;
                    } else {
                        send_http(&mut stream, "404 Not Found", "{}");
                    }
                }
            }
        });

        let backend = Backend::new(&format!("http://{addr}"), "fixture-token").unwrap();
        let state = Arc::new(Mutex::new(TerminalState::new()));
        state.lock().unwrap().active = true;
        let _tx = start(backend, "codex".into(), state.clone());

        let deadline = Instant::now() + Duration::from_secs(5);
        while state.lock().unwrap().active && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let s = state.lock().unwrap();
        assert!(!s.active);
        assert_eq!(s.status, "Mất phiên · server Fleet đã đổi instance");
        drop(s);
        server.join().unwrap();
    }
}
