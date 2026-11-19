//! Shared pure view-model helpers, formatters, hardware/stats summaries, and plan/session utilities.
#![allow(dead_code)]

use crate::backend::Backend;
use crate::bus::FleetCache;
use agent_fleet_core::protocol::{
    AgentStats, ObservabilitySnapshot, Plan, Run, Task, TaskFileCount, TaskUsageSummary,
    successful_run,
};
use std::time::{SystemTime, UNIX_EPOCH};

pub const DEFAULT_VND_RATE: f64 = 25_500.0;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalDateTime {
    pub year: u16,
    pub month: u16,
    pub day: u16,
    pub dow: u16, // 0 = Sunday .. 6 = Saturday
    pub hour: u16,
    pub minute: u16,
    pub second: u16,
}

#[cfg(windows)]
pub fn local_datetime_from_ms(epoch_ms: u64) -> Option<LocalDateTime> {
    use std::ffi::c_void;
    #[repr(C)]
    #[allow(non_snake_case)]
    struct SystemTimeWin {
        wYear: u16,
        wMonth: u16,
        wDayOfWeek: u16,
        wDay: u16,
        wHour: u16,
        wMinute: u16,
        wSecond: u16,
        wMilliseconds: u16,
    }
    #[repr(C)]
    #[allow(non_snake_case)]
    struct FileTime {
        dwLowDateTime: u32,
        dwHighDateTime: u32,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn FileTimeToSystemTime(ft: *const FileTime, st: *mut SystemTimeWin) -> i32;
        fn SystemTimeToTzSpecificLocalTime(
            tz: *const c_void,
            utc: *const SystemTimeWin,
            local: *mut SystemTimeWin,
        ) -> i32;
    }
    let ticks = (epoch_ms / 1000)
        .saturating_add(11_644_473_600)
        .saturating_mul(10_000_000)
        .saturating_add((epoch_ms % 1000).saturating_mul(10_000));
    let ft = FileTime {
        dwLowDateTime: (ticks & 0xffff_ffff) as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut utc = SystemTimeWin {
        wYear: 0,
        wMonth: 0,
        wDayOfWeek: 0,
        wDay: 0,
        wHour: 0,
        wMinute: 0,
        wSecond: 0,
        wMilliseconds: 0,
    };
    let mut local = SystemTimeWin {
        wYear: 0,
        wMonth: 0,
        wDayOfWeek: 0,
        wDay: 0,
        wHour: 0,
        wMinute: 0,
        wSecond: 0,
        wMilliseconds: 0,
    };
    unsafe {
        if FileTimeToSystemTime(&ft, &mut utc) != 0 {
            let st = if SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) != 0 {
                &local
            } else {
                &utc
            };
            return Some(LocalDateTime {
                year: st.wYear,
                month: st.wMonth,
                day: st.wDay,
                dow: st.wDayOfWeek,
                hour: st.wHour,
                minute: st.wMinute,
                second: st.wSecond,
            });
        }
    }
    None
}

#[cfg(not(windows))]
pub fn local_datetime_from_ms(epoch_ms: u64) -> Option<LocalDateTime> {
    let total_secs = epoch_ms / 1000;
    let secs = total_secs % 86_400;
    let z = (total_secs / 86_400) as i64 + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = (y + if m <= 2 { 1 } else { 0 }) as u16;
    let dow = (((total_secs / 86_400) + 4) % 7) as u16;
    Some(LocalDateTime {
        year,
        month: m as u16,
        day: d as u16,
        dow,
        hour: (secs / 3600) as u16,
        minute: ((secs % 3600) / 60) as u16,
        second: (secs % 60) as u16,
    })
}

pub fn noon_anchor_ms(now_ms: u64) -> u64 {
    match local_datetime_from_ms(now_ms) {
        Some(dt) => {
            let secs_into_day =
                (dt.hour as u64) * 3600 + (dt.minute as u64) * 60 + (dt.second as u64);
            now_ms
                .saturating_sub(secs_into_day * 1000)
                .saturating_add(12 * 3600 * 1000)
        }
        None => now_ms,
    }
}

pub fn format_clock_ms(epoch_ms: u64) -> String {
    if epoch_ms == 0 {
        return "—".into();
    }
    match local_datetime_from_ms(epoch_ms) {
        Some(dt) => format!("{:02}:{:02}:{:02}", dt.hour, dt.minute, dt.second),
        None => "—".into(),
    }
}

pub fn format_hm_ms(epoch_ms: u64) -> String {
    if epoch_ms == 0 {
        return String::new();
    }
    match local_datetime_from_ms(epoch_ms) {
        Some(dt) => format!("{:02}:{:02}", dt.hour, dt.minute),
        None => String::new(),
    }
}

pub fn day_of_week_ymd(year: i32, month: i32, day: i32) -> u16 {
    const T: [i32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let mut y = year;
    if month < 3 {
        y -= 1;
    }
    let m_idx = (month - 1).clamp(0, 11) as usize;
    ((y + y / 4 - y / 100 + y / 400 + T[m_idx] + day).rem_euclid(7)) as u16
}

pub fn weekday_label_for_dow(dow: u16, english: bool) -> &'static str {
    const EN: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const VI: [&str; 7] = ["CN", "T2", "T3", "T4", "T5", "T6", "T7"];
    let idx = (dow as usize) % 7;
    if english { EN[idx] } else { VI[idx] }
}

pub fn day_key_labels(day_key: &str, english: bool) -> (String, String) {
    let mut parts = day_key.split('-');
    if let (Some(y_s), Some(m_s), Some(d_s)) = (parts.next(), parts.next(), parts.next())
        && let (Ok(y), Ok(m), Ok(d)) = (
            y_s.parse::<i32>(),
            m_s.parse::<i32>(),
            d_s.get(..2).unwrap_or(d_s).parse::<i32>(),
        )
    {
        let dow = day_of_week_ymd(y, m, d);
        return (
            weekday_label_for_dow(dow, english).to_string(),
            format!("{d:02}/{m:02}"),
        );
    }
    (String::new(), day_key.to_string())
}

pub fn format_decimal(value: f64) -> String {
    if !value.is_finite() {
        return "—".into();
    }
    if value == 0.0 {
        return "0".into();
    }
    if value.fract().abs() < 1e-9 && value.abs() <= 9_007_199_254_740_991.0 {
        return format!("{}", value.round() as i64);
    }
    let s = format!("{value:.4}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

pub fn format_opt_token_compact(tokens: Option<u64>) -> String {
    let Some(t) = tokens else {
        return "—".into();
    };
    if t >= 1_000_000_000 {
        format!("{:.2}B", t as f64 / 1_000_000_000.0)
    } else if t >= 1_000_000 {
        format!("{:.2}M", t as f64 / 1_000_000.0)
    } else if t >= 1_000 {
        format!("{:.1}k", t as f64 / 1_000.0)
    } else {
        format!("{t}")
    }
}

pub fn format_usd(usd: Option<f64>) -> String {
    let Some(v) = usd.filter(|v| v.is_finite()) else {
        return "—".into();
    };
    if v == 0.0 {
        return "$0.00".into();
    }
    if v > 0.0 && v < 0.0001 {
        return "<$0.0001".into();
    }
    if v.abs() < 0.01 {
        return format!("${v:.4}");
    }
    format!("${v:.2}")
}

fn group_thousands_dot(rounded: i64) -> String {
    let neg = rounded < 0;
    let digits = rounded.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + 1);
    for (idx, ch) in digits.chars().rev().enumerate() {
        if idx > 0 && idx % 3 == 0 {
            out.push('.');
        }
        out.push(ch);
    }
    if neg {
        out.push('-');
    }
    out.chars().rev().collect()
}

/// Parses user-entered FX rate (`25500` or `25.500`). Rejects non-positive / invalid input.
pub fn parse_vnd_rate(input: &str) -> Option<f64> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let grouped_dots = trimmed.contains('.')
        && trimmed.split('.').enumerate().all(|(i, part)| {
            !part.is_empty()
                && part.bytes().all(|b| b.is_ascii_digit())
                && (i == 0 || part.len() == 3)
                && (i > 0 || part.len() <= 3)
        });
    let normalized = if grouped_dots {
        trimmed.replace('.', "")
    } else {
        trimmed.replace([',', ' ', '\u{00a0}'], "")
    };
    normalized
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v > 0.0)
}

pub fn format_vnd(usd: Option<f64>, rate: Option<f64>) -> String {
    let Some(usd) = usd.filter(|v| v.is_finite()) else {
        return "—".into();
    };
    let Some(rate) = rate.filter(|r| r.is_finite() && *r > 0.0) else {
        return "—".into();
    };
    if usd == 0.0 {
        return "0 ₫".into();
    }
    let raw = usd * rate;
    if raw > 0.0 && raw < 1.0 {
        return "<1 ₫".into();
    }
    format!("{} ₫", group_thousands_dot(raw.round() as i64))
}

pub fn format_bytes(bytes: Option<u64>) -> String {
    let Some(b) = bytes else {
        return "—".into();
    };
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    if (b as f64) >= GIB {
        format!("{:.2} GB", b as f64 / GIB)
    } else if (b as f64) >= MIB {
        format!("{:.1} MB", b as f64 / MIB)
    } else if (b as f64) >= KIB {
        format!("{:.0} KB", b as f64 / KIB)
    } else {
        format!("{b} B")
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SidebarHardwareSummary {
    pub cpu_label: String,
    pub cpu_pct: f32,
    pub ram_label: String,
    pub ram_sub_label: String,
    pub ram_breakdown: String,
    pub ram_pct: f32,
    pub gpu_label: String,
    pub gpu_pct: f32,
}

pub type SidebarHardwareView = SidebarHardwareSummary;

pub fn build_sidebar_hardware(obs: Option<&ObservabilitySnapshot>) -> SidebarHardwareSummary {
    let Some(obs) = obs else {
        return SidebarHardwareSummary {
            cpu_label: "—".into(),
            cpu_pct: 0.0,
            ram_label: "—".into(),
            ram_sub_label: String::new(),
            ram_breakdown: String::new(),
            ram_pct: 0.0,
            gpu_label: "—".into(),
            gpu_pct: 0.0,
        };
    };
    let cpu_raw = obs
        .resource
        .cpu_percent
        .filter(|v| v.is_finite() && *v >= 0.0);
    let cpu_label = cpu_raw
        .map(|v| format!("{v:.1}%"))
        .unwrap_or_else(|| "—".into());
    let cpu_pct = cpu_raw
        .map(|v| (v / 100.0).clamp(0.0, 1.0) as f32)
        .unwrap_or(0.0);

    let (ram_label, ram_sub_label, ram_pct) = if obs.system.total_memory_bytes > 0 {
        let ratio = (obs.system.used_memory_bytes as f64 / obs.system.total_memory_bytes as f64)
            .clamp(0.0, 1.0);
        let pct_label = format!("{:.0}%", ratio * 100.0);
        let sub_label = format!(
            "{} / {}",
            format_bytes(Some(obs.system.used_memory_bytes)),
            format_bytes(Some(obs.system.total_memory_bytes))
        );
        (pct_label, sub_label, ratio as f32)
    } else {
        ("—".into(), String::new(), 0.0)
    };
    let ram_breakdown = format!(
        "App {} · Agent {}",
        format_bytes(obs.resource.app_memory_bytes),
        format_bytes(obs.resource.agent_memory_bytes),
    );

    let (gpu_label, gpu_pct) = match obs.resource.gpu.as_ref() {
        Some(g) => {
            let util = g
                .utilization_percent
                .filter(|v| v.is_finite() && *v >= 0.0);
            let label = util
                .map(|v| format!("{v:.0}%"))
                .unwrap_or_else(|| {
                    if g.name.trim().is_empty() {
                        "—".into()
                    } else {
                        g.name.clone()
                    }
                });
            let pct = util
                .map(|v| (v / 100.0).clamp(0.0, 1.0) as f32)
                .unwrap_or(0.0);
            (label, pct)
        }
        None => ("—".into(), 0.0),
    };

    SidebarHardwareSummary {
        cpu_label,
        cpu_pct,
        ram_label,
        ram_sub_label,
        ram_breakdown,
        ram_pct,
        gpu_label,
        gpu_pct,
    }
}

pub fn compute_stats_from_cache(cache: &FleetCache, since_ms: Option<u64>) -> Vec<AgentStats> {
    let runs: Vec<Run> = cache.runs_by_task.values().flatten().cloned().collect();
    agent_fleet_core::core::observability::compute_stats(
        &cache.tasks,
        &runs,
        &cache.plans,
        None,
        since_ms,
    )
}

pub fn current_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub fn is_http_404(err_msg: &str) -> bool {
    err_msg.contains("HTTP 404")
}

pub fn fetch_stats(client: &Backend, since_days: u64) -> std::result::Result<Vec<AgentStats>, String> {
    let path = format!("/api/stats?sinceDays={since_days}");
    let val = client
        .request(reqwest::Method::GET, &path, None)
        .map_err(|e| format!("{e:#}"))?;
    serde_json::from_value(val).map_err(|e| format!("Thống kê agent không hợp lệ: {e:#}"))
}

pub fn format_total_jobs_label(shown: usize, total: usize, english: bool) -> String {
    let unit = if english {
        if total == 1 && shown == 1 { "job" } else { "jobs" }
    } else {
        "việc"
    };
    if shown == total {
        format!("{shown} {unit}")
    } else {
        format!("{shown}/{total} {unit}")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReconciledPlanSelection {
    pub all_plans_selected: bool,
    pub selected_plan_id: Option<String>,
    pub selected_plan_idx: i32,
}

pub fn initial_plan_selection(saved_plan_id: Option<String>) -> (Option<String>, bool) {
    let selected = saved_plan_id
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty());
    let all_plans = selected.is_none();
    (selected, all_plans)
}

pub fn reconcile_plan_selection(
    plans: &[Plan],
    all_plans_selected: bool,
    selected_plan_id: Option<&str>,
) -> ReconciledPlanSelection {
    let normalized_id = selected_plan_id
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_owned);
    if plans.is_empty() {
        return ReconciledPlanSelection {
            all_plans_selected,
            selected_plan_id: normalized_id,
            selected_plan_idx: -1,
        };
    }
    if all_plans_selected {
        return ReconciledPlanSelection {
            all_plans_selected: true,
            selected_plan_id: None,
            selected_plan_idx: -1,
        };
    }
    let found_idx = normalized_id
        .as_deref()
        .and_then(|pid| plans.iter().position(|p| p.id == pid));
    match found_idx {
        Some(idx) => ReconciledPlanSelection {
            all_plans_selected: false,
            selected_plan_id: Some(plans[idx].id.clone()),
            selected_plan_idx: idx as i32,
        },
        None => ReconciledPlanSelection {
            all_plans_selected: true,
            selected_plan_id: None,
            selected_plan_idx: -1,
        },
    }
}

pub fn parse_connected_terminal_cwd(status: &str) -> Option<&str> {
    let rest = status.strip_prefix("Đã kết nối · ")?;
    let (_, cwd) = rest.split_once(" · ")?;
    let trimmed = cwd.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_fleet_core::protocol::{
        GpuSample, ObservabilityAppInfo, ResourceSample, SystemInfo, UsageCoverage,
        UsageResourceSummary, UsageSummary,
    };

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
        assert_eq!(status_meta("failed", false).glyph, "×");
    }

    #[test]
    fn outcome_meta_covers_pass_errors_and_review() {
        let task = sample_task("t-1", "p-1", "review", "Test");
        let passed = sample_run("r-1", "done", Some(true));
        assert_eq!(outcome_meta(&task, Some(&passed), true), ("Check passed".into(), "ok"));
        assert_eq!(outcome_meta(&task, Some(&passed), false), ("Check đạt".into(), "ok"));

        let mut check_err = sample_run("r-2", "failed", Some(false));
        check_err.error_category = Some("check".into());
        assert_eq!(outcome_meta(&task, Some(&check_err), true), ("Check failed".into(), "bad"));

        assert_eq!(outcome_meta(&task, None, true), ("Awaiting review".into(), "warn"));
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
    fn format_duration_files_vnd_usd_and_decimal_helpers() {
        let task = sample_task("t-1", "p-1", "done", "Task");
        let run = sample_run("r-1", "done", Some(true));
        assert_eq!(format_duration_label(&task, Some(&run)), "1s");
        assert_eq!(format_duration_label(&task, None), "—");
        assert_eq!(format_duration_ms(750), "750ms");
        assert_eq!(format_duration_ms(125_000), "2m 05s");

        let fc = TaskFileCount {
            files: 1,
            binary: 0,
            added: 12,
            removed: 3,
            at: 100,
            source: "git".into(),
        };
        assert_eq!(format_files_label(&task, Some(&fc), true), "1 file (+12/-3)");
        assert_eq!(format_files_label(&task, Some(&fc), false), "1 tệp (+12/-3)");
        assert_eq!(format_files_label(&task, None, true), "—");

        assert_eq!(format_decimal(0.0), "0");
        assert_eq!(format_decimal(2.5), "2.5");
        assert_eq!(format_decimal(f64::NAN), "—");

        assert_eq!(parse_vnd_rate("25500"), Some(25_500.0));
        assert_eq!(parse_vnd_rate("25.500"), Some(25_500.0));
        assert_eq!(parse_vnd_rate("0"), None);
        assert_eq!(parse_vnd_rate("-100"), None);
        assert_eq!(parse_vnd_rate("abc"), None);
        assert_eq!(format_vnd(None, Some(25_500.0)), "—");
        assert_eq!(format_vnd(Some(0.0), Some(25_500.0)), "0 ₫");
        assert_eq!(format_vnd(Some(2.0), Some(25_500.0)), "51.000 ₫");
        assert_eq!(format_vnd(Some(2.0), None), "—");
        assert_eq!(format_usd(None), "—");
        assert_eq!(format_usd(Some(0.0)), "$0.00");
        assert_eq!(format_clock_ms(0), "—");
    }

    #[test]
    fn metadata_tracker_drops_stale_generations() {
        let mut tracker = MetadataRequestTracker::default();
        let g1 = tracker.begin("codex", Some("gpt-5.4"));
        let g2 = tracker.begin("opencode", Some("deepseek-chat"));
        assert!(!tracker.accepts(g1, "codex"));
        assert!(tracker.accepts(g2, "opencode"));
        assert!(tracker.accepts_reasoning(g2, "opencode", Some("deepseek-chat")));
        assert!(!tracker.accepts_reasoning(g2, "opencode", Some("other")));
        assert_eq!(tracker.current_generation(), g2);
    }

    #[test]
    fn sidebar_hardware_handles_sampled_zero_and_missing() {
        let obs = ObservabilitySnapshot {
            sampled_at: 1_794_700_600_000,
            app: ObservabilityAppInfo {
                version: "0.6.3".into(),
                platform: "win32".into(),
                node_version: "rust-core".into(),
                uptime_ms: 1000,
                desktop: true,
            },
            resource: ResourceSample {
                sampled_at: 1_794_700_600_000,
                scope: "desktop".into(),
                cpu_percent: Some(6.4),
                memory_bytes: 128 * 1024 * 1024,
                private_memory_bytes: None,
                app_memory_bytes: None,
                agent_memory_bytes: None,
                top_processes: None,
                peak_memory_bytes: 128 * 1024 * 1024,
                cpu_time_ms: 100.0,
                process_count: 1,
                gpu: Some(GpuSample {
                    name: "Software".into(),
                    utilization_percent: Some(2.0),
                    memory_bytes: None,
                    scope: None,
                }),
            },
            history: vec![],
            system: SystemInfo {
                total_memory_bytes: 32 * 1024 * 1024 * 1024,
                used_memory_bytes: 14 * 1024 * 1024 * 1024,
                logical_cpu_count: 16,
            },
            usage: UsageSummary {
                plan_id: None,
                task_count: 0,
                run_count: 0,
                completed_runs: 0,
                input_tokens: None,
                output_tokens: None,
                cost_usd: None,
                credits: None,
                reported_credits: None,
                coverage: UsageCoverage::default(),
                resources: UsageResourceSummary::default(),
            },
            plans: vec![],
            runs: vec![],
            active_jobs: vec![],
            usage_by_tool: vec![],
            usage_by_model: vec![],
            notes: vec![],
        };
        let hw = build_sidebar_hardware(Some(&obs));
        assert_eq!(hw.cpu_label, "6.4%");
        assert_eq!(hw.gpu_label, "2%");
        assert!(hw.ram_pct > 0.4 && hw.ram_pct < 0.5);
        assert!(hw.ram_sub_label.contains("32"));
        assert_eq!(hw.ram_breakdown, "App — · Agent —");

        let mut split_obs = obs.clone();
        split_obs.resource.app_memory_bytes = Some(118 * 1024 * 1024);
        split_obs.resource.agent_memory_bytes = Some(146 * 1024 * 1024);
        let hw_split = build_sidebar_hardware(Some(&split_obs));
        assert_eq!(hw_split.ram_breakdown, "App 118.0 MB · Agent 146.0 MB");

        let mut zero_obs = obs.clone();
        zero_obs.resource.cpu_percent = Some(0.0);
        zero_obs.resource.gpu = None;
        let hw_zero = build_sidebar_hardware(Some(&zero_obs));
        assert_eq!(hw_zero.cpu_label, "0.0%");
        assert_eq!(hw_zero.gpu_label, "—");

        let hw_none = build_sidebar_hardware(None);
        assert_eq!(hw_none.cpu_label, "—");
        assert_eq!(hw_none.ram_label, "—");
        assert_eq!(hw_none.ram_breakdown, "");
        assert_eq!(hw_none.gpu_label, "—");
    }

    #[test]
    fn compute_stats_from_cache_aggregates_runs() {
        let mut cache = FleetCache::default();
        cache.tasks.push(sample_task("t-1", "p-1", "done", "Task 1"));
        cache.runs_by_task.insert("t-1".into(), vec![sample_run("r-1", "done", Some(true))]);
        let stats = compute_stats_from_cache(&cache, None);
        let codex = stats.iter().find(|s| s.agent == "codex").expect("codex stats");
        assert_eq!(codex.runs, 1);
    }

    #[test]
    fn format_total_jobs_label_formats_counts_and_languages() {
        assert_eq!(format_total_jobs_label(1, 1, true), "1 job");
        assert_eq!(format_total_jobs_label(5, 5, true), "5 jobs");
        assert_eq!(format_total_jobs_label(2, 5, true), "2/5 jobs");
        assert_eq!(format_total_jobs_label(1, 1, false), "1 việc");
        assert_eq!(format_total_jobs_label(2, 5, false), "2/5 việc");
    }

    #[test]
    fn parse_connected_terminal_cwd_extracts_path() {
        assert_eq!(
            parse_connected_terminal_cwd("Đã kết nối · codex · C:\\TOOL\\repo"),
            Some("C:\\TOOL\\repo")
        );
        assert_eq!(parse_connected_terminal_cwd("Đã kết nối · codex ·   "), None);
        assert_eq!(parse_connected_terminal_cwd("Demo terminal"), None);
    }

    #[test]
    fn default_plan_selection_defaults_to_all_plans_and_falls_back_when_missing() {
        let plans = vec![
            Plan {
                id: "plan-empty".into(),
                name: "Test nhanh 4 agent".into(),
                slug: "test-nhanh".into(),
                repo_path: "C:/repo".into(),
                base_branch: "main".into(),
                created_at: 1,
                deps_mode: None,
            },
            Plan {
                id: "plan-main".into(),
                name: "CINEVA landing page".into(),
                slug: "cineva".into(),
                repo_path: "C:/repo".into(),
                base_branch: "main".into(),
                created_at: 2,
                deps_mode: None,
            },
        ];

        assert_eq!(initial_plan_selection(None), (None, true));
        assert_eq!(initial_plan_selection(Some("   ".into())), (None, true));
        let (init_id, init_all) = initial_plan_selection(None);
        assert_eq!(
            reconcile_plan_selection(&plans, init_all, init_id.as_deref()),
            ReconciledPlanSelection {
                all_plans_selected: true,
                selected_plan_id: None,
                selected_plan_idx: -1,
            }
        );

        let (saved_id, saved_all) = initial_plan_selection(Some("plan-main".into()));
        assert!(!saved_all);
        let pre_sync = reconcile_plan_selection(&[], saved_all, saved_id.as_deref());
        assert_eq!(pre_sync.selected_plan_idx, -1);
        assert!(!pre_sync.all_plans_selected);
        assert_eq!(pre_sync.selected_plan_id.as_deref(), Some("plan-main"));
        assert_eq!(
            reconcile_plan_selection(
                &plans,
                pre_sync.all_plans_selected,
                pre_sync.selected_plan_id.as_deref()
            ),
            ReconciledPlanSelection {
                all_plans_selected: false,
                selected_plan_id: Some("plan-main".into()),
                selected_plan_idx: 1,
            }
        );

        assert_eq!(
            reconcile_plan_selection(&plans, false, Some("deleted-plan")),
            ReconciledPlanSelection {
                all_plans_selected: true,
                selected_plan_id: None,
                selected_plan_idx: -1,
            }
        );
    }

    #[test]
    fn is_http_404_detects_404_status() {
        assert!(is_http_404("HTTP 404 Not Found"));
        assert!(!is_http_404("HTTP 500 Internal Server Error"));
    }
}
