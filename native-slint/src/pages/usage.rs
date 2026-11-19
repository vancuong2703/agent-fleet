//! Usage & System Resources page view-model builders, rendering, fetch, and callbacks.

use crate::app_state::{AppController, UiEvent};
use crate::backend::Backend;
use crate::pages::common::{
    DEFAULT_VND_RATE, compute_stats_from_cache, day_key_labels, fetch_stats, format_bytes,
    format_clock_ms, format_decimal, format_duration_ms, format_opt_token_compact, format_usd,
    format_vnd, parse_vnd_rate,
};
use crate::pages::dashboard::{
    DailyBarSeed, map_daily_token_bar_rows, opt_sum_u64, resolve_uncached_input, short_agent_name,
};
use agent_fleet_core::protocol::{
    AgentStats, DashboardSnapshot, ObservabilitySnapshot, UsageReport, UsageReportDailyRow,
    UsageReportMetrics,
};
use fleet_slint_ui::{
    App, DailyTokenBarRow, DashboardState, ResourceProcessRow, UsageRow, UsageState,
};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::{cell::RefCell, rc::Rc, time::Duration};

pub struct UsageViewSummary {
    pub sampled_at_label: String,
    pub total_input: String,
    pub total_cached: String,
    pub total_output: String,
    pub total_tokens: String,
    pub total_tokens_sub: String,
    pub total_cost_usd: String,
    pub total_cost_vnd: String,
    pub total_runs_label: String,
    pub total_runs_short: String,
    pub total_runs_sub: String,
    pub cache_hit_label: String,
    pub cache_hit_sub: String,
    pub by_agent_rows: Vec<UsageRow>,
    pub by_model_rows: Vec<UsageRow>,
    pub daily_rows: Vec<UsageRow>,
    pub vnd_rate_error: String,
    pub vnd_rate_note: String,
}

fn map_usage_row(
    label: String,
    sub_label: String,
    agent: String,
    metrics: &UsageReportMetrics,
    rate: Option<f64>,
) -> UsageRow {
    let total_entries = metrics.cost.total_entries;
    let priced_entries = metrics.cost.priced_entries.min(total_entries);
    let priced_label = if total_entries > 0 && priced_entries > 0 {
        format!("{priced_entries}/{total_entries}")
    } else {
        "—".into()
    };
    let partial_pricing = total_entries > 0 && priced_entries > 0 && priced_entries < total_entries;
    let partial_split = metrics.incomplete_input_entries.is_some_and(|n| n > 0);
    UsageRow {
        label: label.into(),
        sub_label: sub_label.into(),
        runs: metrics.runs as i32,
        input_label: format_opt_token_compact(resolve_uncached_input(&metrics.tokens)).into(),
        cached_label: format_opt_token_compact(metrics.tokens.cached).into(),
        output_label: format_opt_token_compact(metrics.tokens.output).into(),
        total_label: format_opt_token_compact(metrics.tokens.total).into(),
        cost_usd_label: format_usd(metrics.cost.market_usd).into(),
        cost_vnd_label: format_vnd(metrics.cost.market_usd, rate).into(),
        agent: agent.into(),
        priced_label: priced_label.into(),
        partial_pricing,
        partial_split,
    }
}

/// Builds token usage KPIs, FX conversion notes, and per-agent/model/daily tables.
pub fn build_usage_view(
    report: Option<&UsageReport>,
    vnd_rate_input: &str,
    english: bool,
) -> UsageViewSummary {
    let parsed_rate = parse_vnd_rate(vnd_rate_input);
    let vnd_rate_error = if parsed_rate.is_none() {
        if english {
            "Enter a positive FX rate (e.g. 25500)."
        } else {
            "Nhập tỷ giá dương hợp lệ (ví dụ 25500)."
        }
        .into()
    } else {
        String::new()
    };
    let vnd_rate_note = if let Some(r) = parsed_rate {
        if (r - DEFAULT_VND_RATE).abs() < 0.5 {
            if english {
                "Vietcombank reference: 25,500 VND/USD (display estimate only).".into()
            } else {
                "Tham chiếu Vietcombank: 25.500 VND/USD (ước tính hiển thị).".into()
            }
        } else if english {
            "Custom display rate · Vietcombank reference (not an invoice).".into()
        } else {
            "Tỷ giá tùy chỉnh · Tham chiếu Vietcombank (không phải hoá đơn).".into()
        }
    } else {
        String::new()
    };

    let Some(report) = report else {
        return UsageViewSummary {
            sampled_at_label: String::new(),
            total_input: "—".into(),
            total_cached: "—".into(),
            total_output: "—".into(),
            total_tokens: "—".into(),
            total_tokens_sub: String::new(),
            total_cost_usd: "—".into(),
            total_cost_vnd: "—".into(),
            total_runs_label: "—".into(),
            total_runs_short: "—".into(),
            total_runs_sub: String::new(),
            cache_hit_label: "—".into(),
            cache_hit_sub: String::new(),
            by_agent_rows: Vec::new(),
            by_model_rows: Vec::new(),
            daily_rows: Vec::new(),
            vnd_rate_error,
            vnd_rate_note,
        };
    };

    let totals = &report.totals;
    let uncached = resolve_uncached_input(&totals.tokens);
    let total_input = format_opt_token_compact(uncached);
    let total_cached = format_opt_token_compact(totals.tokens.cached);
    let total_output = format_opt_token_compact(totals.tokens.output);
    let total_tok_val = totals
        .tokens
        .total
        .or_else(|| opt_sum_u64(totals.tokens.input, totals.tokens.output));
    let total_tokens = format_opt_token_compact(total_tok_val);
    let total_tokens_sub = format!("IN {total_input} · Cache {total_cached} · OUT {total_output}");
    let total_cost_usd = format_usd(totals.cost.market_usd);
    let total_cost_vnd = format_vnd(totals.cost.market_usd, parsed_rate);
    let total_runs_label = if totals.cost.total_entries > 0 {
        format!(
            "{} ({}/{})",
            totals.runs, totals.cost.priced_entries, totals.cost.total_entries
        )
    } else {
        totals.runs.to_string()
    };
    let total_runs_short = totals.runs.to_string();
    let total_runs_sub = if totals.cost.total_entries > 0 {
        format!(
            "{}/{} {}",
            totals.cost.priced_entries,
            totals.cost.total_entries,
            if english { "priced" } else { "định giá" }
        )
    } else {
        String::new()
    };
    let input_denom = totals.tokens.input.or_else(|| match (uncached, totals.tokens.cached) {
        (Some(u), Some(c)) => Some(u.saturating_add(c)),
        _ => None,
    });
    let (cache_hit_label, cache_hit_sub) = match (totals.tokens.cached, input_denom) {
        (Some(cached), Some(denom)) if denom > 0 => {
            let pct = ((cached as f64 / denom as f64) * 100.0).clamp(0.0, 100.0);
            (
                format!("{pct:.1}%"),
                format!("{total_cached} / {}", format_opt_token_compact(Some(denom))),
            )
        }
        _ => (
            "—".into(),
            if english {
                "No cached input".into()
            } else {
                "Chưa có cache".into()
            },
        ),
    };

    let by_agent_rows: Vec<UsageRow> = report
        .by_agent
        .iter()
        .map(|row| {
            let sub = if row.metrics.cost.total_entries > 0 {
                format!(
                    "{}/{} {}",
                    row.metrics.cost.priced_entries,
                    row.metrics.cost.total_entries,
                    if english { "priced" } else { "định giá" }
                )
            } else {
                String::new()
            };
            map_usage_row(
                short_agent_name(&row.agent).to_string(),
                sub,
                row.agent.clone(),
                &row.metrics,
                parsed_rate,
            )
        })
        .collect();

    let by_model_rows: Vec<UsageRow> = report
        .by_model
        .iter()
        .map(|row| {
            let sub = row.provider.as_deref().unwrap_or("").trim().to_string();
            map_usage_row(
                row.model.clone(),
                sub,
                row.agent.clone(),
                &row.metrics,
                parsed_rate,
            )
        })
        .collect();

    let mut daily_rows: Vec<UsageRow> = report
        .daily
        .iter()
        .filter(|d| {
            d.metrics.runs > 0
                || d.metrics.tokens.input.is_some()
                || d.metrics.tokens.cached.is_some()
                || d.metrics.tokens.output.is_some()
                || d.metrics.tokens.total.is_some()
        })
        .rev()
        .map(|d| {
            map_usage_row(
                d.day.clone(),
                String::new(),
                String::new(),
                &d.metrics,
                parsed_rate,
            )
        })
        .collect();
    // Ensure newest date is first regardless of server ordering.
    daily_rows.sort_by(|a, b| b.label.as_str().cmp(a.label.as_str()));

    UsageViewSummary {
        sampled_at_label: if report.generated_at > 0 {
            format_clock_ms(report.generated_at)
        } else {
            String::new()
        },
        total_input,
        total_cached,
        total_output,
        total_tokens,
        total_tokens_sub,
        total_cost_usd,
        total_cost_vnd,
        total_runs_label,
        total_runs_short,
        total_runs_sub,
        cache_hit_label,
        cache_hit_sub,
        by_agent_rows,
        by_model_rows,
        daily_rows,
        vnd_rate_error,
        vnd_rate_note,
    }
}

pub struct ResourceViewSummary {
    pub sampled_at_label: String,
    pub app_ram_label: String,
    pub agent_ram_label: String,
    pub total_ram_label: String,
    pub cpu_label: String,
    pub gpu_label: String,
    pub system_ram_label: String,
    pub process_rows: Vec<ResourceProcessRow>,
    pub notes_text: String,
}

/// Builds host RAM/CPU/GPU and process telemetry view state from `ObservabilitySnapshot`.
pub fn build_resource_view(
    obs: Option<&ObservabilitySnapshot>,
    _english: bool,
) -> ResourceViewSummary {
    let Some(obs) = obs else {
        return ResourceViewSummary {
            sampled_at_label: String::new(),
            app_ram_label: "—".into(),
            agent_ram_label: "—".into(),
            total_ram_label: "—".into(),
            cpu_label: "—".into(),
            gpu_label: "—".into(),
            system_ram_label: "—".into(),
            process_rows: Vec::new(),
            notes_text: String::new(),
        };
    };
    let r = &obs.resource;
    let total_bytes = r.private_memory_bytes.unwrap_or(r.memory_bytes);
    let total_ram_label = if total_bytes > 0 || r.private_memory_bytes.is_some() {
        format_bytes(Some(total_bytes))
    } else {
        "—".into()
    };
    let app_ram_label = format_bytes(r.app_memory_bytes);
    let agent_ram_label = format_bytes(r.agent_memory_bytes);
    let cpu_label = r
        .cpu_percent
        .filter(|v| v.is_finite())
        .map(|v| format!("{v:.1}%"))
        .unwrap_or_else(|| "—".into());
    let gpu_label = match r.gpu.as_ref() {
        Some(g) => {
            let mut parts = Vec::new();
            if let Some(u) = g.utilization_percent.filter(|v| v.is_finite()) {
                parts.push(format!("{u:.0}%"));
            }
            if let Some(mem) = g.memory_bytes {
                parts.push(format_bytes(Some(mem)));
            }
            if parts.is_empty() {
                if g.name.trim().is_empty() {
                    "—".into()
                } else {
                    g.name.clone()
                }
            } else {
                parts.join(" · ")
            }
        }
        None => "—".into(),
    };
    let system_ram_label = if obs.system.total_memory_bytes > 0 {
        format!(
            "{} / {}",
            format_bytes(Some(obs.system.used_memory_bytes)),
            format_bytes(Some(obs.system.total_memory_bytes))
        )
    } else {
        "—".into()
    };
    let process_rows: Vec<ResourceProcessRow> = r
        .top_processes
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .map(|p| ResourceProcessRow {
            pid: p.pid as i32,
            name: p.name.clone().into(),
            cpu_label: p
                .cpu_percent
                .filter(|v| v.is_finite())
                .map(|v| format!("{v:.1}%"))
                .unwrap_or_else(|| "—".into())
                .into(),
            mem_label: format_bytes(Some(p.private_memory_bytes.unwrap_or(p.memory_bytes))).into(),
        })
        .collect();

    ResourceViewSummary {
        sampled_at_label: if obs.sampled_at > 0 {
            format_clock_ms(obs.sampled_at)
        } else {
            String::new()
        },
        app_ram_label,
        agent_ram_label,
        total_ram_label,
        cpu_label,
        gpu_label,
        system_ram_label,
        process_rows,
        notes_text: obs.notes.join("\n"),
    }
}

/// Builds daily stacked/grouped token bars sorted chronologically plus `(y_max_label, y_mid_label)` for the Usage chart.
pub fn build_usage_daily_bars_and_axis(
    report: Option<&UsageReport>,
    now_ms: u64,
    english: bool,
) -> (Vec<DailyTokenBarRow>, String, String) {
    let Some(report) = report else {
        return (Vec::new(), String::new(), String::new());
    };
    if report.daily.is_empty() {
        return (Vec::new(), String::new(), String::new());
    }
    let today_key = agent_fleet_core::core::local_day_from_ms(now_ms);
    let mut days: Vec<&UsageReportDailyRow> = report.daily.iter().collect();
    days.sort_by(|a, b| a.day.cmp(&b.day));

    let seeds: Vec<DailyBarSeed> = days
        .into_iter()
        .map(|d| {
            let (weekday_label, date_label) = day_key_labels(&d.day, english);
            let t = &d.metrics.tokens;
            let uncached = resolve_uncached_input(t).or(t.input);
            let total = t.total.or_else(|| opt_sum_u64(t.input, t.output));
            DailyBarSeed {
                is_today: d.day == today_key,
                day_key: d.day.clone(),
                weekday_label,
                date_label,
                total,
                input: uncached,
                cached: t.cached,
                output: t.output,
                cost_usd: d.metrics.cost.market_usd,
            }
        })
        .collect();
    let max_total = seeds.iter().filter_map(|s| s.total).max().unwrap_or(0);
    let total_scale_max = if seeds.iter().any(|s| s.total.is_some()) {
        max_total.max(100)
    } else {
        0
    };
    let max_comp = seeds
        .iter()
        .flat_map(|s| [s.input, s.cached, s.output])
        .flatten()
        .max()
        .unwrap_or(0);
    let y_scale = if max_comp > 0 { max_comp } else { total_scale_max };
    let (y_max_label, y_mid_label) = if y_scale > 0 {
        (
            format_opt_token_compact(Some(y_scale)),
            format_opt_token_compact(Some(y_scale / 2)),
        )
    } else {
        (String::new(), String::new())
    };
    (
        map_daily_token_bar_rows(&seeds, total_scale_max, max_comp),
        y_max_label,
        y_mid_label,
    )
}

/// Builds daily stacked/grouped token bars sorted chronologically for the Usage page.
pub fn build_usage_daily_bars(
    report: Option<&UsageReport>,
    now_ms: u64,
    english: bool,
) -> Vec<DailyTokenBarRow> {
    build_usage_daily_bars_and_axis(report, now_ms, english).0
}

pub struct UsageExtras {
    pub daily_bars: Vec<DailyTokenBarRow>,
    pub y_max_label: String,
    pub y_mid_label: String,
    pub qoder_credits_label: String,
    pub qoder_credits_sub: String,
    pub avg_duration_label: String,
}

/// Builds daily bars, Qoder remaining credits summary, and weighted average run duration.
pub fn build_usage_extras(
    report: Option<&UsageReport>,
    snapshot: Option<&DashboardSnapshot>,
    stats: &[AgentStats],
    now_ms: u64,
    english: bool,
) -> UsageExtras {
    let (daily_bars, y_max_label, y_mid_label) =
        build_usage_daily_bars_and_axis(report, now_ms, english);

    let qoder_tool = snapshot.and_then(|s| {
        s.tools
            .iter()
            .find(|t| matches!(t.agent.as_str(), "qodercli" | "qoder"))
    });
    let (qoder_credits_label, qoder_credits_sub) = match qoder_tool {
        Some(tool) => {
            let check = tool.last_check.as_ref();
            let rem = check
                .and_then(|c| c.credits.remaining)
                .filter(|v| v.is_finite());
            let credit_win = check
                .and_then(|c| c.quota_windows.as_deref())
                .unwrap_or(&[])
                .iter()
                .find(|w| w.limit.flatten().is_some() || w.unit == "credits");
            let reset = check
                .and_then(|c| c.credits.reset_at.as_deref())
                .or_else(|| {
                    credit_win.and_then(|w| w.reset_at.as_ref().and_then(|r| r.as_deref()))
                })
                .map(str::trim)
                .filter(|s| !s.is_empty());

            if let Some(rem) = rem {
                let mut sub = if let Some(lim) = credit_win
                    .and_then(|w| w.limit.flatten())
                    .filter(|v| v.is_finite() && *v > 0.0)
                {
                    if english {
                        format!("of {} credits", format_decimal(lim))
                    } else {
                        format!("trên {} credits", format_decimal(lim))
                    }
                } else if english {
                    "credits remaining".into()
                } else {
                    "credits còn lại".into()
                };
                if let Some(r) = reset {
                    sub.push_str(&format!(" · reset {r}"));
                }
                (format_decimal(rem), sub)
            } else {
                let sub = if !tool.installed {
                    if english { "Not installed" } else { "Chưa cài" }
                } else if english {
                    "Not checked"
                } else {
                    "Chưa kiểm tra"
                };
                ("—".into(), sub.into())
            }
        }
        None => (
            "—".into(),
            if english {
                "Not configured"
            } else {
                "Chưa cấu hình"
            }
            .into(),
        ),
    };

    let mut weighted_ms = 0.0;
    let mut total_runs = 0u64;
    for s in stats {
        if s.runs == 0 {
            continue;
        }
        if let Some(avg) = s.avg_duration_ms.filter(|v| v.is_finite() && *v >= 0.0) {
            weighted_ms += avg * (s.runs as f64);
            total_runs += s.runs;
        }
    }
    let avg_duration_label = if total_runs > 0 {
        let ms = (weighted_ms / total_runs as f64).round().max(0.0) as u64;
        format_duration_ms(ms)
    } else {
        "—".into()
    };

    UsageExtras {
        daily_bars,
        y_max_label,
        y_mid_label,
        qoder_credits_label,
        qoder_credits_sub,
        avg_duration_label,
    }
}

/// Formats a Markdown usage & hardware summary for clipboard export.
pub fn build_markdown_report(
    usage: &UsageViewSummary,
    res: &ResourceViewSummary,
    extras: &UsageExtras,
    days: u64,
    english: bool,
) -> String {
    let mut out = String::new();
    if english {
        out.push_str(&format!("# Agent Fleet Usage Report ({days}d)\n\n"));
        out.push_str(&format!(
            "- **Total tokens**: {} ({})\n- **Estimated cost**: {} ({})\n- **Runs**: {} ({})\n- **Cache hit**: {} ({})\n- **Avg duration**: {}\n- **Hardware**: CPU {} · App RAM {} · Agent RAM {} · GPU {}\n",
            usage.total_tokens,
            usage.total_tokens_sub,
            usage.total_cost_usd,
            usage.total_cost_vnd,
            usage.total_runs_short,
            usage.total_runs_sub,
            usage.cache_hit_label,
            usage.cache_hit_sub,
            extras.avg_duration_label,
            res.cpu_label,
            res.app_ram_label,
            res.agent_ram_label,
            res.gpu_label,
        ));
    } else {
        out.push_str(&format!("# Báo cáo sử dụng Agent Fleet ({days} ngày)\n\n"));
        out.push_str(&format!(
            "- **Tổng token**: {} ({})\n- **Chi phí ước tính**: {} ({})\n- **Số lượt chạy**: {} ({})\n- **Cache hit**: {} ({})\n- **Thời gian TB**: {}\n- **Phần cứng**: CPU {} · RAM App {} · RAM Agent {} · GPU {}\n",
            usage.total_tokens,
            usage.total_tokens_sub,
            usage.total_cost_vnd,
            usage.total_cost_usd,
            usage.total_runs_short,
            usage.total_runs_sub,
            usage.cache_hit_label,
            usage.cache_hit_sub,
            extras.avg_duration_label,
            res.cpu_label,
            res.app_ram_label,
            res.agent_ram_label,
            res.gpu_label,
        ));
    }
    if !usage.by_agent_rows.is_empty() {
        out.push_str(if english { "\n## By Agent\n" } else { "\n## Theo Agent\n" });
        for row in &usage.by_agent_rows {
            out.push_str(&format!(
                "- **{}**: IN {} · Cache {} · OUT {} · {} / {} ({} runs)\n",
                row.label,
                row.input_label,
                row.cached_label,
                row.output_label,
                row.cost_usd_label,
                row.cost_vnd_label,
                row.runs
            ));
        }
    }
    if !usage.by_model_rows.is_empty() {
        out.push_str(if english { "\n## By Model\n" } else { "\n## Theo Model\n" });
        for row in &usage.by_model_rows {
            out.push_str(&format!(
                "- **{}**: IN {} · Cache {} · OUT {} · {} / {} ({} runs)\n",
                row.label,
                row.input_label,
                row.cached_label,
                row.output_label,
                row.cost_usd_label,
                row.cost_vnd_label,
                row.runs
            ));
        }
    }
    out
}

/// Renders all `UsageState` properties and updates sidebar hardware meters.
pub fn render(ctrl: &AppController, app: &App) {
    let english = ctrl.english();
    let now_ms = ctrl.effective_now_ms();
    let usage = build_usage_view(ctrl.usage_report.as_ref(), &ctrl.usage_vnd_rate, english);
    let res = build_resource_view(ctrl.usage_obs.as_ref(), english);
    let extras = ctrl.with_cache(|cache| {
        let fallback_stats;
        let effective_stats: &[AgentStats] =
            match ctrl.usage_stats.as_deref().or(ctrl.stats_cache.as_deref()) {
                Some(s) => s,
                None => {
                    fallback_stats = compute_stats_from_cache(
                        cache,
                        Some(now_ms.saturating_sub(ctrl.usage_days * 86_400_000)),
                    );
                    &fallback_stats
                }
            };
        build_usage_extras(
            ctrl.usage_report.as_ref(),
            ctrl.dash_snapshot.as_ref(),
            effective_stats,
            now_ms,
            english,
        )
    });

    let usage_ui = app.global::<UsageState>();
    let sampled = if usage_ui.get_active_tab().as_str() == "resources" {
        if !res.sampled_at_label.is_empty() {
            res.sampled_at_label
        } else {
            usage.sampled_at_label
        }
    } else if !usage.sampled_at_label.is_empty() {
        usage.sampled_at_label
    } else {
        res.sampled_at_label
    };

    let total_runs_sub = if extras.avg_duration_label != "—" {
        if usage.total_runs_sub.is_empty() {
            if english {
                format!("Avg {}", extras.avg_duration_label)
            } else {
                format!("TB {}", extras.avg_duration_label)
            }
        } else if english {
            format!("{} · Avg {}", usage.total_runs_sub, extras.avg_duration_label)
        } else {
            format!("{} · TB {}", usage.total_runs_sub, extras.avg_duration_label)
        }
    } else {
        usage.total_runs_sub.clone()
    };

    usage_ui.set_loading(ctrl.usage_loading);
    usage_ui.set_error_message(ctrl.usage_error.as_str().into());
    usage_ui.set_sampled_at_label(sampled.into());
    usage_ui.set_vnd_rate_error(usage.vnd_rate_error.into());
    usage_ui.set_vnd_rate_note(usage.vnd_rate_note.into());
    usage_ui.set_total_input(usage.total_input.into());
    usage_ui.set_total_cached(usage.total_cached.into());
    usage_ui.set_total_output(usage.total_output.into());
    usage_ui.set_total_tokens(usage.total_tokens.into());
    usage_ui.set_total_tokens_sub(usage.total_tokens_sub.into());
    usage_ui.set_total_cost_usd(usage.total_cost_usd.into());
    usage_ui.set_total_cost_vnd(usage.total_cost_vnd.into());
    usage_ui.set_total_runs_label(usage.total_runs_label.into());
    usage_ui.set_total_runs_short(usage.total_runs_short.into());
    usage_ui.set_total_runs_sub(total_runs_sub.into());
    usage_ui.set_cache_hit_label(usage.cache_hit_label.into());
    usage_ui.set_cache_hit_sub(usage.cache_hit_sub.into());
    usage_ui.set_by_model_rows(ModelRc::new(VecModel::from(usage.by_model_rows)));
    usage_ui.set_by_agent_rows(ModelRc::new(VecModel::from(usage.by_agent_rows)));
    usage_ui.set_daily_rows(ModelRc::new(VecModel::from(usage.daily_rows)));
    usage_ui.set_daily_bars(ModelRc::new(VecModel::from(extras.daily_bars)));
    usage_ui.set_y_max_label(extras.y_max_label.into());
    usage_ui.set_y_mid_label(extras.y_mid_label.into());
    usage_ui.set_qoder_credits_label(extras.qoder_credits_label.into());
    usage_ui.set_qoder_credits_sub(extras.qoder_credits_sub.into());
    usage_ui.set_avg_duration_label(extras.avg_duration_label.into());

    usage_ui.set_app_ram_label(res.app_ram_label.into());
    usage_ui.set_agent_ram_label(res.agent_ram_label.into());
    usage_ui.set_total_ram_label(res.total_ram_label.into());
    usage_ui.set_cpu_label(res.cpu_label.into());
    usage_ui.set_gpu_label(res.gpu_label.into());
    usage_ui.set_system_ram_label(res.system_ram_label.into());
    usage_ui.set_process_rows(ModelRc::new(VecModel::from(res.process_rows)));
    usage_ui.set_notes_text(res.notes_text.into());

    if ctrl.dash_snapshot.is_some()
        && app.global::<DashboardState>().get_tools().row_count() == 0
    {
        super::dashboard::render(ctrl, app);
    }

    super::settings::render_sidebar_hardware(ctrl, app);
}

/// Fetches usage report, observability telemetry, and window stats in parallel.
pub fn trigger_fetch(ctrl: &mut AppController, app: &App) {
    ctrl.usage_loaded_once = true;
    if let Some(demo) = ctrl.demo_data.as_ref() {
        ctrl.usage_report = Some(demo.usage_report.clone());
        ctrl.usage_obs = Some(demo.observability.clone());
        ctrl.usage_stats = Some(demo.stats.clone());
        ctrl.usage_loading = false;
        ctrl.usage_error.clear();
        render(ctrl, app);
        return;
    }
    ctrl.usage_gen = ctrl.usage_gen.wrapping_add(1);
    let gen_id = ctrl.usage_gen;
    let days = ctrl.usage_days;
    let need_dash = ctrl.dash_snapshot.is_none();
    ctrl.usage_loading = true;
    ctrl.usage_error.clear();
    render(ctrl, app);

    let dir = ctrl.directory.clone();
    let tx = ctrl.event_tx.clone();
    std::thread::spawn(move || {
        let (report, observability, stats, dashboard) = match Backend::from_directory(&dir) {
            Ok(client) => std::thread::scope(|s| {
                let h_report = s.spawn(|| client.usage_report(days).map_err(|e| format!("{e:#}")));
                let h_obs = s.spawn(|| {
                    client
                        .observability_with_timeout(None, Duration::from_secs(30))
                        .map_err(|e| format!("{e:#}"))
                });
                let h_stats = s.spawn(|| fetch_stats(&client, days));
                let h_dash = need_dash.then(|| s.spawn(|| client.dashboard().ok()));
                (
                    h_report
                        .join()
                        .unwrap_or_else(|_| Err("usage report worker panicked".into())),
                    h_obs
                        .join()
                        .unwrap_or_else(|_| Err("observability worker panicked".into())),
                    h_stats
                        .join()
                        .unwrap_or_else(|_| Err("stats worker panicked".into())),
                    h_dash.and_then(|h| h.join().ok().flatten()),
                )
            }),
            Err(e) => {
                let msg = format!("{e:#}");
                (Err(msg.clone()), Err(msg.clone()), Err(msg), None)
            }
        };
        let _ = tx.send(UiEvent::UsageLoaded {
            generation: gen_id,
            report,
            observability,
            stats,
            dashboard,
        });
    });
}

/// Registers all `UsageState` Slint callbacks.
pub fn register(app: &App, ctrl: &Rc<RefCell<AppController>>) {
    let usage_ui = app.global::<UsageState>();
    if ctrl.borrow().demo_expanded {
        usage_ui.set_model_split_expanded(true);
        usage_ui.set_hardware_expanded(true);
    }

    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        usage_ui.on_select_tab(move |tab| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            if !st.usage_loaded_once && !st.usage_loading {
                trigger_fetch(&mut st, &app);
                return;
            }
            if !st.demo
                && tab.as_str() == "resources"
                && st.usage_obs.is_none()
                && !st.usage_loading
            {
                trigger_fetch(&mut st, &app);
                return;
            }
            render(&st, &app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        usage_ui.on_days_changed(move |days| {
            let Some(app) = weak.upgrade() else { return; };
            app.global::<UsageState>().set_export_notice("".into());
            let mut st = c.borrow_mut();
            st.usage_days = days.max(1) as u64;
            trigger_fetch(&mut st, &app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        usage_ui.on_vnd_rate_changed(move |rate| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            st.usage_vnd_rate = rate.to_string();
            render(&st, &app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        usage_ui.on_refresh(move || {
            let Some(app) = weak.upgrade() else { return; };
            app.global::<UsageState>().set_export_notice("".into());
            trigger_fetch(&mut c.borrow_mut(), &app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        usage_ui.on_export_report(move || {
            let Some(app) = weak.upgrade() else { return; };
            let st = c.borrow();
            let english = st.english();
            let now_ms = st.effective_now_ms();
            let usage = build_usage_view(st.usage_report.as_ref(), &st.usage_vnd_rate, english);
            let res = build_resource_view(st.usage_obs.as_ref(), english);
            let extras = st.with_cache(|cache| {
                let fallback_stats;
                let effective_stats: &[AgentStats] =
                    match st.usage_stats.as_deref().or(st.stats_cache.as_deref()) {
                        Some(s) => s,
                        None => {
                            fallback_stats = compute_stats_from_cache(
                                cache,
                                Some(now_ms.saturating_sub(st.usage_days * 86_400_000)),
                            );
                            &fallback_stats
                        }
                    };
                build_usage_extras(
                    st.usage_report.as_ref(),
                    st.dash_snapshot.as_ref(),
                    effective_stats,
                    now_ms,
                    english,
                )
            });
            let md = build_markdown_report(&usage, &res, &extras, st.usage_days, english);
            let usage_ui = app.global::<UsageState>();
            match crate::clipboard::copy_text(&md) {
                Ok(()) => {
                    usage_ui.set_export_notice(
                        if english {
                            "Copied Markdown report to clipboard."
                        } else {
                            "Đã sao chép báo cáo Markdown vào clipboard."
                        }
                        .into(),
                    );
                }
                Err(err) => {
                    usage_ui.set_export_notice(format!("{err}").into());
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::build_demo_data;
    use agent_fleet_core::protocol::{UsageReportCost, UsageReportMetrics, UsageReportTokens};

    #[test]
    fn usage_view_and_resource_view_preserve_none_distinct_from_zero() {
        let report = UsageReport {
            days: 7,
            generated_at: 0,
            totals: UsageReportMetrics {
                tokens: UsageReportTokens {
                    input: Some(0),
                    cached: None,
                    output: Some(0),
                    total: None,
                    uncached_input: None,
                },
                runs: 1,
                incomplete_input_entries: None,
                cost: UsageReportCost {
                    market_usd: None,
                    priced_entries: 0,
                    total_entries: 1,
                },
            },
            by_agent: vec![],
            by_model: vec![],
            daily: vec![],
        };
        let summary = build_usage_view(Some(&report), "25500", true);
        assert_eq!(summary.total_input, "0");
        assert_eq!(summary.total_cached, "—");
        assert_eq!(summary.total_output, "0");
        assert_eq!(summary.total_cost_usd, "—");
        assert_eq!(summary.total_cost_vnd, "—");
        assert!(summary.vnd_rate_error.is_empty());
        assert!(summary.vnd_rate_note.contains("25,500"));

        let custom_fx = build_usage_view(Some(&report), "26000", false);
        assert!(custom_fx.vnd_rate_error.is_empty());
        assert!(custom_fx.vnd_rate_note.contains("tùy chỉnh"));

        let bad_fx = build_usage_view(Some(&report), "0", false);
        assert!(!bad_fx.vnd_rate_error.is_empty());

        let res_empty = build_resource_view(None, true);
        assert_eq!(res_empty.app_ram_label, "—");
        assert_eq!(res_empty.cpu_label, "—");
        assert_eq!(res_empty.gpu_label, "—");
        assert!(res_empty.process_rows.is_empty());
    }

    #[test]
    fn usage_daily_bars_extras_and_resources_handle_demo_and_empty_inputs() {
        let demo = build_demo_data();
        let now = demo
            .cache
            .tasks
            .first()
            .map(|t| t.created_at + 180_000)
            .unwrap_or(1_794_700_600_000);

        let extras = build_usage_extras(
            Some(&demo.usage_report),
            Some(&demo.dashboard),
            &demo.stats,
            now,
            true,
        );
        assert_eq!(extras.daily_bars.len(), 7);
        assert_eq!(extras.y_max_label, "80.0k");
        assert_eq!(extras.y_mid_label, "40.0k");
        assert_eq!(extras.qoder_credits_label, "739");
        assert!(extras.qoder_credits_sub.contains("2000"));
        assert_ne!(extras.avg_duration_label, "—");

        let no_usage = build_usage_extras(None, None, &[], now, true);
        assert!(no_usage.daily_bars.is_empty());
        assert!(no_usage.y_max_label.is_empty());
        assert_eq!(no_usage.qoder_credits_label, "—");
        assert_eq!(no_usage.avg_duration_label, "—");

        let usage = build_usage_view(Some(&demo.usage_report), "25500", true);
        assert_eq!(usage.total_tokens, "734.4k");
        assert_eq!(usage.cache_hit_label, "41.5%");
        assert_eq!(usage.total_runs_short, "34");
        assert_eq!(usage.by_agent_rows.len(), 5);
        assert_eq!(usage.by_model_rows.len(), 3);
        assert_eq!(usage.daily_rows.len(), 7);
        assert_ne!(usage.total_cost_usd, "—");
        assert_ne!(usage.total_cost_vnd, "—");
        assert!(usage.vnd_rate_note.contains("Vietcombank"));
        assert_eq!(usage.by_agent_rows[0].agent.as_str(), "codex");
        assert_eq!(usage.by_agent_rows[0].label.as_str(), "Codex");
        assert_eq!(usage.by_agent_rows[0].priced_label.as_str(), "12/12");
        assert!(!usage.by_agent_rows[0].partial_pricing);
        assert_eq!(usage.by_agent_rows[3].agent.as_str(), "qodercli");
        assert_eq!(usage.by_agent_rows[3].priced_label.as_str(), "2/4");
        assert!(usage.by_agent_rows[3].partial_pricing);
        assert_eq!(usage.by_agent_rows[4].agent.as_str(), "dsh");
        assert_eq!(usage.by_agent_rows[4].priced_label.as_str(), "—");
        assert!(usage.by_agent_rows[4].partial_split);
        assert_eq!(usage.by_model_rows[0].agent.as_str(), "codex");
        assert_eq!(usage.by_model_rows[0].sub_label.as_str(), "openai");

        let res = build_resource_view(Some(&demo.observability), true);
        assert_eq!(res.cpu_label, "6.4%");
        assert_eq!(res.process_rows.len(), 3);
        assert!(!res.app_ram_label.is_empty());
        assert!(!res.agent_ram_label.is_empty());

        let md = build_markdown_report(&usage, &res, &extras, 7, true);
        assert!(md.contains("734.4k"));
        assert!(md.contains("41.5%"));
        assert!(md.contains("Codex"));
        assert!(md.contains("gpt-5.4"));
    }
}
