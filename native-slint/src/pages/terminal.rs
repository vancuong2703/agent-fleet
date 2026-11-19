//! Terminal page: multi-tab PTY rendering, ANSI grid mapping, search, paste, command hints, and clipboard copy.

use crate::app_state::{AppController, TermTabMeta};
use crate::backend::Backend;
use crate::pages::common::{current_epoch_ms, format_clock_ms, parse_connected_terminal_cwd};
use crate::terminal::{self, TerminalState, TerminalTabSnapshot};
use agent_fleet_core::protocol::Plan;
use fleet_slint_ui::{
    AgentOption, App, ShellState, TerminalCell, TerminalRow, TerminalTabRow, TerminalUiState,
};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

/// Maps live `TerminalTabSnapshot` entries into Slint `TerminalTabRow` items.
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

/// Canonical 5 agent launcher options shown in the Terminal session starter card.
pub fn canonical_terminal_agents() -> Vec<AgentOption> {
    vec![
        AgentOption {
            id: "codex".into(),
            label: "Codex".into(),
            available: true,
            detail: "".into(),
        },
        AgentOption {
            id: "qodercli".into(),
            label: "Qoder".into(),
            available: true,
            detail: "".into(),
        },
        AgentOption {
            id: "agy".into(),
            label: "Antigravity CLI".into(),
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
            id: "dsh".into(),
            label: "DeepSeek Harness".into(),
            available: true,
            detail: "".into(),
        },
    ]
}

/// Normalizes raw suggestion command text for display and clipboard copy (`\x03` -> `"Ctrl+C"`).
pub fn normalize_copy_command(raw: &str) -> String {
    if raw == "\u{3}" || raw == "\x03" {
        "Ctrl+C".into()
    } else {
        raw.trim().to_string()
    }
}

/// Resolves working directory selector title & subtitle from selected plan index (`-1` = tool workspace).
pub fn resolve_workspace_labels(
    plans: &[Plan],
    selected_plan_idx: i32,
    english: bool,
) -> (String, String) {
    if selected_plan_idx >= 0
        && let Some(plan) = plans.get(selected_plan_idx as usize)
    {
        return (plan.name.clone(), plan.repo_path.clone());
    }
    if english {
        (
            "Tool workspace".into(),
            "The tool's own home directory".into(),
        )
    } else {
        (
            "Không gian riêng của công cụ".into(),
            "Thư mục riêng của công cụ".into(),
        )
    }
}

/// Resolves CLI command hints for an active session agent from `DashboardSnapshot` suggestions or built-in defaults.
pub fn resolve_command_hints(ctrl: &AppController, agent: &str) -> Vec<String> {
    let agent = agent.trim();
    if agent.is_empty() {
        return Vec::new();
    }
    if let Some(tool) = ctrl
        .dash_snapshot
        .as_ref()
        .and_then(|snap| snap.tools.iter().find(|t| t.agent == agent))
    {
        let from_snap: Vec<String> = tool
            .suggestions
            .iter()
            .map(|hint| normalize_copy_command(&hint.command))
            .filter(|cmd| !cmd.is_empty())
            .collect();
        if !from_snap.is_empty() {
            return from_snap;
        }
    }
    let defaults: &[&str] = match agent {
        "codex" => &[
            "Ctrl+C",
            "/status",
            "codex --model MODEL",
            "codex login status",
            "codex --help",
        ],
        "qodercli" => &[
            "Ctrl+C",
            "/model",
            "/status",
            "/usage",
            "qodercli --list-models",
            "qodercli --help",
        ],
        "agy" => &[
            "Ctrl+C",
            "/credits",
            "agy --model MODEL",
            "agy models",
            "agy --help",
        ],
        "opencode" => &[
            "Ctrl+C",
            "opencode stats --json --days 0",
            "opencode models",
            "opencode --help",
        ],
        "dsh" => &[
            "Ctrl+C",
            "/models",
            "/sessions",
            "/commands",
            "dsh -V",
        ],
        _ => &["Ctrl+C"],
    };
    defaults.iter().map(|s| (*s).to_string()).collect()
}

/// Converts a `vt100::Color` into a Slint `Color` using the dark terminal palette.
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

/// Converts a `vt100::Screen` grid into Slint `TerminalRow` models.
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

/// Steps to the next or previous scrollback search match and updates scrollback offset & status.
pub fn jump_search_hit(
    state: &mut TerminalState,
    idx_slot: &mut usize,
    step: isize,
    english: bool,
) {
    if state.search_query.is_empty() {
        return;
    }
    let hits = state
        .buffer
        .search_visible_and_scrollback(&state.search_query, false);
    state.search_hits = hits.len();
    if hits.is_empty() {
        state.search_status = if english {
            "No matches"
        } else {
            "Không tìm thấy"
        }
        .into();
        state.dirty = true;
        return;
    }
    let next = ((*idx_slot as isize + step).rem_euclid(hits.len() as isize)) as usize;
    *idx_slot = next;
    let target = if hits[next].line_offset < 0 {
        (-hits[next].line_offset) as usize
    } else {
        0
    };
    state.buffer.parser.screen_mut().set_scrollback(target);
    state.search_status = format!(
        "{}/{} {}",
        next + 1,
        hits.len(),
        if english { "matches" } else { "kết quả" }
    );
    state.dirty = true;
}

fn render_terminal_state(app: &App, state: &TerminalState) {
    let screen = state.screen();
    let term_ui = app.global::<TerminalUiState>();
    term_ui.set_terminal_rows(screen_to_terminal_rows(screen));
    let (r, c) = screen.cursor_position();
    term_ui.set_cursor_row(r.into());
    term_ui.set_cursor_col(c.into());
    term_ui.set_cursor_visible(!screen.hide_cursor() && screen.scrollback() == 0);
    term_ui.set_terminal_status(state.status.as_str().into());
    term_ui.set_search_status(state.search_status.as_str().into());
    term_ui.set_terminal_active(state.active);
}

fn tool_current_model_label(ctrl: &AppController, agent: &str) -> Option<String> {
    let snap = ctrl.dash_snapshot.as_ref()?;
    let tool = snap.tools.iter().find(|t| t.agent == agent)?;
    let cm = tool.last_check.as_ref()?.current_model.as_ref()?;
    let base = if cm.label.trim().is_empty() {
        cm.id.trim()
    } else {
        cm.label.trim()
    };
    if base.is_empty() {
        return None;
    }
    match cm
        .effort
        .as_ref()
        .and_then(|e| e.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(eff) => Some(format!("{base} · {eff}")),
        None => Some(base.to_string()),
    }
}

fn resolve_active_terminal_agent(ctrl: &AppController, tabs: &[TerminalTabSnapshot]) -> String {
    let Some(active_tab) = tabs.iter().find(|t| t.active) else {
        return String::new();
    };
    let meta = ctrl.term_tab_meta.get(&active_tab.id);
    if let Some(agent) = active_tab
        .agent
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| meta.map(|m| m.agent.as_str()).filter(|s| !s.is_empty()))
    {
        return agent.to_string();
    }
    let Some(tid) = active_tab
        .task_id
        .as_deref()
        .or_else(|| meta.and_then(|m| m.task_id.as_deref()))
    else {
        return String::new();
    };
    ctrl.with_cache(|cache| {
        cache
            .tasks
            .iter()
            .find(|t| t.id == tid)
            .map(|t| t.agent.clone())
            .unwrap_or_default()
    })
}

fn enrich_tab_rows(ctrl: &AppController, tabs: &[TerminalTabSnapshot]) -> Vec<TerminalTabRow> {
    let mut rows = to_terminal_tab_rows(tabs);
    ctrl.with_cache(|cache| {
        for (tab, row) in tabs.iter().zip(rows.iter_mut()) {
            if !row.agent.is_empty() {
                continue;
            }
            let meta_agent = ctrl
                .term_tab_meta
                .get(&tab.id)
                .map(|m| m.agent.as_str())
                .filter(|s| !s.is_empty());
            let task_agent = tab
                .task_id
                .as_deref()
                .and_then(|tid| cache.tasks.iter().find(|t| t.id == tid))
                .map(|t| t.agent.as_str())
                .filter(|s| !s.is_empty());
            if let Some(resolved) = meta_agent.or(task_agent) {
                row.agent = resolved.into();
            }
        }
    });
    rows
}

fn resolve_active_terminal_meta(
    ctrl: &AppController,
    tabs: &[TerminalTabSnapshot],
) -> (String, String, String) {
    let Some(active_tab) = tabs.iter().find(|t| t.active) else {
        return ("—".into(), "—".into(), "—".into());
    };
    let meta = ctrl.term_tab_meta.get(&active_tab.id);
    let task_id = active_tab
        .task_id
        .as_deref()
        .or_else(|| meta.and_then(|m| m.task_id.as_deref()));
    let fallback_agent = active_tab
        .agent
        .as_deref()
        .or_else(|| meta.map(|m| m.agent.as_str()))
        .unwrap_or("");
    let parsed_cwd = parse_connected_terminal_cwd(&active_tab.status).map(str::to_owned);

    ctrl.with_cache(|cache| {
        if let Some(tid) = task_id {
            let task = cache.tasks.iter().find(|t| t.id == tid);
            let latest_run = ctrl.ordered_runs_for_task(cache, tid).into_iter().next();
            let agent = task
                .map(|t| t.agent.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(fallback_agent);
            let model = latest_run
                .and_then(|r| r.reported_model.as_deref().or(r.model.as_deref()))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| tool_current_model_label(ctrl, agent))
                .unwrap_or_else(|| "CLI default".into());
            let started = latest_run
                .and_then(|r| r.started_at)
                .or_else(|| meta.map(|m| m.started_at_ms))
                .map(format_clock_ms)
                .unwrap_or_else(|| "—".into());
            let cwd = parsed_cwd
                .or_else(|| {
                    task.map(|t| t.worktree_path.trim())
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                })
                .or_else(|| {
                    task.and_then(|t| cache.plans.iter().find(|p| p.id == t.plan_id))
                        .map(|p| p.repo_path.trim().to_string())
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or_else(|| "—".into());
            return (model, started, cwd);
        }

        let model = tool_current_model_label(ctrl, fallback_agent)
            .or_else(|| {
                ctrl.dash_catalog
                    .get(fallback_agent)
                    .and_then(|list| list.default_model.clone())
                    .filter(|s| !s.trim().is_empty())
            })
            .or_else(|| {
                if fallback_agent == ctrl.selected_agent_id {
                    ctrl.selected_model_id.clone()
                } else {
                    None
                }
            })
            .unwrap_or_else(|| "CLI default".into());
        let started = meta
            .map(|m| format_clock_ms(m.started_at_ms))
            .unwrap_or_else(|| "—".into());
        let cwd = parsed_cwd
            .or_else(|| {
                meta.and_then(|m| m.plan_id.as_deref())
                    .and_then(|pid| cache.plans.iter().find(|p| p.id == pid))
                    .map(|p| p.repo_path.trim().to_string())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| "—".into());
        (model, started, cwd)
    })
}

fn tabs_equal(existing: &ModelRc<TerminalTabRow>, next: &[TerminalTabRow]) -> bool {
    existing.row_count() == next.len()
        && next.iter().enumerate().all(|(i, row)| {
            existing.row_data(i).is_some_and(|cur| {
                cur.tab_id == row.tab_id
                    && cur.title == row.title
                    && cur.status == row.status
                    && cur.active == row.active
                    && cur.is_takeover == row.is_takeover
                    && cur.task_id == row.task_id
                    && cur.agent == row.agent
            })
        })
}

fn sync_command_hints_ui(term_ui: &TerminalUiState, hints: &[String]) {
    let existing = term_ui.get_command_hints();
    let matches = existing.row_count() == hints.len()
        && hints.iter().enumerate().all(|(i, cmd)| {
            existing
                .row_data(i)
                .is_some_and(|cur| cur.as_str() == cmd.as_str())
        });
    if !matches {
        let rows: Vec<SharedString> = hints
            .iter()
            .map(|s| SharedString::from(s.as_str()))
            .collect();
        term_ui.set_command_hints(ModelRc::new(VecModel::from(rows)));
    }
}

fn sync_workspace_labels_ui(ctrl: &AppController, term_ui: &TerminalUiState) {
    let selected_idx = term_ui.get_selected_plan_idx();
    let (title, subtitle) =
        ctrl.with_cache(|cache| resolve_workspace_labels(&cache.plans, selected_idx, ctrl.english()));
    if term_ui.get_workspace_title().as_str() != title {
        term_ui.set_workspace_title(title.into());
    }
    if term_ui.get_workspace_subtitle().as_str() != subtitle {
        term_ui.set_workspace_subtitle(subtitle.into());
    }
}

fn ensure_terminal_agents_ui(ctrl: &AppController, term_ui: &TerminalUiState) {
    if ctrl.agents.is_empty() && term_ui.get_agents().row_count() < 5 {
        term_ui.set_agents(ModelRc::new(VecModel::from(canonical_terminal_agents())));
    }
}

fn build_demo_terminal_state(agent: &str, english: bool) -> TerminalState {
    let mut s = TerminalState::new();
    s.active = true;
    s.status = if english {
        "Demo terminal · no live agent"
    } else {
        "Terminal minh họa · không có tiến trình agent"
    }
    .into();
    let banner = format!(
        "\x1b[32mAgent Fleet\x1b[0m  ·  Rust + Slint ({agent})\r\n\r\n\
         \x1b[1mTerminal ANSI native (đa tab · cuộn · tìm kiếm)\x1b[0m\r\n\
         Tiếng Việt: công việc, nhật ký, đánh giá.\r\n\r\n\
         \x1b[31m● lỗi\x1b[0m   \x1b[33m● đang chạy\x1b[0m   \x1b[36m● kết nối\x1b[0m\r\n\r\n> "
    );
    s.buffer.feed_bytes(banner.as_bytes());
    s
}

/// Syncs terminal tabs, active session metadata, command hints, PTY size changes, and screen cells to `TerminalUiState` and `ShellState`.
pub fn sync_ui(ctrl: &mut AppController, app: &App) {
    let tabs = ctrl.terminal_mgr.tab_snapshots();
    let term_ui = app.global::<TerminalUiState>();
    let shell = app.global::<ShellState>();

    ensure_terminal_agents_ui(ctrl, &term_ui);
    sync_workspace_labels_ui(ctrl, &term_ui);

    if !(ctrl.demo && ctrl.demo_launcher && ctrl.demo_term_state.is_none()) && !tabs.is_empty() {
        let tab_rows = enrich_tab_rows(ctrl, &tabs);
        shell.set_terminal_tab_count(tab_rows.len() as i32);
        if !tabs_equal(&term_ui.get_tabs(), &tab_rows) {
            term_ui.set_tabs(ModelRc::new(VecModel::from(tab_rows)));
        }
        term_ui.set_has_active_tab(ctrl.terminal_mgr.active_tab_id().is_some());

        let (model_label, started_label, cwd_label) = resolve_active_terminal_meta(ctrl, &tabs);
        term_ui.set_session_model_label(model_label.into());
        term_ui.set_session_started_label(started_label.into());
        term_ui.set_session_cwd_label(cwd_label.into());

        let active_agent = resolve_active_terminal_agent(ctrl, &tabs);
        let hints = resolve_command_hints(ctrl, &active_agent);
        sync_command_hints_ui(&term_ui, &hints);

        let size = (
            term_ui.get_columns().clamp(10, 300) as u16,
            term_ui.get_rows().clamp(3, 100) as u16,
        );
        if let Some(state_arc) = ctrl.terminal_mgr.active_state() {
            let parser_size = state_arc.lock().unwrap().screen().size();
            if size != ctrl.last_term_size
                || parser_size.0.get() != size.1
                || parser_size.1.get() != size.0
            {
                ctrl.last_term_size = size;
                ctrl.terminal_mgr
                    .send_to_active(terminal::Command::Resize(size.0, size.1));
            }
            let mut guard = state_arc.lock().unwrap();
            if guard.dirty {
                render_terminal_state(app, &guard);
                guard.dirty = false;
            }
        }
        return;
    }

    if !(ctrl.demo && ctrl.demo_launcher && ctrl.demo_term_state.is_none())
        && let Some(demo_arc) = ctrl.demo_term_state.as_ref()
    {
        let demo_meta = ctrl.term_tab_meta.get(&1).cloned();
        let demo_agent = demo_meta
            .as_ref()
            .map(|m| m.agent.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "codex".into());
        let demo_tabs = vec![TerminalTabRow {
            tab_id: 1,
            title: format!("{demo_agent} · demo").into(),
            status: if ctrl.english() {
                "Demo PTY"
            } else {
                "Terminal minh họa"
            }
            .into(),
            active: true,
            is_takeover: false,
            task_id: "".into(),
            agent: demo_agent.clone().into(),
        }];
        shell.set_terminal_tab_count(1);
        if !tabs_equal(&term_ui.get_tabs(), &demo_tabs) {
            term_ui.set_tabs(ModelRc::new(VecModel::from(demo_tabs)));
        }
        term_ui.set_has_active_tab(true);
        let demo_model =
            tool_current_model_label(ctrl, &demo_agent).unwrap_or_else(|| "CLI default".into());
        let demo_started = format_clock_ms(ctrl.demo_term_started_ms);
        let demo_cwd = match demo_meta.as_ref() {
            Some(meta) => meta
                .plan_id
                .as_deref()
                .and_then(|pid| {
                    ctrl.demo_data
                        .as_ref()
                        .and_then(|d| d.cache.plans.iter().find(|p| p.id == pid))
                })
                .map(|p| p.repo_path.clone())
                .unwrap_or_else(|| {
                    if ctrl.english() {
                        "Tool workspace".into()
                    } else {
                        "Thư mục công cụ".into()
                    }
                }),
            None => ctrl
                .demo_data
                .as_ref()
                .and_then(|d| d.cache.plans.first())
                .map(|p| p.repo_path.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "—".into()),
        };
        term_ui.set_session_model_label(demo_model.into());
        term_ui.set_session_started_label(demo_started.into());
        term_ui.set_session_cwd_label(demo_cwd.into());

        let hints = resolve_command_hints(ctrl, &demo_agent);
        sync_command_hints_ui(&term_ui, &hints);

        let size = (
            term_ui.get_columns().clamp(10, 300) as u16,
            term_ui.get_rows().clamp(3, 100) as u16,
        );
        let mut guard = demo_arc.lock().unwrap();
        if guard.buffer.resize_if_changed(size.0, size.1) {
            guard.dirty = true;
        }
        if guard.dirty {
            render_terminal_state(app, &guard);
            guard.dirty = false;
        }
        return;
    }

    shell.set_terminal_tab_count(0);
    if term_ui.get_tabs().row_count() != 0 {
        term_ui.set_tabs(ModelRc::new(VecModel::from(Vec::new())));
    }
    if term_ui.get_terminal_rows().row_count() != 0 {
        term_ui.set_terminal_rows(ModelRc::new(VecModel::from(Vec::new())));
    }
    term_ui.set_has_active_tab(false);
    term_ui.set_terminal_active(false);
    term_ui.set_cursor_visible(false);
    if ctrl.demo_launcher && ctrl.demo_term_state.is_none() {
        term_ui.set_picker_open(false);
    }
    term_ui.set_session_model_label("—".into());
    term_ui.set_session_started_label("—".into());
    term_ui.set_session_cwd_label("—".into());
    sync_command_hints_ui(&term_ui, &[]);
    term_ui.set_terminal_status(
        if ctrl.english() {
            "No session open"
        } else {
            "Chưa mở phiên"
        }
        .into(),
    );
}

fn open_workspace_tab_for(
    st: &mut AppController,
    app: &App,
    agent: String,
    plan_id: Option<String>,
) {
    if st.demo {
        if st.demo_term_started_ms == 0 || st.demo_term_state.is_none() {
            st.demo_term_started_ms = current_epoch_ms();
        }
        let demo_state = build_demo_terminal_state(&agent, st.english());
        st.demo_term_state = Some(Arc::new(Mutex::new(demo_state)));
        st.term_tab_meta.insert(
            1,
            TermTabMeta {
                agent,
                plan_id,
                task_id: None,
                started_at_ms: st.demo_term_started_ms,
            },
        );
        app.global::<TerminalUiState>().set_picker_open(false);
        let shell = app.global::<ShellState>();
        shell.set_active_page("terminal".into());
        shell.set_show_terminal(true);
        sync_ui(st, app);
        return;
    }
    match Backend::from_directory(&st.directory) {
        Ok(client) => {
            let count = st.terminal_mgr.tab_snapshots().len() + 1;
            let title = format!("{agent} #{count}");
            let tab_id =
                st.terminal_mgr
                    .open_workspace_tab(client, agent.clone(), plan_id.clone(), title);
            st.term_tab_meta.insert(
                tab_id,
                TermTabMeta {
                    agent,
                    plan_id,
                    task_id: None,
                    started_at_ms: current_epoch_ms(),
                },
            );
            app.global::<TerminalUiState>().set_picker_open(false);
            sync_ui(st, app);
        }
        Err(err) => {
            app.global::<TerminalUiState>()
                .set_terminal_status(format!("{err:#}").into());
        }
    }
}

fn step_search(ctrl: &Rc<RefCell<AppController>>, app: &App, step: isize) {
    let mut st = ctrl.borrow_mut();
    let tab_id = st.terminal_mgr.active_tab_id().unwrap_or(0);
    let english = st.english();
    let mut idx = *st.term_search_idx.get(&tab_id).unwrap_or(&0);
    if let Some(state_arc) = st
        .terminal_mgr
        .active_state()
        .or_else(|| st.demo_term_state.clone())
    {
        let mut guard = state_arc.lock().unwrap();
        jump_search_hit(&mut guard, &mut idx, step, english);
    }
    st.term_search_idx.insert(tab_id, idx);
    sync_ui(&mut st, app);
}

/// Registers all 17 `TerminalUiState` Slint callbacks.
pub fn register(app: &App, ctrl: &Rc<RefCell<AppController>>) {
    let term_ui = app.global::<TerminalUiState>();

    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        term_ui.on_open_tab(move || {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let term_ui = app.global::<TerminalUiState>();
            let opts = if st.agents.is_empty() {
                canonical_terminal_agents()
            } else {
                super::jobs::to_agent_options(&st.agents, st.english())
            };
            let agent = opts
                .get(term_ui.get_selected_agent_idx().max(0) as usize)
                .map(|a| a.id.to_string())
                .unwrap_or_else(|| "codex".into());
            let plan_id = st.with_cache(|cache| {
                let pidx = term_ui.get_selected_plan_idx();
                if pidx >= 0 {
                    cache.plans.get(pidx as usize).map(|p| p.id.clone())
                } else {
                    None
                }
            });
            open_workspace_tab_for(&mut st, &app, agent, plan_id);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        term_ui.on_open_terminal(move |agent| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let pidx = app.global::<TerminalUiState>().get_selected_plan_idx();
            let pid = st.with_cache(|cache| {
                if pidx >= 0 {
                    cache.plans.get(pidx as usize).map(|p| p.id.clone())
                } else {
                    None
                }
            });
            open_workspace_tab_for(&mut st, &app, agent.to_string(), pid);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        term_ui.on_select_tab(move |tab_id| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            if tab_id > 0 && st.terminal_mgr.select_tab(tab_id as u64) {
                sync_ui(&mut st, &app);
            }
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        term_ui.on_close_tab(move |tab_id| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            if st.demo && tab_id == 1 && st.terminal_mgr.is_empty() {
                st.demo_term_state = None;
                st.term_tab_meta.remove(&1);
                sync_ui(&mut st, &app);
                return;
            }
            if tab_id > 0 {
                st.term_tab_meta.remove(&(tab_id as u64));
                st.terminal_mgr.close_tab(tab_id as u64);
                sync_ui(&mut st, &app);
            }
        });
    }
    {
        let _c = ctrl.clone();
        term_ui.on_select_agent(move |_idx| {});
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        term_ui.on_select_plan(move |idx| {
            let Some(app) = weak.upgrade() else { return; };
            let st = c.borrow();
            let term_ui = app.global::<TerminalUiState>();
            term_ui.set_selected_plan_idx(idx);
            sync_workspace_labels_ui(&st, &term_ui);
        });
    }
    {
        let c = ctrl.clone();
        term_ui.on_terminal_key(move |text, ctrl_mod, alt_mod, shift_mod| {
            let st = c.borrow();
            let Some(state_arc) = st.terminal_mgr.active_state() else { return; };
            let application = state_arc.lock().unwrap().screen().application_cursor();
            if let Some(data) = terminal::key(&text, ctrl_mod, alt_mod, shift_mod, application) {
                st.terminal_mgr.send_to_active(terminal::Command::Input(data));
            }
        });
    }
    {
        let c = ctrl.clone();
        term_ui.on_send_paste(move |text| {
            c.borrow()
                .terminal_mgr
                .send_to_active(terminal::Command::Paste(text.to_string()));
        });
    }
    {
        let c = ctrl.clone();
        term_ui.on_send_ctrl_c(move || {
            c.borrow()
                .terminal_mgr
                .send_to_active(terminal::Command::Input("\x03".into()));
        });
    }
    {
        let c = ctrl.clone();
        term_ui.on_send_enter(move || {
            c.borrow()
                .terminal_mgr
                .send_to_active(terminal::Command::Input("\r".into()));
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        term_ui.on_copy_selection(move || {
            let Some(app) = weak.upgrade() else { return; };
            let st = c.borrow();
            let english = st.english();
            let active_arc = st
                .terminal_mgr
                .active_state()
                .or_else(|| st.demo_term_state.clone());
            let Some(state_arc) = active_arc else { return; };

            let term_ui = app.global::<TerminalUiState>();
            let extracted = {
                let guard = state_arc.lock().unwrap();
                if term_ui.get_sel_has_range() {
                    let from = crate::term_session::CellPos {
                        row: term_ui.get_sel_start_row().max(0) as usize,
                        col: term_ui.get_sel_start_col().max(0) as usize,
                    };
                    let to = crate::term_session::CellPos {
                        row: term_ui.get_sel_end_row().max(0) as usize,
                        col: term_ui.get_sel_end_col().max(0) as usize,
                    };
                    guard.buffer.extract_selection(from, to)
                } else {
                    guard.screen().contents()
                }
            };
            term_ui.set_screen_text(extracted.clone().into());
            match crate::clipboard::copy_text(&extracted) {
                Ok(()) => {
                    term_ui.set_search_status(
                        if english {
                            "Copied selection"
                        } else {
                            "Đã chép vùng chọn"
                        }
                        .into(),
                    );
                }
                Err(err) => {
                    term_ui.set_search_status(format!("{err}").into());
                    term_ui.set_show_screen_text(true);
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        term_ui.on_scroll_terminal(move |delta| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            if !st
                .terminal_mgr
                .send_to_active(terminal::Command::Scroll(delta))
                && let Some(demo_arc) = st.demo_term_state.as_ref()
            {
                demo_arc.lock().unwrap().buffer.scroll_lines(delta);
            }
            sync_ui(&mut st, &app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        term_ui.on_search_changed(move |query| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let tab_id = st.terminal_mgr.active_tab_id().unwrap_or(0);
            st.term_search_idx.insert(tab_id, 0);
            let q = query.to_string();
            let english = st.english();
            let active_arc = st
                .terminal_mgr
                .active_state()
                .or_else(|| st.demo_term_state.clone());
            if let Some(state_arc) = active_arc {
                let mut guard = state_arc.lock().unwrap();
                guard.apply_search(q);
                if english && guard.search_status == "Không tìm thấy" {
                    guard.search_status = "No matches".into();
                } else if english && guard.search_hits > 0 {
                    guard.search_status = format!("{} matches", guard.search_hits);
                }
            }
            sync_ui(&mut st, &app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        term_ui.on_search_next(move || {
            let Some(app) = weak.upgrade() else { return; };
            step_search(&c, &app, 1);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        term_ui.on_search_prev(move || {
            let Some(app) = weak.upgrade() else { return; };
            step_search(&c, &app, -1);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        term_ui.on_copy_cwd(move || {
            let Some(app) = weak.upgrade() else { return; };
            let english = c.borrow().english();
            let term_ui = app.global::<TerminalUiState>();
            let cwd = term_ui.get_session_cwd_label().to_string();
            let trimmed = cwd.trim();
            if trimmed.is_empty() || trimmed == "—" {
                return;
            }
            match crate::clipboard::copy_text(trimmed) {
                Ok(()) => {
                    term_ui.set_search_status(
                        if english {
                            "Directory copied"
                        } else {
                            "Đã chép thư mục"
                        }
                        .into(),
                    );
                }
                Err(err) => {
                    term_ui.set_search_status(format!("{err}").into());
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        term_ui.on_copy_command(move |cmd| {
            let Some(app) = weak.upgrade() else { return; };
            let english = c.borrow().english();
            let term_ui = app.global::<TerminalUiState>();
            let text = normalize_copy_command(cmd.as_str());
            if text.is_empty() {
                return;
            }
            match crate::clipboard::copy_text(&text) {
                Ok(()) => {
                    term_ui.set_search_status(
                        if english {
                            "Command copied"
                        } else {
                            "Đã chép lệnh"
                        }
                        .into(),
                    );
                }
                Err(err) => {
                    term_ui.set_search_status(format!("{err}").into());
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_state::UiEvent;
    use crate::preferences::PreferencesStore;
    use agent_fleet_core::protocol::{DashboardCommand, DashboardSnapshot, DashboardTool};
    use std::num::NonZeroU16;
    use std::sync::mpsc;

    fn sample_ctrl(demo: bool) -> AppController {
        let dir = std::env::temp_dir().join("agent-fleet-slint-terminal-page-test");
        let _ = std::fs::remove_dir_all(&dir);
        let prefs = PreferencesStore::load_from_dir(&dir);
        let (tx, _rx) = mpsc::channel::<UiEvent>();
        let ctrl = AppController::new(
            dir.clone(),
            demo,
            false,
            false,
            None,
            prefs,
            Some(false),
            Some(false),
            Some(true),
            false,
            "all".into(),
            tx,
        );
        let _ = std::fs::remove_dir_all(&dir);
        ctrl
    }

    #[test]
    fn to_terminal_tab_rows_maps_active_and_takeover_tabs() {
        let rows = to_terminal_tab_rows(&[
            TerminalTabSnapshot {
                id: 3,
                title: "codex #1".into(),
                status: "Đã kết nối · codex · C:/repo".into(),
                active: true,
                is_task_takeover: false,
                task_id: None,
                agent: Some("codex".into()),
            },
            TerminalTabSnapshot {
                id: 7,
                title: "Fix bug".into(),
                status: "Đã kết nối PTY · t-9".into(),
                active: false,
                is_task_takeover: true,
                task_id: Some("t-9".into()),
                agent: None,
            },
        ]);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].tab_id, 3);
        assert!(rows[0].active);
        assert!(!rows[0].is_takeover);
        assert_eq!(rows[0].agent.as_str(), "codex");
        assert_eq!(rows[1].tab_id, 7);
        assert!(rows[1].is_takeover);
        assert_eq!(rows[1].task_id.as_str(), "t-9");
    }

    #[test]
    fn vt_color_and_screen_to_terminal_rows_handle_inverse_and_256_colors() {
        assert_eq!(
            vt_color(vt100::Color::Default, true),
            slint::Color::from_rgb_u8(222, 228, 215)
        );
        assert_eq!(
            vt_color(vt100::Color::Default, false),
            slint::Color::from_rgb_u8(22, 27, 22)
        );
        assert_eq!(
            vt_color(vt100::Color::Rgb(10, 20, 30), true),
            slint::Color::from_rgb_u8(10, 20, 30)
        );
        assert_eq!(
            vt_color(vt100::Color::Idx(232), true),
            slint::Color::from_rgb_u8(8, 8, 8)
        );

        let mut parser =
            vt100::Parser::new(NonZeroU16::new(2).unwrap(), NonZeroU16::new(8).unwrap(), 0);
        parser.process(b"\x1b[7mAB\x1b[0m");
        let rows = screen_to_terminal_rows(parser.screen());
        assert_eq!(slint::Model::row_count(&rows), 2);
        let row0 = slint::Model::row_data(&rows, 0).unwrap();
        let cell0 = slint::Model::row_data(&row0.cells, 0).unwrap();
        assert_eq!(cell0.content.as_str(), "A");
        // Inverse swaps default foreground and background.
        assert_eq!(cell0.foreground, slint::Color::from_rgb_u8(22, 27, 22));
        assert_eq!(cell0.background, slint::Color::from_rgb_u8(222, 228, 215));
    }

    #[test]
    fn jump_search_hit_cycles_scrollback_hits_and_formats_status() {
        let mut state = TerminalState::new();
        let _ = state.buffer.resize_if_changed(20, 2);
        state
            .buffer
            .feed_bytes(b"hit one\r\nmiddle\r\nhit two\r\nbottom\r\n");
        state.apply_search("hit".into());
        assert_eq!(state.search_hits, 2);

        let mut idx = 0usize;
        jump_search_hit(&mut state, &mut idx, 0, true);
        assert_eq!(idx, 0);
        assert_eq!(state.search_status, "1/2 matches");
        assert!(state.screen().scrollback() > 0);

        jump_search_hit(&mut state, &mut idx, 1, false);
        assert_eq!(idx, 1);
        assert_eq!(state.search_status, "2/2 kết quả");

        jump_search_hit(&mut state, &mut idx, 1, true);
        assert_eq!(idx, 0);
        assert_eq!(state.search_status, "1/2 matches");

        state.apply_search("nonexistent".into());
        jump_search_hit(&mut state, &mut idx, 1, true);
        assert_eq!(state.search_status, "No matches");
    }

    #[test]
    fn canonical_agents_and_workspace_labels_resolve_cleanly() {
        let agents = canonical_terminal_agents();
        assert_eq!(agents.len(), 5);
        assert_eq!(agents[0].id.as_str(), "codex");
        assert_eq!(agents[1].label.as_str(), "Qoder");
        assert_eq!(agents[2].label.as_str(), "Antigravity CLI");
        assert_eq!(agents[3].label.as_str(), "OpenCode");
        assert_eq!(agents[4].label.as_str(), "DeepSeek Harness");

        let plans = vec![Plan {
            id: "p1".into(),
            name: "Fleet UI".into(),
            slug: "fleet-ui".into(),
            repo_path: "C:\\TOOL\\agent-fleet-upgrade".into(),
            base_branch: "main".into(),
            created_at: 1,
            deps_mode: None,
        }];
        assert_eq!(
            resolve_workspace_labels(&plans, -1, true),
            (
                "Tool workspace".into(),
                "The tool's own home directory".into()
            )
        );
        assert_eq!(
            resolve_workspace_labels(&plans, 0, false),
            ("Fleet UI".into(), "C:\\TOOL\\agent-fleet-upgrade".into())
        );
        assert_eq!(
            resolve_workspace_labels(&plans, 5, false),
            (
                "Không gian riêng của công cụ".into(),
                "Thư mục riêng của công cụ".into()
            )
        );
    }

    #[test]
    fn command_hints_normalize_ctrl_c_and_prefer_snapshot_suggestions() {
        let mut ctrl = sample_ctrl(false);
        assert_eq!(normalize_copy_command("\u{3}"), "Ctrl+C");
        assert_eq!(normalize_copy_command("  codex --help  "), "codex --help");

        assert!(resolve_command_hints(&ctrl, "").is_empty());
        let fallback = resolve_command_hints(&ctrl, "codex");
        assert!(fallback.contains(&"Ctrl+C".to_string()));
        assert!(fallback.contains(&"/status".to_string()));

        ctrl.dash_snapshot = Some(DashboardSnapshot {
            generated_at: 1,
            tools: vec![DashboardTool {
                agent: "codex".into(),
                title: "Codex".into(),
                configured_bin: None,
                installed: true,
                last_check: None,
                suggestions: vec![
                    DashboardCommand {
                        id: "codex-stop".into(),
                        label: "Stop".into(),
                        command: "\u{3}".into(),
                        context: "interactive".into(),
                        description: "".into(),
                    },
                    DashboardCommand {
                        id: "codex-custom".into(),
                        label: "Custom".into(),
                        command: "codex resume".into(),
                        context: "shell".into(),
                        description: "".into(),
                    },
                ],
            }],
            terminal_sessions: vec![],
        });
        assert_eq!(
            resolve_command_hints(&ctrl, "codex"),
            vec!["Ctrl+C".to_string(), "codex resume".to_string()]
        );
    }
}
