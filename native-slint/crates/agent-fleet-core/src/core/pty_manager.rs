//! Server-owned ConPTY sessions. WebSocket detach never owns process lifetime.
#![allow(dead_code)] // Wired into HTTP and worktree guards in Wave 2.

use crate::core::{FleetError, now_ms, random_hex};
use crate::protocol::TerminalSessionInfo;
use crate::win_pty::{OwnedPty, PtyConfig, is_pid_alive};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

pub const MAX_BUFFER: usize = 200 * 1024;
pub const DEFAULT_MAX_SESSIONS: usize = 8;
pub const DEFAULT_UNCLAIMED_TTL_MS: u64 = 60_000;
pub const DEFAULT_RECONNECT_GRACE_MS: u64 = 300_000;

#[derive(Clone, Debug)]
pub struct PtyTarget {
    pub cmd: String,
    pub args: Vec<String>,
    pub cwd: String,
    pub env: Vec<(String, String)>,
}
fn io_error(e: std::io::Error) -> FleetError {
    FleetError::internal(e.to_string())
}
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|p| p.into_inner())
}
struct SessionState {
    buffer: String,
    subscribers: Vec<mpsc::Sender<Vec<u8>>>,
    exit_subscribers: Vec<mpsc::Sender<u32>>,
    exit_code: Option<u32>,
}
type ExitCallback = Box<dyn Fn(&PtySession) + Send + Sync>;
/// A live process handle can be shared by multiple sockets, independently of their lifetime.
pub struct PtySession {
    pid: u32,
    pty: Mutex<Option<OwnedPty>>,
    state: Mutex<SessionState>,
    on_exited: ExitCallback,
}
impl PtySession {
    fn spawn(
        target: PtyTarget,
        cols: i16,
        rows: i16,
        on_exited: ExitCallback,
    ) -> Result<Arc<Self>, FleetError> {
        let mut env = vec![
            ("PWD".into(), target.cwd.clone()),
            ("TERM".into(), "xterm-256color".into()),
            ("COLORTERM".into(), "truecolor".into()),
        ];
        env.extend(target.env);
        let mut pty = OwnedPty::spawn(PtyConfig {
            cmd: &target.cmd,
            args: &target.args,
            cwd: Some(Path::new(&target.cwd)),
            cols,
            rows,
            env_overrides: &env,
        })
        .map_err(io_error)?;
        let rx = pty.take_output_rx().expect("new PTY has output receiver");
        let session = Arc::new(Self {
            pid: pty.pid(),
            pty: Mutex::new(Some(pty)),
            state: Mutex::new(SessionState {
                buffer: "\x1b[0m\x1b[49m".into(),
                subscribers: vec![],
                exit_subscribers: vec![],
                exit_code: None,
            }),
            on_exited,
        });
        let weak = Arc::downgrade(&session);
        thread::spawn(move || {
            let mut pending = Vec::new();
            let mut exited = None;
            loop {
                let chunk = rx.recv_timeout(Duration::from_millis(20));
                let Some(session) = weak.upgrade() else {
                    break;
                };
                let eof = matches!(chunk, Err(mpsc::RecvTimeoutError::Disconnected));
                if let Ok(bytes) = chunk {
                    pending.extend(bytes);
                }
                let text = decode_output(&mut pending, eof);
                if !text.is_empty() {
                    session.publish(&text);
                }
                let code = lock(&session.pty)
                    .as_ref()
                    .and_then(|p| p.try_wait().ok().flatten())
                    .or_else(|| session.exit_code());
                if let Some(code) = code {
                    let (_, since) = *exited.get_or_insert((code, Instant::now()));
                    if eof || since.elapsed() >= Duration::from_secs(2) {
                        let tail = decode_output(&mut pending, true);
                        if !tail.is_empty() {
                            session.publish(&tail);
                        }
                        // Release the job even if the main process exited leaving descendants.
                        if let Some(mut pty) = lock(&session.pty).take() {
                            pty.shutdown();
                        }
                        session.finish(code);
                        break;
                    }
                } else if eof {
                    // A closed output pipe is not necessarily process exit. Continue polling.
                    thread::sleep(Duration::from_millis(20));
                }
            }
        });
        Ok(session)
    }
    fn publish(&self, text: &str) {
        let mut state = lock(&self.state);
        state.buffer.push_str(text);
        trim_buffer(&mut state.buffer);
        state
            .subscribers
            .retain(|s| s.send(text.as_bytes().to_vec()).is_ok());
    }
    fn finish(&self, code: u32) {
        let mut state = lock(&self.state);
        if state.exit_code.is_some() {
            return;
        }
        state.exit_code = Some(code);
        for tx in state.exit_subscribers.drain(..) {
            let _ = tx.send(code);
        }
        state.subscribers.clear();
        drop(state);
        (self.on_exited)(self);
    }
    pub fn pid(&self) -> u32 {
        self.pid
    }
    pub fn exit_code(&self) -> Option<u32> {
        lock(&self.state).exit_code
    }
    pub fn buffer(&self) -> String {
        lock(&self.state).buffer.clone()
    }
    /// Register and replay under the same lock, so output cannot be lost or reordered.
    pub fn subscribe(&self) -> mpsc::Receiver<Vec<u8>> {
        let (tx, rx) = mpsc::channel();
        let mut state = lock(&self.state);
        let _ = tx.send(state.buffer.as_bytes().to_vec());
        if state.exit_code.is_none() {
            state.subscribers.push(tx);
        }
        rx
    }
    pub fn subscribe_exit(&self) -> mpsc::Receiver<u32> {
        let (tx, rx) = mpsc::channel();
        let mut state = lock(&self.state);
        if let Some(code) = state.exit_code {
            let _ = tx.send(code);
        } else {
            state.exit_subscribers.push(tx);
        }
        rx
    }
    pub fn write(&self, data: &[u8]) -> Result<(), FleetError> {
        if self.exit_code().is_some() {
            return Ok(());
        }
        if let Some(pty) = lock(&self.pty).as_ref() {
            pty.write_all(data).map_err(io_error)?;
        }
        Ok(())
    }
    pub fn resize(&self, cols: i16, rows: i16) -> Result<(), FleetError> {
        if self.exit_code().is_some() {
            return Ok(());
        }
        if let Some(pty) = lock(&self.pty).as_ref() {
            pty.resize(cols, rows).map_err(io_error)?;
        }
        Ok(())
    }
    pub fn kill(&self) {
        let mut pty = lock(&self.pty).take();
        let code = pty
            .as_ref()
            .and_then(|p| p.try_wait().ok().flatten())
            .unwrap_or(0);
        if let Some(pty) = pty.as_mut() {
            pty.shutdown();
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while is_pid_alive(self.pid) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        self.finish(code);
    }
}
fn trim_buffer(buffer: &mut String) {
    if buffer.len() <= MAX_BUFFER {
        return;
    }
    let mut start = buffer.len() - MAX_BUFFER;
    while !buffer.is_char_boundary(start) {
        start += 1;
    }
    buffer.drain(..start);
}
/// Hold incomplete UTF-8 between pipe chunks; replace malformed sequences only once known.
fn decode_output(pending: &mut Vec<u8>, eof: bool) -> String {
    let mut text = String::new();
    let mut used = 0;
    while used < pending.len() {
        match std::str::from_utf8(&pending[used..]) {
            Ok(s) => {
                text.push_str(s);
                used = pending.len();
            }
            Err(e) => {
                let end = used + e.valid_up_to();
                text.push_str(std::str::from_utf8(&pending[used..end]).expect("valid prefix"));
                used = end;
                match e.error_len() {
                    Some(n) => {
                        text.push('\u{fffd}');
                        used += n;
                    }
                    None if eof => {
                        text.push('\u{fffd}');
                        used = pending.len();
                    }
                    None => break,
                }
            }
        }
    }
    pending.drain(..used);
    text
}

type Sessions = BTreeMap<String, Arc<PtySession>>;
#[derive(Default)]
pub struct PtyManager {
    sessions: Arc<Mutex<Sessions>>,
}
impl PtyManager {
    pub fn new() -> Self {
        Self::default()
    }
    /// Resolver is invoked only for a new process; attach reuses the current process.
    pub fn open_or_attach<F>(
        &self,
        task_id: &str,
        target_fn: F,
        cols: i16,
        rows: i16,
    ) -> Result<Arc<PtySession>, FleetError>
    where
        F: FnOnce() -> Result<PtyTarget, FleetError>,
    {
        let mut sessions = lock(&self.sessions);
        if let Some(existing) = sessions.get(task_id).filter(|s| s.exit_code().is_none()) {
            existing.resize(cols, rows)?;
            return Ok(existing.clone());
        }
        let target = target_fn()?;
        let weak = Arc::downgrade(&self.sessions);
        let id = task_id.to_owned();
        let session = PtySession::spawn(
            target,
            cols,
            rows,
            Box::new(move |exited| {
                if let Some(sessions) = weak.upgrade() {
                    let mut sessions = lock(&sessions);
                    if sessions
                        .get(&id)
                        .is_some_and(|s| std::ptr::eq(s.as_ref(), exited))
                    {
                        sessions.remove(&id);
                    }
                }
            }),
        )?;
        sessions.insert(task_id.into(), session.clone());
        Ok(session)
    }
    pub fn get(&self, task_id: &str) -> Option<Arc<PtySession>> {
        lock(&self.sessions)
            .get(task_id)
            .filter(|s| s.exit_code().is_none())
            .cloned()
    }
    pub fn subscribe(&self, task_id: &str) -> Option<mpsc::Receiver<Vec<u8>>> {
        self.get(task_id).map(|s| s.subscribe())
    }
    pub fn write(&self, task_id: &str, data: &[u8]) -> Result<(), FleetError> {
        self.get(task_id)
            .ok_or_else(|| FleetError::not_found(format!("Terminal not found: {task_id}")))?
            .write(data)
    }
    pub fn resize(&self, task_id: &str, cols: i16, rows: i16) -> Result<(), FleetError> {
        self.get(task_id)
            .ok_or_else(|| FleetError::not_found(format!("Terminal not found: {task_id}")))?
            .resize(cols, rows)
    }
    pub fn kill(&self, task_id: &str) {
        let session = lock(&self.sessions).remove(task_id);
        if let Some(session) = session {
            session.kill();
        }
    }
    pub fn kill_all(&self) {
        let sessions = std::mem::take(&mut *lock(&self.sessions));
        for session in sessions.into_values() {
            session.kill();
        }
    }
}
impl Drop for PtyManager {
    fn drop(&mut self) {
        self.kill_all();
    }
}

struct TerminalRecord {
    info: TerminalSessionInfo,
    session: Arc<PtySession>,
    connections: usize,
    ttl_deadline: Option<Instant>,
    grace_deadline: Option<Instant>,
}
impl TerminalRecord {
    fn expired(&self, now: Instant) -> bool {
        self.session.exit_code().is_some()
            || self.ttl_deadline.is_some_and(|d| d <= now)
            || self.grace_deadline.is_some_and(|d| d <= now)
    }
}
struct DashboardInner {
    pty: Arc<PtyManager>,
    records: Mutex<BTreeMap<String, TerminalRecord>>,
    max_sessions: usize,
    unclaimed_ttl_ms: u64,
    reconnect_grace_ms: u64,
}
impl DashboardInner {
    fn reap(&self) {
        let mut records = lock(&self.records);
        let now = Instant::now();
        let ids: Vec<_> = records
            .iter()
            .filter(|(_, r)| r.expired(now))
            .map(|(id, _)| id.clone())
            .collect();
        for id in &ids {
            records.remove(id);
        }
        drop(records);
        for id in ids {
            self.pty.kill(&id);
        }
    }
}
pub struct TerminalAttach {
    pub record: TerminalSessionInfo,
    pub session: Arc<PtySession>,
}
pub struct DashboardTerminals {
    inner: Arc<DashboardInner>,
}
impl DashboardTerminals {
    pub fn new(pty: Arc<PtyManager>) -> Self {
        Self::with_limits(
            pty,
            DEFAULT_MAX_SESSIONS,
            DEFAULT_UNCLAIMED_TTL_MS,
            DEFAULT_RECONNECT_GRACE_MS,
        )
    }
    pub fn with_limits(
        pty: Arc<PtyManager>,
        max_sessions: usize,
        unclaimed_ttl_ms: u64,
        reconnect_grace_ms: u64,
    ) -> Self {
        let inner = Arc::new(DashboardInner {
            pty,
            records: Mutex::new(BTreeMap::new()),
            max_sessions,
            unclaimed_ttl_ms,
            reconnect_grace_ms,
        });
        let weak = Arc::downgrade(&inner);
        // One weak-owned timer loop, rather than a sleeping thread for every attach.
        thread::spawn(move || {
            loop {
                thread::sleep(Duration::from_millis(20));
                let Some(inner) = weak.upgrade() else {
                    break;
                };
                inner.reap();
            }
        });
        Self { inner }
    }
    /// The caller resolves and validates this target on the server; never pass client argv here.
    pub fn create(
        &self,
        target: PtyTarget,
        agent: &str,
        title: &str,
        plan_id: Option<&str>,
        task_id: Option<&str>,
    ) -> Result<TerminalSessionInfo, FleetError> {
        self.inner.reap();
        let mut records = lock(&self.inner.records);
        if records.len() >= self.inner.max_sessions {
            return Err(FleetError::conflict(format!(
                "Đã đủ {} phiên terminal đang mở.",
                self.inner.max_sessions
            )));
        }
        let id = format!("term-{}", random_hex(12).map_err(FleetError::from)?);
        let clean_title: String = title
            .chars()
            .map(|c| {
                if c <= '\u{1f}' || c == '\u{7f}' {
                    ' '
                } else {
                    c
                }
            })
            .collect();
        let info = TerminalSessionInfo {
            id: id.clone(),
            agent: agent.into(),
            title: clean_title.trim().chars().take(160).collect(),
            cwd: target.cwd.clone(),
            source: if task_id.is_some() {
                "task"
            } else if plan_id.is_some() {
                "plan"
            } else {
                "workspace"
            }
            .into(),
            plan_id: plan_id.map(str::to_owned),
            task_id: task_id.map(str::to_owned),
            created_at: now_ms(),
            connected: false,
            reconnect_grace_ms: self.inner.reconnect_grace_ms,
        };
        let session = self
            .inner
            .pty
            .open_or_attach(&id, || Ok(target), 80, 24)
            .map_err(|e| {
                FleetError::agent_unavailable(format!(
                    "Không mở được terminal cho {agent}: {}",
                    e.message
                ))
            })?;
        records.insert(
            id,
            TerminalRecord {
                info: info.clone(),
                session,
                connections: 0,
                ttl_deadline: Some(
                    Instant::now() + Duration::from_millis(self.inner.unclaimed_ttl_ms),
                ),
                grace_deadline: None,
            },
        );
        Ok(info)
    }
    pub fn attach(
        &self,
        session_id: &str,
        cols: i16,
        rows: i16,
    ) -> Result<Option<TerminalAttach>, FleetError> {
        self.inner.reap();
        let mut records = lock(&self.inner.records);
        let Some(record) = records.get_mut(session_id) else {
            return Ok(None);
        };
        record.session.resize(cols, rows)?;
        record.ttl_deadline = None;
        record.grace_deadline = None;
        record.connections += 1;
        record.info.connected = true;
        Ok(Some(TerminalAttach {
            record: record.info.clone(),
            session: record.session.clone(),
        }))
    }
    pub fn detach(&self, session_id: &str) {
        if let Some(record) = lock(&self.inner.records).get_mut(session_id) {
            record.connections = record.connections.saturating_sub(1);
            if record.connections == 0 {
                record.info.connected = false;
                record.grace_deadline =
                    Some(Instant::now() + Duration::from_millis(self.inner.reconnect_grace_ms));
            }
        }
    }
    pub fn delete(&self, session_id: &str) -> bool {
        let removed = lock(&self.inner.records).remove(session_id).is_some();
        if removed {
            self.inner.pty.kill(session_id);
        }
        removed
    }
    pub fn get(&self, session_id: &str) -> Option<TerminalSessionInfo> {
        self.inner.reap();
        lock(&self.inner.records)
            .get(session_id)
            .map(|r| r.info.clone())
    }
    pub fn list(&self) -> Vec<TerminalSessionInfo> {
        self.inner.reap();
        let mut infos: Vec<_> = lock(&self.inner.records)
            .values()
            .map(|r| r.info.clone())
            .collect();
        infos.sort_by_key(|i| i.created_at);
        infos
    }
    pub fn close_for_task(&self, task_id: &str) {
        let ids: Vec<_> = lock(&self.inner.records)
            .iter()
            .filter(|(_, r)| r.info.task_id.as_deref() == Some(task_id))
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            self.delete(&id);
        }
    }
    pub fn close_all(&self) {
        let records = std::mem::take(&mut *lock(&self.inner.records));
        for id in records.keys() {
            self.inner.pty.kill(id);
        }
    }
}
impl Drop for DashboardTerminals {
    fn drop(&mut self) {
        self.close_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::win_pty::find_node_binary;
    fn target() -> PtyTarget {
        let root = crate::core::find_repo_root_from(env!("CARGO_MANIFEST_DIR"))
            .expect("repo root from CARGO_MANIFEST_DIR");
        PtyTarget {
            cmd: find_node_binary()
                .expect("node is required for the real ConPTY fixture")
                .to_string_lossy()
                .into_owned(),
            args: vec![
                root.join("test/fixtures/renew/pty-echo.mjs")
                    .to_string_lossy()
                    .into_owned(),
            ],
            cwd: root.to_string_lossy().into_owned(),
            env: vec![],
        }
    }
    fn wait_output(rx: &mpsc::Receiver<Vec<u8>>, needle: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut output = String::new();
        while Instant::now() < deadline {
            if let Ok(bytes) = rx.recv_timeout(Duration::from_millis(50)) {
                output.push_str(&String::from_utf8(bytes).unwrap());
            }
            if output.contains(needle) {
                return output;
            }
        }
        panic!("PTY output did not contain {needle:?}: {output:?}");
    }
    fn wait_until(mut predicate: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if predicate() {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(predicate(), "timed out waiting for PTY lifecycle");
    }
    #[test]
    fn utf8_streaming_and_byte_bounded_replay() {
        let bytes = "aTiếng Việt🙂".as_bytes();
        let mut pending = Vec::new();
        let mut output = String::new();
        for b in bytes {
            pending.push(*b);
            output.push_str(&decode_output(&mut pending, false));
        }
        assert_eq!(output, "aTiếng Việt🙂");
        assert!(pending.is_empty());
        pending.extend([0xff, 0xf0, 0x9f]);
        assert_eq!(decode_output(&mut pending, false), "�");
        assert_eq!(decode_output(&mut pending, true), "�");
        let mut buffer = "🙂".repeat(MAX_BUFFER / 4 + 1);
        buffer.push('a');
        trim_buffer(&mut buffer);
        assert!(buffer.len() <= MAX_BUFFER);
        assert!(buffer.ends_with('a'));
        assert!(!buffer.contains('�'));
    }
    #[test]
    fn real_takeover_attach_resize_exit_and_kill_all() {
        let manager = PtyManager::new();
        let first = manager
            .open_or_attach("takeover", || Ok(target()), 80, 24)
            .unwrap();
        let rx = first.subscribe();
        assert!(wait_output(&rx, "PTY-READY").starts_with("\x1b[0m\x1b[49m"));
        manager.write("takeover", b"ping-pty\r").unwrap();
        wait_output(&rx, "ECHO:ping-pty");
        drop(rx);
        let attached = manager
            .open_or_attach(
                "takeover",
                || panic!("reattach must not resolve or spawn"),
                100,
                30,
            )
            .unwrap();
        assert!(Arc::ptr_eq(&first, &attached));
        assert!(wait_output(&attached.subscribe(), "ECHO:ping-pty").contains("PTY-READY"));
        manager.resize("takeover", 100, 30).unwrap();
        manager.resize("takeover", 0, -1).unwrap();
        let exit = first.subscribe_exit();
        manager.write("takeover", b"exit-now\r").unwrap();
        assert_eq!(exit.recv_timeout(Duration::from_secs(10)).unwrap(), 0);
        wait_until(|| manager.get("takeover").is_none());
        assert!(!is_pid_alive(first.pid()));
        assert_eq!(
            first
                .subscribe_exit()
                .recv_timeout(Duration::from_secs(1))
                .unwrap(),
            0
        );
        let a = manager
            .open_or_attach("a", || Ok(target()), 80, 24)
            .unwrap();
        let b = manager
            .open_or_attach("b", || Ok(target()), 80, 24)
            .unwrap();
        wait_output(&a.subscribe(), "PTY-READY");
        wait_output(&b.subscribe(), "PTY-READY");
        manager.kill_all();
        assert!(manager.get("a").is_none());
        assert!(manager.get("b").is_none());
        assert!(!is_pid_alive(a.pid()));
        assert!(!is_pid_alive(b.pid()));
        assert!(a.exit_code().is_some());
        assert!(b.exit_code().is_some());
        manager.kill("missing");
    }
    #[test]
    fn kill_all_terminates_owned_descendants_even_with_external_session_handles() {
        let manager = PtyManager::new();
        let mut tree = target();
        tree.args[0] = crate::core::find_repo_root_from(env!("CARGO_MANIFEST_DIR"))
            .expect("repo root from CARGO_MANIFEST_DIR")
            .join("test/fixtures/renew/pty-tree.mjs")
            .to_string_lossy()
            .into_owned();
        let session = manager.open_or_attach("tree", || Ok(tree), 80, 24).unwrap();
        let banner = wait_output(&session.subscribe(), "PTY_READY");
        let start =
            banner.find("GRANDCHILD_PID=").expect("grandchild marker") + "GRANDCHILD_PID=".len();
        let pid: u32 = banner[start..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>()
            .parse()
            .unwrap();
        assert!(is_pid_alive(pid));
        let pids = lock(&session.pty).as_ref().unwrap().job_pids().unwrap();
        assert!(pids.contains(&pid));
        assert!(pids.contains(&session.pid()));
        manager.kill_all();
        wait_until(|| pids.iter().all(|pid| !is_pid_alive(*pid)));
        assert!(session.exit_code().is_some());
    }
    #[test]
    fn dashboard_real_replay_multiple_connections_delete_and_task_close() {
        let manager = Arc::new(PtyManager::new());
        let dashboard = DashboardTerminals::new(manager.clone());
        let info = dashboard
            .create(
                target(),
                "codex",
                "\n Echo\u{7f} ",
                Some("plan"),
                Some("task"),
            )
            .unwrap();
        assert_eq!(info.id.len(), 29);
        assert!(info.id.starts_with("term-"));
        assert!(info.id[5..].bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(info.source, "task");
        assert_eq!(info.title, "Echo");
        assert!(!info.connected);
        let a = dashboard.attach(&info.id, 80, 24).unwrap().unwrap();
        let rx = a.session.subscribe();
        wait_output(&rx, "PTY-READY");
        a.session.write(b"ping-pty\r").unwrap();
        wait_output(&rx, "ECHO:ping-pty");
        dashboard.detach(&info.id);
        drop(rx);
        assert!(!dashboard.get(&info.id).unwrap().connected);
        assert!(is_pid_alive(a.session.pid()));
        let b = dashboard.attach(&info.id, 100, 30).unwrap().unwrap();
        assert!(Arc::ptr_eq(&a.session, &b.session));
        let replay = wait_output(&b.session.subscribe(), "ECHO:ping-pty");
        assert!(replay.contains("PTY-READY"));
        let c = dashboard.attach(&info.id, 100, 30).unwrap().unwrap();
        dashboard.detach(&info.id);
        assert!(dashboard.get(&info.id).unwrap().connected);
        assert!(dashboard.delete(&info.id));
        assert!(!dashboard.delete(&info.id));
        assert!(dashboard.attach(&info.id, 80, 24).unwrap().is_none());
        assert!(!is_pid_alive(c.session.pid()));
        let task = dashboard
            .create(target(), "codex", "Task", None, Some("t-one"))
            .unwrap();
        let task_session = manager.get(&task.id).unwrap();
        let other = dashboard
            .create(target(), "codex", "Other", None, Some("t-two"))
            .unwrap();
        let other_session = manager.get(&other.id).unwrap();
        dashboard.close_for_task("t-one");
        assert!(!is_pid_alive(task_session.pid()));
        assert!(is_pid_alive(other_session.pid()));
        dashboard.close_all();
        assert!(dashboard.list().is_empty());
        assert!(!is_pid_alive(other_session.pid()));
    }
    #[test]
    fn dashboard_ttl_grace_cancellation_limits_and_natural_exit() {
        let manager = Arc::new(PtyManager::new());
        let dashboard = DashboardTerminals::with_limits(manager.clone(), 1, 250, 250);
        let unclaimed = dashboard
            .create(target(), "codex", "Unclaimed", None, None)
            .unwrap();
        let unclaimed_session = manager.get(&unclaimed.id).unwrap();
        assert_eq!(
            dashboard
                .create(target(), "codex", "Full", None, None)
                .unwrap_err()
                .code,
            crate::core::ErrorCode::Conflict
        );
        wait_until(|| dashboard.get(&unclaimed.id).is_none());
        wait_until(|| !is_pid_alive(unclaimed_session.pid()));
        assert!(dashboard.attach(&unclaimed.id, 80, 24).unwrap().is_none());
        let claimed = dashboard
            .create(target(), "codex", "Claimed", None, None)
            .unwrap();
        let a = dashboard.attach(&claimed.id, 80, 24).unwrap().unwrap();
        wait_output(&a.session.subscribe(), "PTY-READY");
        thread::sleep(Duration::from_millis(300));
        assert!(dashboard.get(&claimed.id).is_some()); // TTL cancelled.
        dashboard.detach(&claimed.id);
        thread::sleep(Duration::from_millis(50));
        dashboard.attach(&claimed.id, 80, 24).unwrap().unwrap();
        thread::sleep(Duration::from_millis(300));
        assert!(dashboard.get(&claimed.id).is_some()); // Grace cancelled.
        dashboard.detach(&claimed.id);
        wait_until(|| dashboard.get(&claimed.id).is_none());
        wait_until(|| !is_pid_alive(a.session.pid()));
        let natural = dashboard
            .create(target(), "codex", "Natural exit", None, None)
            .unwrap();
        let s = dashboard
            .attach(&natural.id, 80, 24)
            .unwrap()
            .unwrap()
            .session;
        wait_output(&s.subscribe(), "PTY-READY");
        s.write(b"exit-now\r").unwrap();
        wait_until(|| dashboard.get(&natural.id).is_none());
        assert!(!is_pid_alive(s.pid()));
    }
}
