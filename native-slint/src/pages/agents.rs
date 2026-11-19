//! Agents CLI & Model Catalog page view-model builders, state rendering, probes, and callbacks.

use crate::app_state::{AppController, UiEvent};
use crate::backend::{Backend, segment};
use crate::pages::common::{format_decimal, format_token_count};
use agent_fleet_core::protocol::{AgentModel, AgentModelList, CalibratedRate, ModelRates};
use fleet_slint_ui::{AgentsState, App, ModelCatalogRow, ShellState, TerminalUiState};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::{cell::RefCell, rc::Rc};

fn format_model_rates(rates: &ModelRates) -> String {
    let mut parts = Vec::new();
    if let Some(c) = rates.credit.filter(|v| v.is_finite()) {
        parts.push(format!("{} cr/1M", format_decimal(c)));
    }
    if let Some(p5) = rates.pct5h.filter(|v| v.is_finite()) {
        parts.push(format!("{}%/5h", format_decimal(p5)));
    }
    if let Some(pw) = rates.pct_week.filter(|v| v.is_finite()) {
        parts.push(format!("{}%/wk", format_decimal(pw)));
    }
    if parts.is_empty() {
        "—".into()
    } else {
        parts.join(" · ")
    }
}

fn format_rate_num(value: Option<f64>) -> String {
    match value.filter(|v| v.is_finite()) {
        Some(v) => format_decimal((v * 1000.0).round() / 1000.0),
        None => "—".into(),
    }
}

fn format_rate_delta(manual: Option<f64>, calibrated: Option<f64>) -> String {
    match (
        manual.filter(|v| v.is_finite()),
        calibrated.filter(|v| v.is_finite() && *v != 0.0),
    ) {
        (Some(m), Some(c)) => {
            let delta = ((m - c) / c) * 100.0;
            let rounded = (delta * 10.0).round() / 10.0;
            let sign = if rounded > 0.0 { "+" } else { "" };
            format!("{sign}{}%", format_decimal(rounded))
        }
        _ => "—".into(),
    }
}

fn format_unit_cal_summary(
    manual: Option<f64>,
    cal: Option<&CalibratedRate>,
    english: bool,
    include_delta: bool,
) -> String {
    let per1_m = cal.and_then(|c| c.per1_m).filter(|v| v.is_finite());
    let samples = cal.map(|c| c.samples).unwrap_or(0);
    let enough = cal.map(|c| c.enough).unwrap_or(false);

    let mut parts = Vec::new();
    parts.push(format_rate_num(per1_m));
    if samples > 0 {
        parts.push(if english {
            format!("{samples} samples")
        } else {
            format!("{samples} mẫu")
        });
    }
    if !enough {
        parts.push(if english {
            "Low samples".into()
        } else {
            "Chưa đủ mẫu".into()
        });
    }
    if include_delta {
        parts.push(format_rate_delta(manual, per1_m));
    }
    parts.join("  ·  ")
}

/// Maps an `AgentModelList` into sorted `ModelCatalogRow` entries for the model catalog.
pub fn to_model_catalog_rows(agent: &str, list: Option<&AgentModelList>) -> Vec<ModelCatalogRow> {
    to_model_catalog_rows_filtered(agent, list, "all", "", false)
}

/// Filters and maps an `AgentModelList` according to `filter` (`"used" | "hidden" | "all"`) and `query`.
pub fn to_model_catalog_rows_filtered(
    agent: &str,
    list: Option<&AgentModelList>,
    filter: &str,
    query: &str,
    english: bool,
) -> Vec<ModelCatalogRow> {
    let Some(list) = list else {
        return Vec::new();
    };
    let effective_agent = if list.agent.is_empty() {
        agent
    } else {
        list.agent.as_str()
    };
    let needle = query.trim().to_ascii_lowercase();
    let mut sorted: Vec<&AgentModel> = list
        .models
        .iter()
        .filter(|m| {
            if !needle.is_empty()
                && !m.id.to_ascii_lowercase().contains(&needle)
                && !m.label.to_ascii_lowercase().contains(&needle)
            {
                return false;
            }
            match filter {
                "hidden" => m.hidden,
                "used" => !m.hidden && (m.pinned || m.tokens7d.is_some_and(|t| t > 0)),
                _ => true,
            }
        })
        .collect();
    sorted.sort_by(|a, b| {
        b.pinned
            .cmp(&a.pinned)
            .then_with(|| a.hidden.cmp(&b.hidden))
            .then_with(|| a.label.cmp(&b.label))
            .then_with(|| a.id.cmp(&b.id))
    });
    sorted
        .into_iter()
        .map(|m| {
            let calibrated = m
                .calibrated
                .iter()
                .find_map(|c| {
                    c.per1_m
                        .filter(|v| v.is_finite())
                        .map(|v| format!("{:.2} {} ({}s)", v, c.unit, c.samples))
                })
                .unwrap_or_else(|| "—".into());
            let tokens7d_label = m
                .tokens7d
                .map(format_token_count)
                .unwrap_or_else(|| "—".into());
            let is_default = list.default_model.as_deref() == Some(m.id.as_str());
            let manual_credit = m
                .manual_rates
                .credit
                .filter(|v| v.is_finite())
                .map(format_decimal)
                .unwrap_or_default();
            let manual_pct5h = m
                .manual_rates
                .pct5h
                .filter(|v| v.is_finite())
                .map(format_decimal)
                .unwrap_or_default();
            let manual_pct_week = m
                .manual_rates
                .pct_week
                .filter(|v| v.is_finite())
                .map(format_decimal)
                .unwrap_or_default();

            let cal_credit = m.calibrated.iter().find(|c| c.unit == "credit");
            let cal_5h = m.calibrated.iter().find(|c| c.unit == "pct5h");
            let cal_wk = m.calibrated.iter().find(|c| c.unit == "pctWeek");

            let (calibrated_samples_label, delta_label) = match effective_agent {
                "codex" | "agy" => (
                    format_unit_cal_summary(m.manual_rates.pct5h, cal_5h, english, true),
                    format_unit_cal_summary(m.manual_rates.pct_week, cal_wk, english, true),
                ),
                "qodercli" => (
                    format_unit_cal_summary(m.manual_rates.credit, cal_credit, english, false),
                    format_rate_delta(
                        m.manual_rates.credit,
                        cal_credit.and_then(|c| c.per1_m),
                    ),
                ),
                _ => (
                    m.calibrated
                        .first()
                        .map(|c| format_unit_cal_summary(None, Some(c), english, false))
                        .unwrap_or_default(),
                    "—".into(),
                ),
            };

            ModelCatalogRow {
                agent: effective_agent.into(),
                id: m.id.clone().into(),
                label: m.label.clone().into(),
                pinned: m.pinned,
                hidden: m.hidden,
                rate_label: format_model_rates(&m.manual_rates).into(),
                calibrated_label: calibrated.into(),
                tokens7d_label: tokens7d_label.into(),
                is_default,
                manual_credit: manual_credit.into(),
                manual_pct5h: manual_pct5h.into(),
                manual_pct_week: manual_pct_week.into(),
                calibrated_samples_label: calibrated_samples_label.into(),
                delta_label: delta_label.into(),
            }
        })
        .collect()
}

/// Renders all `AgentsState` properties from `AppController`.
pub fn render(ctrl: &AppController, app: &App) {
    let english = ctrl.english();
    let now_ms = ctrl.effective_now_ms();
    let tool_rows = ctrl.with_cache(|cache| {
        super::dashboard::tool_rows_for_controller(ctrl, cache, now_ms, english)
    });
    let checked_at_label = super::dashboard::latest_checked_at_label(ctrl.dash_snapshot.as_ref());

    let agents_ui = app.global::<AgentsState>();
    let detail_agent = agents_ui.get_detail_agent().to_string();
    let active_catalog_agent = if !detail_agent.is_empty() {
        detail_agent.as_str()
    } else {
        ctrl.dash_catalog_agent.as_str()
    };
    let catalog_filter = agents_ui.get_catalog_filter().to_string();
    let catalog_query = agents_ui.get_catalog_query().to_string();
    let catalog_rows = to_model_catalog_rows_filtered(
        active_catalog_agent,
        ctrl.dash_catalog.get(active_catalog_agent),
        &catalog_filter,
        &catalog_query,
        english,
    );

    if !detail_agent.is_empty() {
        if let Some(detail_row) = tool_rows.iter().find(|r| r.agent.as_str() == detail_agent) {
            agents_ui.set_detail_tool(detail_row.clone());
        }
    }
    agents_ui.set_tools(ModelRc::new(VecModel::from(tool_rows)));
    agents_ui.set_catalog_models(ModelRc::new(VecModel::from(catalog_rows)));
    if agents_ui.get_selected_catalog_agent().as_str() != active_catalog_agent {
        agents_ui.set_selected_catalog_agent(active_catalog_agent.into());
    }
    agents_ui.set_loading(ctrl.dash_loading);
    agents_ui.set_checking_all(ctrl.dash_checking_all);
    agents_ui.set_checking_progress_label(ctrl.dash_checking_progress.as_str().into());
    agents_ui.set_checked_at_label(checked_at_label.into());
    agents_ui.set_error_message(ctrl.dash_error.as_str().into());
    agents_ui.set_notice_message(ctrl.dash_notice.as_str().into());
    agents_ui.set_notice_tone(ctrl.dash_notice_tone.as_str().into());
    agents_ui.set_catalog_loading(ctrl.dash_catalog_loading);
    agents_ui.set_catalog_error(ctrl.dash_catalog_error.as_str().into());
}

/// Fetches the model catalog for `agent` (or hydrates from demo fixtures).
pub fn trigger_catalog_fetch(ctrl: &mut AppController, app: &App, agent: &str) {
    trigger_catalog_fetch_with_refresh(ctrl, app, agent, false);
}

fn trigger_catalog_fetch_with_refresh(
    ctrl: &mut AppController,
    app: &App,
    agent: &str,
    refresh: bool,
) {
    let agent = agent.trim().to_string();
    if agent.is_empty() {
        return;
    }
    ctrl.dash_catalog_agent = agent.clone();
    if let Some(demo) = ctrl.demo_data.as_ref() {
        if let Some(list) = demo.models_by_agent.get(&agent) {
            ctrl.dash_catalog.insert(agent, list.clone());
        }
        ctrl.dash_catalog_loading = false;
        ctrl.dash_catalog_error.clear();
        render(ctrl, app);
        return;
    }
    ctrl.dash_catalog_gen = ctrl.dash_catalog_gen.wrapping_add(1);
    let gen_id = ctrl.dash_catalog_gen;
    ctrl.dash_catalog_loading = true;
    ctrl.dash_catalog_error.clear();
    render(ctrl, app);

    let dir = ctrl.directory.clone();
    let tx = ctrl.event_tx.clone();
    std::thread::spawn(move || {
        let result = Backend::from_directory(&dir)
            .and_then(|c| c.agent_models(&agent, refresh))
            .map_err(|e| format!("{e:#}"));
        let _ = tx.send(UiEvent::DashboardCatalogLoaded {
            generation: gen_id,
            agent,
            result,
        });
    });
}

/// Opens the full-page `ToolDetail` view for `agent` and ensures its model catalog is loaded.
pub fn open_agent_detail(ctrl: &mut AppController, app: &App, agent: &str) {
    let agent = agent.trim().to_string();
    if agent.is_empty() {
        return;
    }
    let agents_ui = app.global::<AgentsState>();
    agents_ui.set_catalog_modal_open(false);
    agents_ui.set_catalog_query("".into());
    agents_ui.set_detail_agent(agent.as_str().into());
    agents_ui.set_selected_catalog_agent(agent.as_str().into());
    ctrl.dash_catalog_agent = agent.clone();
    if ctrl.dash_catalog.contains_key(&agent) {
        ctrl.dash_catalog_loading = false;
        ctrl.dash_catalog_error.clear();
        render(ctrl, app);
    } else {
        trigger_catalog_fetch(ctrl, app, &agent);
    }
}

fn parse_rate_input(raw: &str, english: bool) -> std::result::Result<Option<f64>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let normalized = trimmed.replace(',', ".");
    let val = normalized.parse::<f64>().map_err(|_| {
        if english {
            "Rate must be a valid non-negative number.".to_string()
        } else {
            "Đơn giá phải là số hợp lệ >= 0.".to_string()
        }
    })?;
    if !val.is_finite() || val < 0.0 {
        return Err(if english {
            "Rate must be >= 0.".to_string()
        } else {
            "Đơn giá phải >= 0.".to_string()
        });
    }
    Ok(Some(val))
}

fn build_rate_patch_body(rates: &ModelRates) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    if let Some(c) = rates.credit.filter(|v| v.is_finite() && *v >= 0.0) {
        map.insert("credit".into(), serde_json::json!(c));
    }
    if let Some(p5) = rates.pct5h.filter(|v| v.is_finite() && *v >= 0.0) {
        map.insert("pct5h".into(), serde_json::json!(p5));
    }
    if let Some(pw) = rates.pct_week.filter(|v| v.is_finite() && *v >= 0.0) {
        map.insert("pctWeek".into(), serde_json::json!(pw));
    }
    if map.is_empty() {
        serde_json::json!({ "rates": serde_json::Value::Null })
    } else {
        serde_json::json!({ "rates": serde_json::Value::Object(map) })
    }
}

fn save_catalog_model_rate(
    ctrl: &Rc<RefCell<AppController>>,
    app: &App,
    agent: String,
    model_id: String,
    unit: String,
    raw_value: String,
) {
    let mut st = ctrl.borrow_mut();
    let english = st.english();
    let parsed = match parse_rate_input(&raw_value, english) {
        Ok(v) => v,
        Err(err) => {
            st.dash_catalog_error = err;
            render(&st, app);
            return;
        }
    };

    let mut next_rates = st
        .dash_catalog
        .get(&agent)
        .and_then(|list| list.models.iter().find(|m| m.id == model_id))
        .map(|m| m.manual_rates.clone())
        .unwrap_or_default();

    match unit.as_str() {
        "credit" => next_rates.credit = parsed,
        "pct5h" => next_rates.pct5h = parsed,
        "pctWeek" => next_rates.pct_week = parsed,
        _ => return,
    }

    if st.demo {
        if let Some(demo) = st.demo_data.as_mut()
            && let Some(list) = demo.models_by_agent.get_mut(&agent)
            && let Some(entry) = list.models.iter_mut().find(|m| m.id == model_id)
        {
            entry.manual_rates = next_rates.clone();
        }
        if let Some(list) = st.dash_catalog.get_mut(&agent)
            && let Some(entry) = list.models.iter_mut().find(|m| m.id == model_id)
        {
            entry.manual_rates = next_rates;
        }
        st.dash_catalog_error.clear();
        render(&st, app);
        return;
    }

    let body = build_rate_patch_body(&next_rates);
    st.dash_catalog_gen = st.dash_catalog_gen.wrapping_add(1);
    let gen_id = st.dash_catalog_gen;
    st.dash_catalog_loading = true;
    st.dash_catalog_error.clear();
    render(&st, app);

    let dir = st.directory.clone();
    let tx = st.event_tx.clone();
    std::thread::spawn(move || {
        let result = Backend::from_directory(&dir)
            .and_then(|client| {
                let path = format!(
                    "/api/agents/{}/models/{}",
                    segment(&agent),
                    segment(&model_id)
                );
                client.request(reqwest::Method::PATCH, &path, Some(&body))?;
                client.agent_models(&agent, false)
            })
            .map_err(|e| format!("{e:#}"));
        let _ = tx.send(UiEvent::DashboardCatalogLoaded {
            generation: gen_id,
            agent,
            result,
        });
    });
}

fn patch_catalog_model(
    ctrl: &Rc<RefCell<AppController>>,
    app: &App,
    agent: String,
    model_id: String,
    pinned: Option<bool>,
    hidden: Option<bool>,
) {
    let mut st = ctrl.borrow_mut();
    if st.demo {
        if let Some(demo) = st.demo_data.as_mut()
            && let Some(list) = demo.models_by_agent.get_mut(&agent)
            && let Some(entry) = list.models.iter_mut().find(|m| m.id == model_id)
        {
            if let Some(p) = pinned {
                entry.pinned = p;
            }
            if let Some(h) = hidden {
                entry.hidden = h;
            }
        }
        if let Some(list) = st.dash_catalog.get_mut(&agent)
            && let Some(entry) = list.models.iter_mut().find(|m| m.id == model_id)
        {
            if let Some(p) = pinned {
                entry.pinned = p;
            }
            if let Some(h) = hidden {
                entry.hidden = h;
            }
        }
        render(&st, app);
        return;
    }
    st.dash_catalog_gen = st.dash_catalog_gen.wrapping_add(1);
    let gen_id = st.dash_catalog_gen;
    st.dash_catalog_loading = true;
    st.dash_catalog_error.clear();
    render(&st, app);

    let dir = st.directory.clone();
    let tx = st.event_tx.clone();
    std::thread::spawn(move || {
        let result = Backend::from_directory(&dir)
            .and_then(|client| {
                client.patch_agent_model(&agent, &model_id, pinned, hidden)?;
                client.agent_models(&agent, false)
            })
            .map_err(|e| format!("{e:#}"));
        let _ = tx.send(UiEvent::DashboardCatalogLoaded {
            generation: gen_id,
            agent,
            result,
        });
    });
}

/// Registers all `AgentsState` Slint callbacks.
pub fn register(app: &App, ctrl: &Rc<RefCell<AppController>>) {
    let agents_ui = app.global::<AgentsState>();

    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        agents_ui.on_check_all(move || {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            if st.demo {
                st.dash_notice_tone = "info".into();
                st.dash_notice = if st.english() {
                    "Demo mode shows sample Agent CLI checks."
                } else {
                    "Chế độ demo hiển thị trạng thái Agent CLI minh họa."
                }
                .into();
                render(&st, &app);
                return;
            }
            if st.dash_checking_all {
                return;
            }
            let agents: Vec<String> = st
                .dash_snapshot
                .as_ref()
                .filter(|s| !s.tools.is_empty())
                .map(|s| s.tools.iter().map(|t| t.agent.clone()).collect())
                .unwrap_or_else(|| {
                    vec![
                        "codex".into(),
                        "qodercli".into(),
                        "agy".into(),
                        "opencode".into(),
                        "dsh".into(),
                    ]
                });
            let total = agents.len();
            st.dash_gen = st.dash_gen.wrapping_add(1);
            let gen_id = st.dash_gen;
            st.dash_checking_all = true;
            st.dash_checking_agent = agents.first().cloned();
            st.dash_checking_progress = format!("1/{total}");
            st.dash_error.clear();
            st.dash_notice.clear();
            super::dashboard::render(&st, &app);
            render(&st, &app);

            let dir = st.directory.clone();
            let tx = st.event_tx.clone();
            std::thread::spawn(move || {
                let client = match Backend::from_directory(&dir) {
                    Ok(c) => c,
                    Err(err) => {
                        let msg = format!("{err:#}");
                        let _ = tx.send(UiEvent::DashboardCheckStep {
                            generation: gen_id,
                            index: 0,
                            total,
                            current_agent: None,
                            completed_tool: None,
                            snapshot: None,
                            errors: vec![msg],
                            finished: true,
                        });
                        return;
                    }
                };
                let mut errors = Vec::new();
                for (idx, agent) in agents.iter().enumerate() {
                    let _ = tx.send(UiEvent::DashboardCheckStep {
                        generation: gen_id,
                        index: idx,
                        total,
                        current_agent: Some(agent.clone()),
                        completed_tool: None,
                        snapshot: None,
                        errors: Vec::new(),
                        finished: false,
                    });
                    let res = client
                        .check_dashboard_agent(agent)
                        .map_err(|e| format!("{e:#}"));
                    if let Err(ref err) = res {
                        errors.push(format!("{agent}: {err}"));
                    }
                    let _ = tx.send(UiEvent::DashboardCheckStep {
                        generation: gen_id,
                        index: idx,
                        total,
                        current_agent: None,
                        completed_tool: Some((agent.clone(), res)),
                        snapshot: None,
                        errors: Vec::new(),
                        finished: false,
                    });
                }
                let snapshot = client.dashboard().ok();
                let _ = tx.send(UiEvent::DashboardCheckStep {
                    generation: gen_id,
                    index: total.saturating_sub(1),
                    total,
                    current_agent: None,
                    completed_tool: None,
                    snapshot,
                    errors,
                    finished: true,
                });
            });
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        agents_ui.on_refresh(move || {
            let Some(app) = weak.upgrade() else { return; };
            super::dashboard::trigger_fetch(&mut c.borrow_mut(), &app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        agents_ui.on_check_agent(move |agent| {
            let Some(app) = weak.upgrade() else { return; };
            let agent = agent.to_string();
            let mut st = c.borrow_mut();
            if st.demo {
                st.dash_notice_tone = "info".into();
                st.dash_notice = if st.english() {
                    format!("Demo mode: skipped live probe for {agent}.")
                } else {
                    format!("Chế độ demo: bỏ qua kiểm tra trực tiếp cho {agent}.")
                };
                render(&st, &app);
                return;
            }
            if st.dash_checking_all {
                return;
            }
            st.dash_gen = st.dash_gen.wrapping_add(1);
            let gen_id = st.dash_gen;
            st.dash_checking_agent = Some(agent.clone());
            st.dash_error.clear();
            st.dash_notice.clear();
            super::dashboard::render(&st, &app);
            render(&st, &app);

            let dir = st.directory.clone();
            let tx = st.event_tx.clone();
            std::thread::spawn(move || {
                let (completed_tool, snapshot, errors) = match Backend::from_directory(&dir) {
                    Ok(client) => {
                        let tool_res = client
                            .check_dashboard_agent(&agent)
                            .map_err(|e| format!("{e:#}"));
                        let mut errs = Vec::new();
                        if let Err(ref e) = tool_res {
                            errs.push(format!("{agent}: {e}"));
                        }
                        let snap = client.dashboard().ok();
                        (Some((agent, tool_res)), snap, errs)
                    }
                    Err(err) => (None, None, vec![format!("{err:#}")]),
                };
                let _ = tx.send(UiEvent::DashboardCheckStep {
                    generation: gen_id,
                    index: 0,
                    total: 1,
                    current_agent: None,
                    completed_tool,
                    snapshot,
                    errors,
                    finished: true,
                });
            });
        });
    }
    {
        let weak = app.as_weak();
        agents_ui.on_open_agent_terminal(move |agent| {
            let Some(app) = weak.upgrade() else { return; };
            let agents_ui = app.global::<AgentsState>();
            agents_ui.set_catalog_modal_open(false);
            agents_ui.set_detail_agent("".into());
            let shell = app.global::<ShellState>();
            shell.set_mobile_nav_open(false);
            shell.set_active_page("terminal".into());
            shell.set_show_terminal(true);
            app.global::<TerminalUiState>()
                .invoke_open_terminal(agent);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        agents_ui.on_select_catalog_agent(move |agent| {
            let Some(app) = weak.upgrade() else { return; };
            let agent = agent.to_string();
            let mut st = c.borrow_mut();
            st.dash_catalog_agent = agent.clone();
            if st.dash_catalog.contains_key(&agent) {
                st.dash_catalog_loading = false;
                st.dash_catalog_error.clear();
                render(&st, &app);
            } else {
                trigger_catalog_fetch(&mut st, &app, &agent);
            }
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        agents_ui.on_refresh_catalog(move |agent| {
            let Some(app) = weak.upgrade() else { return; };
            trigger_catalog_fetch_with_refresh(&mut c.borrow_mut(), &app, agent.as_str(), true);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        agents_ui.on_toggle_pin_model(move |agent, model_id, pinned| {
            let Some(app) = weak.upgrade() else { return; };
            patch_catalog_model(&c, &app, agent.into(), model_id.into(), Some(pinned), None);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        agents_ui.on_toggle_hide_model(move |agent, model_id, hidden| {
            let Some(app) = weak.upgrade() else { return; };
            patch_catalog_model(&c, &app, agent.into(), model_id.into(), None, Some(hidden));
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        agents_ui.on_open_task(move |id| {
            let Some(app) = weak.upgrade() else { return; };
            super::dashboard::open_task(&c, &app, id.as_str());
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        agents_ui.on_open_agent_detail(move |agent| {
            let Some(app) = weak.upgrade() else { return; };
            open_agent_detail(&mut c.borrow_mut(), &app, agent.as_str());
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        agents_ui.on_close_agent_detail(move || {
            let Some(app) = weak.upgrade() else { return; };
            app.global::<AgentsState>().set_detail_agent("".into());
            render(&c.borrow(), &app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        agents_ui.on_copy_cli_path(move |path| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let english = st.english();
            match crate::clipboard::copy_text(path.as_str()) {
                Ok(()) => {
                    st.dash_notice_tone = "ok".into();
                    st.dash_notice = if english {
                        "CLI path copied."
                    } else {
                        "Đã sao chép đường dẫn CLI."
                    }
                    .into();
                }
                Err(err) => {
                    st.dash_notice_tone = "warn".into();
                    st.dash_notice = format!("{err:#}");
                }
            }
            render(&st, &app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        agents_ui.on_set_catalog_filter(move |filter| {
            let Some(app) = weak.upgrade() else { return; };
            app.global::<AgentsState>().set_catalog_filter(filter);
            render(&c.borrow(), &app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        agents_ui.on_set_catalog_query(move |query| {
            let Some(app) = weak.upgrade() else { return; };
            app.global::<AgentsState>().set_catalog_query(query);
            render(&c.borrow(), &app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        agents_ui.on_save_model_rate(move |agent, model_id, unit, value| {
            let Some(app) = weak.upgrade() else { return; };
            save_catalog_model_rate(
                &c,
                &app,
                agent.into(),
                model_id.into(),
                unit.into(),
                value.into(),
            );
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::build_demo_data;
    use agent_fleet_core::protocol::CalibratedRate;

    #[test]
    fn model_catalog_rows_preserve_none_vs_zero_and_sort_pinned_first() {
        let catalog = AgentModelList {
            agent: "opencode".into(),
            default_model: None,
            verified: true,
            fetched_at: None,
            models: vec![
                AgentModel {
                    id: "m-null".into(),
                    label: "Null tokens".into(),
                    pinned: false,
                    hidden: false,
                    manual_rates: ModelRates::default(),
                    calibrated: vec![],
                    tokens7d: None,
                },
                AgentModel {
                    id: "m-hidden".into(),
                    label: "A Hidden".into(),
                    pinned: false,
                    hidden: true,
                    manual_rates: ModelRates::default(),
                    calibrated: vec![],
                    tokens7d: Some(1200),
                },
                AgentModel {
                    id: "m-zero".into(),
                    label: "Zero tokens".into(),
                    pinned: true,
                    hidden: false,
                    manual_rates: ModelRates {
                        credit: Some(0.5),
                        pct5h: Some(1.2),
                        pct_week: None,
                    },
                    calibrated: vec![CalibratedRate {
                        unit: "credit".into(),
                        per1_m: Some(0.48),
                        samples: 6,
                        enough: true,
                    }],
                    tokens7d: Some(0),
                },
            ],
        };

        let cat_rows = to_model_catalog_rows("opencode", Some(&catalog));
        assert_eq!(cat_rows.len(), 3);
        assert_eq!(cat_rows[0].id.as_str(), "m-zero");
        assert_eq!(cat_rows[0].tokens7d_label.as_str(), "0 tok");
        assert_eq!(cat_rows[0].rate_label.as_str(), "0.5 cr/1M · 1.2%/5h");
        assert_eq!(cat_rows[0].calibrated_label.as_str(), "0.48 credit (6s)");
        assert_eq!(cat_rows[1].id.as_str(), "m-null");
        assert_eq!(cat_rows[1].tokens7d_label.as_str(), "—");
        assert_eq!(cat_rows[1].rate_label.as_str(), "—");
        assert_eq!(cat_rows[2].id.as_str(), "m-hidden");
        assert!(cat_rows[2].hidden);

        assert!(to_model_catalog_rows("opencode", None).is_empty());

        let demo = build_demo_data();
        assert_eq!(demo.agents.len(), 5);
        assert_eq!(demo.dashboard.tools.len(), 5);
    }

    #[test]
    fn catalog_filtering_and_rate_helpers_handle_used_hidden_query_and_patches() {
        let demo = build_demo_data();
        let codex_list = demo.models_by_agent.get("codex").unwrap();

        let all_rows = to_model_catalog_rows_filtered("codex", Some(codex_list), "all", "", true);
        assert_eq!(all_rows.len(), 3);
        assert!(all_rows[0].is_default);
        assert_eq!(all_rows[0].manual_pct5h.as_str(), "1.4");
        assert_eq!(all_rows[0].manual_pct_week.as_str(), "0.3");
        assert!(all_rows[0].calibrated_samples_label.as_str().contains("6 samples"));
        assert!(all_rows[0].calibrated_samples_label.as_str().contains("+12%"));

        let used_rows = to_model_catalog_rows_filtered("codex", Some(codex_list), "used", "", true);
        assert_eq!(used_rows.len(), 2);
        assert!(used_rows.iter().all(|r| !r.hidden));

        let hidden_rows =
            to_model_catalog_rows_filtered("codex", Some(codex_list), "hidden", "", true);
        assert_eq!(hidden_rows.len(), 1);
        assert_eq!(hidden_rows[0].id.as_str(), "o4-mini");

        let query_rows =
            to_model_catalog_rows_filtered("codex", Some(codex_list), "all", "5.3", true);
        assert_eq!(query_rows.len(), 1);
        assert_eq!(query_rows[0].id.as_str(), "gpt-5.3-codex");

        assert_eq!(parse_rate_input("  ", true).unwrap(), None);
        assert_eq!(parse_rate_input("1,25", true).unwrap(), Some(1.25));
        assert!(parse_rate_input("-0.5", true).is_err());
        assert!(parse_rate_input("abc", false).is_err());

        assert_eq!(
            build_rate_patch_body(&ModelRates::default()),
            serde_json::json!({ "rates": serde_json::Value::Null })
        );
        assert_eq!(
            build_rate_patch_body(&ModelRates {
                credit: None,
                pct5h: Some(1.5),
                pct_week: Some(0.25),
            }),
            serde_json::json!({ "rates": { "pct5h": 1.5, "pctWeek": 0.25 } })
        );
    }
}
