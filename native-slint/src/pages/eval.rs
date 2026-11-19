//! Evaluate (model ranking, prices, bench scores) view-model builders, sync, fetch, and callbacks.

use crate::app_state::{AppController, UiEvent};
use crate::backend::Backend;
use crate::cli_args::{build_bench_payload, parse_nonneg_f64, parse_opt_nonneg_f64};
use crate::pages::common::{
    current_epoch_ms, format_decimal, format_duration_ms, format_opt_token_compact, format_usd,
};
use agent_fleet_core::protocol::{
    BenchScore, EvalResponse, EvalRow, ModelPrice, ModelPrices, RankWeights,
};
use fleet_slint_ui::{App, BenchScoreRow, EvalModelRow, EvalSpeedBarRow, EvalState};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::{cell::RefCell, rc::Rc};

/// Formats tokens/second identically to `web/src/ui/eval-format.ts`: whole numbers >= 10, 1 decimal below.
pub fn format_tps(value: Option<f64>) -> String {
    let Some(v) = value.filter(|v| v.is_finite()) else {
        return "—".into();
    };
    if v >= 10.0 {
        format!("{}", v.round() as i64)
    } else {
        format!("{v:.1}")
    }
}

/// Formats self-rated model strength score (`0..100`) to 0 or 1 decimal place.
pub fn format_user_score(score: Option<f64>) -> String {
    let Some(v) = score.filter(|v| v.is_finite()) else {
        return "—".into();
    };
    let rounded = (v * 10.0).round() / 10.0;
    if (rounded - rounded.round()).abs() < 1e-9 {
        format!("{}", rounded.round() as i64)
    } else {
        format!("{rounded:.1}")
    }
}

/// Maps backend `EvalResponse` rows and `ModelPrices` into Slint `EvalModelRow` items.
pub fn to_eval_model_rows(
    eval: Option<&EvalResponse>,
    prices: Option<&ModelPrices>,
) -> Vec<EvalModelRow> {
    to_eval_model_rows_with_lang(eval, prices, true)
}

/// Maps backend `EvalResponse` rows and `ModelPrices` into localized Slint `EvalModelRow` items.
pub fn to_eval_model_rows_with_lang(
    eval: Option<&EvalResponse>,
    prices: Option<&ModelPrices>,
    english: bool,
) -> Vec<EvalModelRow> {
    to_eval_model_rows_sorted(eval, prices, english, "rank", false)
}

/// Default sort direction when switching to a column (`true` = descending).
pub fn default_sort_desc(col: &str) -> bool {
    matches!(
        col,
        "score" | "success" | "speed" | "tokens" | "cost" | "equiv"
    )
}

fn cmp_opt_f64(a: Option<f64>, b: Option<f64>, desc: bool) -> std::cmp::Ordering {
    let a = a.filter(|v| v.is_finite());
    let b = b.filter(|v| v.is_finite());
    match (a, b) {
        (Some(va), Some(vb)) => {
            if desc {
                vb.total_cmp(&va)
            } else {
                va.total_cmp(&vb)
            }
        }
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    }
}

fn cmp_opt_u64(a: Option<u64>, b: Option<u64>, desc: bool) -> std::cmp::Ordering {
    match (a, b) {
        (Some(va), Some(vb)) => {
            if desc {
                vb.cmp(&va)
            } else {
                va.cmp(&vb)
            }
        }
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    }
}

/// Maps and sorts backend `EvalResponse` rows into localized Slint `EvalModelRow` items.
pub fn to_eval_model_rows_sorted(
    eval: Option<&EvalResponse>,
    prices: Option<&ModelPrices>,
    english: bool,
    sort_by: &str,
    sort_desc: bool,
) -> Vec<EvalModelRow> {
    let Some(eval) = eval else {
        return Vec::new();
    };
    let mut indexed: Vec<(usize, &EvalRow)> = eval.rows.iter().enumerate().collect();
    if !(sort_by == "rank" && !sort_desc) {
        indexed.sort_by(|(ia, a), (ib, b)| {
            let ord = match sort_by {
                "rank" => {
                    let ra = a.rank.map(|r| r as u64);
                    let rb = b.rank.map(|r| r as u64);
                    cmp_opt_u64(ra, rb, sort_desc)
                        .then_with(|| a.provisional.cmp(&b.provisional))
                }
                "model" => {
                    let ma = a.model.to_ascii_lowercase();
                    let mb = b.model.to_ascii_lowercase();
                    if sort_desc { mb.cmp(&ma) } else { ma.cmp(&mb) }
                }
                "score" => {
                    let score_for = |row: &EvalRow| {
                        let key = row
                            .price_key
                            .as_deref()
                            .filter(|s| !s.is_empty())
                            .unwrap_or(&row.model);
                        let p = prices.and_then(|pr| pr.models.get(key).or_else(|| pr.models.get(&row.model)));
                        row.user_score.or_else(|| p.and_then(|pe| pe.user_score).flatten())
                    };
                    cmp_opt_f64(score_for(a), score_for(b), sort_desc)
                }
                "defects" => {
                    let da = (a.review.count > 0).then_some(a.review.defects);
                    let db = (b.review.count > 0).then_some(b.review.defects);
                    cmp_opt_u64(da, db, sort_desc)
                }
                "success" => cmp_opt_f64(a.success_rate, b.success_rate, sort_desc),
                "speed" => cmp_opt_f64(a.speed.out_tps, b.speed.out_tps, sort_desc),
                "tokens" => cmp_opt_u64(a.tokens.total, b.tokens.total, sort_desc),
                "cost" => cmp_opt_f64(a.cost.usd, b.cost.usd, sort_desc),
                "equiv" => cmp_opt_f64(a.cost.equivalent_usd, b.cost.equivalent_usd, sort_desc),
                _ => std::cmp::Ordering::Equal,
            };
            ord.then_with(|| ia.cmp(ib))
        });
    }
    indexed
        .into_iter()
        .map(|(_, row)| map_eval_row(row, prices, english))
        .collect()
}

fn map_eval_row(row: &EvalRow, prices: Option<&ModelPrices>, english: bool) -> EvalModelRow {
    let price_key = row
        .price_key
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(&row.model);
    let price_entry = prices.and_then(|p| {
        p.models
            .get(price_key)
            .or_else(|| p.models.get(&row.model))
    });

    let rank_label = row
        .rank
        .map(|r| format!("#{r}"))
        .unwrap_or_else(|| "—".into());
    let score_label = row
        .rank_score
        .filter(|v| v.is_finite())
        .map(|v| format!("{v:.1}"))
        .unwrap_or_else(|| "—".into());
    let user_score = row
        .user_score
        .or_else(|| price_entry.and_then(|p| p.user_score).flatten());
    let user_score_label = format_user_score(user_score);
    let defects_label = if row.review.count > 0 {
        row.review.defects.to_string()
    } else {
        "—".into()
    };
    let review_label = if let Some(avg) = row.review.avg_score.filter(|v| v.is_finite()) {
        format!("{avg:.1}/10")
    } else if row.review.count > 0 {
        format!(
            "{} ✓/{} !/{} ✕",
            row.review.pass, row.review.partial, row.review.fail
        )
    } else {
        "—".into()
    };
    let bench_label = row
        .bench
        .first()
        .map(|b| {
            let scale = b.scale.as_deref().unwrap_or("");
            if scale == "%" || scale.is_empty() {
                format!("{}{scale}", format_decimal(b.score))
            } else {
                format!("{} {scale}", format_decimal(b.score))
            }
        })
        .unwrap_or_else(|| "—".into());
    let success_label = row
        .success_rate
        .filter(|v| v.is_finite())
        .map(|v| {
            let pct = (v * 1000.0).round() / 10.0;
            format!("{}%", format_decimal(pct))
        })
        .unwrap_or_else(|| "—".into());
    let speed_label = row
        .speed
        .out_tps
        .filter(|v| v.is_finite())
        .map(|v| format!("{v:.1}"))
        .unwrap_or_else(|| "—".into());
    let out_tps_label = format_tps(row.speed.out_tps);
    let total_tps_label = format_tps(row.speed.total_tps);
    let cost_label = format_usd(row.cost.usd);
    let equiv_cost_label = format_usd(row.cost.equivalent_usd);
    let per_run_cost_label = format_usd(row.cost.per_run_usd);
    let coverage_label = if row.cost.coverage > 0 && row.cost.coverage < row.cost.total_runs {
        if english {
            format!("Partial · {}/{} runs", row.cost.coverage, row.cost.total_runs)
        } else {
            format!("Chưa đủ · {}/{} lượt", row.cost.coverage, row.cost.total_runs)
        }
    } else if row.cost.basis == "none" && row.price_configured == Some(true) {
        if english {
            "Usage incomplete".into()
        } else {
            "Chưa đủ dữ liệu token".into()
        }
    } else if !row.cost.basis.is_empty() && row.cost.basis != "price" && row.cost.basis != "none" {
        row.cost.basis.clone()
    } else {
        String::new()
    };
    let avg_duration_label = row
        .avg_duration_ms
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map(|ms| format_duration_ms(ms.round() as u64))
        .unwrap_or_else(|| "—".into());
    let tokens_label = format_opt_token_compact(row.tokens.total);

    let (input_price, cached_price, output_price, billing) = match price_entry {
        Some(p) => (
            p.input
                .filter(|v| v.is_finite())
                .map(format_decimal)
                .unwrap_or_default(),
            p.cached_input
                .filter(|v| v.is_finite())
                .map(format_decimal)
                .unwrap_or_default(),
            p.output
                .filter(|v| v.is_finite())
                .map(format_decimal)
                .unwrap_or_default(),
            p.billing.clone().unwrap_or_else(|| {
                if p.input.is_some() || p.cached_input.is_some() || p.output.is_some() {
                    "api".into()
                } else {
                    String::new()
                }
            }),
        ),
        None => (String::new(), String::new(), String::new(), String::new()),
    };

    EvalModelRow {
        id: row.id.clone().into(),
        model: row.model.clone().into(),
        agent: row.agent.clone().unwrap_or_default().into(),
        provider: row.provider.clone().unwrap_or_default().into(),
        runs: row.runs as i32,
        rank_label: rank_label.into(),
        score_label: score_label.into(),
        review_label: review_label.into(),
        bench_label: bench_label.into(),
        success_label: success_label.into(),
        speed_label: speed_label.into(),
        cost_label: cost_label.into(),
        tokens_label: tokens_label.into(),
        provisional: row.provisional,
        warnings_text: row.warnings.join(" · ").into(),
        price_key: price_key.into(),
        input_price: input_price.into(),
        cached_price: cached_price.into(),
        output_price: output_price.into(),
        billing: billing.into(),
        user_score_label: user_score_label.into(),
        defects_label: defects_label.into(),
        equiv_cost_label: equiv_cost_label.into(),
        per_run_cost_label: per_run_cost_label.into(),
        coverage_label: coverage_label.into(),
        avg_duration_label: avg_duration_label.into(),
        out_tps_label: out_tps_label.into(),
        total_tps_label: total_tps_label.into(),
    }
}

/// Maps benchmark score entries sorted newest-first into Slint `BenchScoreRow` items.
pub fn to_bench_score_rows(benches: &[BenchScore]) -> Vec<BenchScoreRow> {
    let mut sorted: Vec<&BenchScore> = benches.iter().collect();
    sorted.sort_by(|a, b| b.measured_at.cmp(&a.measured_at).then_with(|| a.id.cmp(&b.id)));
    sorted
        .into_iter()
        .map(|b| {
            let scale = b.scale.as_deref().unwrap_or("").trim();
            let score_label = if scale.is_empty() || scale == "%" {
                format!("{}{scale}", format_decimal(b.score))
            } else {
                format!("{} {scale}", format_decimal(b.score))
            };
            let measured_label = if b.measured_at > 0 {
                agent_fleet_core::core::local_day_from_ms(b.measured_at)
            } else {
                "—".into()
            };
            BenchScoreRow {
                id: b.id.clone().into(),
                model: b.model.clone().into(),
                benchmark: b.benchmark.clone().into(),
                score_label: score_label.into(),
                source: b.source.clone().into(),
                url: b.url.clone().unwrap_or_default().into(),
                measured_label: measured_label.into(),
            }
        })
        .collect()
}

/// Builds output token/s comparison bars sorted fastest-first, skipping missing/zero rates.
pub fn build_eval_speed_bars(eval: &EvalResponse) -> Vec<EvalSpeedBarRow> {
    let mut ranked: Vec<(&EvalRow, f64)> = eval
        .rows
        .iter()
        .filter_map(|row| {
            row.speed
                .out_tps
                .filter(|v| v.is_finite() && *v > 0.0)
                .map(|tps| (row, tps))
        })
        .collect();
    ranked.sort_by(|a, b| {
        b.1.total_cmp(&a.1)
            .then_with(|| a.0.model.cmp(&b.0.model))
            .then_with(|| a.0.id.cmp(&b.0.id))
    });
    let max_tps = ranked.first().map(|x| x.1).unwrap_or(0.0);
    ranked
        .into_iter()
        .map(|(row, tps)| EvalSpeedBarRow {
            model: row.model.clone().into(),
            agent: row
                .agent
                .as_deref()
                .map(super::dashboard::short_agent_name)
                .unwrap_or_default()
                .into(),
            tps_label: format!("{tps:.1} tok/s").into(),
            ratio: if max_tps > 0.0 {
                (tps / max_tps).clamp(0.0, 1.0) as f32
            } else {
                0.0
            },
            provisional: row.provisional,
        })
        .collect()
}

/// Syncs persisted ranking weight strings into `EvalState`.
pub fn sync_weights(ctrl: &AppController, app: &App) {
    let weights = ctrl
        .eval_prices
        .as_ref()
        .map(|p| &p.rank_weights)
        .or_else(|| ctrl.eval_data.as_ref().map(|e| &e.rank_weights));
    let (w_rev, w_suc, w_spd, w_cst) = match weights {
        Some(w) => (w.review, w.success, w.speed, w.cost),
        None => (0.5, 0.25, 0.15, 0.1),
    };
    let eval_ui = app.global::<EvalState>();
    eval_ui.set_weight_review(format_decimal(w_rev).into());
    eval_ui.set_weight_success(format_decimal(w_suc).into());
    eval_ui.set_weight_speed(format_decimal(w_spd).into());
    eval_ui.set_weight_cost(format_decimal(w_cst).into());
}

/// Renders all `EvalState` ranking, speed bar, bench, and status properties from `AppController`.
pub fn render(ctrl: &AppController, app: &App) {
    let eval_ui = app.global::<EvalState>();
    let sort_by = eval_ui.get_sort_by().to_string();
    let sort_desc = eval_ui.get_sort_desc();
    let rows = to_eval_model_rows_sorted(
        ctrl.eval_data.as_ref(),
        ctrl.eval_prices.as_ref(),
        ctrl.english(),
        &sort_by,
        sort_desc,
    );
    let unbenched_rows: Vec<EvalModelRow> = rows
        .iter()
        .filter(|r| r.bench_label.as_str() == "—" || r.bench_label.is_empty())
        .cloned()
        .collect();
    let selected_id = eval_ui.get_selected_eval_id().to_string();
    let next_idx = if selected_id.is_empty() {
        -1
    } else {
        rows.iter()
            .position(|r| r.id.as_str() == selected_id)
            .map(|i| i as i32)
            .unwrap_or(-1)
    };
    let speed_bars = ctrl
        .eval_data
        .as_ref()
        .map(build_eval_speed_bars)
        .unwrap_or_default();

    eval_ui.set_days(ctrl.eval_days as i32);
    eval_ui.set_show_all(ctrl.eval_show_all);
    eval_ui.set_selected_eval_idx(next_idx);
    eval_ui.set_loading(ctrl.eval_loading);
    eval_ui.set_saving(ctrl.eval_saving);
    eval_ui.set_error_message(ctrl.eval_error.as_str().into());
    eval_ui.set_save_message(ctrl.eval_save_message.as_str().into());
    eval_ui.set_save_error(ctrl.eval_save_error.as_str().into());
    eval_ui.set_eval_rows(ModelRc::new(VecModel::from(rows)));
    eval_ui.set_unbenched_rows(ModelRc::new(VecModel::from(unbenched_rows)));
    eval_ui.set_speed_bars(ModelRc::new(VecModel::from(speed_bars)));
    eval_ui.set_bench_rows(ModelRc::new(VecModel::from(to_bench_score_rows(
        &ctrl.eval_benches,
    ))));
}

/// Fetches evaluation ranking, model prices, and benchmark scores in the background.
pub fn trigger_fetch(ctrl: &mut AppController, app: &App) {
    ctrl.eval_loaded_once = true;
    if let Some(demo) = ctrl.demo_data.as_ref() {
        ctrl.eval_data = Some(demo.eval.clone());
        ctrl.eval_prices = Some(demo.model_prices.clone());
        ctrl.eval_benches = demo.bench_scores.clone();
        ctrl.eval_loading = false;
        ctrl.eval_error.clear();
        sync_weights(ctrl, app);
        render(ctrl, app);
        return;
    }
    ctrl.eval_gen = ctrl.eval_gen.wrapping_add(1);
    let gen_id = ctrl.eval_gen;
    let days = ctrl.eval_days;
    let show_all = ctrl.eval_show_all;
    ctrl.eval_loading = true;
    ctrl.eval_error.clear();
    render(ctrl, app);

    let dir = ctrl.directory.clone();
    let tx = ctrl.event_tx.clone();
    std::thread::spawn(move || {
        let (eval, prices, benches) = match Backend::from_directory(&dir) {
            Ok(client) => (
                client
                    .eval_summary(days, show_all)
                    .map_err(|e| format!("{e:#}")),
                client.model_prices().map_err(|e| format!("{e:#}")),
                client.bench_scores().map_err(|e| format!("{e:#}")),
            ),
            Err(e) => {
                let msg = format!("{e:#}");
                (Err(msg.clone()), Err(msg.clone()), Err(msg))
            }
        };
        let _ = tx.send(UiEvent::EvalLoaded {
            generation: gen_id,
            eval,
            prices,
            benches,
        });
    });
}

fn set_save_error(ctrl: &mut AppController, app: &App, err: String) {
    ctrl.eval_save_message.clear();
    ctrl.eval_save_error = err;
    render(ctrl, app);
}

fn begin_eval_save(ctrl: &mut AppController, app: &App) {
    ctrl.eval_saving = true;
    ctrl.eval_save_error.clear();
    ctrl.eval_save_message.clear();
    render(ctrl, app);
}

fn fallback_model_prices(ctrl: &AppController) -> ModelPrices {
    ctrl.eval_prices.clone().unwrap_or_else(|| ModelPrices {
        currency: "USD".into(),
        models: Default::default(),
        credits: Default::default(),
        rank_weights: RankWeights::default(),
    })
}

/// Registers all 8 `EvalState` Slint callbacks.
pub fn register(app: &App, ctrl: &Rc<RefCell<AppController>>) {
    let eval_ui = app.global::<EvalState>();

    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        eval_ui.on_select_tab(move |_tab| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            if !st.eval_loaded_once && !st.eval_loading {
                trigger_fetch(&mut st, &app);
            }
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        eval_ui.on_filters_changed(move |days, show_all| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            st.eval_days = days.max(1) as u64;
            st.eval_show_all = show_all;
            trigger_fetch(&mut st, &app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        eval_ui.on_refresh(move || {
            let Some(app) = weak.upgrade() else { return; };
            trigger_fetch(&mut c.borrow_mut(), &app);
        });
    }
    {
        let weak = app.as_weak();
        eval_ui.on_select_eval_row(move |id| {
            if let Some(app) = weak.upgrade() {
                app.global::<EvalState>().set_selected_eval_id(id);
            }
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        eval_ui.on_toggle_sort(move |col| {
            let Some(app) = weak.upgrade() else { return; };
            let col_s = col.trim().to_string();
            if col_s.is_empty() {
                return;
            }
            let eval_ui = app.global::<EvalState>();
            let cur_col = eval_ui.get_sort_by().to_string();
            let cur_desc = eval_ui.get_sort_desc();
            let next_desc = if cur_col == col_s {
                !cur_desc
            } else {
                default_sort_desc(&col_s)
            };
            eval_ui.set_sort_by(col_s.into());
            eval_ui.set_sort_desc(next_desc);
            render(&c.borrow(), &app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        eval_ui.on_save_weights(move |rev, suc, spd, cst| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let english = st.english();
            let parsed = (|| -> std::result::Result<(f64, f64, f64, f64), String> {
                let r = parse_nonneg_f64(&rev, "Review weight", "Trọng số đánh giá", english)?;
                let su = parse_nonneg_f64(&suc, "Success weight", "Trọng số thành công", english)?;
                let sp = parse_nonneg_f64(&spd, "Speed weight", "Trọng số tốc độ", english)?;
                let co = parse_nonneg_f64(&cst, "Cost weight", "Trọng số chi phí", english)?;
                if r + su + sp + co <= 0.0 {
                    return Err(if english {
                        "At least one weight must be greater than 0.".into()
                    } else {
                        "Ít nhất một trọng số phải lớn hơn 0.".into()
                    });
                }
                Ok((r, su, sp, co))
            })();
            let (r, su, sp, co) = match parsed {
                Ok(v) => v,
                Err(err) => {
                    set_save_error(&mut st, &app, err);
                    return;
                }
            };
            let new_weights = RankWeights {
                review: r,
                success: su,
                speed: sp,
                cost: co,
            };
            if st.demo {
                let updated = if let Some(demo) = st.demo_data.as_mut() {
                    demo.model_prices.rank_weights = new_weights.clone();
                    demo.eval.rank_weights = new_weights;
                    Some((demo.model_prices.clone(), demo.eval.clone()))
                } else {
                    None
                };
                if let Some((prices, eval)) = updated {
                    st.eval_prices = Some(prices);
                    st.eval_data = Some(eval);
                }
                st.eval_save_error.clear();
                st.eval_save_message = if english {
                    "Demo mode: updated local ranking weights."
                } else {
                    "Chế độ demo: đã cập nhật trọng số tạm."
                }
                .into();
                sync_weights(&st, &app);
                render(&st, &app);
                return;
            }
            begin_eval_save(&mut st, &app);

            let dir = st.directory.clone();
            let tx = st.event_tx.clone();
            let days = st.eval_days;
            let show_all = st.eval_show_all;
            let fallback_prices = fallback_model_prices(&st);
            std::thread::spawn(move || {
                let result = Backend::from_directory(&dir)
                    .and_then(|client| {
                        let mut next = client.model_prices().unwrap_or(fallback_prices);
                        next.rank_weights = new_weights;
                        let saved = client.save_model_prices(&next)?;
                        let eval = client.eval_summary(days, show_all)?;
                        let benches = client.bench_scores()?;
                        Ok((eval, saved, benches))
                    })
                    .map_err(|e| format!("{e:#}"));
                let _ = tx.send(UiEvent::EvalPricesSaved { result });
            });
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        eval_ui.on_save_price(move |model_key, inp, cac, out, billing| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let english = st.english();
            let model_trim = model_key.trim().to_string();
            if model_trim.is_empty() {
                set_save_error(
                    &mut st,
                    &app,
                    if english {
                        "Model key is required.".into()
                    } else {
                        "Cần nhập tên/khoá model.".into()
                    },
                );
                return;
            }
            let parsed =
                (|| -> std::result::Result<(Option<f64>, Option<f64>, Option<f64>), String> {
                    let i = parse_opt_nonneg_f64(&inp, "Input price", "Giá input", english)?;
                    let ca = parse_opt_nonneg_f64(&cac, "Cached price", "Giá cache", english)?;
                    let o = parse_opt_nonneg_f64(&out, "Output price", "Giá output", english)?;
                    Ok((i, ca, o))
                })();
            let (input_rate, cached_rate, output_rate) = match parsed {
                Ok(v) => v,
                Err(err) => {
                    set_save_error(&mut st, &app, err);
                    return;
                }
            };
            let billing_val = match billing.trim() {
                "free" => "free",
                "included" => "included",
                _ => "api",
            }
            .to_string();

            if st.demo {
                if let Some(demo) = st.demo_data.as_mut() {
                    let entry = demo
                        .model_prices
                        .models
                        .entry(model_trim.clone())
                        .or_insert_with(|| ModelPrice {
                            input: None,
                            cached_input: None,
                            output: None,
                            billing: None,
                            aliases: None,
                            equivalent_of: None,
                            user_score: None,
                            source: None,
                            updated_at: None,
                            note: None,
                        });
                    entry.input = input_rate;
                    entry.cached_input = cached_rate;
                    entry.output = output_rate;
                    entry.billing = Some(billing_val);
                    entry.source = Some("manual".into());
                    st.eval_prices = Some(demo.model_prices.clone());
                }
                st.eval_save_error.clear();
                st.eval_save_message = if english {
                    format!("Demo mode: updated local price for {model_trim}.")
                } else {
                    format!("Chế độ demo: đã cập nhật giá tạm cho {model_trim}.")
                };
                render(&st, &app);
                return;
            }
            begin_eval_save(&mut st, &app);

            let dir = st.directory.clone();
            let tx = st.event_tx.clone();
            let days = st.eval_days;
            let show_all = st.eval_show_all;
            let fallback_prices = fallback_model_prices(&st);
            std::thread::spawn(move || {
                let result = Backend::from_directory(&dir)
                    .and_then(|client| {
                        let mut next = client.model_prices().unwrap_or(fallback_prices);
                        let entry = next.models.entry(model_trim).or_insert_with(|| ModelPrice {
                            input: None,
                            cached_input: None,
                            output: None,
                            billing: None,
                            aliases: None,
                            equivalent_of: None,
                            user_score: None,
                            source: None,
                            updated_at: None,
                            note: None,
                        });
                        entry.input = input_rate;
                        entry.cached_input = cached_rate;
                        entry.output = output_rate;
                        entry.billing = Some(billing_val);
                        entry.source = Some("manual".into());
                        let saved = client.save_model_prices(&next)?;
                        let eval = client.eval_summary(days, show_all)?;
                        let benches = client.bench_scores()?;
                        Ok((eval, saved, benches))
                    })
                    .map_err(|e| format!("{e:#}"));
                let _ = tx.send(UiEvent::EvalPricesSaved { result });
            });
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        eval_ui.on_add_bench(move |model, name, score, scale, source, url| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let english = st.english();
            let payload =
                match build_bench_payload(&model, &name, &score, &scale, &source, &url, english) {
                    Ok(v) => v,
                    Err(err) => {
                        set_save_error(&mut st, &app, err);
                        return;
                    }
                };
            if st.demo {
                if let Some(demo) = st.demo_data.as_mut() {
                    let parsed_score = score.trim().parse::<f64>().unwrap_or(0.0);
                    demo.bench_scores.push(BenchScore {
                        id: format!("bench-demo-{}", demo.bench_scores.len() + 1),
                        model: model.trim().to_string(),
                        agent: None,
                        provider: None,
                        benchmark: name.trim().to_string(),
                        score: parsed_score,
                        scale: if scale.trim().is_empty() {
                            None
                        } else {
                            Some(scale.trim().to_string())
                        },
                        source: if source.trim() == "web" {
                            "web".into()
                        } else {
                            "local".into()
                        },
                        url: if url.trim().is_empty() {
                            None
                        } else {
                            Some(url.trim().to_string())
                        },
                        evaluator: None,
                        task_id: None,
                        measured_at: current_epoch_ms(),
                        note: None,
                    });
                    st.eval_benches = demo.bench_scores.clone();
                }
                st.eval_save_error.clear();
                st.eval_save_message = if english {
                    "Demo mode: added sample benchmark score."
                } else {
                    "Chế độ demo: đã thêm điểm benchmark minh họa."
                }
                .into();
                let eval_state = app.global::<EvalState>();
                eval_state.set_bench_name("".into());
                eval_state.set_bench_score("".into());
                eval_state.set_bench_url("".into());
                render(&st, &app);
                return;
            }
            begin_eval_save(&mut st, &app);

            let dir = st.directory.clone();
            let tx = st.event_tx.clone();
            let days = st.eval_days;
            let show_all = st.eval_show_all;
            std::thread::spawn(move || {
                let result = Backend::from_directory(&dir)
                    .and_then(|client| {
                        client.add_bench_score(&payload)?;
                        let eval = client.eval_summary(days, show_all)?;
                        let prices = client.model_prices()?;
                        let benches = client.bench_scores()?;
                        Ok((eval, prices, benches))
                    })
                    .map_err(|e| format!("{e:#}"));
                let _ = tx.send(UiEvent::EvalBenchMutated {
                    clear_form: true,
                    result,
                });
            });
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        eval_ui.on_delete_bench(move |id| {
            let Some(app) = weak.upgrade() else { return; };
            let id = id.to_string();
            if id.is_empty() {
                return;
            }
            let mut st = c.borrow_mut();
            let english = st.english();
            if st.demo {
                if let Some(demo) = st.demo_data.as_mut() {
                    demo.bench_scores.retain(|b| b.id != id);
                    st.eval_benches = demo.bench_scores.clone();
                }
                st.eval_save_error.clear();
                st.eval_save_message = if english {
                    "Demo mode: removed benchmark score."
                } else {
                    "Chế độ demo: đã xoá điểm benchmark."
                }
                .into();
                render(&st, &app);
                return;
            }
            begin_eval_save(&mut st, &app);

            let dir = st.directory.clone();
            let tx = st.event_tx.clone();
            let days = st.eval_days;
            let show_all = st.eval_show_all;
            std::thread::spawn(move || {
                let result = Backend::from_directory(&dir)
                    .and_then(|client| {
                        client.delete_bench_score(&id)?;
                        let eval = client.eval_summary(days, show_all)?;
                        let prices = client.model_prices()?;
                        let benches = client.bench_scores()?;
                        Ok((eval, prices, benches))
                    })
                    .map_err(|e| format!("{e:#}"));
                let _ = tx.send(UiEvent::EvalBenchMutated {
                    clear_form: false,
                    result,
                });
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::build_demo_data;
    use agent_fleet_core::protocol::{
        EvalCost, EvalReviewSummary, EvalSpeed, EvalTokens,
    };

    #[test]
    fn eval_model_rows_and_bench_rows_map_prices_ranks_and_scales() {
        let demo = build_demo_data();
        let eval_rows = to_eval_model_rows(Some(&demo.eval), Some(&demo.model_prices));
        assert_eq!(eval_rows.len(), 3);
        assert_eq!(eval_rows[0].rank_label.as_str(), "#1");
        assert_eq!(eval_rows[0].price_key.as_str(), "gpt-5.4");
        assert_eq!(eval_rows[0].input_price.as_str(), "2.5");
        assert_eq!(eval_rows[0].billing.as_str(), "api");
        assert_eq!(eval_rows[2].rank_label.as_str(), "—");
        assert_eq!(eval_rows[2].cost_label.as_str(), "—");
        assert!(eval_rows[2].provisional);
        assert!(to_eval_model_rows(None, None).is_empty());

        let bench_rows = to_bench_score_rows(&demo.bench_scores);
        assert_eq!(bench_rows.len(), 2);
        // Sorted descending by measured_at -> bench-demo-2 first
        assert_eq!(bench_rows[0].id.as_str(), "bench-demo-2");
        assert_eq!(bench_rows[0].score_label.as_str(), "88.5%");
        assert_eq!(bench_rows[0].source.as_str(), "local");
        assert_eq!(bench_rows[1].id.as_str(), "bench-demo-1");
        assert_eq!(bench_rows[1].source.as_str(), "web");
    }

    #[test]
    fn eval_speed_bars_sort_descending_and_skip_missing_speeds() {
        let demo = build_demo_data();
        let mut eval = demo.eval.clone();
        eval.rows.push(EvalRow {
            id: "zero-speed".into(),
            model: "no-speed".into(),
            agent: Some("dsh".into()),
            provider: None,
            price_key: None,
            price_configured: None,
            user_score: None,
            identity_verified: false,
            runs: 1,
            success_rate: None,
            avg_duration_ms: None,
            tokens: EvalTokens::default(),
            speed: EvalSpeed {
                out_tps: None,
                total_tps: None,
                samples: 0,
            },
            review: EvalReviewSummary::default(),
            bench: vec![],
            cost: EvalCost {
                usd: None,
                equivalent_usd: None,
                basis: "none".into(),
                per_run_usd: None,
                coverage: 0,
                total_runs: 1,
            },
            rank: None,
            rank_score: None,
            provisional: true,
            warnings: vec![],
        });
        let bars = build_eval_speed_bars(&eval);
        assert_eq!(bars.len(), 3);
        assert_eq!(bars[0].model.as_str(), "DeepSeek-Flash");
        assert_eq!(bars[0].agent.as_str(), "Qoder");
        assert_eq!(bars[0].tps_label.as_str(), "71.2 tok/s");
        assert!((bars[0].ratio - 1.0).abs() < 0.001);
        assert!(bars[1].ratio < bars[0].ratio && bars[2].ratio < bars[1].ratio);
    }

    #[test]
    fn eval_model_rows_populate_extended_metrics_and_coverage() {
        let demo = build_demo_data();
        let rows_en = to_eval_model_rows_with_lang(Some(&demo.eval), Some(&demo.model_prices), true);
        assert_eq!(rows_en[0].user_score_label.as_str(), "92");
        assert_eq!(rows_en[0].defects_label.as_str(), "1");
        assert_eq!(rows_en[0].equiv_cost_label.as_str(), "$0.42");
        assert_eq!(rows_en[0].per_run_cost_label.as_str(), "$0.05");
        assert_eq!(rows_en[0].coverage_label.as_str(), "");
        assert_eq!(rows_en[0].avg_duration_label.as_str(), "46s");
        assert_eq!(rows_en[0].out_tps_label.as_str(), "43");
        assert_eq!(rows_en[0].total_tps_label.as_str(), "180");

        assert_eq!(rows_en[2].user_score_label.as_str(), "—");
        assert_eq!(rows_en[2].defects_label.as_str(), "0");
        assert_eq!(rows_en[2].equiv_cost_label.as_str(), "$0.0057");
        assert_eq!(rows_en[2].per_run_cost_label.as_str(), "—");
        assert_eq!(rows_en[2].coverage_label.as_str(), "Usage incomplete");
        assert_eq!(rows_en[2].out_tps_label.as_str(), "71");

        let mut custom = demo.eval.clone();
        custom.rows[0].cost.coverage = 99;
        custom.rows[0].cost.total_runs = 100;
        custom.rows[0].speed.out_tps = Some(6.14);
        custom.rows[0].review.count = 0;

        let custom_en = to_eval_model_rows_with_lang(Some(&custom), Some(&demo.model_prices), true);
        assert_eq!(custom_en[0].coverage_label.as_str(), "Partial · 99/100 runs");
        assert_eq!(custom_en[0].out_tps_label.as_str(), "6.1");
        assert_eq!(custom_en[0].defects_label.as_str(), "—");

        let custom_vi = to_eval_model_rows_with_lang(Some(&custom), Some(&demo.model_prices), false);
        assert_eq!(custom_vi[0].coverage_label.as_str(), "Chưa đủ · 99/100 lượt");
        assert_eq!(custom_vi[2].coverage_label.as_str(), "Chưa đủ dữ liệu token");
    }

    #[test]
    fn eval_rows_sort_by_metric_columns_and_keep_none_last() {
        let demo = build_demo_data();
        let by_speed_desc = to_eval_model_rows_sorted(
            Some(&demo.eval),
            Some(&demo.model_prices),
            true,
            "speed",
            true,
        );
        assert_eq!(by_speed_desc[0].model.as_str(), "DeepSeek-Flash");
        assert_eq!(by_speed_desc[2].model.as_str(), "gpt-5.4");

        let by_cost_asc = to_eval_model_rows_sorted(
            Some(&demo.eval),
            Some(&demo.model_prices),
            true,
            "cost",
            false,
        );
        assert_eq!(by_cost_asc[0].cost_label.as_str(), "$0.04");
        assert_eq!(by_cost_asc[1].cost_label.as_str(), "$0.42");
        assert_eq!(by_cost_asc[2].cost_label.as_str(), "—");

        let by_model_asc = to_eval_model_rows_sorted(
            Some(&demo.eval),
            Some(&demo.model_prices),
            true,
            "model",
            false,
        );
        assert_eq!(by_model_asc[0].model.as_str(), "DeepSeek-Flash");
    }
}
