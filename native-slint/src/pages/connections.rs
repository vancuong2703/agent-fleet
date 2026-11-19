//! Connections & Leader Guide diagnostics page: live clients, history filtering, and clipboard snippets.

use crate::app_state::{AppController, UiEvent};
use crate::backend::Backend;
use crate::bus::BusStatus;
use crate::pages::common::format_clock_ms;
use agent_fleet_core::protocol::{ConnectedClient, ConnectionHistoryEntry};
use fleet_slint_ui::{App, ConnectionHistoryRow, ConnectionRow, DiagnosticsState, SettingsState};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

const ACTIVE_CONNECTION_WINDOW_MS: u64 = 5 * 60 * 1000;

/// Token consumed by Settings WS pill plus human-readable status label and tone for top bar.
pub fn ws_status_presentation(
    status: &BusStatus,
    english: bool,
) -> (&'static str, String, &'static str) {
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

fn resolve_conn_project_name(project_name: Option<&str>, cwd: Option<&str>) -> String {
    if let Some(name) = project_name.map(str::trim).filter(|s| !s.is_empty()) {
        return name.to_string();
    }
    cwd.and_then(|path| {
        path.trim_end_matches(['\\', '/'])
            .split(['\\', '/'])
            .filter(|s| !s.is_empty())
            .next_back()
    })
    .unwrap_or("—")
    .to_string()
}

fn is_connection_active(last_seen_at: u64, now_ms: u64) -> bool {
    last_seen_at > 0 && now_ms.saturating_sub(last_seen_at) <= ACTIVE_CONNECTION_WINDOW_MS
}

fn format_command_or_dash(cmd: &str) -> String {
    if cmd.trim().is_empty() {
        "—".into()
    } else {
        cmd.to_string()
    }
}

fn format_requests_label(count: u64, english: bool, long_form: bool) -> String {
    if english {
        if long_form {
            if count == 1 {
                "1 request".into()
            } else {
                format!("{count} requests")
            }
        } else {
            format!("{count} reqs")
        }
    } else if long_form {
        format!("{count} lượt")
    } else {
        format!("{count} lệnh")
    }
}

fn normalize_tool_id(tool_id: &str) -> String {
    let trimmed = tool_id.trim();
    match trimmed.to_ascii_lowercase().as_str() {
        "antigravity" => "agy".into(),
        "qoder" => "qodercli".into(),
        _ => trimmed.to_string(),
    }
}

fn matches_history_tool_filter(tool_id: &str, tool_filter: &str) -> bool {
    let filter = tool_filter.trim().to_ascii_lowercase();
    if filter.is_empty() || filter == "all" {
        return true;
    }
    let normalized = normalize_tool_id(tool_id).to_ascii_lowercase();
    let norm_filter = normalize_tool_id(&filter).to_ascii_lowercase();
    normalized == norm_filter
}

/// Maps active `ConnectedClient` records at `now_ms` into Slint `ConnectionRow` items.
pub fn to_connection_rows_at(
    clients: &[ConnectedClient],
    now_ms: u64,
    english: bool,
) -> Vec<ConnectionRow> {
    clients
        .iter()
        .map(|c| ConnectionRow {
            id: c.id.clone().into(),
            tool_name: c.tool_name.clone().into(),
            tool_id: normalize_tool_id(&c.tool_id).into(),
            // Slint panels prepend `"PID "` to `ConnectionRow.pid-label`.
            pid_label: c
                .pid
                .map(|p| p.to_string())
                .unwrap_or_else(|| "—".into())
                .into(),
            project_name: resolve_conn_project_name(c.project_name.as_deref(), c.cwd.as_deref())
                .into(),
            cwd: c.cwd.clone().unwrap_or_else(|| "—".into()).into(),
            last_command: format_command_or_dash(&c.last_command).into(),
            requests_label: format_requests_label(c.request_count, english, false).into(),
            connected_at_label: format_clock_ms(c.connected_at).into(),
            last_seen_label: format_clock_ms(c.last_seen_at).into(),
            active: is_connection_active(c.last_seen_at, now_ms),
        })
        .collect()
}

/// Maps active `ConnectedClient` records using the current wall-clock timestamp.
pub fn to_connection_rows(clients: &[ConnectedClient], english: bool) -> Vec<ConnectionRow> {
    to_connection_rows_at(clients, agent_fleet_core::core::now_ms(), english)
}

/// Filters and sorts historical leader connections into Slint `ConnectionHistoryRow` items.
pub fn to_connection_history_rows(
    entries: &[ConnectionHistoryEntry],
    tool_filter: &str,
    now_ms: u64,
    english: bool,
) -> Vec<ConnectionHistoryRow> {
    let mut filtered: Vec<&ConnectionHistoryEntry> = entries
        .iter()
        .filter(|e| matches_history_tool_filter(&e.tool_id, tool_filter))
        .collect();
    filtered.sort_by(|a, b| {
        b.last_seen_at
            .cmp(&a.last_seen_at)
            .then_with(|| b.connected_at.cmp(&a.connected_at))
    });
    filtered
        .into_iter()
        .map(|e| ConnectionHistoryRow {
            id: e.id.clone().into(),
            tool_id: normalize_tool_id(&e.tool_id).into(),
            tool_name: e.tool_name.clone().into(),
            pid_label: e
                .pid
                .map(|p| format!("PID {p}"))
                .unwrap_or_else(|| "—".into())
                .into(),
            requests_label: format_requests_label(e.request_count, english, true).into(),
            project_name: resolve_conn_project_name(e.project_name.as_deref(), e.cwd.as_deref())
                .into(),
            cwd: e.cwd.clone().unwrap_or_else(|| "—".into()).into(),
            last_command: format_command_or_dash(&e.last_command).into(),
            connected_at_label: format_clock_ms(e.connected_at).into(),
            last_seen_label: format_clock_ms(e.last_seen_at).into(),
            active: is_connection_active(e.last_seen_at, now_ms),
        })
        .collect()
}

/// Updates `DiagnosticsState` and mirrored diagnostic properties on `SettingsState`.
pub fn render(ctrl: &AppController, app: &App) {
    let english = ctrl.english();
    let now_ms = ctrl.effective_now_ms();
    let diag_ui = app.global::<DiagnosticsState>();
    let settings_ui = app.global::<SettingsState>();

    let ws_token = ctrl.with_cache(|c| ws_status_presentation(&c.status, english).0);
    diag_ui.set_ws_status(ws_token.into());
    settings_ui.set_ws_status(ws_token.into());

    let server_url = ctrl
        .leader_guide
        .as_ref()
        .map(|g| g.base_url.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            if ctrl.demo {
                Some("demo://localhost".to_string())
            } else {
                Backend::from_directory(&ctrl.directory)
                    .ok()
                    .map(|c| c.base)
            }
        });
    if let Some(url) = server_url {
        diag_ui.set_server_url(url.into());
    }
    let data_dir = ctrl
        .leader_guide
        .as_ref()
        .map(|g| g.data_dir.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| ctrl.directory.to_string_lossy().to_string());
    diag_ui.set_data_dir(data_dir.into());

    let conn_rows = to_connection_rows(&ctrl.connections, english);
    diag_ui.set_connections(ModelRc::new(VecModel::from(conn_rows.clone())));
    settings_ui.set_connections(ModelRc::new(VecModel::from(conn_rows)));

    let filter = diag_ui.get_history_tool_filter().to_string();
    let history_rows =
        to_connection_history_rows(&ctrl.connection_history, &filter, now_ms, english);
    diag_ui.set_connection_history(ModelRc::new(VecModel::from(history_rows)));
    diag_ui.set_loading(ctrl.connections_loading);
    diag_ui.set_connections_error(ctrl.connections_error.as_str().into());
    diag_ui.set_guide_error(ctrl.guide_error.as_str().into());

    let (connect_str, content_str) = if let Some(guide) = ctrl.leader_guide.as_ref() {
        (guide.connect.as_str(), guide.content.as_str())
    } else if !ctrl.diagnostics_error.is_empty() {
        ("", ctrl.diagnostics_error.as_str())
    } else {
        ("", "")
    };
    diag_ui.set_leader_connect(connect_str.into());
    diag_ui.set_leader_content(content_str.into());
    settings_ui.set_leader_connect(connect_str.into());
    settings_ui.set_leader_content(content_str.into());

    let copied = ctrl.leader_copied_until.is_some_and(|t| Instant::now() < t);
    let notice = if copied {
        if !ctrl.leader_copied_message.is_empty() {
            ctrl.leader_copied_message.as_str()
        } else if english {
            "Leader connect snippet copied"
        } else {
            "Đã sao chép lệnh kết nối Leader"
        }
    } else {
        ""
    };
    diag_ui.set_copied_notice(notice.into());
    settings_ui.set_leader_copied_notice(notice.into());
}

/// Copies a leader command or guide snippet to the system clipboard and updates copy notices.
pub fn copy_leader_snippet(
    ctrl: &mut AppController,
    app: &App,
    snippet: String,
    notice_en: &str,
    notice_vi: &str,
) {
    if snippet.is_empty() {
        return;
    }
    let msg = if ctrl.english() { notice_en } else { notice_vi }.to_string();
    match crate::clipboard::copy_text(&snippet) {
        Ok(()) => {
            ctrl.guide_error.clear();
            ctrl.diagnostics_error.clear();
            ctrl.leader_copied_message = msg;
            ctrl.leader_copied_until = Some(Instant::now() + Duration::from_millis(2500));
        }
        Err(err) => {
            let err_str = format!("{err:#}");
            ctrl.guide_error = err_str.clone();
            ctrl.diagnostics_error = err_str;
            ctrl.leader_copied_message.clear();
            ctrl.leader_copied_until = None;
        }
    }
    render(ctrl, app);
}

/// Fetches live connections, connection history, and leader guide (or loads demo fixtures).
pub fn trigger_fetch(ctrl: &mut AppController, app: &App) {
    ctrl.diagnostics_loaded_once = true;
    if let Some(demo) = ctrl.demo_data.as_ref() {
        ctrl.connections = demo.connections.clone();
        ctrl.connection_history = demo.connection_history.clone();
        ctrl.leader_guide = Some(demo.leader_guide.clone());
        ctrl.connections_loading = false;
        ctrl.connections_error.clear();
        ctrl.guide_error.clear();
        ctrl.diagnostics_error.clear();
        render(ctrl, app);
        return;
    }
    ctrl.connections_gen = ctrl.connections_gen.wrapping_add(1);
    let gen_id = ctrl.connections_gen;
    ctrl.connections_loading = true;
    ctrl.connections_error.clear();
    ctrl.guide_error.clear();
    render(ctrl, app);

    let dir = ctrl.directory.clone();
    let tx = ctrl.event_tx.clone();
    std::thread::spawn(move || {
        let (connections, connection_history, leader_guide) = match Backend::from_directory(&dir) {
            Ok(client) => (
                client.connections().map_err(|e| format!("{e:#}")),
                client.connection_history().map_err(|e| format!("{e:#}")),
                client.leader_guide().map_err(|e| format!("{e:#}")),
            ),
            Err(e) => {
                let msg = format!("{e:#}");
                (Err(msg.clone()), Err(msg.clone()), Err(msg))
            }
        };
        let _ = tx.send(UiEvent::DiagnosticsLoaded {
            generation: gen_id,
            connections,
            connection_history,
            leader_guide,
        });
    });
}

/// Registers all `DiagnosticsState` Slint callbacks.
pub fn register(app: &App, ctrl: &Rc<RefCell<AppController>>) {
    let diag_ui = app.global::<DiagnosticsState>();

    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        diag_ui.on_refresh(move || {
            let Some(app) = weak.upgrade() else { return; };
            trigger_fetch(&mut c.borrow_mut(), &app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        diag_ui.on_copy_connect(move || {
            let Some(app) = weak.upgrade() else { return; };
            let snippet = app.global::<DiagnosticsState>().get_leader_connect().to_string();
            copy_leader_snippet(
                &mut c.borrow_mut(),
                &app,
                snippet,
                "Leader connect snippet copied",
                "Đã sao chép lệnh kết nối Leader",
            );
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        diag_ui.on_clear_history(move || {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            if st.demo {
                if let Some(demo) = st.demo_data.as_mut() {
                    demo.connection_history.clear();
                }
                st.connection_history.clear();
                st.connections_error.clear();
                render(&st, &app);
                return;
            }
            if st.connections_loading {
                return;
            }
            st.connections_loading = true;
            st.connections_error.clear();
            render(&st, &app);
            let dir = st.directory.clone();
            let tx = st.event_tx.clone();
            std::thread::spawn(move || {
                let result = Backend::from_directory(&dir)
                    .and_then(|client| {
                        client.clear_connection_history()?;
                        client.connection_history()
                    })
                    .map_err(|e| format!("{e:#}"));
                let _ = tx.send(UiEvent::ConnectionHistoryCleared { result });
            });
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        diag_ui.on_copy_for_conversation(move || {
            let Some(app) = weak.upgrade() else { return; };
            let snippet = app.global::<DiagnosticsState>().get_leader_content().to_string();
            copy_leader_snippet(
                &mut c.borrow_mut(),
                &app,
                snippet,
                "Leader guide copied for new conversation",
                "Đã sao chép hướng dẫn cho phiên mới",
            );
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::build_demo_data;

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
    fn connection_history_and_live_rows_filter_fallback_and_active_window() {
        let now = 1_794_700_600_000u64;
        let entries = vec![
            ConnectionHistoryEntry {
                id: "h-agy".into(),
                tool_id: "agy".into(),
                tool_name: "Antigravity CLI".into(),
                pid: Some(18420),
                project_name: None,
                cwd: Some("C:\\TOOL\\agent-fleet-upgrade\\".into()),
                last_command: "fleet run --agent codex".into(),
                connected_at: now - 600_000,
                last_seen_at: now - ACTIVE_CONNECTION_WINDOW_MS, // exact 5m boundary -> active
                request_count: 1,
                instance_id: None,
            },
            ConnectionHistoryEntry {
                id: "h-codex".into(),
                tool_id: "codex".into(),
                tool_name: "Codex CLI".into(),
                pid: None,
                project_name: Some("custom-proj".into()),
                cwd: Some("/workspace/ignored".into()),
                last_command: "   ".into(),
                connected_at: now - 900_000,
                last_seen_at: now - ACTIVE_CONNECTION_WINDOW_MS - 1, // >5m -> inactive
                request_count: 4,
                instance_id: None,
            },
            ConnectionHistoryEntry {
                id: "h-ps".into(),
                tool_id: "powershell".into(),
                tool_name: "PowerShell".into(),
                pid: Some(9210),
                project_name: None,
                cwd: Some("/home/dev/studio-art/".into()),
                last_command: "".into(),
                connected_at: now - 300_000,
                last_seen_at: now - 10_000,
                request_count: 0,
                instance_id: None,
            },
        ];

        let all_en = to_connection_history_rows(&entries, "all", now, true);
        assert_eq!(all_en.len(), 3);
        // Sorted descending by last_seen_at -> h-ps, h-agy, h-codex
        assert_eq!(all_en[0].id.as_str(), "h-ps");
        assert_eq!(all_en[0].pid_label.as_str(), "PID 9210");
        assert_eq!(all_en[0].requests_label.as_str(), "0 requests");
        assert_eq!(all_en[0].project_name.as_str(), "studio-art");
        assert_eq!(all_en[0].last_command.as_str(), "—");
        assert!(all_en[0].active);

        assert_eq!(all_en[1].id.as_str(), "h-agy");
        assert_eq!(all_en[1].pid_label.as_str(), "PID 18420");
        assert_eq!(all_en[1].requests_label.as_str(), "1 request");
        assert_eq!(all_en[1].project_name.as_str(), "agent-fleet-upgrade");
        assert!(all_en[1].active);
        assert_eq!(all_en[1].connected_at_label.as_str(), format_clock_ms(now - 600_000));
        assert_eq!(
            all_en[1].last_seen_label.as_str(),
            format_clock_ms(now - ACTIVE_CONNECTION_WINDOW_MS)
        );

        assert_eq!(all_en[2].id.as_str(), "h-codex");
        assert_eq!(all_en[2].pid_label.as_str(), "—");
        assert_eq!(all_en[2].requests_label.as_str(), "4 requests");
        assert_eq!(all_en[2].project_name.as_str(), "custom-proj");
        assert!(!all_en[2].active);

        // "antigravity" UI filter maps to "agy"
        let agy_vi = to_connection_history_rows(&entries, "antigravity", now, false);
        assert_eq!(agy_vi.len(), 1);
        assert_eq!(agy_vi[0].id.as_str(), "h-agy");
        assert_eq!(agy_vi[0].requests_label.as_str(), "1 lượt");

        // Live ConnectionRow uses bare numeric pid_label because Slint prepends "PID "
        let clients = vec![ConnectedClient {
            id: "agy:1".into(),
            tool_id: "agy".into(),
            tool_name: "Antigravity CLI".into(),
            pid: Some(4242),
            project_name: None,
            cwd: Some("C:\\repo\\my-app".into()),
            last_command: "fleet status".into(),
            connected_at: now - 120_000,
            last_seen_at: now - 10_000,
            request_count: 3,
        }];
        let live = to_connection_rows_at(&clients, now, true);
        assert_eq!(live[0].pid_label.as_str(), "4242");
        assert_eq!(live[0].project_name.as_str(), "my-app");
        assert_eq!(live[0].connected_at_label.as_str(), format_clock_ms(now - 120_000));
        assert!(live[0].active);

        let demo = build_demo_data();
        let conn_rows = to_connection_rows(&demo.connections, true);
        assert_eq!(conn_rows.len(), 2);
        assert_eq!(conn_rows[0].tool_id.as_str(), "agy");
        assert_eq!(normalize_tool_id("antigravity"), "agy");
        assert_eq!(normalize_tool_id("qoder"), "qodercli");
    }
}
