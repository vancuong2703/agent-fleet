//! Codex RPC / AGY print quota probes, rollout reader, and quota sampler (Wave 0 stub — Worker 1C implements).
#![allow(dead_code)]

#[derive(Clone, Debug)]
pub struct QuotaWindow {
    pub group: String,
    pub window: String,
    pub remaining_pct: Option<f64>,
    pub unit: String,
    pub reset_at: Option<String>,
}
