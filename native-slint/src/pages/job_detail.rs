//! Job detail page: run history, live logs, diff files/patch, merge conflict handling, and leader reviews.

use crate::app_state::{AppController, TaskActionKind, UiEvent, spawn_task_action};
use crate::backend::Backend;
use crate::bus::{BusCommand, RunLogBuffer};
use crate::pages::common::{
    format_clock_ms, format_decimal, format_token_count, format_usage_label, status_meta,
};
use agent_fleet_core::protocol::{
    DiffFile, MergeResult, MergeTaskRequest, RetryTaskRequest, ReviewInput, Run, RunModelUsage,
    StoredEvent, Task, TaskReview, TaskUsageSummary, run_diagnostic,
};
use fleet_slint_ui::{
    App, DiffFileRow, JobDetailState, JobLogLine, JobRow, ReviewRow, RunOption, ShellState,
};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::cell::RefCell;
use std::rc::Rc;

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

/// Normalizes and validates leader review form fields into a `ReviewInput` payload.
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

/// Returns a blank placeholder `JobRow` when no task is selected.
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
        created_clock: "".into(),
        diff_summary: "".into(),
        agent_short: "".into(),
        ..Default::default()
    }
}

/// Converts task runs (sorted newest attempt first) to Slint `RunOption` chips.
pub fn to_run_options(
    runs: &[Run],
    usage_rows: Option<&[RunModelUsage]>,
    english: bool,
) -> Vec<RunOption> {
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
                    Some(crate::pages::common::format_token_count(sum))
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

/// Converts git diff file entries into Slint `DiffFileRow` items.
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

/// Converts `TaskReview` entries into Slint `ReviewRow` items.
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

fn event_tag_and_tone(kind: &str, event: &serde_json::Value, english: bool) -> (String, &'static str) {
    match kind {
        "message" => (if english { "Message" } else { "Tin nhắn" }.into(), "plain"),
        "command" => (if english { "Command" } else { "Lệnh" }.into(), "warn"),
        "file_edit" => (if english { "File edit" } else { "Sửa tệp" }.into(), "ok"),
        "tool" => (if english { "Tool" } else { "Công cụ" }.into(), "accent"),
        "usage" => (if english { "Usage" } else { "Mức sử dụng" }.into(), "plain"),
        "model" => ("Model".into(), "plain"),
        "session" => (if english { "Session" } else { "Phiên" }.into(), "plain"),
        "error" => (if english { "Error" } else { "Lỗi" }.into(), "bad"),
        "warning" => (if english { "Warning" } else { "Cảnh báo" }.into(), "warn"),
        "raw" => (if english { "Raw data" } else { "Dữ liệu thô" }.into(), "muted"),
        "status" => {
            let st = event["status"].as_str().unwrap_or("");
            let tone = match st {
                "done" => "ok",
                "failed" | "timeout" | "error" => "bad",
                "quota" | "interrupted" => "warn",
                _ => "plain",
            };
            (if english { "Status" } else { "Trạng thái" }.into(), tone)
        }
        "check" => {
            let tone = if event["passed"].as_bool() == Some(true) {
                "ok"
            } else {
                "bad"
            };
            (if english { "Check" } else { "Kiểm tra" }.into(), tone)
        }
        other => (other.to_string(), "plain"),
    }
}

fn stored_event_body(stored: &StoredEvent, english: bool) -> String {
    let event = &stored.event;
    let kind = event["kind"].as_str().unwrap_or("event");
    match kind {
        "message" => event["text"].as_str().unwrap_or("").trim().to_string(),
        "command" => {
            let cmd = event["cmd"].as_str().unwrap_or("");
            let code = event["exitCode"]
                .as_i64()
                .map(|c| format!(" (exit {c})"))
                .unwrap_or_default();
            let out = event["output"].as_str().unwrap_or("").trim();
            if out.is_empty() {
                format!("{cmd}{code}")
            } else {
                format!("{cmd}{code}\n{out}")
            }
        }
        "file_edit" => {
            let path = event["path"].as_str().unwrap_or("");
            let mut stats = Vec::new();
            if let Some(a) = event["added"].as_u64() {
                stats.push(format!("+{a}"));
            }
            if let Some(r) = event["removed"].as_u64() {
                stats.push(format!("-{r}"));
            }
            if stats.is_empty() {
                path.to_string()
            } else {
                format!("{path} {}", stats.join(" "))
            }
        }
        "tool" => {
            let name = event["name"].as_str().unwrap_or("tool");
            let detail = event["detail"].as_str().unwrap_or("").trim();
            if detail.is_empty() {
                name.to_string()
            } else {
                format!("{name}  {detail}")
            }
        }
        "usage" => {
            let mut parts = Vec::new();
            if let Some(inp) = event["inputTokens"].as_u64() {
                parts.push(format!("in {inp}"));
            }
            if let Some(out) = event["outputTokens"].as_u64() {
                parts.push(format!("out {out}"));
            }
            if let Some(cost) = event["costUsd"].as_f64() {
                parts.push(format!("${cost:.4}"));
            }
            if let Some(cred) = event["credits"].as_f64() {
                parts.push(format!("{cred:.3} credit"));
            }
            if parts.is_empty() {
                "usage".into()
            } else {
                parts.join(" · ")
            }
        }
        "model" => {
            let provider = event["provider"].as_str().unwrap_or("").trim();
            let model = event["model"].as_str().unwrap_or("");
            let cfg = if event["source"].as_str() == Some("configured") {
                if english { " (configured)" } else { " (cấu hình)" }
            } else {
                ""
            };
            if provider.is_empty() {
                format!("{model}{cfg}")
            } else {
                format!("{provider} / {model}{cfg}")
            }
        }
        "session" => event["id"].as_str().unwrap_or("").to_string(),
        "error" => {
            let cat = event["category"].as_str().unwrap_or("").trim();
            let text = event["text"].as_str().unwrap_or("").trim();
            if cat.is_empty() {
                text.to_string()
            } else {
                format!("[{cat}] {text}")
            }
        }
        "warning" => event["text"].as_str().unwrap_or("").trim().to_string(),
        "status" => {
            let st = event["status"].as_str().unwrap_or("");
            let note = event["note"].as_str().unwrap_or("").trim();
            if note.is_empty() {
                st.to_string()
            } else {
                format!("{st} — {note}")
            }
        }
        "check" => {
            let cmd = event["cmd"].as_str().unwrap_or("");
            let mark = if event["passed"].as_bool() == Some(true) {
                "✓"
            } else {
                "✗"
            };
            let out = event["output"].as_str().unwrap_or("").trim();
            if out.is_empty() {
                format!("{cmd} {mark}")
            } else {
                format!("{cmd} {mark}\n{out}")
            }
        }
        _ => event["text"]
            .as_str()
            .or(event["output"].as_str())
            .or(event["status"].as_str())
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|| event.to_string()),
    }
}

/// Parses `[tag] body` or plain log lines into structured 3-column `JobLogLine` items.
pub fn parse_log_lines_from_text(text: &str, default_ts: &str, english: bool) -> Vec<JobLogLine> {
    let mut out = Vec::new();
    for (idx, raw_line) in text.lines().enumerate() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let (kind, tag, tone, body) = if let Some(rest) = trimmed.strip_prefix('[')
            && let Some((badge, after)) = rest.split_once(']')
        {
            let body = after.trim().to_string();
            let badge_low = badge.trim().to_ascii_lowercase();
            if badge_low.starts_with("tool:") {
                let tool_name = badge.trim().split_once(':').map(|(_, n)| n.trim()).unwrap_or("tool");
                let text = if body.is_empty() {
                    tool_name.to_string()
                } else {
                    format!("{tool_name}  {body}")
                };
                (
                    "tool",
                    if english { "Tool" } else { "Công cụ" }.to_string(),
                    "accent",
                    text,
                )
            } else if badge_low == "tool" {
                (
                    "tool",
                    if english { "Tool" } else { "Công cụ" }.to_string(),
                    "accent",
                    body,
                )
            } else if badge_low.starts_with("check:") {
                let passed = badge_low.ends_with("pass");
                (
                    "check",
                    if english { "Check" } else { "Kiểm tra" }.to_string(),
                    if passed { "ok" } else { "bad" },
                    body,
                )
            } else if badge_low == "cmd" || badge_low == "command" {
                (
                    "command",
                    if english { "Command" } else { "Lệnh" }.to_string(),
                    "warn",
                    body,
                )
            } else if badge_low == "edit" || badge_low == "file_edit" {
                (
                    "file_edit",
                    if english { "File edit" } else { "Sửa tệp" }.to_string(),
                    "ok",
                    body,
                )
            } else if badge_low == "usage" {
                (
                    "usage",
                    if english { "Usage" } else { "Mức sử dụng" }.to_string(),
                    "plain",
                    body,
                )
            } else if badge_low.starts_with("model") {
                ("model", "Model".to_string(), "plain", body)
            } else if badge_low == "error" {
                (
                    "error",
                    if english { "Error" } else { "Lỗi" }.to_string(),
                    "bad",
                    body,
                )
            } else if badge_low == "status" {
                (
                    "status",
                    if english { "Status" } else { "Trạng thái" }.to_string(),
                    "plain",
                    body,
                )
            } else if badge_low == "brief" {
                (
                    "message",
                    if english { "Request" } else { "Yêu cầu" }.to_string(),
                    "plain",
                    body,
                )
            } else {
                ("message", badge.trim().to_string(), "plain", body)
            }
        } else {
            (
                "message",
                if english { "Message" } else { "Tin nhắn" }.to_string(),
                "plain",
                trimmed.to_string(),
            )
        };
        out.push(JobLogLine {
            seq: (idx + 1) as i32,
            kind: kind.into(),
            tone: tone.into(),
            tag: tag.into(),
            text: body.into(),
            ts_label: default_ts.into(),
        });
    }
    out
}

/// Builds structured 3-column `JobLogLine` entries from buffered `StoredEvent`s or `Run` fallback fields.
pub fn build_job_log_lines(
    run: Option<&Run>,
    buf: Option<&RunLogBuffer>,
    english: bool,
) -> Vec<JobLogLine> {
    if let Some(buf) = buf
        && !buf.events_by_seq.is_empty()
    {
        let mut lines: Vec<JobLogLine> = Vec::with_capacity(buf.events_by_seq.len());
        let mut raw_count: usize = 0;
        let mut raw_first_seq: i32 = 0;
        let mut raw_first_ts: String = String::new();

        let flush_raw = |lines: &mut Vec<JobLogLine>,
                         raw_count: &mut usize,
                         raw_first_seq: i32,
                         raw_first_ts: &str| {
            if *raw_count == 0 {
                return;
            }
            let text = if english {
                format!("... {} raw line{}", *raw_count, if *raw_count == 1 { "" } else { "s" })
            } else {
                format!("... {} dòng dữ liệu thô", *raw_count)
            };
            lines.push(JobLogLine {
                seq: raw_first_seq,
                kind: "raw".into(),
                tone: "muted".into(),
                tag: if english { "Raw data" } else { "Dữ liệu thô" }.into(),
                text: text.into(),
                ts_label: raw_first_ts.into(),
            });
            *raw_count = 0;
        };

        for stored in buf.events_by_seq.values() {
            let kind = stored.event["kind"].as_str().unwrap_or("event");
            if kind == "raw" {
                if raw_count == 0 {
                    raw_first_seq = stored.seq as i32;
                    raw_first_ts = format_clock_ms(stored.ts);
                }
                raw_count += 1;
                continue;
            }
            flush_raw(&mut lines, &mut raw_count, raw_first_seq, &raw_first_ts);
            let (tag, tone) = event_tag_and_tone(kind, &stored.event, english);
            let body = stored_event_body(stored, english);
            lines.push(JobLogLine {
                seq: stored.seq as i32,
                kind: kind.into(),
                tone: tone.into(),
                tag: tag.into(),
                text: body.into(),
                ts_label: format_clock_ms(stored.ts).into(),
            });
        }
        flush_raw(&mut lines, &mut raw_count, raw_first_seq, &raw_first_ts);
        return lines;
    }

    let Some(run) = run else {
        return Vec::new();
    };
    let start_ts = run
        .started_at
        .map(format_clock_ms)
        .unwrap_or_else(|| "—".into());
    let end_ts = run
        .ended_at
        .or(run.started_at)
        .map(format_clock_ms)
        .unwrap_or_else(|| "—".into());

    let mut lines = Vec::new();
    let mut next_seq: i32 = 1;

    if !run.brief.trim().is_empty() {
        lines.push(JobLogLine {
            seq: next_seq,
            kind: "message".into(),
            tone: "plain".into(),
            tag: if english { "Request" } else { "Yêu cầu" }.into(),
            text: run.brief.trim().into(),
            ts_label: start_ts.clone().into(),
        });
        next_seq += 1;
    }
    if let Some(model) = run
        .reported_model
        .as_deref()
        .or(run.model.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        lines.push(JobLogLine {
            seq: next_seq,
            kind: "model".into(),
            tone: "plain".into(),
            tag: "Model".into(),
            text: model.into(),
            ts_label: start_ts.clone().into(),
        });
        next_seq += 1;
    }
    if let Some(msg) = run.final_message.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let mut parsed = parse_log_lines_from_text(msg, &end_ts, english);
        for item in &mut parsed {
            item.seq = next_seq;
            next_seq += 1;
        }
        lines.extend(parsed);
    }
    if run.input_tokens.is_some() || run.output_tokens.is_some() || run.cost_usd.is_some() {
        let mut parts = Vec::new();
        if let Some(inp) = run.input_tokens {
            parts.push(format!("in {inp}"));
        }
        if let Some(out) = run.output_tokens {
            parts.push(format!("out {out}"));
        }
        if let Some(cost) = run.cost_usd {
            parts.push(format!("${cost:.4}"));
        }
        lines.push(JobLogLine {
            seq: next_seq,
            kind: "usage".into(),
            tone: "plain".into(),
            tag: if english { "Usage" } else { "Mức sử dụng" }.into(),
            text: parts.join(" · ").into(),
            ts_label: end_ts.clone().into(),
        });
        next_seq += 1;
    }
    if let Some(diag) = run_diagnostic(run) {
        lines.push(JobLogLine {
            seq: next_seq,
            kind: "error".into(),
            tone: "bad".into(),
            tag: if english { "Error" } else { "Lỗi" }.into(),
            text: diag.into(),
            ts_label: end_ts.clone().into(),
        });
        next_seq += 1;
    }
    if !run.status.trim().is_empty() {
        let tone = match run.status.as_str() {
            "done" => "ok",
            "failed" | "timeout" | "error" => "bad",
            "quota" | "interrupted" => "warn",
            _ => "plain",
        };
        lines.push(JobLogLine {
            seq: next_seq,
            kind: "status".into(),
            tone: tone.into(),
            tag: if english { "Status" } else { "Trạng thái" }.into(),
            text: run.status.clone().into(),
            ts_label: end_ts.into(),
        });
    }
    lines
}

/// Builds the full Request tab text (`brief` + retry notes) matching `BriefView.tsx`.
pub fn build_brief_text(runs: &[&Run], english: bool) -> String {
    if runs.is_empty() {
        return String::new();
    }
    let mut asc: Vec<&Run> = runs.to_vec();
    asc.sort_by(|a, b| a.attempt.cmp(&b.attempt).then_with(|| a.id.cmp(&b.id)));
    let mut sections: Vec<String> = Vec::new();
    if let Some(orig) = asc
        .first()
        .map(|r| r.brief.trim())
        .filter(|s| !s.is_empty())
    {
        sections.push(orig.to_string());
    }
    for run in asc {
        if run.attempt > 1
            && let Some(note) = run.note.as_deref().map(str::trim).filter(|s| !s.is_empty())
        {
            let heading = if english {
                format!("Retry #{} note", run.attempt)
            } else {
                format!("Ghi chú lần thử {}", run.attempt)
            };
            sections.push(format!("--- {heading} ---\n{note}"));
        }
    }
    sections.join("\n\n")
}

/// Formats per-model / per-run token usage breakdown for the `Tokens` tab.
pub fn build_tokens_summary_text(
    runs: &[&Run],
    usage_rows: Option<&[RunModelUsage]>,
    summary: Option<&TaskUsageSummary>,
    english: bool,
) -> String {
    let fmt_opt = |v: Option<u64>, measured: bool| -> String {
        match v {
            Some(n) => {
                let s = format_token_count(n);
                if measured { format!("≈{s}") } else { s }
            }
            None => "—".into(),
        }
    };

    if let Some(rows) = usage_rows
        && !rows.is_empty()
    {
        let mut lines = Vec::new();
        for row in rows {
            let measured = row.token_source == "measured";
            let src = if measured {
                if english { "Fleet measured" } else { "Fleet đo" }
            } else if english {
                "CLI reported"
            } else {
                "CLI báo"
            };
            let credit_part = row
                .credits
                .filter(|c| c.is_finite())
                .map(|c| format!(" · Credit: {}", format_decimal(c)))
                .unwrap_or_default();
            lines.push(format!(
                "{}  ({src})\n  Input: {} · Cached: {} · Output: {} · Reasoning: {}{credit_part}",
                row.model,
                fmt_opt(row.input_tokens, measured),
                fmt_opt(row.cached_input_tokens, measured),
                fmt_opt(row.output_tokens, measured),
                fmt_opt(row.reasoning_tokens, measured),
            ));
        }
        return lines.join("\n\n");
    }

    let mut run_lines = Vec::new();
    let mut asc: Vec<&Run> = runs.to_vec();
    asc.sort_by(|a, b| a.attempt.cmp(&b.attempt));
    for run in asc {
        if run.input_tokens.is_none() && run.output_tokens.is_none() && run.cost_usd.is_none() {
            continue;
        }
        let model = run
            .reported_model
            .as_deref()
            .or(run.model.as_deref())
            .unwrap_or("CLI default");
        let cost = run
            .cost_usd
            .filter(|c| c.is_finite())
            .map(|c| format!(" · Cost: ${c:.4}"))
            .unwrap_or_default();
        run_lines.push(format!(
            "#{} · {}  —  Input: {} · Output: {}{cost}",
            run.attempt,
            model,
            fmt_opt(run.input_tokens, false),
            fmt_opt(run.output_tokens, false),
        ));
    }
    if !run_lines.is_empty() {
        return run_lines.join("\n");
    }

    if let Some(s) = summary
        && let Some(total) = s.total_tokens
    {
        let model = s.model.as_deref().unwrap_or("—");
        let label = if s.measured {
            if english { "Fleet measured" } else { "Fleet đo" }
        } else if english {
            "CLI reported"
        } else {
            "CLI báo"
        };
        return format!("{model} ({label}): {}", fmt_opt(Some(total), s.measured));
    }

    String::new()
}

/// Renders runs, logs, diff, reviews, and action banners onto `JobDetailState`.
pub fn render(ctrl: &mut AppController, app: &App) {
    let english = ctrl.english();
    let detail_ui = app.global::<JobDetailState>();
    let Some(tid) = ctrl.selected_job_id.clone() else {
        detail_ui.set_runs(ModelRc::new(VecModel::from(Vec::new())));
        detail_ui.set_logs_text("".into());
        detail_ui.set_log_lines(ModelRc::new(VecModel::from(Vec::new())));
        detail_ui.set_brief_text("".into());
        detail_ui.set_tokens_summary_text("".into());
        detail_ui.set_diff_files(ModelRc::new(VecModel::from(Vec::new())));
        detail_ui.set_diff_patch("".into());
        detail_ui.set_reviews(ModelRc::new(VecModel::from(Vec::new())));
        return;
    };

    let (run_opts, logs_text, log_lines, brief_text, tokens_summary_text) = ctrl.with_cache(|cache| {
        let runs_vec = cache
            .runs_by_task
            .get(&tid)
            .map(|v| v.as_slice())
            .unwrap_or(&[]);
        let usage_rows = cache.usage_rows_by_task.get(&tid).map(|v| v.as_slice());
        let usage_summary = cache.usage_by_task.get(&tid);
        let run_opts = to_run_options(runs_vec, usage_rows, english);
        let ordered = ctrl.ordered_runs_for_task(cache, &tid);
        let chosen_run = ordered.get(ctrl.selected_run_idx).or_else(|| ordered.first()).copied();
        let buf = chosen_run.and_then(|run| cache.logs_by_run.get(&run.id));
        let log_lines = build_job_log_lines(chosen_run, buf, english);
        let brief_text = build_brief_text(&ordered, english);
        let tokens_summary_text =
            build_tokens_summary_text(&ordered, usage_rows, usage_summary, english);
        let logs = match chosen_run {
            Some(run) => buf
                .map(|buf| {
                    let s = buf.formatted();
                    if s.is_empty() {
                        if english {
                            "No log lines recorded yet."
                        } else {
                            "Chưa có dòng nhật ký nào."
                        }
                        .into()
                    } else {
                        s
                    }
                })
                .unwrap_or_else(|| {
                    if let Some(msg) = run.final_message.as_deref().filter(|m| !m.trim().is_empty()) {
                        msg.trim().to_string()
                    } else if !run.brief.trim().is_empty() {
                        format!("[brief] {}", run.brief)
                    } else {
                        String::new()
                    }
                }),
            None => String::new(),
        };
        (run_opts, logs, log_lines, brief_text, tokens_summary_text)
    });

    let clamped_idx = if run_opts.is_empty() {
        0
    } else {
        ctrl.selected_run_idx.min(run_opts.len() - 1)
    };
    ctrl.selected_run_idx = clamped_idx;
    detail_ui.set_runs(ModelRc::new(VecModel::from(run_opts)));
    detail_ui.set_selected_run_idx(clamped_idx as i32);
    detail_ui.set_logs_text(logs_text.into());
    detail_ui.set_log_lines(ModelRc::new(VecModel::from(log_lines)));
    detail_ui.set_brief_text(brief_text.into());
    detail_ui.set_tokens_summary_text(tokens_summary_text.into());
    detail_ui.set_logs_loading(false);

    detail_ui.set_diff_files(ModelRc::new(VecModel::from(to_diff_file_rows(
        &ctrl.diff_files,
        english,
    ))));
    detail_ui.set_diff_patch(ctrl.diff_patch.as_str().into());
    detail_ui.set_diff_loading(ctrl.diff_loading);
    detail_ui.set_diff_error(ctrl.diff_error.as_str().into());

    detail_ui.set_reviews(ModelRc::new(VecModel::from(to_review_rows(&ctrl.reviews))));
    detail_ui.set_reviews_loading(ctrl.reviews_loading);
    detail_ui.set_reviews_error(ctrl.reviews_error.as_str().into());

    detail_ui.set_action_busy(ctrl.action_busy);
    detail_ui.set_action_error(ctrl.action_error.as_str().into());
    detail_ui.set_merge_conflict_files(ctrl.merge_conflict_files.as_str().into());
    detail_ui.set_force_merge_prompt(ctrl.force_merge_prompt);
}

/// Fetches diff, reviews, and catches up logs for `task_id` (or loads demo fixtures).
pub fn trigger_detail_fetch(ctrl: &mut AppController, app: &App, task_id: &str) {
    if let Some(demo) = ctrl.demo_data.as_ref() {
        ctrl.diff_files = demo.diffs_by_task.get(task_id).cloned().unwrap_or_default();
        ctrl.diff_patch = demo.patches_by_task.get(task_id).cloned().unwrap_or_default();
        ctrl.diff_loading = false;
        ctrl.diff_error.clear();
        ctrl.reviews = demo.reviews_by_task.get(task_id).cloned().unwrap_or_default();
        ctrl.reviews_loading = false;
        ctrl.reviews_error.clear();
        render(ctrl, app);
        return;
    }

    ctrl.diff_loading = true;
    ctrl.diff_error.clear();
    ctrl.reviews_loading = true;
    ctrl.reviews_error.clear();
    let detail_ui = app.global::<JobDetailState>();
    detail_ui.set_diff_loading(true);
    detail_ui.set_reviews_loading(true);

    if let Some(bus_tx) = ctrl.bus_tx.as_ref() {
        let latest_run_id = ctrl.with_cache(|cache| {
            let runs = ctrl.ordered_runs_for_task(cache, task_id);
            runs.get(ctrl.selected_run_idx)
                .or_else(|| runs.first())
                .map(|r| r.id.clone())
        });
        if let Some(run_id) = latest_run_id {
            let _ = bus_tx.send(BusCommand::CatchUpRun {
                task_id: task_id.to_string(),
                run_id,
            });
        }
    }

    let dir = ctrl.directory.clone();
    let tx = ctrl.event_tx.clone();
    let tid = task_id.to_string();
    std::thread::spawn(move || {
        let (diff, reviews) = match Backend::from_directory(&dir) {
            Ok(client) => (
                client.task_diff(&tid).map_err(|e| format!("{e:#}")),
                client.task_reviews(&tid).map_err(|e| format!("{e:#}")),
            ),
            Err(e) => {
                let msg = format!("{e:#}");
                (Err(msg.clone()), Err(msg))
            }
        };
        let _ = tx.send(UiEvent::DetailLoaded {
            task_id: tid,
            diff,
            reviews,
        });
    });
}

fn dispatch_simple_action(
    ctrl: &Rc<RefCell<AppController>>,
    app: &App,
    demo_status: &str,
    kind: TaskActionKind,
) {
    let mut st = ctrl.borrow_mut();
    let Some(tid) = st.selected_job_id.clone() else { return; };
    if st.demo {
        if let Some(d) = st.demo_data.as_mut()
            && let Some(t) = d.cache.tasks.iter_mut().find(|t| t.id == tid)
        {
            t.status = demo_status.into();
        }
        st.render_from_cache(app);
        return;
    }
    st.action_busy = true;
    st.action_error.clear();
    app.global::<JobDetailState>().set_action_busy(true);
    spawn_task_action(st.directory.clone(), st.event_tx.clone(), tid, kind, None);
}

/// Registers all 13 `JobDetailState` Slint callbacks.
pub fn register(app: &App, ctrl: &Rc<RefCell<AppController>>) {
    let detail_ui = app.global::<JobDetailState>();

    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        detail_ui.on_select_run(move |idx| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            st.selected_run_idx = idx.max(0) as usize;
            if let (Some(bus_tx), Some(tid)) = (st.bus_tx.as_ref(), st.selected_job_id.as_deref()) {
                let run_id = st.with_cache(|cache| {
                    st.ordered_runs_for_task(cache, tid)
                        .get(st.selected_run_idx)
                        .map(|r| r.id.clone())
                });
                if let Some(rid) = run_id {
                    let _ = bus_tx.send(BusCommand::CatchUpRun {
                        task_id: tid.to_string(),
                        run_id: rid,
                    });
                }
            }
            render(&mut st, &app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        detail_ui.on_reload_logs(move || {
            let Some(_app) = weak.upgrade() else { return; };
            let st = c.borrow();
            if let (Some(bus_tx), Some(tid)) = (st.bus_tx.as_ref(), st.selected_job_id.as_deref()) {
                let run_id = st.with_cache(|cache| {
                    let runs = st.ordered_runs_for_task(cache, tid);
                    runs.get(st.selected_run_idx)
                        .or_else(|| runs.first())
                        .map(|r| r.id.clone())
                });
                if let Some(rid) = run_id {
                    let _ = bus_tx.send(BusCommand::CatchUpRun {
                        task_id: tid.to_string(),
                        run_id: rid,
                    });
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        detail_ui.on_reload_diff(move || {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let Some(tid) = st.selected_job_id.clone() else { return; };
            if st.demo {
                trigger_detail_fetch(&mut st, &app, &tid);
                return;
            }
            st.diff_loading = true;
            st.diff_error.clear();
            app.global::<JobDetailState>().set_diff_loading(true);
            let dir = st.directory.clone();
            let tx = st.event_tx.clone();
            std::thread::spawn(move || {
                let result = Backend::from_directory(&dir)
                    .and_then(|c| c.task_diff(&tid))
                    .map_err(|e| format!("{e:#}"));
                let _ = tx.send(UiEvent::DiffLoaded { task_id: tid, result });
            });
        });
    }
    {
        let _c = ctrl.clone();
        detail_ui.on_select_tab(move |_tab| {});
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        detail_ui.on_stop_job(move || {
            let Some(app) = weak.upgrade() else { return; };
            dispatch_simple_action(&c, &app, "interrupted", TaskActionKind::Stop);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        detail_ui.on_takeover_job(move || {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let Some(tid) = st.selected_job_id.clone() else { return; };
            let (title, status) = st.with_cache(|cache| {
                cache
                    .tasks
                    .iter()
                    .find(|t| t.id == tid)
                    .map(|t| (t.title.clone(), t.status.clone()))
                    .unwrap_or_else(|| (tid.clone(), String::new()))
            });
            if st.demo {
                let shell = app.global::<ShellState>();
                shell.set_active_page("terminal".into());
                shell.set_show_terminal(true);
                super::terminal::sync_ui(&mut st, &app);
                return;
            }
            st.action_busy = true;
            st.action_error.clear();
            app.global::<JobDetailState>().set_action_busy(true);
            let dir = st.directory.clone();
            let tx = st.event_tx.clone();
            std::thread::spawn(move || {
                // Tasks already in `taken_over` already own a live PTY; only POST /takeover from `running`.
                let result = Backend::from_directory(&dir)
                    .and_then(|c| {
                        if status == "taken_over" {
                            Ok(())
                        } else {
                            c.takeover_task(&tid)
                        }
                    })
                    .map_err(|e| format!("{e:#}"));
                let _ = tx.send(UiEvent::TakeoverReady {
                    task_id: tid,
                    title,
                    result,
                });
            });
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        detail_ui.on_mark_done_job(move || {
            let Some(app) = weak.upgrade() else { return; };
            dispatch_simple_action(&c, &app, "done", TaskActionKind::MarkDone);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        detail_ui.on_retry_job(move |note, is_continue| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let Some(tid) = st.selected_job_id.clone() else { return; };
            let (model, reasoning_effort) = st.with_cache(|cache| {
                let runs = st.ordered_runs_for_task(cache, &tid);
                let chosen = runs
                    .get(st.selected_run_idx)
                    .copied()
                    .or_else(|| runs.first().copied());
                retry_inherited_params(chosen)
            });
            let detail_ui = app.global::<JobDetailState>();
            if st.demo {
                if let Some(d) = st.demo_data.as_mut()
                    && let Some(t) = d.cache.tasks.iter_mut().find(|t| t.id == tid)
                {
                    t.status = "running".into();
                }
                detail_ui.set_retry_note("".into());
                st.render_from_cache(&app);
                return;
            }
            st.action_busy = true;
            st.action_error.clear();
            detail_ui.set_action_busy(true);
            let req = RetryTaskRequest {
                agent: None,
                note: note.trim().to_string(),
                model,
                reasoning_effort,
                resume_session: if is_continue { Some(true) } else { None },
                timeout_min: None,
                retry_on_quota: None,
                command_policy: None,
                allowed_commands: None,
                allowed_read_dirs: None,
            };
            spawn_task_action(
                st.directory.clone(),
                st.event_tx.clone(),
                tid,
                if is_continue {
                    TaskActionKind::Continue
                } else {
                    TaskActionKind::Retry
                },
                Some(req),
            );
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        detail_ui.on_merge_job(move |force| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let Some(tid) = st.selected_job_id.clone() else { return; };
            if st.demo {
                if let Some(d) = st.demo_data.as_mut()
                    && let Some(t) = d.cache.tasks.iter_mut().find(|t| t.id == tid)
                {
                    t.status = "merged".into();
                }
                st.force_merge_prompt = false;
                st.render_from_cache(&app);
                return;
            }
            st.action_busy = true;
            st.action_error.clear();
            st.merge_conflict_files.clear();
            app.global::<JobDetailState>().set_action_busy(true);
            let req = MergeTaskRequest {
                force: if force { Some(true) } else { None },
                allow_dirty_unrelated: None,
            };
            let dir = st.directory.clone();
            let tx = st.event_tx.clone();
            std::thread::spawn(move || {
                let result = Backend::from_directory(&dir)
                    .and_then(|c| c.merge_task(&tid, &req))
                    .map_err(|e| format!("{e:#}"));
                let _ = tx.send(UiEvent::MergeFinished { task_id: tid, result });
            });
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        detail_ui.on_cancel_force_merge(move || {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            st.force_merge_prompt = false;
            st.action_error.clear();
            st.merge_conflict_files.clear();
            render(&mut st, &app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        detail_ui.on_discard_job(move || {
            let Some(app) = weak.upgrade() else { return; };
            dispatch_simple_action(&c, &app, "discarded", TaskActionKind::Discard);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        detail_ui.on_submit_review(move |verdict, score, defects, category, note| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let Some(tid) = st.selected_job_id.clone() else { return; };
            let run_id = st.with_cache(|cache| {
                let runs = st.ordered_runs_for_task(cache, &tid);
                runs.get(st.selected_run_idx)
                    .or_else(|| runs.first())
                    .map(|r| r.id.clone())
            });
            let req = build_review_input(
                run_id.clone(),
                &verdict,
                &score,
                &defects,
                &category,
                &note,
            );
            if st.demo {
                let next_id = format!("rv-demo-{}", st.reviews.len() + 2);
                if let Some(d) = st.demo_data.as_mut() {
                    let entry = TaskReview {
                        id: next_id,
                        task_id: tid.clone(),
                        run_id: run_id.unwrap_or_default(),
                        agent: "codex".into(),
                        model: None,
                        provider: None,
                        score: req.score,
                        defects: req.defects.unwrap_or(0),
                        verdict: req.verdict,
                        category: req.category,
                        note: req.note,
                        reviewer: "leader".into(),
                        created_at: 1_794_701_000_000,
                    };
                    d.reviews_by_task
                        .entry(tid.clone())
                        .or_default()
                        .insert(0, entry);
                }
                trigger_detail_fetch(&mut st, &app, &tid);
                return;
            }
            st.action_busy = true;
            app.global::<JobDetailState>().set_action_busy(true);
            let dir = st.directory.clone();
            let tx = st.event_tx.clone();
            std::thread::spawn(move || {
                let result = Backend::from_directory(&dir)
                    .and_then(|c| c.upsert_review(&tid, &req).map(|_| ()))
                    .map_err(|e| format!("{e:#}"));
                let _ = tx.send(UiEvent::ReviewMutated { task_id: tid, result });
            });
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        detail_ui.on_delete_review(move |review_id| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let Some(tid) = st.selected_job_id.clone() else { return; };
            if st.demo {
                if let Some(d) = st.demo_data.as_mut()
                    && let Some(list) = d.reviews_by_task.get_mut(&tid)
                {
                    list.retain(|r| r.id != review_id.as_str());
                }
                trigger_detail_fetch(&mut st, &app, &tid);
                return;
            }
            st.action_busy = true;
            app.global::<JobDetailState>().set_action_busy(true);
            let rid = review_id.to_string();
            let dir = st.directory.clone();
            let tx = st.event_tx.clone();
            std::thread::spawn(move || {
                let result = Backend::from_directory(&dir)
                    .and_then(|c| c.delete_review(&rid))
                    .map_err(|e| format!("{e:#}"));
                let _ = tx.send(UiEvent::ReviewMutated { task_id: tid, result });
            });
        });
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
    fn retry_inherits_model_and_thinking_and_review_clamps_score() {
        let run = sample_run("r-1", "failed", Some(false));
        let (model, thinking) = retry_inherited_params(Some(&run));
        assert_eq!(model.as_deref(), Some("gpt-5.4"));
        assert_eq!(thinking, Some(Some("high".into())));

        let (missing_m, missing_t) = retry_inherited_params(None);
        assert!(missing_m.is_none());
        assert!(missing_t.is_none());

        let review = build_review_input(Some("r-1".into()), "partial", "15", "2", "parity", " ok ");
        assert_eq!(review.verdict, "partial");
        assert_eq!(review.score, Some(10.0));
        assert_eq!(review.defects, Some(2));
        assert_eq!(review.category.as_deref(), Some("parity"));
        assert_eq!(review.note.as_deref(), Some("ok"));
    }

    #[test]
    fn run_options_diff_files_review_rows_and_empty_job_row_map_fields() {
        assert_eq!(empty_job_row().agent_short.as_str(), "");

        let mut r1 = sample_run("r-1", "failed", Some(false));
        r1.attempt = 1;
        let mut r2 = sample_run("r-2", "done", Some(true));
        r2.attempt = 2;
        let usage = vec![RunModelUsage {
            run_id: "r-2".into(),
            task_id: "t-1".into(),
            agent: "codex".into(),
            model: "gpt-5.4".into(),
            provider: Some("openai".into()),
            day: "2026-11-18".into(),
            input_tokens: Some(1_000),
            cached_input_tokens: Some(200),
            output_tokens: Some(500),
            reasoning_tokens: Some(100),
            token_source: "measured".into(),
            credits: None,
            billable: None,
            credit_source: None,
            updated_at: 10,
        }];
        let opts = to_run_options(&[r1, r2], Some(&usage), true);
        assert_eq!(opts.len(), 2);
        assert_eq!(opts[0].attempt, 2);
        assert_eq!(opts[0].check_label.as_str(), "check ok");
        assert_eq!(opts[0].usage_label.as_str(), "1.6k tok");
        assert_eq!(opts[1].attempt, 1);
        assert_eq!(opts[1].check_label.as_str(), "check fail");

        let files = vec![
            DiffFile {
                path: "src/lib.rs".into(),
                added: 12,
                removed: 3,
                binary: Some(false),
            },
            DiffFile {
                path: "icon.png".into(),
                added: 0,
                removed: 0,
                binary: Some(true),
            },
        ];
        let diff_rows = to_diff_file_rows(&files, false);
        assert_eq!(diff_rows[0].stats_label.as_str(), "+12 -3");
        assert_eq!(diff_rows[1].stats_label.as_str(), "nhị phân");

        let reviews = vec![TaskReview {
            id: "rv-1".into(),
            task_id: "t-1".into(),
            run_id: "r-2".into(),
            agent: "codex".into(),
            model: None,
            provider: None,
            score: Some(8.6),
            defects: 1,
            verdict: "pass".into(),
            category: Some("correctness".into()),
            note: Some("clean".into()),
            reviewer: "leader".into(),
            created_at: 123,
        }];
        let rev_rows = to_review_rows(&reviews);
        assert_eq!(rev_rows.len(), 1);
        assert_eq!(rev_rows[0].score, 9);
        assert_eq!(rev_rows[0].defects, 1);
        assert!(rev_rows[0].can_delete);
    }

    #[test]
    fn log_lines_brief_and_tokens_summary_build_cleanly() {
        let mut r1 = sample_run("r-1", "done", Some(true));
        r1.brief = "Implement timeline log view".into();
        r1.final_message = Some("All checks passed.".into());
        let mut r2 = sample_run("r-2", "done", Some(true));
        r2.attempt = 2;
        r2.brief = "Implement timeline log view".into();
        r2.note = Some("Add unit test".into());

        let mut buf = RunLogBuffer {
            run_id: "r-1".into(),
            ..Default::default()
        };
        buf.push(StoredEvent {
            run_id: "r-1".into(),
            seq: 1,
            ts: 1_794_700_600_000,
            event: serde_json::json!({ "kind": "tool", "name": "Bash", "detail": "cargo test" }),
        });
        buf.push(StoredEvent {
            run_id: "r-1".into(),
            seq: 2,
            ts: 1_794_700_601_000,
            event: serde_json::json!({ "kind": "raw", "text": "line 1" }),
        });
        buf.push(StoredEvent {
            run_id: "r-1".into(),
            seq: 3,
            ts: 1_794_700_602_000,
            event: serde_json::json!({ "kind": "raw", "text": "line 2" }),
        });
        buf.push(StoredEvent {
            run_id: "r-1".into(),
            seq: 4,
            ts: 1_794_700_603_000,
            event: serde_json::json!({ "kind": "usage", "inputTokens": 400, "outputTokens": 120 }),
        });

        let ev_lines = build_job_log_lines(Some(&r1), Some(&buf), true);
        assert_eq!(ev_lines.len(), 3);
        assert_eq!(ev_lines[0].kind.as_str(), "tool");
        assert_eq!(ev_lines[0].tag.as_str(), "Tool");
        assert_eq!(ev_lines[1].kind.as_str(), "raw");
        assert_eq!(ev_lines[1].text.as_str(), "... 2 raw lines");
        assert_eq!(ev_lines[2].kind.as_str(), "usage");

        let fallback = build_job_log_lines(Some(&r1), None, false);
        assert!(fallback.iter().any(|l| l.kind.as_str() == "message"));
        assert!(fallback.iter().any(|l| l.kind.as_str() == "usage"));
        assert!(fallback.iter().any(|l| l.kind.as_str() == "status"));

        let parsed = parse_log_lines_from_text("[tool:Bash] ls\n[error] boom", "12:00:00", true);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].kind.as_str(), "tool");
        assert_eq!(parsed[1].tone.as_str(), "bad");

        let brief = build_brief_text(&[&r2, &r1], true);
        assert!(brief.contains("Implement timeline log view"));
        assert!(brief.contains("Retry #2 note"));
        assert!(brief.contains("Add unit test"));

        let tokens = build_tokens_summary_text(&[&r1], None, None, true);
        assert!(tokens.contains("gpt-5.4"));
        assert!(tokens.contains("500 tok"));
        assert!(tokens.contains("700 tok"));
    }
}
