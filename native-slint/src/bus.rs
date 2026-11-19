//! Realtime WebSocket bus client (`/ws`) + REST `afterSeq` catch-up + local cache state.
#![allow(dead_code)]

use crate::backend::Backend;
use crate::protocol::{
    BusMsg, Plan, Run, RunModelUsage, StoredEvent, Task, TaskFileCount, TaskUsageSummary,
    format_event_line,
};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Keep at most this many events per run in memory (plan §4/§7 memory guard).
pub const MAX_EVENTS_PER_RUN: usize = 5_000;
/// Short read timeout so the worker can poll commands and exit quickly.
const WS_READ_TIMEOUT: Duration = Duration::from_millis(45);
const CATCH_UP_TAIL: u64 = 400;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BusStatus {
    Connecting,
    Live,
    Reconnecting { attempt: u32 },
    InstanceChanged,
    Offline { reason: String },
}

#[derive(Clone, Debug, Default)]
pub struct RunLogBuffer {
    pub run_id: String,
    pub events_by_seq: BTreeMap<u64, StoredEvent>,
    pub last_seq: u64,
}

impl RunLogBuffer {
    pub fn push(&mut self, entry: StoredEvent) -> bool {
        let seq = entry.seq;
        if self.events_by_seq.contains_key(&seq) {
            return false;
        }
        self.events_by_seq.insert(seq, entry);
        if seq > self.last_seq {
            self.last_seq = seq;
        }
        // Long runs must not grow the in-memory log without bound. `last_seq`
        // stays monotonic so REST `afterSeq` catch-up never refetches old lines.
        while self.events_by_seq.len() > MAX_EVENTS_PER_RUN {
            let Some(oldest) = self.events_by_seq.keys().next().copied() else { break };
            self.events_by_seq.remove(&oldest);
        }
        true
    }

    pub fn formatted(&self) -> String {
        self.events_by_seq
            .values()
            .map(|stored| format_event_line(&stored.event))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[derive(Clone, Debug)]
pub struct FleetCache {
    pub status: BusStatus,
    pub instance_id: Option<String>,
    pub plans: Vec<Plan>,
    pub tasks: Vec<Task>,
    pub runs_by_task: HashMap<String, Vec<Run>>,
    pub logs_by_run: HashMap<String, RunLogBuffer>,
    pub file_counts: HashMap<String, TaskFileCount>,
    pub usage_by_task: HashMap<String, TaskUsageSummary>,
    pub usage_rows_by_task: HashMap<String, Vec<RunModelUsage>>,
    pub last_refresh_error: Option<String>,
    pub last_sync_ts: Option<u64>,
    pub dirty: bool,
}

impl Default for FleetCache {
    fn default() -> Self {
        Self {
            status: BusStatus::Connecting,
            instance_id: None,
            plans: Vec::new(),
            tasks: Vec::new(),
            runs_by_task: HashMap::new(),
            logs_by_run: HashMap::new(),
            file_counts: HashMap::new(),
            usage_by_task: HashMap::new(),
            usage_rows_by_task: HashMap::new(),
            last_refresh_error: None,
            last_sync_ts: None,
            dirty: false,
        }
    }
}

impl FleetCache {
    pub fn last_seq_for(&self, run_id: &str) -> Option<u64> {
        self.logs_by_run.get(run_id).map(|buffer| buffer.last_seq)
    }

    pub fn formatted_logs(&self, run_id: &str) -> String {
        self.logs_by_run.get(run_id).map(RunLogBuffer::formatted).unwrap_or_default()
    }

    pub fn upsert_plan(&mut self, plan: Plan) {
        match self.plans.iter_mut().find(|existing| existing.id == plan.id) {
            Some(existing) => *existing = plan,
            None => self.plans.push(plan),
        }
        self.mark_dirty();
    }

    pub fn upsert_task(&mut self, task: Task) {
        match self.tasks.iter_mut().find(|existing| existing.id == task.id) {
            Some(existing) => *existing = task,
            None => self.tasks.push(task),
        }
        self.mark_dirty();
    }

    pub fn upsert_run(&mut self, run: Run) {
        let task_id = run.task_id.clone();
        if task_id.is_empty() {
            self.mark_dirty();
            return;
        }
        let runs = self.runs_by_task.entry(task_id).or_default();
        match runs.iter_mut().find(|existing| existing.id == run.id) {
            Some(existing) => *existing = run,
            None => runs.push(run),
        }
        runs.sort_by_key(|entry| entry.attempt);
        self.mark_dirty();
    }

    pub fn apply_bus_msg(&mut self, msg: BusMsg) {
        match msg {
            BusMsg::Event { task_id, stored } => {
                let _ = task_id;
                let run_id = stored.run_id.clone();
                let buffer = self.logs_by_run.entry(run_id.clone()).or_insert_with(|| RunLogBuffer {
                    run_id,
                    ..Default::default()
                });
                buffer.push(stored);
            }
            BusMsg::ModelUsage { task_id, row } => {
                let rows = self.usage_rows_by_task.entry(task_id.clone()).or_default();
                match rows.iter_mut().find(|existing| existing.run_id == row.run_id && existing.model == row.model) {
                    Some(existing) => *existing = row,
                    None => rows.push(row),
                }
                let known = rows.iter().any(|r| r.input_tokens.is_some() || r.output_tokens.is_some());
                let sum: u64 = rows
                    .iter()
                    .map(|r| r.input_tokens.unwrap_or(0).saturating_add(r.output_tokens.unwrap_or(0)))
                    .sum();
                let measured = rows.iter().any(|r| r.token_source == "measured");
                let model = rows
                    .last()
                    .map(|r| r.model.clone())
                    .filter(|m| !m.is_empty());
                self.usage_by_task.insert(
                    task_id.clone(),
                    TaskUsageSummary {
                        task_id,
                        total_tokens: if known { Some(sum) } else { None },
                        measured,
                        model,
                    },
                );
            }
            BusMsg::Task { task } => self.upsert_task(task),
            BusMsg::Run { run } => self.upsert_run(run),
            BusMsg::Plan { plan } => self.upsert_plan(plan),
        }
        self.mark_dirty();
        self.last_sync_ts = Some(now_ms());
    }

    fn mark_dirty(&mut self) {
        self.dirty = true;
    }
}

pub enum BusCommand {
    RefreshAll,
    CatchUpRun { task_id: String, run_id: String },
    Stop,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

fn set_status(cache: &Arc<Mutex<FleetCache>>, status: BusStatus) {
    if let Ok(mut cache) = cache.lock() {
        cache.status = status;
    }
}

fn record_error(cache: &Arc<Mutex<FleetCache>>, error: &anyhow::Error) {
    if let Ok(mut cache) = cache.lock() {
        cache.last_refresh_error = Some(error.to_string());
        cache.dirty = true;
    }
}

/// Pull a small REST window for a task (runs) and catch the requested run up
/// from `last_seq + 1` with `afterSeq`. Duplicate sequences are ignored.
fn catch_up_task(
    backend: &Backend,
    cache: &Arc<Mutex<FleetCache>>,
    task_id: &str,
    run_id: &str,
) -> anyhow::Result<()> {
    if let Ok(runs) = backend.task_runs(task_id) {
        if let Ok(mut cache) = cache.lock() {
            for run in runs {
                cache.upsert_run(run);
            }
        }
    }
    let after_seq = cache.lock().ok().and_then(|cache| cache.last_seq_for(run_id));
    let events = catch_up_run(backend, run_id, after_seq)?;
    if let Ok(mut cache) = cache.lock() {
        let buffer = cache.logs_by_run.entry(run_id.to_string()).or_insert_with(|| RunLogBuffer {
            run_id: run_id.to_string(),
            ..Default::default()
        });
        for event in events {
            buffer.push(event);
        }
        cache.dirty = true;
        cache.last_sync_ts = Some(now_ms());
    }
    Ok(())
}

struct FileCountsInFlightGuard(Arc<AtomicBool>);

impl Drop for FileCountsInFlightGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// Fetch `/api/tasks/file-counts` asynchronously so slow worktree diffs never block
/// initial plan/task snapshot rendering or WebSocket attachment.
fn spawn_file_counts_refresh(
    backend: Backend,
    cache: Arc<Mutex<FleetCache>>,
    expected_instance: Option<String>,
    in_flight: Arc<AtomicBool>,
) {
    if in_flight
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }
    std::thread::spawn(move || {
        let _guard = FileCountsInFlightGuard(in_flight);
        let Ok(response) = backend.task_file_counts_with_timeout(Duration::from_secs(30)) else {
            return;
        };
        if let Ok(mut cache) = cache.lock() {
            if expected_instance.is_some() && cache.instance_id != expected_instance {
                return;
            }
            cache.file_counts = response.counts;
            cache.dirty = true;
        }
    });
}

/// Fetch the full snapshot. Fields are only replaced on success so the UI keeps
/// the last known data while offline.
fn refresh_snapshot(
    backend: &Backend,
    cache: &Arc<Mutex<FleetCache>>,
    expected_instance: Option<&str>,
    file_counts_in_flight: &Arc<AtomicBool>,
) -> bool {
    let plans = match backend.plans() {
        Ok(plans) => plans,
        Err(error) => {
            record_error(cache, &error);
            return false;
        }
    };
    let tasks = match backend.tasks() {
        Ok(tasks) => tasks,
        Err(error) => {
            record_error(cache, &error);
            return false;
        }
    };
    let ids: Vec<String> = tasks.iter().map(|task| task.id.clone()).collect();
    // Commit plans & tasks immediately so the UI renders before slower endpoints finish.
    if let Ok(mut cache) = cache.lock() {
        cache.plans = plans;
        cache.tasks = tasks;
        cache.last_refresh_error = None;
        cache.last_sync_ts = Some(now_ms());
        cache.dirty = true;
    }

    if let Ok(rows) = backend.batch_usage_summary(&ids)
        && let Ok(mut cache) = cache.lock()
    {
        cache.usage_by_task = rows.into_iter().map(|row| (row.task_id.clone(), row)).collect();
        cache.usage_rows_by_task.clear();
        cache.dirty = true;
    }

    spawn_file_counts_refresh(
        backend.clone(),
        Arc::clone(cache),
        expected_instance.map(str::to_owned),
        Arc::clone(file_counts_in_flight),
    );
    true
}

/// After a reconnect, refresh the REST window of every run already displayed.
fn refresh_open_runs(backend: &Backend, cache: &Arc<Mutex<FleetCache>>) {
    let open: Vec<(String, String)> = match cache.lock() {
        Ok(cache) => cache
            .logs_by_run
            .iter()
            .filter(|(_, buffer)| !buffer.run_id.is_empty())
            .map(|(run_id, buffer)| (buffer.run_id.clone(), run_id.clone()))
            .collect(),
        Err(_) => return,
    };
    for (run_id, _) in open {
        let after_seq = cache.lock().ok().and_then(|cache| cache.last_seq_for(&run_id));
        if let Ok(events) = catch_up_run(backend, &run_id, after_seq) {
            if let Ok(mut cache) = cache.lock() {
                if let Some(buffer) = cache.logs_by_run.get_mut(&run_id) {
                    for event in events {
                        buffer.push(event);
                    }
                    cache.dirty = true;
                }
            }
        }
    }
}

fn handle_command(
    backend: &Backend,
    cache: &Arc<Mutex<FleetCache>>,
    command: BusCommand,
    expected: &mut Option<String>,
    needs_snapshot: &mut bool,
) -> bool {
    match command {
        BusCommand::Stop => false,
        BusCommand::RefreshAll => {
            // Reset the expected instance so a restarted server is adopted.
            *expected = None;
            *needs_snapshot = true;
            set_status(cache, BusStatus::Connecting);
            true
        }
        BusCommand::CatchUpRun { task_id, run_id } => {
            if let Err(error) = catch_up_task(backend, cache, &task_id, &run_id) {
                record_error(cache, &error);
            }
            true
        }
    }
}

/// Wait for a backoff delay while still reacting to UI commands.
fn wait_for(
    backend: &Backend,
    cache: &Arc<Mutex<FleetCache>>,
    rx: &Receiver<BusCommand>,
    expected: &mut Option<String>,
    needs_snapshot: &mut bool,
    duration: Duration,
) -> bool {
    let deadline = Instant::now() + duration;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return true;
        }
        match rx.recv_timeout(remaining.min(Duration::from_millis(100))) {
            Ok(command) => {
                if !handle_command(backend, cache, command, expected, needs_snapshot) {
                    return false;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return false,
        }
    }
}

/// The server restarted: keep the last cache and stop reconnecting until the
/// user asks for a refresh. Returns false when the worker must stop.
fn hold_instance_changed(
    backend: &Backend,
    cache: &Arc<Mutex<FleetCache>>,
    rx: &Receiver<BusCommand>,
    expected: &mut Option<String>,
    needs_snapshot: &mut bool,
) -> bool {
    set_status(cache, BusStatus::InstanceChanged);
    loop {
        match rx.recv_timeout(Duration::from_millis(150)) {
            Ok(BusCommand::RefreshAll) => {
                // Adopt the new instance and rebuild the snapshot.
                *expected = None;
                *needs_snapshot = true;
                set_status(cache, BusStatus::Connecting);
                return true;
            }
            Ok(command) => {
                if !handle_command(backend, cache, command, expected, needs_snapshot) {
                    return false;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return false,
        }
    }
}

fn backoff(attempt: u32) -> Duration {
    Duration::from_millis(500u64.saturating_mul(1u64 << attempt.min(4)).min(5_000))
}

enum Step {
    Stop,
    Reconnect,
}

fn read_bus(
    backend: &Backend,
    cache: &Arc<Mutex<FleetCache>>,
    rx: &Receiver<BusCommand>,
    socket: &mut tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>,
    expected: &mut Option<String>,
    needs_snapshot: &mut bool,
    file_counts_in_flight: &Arc<AtomicBool>,
) -> Step {
    loop {
        loop {
            match rx.try_recv() {
                Ok(command) => {
                    if !handle_command(backend, cache, command, expected, needs_snapshot) {
                        return Step::Stop;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return Step::Stop,
            }
        }
        if *needs_snapshot {
            if expected.is_none()
                && let Ok(id) = backend.instance_id()
            {
                if let Ok(mut guard) = cache.lock() {
                    guard.instance_id = Some(id.clone());
                }
                *expected = Some(id);
            }
            if refresh_snapshot(backend, cache, expected.as_deref(), file_counts_in_flight) {
                *needs_snapshot = false;
                refresh_open_runs(backend, cache);
            }
        }
        match socket.read() {
            Ok(tungstenite::Message::Text(text)) => {
                if let Ok(msg) = serde_json::from_str::<BusMsg>(&text) {
                    if let Ok(mut cache) = cache.lock() {
                        cache.apply_bus_msg(msg);
                        cache.status = BusStatus::Live;
                    }
                }
            }
            Ok(tungstenite::Message::Binary(bytes)) => {
                if let Ok(msg) = serde_json::from_slice::<BusMsg>(&bytes) {
                    if let Ok(mut cache) = cache.lock() {
                        cache.apply_bus_msg(msg);
                        cache.status = BusStatus::Live;
                    }
                }
            }
            Ok(tungstenite::Message::Close(_)) => return Step::Reconnect,
            Ok(_) => {}
            Err(tungstenite::Error::Io(error))
                if matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(_) => return Step::Reconnect,
        }
    }
}

fn run_worker(
    data_dir: &std::path::Path,
    cache: &Arc<Mutex<FleetCache>>,
    rx: &Receiver<BusCommand>,
) -> anyhow::Result<()> {
    let backend = match Backend::from_directory(data_dir) {
        Ok(backend) => backend,
        Err(error) => {
            record_error(cache, &error);
            set_status(cache, BusStatus::Offline { reason: error.to_string() });
            // Stay alive so a late RefreshAll can retry after the server starts.
            loop {
                match rx.recv() {
                    Ok(BusCommand::Stop) | Err(_) => return Ok(()),
                    Ok(_) => {
                        if let Ok(backend) = Backend::from_directory(data_dir) {
                            return run_worker_with(backend, cache, rx);
                        }
                    }
                }
            }
        }
    };
    run_worker_with(backend, cache, rx)
}

fn run_worker_with(
    backend: Backend,
    cache: &Arc<Mutex<FleetCache>>,
    rx: &Receiver<BusCommand>,
) -> anyhow::Result<()> {
    let mut expected: Option<String> = None;
    let mut needs_snapshot = true;
    let mut attempt: u32 = 0;
    let file_counts_in_flight = Arc::new(AtomicBool::new(false));

    loop {
        // Drain commands before any blocking work.
        loop {
            match rx.try_recv() {
                Ok(command) => {
                    if !handle_command(&backend, cache, command, &mut expected, &mut needs_snapshot) {
                        return Ok(());
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return Ok(()),
            }
        }

        if expected.is_none() {
            match backend.instance_id() {
                Ok(id) => {
                    if let Ok(mut cache) = cache.lock() {
                        cache.instance_id = Some(id.clone());
                    }
                    expected = Some(id);
                    needs_snapshot = true;
                }
                Err(error) => {
                    record_error(cache, &error);
                    set_status(cache, BusStatus::Offline { reason: error.to_string() });
                    if !wait_for(&backend, cache, rx, &mut expected, &mut needs_snapshot, backoff(attempt)) {
                        return Ok(());
                    }
                    attempt = attempt.saturating_add(1);
                    continue;
                }
            }
        }

        if needs_snapshot {
            if refresh_snapshot(&backend, cache, expected.as_deref(), &file_counts_in_flight) {
                needs_snapshot = false;
                refresh_open_runs(&backend, cache);
                attempt = 0;
            } else {
                if let Ok(error) = cache.lock().map(|cache| cache.last_refresh_error.clone().unwrap_or_default()) {
                    set_status(cache, BusStatus::Offline { reason: error });
                }
                if !wait_for(&backend, cache, rx, &mut expected, &mut needs_snapshot, backoff(attempt)) {
                    return Ok(());
                }
                attempt = attempt.saturating_add(1);
                continue;
            }
        }

        let request = match backend.bus_websocket_request() {
            Ok(request) => request,
            Err(error) => {
                record_error(cache, &error);
                set_status(cache, BusStatus::Offline { reason: error.to_string() });
                if !wait_for(&backend, cache, rx, &mut expected, &mut needs_snapshot, backoff(attempt)) {
                    return Ok(());
                }
                attempt = attempt.saturating_add(1);
                continue;
            }
        };

        match tungstenite::connect(request) {
            Ok((mut socket, _)) => {
                attempt = 0;
                if let tungstenite::stream::MaybeTlsStream::Plain(stream) = socket.get_mut() {
                    let _ = stream.set_read_timeout(Some(WS_READ_TIMEOUT));
                }
                set_status(cache, BusStatus::Live);
                match read_bus(
                    &backend,
                    cache,
                    rx,
                    &mut socket,
                    &mut expected,
                    &mut needs_snapshot,
                    &file_counts_in_flight,
                ) {
                    Step::Stop => {
                        let _ = socket.close(None);
                        return Ok(());
                    }
                    Step::Reconnect => {
                        let _ = socket.close(None);
                        needs_snapshot = true;
                        // The same socket break is the point where a server
                        // restart becomes visible.
                        match backend.instance_id() {
                            Ok(id) if expected.as_deref() != Some(id.as_str()) => {
                                if let Ok(mut cache) = cache.lock() {
                                    cache.instance_id = Some(id.clone());
                                }
                                expected = Some(id);
                                if !hold_instance_changed(&backend, cache, rx, &mut expected, &mut needs_snapshot) {
                                    return Ok(());
                                }
                                continue;
                            }
                            Ok(_) => set_status(cache, BusStatus::Reconnecting { attempt }),
                            Err(error) => set_status(cache, BusStatus::Offline { reason: error.to_string() }),
                        }
                        if !wait_for(&backend, cache, rx, &mut expected, &mut needs_snapshot, backoff(attempt)) {
                            return Ok(());
                        }
                        attempt = attempt.saturating_add(1);
                    }
                }
            }
            Err(error) => {
                let wrapped = anyhow::anyhow!("{error}");
                record_error(cache, &wrapped);
                let reason = error.to_string();
                // A broken socket is the point where an instance restart becomes visible.
                match backend.instance_id() {
                    Ok(id) if expected.as_deref() != Some(id.as_str()) => {
                        if let Ok(mut cache) = cache.lock() {
                            cache.instance_id = Some(id.clone());
                        }
                        expected = Some(id);
                        if !hold_instance_changed(&backend, cache, rx, &mut expected, &mut needs_snapshot) {
                            return Ok(());
                        }
                        continue;
                    }
                    Ok(_) => set_status(cache, BusStatus::Reconnecting { attempt }),
                    Err(_) => set_status(cache, BusStatus::Offline { reason }),
                }
                needs_snapshot = true;
                if !wait_for(&backend, cache, rx, &mut expected, &mut needs_snapshot, backoff(attempt)) {
                    return Ok(());
                }
                attempt = attempt.saturating_add(1);
            }
        }
    }
}

pub fn spawn_bus_worker(
    data_dir: PathBuf,
    cache: Arc<Mutex<FleetCache>>,
) -> std::sync::mpsc::Sender<BusCommand> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        if let Err(error) = run_worker(&data_dir, &cache, &rx) {
            record_error(&cache, &error);
            set_status(&cache, BusStatus::Offline { reason: error.to_string() });
        }
    });
    tx
}

pub fn catch_up_run(
    backend: &Backend,
    run_id: &str,
    after_seq: Option<u64>,
) -> anyhow::Result<Vec<StoredEvent>> {
    backend.run_events_after(run_id, after_seq, Some(CATCH_UP_TAIL))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::AtomicUsize;

    static DIR_SEQ: AtomicUsize = AtomicUsize::new(0);

    fn stored(seq: u64, text: &str) -> StoredEvent {
        StoredEvent {
            run_id: "r-1".into(),
            seq,
            ts: seq,
            event: json!({ "kind": "message", "text": text }),
        }
    }

    fn event_msg(seq: u64, text: &str) -> BusMsg {
        BusMsg::Event {
            task_id: "t-1".into(),
            stored: stored(seq, text),
        }
    }

    fn wait_for_status(cache: &Arc<Mutex<FleetCache>>, expected: BusStatus) -> bool {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if cache.lock().map(|cache| cache.status == expected).unwrap_or(false) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    fn wait_until(cache: &Arc<Mutex<FleetCache>>, predicate: impl Fn(&FleetCache) -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if cache.lock().map(|cache| predicate(&cache)).unwrap_or(false) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    #[test]
    fn applies_bus_messages_with_ordered_dedupe_and_cap() {
        let mut cache = FleetCache::default();
        cache.apply_bus_msg(event_msg(2, "two"));
        cache.apply_bus_msg(event_msg(1, "one"));
        cache.apply_bus_msg(event_msg(2, "two"));
        assert_eq!(cache.logs_by_run["r-1"].events_by_seq.len(), 2);
        assert_eq!(cache.last_seq_for("r-1"), Some(2));
        assert_eq!(cache.formatted_logs("r-1"), "[message] one\n[message] two");
        assert!(cache.dirty);
        assert!(cache.last_sync_ts.is_some());

        cache.apply_bus_msg(BusMsg::Task {
            task: serde_json::from_value(json!({
                "id": "t-1", "title": "Old", "agent": "codex", "status": "queued"
            })).unwrap(),
        });
        cache.apply_bus_msg(BusMsg::Task {
            task: serde_json::from_value(json!({
                "id": "t-1", "title": "New", "agent": "codex", "status": "running"
            })).unwrap(),
        });
        assert_eq!(cache.tasks.len(), 1);
        assert_eq!(cache.tasks[0].status, "running");

        cache.apply_bus_msg(BusMsg::Plan {
            plan: serde_json::from_value(json!({ "id": "p-1", "name": "Plan" })).unwrap(),
        });
        cache.apply_bus_msg(BusMsg::Plan {
            plan: serde_json::from_value(json!({ "id": "p-1", "name": "Plan v2" })).unwrap(),
        });
        assert_eq!(cache.plans.len(), 1);
        assert_eq!(cache.plans[0].name, "Plan v2");

        cache.apply_bus_msg(BusMsg::Run {
            run: serde_json::from_value(json!({
                "id": "r-1", "taskId": "t-1", "attempt": 2, "status": "running"
            })).unwrap(),
        });
        assert_eq!(cache.runs_by_task["t-1"].len(), 1);

        cache.apply_bus_msg(BusMsg::ModelUsage {
            task_id: "t-1".into(),
            row: serde_json::from_value(json!({
                "runId": "r-1", "taskId": "t-1", "agent": "codex", "model": "gpt",
                "day": "2026-11-15", "inputTokens": 10, "outputTokens": 5,
                "tokenSource": "measured", "updatedAt": 1
            })).unwrap(),
        });
        // Re-emitting a snapshot for the same `(runId, model)` must replace rather than double-count.
        cache.apply_bus_msg(BusMsg::ModelUsage {
            task_id: "t-1".into(),
            row: serde_json::from_value(json!({
                "runId": "r-1", "taskId": "t-1", "agent": "codex", "model": "gpt",
                "day": "2026-11-15", "inputTokens": 10, "cachedInputTokens": 4, "outputTokens": 5,
                "tokenSource": "measured", "updatedAt": 2
            })).unwrap(),
        });
        assert_eq!(cache.usage_by_task["t-1"].total_tokens, Some(15));
        assert_eq!(cache.usage_by_task["t-1"].model.as_deref(), Some("gpt"));
        assert!(cache.usage_by_task["t-1"].measured);

        // Missing token counts stay `None`, never coerced to `Some(0)`.
        cache.apply_bus_msg(BusMsg::ModelUsage {
            task_id: "t-null".into(),
            row: serde_json::from_value(json!({
                "runId": "r-2", "taskId": "t-null", "agent": "agy", "model": "gemini",
                "day": "2026-11-15", "inputTokens": null, "outputTokens": null,
                "tokenSource": "reported", "updatedAt": 3
            })).unwrap(),
        });
        assert!(cache.usage_by_task["t-null"].total_tokens.is_none());
        assert!(!cache.usage_by_task["t-null"].measured);
    }

    #[test]
    fn run_buffer_caps_memory_but_keeps_last_seq_monotonic() {
        let mut buffer = RunLogBuffer { run_id: "r-1".into(), ..Default::default() };
        for seq in 1..=(MAX_EVENTS_PER_RUN as u64 + 5) {
            assert!(buffer.push(stored(seq, &format!("line {seq}"))));
        }
        assert_eq!(buffer.events_by_seq.len(), MAX_EVENTS_PER_RUN);
        assert_eq!(buffer.last_seq, MAX_EVENTS_PER_RUN as u64 + 5);
        assert_eq!(buffer.events_by_seq.keys().next().copied(), Some(6));
        assert!(!buffer.push(stored(MAX_EVENTS_PER_RUN as u64 + 5, "dup")));
    }

    fn spawn_http(responses: Vec<(u16, &'static str)>) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let mut lines = Vec::new();
            for (status, body) in responses {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = Vec::new();
                let mut chunk = [0u8; 1024];
                while !buf.windows(4).any(|window| window == b"\r\n\r\n") {
                    let n = stream.read(&mut chunk).unwrap_or(0);
                    if n == 0 { break; }
                    buf.extend_from_slice(&chunk[..n]);
                }
                let request = String::from_utf8_lossy(&buf).to_string();
                lines.push(request.lines().next().unwrap_or_default().to_string());
                let response = format!(
                    "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            }
            lines
        });
        (format!("http://{addr}"), handle)
    }

    #[test]
    fn catch_up_run_uses_after_seq_and_dedupes_sequences() {
        let (base, handle) = spawn_http(vec![
            (200, r#"[{"runId":"r-1","seq":2,"ts":2,"event":{"kind":"message","text":"two"}},{"runId":"r-1","seq":3,"ts":3,"event":{"kind":"message","text":"three"}},{"runId":"r-1","seq":3,"ts":3,"event":{"kind":"message","text":"three"}}]"#),
        ]);
        let backend = Backend::new(&base, "fixture-token").unwrap();
        let mut buffer = RunLogBuffer { run_id: "r-1".into(), ..Default::default() };
        buffer.push(stored(1, "one"));
        let events = catch_up_run(&backend, "r-1", Some(buffer.last_seq)).unwrap();
        for event in events {
            buffer.push(event);
        }
        assert_eq!(buffer.events_by_seq.len(), 3);
        assert_eq!(buffer.last_seq, 3);
        assert_eq!(buffer.formatted(), "[message] one\n[message] two\n[message] three");
        assert!(buffer.formatted().lines().count() == 3);

        let lines = handle.join().unwrap();
        assert_eq!(lines[0], "GET /api/runs/r-1/events?afterSeq=1&tail=400 HTTP/1.1");
    }

    struct MockState {
        health: AtomicUsize,
        ws: AtomicUsize,
        stop: AtomicBool,
    }

    fn respond(mut stream: TcpStream, status: u16, body: &str) {
        let response = format!(
            "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.flush();
    }

    fn peek_request_line(stream: &TcpStream) -> String {
        let mut headers = String::new();
        for _ in 0..300 {
            let mut buf = [0u8; 2048];
            match stream.peek(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    headers = String::from_utf8_lossy(&buf[..n]).to_string();
                    if headers.contains("\r\n\r\n") { break; }
                }
                Err(_) => {}
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        headers.lines().next().unwrap_or_default().to_string()
    }

    fn drain_request(stream: &mut TcpStream) {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 1024];
        while !buf.windows(4).any(|window| window == b"\r\n\r\n") {
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                Err(_) => break,
            }
        }
    }

    fn spawn_bus_mock() -> (String, Arc<MockState>, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let state = Arc::new(MockState {
            health: AtomicUsize::new(0),
            ws: AtomicUsize::new(0),
            stop: AtomicBool::new(false),
        });
        let shared = state.clone();
        let handle = std::thread::spawn(move || {
            while !shared.stop.load(Ordering::SeqCst) {
                let Ok((stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                let mut stream = stream;
                stream.set_nonblocking(false).unwrap();
                let line = peek_request_line(&stream);
                let path = line.split_whitespace().nth(1).unwrap_or_default().to_string();
                if path.starts_with("/ws") {
                    let count = shared.ws.fetch_add(1, Ordering::SeqCst) + 1;
                    let Ok(mut socket) = tungstenite::accept(stream) else { continue };
                    if count == 1 {
                        let task = json!({
                            "type": "task",
                            "task": { "id": "t-1", "planId": "p-1", "title": "WS task", "agent": "codex", "status": "running" }
                        });
                        let event = json!({
                            "type": "event",
                            "taskId": "t-1",
                            "stored": { "runId": "r-1", "seq": 1, "ts": 1, "event": { "kind": "message", "text": "hello" } }
                        });
                        let _ = socket.send(tungstenite::Message::text(task.to_string()));
                        let _ = socket.send(tungstenite::Message::text(event.to_string()));
                        std::thread::sleep(Duration::from_millis(150));
                        let _ = socket.close(None);
                    } else {
                        let task = json!({
                            "type": "task",
                            "task": { "id": "t-2", "planId": "p-1", "title": "Second", "agent": "codex", "status": "running" }
                        });
                        let _ = socket.send(tungstenite::Message::text(task.to_string()));
                        while !shared.stop.load(Ordering::SeqCst) {
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        let _ = socket.close(None);
                    }
                } else {
                    drain_request(&mut stream);
                    if path.starts_with("/api/health") {
                        let count = shared.health.fetch_add(1, Ordering::SeqCst) + 1;
                        let id = if count == 1 { "inst-1" } else { "inst-2" };
                        respond(stream, 200, &format!(r#"{{"ok":true,"instanceId":"{id}"}}"#));
                    } else if path.starts_with("/api/plans") {
                        respond(stream, 200, "[]");
                    } else if path.starts_with("/api/tasks/file-counts") {
                        respond(stream, 200, r#"{"counts":{}}"#);
                    } else if path.starts_with("/api/tasks") {
                        respond(stream, 200, r#"[{"id":"t-1","planId":"p-1","title":"Snapshot","agent":"codex","status":"running"}]"#);
                    } else if path.starts_with("/api/model-usage") {
                        respond(stream, 200, "[]");
                    } else {
                        respond(stream, 404, r#"{"message":"not found"}"#);
                    }
                }
            }
        });
        (format!("http://{addr}"), state, handle)
    }

    fn data_dir_for(base: &str) -> PathBuf {
        let port = base.rsplit(':').next().unwrap();
        let seq = DIR_SEQ.fetch_add(1, Ordering::SeqCst);
        let directory = std::env::temp_dir().join(format!(
            "fleet-bus-{}-{}-{}",
            std::process::id(),
            now_ms(),
            seq
        ));
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(directory.join("fleet.config.json"), format!(r#"{{"port":{port}}}"#)).unwrap();
        std::fs::write(directory.join("token"), "fixture-token").unwrap();
        directory
    }

    #[test]
    fn worker_streams_ws_messages_and_holds_cache_on_instance_change() {
        let (base, state, server) = spawn_bus_mock();
        let directory = data_dir_for(&base);
        let cache = Arc::new(Mutex::new(FleetCache::default()));
        let tx = spawn_bus_worker(directory.clone(), cache.clone());

        assert!(wait_until(&cache, |cache| {
            cache.tasks.iter().any(|task| task.id == "t-1" && task.status == "running")
                && cache.logs_by_run.get("r-1").map(|buffer| buffer.last_seq == 1).unwrap_or(false)
        }), "worker did not apply snapshot + WS messages: {:?}", cache.lock().unwrap().status);
        assert!(wait_for_status(&cache, BusStatus::InstanceChanged));
        // The last cache survives an instance restart.
        assert!(cache.lock().unwrap().tasks.iter().any(|task| task.id == "t-1"));

        tx.send(BusCommand::RefreshAll).unwrap();
        assert!(wait_until(&cache, |cache| cache.tasks.iter().any(|task| task.id == "t-2")), "worker did not adopt the new instance");
        assert!(cache.lock().unwrap().tasks.iter().any(|task| task.id == "t-1"));

        tx.send(BusCommand::Stop).unwrap();
        state.stop.store(true, Ordering::SeqCst);
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn refresh_snapshot_updates_plans_and_tasks_without_blocking_on_slow_file_counts() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_server = stop.clone();

        let server = std::thread::spawn(move || {
            let mut workers = Vec::new();
            while !stop_server.load(Ordering::SeqCst) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                stream.set_nonblocking(false).unwrap();
                let line = peek_request_line(&stream);
                let path = line.split_whitespace().nth(1).unwrap_or_default().to_string();
                if path.starts_with("/ws") {
                    let stop_ws = stop_server.clone();
                    workers.push(std::thread::spawn(move || {
                        let Ok(mut socket) = tungstenite::accept(stream) else { return };
                        while !stop_ws.load(Ordering::SeqCst) {
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        let _ = socket.close(None);
                    }));
                } else {
                    drain_request(&mut stream);
                    if path.starts_with("/api/health") {
                        respond(stream, 200, r#"{"ok":true,"instanceId":"inst-1"}"#);
                    } else if path.starts_with("/api/plans") {
                        respond(stream, 200, r#"[{"id":"p-1","name":"Plan 1"}]"#);
                    } else if path.starts_with("/api/tasks/file-counts") {
                        // Sleep off the accept loop so `/ws` and other endpoints stay responsive.
                        workers.push(std::thread::spawn(move || {
                            std::thread::sleep(Duration::from_millis(1_500));
                            respond(
                                stream,
                                200,
                                r#"{"counts":{"t-1":{"files":2,"binary":0,"added":5,"removed":1,"at":1,"source":"live"}}}"#,
                            );
                        }));
                    } else if path.starts_with("/api/tasks") {
                        respond(
                            stream,
                            200,
                            r#"[{"id":"t-1","planId":"p-1","title":"Fast task","agent":"codex","status":"running"}]"#,
                        );
                    } else if path.starts_with("/api/model-usage") {
                        respond(stream, 200, "[]");
                    } else {
                        respond(stream, 404, r#"{"message":"not found"}"#);
                    }
                }
            }
            for worker in workers {
                let _ = worker.join();
            }
        });

        let base = format!("http://{addr}");
        let directory = data_dir_for(&base);
        let cache = Arc::new(Mutex::new(FleetCache::default()));
        let started = Instant::now();
        let tx = spawn_bus_worker(directory.clone(), cache.clone());

        let deadline = Instant::now() + Duration::from_millis(600);
        let mut fast_ready = false;
        while Instant::now() < deadline {
            if cache
                .lock()
                .map(|c| {
                    c.status == BusStatus::Live
                        && c.plans.iter().any(|p| p.id == "p-1")
                        && c.tasks.iter().any(|t| t.id == "t-1")
                })
                .unwrap_or(false)
            {
                fast_ready = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let elapsed = started.elapsed();
        assert!(
            fast_ready && elapsed < Duration::from_millis(600),
            "plans/tasks/Live blocked for {:?}: status={:?}, tasks={}",
            elapsed,
            cache.lock().unwrap().status,
            cache.lock().unwrap().tasks.len(),
        );
        assert!(
            cache.lock().unwrap().file_counts.is_empty(),
            "file_counts should still be pending before 1500ms sleep completes"
        );

        assert!(
            wait_until(&cache, |c| {
                c.file_counts
                    .get("t-1")
                    .map(|fc| fc.files == 2 && fc.added == 5 && fc.removed == 1)
                    .unwrap_or(false)
            }),
            "file_counts was not populated asynchronously"
        );

        tx.send(BusCommand::Stop).unwrap();
        stop.store(true, Ordering::SeqCst);
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(directory);
    }
}
