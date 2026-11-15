//! Realtime WebSocket bus client (`/ws`) + REST `afterSeq` catch-up + local cache state.
#![allow(dead_code)]

use crate::backend::Backend;
use crate::protocol::{BusMsg, Plan, Run, StoredEvent, Task};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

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
        true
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
            dirty: false,
        }
    }
}

impl FleetCache {
    pub fn apply_bus_msg(&mut self, _msg: BusMsg) {}
}

pub enum BusCommand {
    RefreshAll,
    CatchUpRun { task_id: String, run_id: String },
    Stop,
}

pub fn spawn_bus_worker(
    _data_dir: PathBuf,
    _cache: Arc<Mutex<FleetCache>>,
) -> std::sync::mpsc::Sender<BusCommand> {
    let (tx, _rx) = std::sync::mpsc::channel();
    tx
}

pub fn catch_up_run(
    _backend: &Backend,
    _run_id: &str,
    _after_seq: Option<u64>,
) -> anyhow::Result<Vec<StoredEvent>> {
    Ok(Vec::new())
}
