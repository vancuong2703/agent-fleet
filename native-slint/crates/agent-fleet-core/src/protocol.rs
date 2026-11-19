//! Shared wire protocol types matching Node backend (`shared/types.ts`, `shared/eval.ts`,
//! `shared/model-data.ts`, `shared/file-counts.ts`, `shared/reasoning.ts`, `server/api.ts`).
#![allow(dead_code)]

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub slug: String,
    #[serde(default)]
    pub repo_path: String,
    #[serde(default)]
    pub base_branch: String,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deps_mode: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatePlanRequest {
    pub name: String,
    pub repo_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deps_mode: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffFile {
    pub path: String,
    pub added: u64,
    pub removed: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskDiffResponse {
    #[serde(default)]
    pub files: Vec<DiffFile>,
    #[serde(default)]
    pub patch: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    pub id: String,
    #[serde(default)]
    pub plan_id: String,
    pub title: String,
    pub agent: String,
    pub status: String,
    #[serde(default)]
    pub branch: String,
    #[serde(default)]
    pub worktree_path: String,
    #[serde(default)]
    pub check_cmd: Option<String>,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub finished_at: Option<u64>,
    #[serde(default)]
    pub files_snapshot: Option<Vec<DiffFile>>,
    #[serde(default)]
    pub files_snapshot_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deps_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_branch: Option<String>,
}

impl Task {
    /// Whether task status allows retry/continue in `TaskService` (`server/service.ts:44`).
    pub fn is_retryable(&self) -> bool {
        matches!(
            self.status.as_str(),
            "done" | "failed" | "timeout" | "interrupted" | "merged" | "review" | "quota"
        )
    }

    pub fn is_pending(&self) -> bool {
        matches!(self.status.as_str(), "queued" | "running")
    }

    pub fn is_mergeable(&self) -> bool {
        matches!(
            self.status.as_str(),
            "review" | "done" | "failed" | "timeout" | "quota"
        )
    }

    pub fn is_discardable(&self) -> bool {
        !matches!(self.status.as_str(), "merged" | "discarded")
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Run {
    pub id: String,
    #[serde(default)]
    pub task_id: String,
    pub attempt: u64,
    #[serde(default)]
    pub agent: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    pub brief: String,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub pid: Option<u64>,
    #[serde(default)]
    pub exit_code: Option<i64>,
    #[serde(default)]
    pub started_at: Option<u64>,
    #[serde(default)]
    pub ended_at: Option<u64>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub check_passed: Option<bool>,
    #[serde(default)]
    pub input_tokens: Option<u64>,
    #[serde(default)]
    pub output_tokens: Option<u64>,
    #[serde(default)]
    pub cost_usd: Option<f64>,
    #[serde(default)]
    pub final_message: Option<String>,
    #[serde(default)]
    pub error_category: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub command_policy: Option<String>,
    #[serde(default)]
    pub allowed_commands: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_read_dirs: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_reset_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_reset_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_on_quota: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_warning: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wip_committed: Option<bool>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct RunRef {
    pub id: String,
    pub attempt: u64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct EventEnvelope {
    pub event: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredEvent {
    #[serde(default)]
    pub run_id: String,
    #[serde(default)]
    pub seq: u64,
    #[serde(default)]
    pub ts: u64,
    pub event: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskResult {
    pub task: Task,
    pub run: Option<Run>,
    #[serde(default)]
    pub files: Vec<DiffFile>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeTaskRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub force: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow_dirty_unrelated: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeResult {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overlapping: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateTaskRequest {
    pub plan_id: String,
    pub agent: String,
    pub title: String,
    pub brief: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check_cmd: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deps_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_min: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_on_quota: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command_policy: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed_commands: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed_read_dirs: Option<Vec<String>>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetryTaskRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    pub note: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resume_session: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_min: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_on_quota: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command_policy: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed_commands: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed_read_dirs: Option<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentInfo {
    pub id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default)]
    pub max_parallel: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelRates {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credit: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pct5h: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pct_week: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CalibratedRate {
    pub unit: String,
    #[serde(rename = "per1M")]
    pub per1_m: Option<f64>,
    pub samples: u64,
    pub enough: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentModel {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub manual_rates: ModelRates,
    #[serde(default)]
    pub calibrated: Vec<CalibratedRate>,
    #[serde(default, rename = "tokens7d")]
    pub tokens7d: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaSample {
    pub id: String,
    pub run_id: String,
    pub agent: String,
    pub model: String,
    pub group: String,
    pub window: String,
    pub before_used_pct: f64,
    pub after_used_pct: f64,
    pub delta_pct: f64,
    pub tokens: u64,
    pub before_at: u64,
    pub after_at: u64,
    pub reset_at: Option<u64>,
    pub excluded: bool,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BenchScore {
    pub id: String,
    pub model: String,
    pub agent: Option<String>,
    pub provider: Option<String>,
    pub benchmark: String,
    pub score: f64,
    pub scale: Option<String>,
    pub source: String,
    pub url: Option<String>,
    pub evaluator: Option<String>,
    pub task_id: Option<String>,
    pub note: Option<String>,
    pub measured_at: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelPrice {
    pub input: Option<f64>,
    pub cached_input: Option<f64>,
    pub output: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billing: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equivalent_of: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aliases: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_score: Option<Option<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreditPrice {
    pub usd_per_credit: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RankWeights {
    pub review: f64,
    pub success: f64,
    pub speed: f64,
    pub cost: f64,
}

impl Default for RankWeights {
    fn default() -> Self {
        Self { review: 0.5, success: 0.25, speed: 0.15, cost: 0.1 }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelPrices {
    pub currency: String,
    #[serde(default)]
    pub models: std::collections::BTreeMap<String, ModelPrice>,
    #[serde(default)]
    pub credits: std::collections::BTreeMap<String, CreditPrice>,
    #[serde(default)]
    pub rank_weights: RankWeights,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalTokens {
    pub input: Option<u64>,
    pub cached: Option<u64>,
    pub output: Option<u64>,
    pub total: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalSpeed {
    pub out_tps: Option<f64>,
    pub total_tps: Option<f64>,
    pub samples: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalReviewSummary {
    pub count: u64,
    pub scored: u64,
    pub avg_score: Option<f64>,
    pub defects: u64,
    pub pass: u64,
    pub partial: u64,
    pub fail: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalCost {
    pub usd: Option<f64>,
    pub equivalent_usd: Option<f64>,
    pub basis: String,
    pub per_run_usd: Option<f64>,
    pub coverage: u64,
    pub total_runs: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalRow {
    pub id: String,
    pub model: String,
    pub agent: Option<String>,
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_configured: Option<bool>,
    #[serde(default)]
    pub user_score: Option<f64>,
    pub identity_verified: bool,
    pub runs: u64,
    pub success_rate: Option<f64>,
    pub avg_duration_ms: Option<f64>,
    pub tokens: EvalTokens,
    pub speed: EvalSpeed,
    pub review: EvalReviewSummary,
    #[serde(default)]
    pub bench: Vec<BenchScore>,
    pub cost: EvalCost,
    pub rank: Option<u64>,
    pub rank_score: Option<f64>,
    pub provisional: bool,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalResponse {
    pub rows: Vec<EvalRow>,
    pub days: u64,
    pub category: Option<String>,
    pub categories: Vec<String>,
    pub generated_at: u64,
    pub rank_weights: RankWeights,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalDaily {
    pub day: String,
    pub tokens: EvalTokens,
    pub cost_usd: Option<f64>,
    pub equivalent_usd: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalDetail {
    pub row: EvalRow,
    pub reviews: Vec<TaskReview>,
    pub daily: Vec<EvalDaily>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageReportTokens {
    pub input: Option<u64>,
    pub cached: Option<u64>,
    pub output: Option<u64>,
    pub total: Option<u64>,
    pub uncached_input: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageReportCost {
    pub market_usd: Option<f64>,
    pub priced_entries: u64,
    pub total_entries: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageReportMetrics {
    pub tokens: UsageReportTokens,
    pub runs: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incomplete_input_entries: Option<u64>,
    pub cost: UsageReportCost,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageReportAgentRow {
    pub agent: String,
    #[serde(flatten)]
    pub metrics: UsageReportMetrics,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageReportModelRow {
    pub agent: String,
    pub model: String,
    pub provider: Option<String>,
    #[serde(flatten)]
    pub metrics: UsageReportMetrics,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageReportDailyRow {
    pub day: String,
    #[serde(flatten)]
    pub metrics: UsageReportMetrics,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageReport {
    pub days: u64,
    pub generated_at: u64,
    pub totals: UsageReportMetrics,
    pub by_agent: Vec<UsageReportAgentRow>,
    pub by_model: Vec<UsageReportModelRow>,
    pub daily: Vec<UsageReportDailyRow>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentModelList {
    pub agent: String,
    #[serde(default)]
    pub default_model: Option<String>,
    #[serde(default)]
    pub verified: bool,
    #[serde(default)]
    pub fetched_at: Option<u64>,
    #[serde(default)]
    pub models: Vec<AgentModel>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReasoningOptions {
    #[serde(default)]
    pub levels: Vec<String>,
    #[serde(default)]
    pub current: Option<String>,
    #[serde(default)]
    pub source: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskReview {
    pub id: String,
    pub task_id: String,
    pub run_id: String,
    pub agent: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub score: Option<f64>,
    #[serde(default)]
    pub defects: u64,
    pub verdict: String,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub reviewer: String,
    #[serde(default)]
    pub created_at: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewInput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub defects: Option<u64>,
    pub verdict: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskFileCount {
    pub files: u64,
    pub binary: u64,
    pub added: u64,
    pub removed: u64,
    pub at: u64,
    pub source: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskFileCountsResponse {
    #[serde(default)]
    pub counts: std::collections::HashMap<String, TaskFileCount>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunModelUsage {
    pub run_id: String,
    pub task_id: String,
    pub agent: String,
    pub model: String,
    #[serde(default)]
    pub provider: Option<String>,
    pub day: String,
    #[serde(default)]
    pub input_tokens: Option<u64>,
    #[serde(default)]
    pub cached_input_tokens: Option<u64>,
    #[serde(default)]
    pub output_tokens: Option<u64>,
    #[serde(default)]
    pub reasoning_tokens: Option<u64>,
    pub token_source: String,
    #[serde(default)]
    pub credits: Option<f64>,
    #[serde(default)]
    pub billable: Option<bool>,
    #[serde(default)]
    pub credit_source: Option<String>,
    #[serde(default)]
    pub updated_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskUsageSummary {
    pub task_id: String,
    #[serde(default)]
    pub total_tokens: Option<u64>,
    #[serde(default)]
    pub measured: bool,
    #[serde(default)]
    pub model: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalSessionInfo {
    pub id: String,
    pub agent: String,
    pub title: String,
    pub cwd: String,
    pub source: String,
    #[serde(default)]
    pub plan_id: Option<String>,
    #[serde(default)]
    pub task_id: Option<String>,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub connected: bool,
    #[serde(default)]
    pub reconnect_grace_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum BusMsg {
    Event {
        #[serde(rename = "taskId")]
        task_id: String,
        stored: StoredEvent,
    },
    #[serde(rename = "modelUsage")]
    ModelUsage {
        #[serde(rename = "taskId")]
        task_id: String,
        row: RunModelUsage,
    },
    Task {
        task: Task,
    },
    Run {
        run: Run,
    },
    Plan {
        plan: Plan,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelSummary {
    pub requested: Option<String>,
    pub actual: Option<String>,
    pub mismatch: bool,
    pub label: String,
}

fn is_auto(name: &str) -> bool {
    name.trim().eq_ignore_ascii_case("auto")
}

/// Parity with `shared/run-diagnostics.ts#modelDisplaySummary`.
pub fn model_display_summary(
    requested: Option<&str>,
    reported: Option<&str>,
    models_from_usage: &[&str],
) -> ModelSummary {
    let requested = requested.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    let reported = reported.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    let explicit_auto_fallback = requested.as_deref().is_some_and(|r| !is_auto(r))
        && reported.as_deref().is_some_and(is_auto);
    let mut actual = reported;
    if !explicit_auto_fallback
        && (actual.is_none() || actual.as_deref().is_some_and(is_auto))
        && !models_from_usage.is_empty()
    {
        let found = models_from_usage
            .iter()
            .copied()
            .map(str::trim)
            .find(|m| !m.is_empty() && !is_auto(m))
            .or_else(|| models_from_usage.iter().copied().map(str::trim).find(|m| !m.is_empty()));
        if let Some(m) = found {
            actual = Some(m.to_owned());
        }
    }
    let mismatch = requested.as_deref().is_some_and(|r| !is_auto(r))
        && actual.as_deref().is_some()
        && requested.as_deref() != actual.as_deref();
    let label = if let Some(ref a) = actual {
        if !is_auto(a) || requested.is_none() {
            a.clone()
        } else {
            requested.clone().unwrap_or_else(|| a.clone())
        }
    } else {
        requested.clone().unwrap_or_default()
    };
    ModelSummary { requested, actual, mismatch, label }
}

pub fn successful_run(run: &Run) -> bool {
    run.status == "done" && run.check_passed != Some(false) && run.error_category.is_none()
}

pub fn run_diagnostic(run: &Run) -> Option<String> {
    match run.error_category.as_deref() {
        Some("permission") => Some("Agent bị từ chối quyền chạy lệnh. Mở terminal để tiếp tục phiên và duyệt quyền, hoặc cấp permissions rồi retry.".into()),
        Some("check") => Some("Kiểm tra thất bại. Xem log check, sửa lỗi và retry trước khi merge.".into()),
        Some("quota") => {
            if let Some(hint) = run.quota_reset_text.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(format!("Hết hạn mức (mở lại lúc {hint}). Xem log để xử lý và retry."))
            } else if let Some(ts) = run.quota_reset_at {
                Some(format!("Hết hạn mức (reset tại {ts}). Xem log để xử lý và retry."))
            } else {
                Some("Hết hạn mức sử dụng. Xem log để xử lý và retry.".into())
            }
        }
        Some(other) => Some(format!("Agent gặp lỗi ({other}). Xem log để xử lý và retry.")),
        None if run.check_passed == Some(false) => Some("Kiểm tra thất bại. Xem log check, sửa lỗi và retry trước khi merge.".into()),
        None => None,
    }
}

pub fn format_event_line(event: &Value) -> String {
    let kind = event["kind"].as_str().unwrap_or("event");
    match kind {
        "check" => {
            let cmd = event["cmd"].as_str().unwrap_or("");
            let ok = if event["passed"].as_bool() == Some(true) { "PASS" } else { "FAIL" };
            let out = event["output"].as_str().unwrap_or("").trim();
            if out.is_empty() {
                format!("[check:{ok}] {cmd}")
            } else {
                format!("[check:{ok}] {cmd}\n{out}")
            }
        }
        "command" => {
            let cmd = event["cmd"].as_str().unwrap_or("");
            let code = event["exitCode"].as_i64().map(|c| format!(" (exit {c})")).unwrap_or_default();
            let out = event["output"].as_str().unwrap_or("").trim();
            if out.is_empty() { format!("[cmd] {cmd}{code}") } else { format!("[cmd] {cmd}{code}\n{out}") }
        }
        "tool" => {
            let name = event["name"].as_str().unwrap_or("tool");
            let detail = event["detail"].as_str().unwrap_or("");
            if detail.is_empty() { format!("[tool] {name}") } else { format!("[tool:{name}] {detail}") }
        }
        "file_edit" => {
            let path = event["path"].as_str().unwrap_or("");
            let add = event["added"].as_u64();
            let rem = event["removed"].as_u64();
            match (add, rem) {
                (Some(a), Some(r)) => format!("[edit] {path} (+{a}/-{r})"),
                _ => format!("[edit] {path}"),
            }
        }
        "model" => {
            let m = event["model"].as_str().unwrap_or("");
            let src = event["source"].as_str().unwrap_or("");
            if src.is_empty() { format!("[model] {m}") } else { format!("[model:{src}] {m}") }
        }
        "usage" => {
            let inp = event["inputTokens"].as_u64();
            let out = event["outputTokens"].as_u64();
            let fmt_opt = |v: Option<u64>| v.map(|n| n.to_string()).unwrap_or_else(|| "—".into());
            format!("[usage] in={} out={}", fmt_opt(inp), fmt_opt(out))
        }
        _ => {
            let text = event["text"]
                .as_str()
                .or(event["output"].as_str())
                .or(event["status"].as_str());
            format!(
                "[{kind}] {}",
                text.map(str::to_owned).unwrap_or_else(|| event.to_string())
            )
        }
    }
}

pub use crate::core::usage::ModelOffer;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryValidation {
    pub valid: bool,
    pub repo_path: Option<String>,
    pub branch: Option<String>,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectedClient {
    pub id: String,
    pub tool_id: String,
    pub tool_name: String,
    pub pid: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    pub cwd: Option<String>,
    pub last_command: String,
    pub connected_at: u64,
    pub last_seen_at: u64,
    pub request_count: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionHistoryEntry {
    pub id: String,
    pub tool_id: String,
    pub tool_name: String,
    pub pid: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    pub cwd: Option<String>,
    pub last_command: String,
    pub connected_at: u64,
    pub last_seen_at: u64,
    pub request_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeaderGuideResponse {
    pub base_url: String,
    pub data_dir: String,
    pub connect: String,
    pub content: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentStats {
    pub agent: String,
    pub runs: u64,
    pub success_rate: Option<f64>,
    pub avg_duration_ms: Option<f64>,
    pub retry_rate: Option<f64>,
    pub merge_rate: Option<f64>,
    pub cost_usd: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DbCheckResult {
    pub ok: bool,
    pub errors: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inconclusive: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DbRepairResult {
    pub ok: bool,
    pub backup_path: String,
    pub errors: Vec<String>,
    pub row_counts: std::collections::BTreeMap<String, u64>,
    pub strategy: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardAccount {
    pub state: String,
    pub label: Option<String>,
    pub source: String,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardBalance {
    pub remaining: Option<f64>,
    pub unit: Option<String>,
    pub reset_at: Option<String>,
    pub source: String,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardDetail {
    pub label: String,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardQuota {
    pub group: String,
    pub window: String,
    pub remaining: f64,
    pub reset: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardProbeItem {
    pub command: String,
    pub ok: bool,
    pub exit_code: Option<i32>,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardCommand {
    pub id: String,
    pub label: String,
    pub command: String,
    pub context: String,
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanInfo {
    pub name: String,
    pub tier: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renews_at: Option<Option<String>>,
    pub source: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CurrentModel {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<Option<String>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardQuotaWindow {
    pub group: String,
    pub window: String,
    pub remaining_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used: Option<Option<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<Option<f64>>,
    pub unit: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_at: Option<Option<String>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyPoolKey {
    pub label: String,
    pub status: String,
    pub pct: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyPool {
    pub name: String,
    pub total: u64,
    pub ok: u64,
    pub exhausted: u64,
    pub remaining_pct: Option<f64>,
    pub limit_label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_at: Option<Option<String>>,
    pub keys: Vec<KeyPoolKey>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardCheck {
    pub checked_at: u64,
    pub status: String,
    pub version: Option<String>,
    pub account: DashboardAccount,
    pub quota: DashboardBalance,
    pub credits: DashboardBalance,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Vec<DashboardDetail>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quotas: Option<Vec<DashboardQuota>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<PlanInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_model: Option<CurrentModel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models: Option<Vec<ModelOffer>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_windows: Option<Vec<DashboardQuotaWindow>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_pools: Option<Vec<KeyPool>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highlights: Option<Vec<String>>,
    #[serde(default)]
    pub probes: Vec<DashboardProbeItem>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardTool {
    pub agent: String,
    pub title: String,
    pub configured_bin: Option<String>,
    pub installed: bool,
    pub last_check: Option<DashboardCheck>,
    #[serde(default)]
    pub suggestions: Vec<DashboardCommand>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardSnapshot {
    pub generated_at: u64,
    pub tools: Vec<DashboardTool>,
    pub terminal_sessions: Vec<TerminalSessionInfo>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessResourceSample {
    pub pid: u64,
    pub parent_pid: u64,
    pub name: String,
    pub cpu_time_ms: f64,
    pub cpu_percent: Option<f64>,
    pub memory_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_memory_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GpuSample {
    pub name: String,
    pub utilization_percent: Option<f64>,
    pub memory_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceSample {
    pub sampled_at: u64,
    pub scope: String,
    pub cpu_percent: Option<f64>,
    pub memory_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_memory_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_memory_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_memory_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_processes: Option<Vec<ProcessResourceSample>>,
    pub peak_memory_bytes: u64,
    pub cpu_time_ms: f64,
    pub process_count: u64,
    pub gpu: Option<GpuSample>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemInfo {
    pub total_memory_bytes: u64,
    pub used_memory_bytes: u64,
    pub logical_cpu_count: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageCoverage {
    pub token_runs: u64,
    pub cost_runs: u64,
    pub credit_runs: u64,
    pub total_runs: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageResourceSummary {
    pub measured_runs: u64,
    pub peak_memory_bytes: Option<u64>,
    pub observed_cpu_time_ms: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageSummary {
    pub plan_id: Option<String>,
    pub task_count: u64,
    pub run_count: u64,
    pub completed_runs: u64,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
    pub credits: Option<f64>,
    pub reported_credits: Option<f64>,
    pub coverage: UsageCoverage,
    pub resources: UsageResourceSummary,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunResourceSummary {
    pub run_id: String,
    pub samples: u64,
    pub first_sampled_at: u64,
    pub last_sampled_at: u64,
    pub peak_memory_bytes: u64,
    pub peak_cpu_percent: Option<f64>,
    pub observed_cpu_time_ms: f64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelIdentity {
    pub name: String,
    pub provider: Option<String>,
    pub source: String,
    pub generic: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObsModelUsageRow {
    pub agent: String,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub attribution: String,
    pub run_count: u64,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
    pub credits: Option<f64>,
    pub reported_credits: Option<f64>,
    pub coverage: UsageCoverage,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolUsageRow {
    pub agent: String,
    pub models: Vec<ModelIdentity>,
    pub run_count: u64,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
    pub credits: Option<f64>,
    pub reported_credits: Option<f64>,
    pub coverage: UsageCoverage,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunObservation {
    pub task_id: String,
    pub run_id: String,
    pub agent: String,
    pub status: String,
    pub model: Option<String>,
    pub model_source: String,
    pub models: Vec<ModelIdentity>,
    pub current_activity: String,
    pub last_event_at: Option<u64>,
    pub silent_for_ms: Option<u64>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
    pub credits: Option<f64>,
    pub reported_credits: Option<f64>,
    pub usage_by_model: Vec<ObsModelUsageRow>,
    pub resources: Option<RunResourceSummary>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservabilityAppInfo {
    pub version: String,
    pub platform: String,
    pub node_version: String,
    pub uptime_ms: u64,
    pub desktop: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservabilitySnapshot {
    pub sampled_at: u64,
    pub app: ObservabilityAppInfo,
    pub resource: ResourceSample,
    pub history: Vec<ResourceSample>,
    pub system: SystemInfo,
    pub usage: UsageSummary,
    pub plans: Vec<UsageSummary>,
    pub runs: Vec<RunObservation>,
    pub active_jobs: Vec<RunObservation>,
    pub usage_by_tool: Vec<ToolUsageRow>,
    pub usage_by_model: Vec<ObsModelUsageRow>,
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileCounts {
    pub plans: u64,
    pub tasks: u64,
    pub runs: u64,
    pub run_model_usage: u64,
    pub quota_samples: u64,
    pub reviews: u64,
    pub bench_scores: u64,
    pub log_files: u64,
    pub brief_files: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeDiagnostic {
    pub task_id: String,
    pub plan_id: String,
    pub task_status: String,
    pub repo_path: String,
    pub worktree_path: String,
    pub expected_branch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_branch: Option<String>,
    pub repo_exists: bool,
    pub worktree_exists: bool,
    pub valid: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileMigrationManifest {
    pub schema_version: u32,
    pub manifest_version: u32,
    pub migration_id: String,
    pub created_at: u64,
    pub src_dir: String,
    pub dst_dir: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_db_path: Option<String>,
    pub dst_existed_before: bool,
    pub db_user_version: i64,
    pub integrity_ok: bool,
    pub counts_src: ProfileCounts,
    pub counts_dst: ProfileCounts,
    #[serde(default)]
    pub interrupted_task_ids: Vec<String>,
    #[serde(default)]
    pub interrupted_run_ids: Vec<String>,
    #[serde(default)]
    pub copied_configs: Vec<String>,
    #[serde(default)]
    pub excluded_files: Vec<String>,
    #[serde(default)]
    pub worktrees: Vec<WorktreeDiagnostic>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileImportResult {
    pub ok: bool,
    pub dry_run: bool,
    pub src_dir: String,
    pub dst_dir: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest: Option<ProfileMigrationManifest>,
    #[serde(default)]
    pub errors: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileVerifyResult {
    pub ok: bool,
    pub profile_dir: String,
    pub db_exists: bool,
    pub db_integrity_ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_version: Option<i64>,
    pub downgrade_compatible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counts: Option<ProfileCounts>,
    #[serde(default)]
    pub json_files_checked: Vec<String>,
    #[serde(default)]
    pub invalid_json_files: Vec<String>,
    #[serde(default)]
    pub missing_log_files: Vec<String>,
    #[serde(default)]
    pub invalid_log_files: Vec<String>,
    #[serde(default)]
    pub missing_brief_files: Vec<String>,
    #[serde(default)]
    pub worktrees: Vec<WorktreeDiagnostic>,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub errors: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileBackupResult {
    pub ok: bool,
    pub profile_dir: String,
    pub backup_dir: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub db_backup_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_version: Option<i64>,
    #[serde(default)]
    pub copied_files: Vec<String>,
    #[serde(default)]
    pub excluded_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counts: Option<ProfileCounts>,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub errors: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileRollbackResult {
    pub ok: bool,
    pub dry_run: bool,
    pub manifest_path: String,
    pub src_dir: String,
    pub dst_dir: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restored_from: Option<String>,
    pub restored_dst: bool,
    pub src_integrity_ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub src_user_version: Option<i64>,
    pub src_ready_for_legacy: bool,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub errors: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reference() -> Value {
        serde_json::from_str(include_str!("../../../../test/fixtures/renew/contract-v1.json")).unwrap()
    }

    fn reference_v2() -> Value {
        serde_json::from_str(include_str!("../../../../test/fixtures/renew/contract-v2.json")).unwrap()
    }

    #[test]
    fn reads_node_jobs_before_and_after_merge_and_failure() {
        let data = reference();
        for (entry, expected) in [(&data["success"]["body"][0], "review"), (&data["merged"]["body"], "merged"), (&data["failedResult"]["body"], "failed")] {
            let task: Task = serde_json::from_value(entry["task"].clone()).unwrap();
            assert_eq!(task.status, expected);
            assert_eq!(task.agent, "fake");
        }
        let merged: Task = serde_json::from_value(data["merged"]["body"]["task"].clone()).unwrap();
        assert_eq!(merged.title, "Renew · kiểm chứng");
        assert_eq!(data["merged"]["body"]["files"].as_array().unwrap().len(), 2);
        let result: TaskResult = serde_json::from_value(data["merged"]["body"].clone()).unwrap();
        assert_eq!(result.files.len(), 2);
        assert!(result.run.is_some());
    }

    #[test]
    fn reads_attempts_and_usage_without_losing_zero_or_null() {
        let data = reference();
        for (entry, attempt) in [(&data["success"]["body"][0]["run"], 1), (&data["retry"]["body"], 2), (&data["continued"]["body"], 3)] {
            let run: RunRef = serde_json::from_value(entry.clone()).unwrap();
            assert_eq!(run.attempt, attempt);
            assert!(!run.id.is_empty());
            let full_run: Run = serde_json::from_value(entry.clone()).unwrap();
            assert_eq!(full_run.attempt, attempt);
        }
        let events: Vec<EventEnvelope> = serde_json::from_value(data["events"]["body"].clone()).unwrap();
        let usage = events.iter().find(|row| row.event["kind"] == "usage").unwrap();
        assert_eq!(usage.event["inputTokens"], 0);
        assert_eq!(usage.event["outputTokens"], 0);
        assert_eq!(usage.event["costUsd"], 0);
        assert!(data["success"]["body"][0]["run"]["model"].is_null());
        assert!(data["failedResult"]["body"]["run"]["inputTokens"].is_null());
    }

    #[test]
    fn reads_contract_v2_statuses_and_preserves_null_vs_zero() {
        let data = reference_v2();
        assert_eq!(data["formatVersion"], 2);

        // Stop + Takeover lifecycle statuses (`lifecycleAndTakeover`).
        let lifecycle = &data["lifecycleAndTakeover"];
        assert_eq!(lifecycle["stoppedStatus"], 204);
        assert_eq!(lifecycle["afterStopTaskStatus"], "interrupted");
        assert_eq!(lifecycle["afterStopRunStatus"], "interrupted");
        assert_eq!(lifecycle["tookStatus"], 204);
        assert_eq!(lifecycle["ptyReadySeen"], true);
        assert_eq!(lifecycle["ptyEchoSeen"], true);
        assert_eq!(lifecycle["doneStatus"], 204);
        assert_eq!(lifecycle["afterDoneTaskStatus"], "review");
        assert_eq!(lifecycle["afterDoneRunStatus"], "done");
        assert_eq!(lifecycle["discardStatus"], 204);
        assert_eq!(lifecycle["afterDiscardTaskStatus"], "discarded");
        assert_eq!(lifecycle["deniedPtyClose"]["code"], 1008);

        for (task_id, status_value) in [
            (lifecycle["takeTaskId"].as_str().unwrap(), &lifecycle["afterStopTaskStatus"]),
            (lifecycle["takeTaskId"].as_str().unwrap(), &lifecycle["afterDoneTaskStatus"]),
            (lifecycle["takeTaskId"].as_str().unwrap(), &lifecycle["afterDiscardTaskStatus"]),
        ] {
            let task: Task = serde_json::from_value(serde_json::json!({
                "id": task_id,
                "title": "Hang takeover",
                "agent": "fake",
                "status": status_value,
            }))
            .unwrap();
            assert_eq!(task.status, status_value.as_str().unwrap());
        }

        // Recovery branch (`recovery`).
        let recovery = &data["recovery"];
        assert_eq!(recovery["recoveredOrphanTaskStatus"], "interrupted");
        assert_eq!(recovery["recoveredOrphanRunCount"], 1);
        assert_eq!(recovery["recoveredOrphanLatestRunStatus"], "interrupted");
        assert_eq!(recovery["preservedCrashLogPresent"], true);
        assert_eq!(recovery["queuedAfterRecoverStatus"], "review");

        let orphan_task: Task = serde_json::from_value(serde_json::json!({
            "id": "t-orphan",
            "title": "Crash orphan",
            "agent": "fake",
            "status": recovery["recoveredOrphanTaskStatus"],
        }))
        .unwrap();
        assert_eq!(orphan_task.status, "interrupted");

        let queued_task: Task = serde_json::from_value(serde_json::json!({
            "id": "t-queued",
            "title": "Queued behind crash",
            "agent": "fake",
            "status": recovery["queuedAfterRecoverStatus"],
        }))
        .unwrap();
        assert_eq!(queued_task.status, "review");

        let orphan_run: RunRef = serde_json::from_value(serde_json::json!({
            "id": "r-orphan",
            "attempt": recovery["recoveredOrphanRunCount"],
        }))
        .unwrap();
        assert_eq!(orphan_run.attempt, 1);

        let zero_run: RunRef = serde_json::from_value(serde_json::json!({
            "id": "r-zero",
            "attempt": 0,
        }))
        .unwrap();
        assert_eq!(zero_run.attempt, 0);

        // AGY commandPolicy branch (`commandPermissions`).
        let perms = &data["commandPermissions"];
        assert_eq!(perms["agyAsk"]["rules"], serde_json::json!(["read_file(C:/main repo)"]));
        assert_eq!(
            perms["agyCheckOnly"]["rules"],
            serde_json::json!(["command(npx tsc --noEmit)", "command(npx vitest run)"])
        );
        assert_eq!(perms["agyAuto"]["rules"], serde_json::json!(["command(*)"]));
        assert_eq!(perms["badPolicy"]["status"], 400);
        assert_eq!(perms["badAllowed"]["status"], 400);
        assert_eq!(perms["acceptedRun"]["taskId"], "t-1");
        assert_eq!(perms["acceptedRun"]["commandPolicy"], "check-only");
        assert_eq!(perms["acceptedRun"]["allowedCommands"], serde_json::json!(["node -v"]));
        assert!(
            perms["agySeenArgs"][0]
                .as_array()
                .unwrap()
                .iter()
                .any(|arg| arg == "accept-edits")
        );

        let agy_task: Task = serde_json::from_value(serde_json::json!({
            "id": perms["acceptedRun"]["taskId"],
            "title": "Policy agy",
            "agent": "agy",
            "status": "review",
        }))
        .unwrap();
        assert_eq!(agy_task.id, "t-1");
        assert_eq!(agy_task.agent, "agy");

        let branch_events: Vec<EventEnvelope> = serde_json::from_value(serde_json::json!([
            { "event": { "kind": "status", "status": lifecycle["afterStopRunStatus"] } },
            { "event": { "kind": "status", "status": lifecycle["afterDoneRunStatus"] } },
            { "event": { "kind": "status", "status": recovery["recoveredOrphanLatestRunStatus"] } },
            { "event": { "kind": "message", "text": "preserved crash log line" } },
            { "event": { "kind": "tool", "name": "command_permissions", "detail": "AGY check-only: command(node -v) (session only)" } },
            { "event": { "kind": "usage", "inputTokens": 0, "cachedInputTokens": null, "outputTokens": 0, "costUsd": 0 } }
        ]))
        .unwrap();
        assert_eq!(branch_events[0].event["status"], "interrupted");
        assert_eq!(branch_events[1].event["status"], "done");
        assert_eq!(branch_events[2].event["status"], "interrupted");
        assert_eq!(branch_events[4].event["name"], "command_permissions");
        assert_eq!(branch_events[5].event["inputTokens"], 0);
        assert!(!branch_events[5].event["inputTokens"].is_null());
        assert!(branch_events[5].event["cachedInputTokens"].is_null());
        assert_eq!(branch_events[5].event["costUsd"], 0);
        assert!(!branch_events[5].event["costUsd"].is_null());

        // Preserve `null` distinct from `0` in `evalReviewBenchPrices` & v2 sections.
        let eval_branch = &data["evalReviewBenchPrices"];
        let free_model = &eval_branch["putPrices"]["body"]["models"]["m-free"];
        assert_eq!(free_model["input"], 0);
        assert!(!free_model["input"].is_null());
        assert_eq!(free_model["cachedInput"], 0);
        assert_eq!(free_model["output"], 0);

        let rows = eval_branch["evalSummary"]["body"]["rows"].as_array().unwrap();
        let agy_unknown = rows.iter().find(|row| row["id"] == "[\"agy\",null,\"unknown\"]").unwrap();
        assert!(agy_unknown["provider"].is_null());
        assert!(agy_unknown["tokens"]["input"].is_null());
        assert!(agy_unknown["tokens"]["output"].is_null());
        assert!(agy_unknown["speed"]["outTps"].is_null());
        assert_eq!(agy_unknown["speed"]["samples"], 0);
        assert!(!agy_unknown["speed"]["samples"].is_null());
        assert!(agy_unknown["review"]["avgScore"].is_null());
        assert_eq!(agy_unknown["review"]["count"], 0);
        assert_eq!(agy_unknown["review"]["defects"], 0);
        assert!(agy_unknown["cost"]["usd"].is_null());
        assert_eq!(agy_unknown["cost"]["coverage"], 0);
        assert!(agy_unknown["rank"].is_null());

        let fake_unknown = rows.iter().find(|row| row["id"] == "[\"fake\",null,\"unknown\"]").unwrap();
        assert_eq!(fake_unknown["tokens"]["input"], 0);
        assert!(!fake_unknown["tokens"]["input"].is_null());
        assert!(fake_unknown["tokens"]["cached"].is_null());
        assert_eq!(fake_unknown["tokens"]["output"], 0);
        assert_eq!(fake_unknown["tokens"]["total"], 0);

        let by_agent = eval_branch["usageReport"]["body"]["byAgent"].as_array().unwrap();
        let by_agy = by_agent.iter().find(|row| row["agent"] == "agy").unwrap();
        assert!(by_agy["tokens"]["input"].is_null());
        assert!(by_agy["cost"]["marketUsd"].is_null());
        assert_eq!(by_agy["cost"]["pricedEntries"], 0);
        assert!(!by_agy["cost"]["pricedEntries"].is_null());

        let by_model = eval_branch["usageReport"]["body"]["byModel"].as_array().unwrap();
        let m_unpriced = by_model.iter().find(|row| row["model"] == "m-unpriced").unwrap();
        assert_eq!(m_unpriced["tokens"]["cached"], 0);
        assert!(!m_unpriced["tokens"]["cached"].is_null());
        assert!(m_unpriced["cost"]["marketUsd"].is_null());

        assert!(data["terminalSessions"]["created"]["body"]["taskId"].is_null());
        let term: TerminalSessionInfo =
            serde_json::from_value(data["terminalSessions"]["created"]["body"].clone()).unwrap();
        assert!(term.task_id.is_none());
        assert_eq!(term.source, "plan");
        assert_eq!(term.plan_id.as_deref(), Some("p-1"));

        let repair_counts = &data["dbMaintenance"]["dbRepair"]["rowCounts"];
        assert_eq!(repair_counts["bench_scores"], 0);
        assert!(!repair_counts["bench_scores"].is_null());
    }

    #[test]
    fn decodes_bus_messages_and_model_mismatch_summary() {
        let bus_task: BusMsg = serde_json::from_value(serde_json::json!({
            "type": "task",
            "task": { "id": "t-1", "planId": "p-1", "title": "Tiếng Việt", "agent": "qodercli", "status": "running" }
        })).unwrap();
        assert!(matches!(bus_task, BusMsg::Task { .. }));

        let bus_ev: BusMsg = serde_json::from_value(serde_json::json!({
            "type": "event",
            "taskId": "t-1",
            "stored": { "runId": "r-1", "seq": 4, "ts": 123456, "event": { "kind": "message", "text": "hello" } }
        })).unwrap();
        if let BusMsg::Event { task_id, stored } = bus_ev {
            assert_eq!(task_id, "t-1");
            assert_eq!(stored.run_id, "r-1");
            assert_eq!(stored.seq, 4);
        } else {
            panic!("expected BusMsg::Event");
        }

        let mismatch = model_display_summary(Some("Qwen4-Max-Preview"), Some("auto"), &["Qwen3.8-Flash"]);
        assert!(mismatch.mismatch);
        assert_eq!(mismatch.actual.as_deref(), Some("auto"));
        assert_eq!(mismatch.label, "Qwen4-Max-Preview");

        let req = CreateTaskRequest {
            plan_id: "p-1".into(),
            agent: "qodercli".into(),
            title: "Test".into(),
            brief: "Body".into(),
            reasoning_effort: Some(None),
            ..Default::default()
        };
        let serialized = serde_json::to_value(&req).unwrap();
        assert!(serialized["reasoningEffort"].is_null());
        assert!(serialized.get("model").is_none());
        assert!(serialized.get("checkCmd").is_none());
    }
}
