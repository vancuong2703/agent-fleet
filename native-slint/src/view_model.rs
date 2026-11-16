//! Pure view-model mapping, state parity helpers, and `--demo` fixtures for P2 Slint UI.
#![allow(dead_code)]

use crate::bus::{BusStatus, FleetCache};
use crate::preferences::PreferencesStore;
use crate::protocol::{
    AgentInfo, AgentModelList, DiffFile, MergeResult, Plan, ReasoningOptions, ReviewInput, Run,
    RunModelUsage, Task, TaskFileCount, TaskReview, TaskUsageSummary, model_display_summary,
    run_diagnostic, successful_run,
};
use crate::terminal::TerminalTabSnapshot;
use crate::{
    AgentOption, DiffFileRow, JobRow, ModelOption, PlanOption, PrefsUi, ReviewRow, RunOption,
    TerminalCell, TerminalRow, TerminalTabRow, ThinkingOption,
};
use slint::{ModelRc, VecModel};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatusPresentation {
    pub label: &'static str,
    pub glyph: &'static str,
    pub tone: &'static str,
}

/// Maps backend task statuses identically to `web/src/store-status.ts`.
pub fn status_meta(status: &str, english: bool) -> StatusPresentation {
    match status {
        "queued" => StatusPresentation {
            label: if english { "Queued" } else { "Đang chờ" },
            glyph: "○",
            tone: "warn",
        },
        "running" => StatusPresentation {
            label: if english { "Running" } else { "Đang chạy" },
            glyph: "●",
            tone: "warn",
        },
        "taken_over" => StatusPresentation {
            label: if english { "Taken over" } else { "Đang cầm lái" },
            glyph: "▶",
            tone: "warn",
        },
        "review" => StatusPresentation {
            label: if english { "Review" } else { "Chờ duyệt" },
            glyph: "◎",
            tone: "warn",
        },
        "done" => StatusPresentation {
            label: if english { "Done" } else { "Hoàn tất" },
            glyph: "✓",
            tone: "ok",
        },
        "merged" => StatusPresentation {
            label: if english { "Merged" } else { "Đã merge" },
            glyph: "✓",
            tone: "ok",
        },
        "failed" => StatusPresentation {
            label: if english { "Failed" } else { "Thất bại" },
            glyph: "×",
            tone: "bad",
        },
        "timeout" => StatusPresentation {
            label: if english { "Timeout" } else { "Hết giờ" },
            glyph: "!",
            tone: "bad",
        },
        "interrupted" => StatusPresentation {
            label: if english { "Stopped" } else { "Đã dừng" },
            glyph: "■",
            tone: "plain",
        },
        "quota" => StatusPresentation {
            label: if english { "Quota" } else { "Hết quota" },
            glyph: "‖",
            tone: "warn",
        },
        "discarded" => StatusPresentation {
            label: if english { "Discarded" } else { "Đã huỷ" },
            glyph: "—",
            tone: "plain",
        },
        _ => StatusPresentation {
            label: if english { "Unknown" } else { "Không rõ" },
            glyph: "?",
            tone: "plain",
        },
    }
}

/// Produces the short outcome chip shown alongside status in job rows and details.
pub fn outcome_meta(task: &Task, latest_run: Option<&Run>, english: bool) -> (String, &'static str) {
    if let Some(run) = latest_run {
        if successful_run(run) {
            let label = if run.check_passed == Some(true) {
                if english { "Check passed" } else { "Check đạt" }
            } else if english {
                "Verified"
            } else {
                "Đạt"
            };
            return (label.into(), "ok");
        }
        if run.error_category.as_deref() == Some("permission") {
            return (
                if english { "Needs permission" } else { "Cần duyệt quyền" }.into(),
                "warn",
            );
        }
        if run.error_category.as_deref() == Some("quota") || task.status == "quota" {
            return (
                if english { "Quota limit" } else { "Hết hạn mức" }.into(),
                "warn",
            );
        }
        if run.error_category.as_deref() == Some("check") || run.check_passed == Some(false) {
            return (
                if english { "Check failed" } else { "Check lỗi" }.into(),
                "bad",
            );
        }
        if let Some(category) = run.error_category.as_deref().filter(|c| !c.is_empty()) {
            return (format!("Lỗi: {category}"), "bad");
        }
        if run.wip_committed == Some(true) {
            return (
                if english { "WIP saved" } else { "Đã lưu WIP" }.into(),
                "warn",
            );
        }
        if let Some(warn) = run.branch_warning.as_deref().filter(|w| !w.trim().is_empty()) {
            return (warn.trim().to_string(), "warn");
        }
    }
    if task.status == "review" {
        return (
            if english { "Awaiting review" } else { "Chờ đánh giá" }.into(),
            "warn",
        );
    }
    (String::new(), "plain")
}

/// Formats token counts without ever turning missing/unmeasured `None` into `0`.
pub fn format_usage_label(summary: Option<&TaskUsageSummary>, latest_run: Option<&Run>) -> String {
    if let Some(summary) = summary {
        if summary.measured {
            if let Some(total) = summary.total_tokens {
                return format_token_count(total);
            }
        }
        return "—".into();
    }
    if let Some(run) = latest_run {
        if let (Some(inp), Some(out)) = (run.input_tokens, run.output_tokens) {
            return format_token_count(inp.saturating_add(out));
        }
        if let Some(total) = run.output_tokens.or(run.input_tokens) {
            return format_token_count(total);
        }
    }
    "—".into()
}

pub fn format_token_count(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        format!("{:.1}M tok", tokens as f64 / 1_000_000.0)
    } else if tokens >= 1_000 {
        format!("{:.1}k tok", tokens as f64 / 1_000.0)
    } else {
        format!("{tokens} tok")
    }
}

pub fn format_duration_label(task: &Task, latest_run: Option<&Run>) -> String {
    let ms = latest_run
        .and_then(|run| run.duration_ms)
        .or_else(|| {
            latest_run
                .and_then(|r| Some((r.started_at?, r.ended_at?)))
                .map(|(s, e)| e.saturating_sub(s))
        })
        .or_else(|| task.finished_at.map(|e| e.saturating_sub(task.created_at)));
    let Some(ms) = ms else { return "—".into() };
    format_duration_ms(ms)
}

pub fn format_duration_ms(ms: u64) -> String {
    if ms < 1_000 {
        return format!("{ms}ms");
    }
    let total_secs = ms / 1_000;
    if total_secs < 60 {
        return format!("{total_secs}s");
    }
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    if mins < 60 {
        return format!("{mins}m {secs:02}s");
    }
    let hours = mins / 60;
    let rem_mins = mins % 60;
    format!("{hours}h {rem_mins:02}m")
}

pub fn format_files_label(
    task: &Task,
    file_count: Option<&TaskFileCount>,
    english: bool,
) -> String {
    if let Some(fc) = file_count {
        let noun = if english {
            if fc.files == 1 { "file" } else { "files" }
        } else {
            "tệp"
        };
        if fc.files == 0 && fc.binary == 0 {
            return if english { "0 files" } else { "0 tệp" }.into();
        }
        return format!("{} {noun} (+{}/-{})", fc.files, fc.added, fc.removed);
    }
    if let Some(snapshot) = task.files_snapshot.as_ref() {
        let count = snapshot.len();
        let added: u64 = snapshot.iter().map(|f| f.added).sum();
        let removed: u64 = snapshot.iter().map(|f| f.removed).sum();
        let noun = if english {
            if count == 1 { "file" } else { "files" }
        } else {
            "tệp"
        };
        return format!("{count} {noun} (+{added}/-{removed})");
    }
    "—".into()
}

/// Filters tasks by selected plan, segmented status filter, and case-insensitive search query.
pub fn filter_tasks<'a>(
    tasks: &'a [Task],
    selected_plan_id: Option<&str>,
    status_filter: &str,
    query: &str,
) -> Vec<&'a Task> {
    let plan_filter = selected_plan_id.map(str::trim).filter(|id| !id.is_empty());
    let needle = query.trim().to_lowercase();
    let mut filtered: Vec<&'a Task> = tasks
        .iter()
        .filter(|task| match plan_filter {
            Some(pid) => task.plan_id == pid,
            None => true,
        })
        .filter(|task| matches_status_filter(&task.status, status_filter))
        .filter(|task| {
            if needle.is_empty() {
                return true;
            }
            task.title.to_lowercase().contains(&needle)
                || task.agent.to_lowercase().contains(&needle)
                || task.id.to_lowercase().contains(&needle)
                || task.status.to_lowercase().contains(&needle)
        })
        .collect();
    // Keep active work and newest tasks near the top cleanly.
    filtered.sort_by(|a, b| b.created_at.cmp(&a.created_at).then_with(|| a.id.cmp(&b.id)));
    filtered
}

fn matches_status_filter(status: &str, filter: &str) -> bool {
    match filter {
        "" | "all" => true,
        "active" => matches!(status, "queued" | "running" | "taken_over"),
        "review" => status == "review",
        "failed" => matches!(status, "failed" | "timeout" | "interrupted" | "quota"),
        "done" => matches!(status, "done" | "merged"),
        "discarded" => status == "discarded",
        other => status == other,
    }
}

/// Parity with `server/service.ts:302` merge-gate check.
pub fn needs_force_merge_for(task: &Task, latest_run: Option<&Run>) -> bool {
    if matches!(task.status.as_str(), "failed" | "timeout" | "quota") {
        return true;
    }
    if let Some(run) = latest_run {
        return run.check_passed == Some(false)
            || run.error_category.is_some()
            || run.status != "done";
    }
    false
}

/// Formats server merge conflict/rejection responses for inline user review without auto-forcing.
pub fn merge_conflict_summary(result: &MergeResult, english: bool) -> (String, String) {
    let files = if !result.overlapping.is_empty() {
        result.overlapping.join("\n")
    } else {
        result.files.join("\n")
    };
    let headline = if let Some(msg) = result.message.as_deref().filter(|m| !m.trim().is_empty()) {
        msg.trim().to_string()
    } else {
        match result.reason.as_deref() {
            Some("conflict") => if english {
                "Merge conflict on branch files. Resolve or inspect before merging."
            } else {
                "Xung đột file khi merge nhánh. Hãy kiểm tra trước khi merge tiếp."
            }
            .into(),
            Some("dirty") | Some("dirty_unrelated") => if english {
                "Target working tree has uncommitted changes."
            } else {
                "Thư mục gốc đang có thay đổi chưa commit."
            }
            .into(),
            Some(other) => format!("Merge halted ({other})"),
            None => if english {
                "Merge did not complete."
            } else {
                "Merge chưa hoàn tất."
            }
            .into(),
        }
    };
    (headline, files)
}

/// Generation counter dropping late model/reasoning HTTP replies after the user switched agent/model.
#[derive(Debug, Default)]
pub struct MetadataRequestTracker {
    generation: u64,
    active_agent: String,
    active_model: Option<String>,
}

impl MetadataRequestTracker {
    pub fn begin(&mut self, agent: &str, model: Option<&str>) -> u64 {
        self.generation = self.generation.saturating_add(1);
        self.active_agent = agent.to_string();
        self.active_model = model.map(str::to_owned);
        self.generation
    }

    pub fn accepts(&self, generation: u64, agent: &str) -> bool {
        self.generation == generation && self.active_agent == agent
    }

    pub fn accepts_reasoning(&self, generation: u64, agent: &str, model: Option<&str>) -> bool {
        self.generation == generation
            && self.active_agent == agent
            && self.active_model.as_deref() == model
    }

    pub fn current_generation(&self) -> u64 {
        self.generation
    }
}

/// Returns `(model, reasoning_effort)` inherited from the selected run on retry/continue.
pub fn retry_inherited_params(run: Option<&Run>) -> (Option<String>, Option<Option<String>>) {
    let Some(run) = run else {
        return (None, None);
    };
    let model = run
        .model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let reasoning = run
        .reasoning_effort
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| Some(s.to_string()));
    (model, reasoning)
}

pub fn pick_preferred_agent(agents: &[AgentInfo], preferred: Option<&str>) -> usize {
    if agents.is_empty() {
        return 0;
    }
    if let Some(pref) = preferred.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(idx) = agents.iter().position(|a| a.id == pref) {
            return idx;
        }
    }
    agents.iter().position(|a| a.ok).unwrap_or(0)
}

/// Builds Slint `ModelOption` entries with `"default (CLI)"` first and resolves chosen model index.
pub fn reconcile_models(
    list: Option<&AgentModelList>,
    preferred_model: Option<&str>,
    english: bool,
) -> (Vec<ModelOption>, usize, Option<String>) {
    let mut rows = vec![ModelOption {
        id: "".into(),
        label: if english {
            "Default (CLI)"
        } else {
            "Mặc định (CLI)"
        }
        .into(),
        provider: "".into(),
        is_default: true,
        is_free: false,
    }];
    let mut chosen_id: Option<String> = None;
    if let Some(list) = list {
        let mut sorted: Vec<_> = list.models.iter().filter(|m| !m.hidden).collect();
        sorted.sort_by(|a, b| b.pinned.cmp(&a.pinned).then_with(|| a.label.cmp(&b.label)));
        for model in sorted {
            let provider = model
                .id
                .split_once('/')
                .map(|(p, _)| p)
                .unwrap_or("")
                .to_string();
            let is_free = model.id.ends_with(":free")
                || model.label.to_ascii_lowercase().contains("free");
            let is_default = list.default_model.as_deref() == Some(model.id.as_str());
            rows.push(ModelOption {
                id: model.id.clone().into(),
                label: model.label.clone().into(),
                provider: provider.into(),
                is_default,
                is_free,
            });
        }
    }
    let idx = if let Some(pref) = preferred_model.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(found) = rows.iter().position(|m| m.id.as_str() == pref) {
            chosen_id = Some(pref.to_string());
            found
        } else {
            0
        }
    } else {
        0
    };
    (rows, idx, chosen_id)
}

/// Builds `ThinkingOption` chips and resets invalid reasoning levels back to CLI default (`""`).
pub fn reconcile_thinking(
    options: Option<&ReasoningOptions>,
    preferred_thinking: Option<&str>,
    english: bool,
) -> (Vec<ThinkingOption>, usize, Option<String>, String) {
    let mut rows = vec![ThinkingOption {
        value: "".into(),
        label: if english { "CLI default" } else { "Mặc định CLI" }.into(),
    }];
    let Some(options) = options else {
        return (rows, 0, None, String::new());
    };
    for level in &options.levels {
        if !level.trim().is_empty() {
            rows.push(ThinkingOption {
                value: level.clone().into(),
                label: level.clone().into(),
            });
        }
    }
    let chosen_idx = preferred_thinking
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|pref| rows.iter().position(|t| t.value.as_str() == pref))
        .unwrap_or(0);
    let chosen_val = if chosen_idx == 0 {
        None
    } else {
        Some(rows[chosen_idx].value.to_string())
    };
    let reset_notice = match preferred_thinking.map(str::trim).filter(|s| !s.is_empty()) {
        Some(prev) if chosen_idx == 0 => {
            if english {
                format!("Reset unsupported reasoning '{prev}' to CLI default.")
            } else {
                format!("Đã đặt lại reasoning '{prev}' không hỗ trợ về mặc định CLI.")
            }
        }
        _ => String::new(),
    };
    (rows, chosen_idx, chosen_val, reset_notice)
}

/// Token consumed by `SettingsPanel.ws-tone` plus human-readable status pill for top bar.
pub fn ws_status_presentation(status: &BusStatus, english: bool) -> (&'static str, String, &'static str) {
    match status {
        BusStatus::Live => (
            "connected",
            if english { "Connected (WS)" } else { "Đã kết nối (WS)" }.into(),
            "ok",
        ),
        BusStatus::Connecting => (
            "connecting",
            if english { "Connecting..." } else { "Đang kết nối..." }.into(),
            "warn",
        ),
        BusStatus::Reconnecting { attempt } => (
            "reconnecting",
            if english {
                format!("Reconnecting #{attempt}")
            } else {
                format!("Đang nối lại #{attempt}")
            },
            "warn",
        ),
        BusStatus::InstanceChanged => (
            "offline",
            if english {
                "Server restarted — refresh required"
            } else {
                "Server vừa khởi động lại"
            }
            .into(),
            "bad",
        ),
        BusStatus::Offline { .. } => (
            "offline",
            if english { "Offline" } else { "Mất kết nối" }.into(),
            "bad",
        ),
    }
}

pub fn build_review_input(
    run_id: Option<String>,
    verdict: &str,
    score_str: &str,
    defects_str: &str,
    category: &str,
    note: &str,
) -> ReviewInput {
    let clean_verdict = match verdict.trim() {
        "pass" | "partial" | "fail" => verdict.trim().to_string(),
        _ => "pass".into(),
    };
    let score = score_str
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(0.0, 10.0));
    let defects = defects_str.trim().parse::<u64>().ok();
    ReviewInput {
        run_id,
        score,
        defects,
        verdict: clean_verdict,
        category: Some(category.trim())
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        note: Some(note.trim())
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
    }
}

pub fn to_plan_options(plans: &[Plan]) -> Vec<PlanOption> {
    plans
        .iter()
        .map(|p| PlanOption {
            id: p.id.clone().into(),
            name: p.name.clone().into(),
            repo_path: p.repo_path.clone().into(),
            base_branch: p.base_branch.clone().into(),
        })
        .collect()
}

pub fn to_agent_options(agents: &[AgentInfo], english: bool) -> Vec<AgentOption> {
    if agents.is_empty() {
        return vec![
            AgentOption {
                id: "codex".into(),
                label: "Codex".into(),
                available: true,
                detail: "".into(),
            },
            AgentOption {
                id: "opencode".into(),
                label: "OpenCode".into(),
                available: true,
                detail: "".into(),
            },
            AgentOption {
                id: "qodercli".into(),
                label: "Qoder CLI".into(),
                available: true,
                detail: "".into(),
            },
            AgentOption {
                id: "dsh".into(),
                label: "DeepSeek Harness".into(),
                available: true,
                detail: "".into(),
            },
        ];
    }
    agents
        .iter()
        .map(|a| {
            let label = match a.id.as_str() {
                "codex" => "Codex",
                "opencode" => "OpenCode",
                "qodercli" => "Qoder CLI",
                "dsh" => "DeepSeek Harness",
                "agy" => "AGY",
                other => other,
            };
            let detail = if a.ok {
                a.version.clone().unwrap_or_default()
            } else {
                a.reason
                    .clone()
                    .unwrap_or_else(|| if english { "Unavailable" } else { "Chưa sẵn sàng" }.into())
            };
            AgentOption {
                id: a.id.clone().into(),
                label: label.into(),
                available: a.ok,
                detail: detail.into(),
            }
        })
        .collect()
}

pub fn to_job_rows(cache: &FleetCache, tasks: &[&Task], english: bool) -> Vec<JobRow> {
    let plan_names: HashMap<&str, &str> = cache
        .plans
        .iter()
        .map(|p| (p.id.as_str(), p.name.as_str()))
        .collect();
    tasks
        .iter()
        .map(|task| {
            let runs = cache.runs_by_task.get(&task.id);
            let latest_run = runs.and_then(|list| list.iter().max_by_key(|r| r.attempt));
            let status_ui = status_meta(&task.status, english);
            let (outcome_text, outcome_tone) = outcome_meta(task, latest_run, english);
            let summary = cache.usage_by_task.get(&task.id);
            let usage_rows = cache.usage_rows_by_task.get(&task.id);
            let model_refs: Vec<&str> = usage_rows
                .map(|rows| rows.iter().map(|r| r.model.as_str()).collect())
                .unwrap_or_else(|| {
                    summary
                        .and_then(|s| s.model.as_deref())
                        .into_iter()
                        .collect()
                });
            let requested = latest_run.and_then(|r| r.model.as_deref());
            let reported = latest_run.and_then(|r| r.reported_model.as_deref());
            let model_sum = model_display_summary(requested, reported, &model_refs);
            let model_summary = if model_sum.label.is_empty() {
                "—".into()
            } else {
                model_sum.label
            };
            let files_label =
                format_files_label(task, cache.file_counts.get(&task.id), english);
            let usage_label = format_usage_label(summary, latest_run);
            let duration_label = format_duration_label(task, latest_run);
            let has_takeover = matches!(task.status.as_str(), "running" | "taken_over");
            let can_stop = matches!(task.status.as_str(), "queued" | "running");
            let can_mark_done = task.status == "taken_over";
            let can_retry = task.is_retryable();
            let can_continue = task.is_retryable();
            let can_merge = task.is_mergeable();
            let needs_force_merge = can_merge && needs_force_merge_for(task, latest_run);
            let can_discard = task.is_discardable();

            JobRow {
                id: task.id.clone().into(),
                plan_id: task.plan_id.clone().into(),
                plan_name: plan_names
                    .get(task.plan_id.as_str())
                    .copied()
                    .unwrap_or("")
                    .into(),
                title: task.title.clone().into(),
                agent: task.agent.clone().into(),
                status: task.status.clone().into(),
                status_label: status_ui.label.into(),
                status_glyph: status_ui.glyph.into(),
                status_tone: status_ui.tone.into(),
                outcome_text: outcome_text.into(),
                outcome_tone: outcome_tone.into(),
                model_summary: model_summary.into(),
                model_mismatch: model_sum.mismatch,
                files_label: files_label.into(),
                usage_label: usage_label.into(),
                duration_label: duration_label.into(),
                check_cmd: task.check_cmd.clone().unwrap_or_default().into(),
                has_takeover,
                can_stop,
                can_mark_done,
                can_retry,
                can_continue,
                can_merge,
                needs_force_merge,
                can_discard,
            }
        })
        .collect()
}

pub fn empty_job_row() -> JobRow {
    JobRow {
        id: "".into(),
        plan_id: "".into(),
        plan_name: "".into(),
        title: "".into(),
        agent: "".into(),
        status: "".into(),
        status_label: "".into(),
        status_glyph: "".into(),
        status_tone: "plain".into(),
        outcome_text: "".into(),
        outcome_tone: "plain".into(),
        model_summary: "".into(),
        model_mismatch: false,
        files_label: "".into(),
        usage_label: "".into(),
        duration_label: "".into(),
        check_cmd: "".into(),
        has_takeover: false,
        can_stop: false,
        can_mark_done: false,
        can_retry: false,
        can_continue: false,
        can_merge: false,
        needs_force_merge: false,
        can_discard: false,
    }
}

pub fn to_run_options(runs: &[Run], usage_rows: Option<&[RunModelUsage]>, english: bool) -> Vec<RunOption> {
    let mut ordered: Vec<&Run> = runs.iter().collect();
    ordered.sort_by(|a, b| b.attempt.cmp(&a.attempt));
    ordered
        .into_iter()
        .map(|run| {
            let attempt = run.attempt as i32;
            let status_ui = status_meta(&run.status, english);
            let check_label: &str = match run.check_passed {
                Some(true) => if english { "check ok" } else { "check đạt" },
                Some(false) => if english { "check fail" } else { "check lỗi" },
                None => "",
            };
            let run_usage = usage_rows.and_then(|rows| {
                let matching: Vec<&RunModelUsage> =
                    rows.iter().filter(|r| r.run_id == run.id).collect();
                if matching.is_empty() {
                    None
                } else {
                    let sum: u64 = matching
                        .iter()
                        .map(|r| {
                            r.input_tokens.unwrap_or(0)
                                + r.output_tokens.unwrap_or(0)
                                + r.reasoning_tokens.unwrap_or(0)
                        })
                        .sum();
                    Some(format_token_count(sum))
                }
            });
            let usage_label = run_usage.unwrap_or_else(|| format_usage_label(None, Some(run)));
            RunOption {
                id: run.id.clone().into(),
                label: format!("#{} · {}", run.attempt, status_ui.label).into(),
                attempt,
                status: run.status.clone().into(),
                model: run
                    .reported_model
                    .as_deref()
                    .or(run.model.as_deref())
                    .unwrap_or("CLI default")
                    .into(),
                thinking: run.reasoning_effort.clone().unwrap_or_default().into(),
                check_label: check_label.into(),
                diagnostic: run_diagnostic(run).unwrap_or_default().into(),
                usage_label: usage_label.into(),
            }
        })
        .collect()
}

pub fn to_diff_file_rows(files: &[DiffFile], english: bool) -> Vec<DiffFileRow> {
    files
        .iter()
        .map(|f| {
            let is_bin = f.binary == Some(true);
            let stats_label = if is_bin {
                if english { "binary".into() } else { "nhị phân".into() }
            } else {
                format!("+{} -{}", f.added, f.removed)
            };
            DiffFileRow {
                path: f.path.clone().into(),
                additions: f.added as i32,
                deletions: f.removed as i32,
                binary: is_bin,
                stats_label: stats_label.into(),
            }
        })
        .collect()
}

pub fn to_review_rows(reviews: &[TaskReview]) -> Vec<ReviewRow> {
    reviews
        .iter()
        .map(|r| ReviewRow {
            id: r.id.clone().into(),
            verdict: r.verdict.clone().into(),
            score: r.score.map(|s| s.round() as i32).unwrap_or(0),
            defects: r.defects as i32,
            category: r.category.clone().unwrap_or_default().into(),
            note: r.note.clone().unwrap_or_default().into(),
            reviewer: r.reviewer.clone().into(),
            can_delete: true,
        })
        .collect()
}

pub fn to_terminal_tab_rows(tabs: &[TerminalTabSnapshot]) -> Vec<TerminalTabRow> {
    tabs.iter()
        .map(|tab| TerminalTabRow {
            tab_id: tab.id as i32,
            title: tab.title.clone().into(),
            status: tab.status.clone().into(),
            active: tab.active,
            is_takeover: tab.is_task_takeover,
            task_id: tab.task_id.clone().unwrap_or_default().into(),
            agent: tab.agent.clone().unwrap_or_default().into(),
        })
        .collect()
}

pub fn to_prefs_ui(store: &PreferencesStore, is_saving: bool) -> PrefsUi {
    PrefsUi {
        theme: store.prefs.theme.clone().into(),
        style: store.prefs.appearance.style.clone().into(),
        language: if store.prefs.language.starts_with('e') {
            "en".into()
        } else {
            "vi".into()
        },
        size: store.prefs.appearance.size.clone().into(),
        motion: store.prefs.appearance.motion.clone().into(),
        font: store.prefs.appearance.font.clone().into(),
        save_error: store.last_save_error.clone().unwrap_or_default().into(),
        load_error: store.last_load_error.clone().unwrap_or_default().into(),
        is_saving,
    }
}

/// Apply transient CLI overrides (`--dark`/`--light`, `--style`, `--lang`) to `PrefsUi`
/// so Settings highlights always match the active visual tokens.
pub fn to_prefs_ui_with_overrides(
    store: &PreferencesStore,
    is_saving: bool,
    cli_dark: Option<bool>,
    cli_warm: Option<bool>,
    cli_english: Option<bool>,
) -> PrefsUi {
    let mut ui = to_prefs_ui(store, is_saving);
    if let Some(dark) = cli_dark {
        ui.theme = if dark { "dark" } else { "light" }.into();
    }
    if let Some(warm) = cli_warm {
        ui.style = if warm { "warm" } else { "plain" }.into();
    }
    if let Some(english) = cli_english {
        ui.language = if english { "en" } else { "vi" }.into();
    }
    ui
}

pub fn vt_color(color: vt100::Color, foreground: bool) -> slint::Color {
    let rgb = match color {
        vt100::Color::Default => {
            if foreground {
                (222, 228, 215)
            } else {
                (22, 27, 22)
            }
        }
        vt100::Color::Rgb(r, g, b) => (r, g, b),
        vt100::Color::Idx(i) => {
            const BASE: [(u8, u8, u8); 16] = [
                (22, 27, 22),
                (220, 100, 100),
                (151, 190, 124),
                (218, 191, 126),
                (137, 171, 210),
                (185, 151, 210),
                (124, 190, 185),
                (222, 228, 215),
                (109, 119, 102),
                (242, 140, 140),
                (183, 216, 153),
                (242, 215, 155),
                (170, 200, 238),
                (217, 184, 237),
                (158, 219, 214),
                (247, 250, 241),
            ];
            if i < 16 {
                BASE[i as usize]
            } else if i < 232 {
                let n = i - 16;
                let ch = |v: u8| if v == 0 { 0 } else { 55 + 40 * v };
                (ch(n / 36), ch((n / 6) % 6), ch(n % 6))
            } else {
                let n = 8 + 10 * (i - 232);
                (n, n, n)
            }
        }
    };
    slint::Color::from_rgb_u8(rgb.0, rgb.1, rgb.2)
}

pub fn screen_to_terminal_rows(screen: &vt100::Screen) -> ModelRc<TerminalRow> {
    let (rows, cols) = screen.size();
    let data: Vec<TerminalRow> = (0..rows.get())
        .map(|r| {
            let cells: Vec<TerminalCell> = (0..cols.get())
                .map(|c| {
                    let cell = screen.cell(r, c).unwrap();
                    let mut fg = vt_color(cell.fgcolor(), true);
                    let mut bg = vt_color(cell.bgcolor(), false);
                    if cell.inverse() {
                        std::mem::swap(&mut fg, &mut bg);
                    }
                    TerminalCell {
                        content: cell.contents().into(),
                        foreground: fg,
                        background: bg,
                        bold: cell.bold(),
                        wide: cell.is_wide(),
                        continuation: cell.is_wide_continuation(),
                    }
                })
                .collect();
            TerminalRow {
                cells: ModelRc::new(VecModel::from(cells)),
            }
        })
        .collect();
    ModelRc::new(VecModel::from(data))
}

/// Offline fixture dataset shown by `--demo`.
pub struct DemoData {
    pub cache: FleetCache,
    pub agents: Vec<AgentInfo>,
    pub models_by_agent: HashMap<String, AgentModelList>,
    pub reasoning_by_agent: HashMap<String, ReasoningOptions>,
    pub diffs_by_task: HashMap<String, Vec<DiffFile>>,
    pub patches_by_task: HashMap<String, String>,
    pub reviews_by_task: HashMap<String, Vec<TaskReview>>,
}

pub fn build_demo_data() -> DemoData {
    let mut cache = FleetCache::default();
    cache.status = BusStatus::Live;
    cache.instance_id = Some("demo-0.2.0".into());
    cache.plans = vec![
        Plan {
            id: "plan-demo-1".into(),
            name: "AgentFleetSlint 0.2.0".into(),
            slug: "agent-fleet-slint".into(),
            repo_path: "C:\\TOOL\\agent-fleet-upgrade".into(),
            base_branch: "main".into(),
            created_at: 1_794_700_000_000,
            deps_mode: Some("none".into()),
        },
        Plan {
            id: "plan-demo-2".into(),
            name: "Studio Art".into(),
            slug: "studio-art".into(),
            repo_path: "C:\\TOOL\\studio_art".into(),
            base_branch: "main".into(),
            created_at: 1_794_690_000_000,
            deps_mode: Some("link".into()),
        },
    ];
    let t1 = Task {
        id: "t-demo01".into(),
        plan_id: "plan-demo-1".into(),
        title: "Tích hợp view model & điều khiển Jobs".into(),
        agent: "codex".into(),
        status: "running".into(),
        branch: "fleet/demo/t-demo01".into(),
        worktree_path: "".into(),
        check_cmd: Some("npx tsc --noEmit".into()),
        created_at: 1_794_700_500_000,
        finished_at: None,
        files_snapshot: None,
        files_snapshot_at: None,
        deps_mode: Some("none".into()),
        timeout_min: Some(30.0),
        actual_branch: None,
    };
    let t2 = Task {
        id: "t-demo02".into(),
        plan_id: "plan-demo-1".into(),
        title: "Terminal ConPTY đa tab và copy vùng chọn".into(),
        agent: "opencode".into(),
        status: "review".into(),
        branch: "fleet/demo/t-demo02".into(),
        worktree_path: "".into(),
        check_cmd: Some("cargo test".into()),
        created_at: 1_794_700_400_000,
        finished_at: Some(1_794_700_485_000),
        files_snapshot: None,
        files_snapshot_at: None,
        deps_mode: Some("none".into()),
        timeout_min: Some(30.0),
        actual_branch: None,
    };
    let t3 = Task {
        id: "t-demo03".into(),
        plan_id: "plan-demo-1".into(),
        title: "Kiểm tra check lint & force-merge guard".into(),
        agent: "dsh".into(),
        status: "failed".into(),
        branch: "fleet/demo/t-demo03".into(),
        worktree_path: "".into(),
        check_cmd: Some("npm test".into()),
        created_at: 1_794_700_300_000,
        finished_at: Some(1_794_700_342_000),
        files_snapshot: None,
        files_snapshot_at: None,
        deps_mode: Some("none".into()),
        timeout_min: Some(30.0),
        actual_branch: None,
    };
    let t4 = Task {
        id: "t-demo04".into(),
        plan_id: "plan-demo-1".into(),
        title: "Đo tương phản WCAG AA Light/Dark/Warm".into(),
        agent: "qodercli".into(),
        status: "merged".into(),
        branch: "fleet/demo/t-demo04".into(),
        worktree_path: "".into(),
        check_cmd: None,
        created_at: 1_794_700_100_000,
        finished_at: Some(1_794_700_190_000),
        files_snapshot: None,
        files_snapshot_at: None,
        deps_mode: Some("none".into()),
        timeout_min: Some(30.0),
        actual_branch: None,
    };
    cache.tasks = vec![t1, t2, t3, t4];

    cache.runs_by_task.insert(
        "t-demo01".into(),
        vec![Run {
            id: "r-demo01".into(),
            task_id: "t-demo01".into(),
            attempt: 1,
            agent: "codex".into(),
            model: Some("gpt-5.4".into()),
            reasoning_effort: Some("high".into()),
            brief: "Tích hợp view_model.rs và app.slint".into(),
            note: None,
            status: "running".into(),
            pid: Some(4201),
            exit_code: None,
            started_at: Some(1_794_700_500_000),
            ended_at: None,
            duration_ms: None,
            check_passed: None,
            input_tokens: Some(4200),
            output_tokens: Some(1800),
            cost_usd: None,
            final_message: None,
            error_category: None,
            session_id: Some("sess-demo-1".into()),
            command_policy: Some("default".into()),
            allowed_commands: None,
            timeout_min: Some(30.0),
            allowed_read_dirs: None,
            quota_reset_at: None,
            quota_reset_text: None,
            retry_on_quota: None,
            reported_model: Some("gpt-5.4".into()),
            branch_warning: None,
            wip_committed: None,
        }],
    );
    cache.runs_by_task.insert(
        "t-demo02".into(),
        vec![Run {
            id: "r-demo02".into(),
            task_id: "t-demo02".into(),
            attempt: 1,
            agent: "opencode".into(),
            model: Some("deepseek/deepseek-chat".into()),
            reasoning_effort: None,
            brief: "Terminal canvas và tab retention".into(),
            note: None,
            status: "done".into(),
            pid: None,
            exit_code: Some(0),
            started_at: Some(1_794_700_400_000),
            ended_at: Some(1_794_700_485_000),
            duration_ms: Some(85_000),
            check_passed: Some(true),
            input_tokens: Some(9800),
            output_tokens: Some(3400),
            cost_usd: None,
            final_message: Some("Hoàn tất terminal đa tab.".into()),
            error_category: None,
            session_id: Some("sess-demo-2".into()),
            command_policy: Some("default".into()),
            allowed_commands: None,
            timeout_min: Some(30.0),
            allowed_read_dirs: None,
            quota_reset_at: None,
            quota_reset_text: None,
            retry_on_quota: None,
            reported_model: Some("deepseek/deepseek-chat".into()),
            branch_warning: None,
            wip_committed: None,
        }],
    );
    cache.runs_by_task.insert(
        "t-demo03".into(),
        vec![Run {
            id: "r-demo03".into(),
            task_id: "t-demo03".into(),
            attempt: 1,
            agent: "dsh".into(),
            model: Some("deepseek-reasoner".into()),
            reasoning_effort: None,
            brief: "Kiểm tra merge gate".into(),
            note: None,
            status: "failed".into(),
            pid: None,
            exit_code: Some(1),
            started_at: Some(1_794_700_300_000),
            ended_at: Some(1_794_700_342_000),
            duration_ms: Some(42_000),
            check_passed: Some(false),
            input_tokens: None,
            output_tokens: None,
            cost_usd: None,
            final_message: None,
            error_category: Some("check".into()),
            session_id: None,
            command_policy: Some("read_only".into()),
            allowed_commands: None,
            timeout_min: Some(30.0),
            allowed_read_dirs: None,
            quota_reset_at: None,
            quota_reset_text: None,
            retry_on_quota: None,
            reported_model: Some("deepseek-reasoner".into()),
            branch_warning: None,
            wip_committed: None,
        }],
    );

    cache.file_counts.insert(
        "t-demo01".into(),
        TaskFileCount {
            files: 3,
            binary: 0,
            added: 214,
            removed: 48,
            at: 1_794_700_510_000,
            source: "git".into(),
        },
    );
    cache.file_counts.insert(
        "t-demo02".into(),
        TaskFileCount {
            files: 2,
            binary: 0,
            added: 704,
            removed: 12,
            at: 1_794_700_485_000,
            source: "git".into(),
        },
    );
    cache.usage_by_task.insert(
        "t-demo02".into(),
        TaskUsageSummary {
            task_id: "t-demo02".into(),
            total_tokens: Some(13_200),
            measured: true,
            model: Some("deepseek-chat".into()),
        },
    );
    cache.usage_by_task.insert(
        "t-demo03".into(),
        TaskUsageSummary {
            task_id: "t-demo03".into(),
            total_tokens: None,
            measured: false,
            model: Some("deepseek-reasoner".into()),
        },
    );

    let agents = vec![
        AgentInfo {
            id: "codex".into(),
            ok: true,
            version: Some("0.x".into()),
            reason: None,
            max_parallel: 3,
        },
        AgentInfo {
            id: "opencode".into(),
            ok: true,
            version: Some("1.x".into()),
            reason: None,
            max_parallel: 3,
        },
        AgentInfo {
            id: "dsh".into(),
            ok: true,
            version: Some("native".into()),
            reason: None,
            max_parallel: 4,
        },
        AgentInfo {
            id: "qodercli".into(),
            ok: false,
            version: None,
            reason: Some("Chưa đăng nhập phiên demo".into()),
            max_parallel: 2,
        },
    ];

    let mut diffs_by_task = HashMap::new();
    diffs_by_task.insert(
        "t-demo02".into(),
        vec![
            DiffFile {
                path: "native-slint/ui/terminal_panel.slint".into(),
                added: 704,
                removed: 0,
                binary: Some(false),
            },
            DiffFile {
                path: "native-slint/src/term_session.rs".into(),
                added: 42,
                removed: 12,
                binary: Some(false),
            },
        ],
    );

    let mut patches_by_task = HashMap::new();
    patches_by_task.insert(
        "t-demo02".into(),
        "diff --git a/native-slint/ui/terminal_panel.slint b/native-slint/ui/terminal_panel.slint\n+ export component TerminalPanel inherits Rectangle {\n+     in property <[TerminalTabRow]> tabs;\n".into(),
    );

    let mut reviews_by_task = HashMap::new();
    reviews_by_task.insert(
        "t-demo02".into(),
        vec![TaskReview {
            id: "rv-demo-1".into(),
            task_id: "t-demo02".into(),
            run_id: "r-demo02".into(),
            agent: "opencode".into(),
            model: Some("deepseek-chat".into()),
            provider: None,
            score: Some(9.0),
            defects: 0,
            verdict: "pass".into(),
            category: Some("parity".into()),
            note: Some("Terminal đa tab giữ nguyên scrollback khi đổi tab.".into()),
            reviewer: "leader".into(),
            created_at: 1_794_700_490_000,
        }],
    );

    let mut models_by_agent = HashMap::new();
    models_by_agent.insert(
        "codex".into(),
        AgentModelList {
            agent: "codex".into(),
            default_model: Some("gpt-5.4".into()),
            verified: true,
            fetched_at: None,
            models: vec![],
        },
    );
    let mut reasoning_by_agent = HashMap::new();
    reasoning_by_agent.insert(
        "codex".into(),
        ReasoningOptions {
            levels: vec!["low".into(), "medium".into(), "high".into()],
            current: Some("medium".into()),
            source: "demo".into(),
        },
    );

    DemoData {
        cache,
        agents,
        models_by_agent,
        reasoning_by_agent,
        diffs_by_task,
        patches_by_task,
        reviews_by_task,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_task(id: &str, plan_id: &str, status: &str, title: &str) -> Task {
        Task {
            id: id.into(),
            plan_id: plan_id.into(),
            title: title.into(),
            agent: "codex".into(),
            status: status.into(),
            branch: format!("fleet/{id}"),
            worktree_path: String::new(),
            check_cmd: None,
            created_at: 100,
            finished_at: None,
            files_snapshot: None,
            files_snapshot_at: None,
            deps_mode: None,
            timeout_min: None,
            actual_branch: None,
        }
    }

    fn sample_run(id: &str, status: &str, check_passed: Option<bool>) -> Run {
        Run {
            id: id.into(),
            task_id: "t-1".into(),
            attempt: 1,
            agent: "codex".into(),
            model: Some("gpt-5.4".into()),
            reasoning_effort: Some("high".into()),
            brief: String::new(),
            note: None,
            status: status.into(),
            pid: None,
            exit_code: None,
            started_at: Some(1000),
            ended_at: Some(2500),
            duration_ms: Some(1500),
            check_passed,
            input_tokens: Some(500),
            output_tokens: Some(700),
            cost_usd: None,
            final_message: None,
            error_category: None,
            session_id: Some("sess-1".into()),
            command_policy: None,
            allowed_commands: None,
            timeout_min: None,
            allowed_read_dirs: None,
            quota_reset_at: None,
            quota_reset_text: None,
            retry_on_quota: None,
            reported_model: Some("gpt-5.4".into()),
            branch_warning: None,
            wip_committed: None,
        }
    }

    #[test]
    fn status_meta_covers_all_statuses_with_glyphs_and_tones() {
        let all = [
            ("queued", "warn"),
            ("running", "warn"),
            ("taken_over", "warn"),
            ("review", "warn"),
            ("done", "ok"),
            ("merged", "ok"),
            ("failed", "bad"),
            ("timeout", "bad"),
            ("interrupted", "plain"),
            ("quota", "warn"),
            ("discarded", "plain"),
        ];
        for (status, tone) in all {
            let vi = status_meta(status, false);
            let en = status_meta(status, true);
            assert_eq!(vi.tone, tone, "status {status}");
            assert!(!vi.glyph.is_empty());
            assert_ne!(vi.label, "Không rõ");
            assert_ne!(en.label, "Unknown");
        }
    }

    #[test]
    fn format_usage_keeps_none_distinct_from_zero() {
        let unmeasured = TaskUsageSummary {
            task_id: "t-1".into(),
            total_tokens: None,
            measured: false,
            model: None,
        };
        assert_eq!(format_usage_label(Some(&unmeasured), None), "—");
        assert_eq!(format_usage_label(None, None), "—");

        let zero_measured = TaskUsageSummary {
            task_id: "t-1".into(),
            total_tokens: Some(0),
            measured: true,
            model: None,
        };
        assert_eq!(format_usage_label(Some(&zero_measured), None), "0 tok");

        let large = TaskUsageSummary {
            task_id: "t-1".into(),
            total_tokens: Some(15_400),
            measured: true,
            model: None,
        };
        assert_eq!(format_usage_label(Some(&large), None), "15.4k tok");
    }

    #[test]
    fn filter_tasks_applies_plan_status_and_search() {
        let mut t1 = sample_task("t-1", "p-1", "running", "Implement PTY");
        t1.created_at = 30;
        let mut t2 = sample_task("t-2", "p-1", "failed", "Fix lint");
        t2.created_at = 20;
        let mut t3 = sample_task("t-3", "p-2", "done", "Other plan");
        t3.created_at = 10;
        let tasks = vec![t1, t2, t3];

        let active = filter_tasks(&tasks, Some("p-1"), "active", "");
        assert_eq!(active.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), vec!["t-1"]);

        let failed = filter_tasks(&tasks, Some("p-1"), "failed", "LINT");
        assert_eq!(failed.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), vec!["t-2"]);

        let all_p1 = filter_tasks(&tasks, Some("p-1"), "all", "");
        assert_eq!(all_p1.len(), 2);
    }

    #[test]
    fn force_merge_and_conflict_summary_match_server_contract() {
        let done_task = sample_task("t-1", "p-1", "review", "Ready");
        let good_run = sample_run("r-1", "done", Some(true));
        assert!(!needs_force_merge_for(&done_task, Some(&good_run)));

        let bad_run = sample_run("r-2", "done", Some(false));
        assert!(needs_force_merge_for(&done_task, Some(&bad_run)));

        let failed_task = sample_task("t-2", "p-1", "failed", "Broken");
        assert!(needs_force_merge_for(&failed_task, Some(&good_run)));

        let conflict = MergeResult {
            ok: false,
            reason: Some("conflict".into()),
            files: vec!["src/main.rs".into()],
            message: None,
            overlapping: vec!["native-slint/src/main.rs".into()],
        };
        let (msg, files) = merge_conflict_summary(&conflict, false);
        assert!(msg.contains("Xung đột"));
        assert_eq!(files, "native-slint/src/main.rs");
    }

    #[test]
    fn metadata_tracker_drops_stale_generations_and_resets_invalid_thinking() {
        let mut tracker = MetadataRequestTracker::default();
        let g1 = tracker.begin("codex", Some("gpt-5.4"));
        let g2 = tracker.begin("opencode", Some("deepseek-chat"));
        assert!(!tracker.accepts(g1, "codex"));
        assert!(tracker.accepts(g2, "opencode"));
        assert!(tracker.accepts_reasoning(g2, "opencode", Some("deepseek-chat")));
        assert!(!tracker.accepts_reasoning(g2, "opencode", Some("other")));

        let reasoning = ReasoningOptions {
            levels: vec!["low".into(), "medium".into()],
            current: Some("medium".into()),
            source: "cli".into(),
        };
        let (rows, idx, chosen, note) = reconcile_thinking(Some(&reasoning), Some("xhigh"), false);
        assert_eq!(rows.len(), 3);
        assert_eq!(idx, 0);
        assert!(chosen.is_none());
        assert!(note.contains("xhigh"));
    }

    #[test]
    fn retry_inherits_model_and_thinking_and_review_clamps_score() {
        let run = sample_run("r-1", "failed", Some(false));
        let (model, thinking) = retry_inherited_params(Some(&run));
        assert_eq!(model.as_deref(), Some("gpt-5.4"));
        assert_eq!(thinking, Some(Some("high".into())));

        let review = build_review_input(Some("r-1".into()), "partial", "15", "2", "parity", " ok ");
        assert_eq!(review.verdict, "partial");
        assert_eq!(review.score, Some(10.0));
        assert_eq!(review.defects, Some(2));
        assert_eq!(review.category.as_deref(), Some("parity"));
        assert_eq!(review.note.as_deref(), Some("ok"));
    }

    #[test]
    fn ws_status_presentation_emits_settings_keywords() {
        assert_eq!(ws_status_presentation(&BusStatus::Live, false).0, "connected");
        assert_eq!(
            ws_status_presentation(&BusStatus::Reconnecting { attempt: 2 }, true).0,
            "reconnecting"
        );
        assert_eq!(
            ws_status_presentation(&BusStatus::Offline { reason: "down".into() }, false).0,
            "offline"
        );
    }

    #[test]
    fn cli_overrides_and_demo_model_parity_match_expectations() {
        let temp = std::env::temp_dir().join("agent-fleet-slint-vm-test");
        let _ = std::fs::remove_dir_all(&temp);
        let store = PreferencesStore::load_from_dir(&temp);
        let ui = to_prefs_ui_with_overrides(&store, false, Some(true), Some(true), Some(true));
        assert_eq!(ui.theme.as_str(), "dark");
        assert_eq!(ui.style.as_str(), "warm");
        assert_eq!(ui.language.as_str(), "en");
        let _ = std::fs::remove_dir_all(&temp);

        assert_eq!(status_meta("failed", false).glyph, "×");

        let demo = build_demo_data();
        let refs: Vec<&Task> = demo.cache.tasks.iter().collect();
        let rows = to_job_rows(&demo.cache, &refs, false);
        let t2 = rows.iter().find(|r| r.id.as_str() == "t-demo02").expect("t-demo02");
        assert!(!t2.model_mismatch);
    }
}
