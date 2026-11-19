//! Dashboard page view-model builders, state rendering, async fetch, and Slint callback wiring.

use crate::app_state::{AppController, UiEvent};
use crate::backend::Backend;
use crate::bus::{BusCommand, FleetCache};
use crate::pages::common::{
    compute_stats_from_cache, day_key_labels, fetch_stats, format_clock_ms, format_decimal,
    format_duration_label, format_duration_ms, format_hm_ms, format_opt_token_compact,
    format_usd, noon_anchor_ms, status_meta,
};
use agent_fleet_core::protocol::{
    AgentStats, DashboardCheck, DashboardQuotaWindow, DashboardSnapshot, DashboardTool, ModelOffer,
    Task, UsageReport, UsageReportDailyRow, UsageReportTokens,
};
use fleet_slint_ui::{
    AgentPerfRow, App, AttentionItem, DailyTokenBarRow, DashboardJobItem,
    DashboardState, DashboardToolRow, JobsState, QuotaGaugeItem, QuotaMatrixRow, ShellState,
    ThemeTokens, ToolModelOfferRow, ToolProbeRow,
};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::collections::{HashMap, HashSet};
use std::{cell::RefCell, rc::Rc};

/// Short human-readable badge label for an agent CLI identifier.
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DashboardKpis {
    pub today_tasks_label: String,
    pub today_runs_label: String,
    pub today_detail_label: String,
    pub active_jobs_label: String,
    pub active_jobs_detail: String,
    pub needs_attention_label: String,
    pub needs_attention_detail: String,
    pub needs_attention_tone: &'static str,
    pub checked_at_label: String,
}

fn tool_health_tone(tool: &DashboardTool) -> &'static str {
    let Some(check) = tool.last_check.as_ref() else {
        return if tool.installed { "plain" } else { "bad" };
    };
    if check.status == "error" || check.status == "unavailable" || !tool.installed {
        return "bad";
    }
    if check.status != "ready" {
        return "warn";
    }
    let low_quota = check
        .quota_windows
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .any(|w| w.remaining_pct.is_some_and(|p| p < 25.0));
    let exhausted_pool = check
        .key_pools
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .any(|p| p.exhausted > 0 || p.remaining_pct.is_some_and(|r| r < 25.0));
    if low_quota || exhausted_pool {
        "warn"
    } else {
        "ok"
    }
}

pub(crate) fn latest_checked_at_label(snapshot: Option<&DashboardSnapshot>) -> String {
    snapshot
        .and_then(|s| {
            s.tools
                .iter()
                .filter_map(|t| t.last_check.as_ref().map(|c| c.checked_at))
                .max()
        })
        .map(format_clock_ms)
        .unwrap_or_default()
}

/// Computes headline KPI tile strings and health tones for the dashboard summary.
pub fn build_dashboard_kpis(
    cache: &FleetCache,
    snapshot: Option<&DashboardSnapshot>,
    now_ms: u64,
    english: bool,
) -> DashboardKpis {
    let today_day = agent_fleet_core::core::local_day_from_ms(now_ms);
    let today_tasks: Vec<&Task> = cache
        .tasks
        .iter()
        .filter(|t| {
            t.created_at > 0 && agent_fleet_core::core::local_day_from_ms(t.created_at) == today_day
        })
        .collect();
    let today_runs = cache
        .runs_by_task
        .values()
        .flatten()
        .filter(|r| {
            r.started_at
                .is_some_and(|ts| agent_fleet_core::core::local_day_from_ms(ts) == today_day)
        })
        .count();

    let running_today = today_tasks
        .iter()
        .filter(|t| matches!(t.status.as_str(), "running" | "taken_over"))
        .count();
    let review_today = today_tasks.iter().filter(|t| t.status == "review").count();
    let done_today = today_tasks
        .iter()
        .filter(|t| matches!(t.status.as_str(), "done" | "merged"))
        .count();
    let failed_today = today_tasks
        .iter()
        .filter(|t| matches!(t.status.as_str(), "failed" | "timeout"))
        .count();

    let mut today_parts = Vec::new();
    if running_today > 0 {
        today_parts.push(format!(
            "{running_today} {}",
            if english { "running" } else { "đang chạy" }
        ));
    }
    if review_today > 0 {
        today_parts.push(format!(
            "{review_today} {}",
            if english { "review" } else { "chờ duyệt" }
        ));
    }
    if done_today > 0 {
        today_parts.push(format!(
            "{done_today} {}",
            if english { "done" } else { "xong" }
        ));
    }
    if failed_today > 0 {
        today_parts.push(format!(
            "{failed_today} {}",
            if english { "failed" } else { "lỗi" }
        ));
    }
    let today_detail_label = if today_tasks.is_empty() {
        if english {
            "No jobs today yet"
        } else {
            "Chưa có việc nào hôm nay"
        }
        .into()
    } else {
        today_parts.join(" · ")
    };

    let active_running = cache
        .tasks
        .iter()
        .filter(|t| matches!(t.status.as_str(), "running" | "taken_over"))
        .count();
    let active_queued = cache.tasks.iter().filter(|t| t.status == "queued").count();
    let active_total = active_running + active_queued;
    let active_jobs_detail = if active_total == 0 {
        if english {
            "Idle — no running or queued jobs"
        } else {
            "Rảnh — chưa có việc đang chạy"
        }
        .into()
    } else {
        format!(
            "{active_running} {} · {active_queued} {}",
            if english { "running" } else { "đang chạy" },
            if english { "queued" } else { "đang chờ" }
        )
    };

    let failed_tasks = cache
        .tasks
        .iter()
        .filter(|t| matches!(t.status.as_str(), "failed" | "timeout" | "quota"))
        .count();
    let review_tasks = cache.tasks.iter().filter(|t| t.status == "review").count();
    let tool_warns = snapshot
        .map(|s| {
            s.tools
                .iter()
                .filter(|t| matches!(tool_health_tone(t), "warn" | "bad"))
                .count()
        })
        .unwrap_or(0);
    let has_bad_tool =
        snapshot.is_some_and(|s| s.tools.iter().any(|t| tool_health_tone(t) == "bad"));

    let attention_total = failed_tasks + review_tasks + tool_warns;
    let needs_attention_tone = if attention_total == 0 {
        "ok"
    } else if failed_tasks > 0 || has_bad_tool {
        "bad"
    } else {
        "warn"
    };
    let mut attn_parts = Vec::new();
    if failed_tasks > 0 {
        attn_parts.push(format!(
            "{failed_tasks} {}",
            if english { "failed/quota" } else { "lỗi/quota" }
        ));
    }
    if review_tasks > 0 {
        attn_parts.push(format!(
            "{review_tasks} {}",
            if english { "awaiting review" } else { "chờ duyệt" }
        ));
    }
    if tool_warns > 0 {
        attn_parts.push(format!(
            "{tool_warns} {}",
            if english { "CLI alerts" } else { "cảnh báo CLI" }
        ));
    }
    let needs_attention_detail = if attn_parts.is_empty() {
        if english { "All clear" } else { "Mọi thứ ổn" }.into()
    } else {
        attn_parts.join(" · ")
    };

    DashboardKpis {
        today_tasks_label: today_tasks.len().to_string(),
        today_runs_label: today_runs.to_string(),
        today_detail_label,
        active_jobs_label: active_total.to_string(),
        active_jobs_detail,
        needs_attention_label: attention_total.to_string(),
        needs_attention_detail,
        needs_attention_tone,
        checked_at_label: latest_checked_at_label(snapshot),
    }
}

fn format_dashboard_quota(check: &DashboardCheck, english: bool) -> String {
    if let Some(rem) = check.quota.remaining.filter(|v| v.is_finite()) {
        let val = match check.quota.unit.as_deref() {
            Some("percent") => format!("{}%", format_decimal(rem)),
            Some(u) if !u.is_empty() => format!("{} {u}", format_decimal(rem)),
            _ => format_decimal(rem),
        };
        if let Some(reset) = check
            .quota
            .reset_at
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            return format!("{val} · ↻ {reset}");
        }
        return val;
    }
    if let Some(windows) = check.quota_windows.as_ref() {
        if let Some(w) = windows.iter().find(|w| w.remaining_pct.is_some()) {
            let pct = w.remaining_pct.unwrap();
            return format!("{} {}: {}%", w.group, w.window, format_decimal(pct));
        }
    }
    if let Some(pools) = check.key_pools.as_ref() {
        if let Some(first) = pools.first() {
            let pct = first
                .remaining_pct
                .filter(|v| v.is_finite())
                .map(|p| format!(" ({}%)", format_decimal(p)))
                .unwrap_or_default();
            return format!(
                "{}: {}/{} {}{pct}",
                first.name,
                first.ok,
                first.total,
                if english { "keys" } else { "key" }
            );
        }
    }
    "—".into()
}

fn format_dashboard_credits(check: &DashboardCheck) -> String {
    if let Some(rem) = check.credits.remaining.filter(|v| v.is_finite()) {
        let base = format_decimal(rem);
        let credit_limit = check
            .quota_windows
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .filter(|w| w.unit == "credits")
            .filter_map(|w| w.limit.flatten())
            .next();
        if let Some(lim) = credit_limit.filter(|v| v.is_finite()) {
            return format!("{base} / {}", format_decimal(lim));
        }
        return match check.credits.unit.as_deref() {
            Some(u) if !u.is_empty() && u != "credits" => format!("{base} {u}"),
            _ => base,
        };
    }
    "—".into()
}

fn format_dashboard_windows(check: &DashboardCheck) -> String {
    if let Some(windows) = check.quota_windows.as_ref().filter(|w| !w.is_empty()) {
        let parts: Vec<String> = windows
            .iter()
            .take(4)
            .map(|w| {
                if let Some(pct) = w.remaining_pct.filter(|v| v.is_finite()) {
                    format!("{} {}: {}%", w.group, w.window, format_decimal(pct))
                } else if let (Some(Some(used)), Some(Some(limit))) = (w.used, w.limit) {
                    format!(
                        "{} {}: {}/{} {}",
                        w.group,
                        w.window,
                        format_decimal(used),
                        format_decimal(limit),
                        w.unit
                    )
                } else {
                    format!("{} {}: —", w.group, w.window)
                }
            })
            .collect();
        return parts.join(" · ");
    }
    if let Some(quotas) = check.quotas.as_ref().filter(|q| !q.is_empty()) {
        return quotas
            .iter()
            .take(4)
            .map(|q| format!("{} {}: {}%", q.group, q.window, format_decimal(q.remaining)))
            .collect::<Vec<_>>()
            .join(" · ");
    }
    String::new()
}

fn percent_tone(pct: f64) -> &'static str {
    if pct < 15.0 {
        "bad"
    } else if pct < 35.0 {
        "warn"
    } else {
        "ok"
    }
}

fn quota_window_label(window: &str, english: bool) -> String {
    match window.trim().to_ascii_lowercase().as_str() {
        "5h" => if english { "5 hours" } else { "5 giờ" }.into(),
        "week" => if english { "Week" } else { "Tuần" }.into(),
        "day" => if english { "Day" } else { "Ngày" }.into(),
        "month" => if english { "Month" } else { "Tháng" }.into(),
        "plan" => if english { "Plan" } else { "Gói" }.into(),
        other => other.to_string(),
    }
}

fn quota_window_unit_upper(window: &str) -> String {
    match window.trim().to_ascii_lowercase().as_str() {
        "" => "QUOTA".into(),
        w => w.to_ascii_uppercase(),
    }
}

fn format_quota_group(group: &str) -> String {
    let trimmed = group.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let cleaned = trimmed.replace(" AND ", " & ").replace(" and ", " & ");
    let no_models = cleaned
        .strip_suffix(" MODELS")
        .or_else(|| cleaned.strip_suffix(" models"))
        .or_else(|| cleaned.strip_suffix(" Models"))
        .unwrap_or(&cleaned);
    if no_models
        .chars()
        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '&' || c == ' ' || c == '.')
    {
        no_models
            .split_whitespace()
            .map(|w| match w {
                "&" => "&".to_string(),
                "GPT" | "AI" | "API" | "CLI" => w.to_string(),
                _ => {
                    let lower = w.to_ascii_lowercase();
                    let mut chars = lower.chars();
                    match chars.next() {
                        Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                        None => String::new(),
                    }
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        no_models.to_string()
    }
}

fn extract_tier_label(tool: &DashboardTool, check: Option<&DashboardCheck>) -> String {
    if let Some(plan) = check.and_then(|c| c.plan.as_ref()) {
        if plan.tier.eq_ignore_ascii_case("trial") && plan.name.to_ascii_lowercase().contains("pro")
        {
            return "PRO TRIAL".into();
        }
        if !plan.tier.trim().is_empty() && !plan.tier.eq_ignore_ascii_case("unknown") {
            return plan.tier.trim().to_ascii_uppercase();
        }
        if !plan.name.trim().is_empty() {
            return plan.name.trim().to_ascii_uppercase();
        }
    }
    if check.is_some() {
        match tool.agent.as_str() {
            "opencode" => return "BYOK".into(),
            "dsh" => return "LOCAL".into(),
            _ => {}
        }
    }
    String::new()
}

struct ToolQuotaHero {
    hero_value: String,
    hero_unit: String,
    quota_pct: f32,
    bar_tone: &'static str,
    quota_sublabel: String,
    reset_label: String,
}

fn extract_tool_quota_hero(
    tool: &DashboardTool,
    check: Option<&DashboardCheck>,
    health_tone: &str,
    english: bool,
) -> ToolQuotaHero {
    let Some(check) = check else {
        return ToolQuotaHero {
            hero_value: "—".into(),
            hero_unit: String::new(),
            quota_pct: 0.0,
            bar_tone: "plain",
            quota_sublabel: if english { "Not checked" } else { "Chưa kiểm tra" }.into(),
            reset_label: String::new(),
        };
    };

    // 1. Percent quota windows: pick lowest remaining_pct (tie-break: 5h -> week -> other).
    let windows = check.quota_windows.as_deref().unwrap_or(&[]);
    let mut percent_windows: Vec<&DashboardQuotaWindow> = windows
        .iter()
        .filter(|w| w.unit == "percent" && w.remaining_pct.is_some_and(f64::is_finite))
        .collect();
    percent_windows.sort_by(|a, b| {
        let ord_a = match a.window.as_str() {
            "5h" => 0,
            "week" => 1,
            _ => 2,
        };
        let ord_b = match b.window.as_str() {
            "5h" => 0,
            "week" => 1,
            _ => 2,
        };
        ord_a.cmp(&ord_b)
    });
    if let Some(lowest) = percent_windows
        .iter()
        .copied()
        .min_by(|a, b| a.remaining_pct.unwrap().total_cmp(&b.remaining_pct.unwrap()))
    {
        let pct = lowest.remaining_pct.unwrap().clamp(0.0, 100.0);
        let distinct_groups: HashSet<&str> = windows.iter().map(|w| w.group.as_str()).collect();
        let base = if lowest.window == "plan" && !lowest.group.trim().is_empty() {
            lowest.group.clone()
        } else {
            quota_window_label(&lowest.window, english)
        };
        let quota_sublabel = if distinct_groups.len() > 1 && !lowest.group.trim().is_empty() {
            format!("{} · {base}", format_quota_group(&lowest.group))
        } else {
            base
        };
        let reset_label = lowest
            .reset_at
            .as_ref()
            .and_then(|o| o.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_default();
        return ToolQuotaHero {
            hero_value: format!("{}%", pct.round() as i64),
            hero_unit: quota_window_unit_upper(&lowest.window),
            quota_pct: (pct / 100.0) as f32,
            bar_tone: percent_tone(pct),
            quota_sublabel,
            reset_label,
        };
    }

    // 1b. Legacy `quotas` percent list if `quota_windows` has no percent entry.
    if let Some(quotas) = check.quotas.as_deref().filter(|q| !q.is_empty()) {
        if let Some(lowest) = quotas
            .iter()
            .filter(|q| q.remaining.is_finite())
            .min_by(|a, b| a.remaining.total_cmp(&b.remaining))
        {
            let pct = lowest.remaining.clamp(0.0, 100.0);
            return ToolQuotaHero {
                hero_value: format!("{}%", pct.round() as i64),
                hero_unit: quota_window_unit_upper(&lowest.window),
                quota_pct: (pct / 100.0) as f32,
                bar_tone: percent_tone(pct),
                quota_sublabel: quota_window_label(&lowest.window, english),
                reset_label: lowest
                    .reset
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_default(),
            };
        }
    }

    // 2. Key pools (e.g. OpenCode Harbor pool): pick lowest remaining_pct.
    if let Some(pools) = check.key_pools.as_deref().filter(|p| !p.is_empty()) {
        if let Some(pool) = pools
            .iter()
            .filter(|p| p.remaining_pct.is_some_and(f64::is_finite))
            .min_by(|a, b| a.remaining_pct.unwrap().total_cmp(&b.remaining_pct.unwrap()))
        {
            let pct = pool.remaining_pct.unwrap().clamp(0.0, 100.0);
            let reset_label = pool
                .reset_at
                .as_ref()
                .and_then(|o| o.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_default();
            return ToolQuotaHero {
                hero_value: format!("{}%", pct.round() as i64),
                hero_unit: "POOL".into(),
                quota_pct: (pct / 100.0) as f32,
                bar_tone: percent_tone(pct),
                quota_sublabel: format!(
                    "{}: {}/{} {}",
                    pool.name,
                    pool.ok,
                    pool.total,
                    if english { "keys" } else { "key" }
                ),
                reset_label,
            };
        }
    }

    // 3. Credits balance (e.g. Qoder credits): keep 0 distinct from None.
    if let Some(rem) = check.credits.remaining.filter(|v| v.is_finite()) {
        let credit_win = windows.iter().find(|w| w.unit == "credits");
        let pct_opt = credit_win
            .and_then(|w| w.remaining_pct.filter(|v| v.is_finite()))
            .or_else(|| {
                credit_win
                    .and_then(|w| w.limit.flatten())
                    .filter(|lim| lim.is_finite() && *lim > 0.0)
                    .map(|lim| (rem / lim) * 100.0)
            });
        let (quota_pct, bar_tone) = match pct_opt {
            Some(p) => {
                let c = p.clamp(0.0, 100.0);
                ((c / 100.0) as f32, percent_tone(c))
            }
            None => (0.0, "plain"),
        };
        let quota_sublabel = match credit_win
            .and_then(|w| w.limit.flatten())
            .filter(|v| v.is_finite())
        {
            Some(lim) => format!(
                "{} / {} {}",
                format_decimal(rem),
                format_decimal(lim),
                if english { "left" } else { "còn lại" }
            ),
            None => if english {
                "Credits remaining"
            } else {
                "Credit còn lại"
            }
            .into(),
        };
        let reset_label = credit_win
            .and_then(|w| w.reset_at.as_ref().and_then(|o| o.as_deref()))
            .or(check.credits.reset_at.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_default();
        return ToolQuotaHero {
            hero_value: format_decimal(rem),
            hero_unit: check
                .credits
                .unit
                .as_deref()
                .filter(|u| !u.trim().is_empty())
                .unwrap_or("CREDITS")
                .to_ascii_uppercase(),
            quota_pct,
            bar_tone,
            quota_sublabel,
            reset_label,
        };
    }

    // 4. Scalar quota fallback (`check.quota.remaining`).
    if let Some(rem) = check.quota.remaining.filter(|v| v.is_finite()) {
        let is_pct = check.quota.unit.as_deref() == Some("percent");
        let pct = if is_pct {
            Some(rem.clamp(0.0, 100.0))
        } else {
            None
        };
        return ToolQuotaHero {
            hero_value: if is_pct {
                format!("{}%", rem.clamp(0.0, 100.0).round() as i64)
            } else {
                format_decimal(rem)
            },
            hero_unit: if is_pct {
                "QUOTA".into()
            } else {
                check.quota.unit.as_deref().unwrap_or("").to_ascii_uppercase()
            },
            quota_pct: pct.map(|p| (p / 100.0) as f32).unwrap_or(0.0),
            bar_tone: pct.map(percent_tone).unwrap_or("plain"),
            quota_sublabel: check
                .quota
                .reason
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| if english { "Plan quota" } else { "Hạn mức" }.into()),
            reset_label: check
                .quota
                .reset_at
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_default(),
        };
    }

    // 5. Unreported / BYOK / Local / Error.
    let sub = if check.status == "needs-login" {
        if english { "Needs login" } else { "Cần đăng nhập" }.into()
    } else if check.status == "error" {
        if english { "Check error" } else { "Lỗi kiểm tra" }.into()
    } else if let Some(reason) = check
        .quota
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        reason.to_string()
    } else if tool.agent == "dsh" {
        if english { "Local profile" } else { "Hồ sơ cục bộ" }.into()
    } else if tool.agent == "opencode" {
        if english {
            "BYOK multi-provider"
        } else {
            "Đa nguồn BYOK"
        }
        .into()
    } else {
        if english {
            "No quota reported"
        } else {
            "Không báo hạn mức"
        }
        .into()
    };

    ToolQuotaHero {
        hero_value: "—".into(),
        hero_unit: String::new(),
        quota_pct: 0.0,
        bar_tone: if health_tone == "bad" { "bad" } else { "plain" },
        quota_sublabel: sub,
        reset_label: String::new(),
    }
}

fn format_models_preview(check: Option<&DashboardCheck>) -> String {
    let Some(models) = check.and_then(|c| c.models.as_ref()).filter(|m| !m.is_empty()) else {
        return String::new();
    };
    let mut sorted: Vec<&ModelOffer> = models.iter().collect();
    sorted.sort_by(|a, b| match (a.multiplier, b.multiplier) {
        (Some(ma), Some(mb)) => ma.total_cmp(&mb).then_with(|| a.label.cmp(&b.label)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a.label.cmp(&b.label),
    });
    sorted
        .into_iter()
        .take(2)
        .map(|offer| {
            let name = if offer.label.trim().is_empty() {
                &offer.id
            } else {
                &offer.label
            };
            match offer.multiplier.filter(|v| v.is_finite()) {
                Some(m) if m == 0.0 => format!("{name} FREE"),
                Some(m) => format!("{name} {}x", format_decimal(m)),
                None => name.to_string(),
            }
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

fn format_tool_version_line(
    tool: &DashboardTool,
    check: Option<&DashboardCheck>,
    english: bool,
) -> String {
    let prefix = match tool.agent.as_str() {
        "codex" => "codex-cli",
        "qodercli" => "qodercli",
        "agy" => "agy",
        "dsh" => "dsh",
        _ => "opencode",
    };
    if let Some(ver) = check
        .and_then(|c| c.version.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if ver.to_ascii_lowercase().contains(prefix) {
            ver.to_uppercase()
        } else {
            format!("{} {}", prefix.to_uppercase(), ver.to_uppercase())
        }
    } else if tool.installed {
        if english {
            "CLI detected"
        } else {
            "Đã tìm thấy CLI"
        }
        .into()
    } else {
        if english {
            "CLI not found"
        } else {
            "Chưa tìm thấy CLI"
        }
        .into()
    }
}

fn format_tool_status_line(
    tool: &DashboardTool,
    check: Option<&DashboardCheck>,
    english: bool,
) -> String {
    if let Some(cm) = check.and_then(|c| c.current_model.as_ref()) {
        let base = if cm.label.trim().is_empty() {
            cm.id.trim()
        } else {
            cm.label.trim()
        };
        if !base.is_empty() {
            return match cm
                .effort
                .as_ref()
                .and_then(|e| e.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(eff) => format!("{base} · effort {eff}").to_uppercase(),
                None => base.to_uppercase(),
            };
        }
    }
    match tool.agent.as_str() {
        "qodercli" => check
            .and_then(|c| c.plan.as_ref())
            .map(|p| p.name.trim())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_uppercase())
            .unwrap_or_else(|| {
                if english {
                    "CREDIT-BASED CLI"
                } else {
                    "CLI TÍNH THEO CREDIT"
                }
                .into()
            }),
        "agy" => if english {
            "MULTI-MODEL QUOTA MATRIX"
        } else {
            "MA TRẬN HẠN MỨC ĐA MODEL"
        }
        .into(),
        "opencode" => {
            let pool_count = check
                .and_then(|c| c.key_pools.as_ref())
                .map(|p| p.len())
                .unwrap_or(0);
            if pool_count > 0 {
                if english {
                    format!("{pool_count} KEY POOL CONFIGURED")
                } else {
                    format!("{pool_count} KEY POOL ĐÃ CẤU HÌNH")
                }
            } else if english {
                "BYOK MULTI-PROVIDER CLI".into()
            } else {
                "CLI ĐA NGUỒN BYOK".into()
            }
        }
        _ => if english {
            "MODEL NOT REPORTED"
        } else {
            "CHƯA ĐỌC ĐƯỢC MODEL"
        }
        .into(),
    }
}

struct ToolDetailQuotaFields {
    quota_mode: &'static str,
    quota_empty_reason: String,
    credit_limit_label: String,
    credit_used_label: String,
    pool_name: String,
    pool_pct_label: String,
    pool_keys_label: String,
    matrix_reset_5h: String,
    matrix_reset_week: String,
    gauges: Vec<QuotaGaugeItem>,
    matrix_rows: Vec<QuotaMatrixRow>,
    model_offers: Vec<ToolModelOfferRow>,
    probes: Vec<ToolProbeRow>,
    probes_count: i32,
}

fn gauge_item_from_window(w: &DashboardQuotaWindow, english: bool) -> QuotaGaugeItem {
    let reset_label = w
        .reset_at
        .as_ref()
        .and_then(|o| o.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("")
        .to_string();
    let is_tokens = w.unit == "tokens";
    let (pct, tone, caption, number_label) = if is_tokens {
        if let (Some(Some(used)), Some(Some(limit))) = (w.used, w.limit)
            && used.is_finite()
            && limit.is_finite()
            && limit > 0.0
        {
            let p = ((used / limit) * 100.0).clamp(0.0, 100.0) as f32;
            let t = percent_tone((100.0 - p as f64).clamp(0.0, 100.0));
            let cap = if english {
                "TOKENS USED"
            } else {
                "TOKEN ĐÃ DÙNG"
            };
            let num = format!(
                "{} / {}",
                format_opt_token_compact(Some(used.max(0.0).round() as u64)),
                format_opt_token_compact(Some(limit.max(0.0).round() as u64))
            );
            (p, t, cap.to_string(), num)
        } else {
            let p = w
                .remaining_pct
                .filter(|v| v.is_finite())
                .map(|v| v.clamp(0.0, 100.0) as f32)
                .unwrap_or(-1.0);
            let t = if p >= 0.0 {
                percent_tone(p as f64)
            } else {
                "plain"
            };
            let cap = if english {
                "TOKENS LEFT"
            } else {
                "TOKEN CÒN LẠI"
            };
            (p, t, cap.to_string(), String::new())
        }
    } else {
        let p = w
            .remaining_pct
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.0, 100.0) as f32)
            .unwrap_or(-1.0);
        let t = if p >= 0.0 {
            percent_tone(p as f64)
        } else {
            "plain"
        };
        let cap = if w.unit == "credits" {
            if english {
                "CREDITS LEFT".into()
            } else {
                "CREDIT CÒN LẠI".into()
            }
        } else {
            quota_window_label(&w.window, english).to_uppercase()
        };
        (p, t, cap, String::new())
    };
    QuotaGaugeItem {
        group: format_quota_group(&w.group).into(),
        window: w.window.clone().into(),
        caption: caption.into(),
        pct,
        tone: tone.into(),
        reset_label: reset_label.into(),
        number_label: number_label.into(),
    }
}

fn build_model_offer_rows(check: Option<&DashboardCheck>, english: bool) -> Vec<ToolModelOfferRow> {
    let Some(models) = check.and_then(|c| c.models.as_ref()).filter(|m| !m.is_empty()) else {
        return Vec::new();
    };
    let mut sorted: Vec<&ModelOffer> = models.iter().collect();
    sorted.sort_by(|a, b| match (a.multiplier, b.multiplier) {
        (Some(ma), Some(mb)) => ma.total_cmp(&mb).then_with(|| a.label.cmp(&b.label)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a.label.cmp(&b.label),
    });
    sorted
        .into_iter()
        .map(|offer| {
            let label = if offer.label.trim().is_empty() {
                offer.id.clone()
            } else {
                offer.label.clone()
            };
            let is_free = offer.multiplier == Some(0.0);
            let multiplier_label = match offer.multiplier.filter(|v| v.is_finite()) {
                Some(m) if m == 0.0 => if english { "FREE" } else { "MIỄN PHÍ" }.into(),
                Some(m) => format!("X{}", format_decimal(m)),
                None => "—".into(),
            };
            let context_label = offer
                .context_tokens
                .filter(|&t| t > 0)
                .map(|t| {
                    if t >= 1_000_000 {
                        format!("{:.1}M ctx", t as f64 / 1_000_000.0)
                    } else {
                        format!("{}K ctx", (t as f64 / 1000.0).round() as u64)
                    }
                })
                .unwrap_or_default();
            let original_multiplier_label = match (
                offer.original_multiplier.filter(|v| v.is_finite()),
                offer.multiplier.filter(|v| v.is_finite()),
            ) {
                (Some(orig), Some(cur)) if (orig - cur).abs() > 1e-9 => {
                    format!("X{}", format_decimal(orig))
                }
                (Some(orig), None) => format!("X{}", format_decimal(orig)),
                _ => String::new(),
            };
            ToolModelOfferRow {
                id: offer.id.clone().into(),
                label: label.into(),
                multiplier_label: multiplier_label.into(),
                is_free,
                context_label: context_label.into(),
                promo: offer.promo.clone().unwrap_or_default().into(),
                original_multiplier_label: original_multiplier_label.into(),
                provider: offer.provider.clone().unwrap_or_default().into(),
                source: offer.source.clone().into(),
            }
        })
        .collect()
}

fn build_probe_rows(check: Option<&DashboardCheck>) -> Vec<ToolProbeRow> {
    let Some(check) = check else {
        return Vec::new();
    };
    check
        .probes
        .iter()
        .map(|p| ToolProbeRow {
            command: p.command.clone().into(),
            ok: p.ok,
            exit_code_label: p.exit_code.map(|c| format!("exit {c}")).unwrap_or_default().into(),
            summary: p.summary.clone().into(),
            output: p.output.clone().unwrap_or_default().into(),
        })
        .collect()
}

fn extract_tool_detail_fields(
    tool: &DashboardTool,
    check: Option<&DashboardCheck>,
    english: bool,
) -> ToolDetailQuotaFields {
    let model_offers = build_model_offer_rows(check, english);
    let probes = build_probe_rows(check);
    let probes_count = probes.len() as i32;

    let Some(check) = check else {
        return ToolDetailQuotaFields {
            quota_mode: "empty",
            quota_empty_reason: if english {
                "Not checked yet. Check reads the CLI on this machine."
            } else {
                "Chưa kiểm tra. Nhấn Kiểm tra để đọc CLI trên máy."
            }
            .into(),
            credit_limit_label: String::new(),
            credit_used_label: String::new(),
            pool_name: String::new(),
            pool_pct_label: String::new(),
            pool_keys_label: String::new(),
            matrix_reset_5h: String::new(),
            matrix_reset_week: String::new(),
            gauges: Vec::new(),
            matrix_rows: Vec::new(),
            model_offers,
            probes,
            probes_count,
        };
    };

    if check.status == "error" {
        let reason = check
            .probes
            .iter()
            .find(|p| !p.ok && !p.summary.trim().is_empty())
            .map(|p| p.summary.clone())
            .unwrap_or_else(|| {
                if english {
                    "The last check failed."
                } else {
                    "Lần kiểm tra trước bị lỗi."
                }
                .into()
            });
        return ToolDetailQuotaFields {
            quota_mode: "error",
            quota_empty_reason: reason,
            credit_limit_label: String::new(),
            credit_used_label: String::new(),
            pool_name: String::new(),
            pool_pct_label: String::new(),
            pool_keys_label: String::new(),
            matrix_reset_5h: String::new(),
            matrix_reset_week: String::new(),
            gauges: Vec::new(),
            matrix_rows: Vec::new(),
            model_offers,
            probes,
            probes_count,
        };
    }

    let mut sorted_windows: Vec<&DashboardQuotaWindow> = check
        .quota_windows
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .collect();
    sorted_windows.sort_by_key(|w| match w.window.as_str() {
        "5h" => 0,
        "week" => 1,
        _ => 2,
    });

    if tool.agent == "agy" && !sorted_windows.is_empty() {
        let mut groups: Vec<&str> = Vec::new();
        for w in &sorted_windows {
            if !groups.contains(&w.group.as_str()) {
                groups.push(w.group.as_str());
            }
        }
        let mut matrix_reset_5h = String::new();
        let mut matrix_reset_week = String::new();
        let matrix_rows: Vec<QuotaMatrixRow> = groups
            .into_iter()
            .map(|grp| {
                let w5 = sorted_windows
                    .iter()
                    .copied()
                    .find(|w| w.group == grp && w.window == "5h");
                let ww = sorted_windows
                    .iter()
                    .copied()
                    .find(|w| w.group == grp && w.window == "week");
                let pct_5h = w5
                    .and_then(|w| w.remaining_pct)
                    .filter(|v| v.is_finite())
                    .map(|v| v.clamp(0.0, 100.0) as f32)
                    .unwrap_or(-1.0);
                let tone_5h = if pct_5h >= 0.0 {
                    percent_tone(pct_5h as f64)
                } else {
                    "plain"
                };
                let reset_5h = w5
                    .and_then(|w| w.reset_at.as_ref().and_then(|o| o.as_deref()))
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("")
                    .to_string();
                if matrix_reset_5h.is_empty() && !reset_5h.is_empty() {
                    matrix_reset_5h = reset_5h.clone();
                }

                let pct_week = ww
                    .and_then(|w| w.remaining_pct)
                    .filter(|v| v.is_finite())
                    .map(|v| v.clamp(0.0, 100.0) as f32)
                    .unwrap_or(-1.0);
                let tone_week = if pct_week >= 0.0 {
                    percent_tone(pct_week as f64)
                } else {
                    "plain"
                };
                let reset_week = ww
                    .and_then(|w| w.reset_at.as_ref().and_then(|o| o.as_deref()))
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("")
                    .to_string();
                if matrix_reset_week.is_empty() && !reset_week.is_empty() {
                    matrix_reset_week = reset_week.clone();
                }

                QuotaMatrixRow {
                    group: format_quota_group(grp).to_uppercase().into(),
                    pct_5h,
                    tone_5h: tone_5h.into(),
                    reset_5h: reset_5h.into(),
                    pct_week,
                    tone_week: tone_week.into(),
                    reset_week: reset_week.into(),
                }
            })
            .collect();

        return ToolDetailQuotaFields {
            quota_mode: "matrix",
            quota_empty_reason: String::new(),
            credit_limit_label: String::new(),
            credit_used_label: String::new(),
            pool_name: String::new(),
            pool_pct_label: String::new(),
            pool_keys_label: String::new(),
            matrix_reset_5h,
            matrix_reset_week,
            gauges: Vec::new(),
            matrix_rows,
            model_offers,
            probes,
            probes_count,
        };
    }

    if tool.agent == "qodercli" {
        let credit_wins: Vec<&DashboardQuotaWindow> = sorted_windows
            .iter()
            .copied()
            .filter(|w| w.unit == "credits")
            .collect();
        let credit_win = if credit_wins.len() == 1 {
            credit_wins.first().copied()
        } else {
            credit_wins.first().copied()
        };
        let credit_limit_label = credit_win
            .and_then(|w| w.limit.flatten())
            .filter(|v| v.is_finite())
            .map(|lim| format!("/ {}", format_decimal(lim)))
            .unwrap_or_default();
        let credit_used_label = credit_win
            .and_then(|w| w.used.flatten())
            .filter(|v| v.is_finite())
            .map(|u| {
                format!(
                    "{} {}",
                    format_decimal(u),
                    if english { "used" } else { "đã dùng" }
                )
            })
            .unwrap_or_else(|| {
                if english {
                    "Provider-reported credits"
                } else {
                    "Credit do CLI báo cáo"
                }
                .into()
            });
        let gauges = sorted_windows
            .iter()
            .map(|w| gauge_item_from_window(w, english))
            .collect();
        return ToolDetailQuotaFields {
            quota_mode: "credits",
            quota_empty_reason: String::new(),
            credit_limit_label,
            credit_used_label,
            pool_name: String::new(),
            pool_pct_label: String::new(),
            pool_keys_label: String::new(),
            matrix_reset_5h: String::new(),
            matrix_reset_week: String::new(),
            gauges,
            matrix_rows: Vec::new(),
            model_offers,
            probes,
            probes_count,
        };
    }

    if tool.agent == "opencode" && sorted_windows.is_empty() {
        let pools = check.key_pools.as_deref().unwrap_or(&[]);
        if let Some(pool) = pools
            .iter()
            .min_by(|a, b| {
                let pa = a.remaining_pct.filter(|v| v.is_finite()).unwrap_or(101.0);
                let pb = b.remaining_pct.filter(|v| v.is_finite()).unwrap_or(101.0);
                pa.total_cmp(&pb)
            })
        {
            let pool_pct_label = pool
                .remaining_pct
                .filter(|v| v.is_finite())
                .map(|p| format!("{}%", format_decimal((p * 10.0).round() / 10.0)))
                .unwrap_or_else(|| "—".into());
            let pool_keys_label = if pool.remaining_pct.is_some() {
                format!(
                    "{}/{} {}",
                    pool.ok,
                    pool.total,
                    if english { "keys" } else { "key" }
                )
            } else if english {
                "No pool data".into()
            } else {
                "Chưa có dữ liệu pool".into()
            };
            return ToolDetailQuotaFields {
                quota_mode: "pool",
                quota_empty_reason: String::new(),
                credit_limit_label: String::new(),
                credit_used_label: String::new(),
                pool_name: pool.name.to_uppercase(),
                pool_pct_label,
                pool_keys_label,
                matrix_reset_5h: String::new(),
                matrix_reset_week: String::new(),
                gauges: Vec::new(),
                matrix_rows: Vec::new(),
                model_offers,
                probes,
                probes_count,
            };
        }
        return ToolDetailQuotaFields {
            quota_mode: "empty",
            quota_empty_reason: check
                .quota
                .reason
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| {
                    if english {
                        "No pool data. Run a check to read the local pool."
                    } else {
                        "Chưa có dữ liệu pool. Nhấn Kiểm tra để đọc pool cục bộ."
                    }
                    .into()
                }),
            credit_limit_label: String::new(),
            credit_used_label: String::new(),
            pool_name: String::new(),
            pool_pct_label: String::new(),
            pool_keys_label: String::new(),
            matrix_reset_5h: String::new(),
            matrix_reset_week: String::new(),
            gauges: Vec::new(),
            matrix_rows: Vec::new(),
            model_offers,
            probes,
            probes_count,
        };
    }

    let mut gauges: Vec<QuotaGaugeItem> = sorted_windows
        .iter()
        .map(|w| gauge_item_from_window(w, english))
        .collect();
    if gauges.is_empty()
        && let Some(quotas) = check.quotas.as_deref().filter(|q| !q.is_empty())
    {
        gauges = quotas
            .iter()
            .map(|q| {
                let p = if q.remaining.is_finite() {
                    q.remaining.clamp(0.0, 100.0) as f32
                } else {
                    -1.0
                };
                let t = if p >= 0.0 {
                    percent_tone(p as f64)
                } else {
                    "plain"
                };
                QuotaGaugeItem {
                    group: format_quota_group(&q.group).into(),
                    window: q.window.clone().into(),
                    caption: quota_window_label(&q.window, english).to_uppercase().into(),
                    pct: p,
                    tone: t.into(),
                    reset_label: q
                        .reset
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("")
                        .into(),
                    number_label: String::new().into(),
                }
            })
            .collect();
    }
    if gauges.is_empty()
        && let Some(rem) = check.quota.remaining.filter(|v| v.is_finite())
        && check.quota.unit.as_deref() == Some("percent")
    {
        let p = rem.clamp(0.0, 100.0) as f32;
        gauges.push(QuotaGaugeItem {
            group: String::new().into(),
            window: "plan".into(),
            caption: if english { "PLAN" } else { "GÓI" }.into(),
            pct: p,
            tone: percent_tone(p as f64).into(),
            reset_label: check
                .quota
                .reset_at
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("")
                .into(),
            number_label: String::new().into(),
        });
    }

    if !gauges.is_empty() {
        return ToolDetailQuotaFields {
            quota_mode: "gauges",
            quota_empty_reason: String::new(),
            credit_limit_label: String::new(),
            credit_used_label: String::new(),
            pool_name: String::new(),
            pool_pct_label: String::new(),
            pool_keys_label: String::new(),
            matrix_reset_5h: String::new(),
            matrix_reset_week: String::new(),
            gauges,
            matrix_rows: Vec::new(),
            model_offers,
            probes,
            probes_count,
        };
    }

    ToolDetailQuotaFields {
        quota_mode: "empty",
        quota_empty_reason: check
            .quota
            .reason
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                if english {
                    "Quota not reported by this CLI."
                } else {
                    "CLI chưa cung cấp hạn mức."
                }
                .into()
            }),
        credit_limit_label: String::new(),
        credit_used_label: String::new(),
        pool_name: String::new(),
        pool_pct_label: String::new(),
        pool_keys_label: String::new(),
        matrix_reset_5h: String::new(),
        matrix_reset_week: String::new(),
        gauges,
        matrix_rows: Vec::new(),
        model_offers,
        probes,
        probes_count,
    }
}

/// Maps `DashboardSnapshot` tools into Slint rows without stats/task context.
pub fn to_dashboard_tool_rows(
    snapshot: Option<&DashboardSnapshot>,
    checking_agent: Option<&str>,
    checking_all: bool,
    english: bool,
) -> Vec<DashboardToolRow> {
    to_dashboard_tool_rows_with_context(snapshot, &[], &[], checking_agent, checking_all, english)
}

/// Maps `DashboardSnapshot` tools alongside 7-day stats and latest task context for Dashboard & Agents.
pub fn to_dashboard_tool_rows_with_context(
    snapshot: Option<&DashboardSnapshot>,
    stats: &[AgentStats],
    tasks: &[Task],
    checking_agent: Option<&str>,
    checking_all: bool,
    english: bool,
) -> Vec<DashboardToolRow> {
    let Some(snapshot) = snapshot else {
        return Vec::new();
    };
    let stats_by_agent: HashMap<&str, &AgentStats> =
        stats.iter().map(|s| (s.agent.as_str(), s)).collect();

    snapshot
        .tools
        .iter()
        .map(|tool| {
            let tone = tool_health_tone(tool);
            let check = tool.last_check.as_ref();
            let status_code = check
                .map(|c| c.status.as_str())
                .unwrap_or(if tool.installed { "unchecked" } else { "unavailable" });
            let status_label = match status_code {
                "ready" => {
                    if tone == "warn" {
                        if english { "Low quota" } else { "Hạn mức thấp" }
                    } else if english {
                        "Ready"
                    } else {
                        "Sẵn sàng"
                    }
                }
                "needs-login" => if english { "Needs login" } else { "Cần đăng nhập" },
                "unavailable" => if english { "Not installed" } else { "Chưa cài" },
                "error" => if english { "Check error" } else { "Lỗi kiểm tra" },
                "unknown" => if english { "Unknown" } else { "Chưa rõ" },
                _ => if english { "Not checked" } else { "Chưa kiểm tra" },
            };
            let version = format_tool_version_line(tool, check, english);
            let status_line = format_tool_status_line(tool, check, english);
            let configured_bin = tool.configured_bin.clone().unwrap_or_default();
            let detail_fields = extract_tool_detail_fields(tool, check, english);
            let account_label = match check {
                Some(c) => {
                    if let Some(lbl) = c
                        .account
                        .label
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        lbl.to_string()
                    } else if c.account.state == "authenticated" {
                        if english { "Signed in" } else { "Đã đăng nhập" }.into()
                    } else if c.account.state == "unauthenticated" {
                        if english {
                            "Not signed in"
                        } else {
                            "Chưa đăng nhập"
                        }
                        .into()
                    } else if let Some(reason) = c
                        .account
                        .reason
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        reason.to_string()
                    } else {
                        "—".into()
                    }
                }
                None => "—".into(),
            };
            let plan_label = check
                .and_then(|c| c.plan.as_ref())
                .map(|p| {
                    if !p.tier.is_empty()
                        && p.tier != "unknown"
                        && !p
                            .name
                            .to_ascii_lowercase()
                            .contains(&p.tier.to_ascii_lowercase())
                    {
                        format!("{} ({})", p.name, p.tier)
                    } else if !p.name.is_empty() {
                        p.name.clone()
                    } else {
                        "—".into()
                    }
                })
                .unwrap_or_else(|| "—".into());
            let current_model = check
                .and_then(|c| c.current_model.as_ref())
                .map(|cm| {
                    let base = if cm.label.trim().is_empty() {
                        &cm.id
                    } else {
                        &cm.label
                    };
                    match cm
                        .effort
                        .as_ref()
                        .and_then(|e| e.as_deref())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        Some(eff) => format!("{base} · {eff}"),
                        None => base.to_string(),
                    }
                })
                .unwrap_or_else(|| "—".into());
            let quota_label = check
                .map(|c| format_dashboard_quota(c, english))
                .unwrap_or_else(|| "—".into());
            let credits_label = check
                .map(format_dashboard_credits)
                .unwrap_or_else(|| "—".into());
            let windows_summary = check.map(format_dashboard_windows).unwrap_or_default();
            let highlights_text = check
                .map(|c| {
                    if let Some(hl) = c.highlights.as_ref().filter(|h| !h.is_empty()) {
                        hl.join(" · ")
                    } else if c.status == "error" {
                        c.probes
                            .iter()
                            .find(|p| !p.ok && !p.summary.trim().is_empty())
                            .map(|p| p.summary.clone())
                            .unwrap_or_default()
                    } else if let Some(details) = c.details.as_ref().filter(|d| !d.is_empty()) {
                        details
                            .iter()
                            .take(3)
                            .map(|d| format!("{}: {}", d.label, d.value))
                            .collect::<Vec<_>>()
                            .join(" · ")
                    } else {
                        String::new()
                    }
                })
                .unwrap_or_default();
            let checked_at_label = check
                .map(|c| format_clock_ms(c.checked_at))
                .unwrap_or_default();
            let is_checking = checking_all || checking_agent == Some(tool.agent.as_str());

            let hero = extract_tool_quota_hero(tool, check, tone, english);
            let tier_label = extract_tier_label(tool, check);
            let models_preview = format_models_preview(check);

            let agent_stat = stats_by_agent.get(tool.agent.as_str()).copied();
            let stats_avg_time = agent_stat
                .and_then(|s| s.avg_duration_ms)
                .filter(|v| v.is_finite())
                .map(|ms| format_duration_ms(ms.round() as u64))
                .unwrap_or_else(|| "—".into());
            let stats_success = agent_stat
                .and_then(|s| s.success_rate)
                .filter(|v| v.is_finite())
                .map(|r| format!("{}%", format_decimal((r * 1000.0).round() / 10.0)))
                .unwrap_or_else(|| "—".into());
            let stats_runs7d = agent_stat
                .map(|s| s.runs.to_string())
                .unwrap_or_else(|| "—".into());

            let last_task = tasks
                .iter()
                .filter(|t| t.agent == tool.agent)
                .max_by_key(|t| (t.created_at, t.id.as_str()));
            let (last_job_id, last_job_title, last_job_status, last_job_tone) = match last_task {
                Some(t) => {
                    let meta = status_meta(&t.status, english);
                    (
                        t.id.clone(),
                        t.title.clone(),
                        meta.label.to_string(),
                        meta.tone.to_string(),
                    )
                }
                None => (String::new(), String::new(), String::new(), "plain".into()),
            };

            DashboardToolRow {
                agent: tool.agent.clone().into(),
                title: tool.title.clone().into(),
                installed: tool.installed,
                status: status_code.into(),
                status_label: status_label.into(),
                status_tone: tone.into(),
                version: version.into(),
                account_label: account_label.into(),
                plan_label: plan_label.into(),
                current_model: current_model.into(),
                quota_label: quota_label.into(),
                credits_label: credits_label.into(),
                windows_summary: windows_summary.into(),
                highlights_text: highlights_text.into(),
                checking: is_checking,
                checked_at_label: checked_at_label.into(),
                short_name: short_agent_name(&tool.agent).into(),
                tier_label: tier_label.into(),
                hero_value: hero.hero_value.into(),
                hero_unit: hero.hero_unit.into(),
                quota_pct: hero.quota_pct,
                bar_tone: hero.bar_tone.into(),
                quota_sublabel: hero.quota_sublabel.into(),
                reset_label: hero.reset_label.into(),
                stats_avg_time: stats_avg_time.into(),
                stats_success: stats_success.into(),
                stats_runs7d: stats_runs7d.into(),
                last_job_id: last_job_id.into(),
                last_job_title: last_job_title.into(),
                last_job_status: last_job_status.into(),
                last_job_tone: last_job_tone.into(),
                models_preview: models_preview.into(),
                configured_bin: configured_bin.into(),
                status_line: status_line.into(),
                quota_mode: detail_fields.quota_mode.into(),
                quota_empty_reason: detail_fields.quota_empty_reason.into(),
                credit_limit_label: detail_fields.credit_limit_label.into(),
                credit_used_label: detail_fields.credit_used_label.into(),
                pool_name: detail_fields.pool_name.into(),
                pool_pct_label: detail_fields.pool_pct_label.into(),
                pool_keys_label: detail_fields.pool_keys_label.into(),
                matrix_reset_5h: detail_fields.matrix_reset_5h.into(),
                matrix_reset_week: detail_fields.matrix_reset_week.into(),
                probes_count: detail_fields.probes_count,
                gauges: ModelRc::new(VecModel::from(detail_fields.gauges)),
                matrix_rows: ModelRc::new(VecModel::from(detail_fields.matrix_rows)),
                model_offers: ModelRc::new(VecModel::from(detail_fields.model_offers)),
                probes: ModelRc::new(VecModel::from(detail_fields.probes)),
            }
        })
        .collect()
}

pub(crate) fn tool_rows_for_controller(
    ctrl: &AppController,
    cache: &FleetCache,
    now_ms: u64,
    english: bool,
) -> Vec<DashboardToolRow> {
    let fallback_stats;
    let effective_stats: &[AgentStats] = match ctrl.stats_cache.as_deref() {
        Some(s) => s,
        None => {
            fallback_stats =
                compute_stats_from_cache(cache, Some(now_ms.saturating_sub(7 * 86_400_000)));
            &fallback_stats
        }
    };
    to_dashboard_tool_rows_with_context(
        ctrl.dash_snapshot.as_ref(),
        effective_stats,
        &cache.tasks,
        ctrl.dash_checking_agent.as_deref(),
        ctrl.dash_checking_all,
        english,
    )
}

#[derive(Clone, Debug, PartialEq)]
pub struct DashboardViewSummary {
    pub projects_count_label: String,
    pub today_tasks_label: String,
    pub today_running_count: i32,
    pub today_review_count: i32,
    pub today_done_count: i32,
    pub today_failed_count: i32,
    pub today_tokens_label: String,
    pub today_files_label: String,
    pub today_caption_label: String,
    pub today_ok_ratio: f32,
    pub today_warn_ratio: f32,
    pub today_bad_ratio: f32,
    pub running_items: Vec<DashboardJobItem>,
    pub last_finished_label: String,
    pub tokens7d_total_label: String,
    pub tokens7d_today_label: String,
    pub tokens7d_coverage_label: String,
    pub chart_mid_label: String,
    pub chart_max_label: String,
    pub daily_bars: Vec<DailyTokenBarRow>,
    pub default_active_day_index: i32,
    pub perf_rows: Vec<AgentPerfRow>,
    pub recent_items: Vec<DashboardJobItem>,
    pub attention_items: Vec<AttentionItem>,
}

pub(crate) fn opt_sum_u64(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.saturating_add(y)),
        (Some(x), None) => Some(x),
        (None, Some(y)) => Some(y),
        (None, None) => None,
    }
}

pub(crate) fn opt_add_into(slot: &mut Option<u64>, add: Option<u64>) {
    if let Some(v) = add {
        *slot = Some(slot.unwrap_or(0).saturating_add(v));
    }
}

pub(crate) fn resolve_uncached_input(tokens: &UsageReportTokens) -> Option<u64> {
    if let Some(u) = tokens.uncached_input {
        return Some(u);
    }
    match (tokens.input, tokens.cached) {
        (Some(0), None) => Some(0),
        (Some(i), Some(c)) if c <= i => Some(i - c),
        _ => None,
    }
}

pub(crate) struct DailyBarSeed {
    pub day_key: String,
    pub weekday_label: String,
    pub date_label: String,
    pub is_today: bool,
    pub total: Option<u64>,
    pub input: Option<u64>,
    pub cached: Option<u64>,
    pub output: Option<u64>,
    pub cost_usd: Option<f64>,
}

pub(crate) fn map_daily_token_bar_rows(
    seeds: &[DailyBarSeed],
    total_scale_max: u64,
    max_comp: u64,
) -> Vec<DailyTokenBarRow> {
    let ratio_of = |val: Option<u64>, denom: u64| -> f32 {
        if denom == 0 {
            0.0
        } else {
            val.map(|v| (v as f64 / denom as f64).clamp(0.0, 1.0) as f32)
                .unwrap_or(0.0)
        }
    };
    seeds
        .iter()
        .map(|s| DailyTokenBarRow {
            day_key: s.day_key.clone().into(),
            weekday_label: s.weekday_label.clone().into(),
            date_label: s.date_label.clone().into(),
            total_label: format_opt_token_compact(s.total).into(),
            input_label: format_opt_token_compact(s.input).into(),
            cached_label: format_opt_token_compact(s.cached).into(),
            output_label: format_opt_token_compact(s.output).into(),
            cost_label: format_usd(s.cost_usd).into(),
            total_ratio: ratio_of(s.total, total_scale_max),
            input_ratio: ratio_of(s.input, max_comp),
            cached_ratio: ratio_of(s.cached, max_comp),
            output_ratio: ratio_of(s.output, max_comp),
            is_today: s.is_today,
        })
        .collect()
}

/// Formats token reporting coverage notice when any runs did not report token counts.
pub fn format_usage_coverage(reported_runs: u64, unreported_runs: u64, english: bool) -> String {
    if unreported_runs == 0 {
        return String::new();
    }
    if reported_runs == 0 {
        if english {
            format!("{unreported_runs} runs did not report tokens")
        } else {
            format!("{unreported_runs} lần chạy không báo cáo token")
        }
    } else if english {
        format!("{reported_runs} runs reported · {unreported_runs} unreported")
    } else {
        format!("{reported_runs} lượt có token · {unreported_runs} không báo")
    }
}

/// Builds 7-day bar rows and chart headers for Dashboard from `UsageReport` and/or `FleetCache` runs.
pub fn build_dashboard_daily_bars(
    cache: &FleetCache,
    usage_report: Option<&UsageReport>,
    now_ms: u64,
    english: bool,
) -> (Vec<DailyTokenBarRow>, String, String, String, String, String) {
    let today_key = agent_fleet_core::core::local_day_from_ms(now_ms);
    let anchor_noon = noon_anchor_ms(now_ms);

    let report_by_day: HashMap<&str, &UsageReportDailyRow> = usage_report
        .map(|r| r.daily.iter().map(|d| (d.day.as_str(), d)).collect())
        .unwrap_or_default();

    struct DayBucket {
        day_key: String,
        weekday: String,
        date_label: String,
        is_today: bool,
        total: Option<u64>,
        input: Option<u64>,
        uncached_input: Option<u64>,
        cached: Option<u64>,
        output: Option<u64>,
        cost_usd: Option<f64>,
        reported_runs: u64,
        unreported_runs: u64,
    }

    let mut buckets: Vec<DayBucket> = Vec::with_capacity(7);
    let mut bucket_index: HashMap<String, usize> = HashMap::with_capacity(7);
    for offset in (0..7).rev() {
        let day_ms = anchor_noon.saturating_sub(offset * 86_400_000);
        let day_key = agent_fleet_core::core::local_day_from_ms(day_ms);
        let (weekday, date_label) = day_key_labels(&day_key, english);
        let idx = buckets.len();
        bucket_index.insert(day_key.clone(), idx);
        buckets.push(DayBucket {
            is_today: day_key == today_key,
            day_key,
            weekday,
            date_label,
            total: None,
            input: None,
            uncached_input: None,
            cached: None,
            output: None,
            cost_usd: None,
            reported_runs: 0,
            unreported_runs: 0,
        });
    }

    // Aggregate runs from cache first so tests / offline cache work even without `usage_report`.
    for run in cache.runs_by_task.values().flatten() {
        let Some(started) = run.started_at.filter(|&ts| ts > 0) else {
            continue;
        };
        let key = agent_fleet_core::core::local_day_from_ms(started);
        let Some(&idx) = bucket_index.get(&key) else {
            continue;
        };
        let b = &mut buckets[idx];
        if run.input_tokens.is_none() && run.output_tokens.is_none() {
            b.unreported_runs += 1;
        } else {
            b.reported_runs += 1;
            opt_add_into(&mut b.input, run.input_tokens);
            opt_add_into(&mut b.uncached_input, run.input_tokens);
            opt_add_into(&mut b.output, run.output_tokens);
            let run_tot = opt_sum_u64(run.input_tokens, run.output_tokens);
            opt_add_into(&mut b.total, run_tot);
        }
    }

    // Overlay authoritative `usage_report.daily` entries when present.
    for b in &mut buckets {
        if let Some(d) = report_by_day.get(b.day_key.as_str()) {
            let t = &d.metrics.tokens;
            let report_tot = t.total.or_else(|| opt_sum_u64(t.input, t.output));
            if report_tot.is_some() || d.metrics.runs > 0 {
                b.input = t.input;
                b.uncached_input = resolve_uncached_input(t);
                b.cached = t.cached;
                b.output = t.output;
                b.total = report_tot;
                b.cost_usd = d.metrics.cost.market_usd;
                if report_tot.is_some() {
                    b.reported_runs = d.metrics.runs.max(1);
                    b.unreported_runs = 0;
                } else {
                    b.reported_runs = 0;
                    b.unreported_runs = d.metrics.runs;
                }
            }
        }
    }

    let max_total_val = buckets.iter().filter_map(|b| b.total).max().unwrap_or(0);
    let any_reported = buckets.iter().any(|b| b.total.is_some());
    let chart_scale_max = if any_reported { max_total_val.max(100) } else { 0 };
    let max_comp = buckets
        .iter()
        .flat_map(|b| [b.uncached_input.or(b.input), b.cached, b.output])
        .flatten()
        .max()
        .unwrap_or(0);

    let mut total_7d: Option<u64> = None;
    let mut total_reported_runs = 0u64;
    let mut total_unreported_runs = 0u64;
    for b in &buckets {
        opt_add_into(&mut total_7d, b.total);
        total_reported_runs += b.reported_runs;
        total_unreported_runs += b.unreported_runs;
    }

    let seeds: Vec<DailyBarSeed> = buckets
        .iter()
        .map(|b| DailyBarSeed {
            day_key: b.day_key.clone(),
            weekday_label: b.weekday.clone(),
            date_label: b.date_label.clone(),
            is_today: b.is_today,
            total: b.total,
            input: b.uncached_input.or(b.input),
            cached: b.cached,
            output: b.output,
            cost_usd: b.cost_usd,
        })
        .collect();
    let bars = map_daily_token_bar_rows(&seeds, chart_scale_max, max_comp);

    let tokens7d_total_label = format_opt_token_compact(total_7d);
    let tokens7d_today_label = buckets
        .last()
        .filter(|b| b.total.is_some())
        .map(|b| {
            let in_lbl = format_opt_token_compact(b.input);
            let out_lbl = format_opt_token_compact(b.output);
            if english {
                format!("Today: {in_lbl} in · {out_lbl} out")
            } else {
                format!("Hôm nay: {in_lbl} vào · {out_lbl} ra")
            }
        })
        .unwrap_or_default();

    let tokens7d_coverage_label =
        format_usage_coverage(total_reported_runs, total_unreported_runs, english);

    let (chart_max_label, chart_mid_label) = if chart_scale_max > 0 {
        (
            format_opt_token_compact(Some(chart_scale_max)),
            format_opt_token_compact(Some(chart_scale_max / 2)),
        )
    } else {
        (String::new(), String::new())
    };

    (
        bars,
        tokens7d_total_label,
        tokens7d_today_label,
        tokens7d_coverage_label,
        chart_mid_label,
        chart_max_label,
    )
}

/// Selects the peak non-zero day index (tie-breaking toward the latest day) for default chart focus.
pub(crate) fn pick_default_active_day_index(bars: &[DailyTokenBarRow]) -> i32 {
    bars.iter()
        .enumerate()
        .filter_map(|(idx, b)| {
            let peak_comp = b.input_ratio.max(b.cached_ratio).max(b.output_ratio);
            let score = if b.total_ratio > 0.0 {
                b.total_ratio
            } else {
                peak_comp
            };
            (score > 0.0).then_some((idx, score))
        })
        .max_by(|(idx_a, sa), (idx_b, sb)| sa.total_cmp(sb).then_with(|| idx_a.cmp(idx_b)))
        .map(|(idx, _)| idx as i32)
        .unwrap_or(-1)
}

fn tool_attention_entry(tool: &DashboardTool, english: bool) -> Option<AttentionItem> {
    let short = short_agent_name(&tool.agent);
    let check = tool.last_check.as_ref();
    if !tool.installed {
        return Some(AttentionItem {
            id: format!("tool-{}", tool.agent).into(),
            title: format!(
                "{short} · {}",
                if english { "Not installed" } else { "Chưa cài" }
            )
            .into(),
            detail: if english {
                "CLI binary not detected on PATH"
            } else {
                "Chưa tìm thấy tệp thực thi CLI"
            }
            .into(),
            tone: "bad".into(),
            action_label: if english { "Open" } else { "Mở" }.into(),
            target_kind: "agent".into(),
            target_id: tool.agent.clone().into(),
        });
    }
    let check = check?;
    if check.status == "error" {
        let detail = check
            .probes
            .iter()
            .find(|p| !p.ok && !p.summary.trim().is_empty())
            .map(|p| p.summary.clone())
            .unwrap_or_else(|| {
                if english {
                    "Last check failed"
                } else {
                    "Lần kiểm tra trước bị lỗi"
                }
                .into()
            });
        return Some(AttentionItem {
            id: format!("tool-{}", tool.agent).into(),
            title: format!(
                "{short} · {}",
                if english { "Check error" } else { "Lỗi kiểm tra" }
            )
            .into(),
            detail: detail.into(),
            tone: "bad".into(),
            action_label: if english { "Open" } else { "Mở" }.into(),
            target_kind: "agent".into(),
            target_id: tool.agent.clone().into(),
        });
    }
    if check.status == "needs-login" {
        return Some(AttentionItem {
            id: format!("tool-{}", tool.agent).into(),
            title: format!(
                "{short} · {}",
                if english {
                    "Needs login"
                } else {
                    "Cần đăng nhập"
                }
            )
            .into(),
            detail: if english {
                "Authenticate CLI before dispatching tasks"
            } else {
                "Đăng nhập CLI trước khi giao việc"
            }
            .into(),
            tone: "warn".into(),
            action_label: if english { "Open" } else { "Mở" }.into(),
            target_kind: "agent".into(),
            target_id: tool.agent.clone().into(),
        });
    }

    // Low-quota tools <= 15% (or < 25% warning).
    let lowest_win = check
        .quota_windows
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .filter(|w| w.remaining_pct.is_some_and(f64::is_finite))
        .min_by(|a, b| a.remaining_pct.unwrap().total_cmp(&b.remaining_pct.unwrap()));
    if let Some(win) = lowest_win {
        let pct = win.remaining_pct.unwrap();
        if pct <= 15.0 || pct < 25.0 {
            let tone = if pct <= 15.0 { "bad" } else { "warn" };
            let detail = if pct <= 0.0 {
                if english {
                    format!("{} quota exhausted", quota_window_label(&win.window, true))
                } else {
                    format!("Hết hạn mức {}", quota_window_label(&win.window, false))
                }
            } else if english {
                format!(
                    "{} · {} {}% left",
                    format_quota_group(&win.group),
                    quota_window_label(&win.window, true),
                    format_decimal(pct.round())
                )
            } else {
                format!(
                    "{} · {} còn {}%",
                    format_quota_group(&win.group),
                    quota_window_label(&win.window, false),
                    format_decimal(pct.round())
                )
            };
            return Some(AttentionItem {
                id: format!("tool-{}", tool.agent).into(),
                title: format!(
                    "{short} · {}",
                    if english { "Low quota" } else { "Hạn mức thấp" }
                )
                .into(),
                detail: detail.into(),
                tone: tone.into(),
                action_label: if english { "Open" } else { "Mở" }.into(),
                target_kind: "agent".into(),
                target_id: tool.agent.clone().into(),
            });
        }
    }

    if let Some(pool) = check
        .key_pools
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .find(|p| p.exhausted > 0 || p.remaining_pct.is_some_and(|r| r < 25.0))
    {
        let critical =
            pool.remaining_pct.is_some_and(|r| r <= 15.0) || (pool.ok == 0 && pool.total > 0);
        return Some(AttentionItem {
            id: format!("tool-{}", tool.agent).into(),
            title: format!("{short} · {}", pool.name).into(),
            detail: format!(
                "{}/{} {}",
                pool.ok,
                pool.total,
                if english { "keys active" } else { "key còn dùng" }
            )
            .into(),
            tone: if critical { "bad" } else { "warn" }.into(),
            action_label: if english { "Open" } else { "Mở" }.into(),
            target_kind: "agent".into(),
            target_id: tool.agent.clone().into(),
        });
    }
    None
}

/// Builds the full dashboard view model (Today card, active/recent lists, 7d chart, perf, alerts).
pub fn build_dashboard_view(
    cache: &FleetCache,
    snapshot: Option<&DashboardSnapshot>,
    stats: &[AgentStats],
    usage_report: Option<&UsageReport>,
    now_ms: u64,
    english: bool,
) -> DashboardViewSummary {
    let today_day = agent_fleet_core::core::local_day_from_ms(now_ms);
    let today_tasks: Vec<&Task> = cache
        .tasks
        .iter()
        .filter(|t| {
            t.created_at > 0 && agent_fleet_core::core::local_day_from_ms(t.created_at) == today_day
        })
        .collect();

    let running_today = today_tasks
        .iter()
        .filter(|t| matches!(t.status.as_str(), "running" | "taken_over"))
        .count();
    let review_today = today_tasks.iter().filter(|t| t.status == "review").count();
    let done_today = today_tasks
        .iter()
        .filter(|t| matches!(t.status.as_str(), "done" | "merged"))
        .count();
    let failed_today = today_tasks
        .iter()
        .filter(|t| matches!(t.status.as_str(), "failed" | "timeout"))
        .count();
    let queued_today = today_tasks.iter().filter(|t| t.status == "queued").count();
    let quota_today = today_tasks.iter().filter(|t| t.status == "quota").count();

    let mut today_files_sum: Option<u64> = if today_tasks.is_empty() { Some(0) } else { None };
    for t in &today_tasks {
        if let Some(fc) = cache.file_counts.get(&t.id) {
            today_files_sum = Some(today_files_sum.unwrap_or(0).saturating_add(fc.files));
        } else if let Some(snap) = t.files_snapshot.as_ref() {
            today_files_sum = Some(today_files_sum.unwrap_or(0).saturating_add(snap.len() as u64));
        }
    }
    let today_files_label = today_files_sum
        .map(|n| n.to_string())
        .unwrap_or_else(|| "—".into());

    let mut today_parts = Vec::new();
    if running_today > 0 {
        today_parts.push(format!(
            "{running_today} {}",
            if english { "running" } else { "đang chạy" }
        ));
    }
    if review_today > 0 {
        today_parts.push(format!(
            "{review_today} {}",
            if english { "to review" } else { "chờ duyệt" }
        ));
    }
    if done_today > 0 {
        today_parts.push(format!(
            "{done_today} {}",
            if english { "done" } else { "xong" }
        ));
    }
    if failed_today > 0 {
        today_parts.push(format!(
            "{failed_today} {}",
            if english { "failed" } else { "lỗi" }
        ));
    }
    if queued_today > 0 {
        today_parts.push(format!(
            "{queued_today} {}",
            if english { "queued" } else { "đang chờ" }
        ));
    }
    let today_caption_label = if today_tasks.is_empty() {
        if english {
            "No jobs today yet"
        } else {
            "Chưa có việc nào hôm nay"
        }
        .into()
    } else if today_parts.is_empty() {
        format!(
            "{} {}",
            today_tasks.len(),
            if english { "jobs" } else { "việc" }
        )
    } else {
        today_parts.join(" · ")
    };

    let ok_bucket = running_today + done_today;
    let warn_bucket = review_today + queued_today + quota_today;
    let bad_bucket = failed_today;
    let total_buckets = ok_bucket + warn_bucket + bad_bucket;
    let (today_ok_ratio, today_warn_ratio, today_bad_ratio) = if total_buckets > 0 {
        let denom = total_buckets as f32;
        (
            ok_bucket as f32 / denom,
            warn_bucket as f32 / denom,
            bad_bucket as f32 / denom,
        )
    } else {
        (0.0, 0.0, 0.0)
    };

    let (
        daily_bars,
        tokens7d_total_label,
        tokens7d_today_label,
        tokens7d_coverage_label,
        chart_mid_label,
        chart_max_label,
    ) = build_dashboard_daily_bars(cache, usage_report, now_ms, english);
    let default_active_day_index = pick_default_active_day_index(&daily_bars);

    let today_tokens_label = daily_bars
        .last()
        .map(|b| b.total_label.to_string())
        .unwrap_or_else(|| "—".into());

    let mut active_tasks: Vec<&Task> = cache
        .tasks
        .iter()
        .filter(|t| matches!(t.status.as_str(), "running" | "taken_over" | "queued"))
        .collect();
    active_tasks.sort_by(|a, b| {
        let rank_a = if a.status == "queued" { 1 } else { 0 };
        let rank_b = if b.status == "queued" { 1 } else { 0 };
        rank_a
            .cmp(&rank_b)
            .then_with(|| a.created_at.cmp(&b.created_at))
            .then_with(|| a.id.cmp(&b.id))
    });
    let running_items: Vec<DashboardJobItem> = active_tasks
        .iter()
        .map(|t| {
            let latest_run = cache
                .runs_by_task
                .get(&t.id)
                .and_then(|list| list.iter().max_by_key(|r| r.attempt));
            let st_ui = status_meta(&t.status, english);
            let mut meta_parts = Vec::new();
            if t.status == "queued" {
                meta_parts.push(if english { "queued" } else { "đang chờ" }.into());
            } else if let Some(started) = latest_run.and_then(|r| r.started_at) {
                meta_parts.push(format_duration_ms(now_ms.saturating_sub(started)));
            }
            if let Some(fc) = cache.file_counts.get(&t.id) {
                meta_parts.push(format!(
                    "{} {}",
                    fc.files,
                    if english { "files" } else { "tệp" }
                ));
            }
            if let Some(model) = latest_run
                .and_then(|r| r.reported_model.as_deref().or(r.model.as_deref()))
                .filter(|m| !m.trim().is_empty())
            {
                meta_parts.push(model.to_string());
            }
            DashboardJobItem {
                id: t.id.clone().into(),
                title: t.title.clone().into(),
                agent: t.agent.clone().into(),
                agent_short: short_agent_name(&t.agent).into(),
                status: t.status.clone().into(),
                status_label: st_ui.label.into(),
                status_tone: st_ui.tone.into(),
                meta_label: meta_parts.join(" · ").into(),
                diff_add_label: "".into(),
                diff_del_label: "".into(),
            }
        })
        .collect();

    let mut finished_tasks: Vec<&Task> = cache
        .tasks
        .iter()
        .filter(|t| {
            t.finished_at.is_some()
                && !matches!(t.status.as_str(), "running" | "queued" | "taken_over")
        })
        .collect();
    finished_tasks.sort_by(|a, b| {
        b.finished_at
            .unwrap_or(0)
            .cmp(&a.finished_at.unwrap_or(0))
            .then_with(|| a.id.cmp(&b.id))
    });
    let last_finished_label = finished_tasks
        .first()
        .and_then(|t| t.finished_at)
        .map(format_hm_ms)
        .unwrap_or_default();

    let recent_items: Vec<DashboardJobItem> = finished_tasks
        .iter()
        .take(12)
        .map(|t| {
            let latest_run = cache
                .runs_by_task
                .get(&t.id)
                .and_then(|list| list.iter().max_by_key(|r| r.attempt));
            let st_ui = status_meta(&t.status, english);
            let dur = format_duration_label(t, latest_run);
            let (meta_label, add_lbl, del_lbl) = if let Some(fc) = cache.file_counts.get(&t.id) {
                let mut m = format!(
                    "{dur} · {} {}",
                    fc.files,
                    if english { "files" } else { "tệp" }
                );
                if fc.added > 0 || fc.removed > 0 {
                    m.push_str(" ·");
                    (m, fc.added.to_string(), fc.removed.to_string())
                } else {
                    (m, String::new(), String::new())
                }
            } else if let Some(snap) = t.files_snapshot.as_ref().filter(|s| !s.is_empty()) {
                let added: u64 = snap.iter().map(|f| f.added).sum();
                let removed: u64 = snap.iter().map(|f| f.removed).sum();
                let mut m = format!(
                    "{dur} · {} {}",
                    snap.len(),
                    if english { "files" } else { "tệp" }
                );
                if added > 0 || removed > 0 {
                    m.push_str(" ·");
                    (m, added.to_string(), removed.to_string())
                } else {
                    (m, String::new(), String::new())
                }
            } else {
                (dur, String::new(), String::new())
            };
            DashboardJobItem {
                id: t.id.clone().into(),
                title: t.title.clone().into(),
                agent: t.agent.clone().into(),
                agent_short: short_agent_name(&t.agent).into(),
                status: t.status.clone().into(),
                status_label: st_ui.label.into(),
                status_tone: st_ui.tone.into(),
                meta_label: meta_label.into(),
                diff_add_label: add_lbl.into(),
                diff_del_label: del_lbl.into(),
            }
        })
        .collect();

    let cutoff_7d = now_ms.saturating_sub(7 * 86_400_000);
    let usage_tokens_by_agent: HashMap<&str, Option<u64>> = usage_report
        .map(|u| {
            u.by_agent
                .iter()
                .map(|r| {
                    let tot = r
                        .metrics
                        .tokens
                        .total
                        .or_else(|| opt_sum_u64(r.metrics.tokens.input, r.metrics.tokens.output));
                    (r.agent.as_str(), tot)
                })
                .collect()
        })
        .unwrap_or_default();

    let mut run_tokens_by_agent: HashMap<&str, Option<u64>> = HashMap::new();
    for run in cache.runs_by_task.values().flatten() {
        if run.started_at.is_some_and(|ts| ts >= cutoff_7d) {
            let tok = opt_sum_u64(run.input_tokens, run.output_tokens);
            let slot = run_tokens_by_agent.entry(run.agent.as_str()).or_insert(None);
            opt_add_into(slot, tok);
        }
    }

    let mut sorted_stats: Vec<&AgentStats> = stats.iter().collect();
    sorted_stats.sort_by(|a, b| b.runs.cmp(&a.runs).then_with(|| a.agent.cmp(&b.agent)));
    let perf_rows: Vec<AgentPerfRow> = sorted_stats
        .into_iter()
        .map(|s| {
            let tok = usage_tokens_by_agent
                .get(s.agent.as_str())
                .copied()
                .flatten()
                .or_else(|| run_tokens_by_agent.get(s.agent.as_str()).copied().flatten());
            AgentPerfRow {
                agent: s.agent.clone().into(),
                title: short_agent_name(&s.agent).into(),
                runs_label: s.runs.to_string().into(),
                success_label: s
                    .success_rate
                    .filter(|v| v.is_finite())
                    .map(|r| format!("{}%", format_decimal((r * 1000.0).round() / 10.0)))
                    .unwrap_or_else(|| "—".into())
                    .into(),
                avg_time_label: s
                    .avg_duration_ms
                    .filter(|v| v.is_finite())
                    .map(|ms| format_duration_ms(ms.round() as u64))
                    .unwrap_or_else(|| "—".into())
                    .into(),
                tokens_label: format_opt_token_compact(tok).into(),
            }
        })
        .collect();

    let mut attention_items: Vec<AttentionItem> = Vec::new();
    if let Some(snap) = snapshot {
        for tool in &snap.tools {
            if let Some(item) = tool_attention_entry(tool, english) {
                attention_items.push(item);
            }
        }
    }
    let mut failed_tasks: Vec<&Task> = cache
        .tasks
        .iter()
        .filter(|t| matches!(t.status.as_str(), "failed" | "timeout" | "quota"))
        .collect();
    failed_tasks.sort_by(|a, b| {
        b.finished_at
            .unwrap_or(b.created_at)
            .cmp(&a.finished_at.unwrap_or(a.created_at))
            .then_with(|| a.id.cmp(&b.id))
    });
    for task in failed_tasks {
        let st_ui = status_meta(&task.status, english);
        let when = format_hm_ms(task.finished_at.unwrap_or(task.created_at));
        let detail = if when.is_empty() {
            st_ui.label.to_string()
        } else {
            format!("{} · {when}", st_ui.label)
        };
        attention_items.push(AttentionItem {
            id: format!("task-{}", task.id).into(),
            title: task.title.clone().into(),
            detail: detail.into(),
            tone: "bad".into(),
            action_label: if english { "Open" } else { "Mở" }.into(),
            target_kind: "task".into(),
            target_id: task.id.clone().into(),
        });
    }
    let review_tasks: Vec<&Task> = cache
        .tasks
        .iter()
        .filter(|t| t.status == "review")
        .collect();
    if !review_tasks.is_empty() {
        if review_tasks.len() == 1 {
            let t = review_tasks[0];
            attention_items.push(AttentionItem {
                id: format!("review-{}", t.id).into(),
                title: t.title.clone().into(),
                detail: if english {
                    "Awaiting review"
                } else {
                    "Chờ duyệt"
                }
                .into(),
                tone: "warn".into(),
                action_label: if english { "Open" } else { "Mở" }.into(),
                target_kind: "task".into(),
                target_id: t.id.clone().into(),
            });
        } else {
            attention_items.push(AttentionItem {
                id: "review-pending".into(),
                title: if english {
                    format!("{} jobs to review", review_tasks.len())
                } else {
                    format!("{} việc chờ duyệt", review_tasks.len())
                }
                .into(),
                detail: if english {
                    "Pending verdict or merge"
                } else {
                    "Đang chờ đánh giá hoặc merge"
                }
                .into(),
                tone: "warn".into(),
                action_label: if english { "Open Jobs" } else { "Mở Jobs" }.into(),
                target_kind: "page".into(),
                target_id: "jobs".into(),
            });
        }
    }

    DashboardViewSummary {
        projects_count_label: cache.plans.len().to_string(),
        today_tasks_label: today_tasks.len().to_string(),
        today_running_count: running_today as i32,
        today_review_count: review_today as i32,
        today_done_count: done_today as i32,
        today_failed_count: failed_today as i32,
        today_tokens_label,
        today_files_label,
        today_caption_label,
        today_ok_ratio,
        today_warn_ratio,
        today_bad_ratio,
        running_items,
        last_finished_label,
        tokens7d_total_label,
        tokens7d_today_label,
        tokens7d_coverage_label,
        chart_mid_label,
        chart_max_label,
        daily_bars,
        default_active_day_index,
        perf_rows,
        recent_items,
        attention_items,
    }
}

/// Renders all `DashboardState` properties from `AppController` and `FleetCache`.
pub fn render(ctrl: &AppController, app: &App) {
    let english = ctrl.english();
    let now_ms = ctrl.effective_now_ms();
    let (kpis, dash_view, tool_rows) = ctrl.with_cache(|cache| {
        let kpis = build_dashboard_kpis(cache, ctrl.dash_snapshot.as_ref(), now_ms, english);
        let fallback_stats;
        let effective_stats: &[AgentStats] = match ctrl.stats_cache.as_deref() {
            Some(s) => s,
            None => {
                fallback_stats =
                    compute_stats_from_cache(cache, Some(now_ms.saturating_sub(7 * 86_400_000)));
                &fallback_stats
            }
        };
        let report_ref = ctrl.dash_usage_report.as_ref().or_else(|| {
            if ctrl.usage_days == 7 {
                ctrl.usage_report.as_ref()
            } else {
                None
            }
        });
        let view = build_dashboard_view(
            cache,
            ctrl.dash_snapshot.as_ref(),
            effective_stats,
            report_ref,
            now_ms,
            english,
        );
        let tools = to_dashboard_tool_rows_with_context(
            ctrl.dash_snapshot.as_ref(),
            effective_stats,
            &cache.tasks,
            ctrl.dash_checking_agent.as_deref(),
            ctrl.dash_checking_all,
            english,
        );
        (kpis, view, tools)
    });

    let dash = app.global::<DashboardState>();
    dash.set_tools(ModelRc::new(VecModel::from(tool_rows)));
    dash.set_projects_count_label(dash_view.projects_count_label.into());
    dash.set_today_tasks_label(dash_view.today_tasks_label.into());
    dash.set_today_runs_label(kpis.today_runs_label.into());
    dash.set_today_detail_label(kpis.today_detail_label.into());
    dash.set_active_jobs_label(kpis.active_jobs_label.into());
    dash.set_active_jobs_detail(kpis.active_jobs_detail.into());
    dash.set_needs_attention_label(kpis.needs_attention_label.into());
    dash.set_needs_attention_detail(kpis.needs_attention_detail.into());
    dash.set_needs_attention_tone(kpis.needs_attention_tone.into());
    dash.set_checked_at_label(kpis.checked_at_label.into());

    dash.set_today_running_count(dash_view.today_running_count);
    dash.set_today_review_count(dash_view.today_review_count);
    dash.set_today_done_count(dash_view.today_done_count);
    dash.set_today_failed_count(dash_view.today_failed_count);
    dash.set_today_tokens_label(dash_view.today_tokens_label.into());
    dash.set_today_files_label(dash_view.today_files_label.into());
    dash.set_today_caption_label(dash_view.today_caption_label.into());
    dash.set_today_ok_ratio(dash_view.today_ok_ratio);
    dash.set_today_warn_ratio(dash_view.today_warn_ratio);
    dash.set_today_bad_ratio(dash_view.today_bad_ratio);

    dash.set_running_items(ModelRc::new(VecModel::from(dash_view.running_items)));
    dash.set_last_finished_label(dash_view.last_finished_label.into());
    dash.set_tokens7d_total_label(dash_view.tokens7d_total_label.into());
    dash.set_tokens7d_today_label(dash_view.tokens7d_today_label.into());
    dash.set_tokens7d_coverage_label(dash_view.tokens7d_coverage_label.into());
    dash.set_chart_mid_label(dash_view.chart_mid_label.into());
    dash.set_chart_max_label(dash_view.chart_max_label.into());
    let daily_bars_model = ModelRc::new(VecModel::from(dash_view.daily_bars));
    dash.set_daily_bars(daily_bars_model.clone());
    dash.set_daily_token_bars(daily_bars_model);
    dash.set_default_active_day_index(dash_view.default_active_day_index);
    dash.set_perf_rows(ModelRc::new(VecModel::from(dash_view.perf_rows)));
    dash.set_recent_items(ModelRc::new(VecModel::from(dash_view.recent_items)));
    dash.set_attention_items(ModelRc::new(VecModel::from(dash_view.attention_items)));
    dash.set_loading(ctrl.dash_loading);
    dash.set_error_message(ctrl.dash_error.as_str().into());
}

/// Fetches dashboard snapshot, 7-day stats, usage report, active agent catalog, and observability.
pub fn trigger_fetch(ctrl: &mut AppController, app: &App) {
    ctrl.dash_loaded_once = true;
    if let Some(demo) = ctrl.demo_data.as_ref() {
        ctrl.dash_snapshot = Some(demo.dashboard.clone());
        ctrl.stats_cache = Some(demo.stats.clone());
        ctrl.dash_usage_report = Some(demo.usage_report.clone());
        ctrl.usage_obs = Some(demo.observability.clone());
        ctrl.dash_catalog = demo.models_by_agent.clone();
        ctrl.dash_loading = false;
        ctrl.dash_error.clear();
        super::settings::render_sidebar_hardware(ctrl, app);
        render(ctrl, app);
        super::agents::render(ctrl, app);
        return;
    }
    if let Some(bus_tx) = ctrl.bus_tx.as_ref() {
        let _ = bus_tx.send(BusCommand::RefreshAll);
    }
    ctrl.dash_gen = ctrl.dash_gen.wrapping_add(1);
    let gen_id = ctrl.dash_gen;
    ctrl.dash_loading = true;
    ctrl.dash_error.clear();
    render(ctrl, app);
    super::agents::render(ctrl, app);

    let dir = ctrl.directory.clone();
    let tx = ctrl.event_tx.clone();
    std::thread::spawn(move || {
        let (snapshot, stats, usage_report) = match Backend::from_directory(&dir) {
            Ok(client) => std::thread::scope(|s| {
                let h_dash = s.spawn(|| client.dashboard().map_err(|e| format!("{e:#}")));
                let h_stats = s.spawn(|| fetch_stats(&client, 7));
                let h_usage = s.spawn(|| client.usage_report(7).map_err(|e| format!("{e:#}")));
                (
                    h_dash
                        .join()
                        .unwrap_or_else(|_| Err("dashboard worker panicked".into())),
                    h_stats
                        .join()
                        .unwrap_or_else(|_| Err("stats worker panicked".into())),
                    h_usage
                        .join()
                        .unwrap_or_else(|_| Err("usage worker panicked".into())),
                )
            }),
            Err(e) => {
                let msg = format!("{e:#}");
                (Err(msg.clone()), Err(msg.clone()), Err(msg))
            }
        };
        let _ = tx.send(UiEvent::DashboardLoaded {
            generation: gen_id,
            snapshot,
            stats,
            usage_report,
            observability: None,
        });
    });

    let selected_agent = ctrl.dash_catalog_agent.clone();
    super::agents::trigger_catalog_fetch(ctrl, app, &selected_agent);
    // Fetch observability separately so a cold log scan never delays DashboardLoaded.
    ctrl.trigger_observability_poll();
}

/// Selects a task, ensures its plan/filters don't hide it, opens compact detail if narrow, and navigates to Jobs.
pub fn open_task(ctrl: &Rc<RefCell<AppController>>, app: &App, id: &str) {
    let task_id = id.to_string();
    {
        let mut st = ctrl.borrow_mut();
        let found_plan_id = st.with_cache(|cache| {
            cache
                .tasks
                .iter()
                .find(|t| t.id == task_id)
                .map(|t| t.plan_id.clone())
        });
        if let Some(pid) = found_plan_id
            && !st.all_plans_selected
            && st.selected_plan_id.as_deref() != Some(pid.as_str())
        {
            st.selected_plan_id = Some(pid.clone());
            let _ = st.prefs_store.set_selected_plan(Some(pid));
        }
        let visible_with_filters = st.with_cache(|cache| {
            let plan_filter = if st.all_plans_selected {
                None
            } else {
                st.selected_plan_id.as_deref()
            };
            super::jobs::filter_tasks(&cache.tasks, plan_filter, &st.status_filter, &st.search_query)
                .iter()
                .any(|t| t.id == task_id)
        });
        if !visible_with_filters {
            st.status_filter = "all".into();
            st.search_query.clear();
            let jobs_ui = app.global::<JobsState>();
            jobs_ui.set_status_filter("all".into());
            jobs_ui.set_search_query("".into());
        }
        st.selected_job_id = Some(task_id);
        st.selected_run_idx = 0;
        st.render_from_cache(app);
    }
    if app.global::<ThemeTokens>().get_viewport_width() < 1100.0 {
        app.global::<ShellState>().set_compact_detail_open(true);
    }
    ctrl.borrow_mut().navigate_to_page(app, "jobs");
}

/// Registers all `DashboardState` Slint callbacks.
pub fn register(app: &App, ctrl: &Rc<RefCell<AppController>>) {
    let dash = app.global::<DashboardState>();

    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        dash.on_refresh(move || {
            let Some(app) = weak.upgrade() else { return; };
            trigger_fetch(&mut c.borrow_mut(), &app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        dash.on_open_agent_cli(move |agent| {
            let Some(app) = weak.upgrade() else { return; };
            let agent_s = agent.trim().to_string();
            c.borrow_mut().navigate_to_page(&app, "agents");
            if !agent_s.is_empty() {
                super::agents::open_agent_detail(&mut c.borrow_mut(), &app, &agent_s);
            }
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        dash.on_open_task(move |id| {
            let Some(app) = weak.upgrade() else { return; };
            open_task(&c, &app, id.as_str());
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        dash.on_open_page(move |page| {
            let Some(app) = weak.upgrade() else { return; };
            c.borrow_mut().navigate_to_page(&app, page.as_str());
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::build_demo_data;
    use agent_fleet_core::protocol::{DashboardAccount, DashboardBalance, DashboardCheck};

    #[test]
    fn dashboard_tool_mapper_preserves_none_distinct_from_zero() {
        let tool_zero = DashboardTool {
            agent: "agy".into(),
            title: "AGY".into(),
            configured_bin: None,
            installed: true,
            last_check: Some(DashboardCheck {
                checked_at: 1_794_700_000_000,
                status: "ready".into(),
                version: None,
                account: DashboardAccount::default(),
                quota: DashboardBalance::default(),
                credits: DashboardBalance {
                    remaining: Some(0.0),
                    unit: Some("credits".into()),
                    reset_at: None,
                    source: "test".into(),
                    reason: None,
                },
                details: None,
                quotas: None,
                plan: None,
                current_model: None,
                models: None,
                quota_windows: None,
                key_pools: None,
                highlights: None,
                probes: vec![],
            }),
            suggestions: vec![],
        };
        let snap = DashboardSnapshot {
            generated_at: 1,
            tools: vec![tool_zero],
            terminal_sessions: vec![],
        };
        let dash_rows = to_dashboard_tool_rows(Some(&snap), None, false, true);
        assert_eq!(dash_rows[0].account_label.as_str(), "—");
        assert_eq!(dash_rows[0].quota_label.as_str(), "—");
        assert_eq!(dash_rows[0].credits_label.as_str(), "0");
    }

    #[test]
    fn dashboard_tool_rows_populate_extended_fields_and_preserve_null_stats() {
        let demo = build_demo_data();
        let mut stats = demo.stats.clone();
        stats.retain(|s| s.agent != "opencode" && s.agent != "dsh");
        stats.push(AgentStats {
            agent: "dsh".into(),
            runs: 0,
            success_rate: Some(0.0),
            avg_duration_ms: Some(0.0),
            retry_rate: Some(0.0),
            merge_rate: Some(0.0),
            cost_usd: Some(0.0),
        });
        let rows = to_dashboard_tool_rows_with_context(
            Some(&demo.dashboard),
            &stats,
            &demo.cache.tasks,
            None,
            false,
            true,
        );

        let codex = rows.iter().find(|r| r.agent.as_str() == "codex").unwrap();
        assert_eq!(codex.short_name.as_str(), "Codex");
        assert_eq!(codex.tier_label.as_str(), "PRO");
        assert_eq!(codex.hero_value.as_str(), "48%");
        assert_eq!(codex.hero_unit.as_str(), "WEEK");
        assert!((codex.quota_pct - 0.48).abs() < 0.001);
        assert_eq!(codex.bar_tone.as_str(), "ok");
        assert_eq!(codex.reset_label.as_str(), "Mon");
        assert_eq!(codex.stats_runs7d.as_str(), "12");
        assert_eq!(codex.stats_avg_time.as_str(), "46s");
        assert_eq!(codex.stats_success.as_str(), "92%");
        assert_eq!(codex.last_job_id.as_str(), "t-demo01");

        let qoder = rows.iter().find(|r| r.agent.as_str() == "qodercli").unwrap();
        assert_eq!(qoder.short_name.as_str(), "Qoder");
        assert_eq!(qoder.hero_value.as_str(), "739");
        assert_eq!(qoder.hero_unit.as_str(), "CREDITS");
        assert!((qoder.quota_pct - 0.37).abs() < 0.001);
        assert_eq!(qoder.quota_sublabel.as_str(), "739 / 2000 left");
        assert!(qoder.models_preview.contains("DeepSeek-Flash"));

        let agy = rows.iter().find(|r| r.agent.as_str() == "agy").unwrap();
        assert_eq!(agy.hero_value.as_str(), "14%");
        assert_eq!(agy.bar_tone.as_str(), "bad");
        assert_eq!(agy.last_job_id.as_str(), "t-demo05");

        let dsh = rows.iter().find(|r| r.agent.as_str() == "dsh").unwrap();
        assert_eq!(dsh.stats_runs7d.as_str(), "0");
        assert_eq!(dsh.stats_avg_time.as_str(), "0ms");
        assert_eq!(dsh.stats_success.as_str(), "0%");

        let opencode = rows.iter().find(|r| r.agent.as_str() == "opencode").unwrap();
        assert_eq!(opencode.tier_label.as_str(), "BYOK");
        assert_eq!(opencode.hero_value.as_str(), "75%");
        assert_eq!(opencode.hero_unit.as_str(), "POOL");
        assert_eq!(opencode.stats_runs7d.as_str(), "—");
        assert_eq!(opencode.stats_avg_time.as_str(), "—");
        assert_eq!(opencode.stats_success.as_str(), "—");
    }

    #[test]
    fn dashboard_view_kpis_and_daily_bars_handle_demo_and_empty_cache() {
        let demo = build_demo_data();
        let now = demo
            .cache
            .tasks
            .first()
            .map(|t| t.created_at + 180_000)
            .unwrap_or(1_794_700_600_000);

        let kpis = build_dashboard_kpis(&demo.cache, Some(&demo.dashboard), now, true);
        assert_eq!(kpis.today_tasks_label, "5");
        assert_eq!(kpis.active_jobs_label, "1");
        assert_eq!(kpis.needs_attention_tone, "bad");
        assert!(!kpis.checked_at_label.is_empty());

        let dash = build_dashboard_view(
            &demo.cache,
            Some(&demo.dashboard),
            &demo.stats,
            Some(&demo.usage_report),
            now,
            true,
        );
        assert_eq!(dash.projects_count_label.as_str(), "2");
        assert_eq!(dash.today_running_count, 1);
        assert_eq!(dash.today_review_count, 1);
        assert_eq!(dash.today_done_count, 2);
        assert_eq!(dash.today_failed_count, 1);
        let ratio_sum = dash.today_ok_ratio + dash.today_warn_ratio + dash.today_bad_ratio;
        assert!((ratio_sum - 1.0).abs() < 0.01);
        assert_eq!(dash.daily_bars.len(), 7);
        assert!(dash.daily_bars.last().unwrap().is_today);
        assert_eq!(dash.running_items.len(), 1);
        assert!(!dash.recent_items.is_empty());
        assert_eq!(dash.perf_rows.len(), 5);
        assert!(dash.attention_items.iter().any(|a| a.target_id == "t-demo03" && a.tone == "bad"));
        assert!(dash.attention_items.iter().any(|a| a.target_id == "t-demo02" && a.tone == "warn"));
        assert!(dash.attention_items.iter().any(|a| a.target_id == "agy" && a.tone == "bad"));

        let (empty_bars, total_lbl, _, _, _, _) =
            build_dashboard_daily_bars(&FleetCache::default(), None, now, true);
        assert_eq!(empty_bars.len(), 7);
        assert_eq!(total_lbl, "—");
        assert!(empty_bars.iter().all(|b| b.total_label == "—" && b.total_ratio == 0.0));

        assert_eq!(format_usage_coverage(0, 0, true), "");
        assert_eq!(format_usage_coverage(0, 3, true), "3 runs did not report tokens");
        assert_eq!(format_usage_coverage(4, 2, false), "4 lượt có token · 2 không báo");
    }

    #[test]
    fn dashboard_tool_rows_populate_tool_quota_modes_matrix_offers_and_probes() {
        use slint::Model;
        let demo = build_demo_data();
        let rows = to_dashboard_tool_rows_with_context(
            Some(&demo.dashboard),
            &demo.stats,
            &demo.cache.tasks,
            None,
            false,
            true,
        );

        let codex = rows.iter().find(|r| r.agent.as_str() == "codex").unwrap();
        assert_eq!(codex.quota_mode.as_str(), "gauges");
        assert_eq!(codex.version.as_str(), "CODEX-CLI 0.38.0");
        assert_eq!(codex.status_line.as_str(), "GPT-5.4 · EFFORT HIGH");
        assert_eq!(codex.gauges.row_count(), 2);
        let g0 = codex.gauges.row_data(0).unwrap();
        assert_eq!(g0.window.as_str(), "5h");
        assert!((g0.pct - 84.0).abs() < 0.01);
        let g1 = codex.gauges.row_data(1).unwrap();
        assert_eq!(g1.window.as_str(), "week");
        assert!((g1.pct - 48.0).abs() < 0.01);
        assert_eq!(codex.probes_count, 2);
        assert_eq!(codex.probes.row_count(), 2);
        assert!(codex.configured_bin.as_str().contains("codex.exe"));

        let agy = rows.iter().find(|r| r.agent.as_str() == "agy").unwrap();
        assert_eq!(agy.quota_mode.as_str(), "matrix");
        assert_eq!(agy.matrix_rows.row_count(), 3);
        let m0 = agy.matrix_rows.row_data(0).unwrap();
        assert_eq!(m0.group.as_str(), "GEMINI");
        assert!((m0.pct_5h - 92.0).abs() < 0.01);
        assert!((m0.pct_week - 74.0).abs() < 0.01);
        let m1 = agy.matrix_rows.row_data(1).unwrap();
        assert_eq!(m1.group.as_str(), "CLAUDE & GPT");
        assert!((m1.pct_week - 14.0).abs() < 0.01);
        assert_eq!(m1.tone_week.as_str(), "bad");
        let m2 = agy.matrix_rows.row_data(2).unwrap();
        assert_eq!(m2.group.as_str(), "GEMINI 4 ARGON");
        assert!(m2.pct_5h < 0.0);
        assert!((m2.pct_week - 42.0).abs() < 0.01);

        let qoder = rows.iter().find(|r| r.agent.as_str() == "qodercli").unwrap();
        assert_eq!(qoder.quota_mode.as_str(), "credits");
        assert_eq!(qoder.credit_limit_label.as_str(), "/ 2000");
        assert_eq!(qoder.credit_used_label.as_str(), "1261 used");
        assert_eq!(qoder.model_offers.row_count(), 2);
        assert_eq!(qoder.model_offers.row_data(0).unwrap().multiplier_label.as_str(), "X0.1");

        let opencode = rows.iter().find(|r| r.agent.as_str() == "opencode").unwrap();
        assert_eq!(opencode.quota_mode.as_str(), "pool");
        assert_eq!(opencode.pool_name.as_str(), "HARBOR-POOL");
        assert_eq!(opencode.pool_pct_label.as_str(), "75%");
        assert_eq!(opencode.pool_keys_label.as_str(), "3/4 keys");
        assert_eq!(opencode.model_offers.row_count(), 2);
        assert!(opencode.model_offers.row_data(0).unwrap().is_free);

        let dsh = rows.iter().find(|r| r.agent.as_str() == "dsh").unwrap();
        assert_eq!(dsh.quota_mode.as_str(), "empty");
        assert!(!dsh.quota_empty_reason.is_empty());
    }

    #[test]
    fn dashboard_default_active_day_and_uncapped_lists() {
        let mut demo = build_demo_data();
        let now = demo
            .cache
            .tasks
            .first()
            .map(|t| t.created_at + 180_000)
            .unwrap_or(1_794_700_600_000);

        // Add extra finished + failed tasks so recent_items (>6, up to 12) and attention_items (>5) are verified.
        let base_task = demo.cache.tasks[2].clone();
        for i in 0..8u64 {
            let mut extra = base_task.clone();
            extra.id = format!("t-extra-{i:02}");
            extra.title = format!("Extra failed task {i}");
            extra.created_at = now - (2_000_000 + i * 60_000);
            extra.finished_at = Some(now - (1_900_000 + i * 60_000));
            demo.cache.tasks.push(extra);
        }

        let dash = build_dashboard_view(
            &demo.cache,
            Some(&demo.dashboard),
            &demo.stats,
            Some(&demo.usage_report),
            now,
            true,
        );
        assert_eq!(dash.recent_items.len(), 12);
        // 1 agy + 1 opencode harbor-pool + 1 original failed (t-demo03) + 8 extra failed + 1 review (t-demo02) = 12
        assert_eq!(dash.attention_items.len(), 12);
        assert_eq!(dash.default_active_day_index, 6);
        let active = &dash.daily_bars[dash.default_active_day_index as usize];
        assert!(active.input_ratio > 0.0);
        assert!(active.cached_ratio > 0.0);
        assert!(active.output_ratio > 0.0);
        assert_ne!(active.input_label.as_str(), "—");
        assert_ne!(active.cached_label.as_str(), "—");
        assert_ne!(active.output_label.as_str(), "—");
        assert!(active.cost_label.as_str().starts_with('$'));

        let empty = Vec::<DailyTokenBarRow>::new();
        assert_eq!(pick_default_active_day_index(&empty), -1);
    }
}
