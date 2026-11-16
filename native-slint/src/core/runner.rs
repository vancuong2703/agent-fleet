//! Headless agent runner with watchdogs and JobGuard enforcement (Wave 0 contract stub — Worker 1B implements).
#![allow(dead_code)]

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use serde_json::Value;

#[derive(Clone, Debug)]
pub struct RunOutcome {
    pub status: String,
    pub exit_code: Option<i64>,
    pub final_message: Option<String>,
    pub error_category: Option<String>,
    pub session_id: Option<String>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
    pub check_passed: Option<bool>,
    pub quota_reset_at: Option<u64>,
    pub quota_reset_text: Option<String>,
}

impl Default for RunOutcome {
    fn default() -> Self {
        Self {
            status: "failed".to_string(),
            exit_code: None,
            final_message: None,
            error_category: None,
            session_id: None,
            input_tokens: None,
            output_tokens: None,
            cost_usd: None,
            check_passed: None,
            quota_reset_at: None,
            quota_reset_text: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct RunnerTimeouts {
    pub total_ms: u64,
    pub idle_ms: u64,
    pub network_ms: Option<u64>,
}

pub struct RunAttemptContext<'a> {
    pub agent: &'a str,
    pub bin: &'a str,
    pub extra_args: &'a [String],
    pub brief: &'a str,
    pub prompt: Option<&'a str>,
    pub brief_file: &'a str,
    pub cwd: &'a str,
    pub session_id: Option<&'a str>,
    pub check_cmd: Option<&'a str>,
    pub timeouts: RunnerTimeouts,
    pub aborted: Arc<AtomicBool>,
    pub on_spawn: &'a mut dyn FnMut(u32, crate::win_pty::JobGuard),
    pub on_event: &'a mut dyn FnMut(Value),
}
