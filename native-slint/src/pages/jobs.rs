//! Jobs page: plan picker, task composer, filtering, agent/model/reasoning metadata, and job list.

use crate::app_state::{AppController, UiEvent};
use crate::backend::Backend;
use crate::bus::{BusCommand, FleetCache};
use crate::pages::common::{
    format_duration_label, format_duration_ms, format_files_label, format_hm_ms,
    format_usage_label, outcome_meta, reconcile_plan_selection, status_meta,
};
use agent_fleet_core::protocol::{
    AgentInfo, AgentModelList, CreatePlanRequest, CreateTaskRequest, ObservabilitySnapshot, Plan,
    ReasoningOptions, Task, TaskFileCount, model_display_summary,
};
use fleet_slint_ui::{
    AgentOption, App, JobDetailState, JobRow, JobsState, ModelOption, PlanOption, TerminalUiState,
    ThinkingOption,
};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

const UNKNOWN_BATCH_KEY: &str = "__unknown-plan__";
const BATCH_PALETTE: [&str; 5] = ["#3B5BDB", "#0D8A6A", "#D97706", "#9333EA", "#E11D48"];
const STALLED_SILENT_MS: u64 = 120_000;

thread_local! {
    static COLLAPSED_BATCHES: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
}

/// Filters tasks by selected plan, segmented status filter, and case-insensitive search query.
pub fn filter_tasks<'a>(
    tasks: &'a [Task],
    selected_plan_id: Option<&str>,
    status_filter: &str,
    query: &str,
) -> Vec<&'a Task> {
    filter_tasks_with_plans(tasks, &[], selected_plan_id, status_filter, query)
}

/// Filters tasks like [`filter_tasks`] while also matching search queries against plan names.
pub fn filter_tasks_with_plans<'a>(
    tasks: &'a [Task],
    plans: &[Plan],
    selected_plan_id: Option<&str>,
    status_filter: &str,
    query: &str,
) -> Vec<&'a Task> {
    let plan_filter = selected_plan_id.map(str::trim).filter(|id| !id.is_empty());
    let plan_names: HashMap<&str, &str> = plans
        .iter()
        .map(|p| (p.id.as_str(), p.name.as_str()))
        .collect();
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
            let plan_matches = plan_names
                .get(task.plan_id.as_str())
                .is_some_and(|name| name.to_lowercase().contains(&needle));
            task.title.to_lowercase().contains(&needle)
                || task.agent.to_lowercase().contains(&needle)
                || task.id.to_lowercase().contains(&needle)
                || task.status.to_lowercase().contains(&needle)
                || plan_matches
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
        "running" => status == "running",
        "waiting" => matches!(status, "taken_over" | "waiting"),
        "queued" => status == "queued",
        "failed" => matches!(status, "failed" | "timeout" | "interrupted" | "quota"),
        "done" => matches!(status, "done" | "merged"),
        "discarded" => status == "discarded",
        other => status == other,
    }
}

/// Deterministic FNV-1a mapping from batch key into the 5-color Slint palette.
pub fn batch_color_for(batch_key: &str) -> &'static str {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in batch_key.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    BATCH_PALETTE[(hash as usize) % BATCH_PALETTE.len()]
}

/// Formats `shown / total jobs` (or `công việc`) matching the header count chip.
pub fn format_jobs_count_label(shown: usize, total: usize, english: bool) -> String {
    let unit = if english {
        if total == 1 && shown == 1 { "job" } else { "jobs" }
    } else {
        "công việc"
    };
    format!("{shown} / {total} {unit}")
}

/// Picks the preferred agent index, falling back to the first available agent or index `0`.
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

/// Builds Slint `ModelOption` entries with `"Default (CLI)"` first and resolves chosen model index.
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

/// Maps backend plans to Slint `PlanOption` rows.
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

/// Maps discovered agent descriptors (or defaults while loading) to Slint `AgentOption` rows.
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

/// Short display badge for agent IDs in job rows and cards.
pub fn short_agent_name(agent: &str) -> &str {
    match agent.trim() {
        "agy" => "AGY",
        "codex" => "Codex",
        "qodercli" => "Qoder",
        "opencode" => "OpenCode",
        "dsh" => "DSH",
        "claude" => "Claude",
        "powershell" => "PowerShell",
        "fake" => "Test",
        other => other,
    }
}

/// Formats compact `+added -removed` diff statistics for job list rows.
pub fn format_diff_summary(task: &Task, file_count: Option<&TaskFileCount>) -> String {
    if let Some(fc) = file_count {
        if fc.added > 0 || fc.removed > 0 {
            return format!("+{} -{}", fc.added, fc.removed);
        }
        return String::new();
    }
    if let Some(snapshot) = task.files_snapshot.as_ref() {
        let added: u64 = snapshot.iter().map(|f| f.added).sum();
        let removed: u64 = snapshot.iter().map(|f| f.removed).sum();
        if added > 0 || removed > 0 {
            return format!("+{added} -{removed}");
        }
    }
    String::new()
}

fn format_short_files_label(task: &Task, file_count: Option<&TaskFileCount>) -> String {
    if let Some(fc) = file_count {
        if fc.binary > 0 {
            return format!("{} · {} bin", fc.files, fc.binary);
        }
        return fc.files.to_string();
    }
    if let Some(snapshot) = task.files_snapshot.as_ref() {
        let bins = snapshot.iter().filter(|f| f.binary == Some(true)).count();
        if bins > 0 {
            return format!("{} · {} bin", snapshot.len(), bins);
        }
        return snapshot.len().to_string();
    }
    "—".into()
}

fn task_duration_ms(task: &Task, latest_run: Option<&agent_fleet_core::protocol::Run>) -> u64 {
    latest_run
        .and_then(|run| run.duration_ms)
        .or_else(|| {
            latest_run
                .and_then(|r| Some((r.started_at?, r.ended_at?)))
                .map(|(s, e)| e.saturating_sub(s))
        })
        .or_else(|| task.finished_at.map(|e| e.saturating_sub(task.created_at)))
        .unwrap_or(0)
}

fn batch_summary_text(counts: &HashMap<&str, usize>, total_duration_ms: u64, english: bool) -> String {
    const ORDER: [(&str, &str, &str); 11] = [
        ("running", "running", "đang chạy"),
        ("queued", "queued", "đang chờ"),
        ("review", "review", "chờ duyệt"),
        ("taken_over", "waiting", "tiếp quản"),
        ("merged", "merged", "đã merge"),
        ("done", "done", "hoàn tất"),
        ("failed", "failed", "lỗi"),
        ("timeout", "timeout", "hết giờ"),
        ("quota", "quota", "hết quota"),
        ("interrupted", "interrupted", "bị ngắt"),
        ("discarded", "discarded", "đã bỏ"),
    ];
    let mut parts: Vec<String> = Vec::new();
    for (status, en, vi) in ORDER {
        if let Some(&count) = counts.get(status)
            && count > 0
        {
            parts.push(format!("{count} {}", if english { en } else { vi }));
        }
    }
    if total_duration_ms > 0 {
        parts.push(format_duration_ms(total_duration_ms));
    }
    parts.join(" · ")
}

fn thinking_label_for(
    latest_run: Option<&agent_fleet_core::protocol::Run>,
    english: bool,
) -> String {
    latest_run
        .and_then(|r| {
            r.reasoning_effort
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    r.model
                        .as_deref()
                        .and_then(|m| m.split_once('#').map(|(_, e)| e.trim()))
                        .filter(|s| !s.is_empty())
                })
        })
        .unwrap_or(if english { "CLI default" } else { "mặc định CLI" })
        .to_string()
}

/// Converts filtered tasks and cached metadata into Slint `JobRow` entries.
pub fn to_job_rows(cache: &FleetCache, tasks: &[&Task], english: bool) -> Vec<JobRow> {
    to_job_rows_with_options(cache, tasks, true, &HashSet::new(), None, english)
}

/// Converts filtered tasks into Slint `JobRow` entries with batch grouping, collapse state, and stall flags.
pub fn to_job_rows_with_options(
    cache: &FleetCache,
    tasks: &[&Task],
    group_by_batch: bool,
    collapsed_batches: &HashSet<String>,
    obs: Option<&ObservabilitySnapshot>,
    english: bool,
) -> Vec<JobRow> {
    let plan_names: HashMap<&str, &str> = cache
        .plans
        .iter()
        .map(|p| (p.id.as_str(), p.name.as_str()))
        .collect();

    struct BatchMeta<'a> {
        key: String,
        name: String,
        color: &'static str,
        summary: String,
        total: i32,
        collapsed: bool,
        latest_at: u64,
        tasks: Vec<&'a Task>,
    }

    let ordered_with_batch: Vec<(&Task, String, String, &'static str, bool, bool, String, i32)> =
        if group_by_batch {
            let mut groups_map: HashMap<String, BatchMeta<'_>> = HashMap::new();
            for &task in tasks {
                let known_plan = plan_names.get(task.plan_id.as_str()).copied();
                let key_str = if known_plan.is_some() {
                    task.plan_id.as_str()
                } else {
                    UNKNOWN_BATCH_KEY
                };
                if let Some(entry) = groups_map.get_mut(key_str) {
                    entry.latest_at = entry.latest_at.max(task.created_at);
                    entry.tasks.push(task);
                    continue;
                }
                let key = key_str.to_string();
                let color = batch_color_for(&key);
                let collapsed = collapsed_batches.contains(&key);
                let name = known_plan
                    .map(str::to_string)
                    .unwrap_or_else(|| {
                        if english {
                            "Unknown batch".into()
                        } else {
                            "Không rõ đợt".into()
                        }
                    });
                groups_map.insert(
                    key.clone(),
                    BatchMeta {
                        color,
                        collapsed,
                        key,
                        name,
                        summary: String::new(),
                        total: 0,
                        latest_at: task.created_at,
                        tasks: vec![task],
                    },
                );
            }
            let mut groups: Vec<BatchMeta<'_>> = groups_map.into_values().collect();
            groups.sort_by(|a, b| {
                b.latest_at
                    .cmp(&a.latest_at)
                    .then_with(|| a.key.cmp(&b.key))
            });
            let mut out = Vec::with_capacity(tasks.len());
            for mut g in groups {
                g.tasks.sort_by(|a, b| {
                    b.created_at
                        .cmp(&a.created_at)
                        .then_with(|| a.id.cmp(&b.id))
                });
                let mut counts: HashMap<&str, usize> = HashMap::new();
                let mut total_dur_ms: u64 = 0;
                for &t in &g.tasks {
                    *counts.entry(t.status.as_str()).or_insert(0) += 1;
                    let latest = cache
                        .runs_by_task
                        .get(&t.id)
                        .and_then(|list| list.iter().max_by_key(|r| r.attempt));
                    total_dur_ms = total_dur_ms.saturating_add(task_duration_ms(t, latest));
                }
                g.total = g.tasks.len() as i32;
                g.summary = batch_summary_text(&counts, total_dur_ms, english);
                for (idx, t) in g.tasks.into_iter().enumerate() {
                    out.push((
                        t,
                        g.key.clone(),
                        g.name.clone(),
                        g.color,
                        g.collapsed,
                        idx == 0,
                        g.summary.clone(),
                        g.total,
                    ));
                }
            }
            out
        } else {
            tasks
                .iter()
                .map(|&t| {
                    let pname = plan_names
                        .get(t.plan_id.as_str())
                        .copied()
                        .unwrap_or("")
                        .to_string();
                    (t, t.plan_id.clone(), pname, "", false, false, String::new(), 0)
                })
                .collect()
        };

    ordered_with_batch
        .into_iter()
        .map(
            |(
                task,
                batch_key,
                plan_name,
                batch_color,
                batch_collapsed,
                is_first_in_batch,
                batch_summary,
                batch_total,
            )| {
                let runs = cache.runs_by_task.get(&task.id);
                let latest_run = runs.and_then(|list| list.iter().max_by_key(|r| r.attempt));
                let status_ui = status_meta(&task.status, english);
                let status_upper = status_ui.label.to_uppercase();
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
                let fc = cache.file_counts.get(&task.id);
                let files_label = format_files_label(task, fc, english);
                let files_short_label = format_short_files_label(task, fc);
                let diff_summary = format_diff_summary(task, fc);
                let usage_label = format_usage_label(summary, latest_run);
                let duration_label = format_duration_label(task, latest_run);
                let created_clock = format_hm_ms(task.created_at);
                let thinking_label = thinking_label_for(latest_run, english);
                let stalled = task.status == "running"
                    && latest_run.is_some_and(|run| {
                        obs.and_then(|o| o.runs.iter().find(|r| r.run_id == run.id))
                            .and_then(|r| r.silent_for_ms)
                            .is_some_and(|ms| ms >= STALLED_SILENT_MS)
                    });
                let has_takeover = matches!(task.status.as_str(), "running" | "taken_over");
                let can_stop = matches!(task.status.as_str(), "queued" | "running");
                let can_mark_done = task.status == "taken_over";
                let can_retry = task.is_retryable();
                let can_continue = task.is_retryable();
                let can_merge = task.is_mergeable();
                let needs_force_merge =
                    can_merge && super::job_detail::needs_force_merge_for(task, latest_run);
                let can_discard = task.is_discardable();

                JobRow {
                    id: task.id.clone().into(),
                    plan_id: task.plan_id.clone().into(),
                    plan_name: plan_name.into(),
                    title: task.title.clone().into(),
                    agent: task.agent.clone().into(),
                    status: task.status.clone().into(),
                    status_label: status_upper.into(),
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
                    created_clock: created_clock.into(),
                    diff_summary: diff_summary.into(),
                    agent_short: short_agent_name(&task.agent).into(),
                    thinking_label: thinking_label.into(),
                    stalled,
                    batch_key: batch_key.into(),
                    batch_color: batch_color.into(),
                    batch_collapsed,
                    is_first_in_batch,
                    batch_summary: batch_summary.into(),
                    batch_total,
                    files_short_label: files_short_label.into(),
                }
            },
        )
        .collect()
}

/// Syncs agent, model, and reasoning metadata into `JobsState` and `TerminalUiState`.
pub fn sync_metadata_ui(ctrl: &mut AppController, app: &App) {
    let english = ctrl.english();
    let agent_opts = to_agent_options(&ctrl.agents, english);
    let agent_idx = pick_preferred_agent(&ctrl.agents, Some(&ctrl.selected_agent_id));
    if let Some(a) = agent_opts.get(agent_idx) {
        ctrl.selected_agent_id = a.id.to_string();
    }

    let jobs_ui = app.global::<JobsState>();
    jobs_ui.set_agents(ModelRc::new(VecModel::from(agent_opts.clone())));
    jobs_ui.set_selected_agent_idx(agent_idx as i32);

    let term_ui = app.global::<TerminalUiState>();
    let cur_term_idx = term_ui.get_selected_agent_idx();
    let term_idx_valid = cur_term_idx >= 0
        && agent_opts
            .get(cur_term_idx as usize)
            .is_some_and(|a| a.available);
    term_ui.set_agents(ModelRc::new(VecModel::from(agent_opts)));
    if !term_idx_valid {
        term_ui.set_selected_agent_idx(agent_idx as i32);
    }

    let (model_opts, model_idx, resolved_model) = reconcile_models(
        ctrl.current_models.as_ref(),
        ctrl.selected_model_id.as_deref(),
        english,
    );
    ctrl.selected_model_id = resolved_model;
    jobs_ui.set_models(ModelRc::new(VecModel::from(model_opts)));
    jobs_ui.set_selected_model_idx(model_idx as i32);

    let (think_opts, think_idx, resolved_think, note) = reconcile_thinking(
        ctrl.current_reasoning.as_ref(),
        ctrl.selected_thinking.as_deref(),
        english,
    );
    ctrl.selected_thinking = resolved_think;
    jobs_ui.set_thinkings(ModelRc::new(VecModel::from(think_opts)));
    jobs_ui.set_selected_thinking_idx(think_idx as i32);
    jobs_ui.set_thinking_note(note.into());
}

/// Fetches available models and reasoning options for the currently selected composer agent.
pub fn trigger_agent_metadata(ctrl: &mut AppController, app: &App, refresh: bool) {
    let agent = ctrl.selected_agent_id.clone();
    let pref_model = ctrl.selected_model_id.clone();
    let pref_think = ctrl.selected_thinking.clone();
    let generation = ctrl.tracker.begin(&agent, pref_model.as_deref());
    let jobs_ui = app.global::<JobsState>();

    if let Some(demo) = ctrl.demo_data.as_ref() {
        ctrl.current_models = demo.models_by_agent.get(&agent).cloned();
        ctrl.current_reasoning = demo.reasoning_by_agent.get(&agent).cloned();
        jobs_ui.set_models_loading(false);
        jobs_ui.set_models_error("".into());
        sync_metadata_ui(ctrl, app);
        return;
    }

    jobs_ui.set_models_loading(true);
    jobs_ui.set_models_error("".into());
    let dir = ctrl.directory.clone();
    let tx = ctrl.event_tx.clone();
    std::thread::spawn(move || {
        let result = Backend::from_directory(&dir);
        let (models, reasoning) = match result {
            Ok(client) => {
                let m = client
                    .agent_models(&agent, refresh)
                    .map_err(|e| format!("{e:#}"));
                let r = client
                    .agent_reasoning(&agent, pref_model.as_deref())
                    .map_err(|e| format!("{e:#}"));
                (m, r)
            }
            Err(e) => {
                let msg = format!("{e:#}");
                (Err(msg.clone()), Err(msg))
            }
        };
        let _ = tx.send(UiEvent::ModelsLoaded {
            generation,
            agent,
            preferred_model: pref_model,
            preferred_thinking: pref_think,
            models,
            reasoning,
        });
    });
}

/// Refreshes reasoning options for the active `(agent, model)` pair without refetching models.
pub fn trigger_reasoning_only(ctrl: &mut AppController) {
    let agent = ctrl.selected_agent_id.clone();
    let model = ctrl.selected_model_id.clone();
    let pref_think = ctrl.selected_thinking.clone();
    let generation = ctrl.tracker.begin(&agent, model.as_deref());

    if ctrl.demo {
        return;
    }
    let dir = ctrl.directory.clone();
    let tx = ctrl.event_tx.clone();
    std::thread::spawn(move || {
        let reasoning = Backend::from_directory(&dir)
            .and_then(|c| c.agent_reasoning(&agent, model.as_deref()))
            .map_err(|e| format!("{e:#}"));
        let _ = tx.send(UiEvent::ReasoningLoaded {
            generation,
            agent,
            model,
            preferred_thinking: pref_think,
            reasoning,
        });
    });
}

/// Renders plans, filtered jobs, selection state, and triggers/renders `job_detail`.
pub fn render(ctrl: &mut AppController, app: &App) {
    let english = ctrl.english();
    let (list_error, plans_snapshot, tasks_snapshot, selected_sig) = ctrl.with_cache(|cache| {
        let list_err = cache.last_refresh_error.clone().unwrap_or_default();
        let sig = ctrl.selected_job_id.as_deref().and_then(|id| {
            cache.tasks.iter().find(|t| t.id == id).map(|t| {
                let run_count = cache.runs_by_task.get(id).map_or(0, Vec::len);
                (t.id.clone(), t.status.clone(), run_count)
            })
        });
        (list_err, cache.plans.clone(), cache.tasks.clone(), sig)
    });

    let jobs_ui = app.global::<JobsState>();
    jobs_ui.set_loading(false);
    jobs_ui.set_list_error(list_error.into());

    let reconciled = reconcile_plan_selection(
        &plans_snapshot,
        ctrl.all_plans_selected,
        ctrl.selected_plan_id.as_deref(),
    );
    ctrl.all_plans_selected = reconciled.all_plans_selected;
    ctrl.selected_plan_id = reconciled.selected_plan_id;

    let plan_opts = to_plan_options(&plans_snapshot);
    jobs_ui.set_selected_plan_idx(reconciled.selected_plan_idx);
    jobs_ui.set_plans(ModelRc::new(VecModel::from(plan_opts.clone())));

    let term_ui = app.global::<TerminalUiState>();
    term_ui.set_plans(ModelRc::new(VecModel::from(plan_opts)));
    let cur_term_plan_idx = term_ui.get_selected_plan_idx();
    if reconciled.selected_plan_idx >= 0 && cur_term_plan_idx < 0 {
        term_ui.set_selected_plan_idx(reconciled.selected_plan_idx);
    } else if cur_term_plan_idx >= plans_snapshot.len() as i32 {
        term_ui.set_selected_plan_idx(-1);
    }

    let collapsed_batches = COLLAPSED_BATCHES.with(|cell| cell.borrow().clone());
    let obs_ref = ctrl.usage_obs.as_ref();
    let job_rows = ctrl.with_cache(|cache| {
        let filtered = filter_tasks_with_plans(
            &tasks_snapshot,
            &plans_snapshot,
            if ctrl.all_plans_selected {
                None
            } else {
                ctrl.selected_plan_id.as_deref()
            },
            &ctrl.status_filter,
            &ctrl.search_query,
        );
        to_job_rows_with_options(
            cache,
            &filtered,
            ctrl.jobs_group_by_batch,
            &collapsed_batches,
            obs_ref,
            english,
        )
    });

    jobs_ui.set_group_by_batch(ctrl.jobs_group_by_batch);
    jobs_ui.set_total_jobs_label(
        format_jobs_count_label(job_rows.len(), tasks_snapshot.len(), english).into(),
    );

    let prev_sel = ctrl.selected_job_id.clone();
    let next_idx = ctrl
        .selected_job_id
        .as_deref()
        .and_then(|id| job_rows.iter().position(|r| r.id.as_str() == id))
        .or_else(|| job_rows.iter().position(|r| !r.batch_collapsed))
        .or_else(|| if job_rows.is_empty() { None } else { Some(0) });

    let detail_ui = app.global::<JobDetailState>();
    match next_idx {
        Some(idx) => {
            let id = job_rows[idx].id.to_string();
            ctrl.selected_job_id = Some(id.clone());
            jobs_ui.set_selected_job_idx(idx as i32);
            jobs_ui.set_selected_job_id(id.into());
            detail_ui.set_has_selection(true);
            detail_ui.set_job(job_rows[idx].clone());
        }
        None => {
            ctrl.selected_job_id = None;
            jobs_ui.set_selected_job_idx(-1);
            jobs_ui.set_selected_job_id("".into());
            detail_ui.set_has_selection(false);
            detail_ui.set_job(super::job_detail::empty_job_row());
        }
    }
    jobs_ui.set_jobs(ModelRc::new(VecModel::from(job_rows)));

    let selection_changed = prev_sel != ctrl.selected_job_id;
    let state_changed = selected_sig != ctrl.last_seen_task_sig;
    ctrl.last_seen_task_sig = selected_sig;
    if selection_changed {
        ctrl.selected_run_idx = 0;
        ctrl.action_error.clear();
        ctrl.merge_conflict_files.clear();
        ctrl.force_merge_prompt = false;
    }
    if (selection_changed || state_changed)
        && let Some(tid) = ctrl.selected_job_id.clone()
    {
        super::job_detail::trigger_detail_fetch(ctrl, app, &tid);
    }

    super::job_detail::render(ctrl, app);
}

fn demo_create_plan(
    ctrl: &Rc<RefCell<AppController>>,
    app: &App,
    name: String,
    repo_path: String,
    base_branch: String,
) -> bool {
    let created = {
        let mut st = ctrl.borrow_mut();
        let Some(demo) = st.demo_data.as_mut() else {
            return false;
        };
        let plan = Plan {
            id: format!("plan-demo-{}", demo.cache.plans.len() + 1),
            name,
            slug: "demo-plan".into(),
            repo_path,
            base_branch: if base_branch.is_empty() {
                "main".into()
            } else {
                base_branch
            },
            created_at: 1_794_701_000_000,
            deps_mode: Some("none".into()),
        };
        demo.cache.plans.push(plan.clone());
        plan
    };
    let mut st = ctrl.borrow_mut();
    st.apply_ui_event(app, UiEvent::PlanCreated { result: Ok(created) });
    st.render_from_cache(app);
    true
}

/// Registers all 14 `JobsState` Slint callbacks.
pub fn register(app: &App, ctrl: &Rc<RefCell<AppController>>) {
    let jobs_ui = app.global::<JobsState>();

    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        jobs_ui.on_toggle_group_by_batch(move || {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            st.jobs_group_by_batch = !st.jobs_group_by_batch;
            app.global::<JobsState>()
                .set_group_by_batch(st.jobs_group_by_batch);
            render(&mut st, &app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        jobs_ui.on_toggle_batch_collapse(move |batch_key| {
            let Some(app) = weak.upgrade() else { return; };
            let key = batch_key.to_string();
            COLLAPSED_BATCHES.with(|cell| {
                let mut set = cell.borrow_mut();
                if !set.remove(&key) {
                    set.insert(key);
                }
            });
            let mut st = c.borrow_mut();
            render(&mut st, &app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        jobs_ui.on_select_plan(move |idx| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            if idx < 0 {
                st.all_plans_selected = true;
                st.selected_plan_id = None;
                st.selected_job_id = None;
                let _ = st.prefs_store.set_selected_plan(None);
            } else {
                st.all_plans_selected = false;
                let pid = st.with_cache(|cache| cache.plans.get(idx as usize).map(|p| p.id.clone()));
                st.selected_plan_id = pid.clone();
                st.selected_job_id = None;
                let _ = st.prefs_store.set_selected_plan(pid);
            }
            super::settings::sync_appearance(&st, &app);
            render(&mut st, &app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        jobs_ui.on_create_plan(move |name, repo_path, base_branch| {
            let Some(app) = weak.upgrade() else { return; };
            let name_trim = name.trim().to_string();
            let repo_trim = repo_path.trim().to_string();
            let branch_trim = base_branch.trim().to_string();
            let english = c.borrow().english();
            let jobs_ui = app.global::<JobsState>();
            if name_trim.is_empty() || repo_trim.is_empty() {
                jobs_ui.set_plan_error(
                    if english {
                        "Plan name and repo path are required."
                    } else {
                        "Cần nhập tên đợt và đường dẫn repo."
                    }
                    .into(),
                );
                return;
            }
            if demo_create_plan(
                &c,
                &app,
                name_trim.clone(),
                repo_trim.clone(),
                branch_trim.clone(),
            ) {
                return;
            }
            jobs_ui.set_plan_error("".into());
            jobs_ui.set_plan_submitting(true);
            let (dir, tx) = {
                let st = c.borrow();
                (st.directory.clone(), st.event_tx.clone())
            };
            let req = CreatePlanRequest {
                name: name_trim,
                repo_path: repo_trim,
                base_branch: if branch_trim.is_empty() {
                    None
                } else {
                    Some(branch_trim)
                },
                deps_mode: None,
            };
            std::thread::spawn(move || {
                let result = Backend::from_directory(&dir)
                    .and_then(|client| {
                        if let Ok(validation) = client.validate_repository(&req.repo_path)
                            && !validation.valid
                        {
                            anyhow::bail!("{}", validation.message);
                        }
                        client.create_plan(&req)
                    })
                    .map_err(|e| format!("{e:#}"));
                let _ = tx.send(UiEvent::PlanCreated { result });
            });
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        jobs_ui.on_select_agent(move |idx| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let opts = to_agent_options(&st.agents, st.english());
            let Some(chosen) = opts.get(idx as usize) else { return; };
            st.selected_agent_id = chosen.id.to_string();
            st.selected_model_id = None;
            st.selected_thinking = None;
            let agent_copy = Some(st.selected_agent_id.clone());
            let _ = st.prefs_store.set_composer_defaults(agent_copy, None, None);
            super::settings::sync_appearance(&st, &app);
            trigger_agent_metadata(&mut st, &app, false);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        jobs_ui.on_select_model(move |idx| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let (models, _, _) = reconcile_models(
                st.current_models.as_ref(),
                st.selected_model_id.as_deref(),
                st.english(),
            );
            let chosen = models
                .get(idx as usize)
                .map(|m| m.id.to_string())
                .filter(|s| !s.is_empty());
            st.selected_model_id = chosen.clone();
            let agent_copy = Some(st.selected_agent_id.clone());
            let think_copy = st.selected_thinking.clone();
            let _ = st
                .prefs_store
                .set_composer_defaults(agent_copy, chosen, think_copy);
            super::settings::sync_appearance(&st, &app);
            trigger_reasoning_only(&mut st);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        jobs_ui.on_refresh_models(move || {
            let Some(app) = weak.upgrade() else { return; };
            trigger_agent_metadata(&mut c.borrow_mut(), &app, true);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        jobs_ui.on_select_thinking(move |idx| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let (options, _, _, _) = reconcile_thinking(
                st.current_reasoning.as_ref(),
                st.selected_thinking.as_deref(),
                st.english(),
            );
            let chosen = options
                .get(idx as usize)
                .map(|t| t.value.to_string())
                .filter(|s| !s.is_empty());
            st.selected_thinking = chosen.clone();
            let agent_copy = Some(st.selected_agent_id.clone());
            let model_copy = st.selected_model_id.clone();
            let _ = st
                .prefs_store
                .set_composer_defaults(agent_copy, model_copy, chosen);
            super::settings::sync_appearance(&st, &app);
        });
    }
    {
        let c = ctrl.clone();
        jobs_ui.on_select_policy(move |policy| {
            c.borrow_mut().command_policy = policy.into();
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        jobs_ui.on_submit_task(move |title, brief, check_cmd| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let english = st.english();
            let jobs_ui = app.global::<JobsState>();
            let Some(plan_id) = st.selected_plan_id.clone() else {
                jobs_ui.set_compose_error(
                    if english {
                        "Select or create a plan first."
                    } else {
                        "Hãy chọn hoặc tạo đợt trước khi giao việc."
                    }
                    .into(),
                );
                return;
            };
            let title_s = title.trim().to_string();
            let brief_s = brief.trim().to_string();
            if title_s.is_empty() || brief_s.is_empty() {
                jobs_ui.set_compose_error(
                    if english {
                        "Title and brief are required."
                    } else {
                        "Cần nhập tiêu đề và mô tả công việc."
                    }
                    .into(),
                );
                return;
            }
            if st.demo {
                let new_task = Task {
                    id: format!("t-demo{:02}", st.with_cache(|cache| cache.tasks.len() + 1)),
                    plan_id,
                    title: title_s,
                    agent: st.selected_agent_id.clone(),
                    status: "queued".into(),
                    branch: "fleet/demo/new".into(),
                    worktree_path: "".into(),
                    check_cmd: Some(check_cmd.trim().to_string()).filter(|s| !s.is_empty()),
                    created_at: 1_794_701_000_000,
                    finished_at: None,
                    files_snapshot: None,
                    files_snapshot_at: None,
                    deps_mode: None,
                    timeout_min: None,
                    actual_branch: None,
                };
                if let Some(d) = st.demo_data.as_mut() {
                    d.cache.tasks.push(new_task.clone());
                }
                st.apply_ui_event(&app, UiEvent::TaskSubmitted { result: Ok(new_task) });
                app.global::<JobsState>().set_composer_modal_open(false);
                st.render_from_cache(&app);
                return;
            }
            jobs_ui.set_compose_error("".into());
            jobs_ui.set_compose_submitting(true);
            let req = CreateTaskRequest {
                plan_id,
                agent: st.selected_agent_id.clone(),
                title: title_s,
                brief: brief_s,
                check_cmd: Some(check_cmd.trim().to_string()).filter(|s| !s.is_empty()),
                model: st.selected_model_id.clone(),
                reasoning_effort: st.selected_thinking.clone().map(Some),
                deps_mode: None,
                timeout_min: None,
                retry_on_quota: None,
                command_policy: Some(st.command_policy.clone()),
                allowed_commands: None,
                allowed_read_dirs: None,
            };
            let dir = st.directory.clone();
            let tx = st.event_tx.clone();
            std::thread::spawn(move || {
                let result = Backend::from_directory(&dir)
                    .and_then(|client| client.create_task(&req))
                    .map_err(|e| format!("{e:#}"));
                let _ = tx.send(UiEvent::TaskSubmitted { result });
            });
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        jobs_ui.on_search_changed(move |query| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            st.search_query = query.into();
            render(&mut st, &app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        jobs_ui.on_filter_changed(move |filter| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            st.status_filter = filter.into();
            render(&mut st, &app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        jobs_ui.on_refresh_jobs(move || {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            if let Some(bus_tx) = st.bus_tx.as_ref() {
                let _ = bus_tx.send(BusCommand::RefreshAll);
            }
            if let Some(tid) = st.selected_job_id.clone() {
                super::job_detail::trigger_detail_fetch(&mut st, &app, &tid);
            }
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        jobs_ui.on_select_job(move |id| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            st.selected_job_id = Some(id.to_string());
            st.selected_run_idx = 0;
            render(&mut st, &app);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::build_demo_data;
    use agent_fleet_core::protocol::{AgentModel, ModelRates};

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
    fn reconcile_thinking_resets_invalid_and_reconcile_models_orders_pinned() {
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

        let (_, valid_idx, valid_chosen, valid_note) =
            reconcile_thinking(Some(&reasoning), Some("medium"), true);
        assert_eq!(valid_idx, 2);
        assert_eq!(valid_chosen.as_deref(), Some("medium"));
        assert!(valid_note.is_empty());

        let list = AgentModelList {
            agent: "opencode".into(),
            default_model: Some("openai/gpt-5".into()),
            verified: true,
            fetched_at: None,
            models: vec![
                AgentModel {
                    id: "hidden/model".into(),
                    label: "Hidden".into(),
                    pinned: true,
                    hidden: true,
                    manual_rates: ModelRates::default(),
                    calibrated: vec![],
                    tokens7d: None,
                },
                AgentModel {
                    id: "openai/gpt-5".into(),
                    label: "GPT-5".into(),
                    pinned: false,
                    hidden: false,
                    manual_rates: ModelRates::default(),
                    calibrated: vec![],
                    tokens7d: None,
                },
                AgentModel {
                    id: "deepseek/deepseek-chat:free".into(),
                    label: "DeepSeek Free".into(),
                    pinned: true,
                    hidden: false,
                    manual_rates: ModelRates::default(),
                    calibrated: vec![],
                    tokens7d: None,
                },
            ],
        };
        let (model_rows, chosen_idx, chosen_id) =
            reconcile_models(Some(&list), Some("openai/gpt-5"), true);
        assert_eq!(model_rows.len(), 3);
        assert_eq!(model_rows[0].label.as_str(), "Default (CLI)");
        assert_eq!(model_rows[1].id.as_str(), "deepseek/deepseek-chat:free");
        assert!(model_rows[1].is_free);
        assert_eq!(chosen_idx, 2);
        assert_eq!(chosen_id.as_deref(), Some("openai/gpt-5"));
        assert!(model_rows[2].is_default);
    }

    #[test]
    fn pick_preferred_agent_and_option_mappers_preserve_availability() {
        let agents = vec![
            AgentInfo {
                id: "codex".into(),
                ok: false,
                version: None,
                reason: Some("missing binary".into()),
                max_parallel: 2,
            },
            AgentInfo {
                id: "qodercli".into(),
                ok: true,
                version: Some("1.2.0".into()),
                reason: None,
                max_parallel: 2,
            },
        ];
        assert_eq!(pick_preferred_agent(&agents, None), 1);
        assert_eq!(pick_preferred_agent(&agents, Some("codex")), 0);
        assert_eq!(pick_preferred_agent(&agents, Some("missing")), 1);

        let opts = to_agent_options(&agents, true);
        assert_eq!(opts[0].detail.as_str(), "missing binary");
        assert!(!opts[0].available);
        assert_eq!(opts[1].label.as_str(), "Qoder CLI");
        assert!(opts[1].available);
        assert_eq!(to_agent_options(&[], true).len(), 4);

        let plans = vec![Plan {
            id: "p-1".into(),
            name: "Sprint".into(),
            slug: "sprint".into(),
            repo_path: "C:/repo".into(),
            base_branch: "main".into(),
            created_at: 1,
            deps_mode: None,
        }];
        let plan_opts = to_plan_options(&plans);
        assert_eq!(plan_opts.len(), 1);
        assert_eq!(plan_opts[0].name.as_str(), "Sprint");
    }

    #[test]
    fn job_rows_populate_extended_fields_and_demo_model_parity() {
        let demo = build_demo_data();
        let refs: Vec<&Task> = demo.cache.tasks.iter().collect();
        let jobs = to_job_rows(&demo.cache, &refs, true);

        let j1 = jobs.iter().find(|r| r.id.as_str() == "t-demo01").unwrap();
        assert_eq!(j1.agent_short.as_str(), "Codex");
        assert_eq!(j1.diff_summary.as_str(), "+214 -48");
        assert_eq!(j1.created_clock.as_str(), format_hm_ms(demo.cache.tasks[0].created_at));

        let t2 = jobs.iter().find(|r| r.id.as_str() == "t-demo02").expect("t-demo02");
        assert!(!t2.model_mismatch);

        let j5 = jobs.iter().find(|r| r.id.as_str() == "t-demo05").unwrap();
        assert_eq!(j5.agent_short.as_str(), "AGY");
        assert_eq!(j5.diff_summary.as_str(), "+156 -28");
        assert_eq!(j5.files_short_label.as_str(), "4");
        assert_eq!(j1.thinking_label.as_str(), "high");
        assert_eq!(j5.thinking_label.as_str(), "CLI default");
        assert!(j1.is_first_in_batch);
        assert!(j5.is_first_in_batch);
        assert!(!j1.batch_color.is_empty());
        assert_eq!(j1.batch_total, 4);
        assert_eq!(j5.batch_total, 1);
        assert!(
            j1.batch_summary.as_str().contains("3m 37s"),
            "expected batch duration in summary, got: {}",
            j1.batch_summary
        );
        assert!(
            j5.batch_summary.as_str().contains("58s"),
            "expected batch duration in summary, got: {}",
            j5.batch_summary
        );
    }

    #[test]
    fn batch_grouping_collapse_and_waiting_filter_work() {
        let demo = build_demo_data();
        let refs: Vec<&Task> = demo.cache.tasks.iter().collect();
        let mut collapsed = HashSet::new();
        collapsed.insert("plan-demo-1".to_string());
        let rows = to_job_rows_with_options(&demo.cache, &refs, true, &collapsed, None, true);
        let p1_rows: Vec<&JobRow> = rows
            .iter()
            .filter(|r| r.batch_key.as_str() == "plan-demo-1")
            .collect();
        assert_eq!(p1_rows.len(), 4);
        assert!(p1_rows.iter().all(|r| r.batch_collapsed));
        assert_eq!(p1_rows.iter().filter(|r| r.is_first_in_batch).count(), 1);
        assert_eq!(format_jobs_count_label(5, 5, true), "5 / 5 jobs");
        assert_eq!(format_jobs_count_label(2, 5, false), "2 / 5 công việc");

        let t_wait = sample_task("t-w", "p-1", "taken_over", "Manual");
        let t_run = sample_task("t-r", "p-1", "running", "Auto");
        let list = [t_wait, t_run];
        let waiting = filter_tasks(&list, None, "waiting", "");
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0].id, "t-w");
    }
}
