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

/// Where a terminal tab gets its bytes from.
///
/// * `WorkspaceAgent` owns a Fleet session (`POST /api/terminal-sessions`), so dropping the
///   guard must `DELETE /api/terminal-sessions/:id`.
/// * `TaskTakeover` rides the server-managed PTY (`/ws/pty?taskId=`) that survives reconnects,
///   so it must never create or delete a terminal session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionTarget {
    WorkspaceAgent { agent: String, plan_id: Option<String> },
    TaskTakeover { task_id: String },
}

impl SessionTarget {
    pub fn label(&self) -> String {
        match self {
            Self::WorkspaceAgent { agent, .. } => agent.clone(),
            Self::TaskTakeover { task_id } => format!("task {task_id}"),
        }
    }

    pub fn is_task_takeover(&self) -> bool {
        matches!(self, Self::TaskTakeover { .. })
    }

    pub fn task_id(&self) -> Option<&str> {
        match self {
            Self::TaskTakeover { task_id } => Some(task_id.as_str()),
            Self::WorkspaceAgent { .. } => None,
        }
    }

    pub fn agent(&self) -> Option<&str> {
        match self {
            Self::WorkspaceAgent { agent, .. } => Some(agent.as_str()),
            Self::TaskTakeover { .. } => None,
        }
    }

    /// `GET /api/health` is only meaningful for server-owned Fleet sessions.
    pub fn tracks_instance(&self) -> bool {
        matches!(self, Self::WorkspaceAgent { .. })
    }
}

// Always release a session created by this preview, including failed WS handshakes.
struct Session { backend: Backend, id: String }
impl Drop for Session {
    fn drop(&mut self) { let _ = self.backend.request(reqwest::Method::DELETE, &format!("/api/terminal-sessions/{}", segment(&self.id)), None); }
}

/// An opened terminal transport: the socket, the key it reconnects with, and the lifecycle guard.
struct Connection {
    socket: Option<WebSocket<MaybeTlsStream<TcpStream>>>,
    /// Fleet session id (workspace) or task id (PTY takeover); used for WS reconnects.
    session_id: String,
    status: String,
    /// Owns the Fleet session; dropping it issues `DELETE /api/terminal-sessions/:id`.
    /// `None` for task takeovers, which must never create or delete a session.
    session: Option<Session>,
}

impl Connection {
    fn public_session_id(&self) -> String {
        self.session.as_ref().map(|session| session.id.clone()).unwrap_or_else(|| self.session_id.clone())
    }
}

/// Opens the transport for `target`: a Fleet session for workspace agents, a direct
/// `/ws/pty?taskId=` socket for task takeovers.
fn open_connection(backend: &Backend, target: &SessionTarget, cols: u16, rows: u16) -> Result<Connection> {
    match target {
        SessionTarget::WorkspaceAgent { agent, plan_id } => {
            let body = match plan_id {
                Some(plan_id) => json!({"agent": agent, "planId": plan_id}),
                None => json!({"agent": agent}),
            };
            let info = backend.request(reqwest::Method::POST, "/api/terminal-sessions", Some(&body))?;
            let session = Session { backend: backend.clone(), id: info["id"].as_str().context("Thiếu ID phiên")?.into() };
            let socket = connect_socket(backend, target, &session.id, cols, rows)?;
            let detail = info["cwd"].as_str().filter(|cwd| !cwd.is_empty()).unwrap_or("");
            Ok(Connection {
                socket: Some(socket),
                session_id: session.id.clone(),
                status: format!("Đã kết nối · {agent} · {detail}"),
                session: Some(session),
            })
        }
        SessionTarget::TaskTakeover { task_id } => {
            // No POST: the server's PtyManager keeps the PTY alive across reconnects.
            let socket = connect_socket(backend, target, task_id, cols, rows)?;
            Ok(Connection {
                socket: Some(socket),
                session_id: task_id.clone(),
                status: format!("Đã kết nối PTY · {task_id}"),
                session: None,
            })
        }
    }
}

/// Handle on a running terminal worker: its command channel plus a liveness flag that flips
/// as soon as the worker thread has fully finished (including its session cleanup).
type Worker = (mpsc::Sender<Command>, Arc<std::sync::atomic::AtomicBool>);

pub fn start(backend: Backend, agent: String, state: Arc<Mutex<TerminalState>>) -> mpsc::Sender<Command> {
    start_worker(backend, SessionTarget::WorkspaceAgent { agent, plan_id: None }, state).0
}

fn start_worker(backend: Backend, target: SessionTarget, state: Arc<Mutex<TerminalState>>) -> Worker {
    let (tx, rx) = mpsc::channel();
    let alive = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let flag = alive.clone();
    std::thread::spawn(move || {
        let result = run_session(backend, &target, &state, rx);
        // `run_session` owns the whole session lifetime: the DELETE guard fires inside it.
        {
            let mut s = state.lock().unwrap();
            s.active = false;
            if let Err(error) = result { s.status = error.to_string(); }
            s.dirty = true;
        }
        flag.store(false, std::sync::atomic::Ordering::SeqCst);
    });
    (tx, alive)
}

fn send(socket: &mut WebSocket<MaybeTlsStream<TcpStream>>, value: &serde_json::Value) -> Result<()> {
    socket.send(Message::Text(value.to_string().into())).context("Mất kết nối terminal")
}

/// Builds the WS handshake request for one target: `/ws/terminal?sessionId=` for Fleet sessions,
/// `/ws/pty?taskId=` for server-managed task PTYs.
fn socket_request(backend: &Backend, target: &SessionTarget, session_id: &str, cols: u16, rows: u16) -> Result<tungstenite::handshake::client::Request> {
    match target {
        SessionTarget::WorkspaceAgent { .. } => backend.websocket_request(session_id, cols, rows),
        SessionTarget::TaskTakeover { .. } => backend.pty_websocket_request(session_id, cols, rows),
    }
}

fn connect_socket(
    backend: &Backend,
    target: &SessionTarget,
    session_id: &str,
    cols: u16,
    rows: u16,
) -> Result<WebSocket<MaybeTlsStream<TcpStream>>> {
    let request = socket_request(backend, target, session_id, cols, rows)?;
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
    target: &SessionTarget,
    session_id: &str,
    initial_instance_id: Option<&str>,
    state: &Arc<Mutex<TerminalState>>,
    rx: &mpsc::Receiver<Command>,
    pending: &mut VecDeque<Command>,
) -> Result<ReconnectOutcome> {
    let agent = target.label();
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
        if let Ok(new_socket) = connect_socket(backend, target, session_id, cols, rows) {
            let mut s = state.lock().unwrap();
            let (cur_cols, cur_rows) = s.buffer.size();
            // The server replays the whole screen on reconnect, so start from a clean buffer
            // instead of appending a second copy of the output already displayed. The raw replay
            // ring is dropped too: it would only re-emit the pre-disconnect screen.
            s.buffer = TerminalBuffer::new(cur_cols, cur_rows, SCROLLBACK_LINES, REPLAY_CAP_BYTES);
            s.buffer.reset_replay();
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
    target: &SessionTarget,
    session_id: &str,
    initial_instance_id: Option<&str>,
    state: &Arc<Mutex<TerminalState>>,
    rx: &mpsc::Receiver<Command>,
    pending: &mut VecDeque<Command>,
) -> Result<bool> {
    if send(socket, payload).is_ok() {
        return Ok(true);
    }
    match attempt_reconnect(backend, target, session_id, initial_instance_id, state, rx, pending)? {
        ReconnectOutcome::Reconnected(new_socket) => {
            *socket = new_socket;
            send(socket, payload)?;
            Ok(true)
        }
        ReconnectOutcome::InstanceChanged | ReconnectOutcome::Stopped => Ok(false),
    }
}

fn run_session(backend: Backend, target: &SessionTarget, state: &Arc<Mutex<TerminalState>>, rx: mpsc::Receiver<Command>) -> Result<()> {
    let (cols, rows) = state.lock().unwrap().buffer.size();
    let mut connection = open_connection(&backend, target, cols, rows)?;
    let initial_instance_id = backend.instance_id().ok();
    let session_id = connection.session_id.clone();
    {
        let mut s = state.lock().unwrap();
        s.session_id = Some(connection.public_session_id());
        s.instance_id = initial_instance_id.clone();
        s.status = connection.status.clone();
        s.dirty = true;
    }
    // The `Connection` itself stays alive for the whole session so its `Session` guard
    // only fires `DELETE /api/terminal-sessions/:id` when this function returns.
    let mut socket = connection.socket.take().context("Thiếu kết nối terminal")?;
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
                    if !send_with_reconnect(&mut socket, &payload, &backend, target, &session_id, initial_instance_id.as_deref(), state, &rx, &mut pending)? {
                        return Ok(());
                    }
                }
                Ok(Command::Paste(data)) => {
                    let data = {
                        let s = state.lock().unwrap();
                        if s.screen().bracketed_paste() { format!("\x1b[200~{data}\x1b[201~") } else { data }
                    };
                    let payload = json!({"t":"in", "d":data});
                    if !send_with_reconnect(&mut socket, &payload, &backend, target, &session_id, initial_instance_id.as_deref(), state, &rx, &mut pending)? {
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
                        if !send_with_reconnect(&mut socket, &payload, &backend, target, &session_id, initial_instance_id.as_deref(), state, &rx, &mut pending)? {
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
                        if !send_with_reconnect(&mut socket, &payload, &backend, target, &session_id, initial_instance_id.as_deref(), state, &rx, &mut pending)? {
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
                match attempt_reconnect(&backend, target, &session_id, initial_instance_id.as_deref(), state, &rx, &mut pending)? {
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

/// Immutable per-tab view of a `TerminalManager`, ready for the Slint tab strip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalTabSnapshot {
    pub id: u64,
    pub title: String,
    pub status: String,
    pub active: bool,
    pub is_task_takeover: bool,
    pub task_id: Option<String>,
    pub agent: Option<String>,
}

struct TabSlot {
    id: u64,
    title: String,
    target: SessionTarget,
    state: Arc<Mutex<TerminalState>>,
    sender: mpsc::Sender<Command>,
    alive: Arc<std::sync::atomic::AtomicBool>,
}

impl TabSlot {
    fn is_alive(&self) -> bool {
        self.alive.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn snapshot(&self, active: bool) -> TerminalTabSnapshot {
        let status = self.state.lock().map(|state| state.status.clone()).unwrap_or_default();
        TerminalTabSnapshot {
            id: self.id,
            title: self.title.clone(),
            status,
            active,
            is_task_takeover: self.target.is_task_takeover(),
            task_id: self.target.task_id().map(str::to_string),
            agent: self.target.agent().map(str::to_string),
        }
    }
}

/// Keeps every terminal tab alive while the user switches tabs or leaves the terminal page.
/// Switching never stops the background session: its reader thread keeps draining the socket and
/// appending to its own `TerminalBuffer`, so returning to a tab shows the accumulated output.
pub struct TerminalManager {
    tabs: Vec<TabSlot>,
    active_tab_id: Option<u64>,
    next_id: u64,
}

impl Default for TerminalManager {
    fn default() -> Self {
        Self::new()
    }
}

impl TerminalManager {
    pub fn new() -> Self {
        Self { tabs: Vec::new(), active_tab_id: None, next_id: 1 }
    }

    fn spawn(&mut self, backend: Backend, target: SessionTarget, title: String) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let state = Arc::new(Mutex::new(TerminalState::new()));
        {
            let mut guard = state.lock().unwrap();
            guard.active = true;
            guard.status = "Đang mở phiên...".into();
        }
        let (sender, alive) = start_worker(backend, target.clone(), state.clone());
        self.tabs.push(TabSlot { id, title, target, state, sender, alive });
        self.active_tab_id = Some(id);
        id
    }

    pub fn open_workspace_tab(&mut self, backend: Backend, agent: String, plan_id: Option<String>, title: String) -> u64 {
        let target = SessionTarget::WorkspaceAgent { agent, plan_id };
        self.spawn(backend, target, title)
    }

    /// Reuses the live tab for the same task instead of opening a duplicate PTY viewer.
    pub fn open_task_pty_tab(&mut self, backend: Backend, task_id: String, title: String) -> u64 {
        if let Some(existing) = self
            .tabs
            .iter()
            .find(|tab| tab.target.task_id() == Some(task_id.as_str()) && tab.state.lock().map(|state| state.active).unwrap_or(false))
        {
            let id = existing.id;
            self.select_tab(id);
            return id;
        }
        self.spawn(backend, SessionTarget::TaskTakeover { task_id }, title)
    }

    pub fn select_tab(&mut self, tab_id: u64) -> bool {
        if !self.tabs.iter().any(|tab| tab.id == tab_id) {
            return false;
        }
        self.active_tab_id = Some(tab_id);
        // Force an immediate repaint of the buffered screen (drawing the accumulated output that
        // arrived while this tab was in the background) and drop the raw replay ring that was
        // already consumed when the tab was first attached. Other tabs keep running untouched.
        if let Some(tab) = self.tabs.iter().find(|tab| tab.id == tab_id)
            && let Ok(mut state) = tab.state.lock()
        {
            state.buffer.reset_replay();
            state.dirty = true;
        }
        true
    }

    pub fn active_tab_id(&self) -> Option<u64> {
        self.active_tab_id
    }

    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    pub fn active_state(&self) -> Option<Arc<Mutex<TerminalState>>> {
        let id = self.active_tab_id?;
        self.tabs.iter().find(|tab| tab.id == id).map(|tab| tab.state.clone())
    }

    /// Raw bytes buffered for the active tab, for re-attaching a detached terminal view
    /// without losing output that arrived while it was hidden.
    pub fn active_replay(&self) -> Vec<u8> {
        self.active_state().and_then(|state| state.lock().ok().map(|state| state.buffer.replay_bytes())).unwrap_or_default()
    }

    pub fn active_sender(&self) -> Option<mpsc::Sender<Command>> {
        let id = self.active_tab_id?;
        self.tabs.iter().find(|tab| tab.id == id).map(|tab| tab.sender.clone())
    }

    pub fn send_to_active(&self, cmd: Command) -> bool {
        self.active_sender().is_some_and(|sender| sender.send(cmd).is_ok())
    }

    pub fn tab_snapshots(&self) -> Vec<TerminalTabSnapshot> {
        self.tabs.iter().map(|tab| tab.snapshot(self.active_tab_id == Some(tab.id))).collect()
    }

    /// Stops exactly one tab: a workspace tab's `Session` guard then `DELETE`s its Fleet session.
    pub fn close_tab(&mut self, tab_id: u64) -> bool {
        let Some(index) = self.tabs.iter().position(|tab| tab.id == tab_id) else { return false };
        let tab = self.tabs.remove(index);
        let _ = tab.sender.send(Command::Stop);
        drop(tab);
        if self.active_tab_id == Some(tab_id) {
            let next = self.tabs.get(index).or_else(|| self.tabs.last()).map(|tab| tab.id);
            match next {
                Some(id) => {
                    self.select_tab(id);
                }
                None => self.active_tab_id = None,
            }
        }
        true
    }

    /// Best-effort clean shutdown on app exit: stop every tab and wait for its worker thread to
    /// finish (which runs the session DELETE) so no Fleet session is abandoned mid-flight.
    pub fn shutdown_all(&mut self, timeout: Duration) {
        for tab in &self.tabs {
            let _ = tab.sender.send(Command::Stop);
        }
        let deadline = Instant::now() + timeout;
        for tab in &self.tabs {
            while tab.is_alive() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        self.tabs.clear();
        self.active_tab_id = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::num::NonZeroU16;
    use std::sync::atomic::{AtomicBool, Ordering};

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

    // ---------------------------------------------------------------------------------------
    // Multi-tab fixture server: serves health, session create/delete and both WS endpoints,
    // pushing a distinct line per tab so tests can prove background tabs keep buffering.
    // ---------------------------------------------------------------------------------------

    struct FixtureServer {
        addr: std::net::SocketAddr,
        requests: Arc<Mutex<Vec<String>>>,
        shutdown: Arc<AtomicBool>,
        server: Option<std::thread::JoinHandle<()>>,
    }

    impl FixtureServer {
        fn start() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(false).unwrap();
            let addr = listener.local_addr().unwrap();
            let requests = Arc::new(Mutex::new(Vec::new()));
            let shutdown = Arc::new(AtomicBool::new(false));
            let log = requests.clone();
            let stop = shutdown.clone();
            let server = std::thread::spawn(move || {
                for incoming in listener.incoming() {
                    if stop.load(Ordering::SeqCst) { break; }
                    let Ok(mut stream) = incoming else { break };
                    let mut peek = [0u8; 512];
                    let n = stream.peek(&mut peek).unwrap_or(0);
                    let head = String::from_utf8_lossy(&peek[..n]).into_owned();
                    if head.starts_with("GET /ws/pty?taskId=") {
                        let task_id = head
                            .split("taskId=")
                            .nth(1)
                            .and_then(|rest| rest.split('&').next())
                            .unwrap_or("unknown")
                            .to_string();
                        log.lock().unwrap().push(format!("WS-PTY {task_id}"));
                        std::thread::spawn(move || {
                            let mut ws = tungstenite::accept(stream).unwrap();
                            let _ = ws.send(Message::Text(format!(r#"{{"t":"out","d":"PTY {task_id}\r\n"}}"#).into()));
                            let _ = ws.get_mut().set_read_timeout(Some(Duration::from_millis(50)));
                            loop {
                                match ws.read() {
                                    Err(tungstenite::Error::Io(ref err))
                                        if matches!(err.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
                                    Ok(Message::Close(_)) | Err(_) => break,
                                    Ok(_) => {}
                                }
                            }
                        });
                        continue;
                    }
                    if head.starts_with("GET /ws/terminal?") {
                        
                        let session = head
                            .split("sessionId=")
                            .nth(1)
                            .and_then(|rest| rest.split('&').next())
                            .unwrap_or("unknown")
                            .to_string();
                        log.lock().unwrap().push(format!("WS-TERM {session}"));
                        std::thread::spawn(move || {
                            let mut ws = tungstenite::accept(stream).unwrap();
                            let _ = ws.send(Message::Text(format!(r#"{{"t":"out","d":"TAB {session}\r\n"}}"#).into()));
                            let _ = ws.get_mut().set_read_timeout(Some(Duration::from_millis(50)));
                            loop {
                                match ws.read() {
                                    Err(tungstenite::Error::Io(ref err))
                                        if matches!(err.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
                                    Ok(Message::Close(_)) | Err(_) => break,
                                    Ok(_) => {}
                                }
                            }
                        });
                        continue;
                    }
                    let request = read_http_head(&mut stream);
                    let first = request.lines().next().unwrap_or_default().to_string();
                    log.lock().unwrap().push(first.clone());
                    if first.starts_with("POST /api/terminal-sessions") {
                        send_http(&mut stream, "200 OK", r#"{"id":"sess-a","cwd":"C:\\tmp"}"#);
                    } else if first.starts_with("GET /api/health") {
                        send_http(&mut stream, "200 OK", r#"{"ok":true,"instanceId":"inst-tabs"}"#);
                    } else if first.starts_with("DELETE /api/terminal-sessions/") {
                        send_http(&mut stream, "204 No Content", "");
                    } else {
                        send_http(&mut stream, "404 Not Found", "{}");
                    }
                }
            });
            Self { addr, requests, shutdown, server: Some(server) }
        }

        fn backend(&self) -> Backend {
            Backend::new(&format!("http://{}", self.addr), "fixture-token").unwrap()
        }

        fn requests(&self) -> Vec<String> {
            self.requests.lock().unwrap().clone()
        }
    }

    impl Drop for FixtureServer {
        fn drop(&mut self) {
            self.shutdown.store(true, Ordering::SeqCst);
            // Wake the blocking accept loop with a throwaway connection, then let it exit.
            let _ = std::net::TcpStream::connect(self.addr);
            if let Some(server) = self.server.take() {
                let _ = server.join();
            }
        }
    }

    fn wait_until(mut condition: impl FnMut() -> bool, timeout: Duration, label: &str) {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if condition() { return; }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("Timed out waiting for {label}");
    }

    fn screen_of(state: &Arc<Mutex<TerminalState>>) -> String {
        state.lock().unwrap().screen().contents()
    }

    #[test]
    fn manager_keeps_background_tab_output_while_switching_tabs() {
        let server = FixtureServer::start();
        let mut manager = TerminalManager::new();

        let workspace = manager.open_workspace_tab(server.backend(), "codex".into(), Some("plan-7".into()), "codex".into());
        let takeover = manager.open_task_pty_tab(server.backend(), "task-42".into(), "task 42".into());
        assert_ne!(workspace, takeover);
        assert_eq!(manager.len(), 2);
        // Newest tab becomes active.
        assert_eq!(manager.active_tab_id(), Some(takeover));

                let workspace_state = manager.tabs.iter().find(|tab| tab.id == workspace).unwrap().state.clone();
        let takeover_state = manager.tabs.iter().find(|tab| tab.id == takeover).unwrap().state.clone();
        wait_until(|| screen_of(&workspace_state).contains("TAB sess-a"), Duration::from_secs(5), "workspace output");
        wait_until(|| screen_of(&takeover_state).contains("PTY task-42"), Duration::from_secs(5), "pty output");

        // Switch to tab 1 and check the accumulated buffer is still intact and marked dirty.
        assert!(manager.select_tab(workspace));
        assert_eq!(manager.active_tab_id(), Some(workspace));
        assert!(workspace_state.lock().unwrap().dirty);
        assert!(screen_of(&workspace_state).contains("TAB sess-a"));

        // Switch back and forth: neither session may be stopped or lose content.
        assert!(manager.select_tab(takeover));
        assert!(manager.select_tab(workspace));
        assert!(screen_of(&workspace_state).contains("TAB sess-a"));
        assert!(screen_of(&takeover_state).contains("PTY task-42"));
        assert!(workspace_state.lock().unwrap().active, "background workspace tab must stay alive");
        assert!(takeover_state.lock().unwrap().active, "background pty tab must stay alive");
        assert!(manager.select_tab(9999) == false);

        // Takeover tab must have opened the PTY socket and never created a terminal session.
        let requests = server.requests();
        assert!(requests.iter().any(|req| req == "WS-PTY task-42"), "requests: {requests:?}");
        assert!(requests.iter().any(|req| req == "WS-TERM sess-a"), "requests: {requests:?}");
        assert_eq!(requests.iter().filter(|req| req.starts_with("POST /api/terminal-sessions")).count(), 1, "requests: {requests:?}");

        assert!(manager.send_to_active(Command::Search(String::new())));
        // Tab switch drops the consumed raw replay ring but keeps the accumulated screen buffer.
        assert!(manager.active_replay().is_empty());
        assert_eq!(manager.active_state().map(|state| state.lock().unwrap().session_id.clone()), Some(Some("sess-a".into())));
        let snapshots = manager.tab_snapshots();
        assert_eq!(snapshots.len(), 2);
        let active: Vec<_> = snapshots.iter().filter(|snapshot| snapshot.active).collect();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].id, workspace);
        let pty_tab = snapshots.iter().find(|snapshot| snapshot.id == takeover).unwrap();
        assert!(pty_tab.is_task_takeover);
        assert_eq!(pty_tab.task_id.as_deref(), Some("task-42"));
        assert!(pty_tab.agent.is_none());
        let ws_tab = snapshots.iter().find(|snapshot| snapshot.id == workspace).unwrap();
        assert!(!ws_tab.is_task_takeover);
        assert_eq!(ws_tab.agent.as_deref(), Some("codex"));
        assert_eq!(ws_tab.title, "codex");

        manager.shutdown_all(Duration::from_secs(5));
        assert!(manager.is_empty());
        assert_eq!(manager.active_tab_id(), None);
    }

    #[test]
    fn reopening_same_task_reuses_existing_tab() {
        let server = FixtureServer::start();
        let mut manager = TerminalManager::new();
        let first = manager.open_task_pty_tab(server.backend(), "task-77".into(), "task 77".into());
        let second = manager.open_task_pty_tab(server.backend(), "task-77".into(), "task 77 again".into());
        assert_eq!(first, second);
        assert_eq!(manager.len(), 1);
        assert_eq!(manager.active_tab_id(), Some(first));
        // Only one PTY socket was opened for the same task.
        wait_until(|| server.requests().iter().any(|req| req == "WS-PTY task-77"), Duration::from_secs(5), "pty socket");
        assert_eq!(server.requests().iter().filter(|req| req.starts_with("WS-PTY")).count(), 1);
        manager.shutdown_all(Duration::from_secs(5));
    }

    #[test]
    fn closing_one_tab_deletes_only_its_session_and_moves_active() {
        let server = FixtureServer::start();
        let mut manager = TerminalManager::new();
        let workspace = manager.open_workspace_tab(server.backend(), "codex".into(), None, "codex".into());
        let takeover = manager.open_task_pty_tab(server.backend(), "task-9".into(), "task 9".into());
        let workspace_state = manager.tabs.iter().find(|tab| tab.id == workspace).unwrap().state.clone();
        let takeover_state = manager.tabs.iter().find(|tab| tab.id == takeover).unwrap().state.clone();
        wait_until(|| workspace_state.lock().map(|state| state.active && state.session_id.is_some()).unwrap_or(false), Duration::from_secs(5), "workspace session");
        wait_until(|| takeover_state.lock().unwrap().active, Duration::from_secs(5), "pty session");

        assert!(manager.select_tab(workspace));
        assert!(manager.close_tab(workspace));
        assert!(!manager.close_tab(workspace), "closing twice must report false");
        assert_eq!(manager.len(), 1);
        assert_eq!(manager.active_tab_id(), Some(takeover));
        // The workspace session's Drop guard issues the DELETE; the pty tab is untouched.
        wait_until(
            || server.requests().iter().any(|req| req.starts_with("DELETE /api/terminal-sessions/sess-a")),
            Duration::from_secs(5),
            "DELETE of closed session",
        );
        assert_eq!(server.requests().iter().filter(|req| req.starts_with("DELETE /api/terminal-sessions")).count(), 1);
        assert!(takeover_state.lock().unwrap().active, "pty tab must keep running");
        wait_until(
            || !workspace_state.lock().unwrap().active,
            Duration::from_secs(5),
            "workspace tab inactive",
        );
        manager.shutdown_all(Duration::from_secs(5));
        assert!(manager.is_empty());
    }

    #[test]
    fn task_takeover_reconnects_without_creating_a_session() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let session_posts = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let posts = session_posts.clone();
        let server_stop = stop.clone();
        let server = std::thread::spawn(move || {
            let mut pty_sockets = 0usize;
            for incoming in listener.incoming() {
                if server_stop.load(Ordering::SeqCst) { break; }
                let Ok(mut stream) = incoming else { break };
                let mut peek = [0u8; 512];
                let n = stream.peek(&mut peek).unwrap_or(0);
                let head = String::from_utf8_lossy(&peek[..n]).into_owned();
                if head.starts_with("GET /ws/pty?taskId=") {
                    pty_sockets += 1;
                    let idx = pty_sockets;
                    let ws_stop = server_stop.clone();
                    std::thread::spawn(move || {
                        let mut ws = tungstenite::accept(stream).unwrap();
                        if idx == 1 {
                            let _ = ws.send(Message::Text(r#"{"t":"out","d":"OWNER\r\n"}"#.into()));
                            std::thread::sleep(Duration::from_millis(60));
                            drop(ws);
                        } else {
                            // Server keeps the same PTY for the task and replays its whole screen,
                            // which is exactly why the pre-disconnect buffer must be replaced.
                            let _ = ws.send(Message::Text(r#"{"t":"out","d":"OWNER\r\nREJOINED\r\n"}"#.into()));
                            let _ = ws.get_mut().set_read_timeout(Some(Duration::from_millis(50)));
                            while !ws_stop.load(Ordering::SeqCst) {
                                match ws.read() {
                                    Err(tungstenite::Error::Io(ref err))
                                        if matches!(err.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
                                    Ok(Message::Close(_)) | Err(_) => break,
                                    Ok(_) => {}
                                }
                            }
                        }
                    });
                } else {
                    let request = read_http_head(&mut stream);
                    let first = request.lines().next().unwrap_or_default().to_string();
                    if first.starts_with("POST /api/terminal-sessions") {
                        posts.store(true, Ordering::SeqCst);
                        send_http(&mut stream, "200 OK", r#"{"id":"nope","cwd":"C:\\tmp"}"#);
                    } else if first.starts_with("GET /api/health") {
                        send_http(&mut stream, "200 OK", r#"{"ok":true,"instanceId":"inst-pty"}"#);
                    } else {
                        send_http(&mut stream, "404 Not Found", "{}");
                    }
                }
            }
        });

        let backend = Backend::new(&format!("http://{addr}"), "fixture-token").unwrap();
        let state = Arc::new(Mutex::new(TerminalState::new()));
        state.lock().unwrap().active = true;
        let (tx, _alive) = start_worker(backend, SessionTarget::TaskTakeover { task_id: "task-reconnect".into() }, state.clone());

        wait_until(
            || {
                let s = state.lock().unwrap();
                s.status == "Đã nối lại · task task-reconnect" && s.screen().contents().contains("REJOINED")
            },
            Duration::from_secs(5),
            "pty reconnect",
        );
        // The reconnect path rebuilds the buffer from the server's full replay, so the pre-drop
        // screen is replaced (not appended) and the replayed screen never double-counts.
        assert_eq!(state.lock().unwrap().screen().contents().matches("REJOINED").count(), 1);
        assert_eq!(state.lock().unwrap().screen().contents().matches("OWNER").count(), 1);
        assert!(!session_posts.load(Ordering::SeqCst), "task takeover must not POST terminal-sessions");
        let _ = tx.send(Command::Stop);
        wait_until(|| !state.lock().unwrap().active, Duration::from_secs(5), "pty shutdown");
        stop.store(true, Ordering::SeqCst);
        let _ = std::net::TcpStream::connect(addr);
        server.join().unwrap();

        let empty = TerminalManager::new();
        assert!(!empty.send_to_active(Command::Input("x".into())));
    }

    #[test]
    fn workspace_tab_sends_plan_id_and_task_replacements_do_not_mention_agent() {
        let target = SessionTarget::WorkspaceAgent { agent: "qodercli".into(), plan_id: Some("plan-1".into()) };
        assert_eq!(target.label(), "qodercli");
        assert_eq!(target.agent(), Some("qodercli"));
        assert_eq!(target.task_id(), None);
        assert!(!target.is_task_takeover());
        let takeover = SessionTarget::TaskTakeover { task_id: "j1".into() };
        assert_eq!(takeover.label(), "task j1");
        assert_eq!(takeover.agent(), None);
        assert_eq!(takeover.task_id(), Some("j1"));
        assert!(takeover.is_task_takeover());
        assert!(target.tracks_instance());
        assert!(!takeover.tracks_instance());
        // Both endpoints stay wired to the matching `Backend` helper.
        let backend = Backend::new("http://127.0.0.1:4500", "fixture-token").unwrap();
        assert!(backend.pty_websocket_request("j1", 80, 24).unwrap().uri().to_string().contains("/ws/pty?taskId=j1"));
    }
}