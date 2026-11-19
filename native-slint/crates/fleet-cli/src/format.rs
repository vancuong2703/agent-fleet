//! Path, URI, PowerShell, date, duration, and output formatting helpers (`cli/fleet.ts` & `cli/eval.ts`).

use std::env;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

use anyhow::{Result, anyhow, bail};
use serde_json::Value;

use agent_fleet_core::protocol::{
    self, DbCheckResult, DbRepairResult, DiffFile, ProfileBackupResult, ProfileImportResult,
    ProfileRollbackResult, ProfileVerifyResult, Run, Task, TaskResult,
};

pub fn ps_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

pub fn encode_uri_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        let unescaped = matches!(
            b,
            b'A'..=b'Z'
                | b'a'..=b'z'
                | b'0'..=b'9'
                | b'-'
                | b'_'
                | b'.'
                | b'!'
                | b'~'
                | b'*'
                | b'\''
                | b'('
                | b')'
        );
        if unescaped {
            out.push(b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

pub(crate) fn resolve_path(raw: &str) -> PathBuf {
    let p = Path::new(raw);
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else if let Ok(cwd) = env::current_dir() {
        cwd.join(p)
    } else {
        p.to_path_buf()
    };
    normalize_path_lexical(&abs)
}

pub(crate) fn normalize_path_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !matches!(
                    out.components().next_back(),
                    None | Some(Component::RootDir) | Some(Component::Prefix(_))
                ) {
                    out.pop();
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

pub(crate) fn json_number_from_f64(n: f64) -> Result<serde_json::Number> {
    if !n.is_finite() {
        bail!("Expected a finite number.");
    }
    if n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0 {
        return Ok(serde_json::Number::from(n as i64));
    }
    serde_json::Number::from_f64(n).ok_or_else(|| anyhow!("Expected a finite number."))
}

fn format_num(n: f64) -> String {
    if !n.is_finite() {
        return n.to_string();
    }
    if n == 0.0 {
        return "0".to_string();
    }
    if n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0 {
        return (n as i64).to_string();
    }
    n.to_string()
}

fn format_json_number_opt(val: Option<&Value>) -> String {
    match val {
        Some(Value::Number(n)) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else if let Some(f) = n.as_f64() {
                format_num(f)
            } else {
                n.to_string()
            }
        }
        _ => "—".to_string(),
    }
}

/// Howard Hinnant's civil-from-days algorithm: UTC `YYYY-MM-DD` from epoch milliseconds.
fn format_iso_date_utc(epoch_ms: u64) -> String {
    let days = (epoch_ms / 86_400_000) as i64;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    format!("{year:04}-{m:02}-{d:02}")
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

fn days_in_month(year: i64, month: u32) -> Option<u32> {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => Some(31),
        4 | 6 | 9 | 11 => Some(30),
        2 => Some(if is_leap_year(year) { 29 } else { 28 }),
        _ => None,
    }
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + (day as u64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

/// Parses `YYYY-MM-DD` or `YYYY-MM-DDTHH:MM(:SS(.fff)?)?(Z|±HH:MM)` matching `cli/eval.ts#measuredAt`.
pub fn parse_measured_at(value: &str) -> Result<u64> {
    let bytes = value.as_bytes();
    if bytes.len() < 10
        || !bytes[0..4].iter().all(u8::is_ascii_digit)
        || bytes[4] != b'-'
        || !bytes[5..7].iter().all(u8::is_ascii_digit)
        || bytes[7] != b'-'
        || !bytes[8..10].iter().all(u8::is_ascii_digit)
        || (bytes.len() > 10 && bytes[10] != b'T')
    {
        bail!("Use an ISO date such as 2026-11-11.");
    }
    let year: i64 = value[0..4].parse()?;
    let month: u32 = value[5..7].parse()?;
    let day: u32 = value[8..10].parse()?;
    let Some(max_day) = days_in_month(year, month) else {
        bail!("Invalid measurement date.");
    };
    if day == 0 || day > max_day {
        bail!("Invalid measurement date.");
    }

    let base_days = days_from_civil(year, month, day);
    let mut epoch_ms: i64 = base_days
        .checked_mul(86_400_000)
        .ok_or_else(|| anyhow!("Invalid measurement date."))?;

    if value.len() > 10 {
        let rest = &value[11..];
        let (time_part, tz_offset_ms) = if let Some(stripped) = rest.strip_suffix(['Z', 'z']) {
            (stripped, 0i64)
        } else if let Some(idx) = rest.rfind(['+', '-']) {
            let off_str = &rest[idx..];
            let sign: i64 = if off_str.starts_with('-') { -1 } else { 1 };
            let digits = &off_str[1..];
            let (oh, om) = if let Some((h, m)) = digits.split_once(':') {
                (h, m)
            } else if digits.len() == 4 {
                (&digits[..2], &digits[2..])
            } else {
                bail!("Invalid measurement date.");
            };
            if oh.len() != 2 || om.len() != 2 {
                bail!("Invalid measurement date.");
            }
            let h: i64 = oh.parse().map_err(|_| anyhow!("Invalid measurement date."))?;
            let m: i64 = om.parse().map_err(|_| anyhow!("Invalid measurement date."))?;
            if !(0..=23).contains(&h) || !(0..=59).contains(&m) {
                bail!("Invalid measurement date.");
            }
            (&rest[..idx], sign * (h * 3_600_000 + m * 60_000))
        } else {
            (rest, 0i64)
        };

        let (hms, frac_ms) = match time_part.split_once('.') {
            Some((t, f)) => {
                if f.is_empty() || !f.bytes().all(|b| b.is_ascii_digit()) {
                    bail!("Invalid measurement date.");
                }
                let padded = format!("{f}000");
                let ms: i64 = padded[..3]
                    .parse()
                    .map_err(|_| anyhow!("Invalid measurement date."))?;
                (t, ms)
            }
            None => (time_part, 0i64),
        };
        let parts: Vec<&str> = hms.split(':').collect();
        if parts.len() < 2 || parts.len() > 3 || parts.iter().any(|p| p.len() != 2) {
            bail!("Invalid measurement date.");
        }
        let hh: i64 = parts[0]
            .parse()
            .map_err(|_| anyhow!("Invalid measurement date."))?;
        let mm: i64 = parts[1]
            .parse()
            .map_err(|_| anyhow!("Invalid measurement date."))?;
        let ss: i64 = if parts.len() == 3 {
            parts[2]
                .parse()
                .map_err(|_| anyhow!("Invalid measurement date."))?
        } else {
            0
        };
        if !(0..=23).contains(&hh) || !(0..=59).contains(&mm) || !(0..=59).contains(&ss) {
            bail!("Invalid measurement date.");
        }
        epoch_ms += hh * 3_600_000 + mm * 60_000 + ss * 1_000 + frac_ms - tz_offset_ms;
    }

    if epoch_ms < 0 {
        bail!("Invalid measurement date.");
    }
    let ms = epoch_ms as u64;
    if format_iso_date_utc(ms) != value[..10] {
        bail!("Invalid measurement date.");
    }
    Ok(ms)
}

/// Parses `wait --timeout` duration (`30m`, `90s`, `2h`) matching `cli/fleet.ts#duration`.
pub fn duration(value: &str) -> Result<u64> {
    if value.len() < 2 {
        bail!("Use a duration such as 30m, 90s or 2h (at most 2147483647 ms).");
    }
    let (num_str, unit) = value.split_at(value.len() - 1);
    let unit_ms: f64 = match unit {
        "s" => 1_000.0,
        "m" => 60_000.0,
        "h" => 3_600_000.0,
        _ => bail!("Use a duration such as 30m, 90s or 2h (at most 2147483647 ms)."),
    };
    if !is_strict_decimal(num_str) {
        bail!("Use a duration such as 30m, 90s or 2h (at most 2147483647 ms).");
    }
    let num: f64 = num_str
        .parse()
        .map_err(|_| anyhow!("Use a duration such as 30m, 90s or 2h (at most 2147483647 ms)."))?;
    let ms = num * unit_ms;
    if !ms.is_finite() || ms < 0.0 || ms > 2_147_483_647.0 {
        bail!("Use a duration such as 30m, 90s or 2h (at most 2147483647 ms).");
    }
    Ok(ms.round() as u64)
}

fn is_strict_decimal(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    match s.split_once('.') {
        Some((int_part, frac_part)) => {
            !int_part.is_empty()
                && !frac_part.is_empty()
                && int_part.bytes().all(|b| b.is_ascii_digit())
                && frac_part.bytes().all(|b| b.is_ascii_digit())
        }
        None => s.bytes().all(|b| b.is_ascii_digit()),
    }
}

/// Parses `run`/`retry` `--timeout` into minutes (`shared/run-diagnostics.ts#parseDurationMinutes`).
pub fn parse_duration_minutes(raw: &str) -> Option<f64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if is_strict_decimal(s) {
        let val: f64 = s.parse().ok()?;
        return (val.is_finite() && val > 0.0).then_some(val);
    }
    let unit_start = s.find(|c: char| !c.is_ascii_digit() && c != '.')?;
    let num_str = &s[..unit_start];
    let unit = s[unit_start..].trim_start();
    if !is_strict_decimal(num_str) || unit.is_empty() || !unit.bytes().all(|b| b.is_ascii_alphabetic())
    {
        return None;
    }
    let val: f64 = num_str.parse().ok()?;
    if !val.is_finite() || val <= 0.0 {
        return None;
    }
    let multiplier = match unit.to_ascii_lowercase().as_str() {
        "s" | "sec" | "secs" | "second" | "seconds" => 1.0 / 60.0,
        "m" | "min" | "mins" | "minute" | "minutes" => 1.0,
        "h" | "hr" | "hrs" | "hour" | "hours" => 60.0,
        "d" | "day" | "days" => 1440.0,
        _ => return None,
    };
    let minutes = val * multiplier;
    (minutes.is_finite() && minutes > 0.0).then_some(minutes)
}

pub(crate) fn parse_nonnegative_integer(value: &str, err_msg: &str) -> Result<u64> {
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        bail!("{err_msg}");
    }
    let n: u64 = value.parse().map_err(|_| anyhow!("{err_msg}"))?;
    if n > 9_007_199_254_740_991 {
        bail!("{err_msg}");
    }
    Ok(n)
}

pub(crate) fn parse_finite_score(value: &str) -> Result<f64> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        bail!("Expected a finite numeric score.");
    }
    let n: f64 = trimmed
        .parse()
        .map_err(|_| anyhow!("Expected a finite numeric score."))?;
    if !n.is_finite() {
        bail!("Expected a finite numeric score.");
    }
    Ok(n)
}

pub(crate) fn parse_review_score(value: &str) -> Result<f64> {
    let n = parse_finite_score(value)?;
    if !(0.0..=10.0).contains(&n) {
        bail!("Review score must be between 0 and 10.");
    }
    Ok(n)
}

fn elapsed(ms: u64) -> String {
    let seconds = ms / 1000;
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    let h = if hours > 0 {
        format!("{hours}h")
    } else {
        String::new()
    };
    let m = if hours > 0 || minutes > 0 {
        format!("{minutes}m")
    } else {
        String::new()
    };
    format!("{h}{m}{}s", seconds % 60)
}

pub(crate) fn task_line(task: &Task, run: Option<&Run>) -> String {
    let mut details = Vec::new();
    if let Some(r) = run {
        if let Some(passed) = r.check_passed {
            details.push(format!("check {}", if passed { "✓" } else { "✗" }));
        }
        if let Some(cat) = r.error_category.as_deref().filter(|s| !s.is_empty()) {
            details.push(format!("error {cat}"));
        }
        if let Some(dur) = r.duration_ms {
            details.push(elapsed(dur));
        }
    }
    if details.is_empty() {
        format!("{}  {}  {}  {}", task.id, task.status, task.agent, task.title)
    } else {
        format!(
            "{}  {}  {}  {}  ({})",
            task.id,
            task.status,
            task.agent,
            task.title,
            details.join(", ")
        )
    }
}

pub fn successful_result(result: &TaskResult) -> bool {
    result
        .run
        .as_ref()
        .is_some_and(protocol::successful_run)
}

pub fn format_result(result: &TaskResult) -> String {
    let task = &result.task;
    let run = result.run.as_ref();
    let mut lines = vec![task_line(task, run)];

    if let Some(r) = run {
        let summary = protocol::model_display_summary(
            r.model.as_deref(),
            r.reported_model.as_deref(),
            &[],
        );
        if summary.mismatch {
            lines.push(format!(
                "model: {} (thật: {})",
                summary.requested.unwrap_or_default(),
                summary.actual.unwrap_or_default()
            ));
        } else if !summary.label.is_empty() {
            lines.push(format!("model: {}", summary.label));
        }
        if let Some(reset) = r.quota_reset_text.as_deref().filter(|s| !s.is_empty()) {
            lines.push(format!("quota reset: {reset}"));
        }
        if let Some(warn) = r.branch_warning.as_deref().filter(|s| !s.is_empty()) {
            lines.push(format!("branch warning: {warn}"));
        }
        if r.wip_committed == Some(true) {
            lines.push("wip: uncommitted changes preserved".to_string());
        }
    }

    if let Some(actual_branch) = task.actual_branch.as_deref().filter(|s| !s.is_empty()) {
        lines.push(format!("actual branch: {actual_branch}"));
    }
    if let Some(final_msg) = run.and_then(|r| r.final_message.as_deref()).filter(|s| !s.is_empty()) {
        lines.push(final_msg.to_string());
    }
    if let Some(diagnostic) = run.and_then(protocol::run_diagnostic) {
        lines.push(format!("{diagnostic}\nfleet log {}", task.id));
    }
    for file in &result.files {
        lines.push(format!("{}  +{} -{}", file.path, file.added, file.removed));
    }

    lines.join("\n")
}

pub(crate) fn print_files(files: &[DiffFile]) {
    for file in files {
        println!("{}  +{} -{}", file.path, file.added, file.removed);
    }
}

pub(crate) fn print_events(events: &[Value]) {
    for stored in events {
        let Some(event) = stored.get("event") else {
            continue;
        };
        let kind = event["kind"].as_str().unwrap_or("");
        match kind {
            "message" | "error" | "raw" => {
                println!("{}", event["text"].as_str().unwrap_or_default());
            }
            "command" => {
                let cmd = event["cmd"].as_str().unwrap_or_default();
                if let Some(out) = event["output"].as_str().filter(|s| !s.is_empty()) {
                    println!("$ {cmd}\n{out}");
                } else {
                    println!("$ {cmd}");
                }
            }
            "file_edit" => {
                println!("{}", event["path"].as_str().unwrap_or_default());
            }
            "status" => {
                let status = event["status"].as_str().unwrap_or_default();
                if let Some(note) = event["note"].as_str().filter(|s| !s.is_empty()) {
                    println!("{status}  {note}");
                } else {
                    println!("{status}");
                }
            }
            "check" => {
                let sym = if event["passed"].as_bool() == Some(true) {
                    "✓"
                } else {
                    "✗"
                };
                let cmd = event["cmd"].as_str().unwrap_or_default();
                let out = event["output"].as_str().unwrap_or_default();
                println!("check {sym}: {cmd}\n{out}");
            }
            "tool" => {
                let name = event["name"].as_str().unwrap_or_default();
                if let Some(detail) = event["detail"].as_str().filter(|s| !s.is_empty()) {
                    println!("{name}  {detail}");
                } else {
                    println!("{name}");
                }
            }
            "session" => {
                println!("session {}", event["id"].as_str().unwrap_or_default());
            }
            "usage" => {
                println!("{}", serde_json::to_string(event).unwrap_or_default());
            }
            "model" => {
                let model = event["model"].as_str().unwrap_or_default();
                if let Some(provider) = event["provider"].as_str().filter(|s| !s.is_empty()) {
                    println!("model {model} ({provider})");
                } else {
                    println!("model {model}");
                }
            }
            "warning" => {
                println!("[warning] {}", event["text"].as_str().unwrap_or_default());
            }
            _ => {}
        }
    }
    let _ = io::stdout().flush();
}

pub(crate) fn format_review_line(r: &Value) -> String {
    let id = r["id"].as_str().unwrap_or_default();
    let task_id = r["taskId"].as_str().unwrap_or_default();
    let model = r["model"].as_str().filter(|s| !s.is_empty()).unwrap_or("unknown");
    let verdict = r["verdict"].as_str().unwrap_or_default();
    let score = format_json_number_opt(r.get("score"));
    let defects = format_json_number_opt(r.get("defects"));
    let note_suffix = match r["note"].as_str().filter(|s| !s.is_empty()) {
        Some(n) => format!("  {n}"),
        None => String::new(),
    };
    format!("{id}  {task_id}  {model}  {verdict}  score {score}/10  defects {defects}{note_suffix}")
}

pub(crate) fn format_bench_line(r: &Value) -> String {
    let id = r["id"].as_str().unwrap_or_default();
    let model = r["model"].as_str().unwrap_or_default();
    let benchmark = r["benchmark"].as_str().unwrap_or_default();
    let score = format_json_number_opt(r.get("score"));
    let scale = r["scale"].as_str().unwrap_or("");
    let source = r["source"].as_str().unwrap_or_default();
    let date = r["measuredAt"]
        .as_u64()
        .map(format_iso_date_utc)
        .or_else(|| {
            r["measuredAt"]
                .as_f64()
                .filter(|f| f.is_finite() && *f >= 0.0)
                .map(|f| format_iso_date_utc(f as u64))
        })
        .unwrap_or_default();
    let url_suffix = match r["url"].as_str().filter(|s| !s.is_empty()) {
        Some(u) => format!("  {u}"),
        None => String::new(),
    };
    format!("{id}  {model}  {benchmark}  {score} {scale}  {source}  {date}{url_suffix}")
}

pub(crate) fn format_db_check(result: &DbCheckResult) -> String {
    if result.ok {
        "database ok".to_string()
    } else {
        let mut lines = vec!["database damaged:".to_string()];
        lines.extend(result.errors.iter().cloned());
        lines.join("\n")
    }
}

pub(crate) fn format_db_repair_lines(result: &DbRepairResult) -> Vec<String> {
    let mut lines = vec![format!("backup: {}", result.backup_path)];
    if result.ok {
        lines.push("repair ok".to_string());
    } else {
        lines.push("repair failed:".to_string());
        lines.extend(result.errors.iter().cloned());
    }
    for (table, count) in &result.row_counts {
        lines.push(format!("{table}: {count}"));
    }
    lines
}

pub(crate) fn format_profile_import_lines(res: &ProfileImportResult) -> Vec<String> {
    let mut lines = Vec::new();
    let mode = if res.dry_run { "dry-run" } else { "import" };
    lines.push(format!(
        "profile {mode}: {} ({} -> {})",
        if res.ok { "ok" } else { "failed" },
        res.src_dir,
        res.dst_dir
    ));
    if let Some(ref bdir) = res.backup_dir {
        lines.push(format!("backup: {bdir}"));
    }
    if let Some(ref mpath) = res.manifest_path {
        lines.push(format!("manifest: {mpath}"));
    }
    if let Some(ref m) = res.manifest {
        lines.push(format!(
            "counts: plans={}, tasks={}, runs={}, reviews={}, bench={}, logs={}, briefs={}",
            m.counts_dst.plans,
            m.counts_dst.tasks,
            m.counts_dst.runs,
            m.counts_dst.reviews,
            m.counts_dst.bench_scores,
            m.counts_dst.log_files,
            m.counts_dst.brief_files
        ));
        lines.push(format!(
            "user_version: {}  interrupted: {} tasks, {} runs",
            m.db_user_version,
            m.interrupted_task_ids.len(),
            m.interrupted_run_ids.len()
        ));
    }
    for w in &res.warnings {
        lines.push(format!("[warning] {w}"));
    }
    for e in &res.errors {
        lines.push(format!("[error] {e}"));
    }
    lines
}

pub(crate) fn format_profile_backup_lines(res: &ProfileBackupResult) -> Vec<String> {
    let mut lines = vec![format!(
        "profile backup: {} ({})",
        if res.ok { "ok" } else { "failed" },
        res.backup_dir
    )];
    if let Some(ref db_path) = res.db_backup_path {
        lines.push(format!("db: {db_path}"));
    }
    for w in &res.warnings {
        lines.push(format!("[warning] {w}"));
    }
    for e in &res.errors {
        lines.push(format!("[error] {e}"));
    }
    lines
}

pub(crate) fn format_profile_verify_lines(res: &ProfileVerifyResult) -> Vec<String> {
    let mut lines = vec![format!(
        "profile verify: {} ({})",
        if res.ok { "ok" } else { "failed" },
        res.profile_dir
    )];
    lines.push(format!(
        "db: exists={}, integrity={}, user_version={}, downgrade2.7.45={}",
        res.db_exists,
        res.db_integrity_ok,
        res.user_version.map_or_else(|| "none".into(), |v| v.to_string()),
        res.downgrade_compatible
    ));
    for w in &res.warnings {
        lines.push(format!("[warning] {w}"));
    }
    for e in &res.errors {
        lines.push(format!("[error] {e}"));
    }
    lines
}

pub(crate) fn format_profile_rollback_lines(res: &ProfileRollbackResult) -> Vec<String> {
    let mode = if res.dry_run { "dry-run" } else { "rollback" };
    let mut lines = vec![format!(
        "profile {mode}: {} (dst={}, restored={})",
        if res.ok { "ok" } else { "failed" },
        res.dst_dir,
        res.restored_dst
    )];
    if let Some(ref from) = res.restored_from {
        lines.push(format!("restoredFrom: {from}"));
    }
    lines.push(format!(
        "source: integrity={}, user_version={}, readyFor2.7.45={}",
        res.src_integrity_ok,
        res.src_user_version.map_or_else(|| "none".into(), |v| v.to_string()),
        res.src_ready_for_legacy
    ));
    for w in &res.warnings {
        lines.push(format!("[warning] {w}"));
    }
    for e in &res.errors {
        lines.push(format!("[error] {e}"));
    }
    lines
}
