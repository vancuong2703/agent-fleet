//! Window close policy evaluation (Mode A attached vs Mode B detached) and live probe.

use crate::backend::{Backend, CoreAttachmentMode};
use agent_fleet_core::protocol::Task;

pub const DEFAULT_RECONNECT_GRACE_MS: u64 = 300_000;

/// Snapshot of active core workloads used to decide whether closing needs confirmation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloseStateSummary {
    pub active_tasks: usize,
    pub terminal_session_count: usize,
    pub takeover_pty_count: usize,
    pub instance_id: Option<String>,
    pub reconnect_grace_ms: Option<u64>,
}

/// Action executed after a close request is approved or immediate-closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseAction {
    ShutdownOwnedCore,
    DetachFromCore,
}

/// Localized confirmation dialog model presented before closing busy sessions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloseConfirmPrompt {
    pub tone: &'static str,
    pub title_en: String,
    pub title_vi: String,
    pub detail_en: String,
    pub detail_vi: String,
    pub confirm_label_en: String,
    pub confirm_label_vi: String,
    pub action: CloseAction,
}

/// Outcome of evaluating the window close policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CloseDecision {
    CloseImmediately {
        action: CloseAction,
        notice_en: String,
        notice_vi: String,
    },
    Confirm(CloseConfirmPrompt),
}

/// Returns whether a task status represents live/pending work that blocks silent exit.
pub fn is_active_task_status(status: &str) -> bool {
    matches!(status, "running" | "queued" | "taken_over")
}

/// Counts tasks in active states (`running`, `queued`, or `taken_over`).
pub fn count_active_tasks(tasks: &[Task]) -> usize {
    tasks
        .iter()
        .filter(|task| is_active_task_status(task.status.as_str()))
        .count()
}

/// Determines whether CLI flags or `FLEET_SERVER_URL` force detached (Mode B) attachment.
pub fn resolve_explicit_detached(
    detached_flag: bool,
    server_url_arg: Option<&str>,
    env_server_url: Option<&str>,
) -> bool {
    detached_flag
        || server_url_arg.is_some_and(|s| !s.trim().is_empty())
        || env_server_url.is_some_and(|s| !s.trim().is_empty())
}

/// Decides whether closing the desktop UI can exit immediately or must prompt first.
pub fn evaluate_close_policy(
    mode: CoreAttachmentMode,
    snapshot: std::result::Result<CloseStateSummary, String>,
) -> CloseDecision {
    match snapshot {
        Err(err) => match mode {
            CoreAttachmentMode::Attached => CloseDecision::Confirm(CloseConfirmPrompt {
                tone: "error",
                title_en: "Could not check running tasks".into(),
                title_vi: "Không kiểm tra được tác vụ đang chạy".into(),
                detail_en: format!(
                    "Failed to check core status ({err}). Closing in Attached mode will stop the local core, stop running agents, close terminal sessions, and mark incomplete runs interrupted."
                ),
                detail_vi: format!(
                    "Không kiểm tra được trạng thái lõi ({err}). Đóng ở chế độ Attached sẽ dừng lõi cục bộ, dừng các agent đang chạy, đóng phiên terminal và đánh dấu lượt chạy dở là interrupted."
                ),
                confirm_label_en: "Confirm Exit".into(),
                confirm_label_vi: "Xác nhận thoát".into(),
                action: CloseAction::ShutdownOwnedCore,
            }),
            CoreAttachmentMode::Detached => CloseDecision::Confirm(CloseConfirmPrompt {
                tone: "error",
                title_en: "Could not check detached core status".into(),
                title_vi: "Không kiểm tra được trạng thái lõi nền".into(),
                detail_en: format!(
                    "Failed to check detached core status ({err}). Closing the UI will keep the background core running; dashboard terminal sessions expire after reconnectGraceMs (5 min) if not reattached while task takeover PTYs stay alive."
                ),
                detail_vi: format!(
                    "Không kiểm tra được trạng thái lõi nền ({err}). Đóng UI sẽ giữ lõi tiếp tục chạy nền; phiên terminal dashboard sẽ hết hạn sau reconnectGraceMs (5 phút) nếu không gắn lại trong khi PTY takeover của task vẫn sống."
                ),
                confirm_label_en: "Confirm Exit".into(),
                confirm_label_vi: "Xác nhận thoát".into(),
                action: CloseAction::DetachFromCore,
            }),
        },
        Ok(summary) => {
            let inst = summary
                .instance_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("unknown");
            if summary.active_tasks == 0 && summary.terminal_session_count == 0 {
                return match mode {
                    CoreAttachmentMode::Attached => CloseDecision::CloseImmediately {
                        action: CloseAction::ShutdownOwnedCore,
                        notice_en: "Idle: shutting down owned local core.".into(),
                        notice_vi: "Nhàn rỗi: đang tắt lõi cục bộ.".into(),
                    },
                    CoreAttachmentMode::Detached => CloseDecision::CloseImmediately {
                        action: CloseAction::DetachFromCore,
                        notice_en: format!(
                            "Core ({inst}) keeps running in the background; existing worktrees are kept."
                        ),
                        notice_vi: format!(
                            "Lõi ({inst}) vẫn tiếp tục chạy nền; các worktree vẫn được giữ."
                        ),
                    },
                };
            }
            match mode {
                CoreAttachmentMode::Attached => CloseDecision::Confirm(CloseConfirmPrompt {
                    tone: "warn",
                    title_en: "Stop running agents and exit?".into(),
                    title_vi: "Dừng agent đang chạy và thoát?".into(),
                    detail_en: format!(
                        "There are {} active task(s) (running/queued/taken_over) and {} open terminal session(s). Closing in Attached mode will stop running agents, close terminal sessions, and shut down the local core (incomplete runs will be marked interrupted on next startup).",
                        summary.active_tasks, summary.terminal_session_count
                    ),
                    detail_vi: format!(
                        "Hiện có {} tác vụ đang chạy/chờ/tiếp quản và {} phiên terminal đang mở. Đóng ứng dụng ở chế độ Attached sẽ dừng các agent đang chạy, đóng các phiên terminal và tắt lõi cục bộ (lượt chạy dở sẽ được đánh dấu interrupted khi mở lại).",
                        summary.active_tasks, summary.terminal_session_count
                    ),
                    confirm_label_en: "Stop & Exit".into(),
                    confirm_label_vi: "Dừng & Thoát".into(),
                    action: CloseAction::ShutdownOwnedCore,
                }),
                CoreAttachmentMode::Detached => {
                    let grace_ms = summary.reconnect_grace_ms.unwrap_or(DEFAULT_RECONNECT_GRACE_MS);
                    let grace_min = (grace_ms as f64 / 60_000.0).round().max(1.0) as u64;
                    CloseDecision::Confirm(CloseConfirmPrompt {
                        tone: "warn",
                        title_en: "Disconnect UI from detached core?".into(),
                        title_vi: "Ngắt kết nối UI khỏi lõi nền?".into(),
                        detail_en: format!(
                            "Detached core ({inst}) keeps running with {} active task(s) (and {} task takeover PTY(s) staying alive). Closing this UI will NOT stop the core or agents, but {} dashboard terminal session(s) will expire after reconnectGraceMs ({grace_min} min / {grace_ms} ms) if not reattached.",
                            summary.active_tasks, summary.takeover_pty_count, summary.terminal_session_count
                        ),
                        detail_vi: format!(
                            "Lõi nền ({inst}) vẫn tiếp tục chạy với {} tác vụ đang hoạt động (và {} PTY takeover vẫn sống). Đóng UI sẽ KHÔNG dừng lõi hay agent, nhưng {} phiên terminal dashboard sẽ hết hạn sau reconnectGraceMs ({grace_min} phút / {grace_ms} ms) nếu không có client gắn lại.",
                            summary.active_tasks, summary.takeover_pty_count, summary.terminal_session_count
                        ),
                        confirm_label_en: "Disconnect & Exit".into(),
                        confirm_label_vi: "Ngắt kết nối & Thoát".into(),
                        action: CloseAction::DetachFromCore,
                    })
                }
            }
        }
    }
}

/// Queries live tasks, terminal sessions, and instance ID from the core backend.
pub fn probe_close_state(
    client: &Backend,
    cached_instance_id: Option<String>,
    local_workspace_tabs: usize,
    local_takeover_tabs: usize,
) -> std::result::Result<CloseStateSummary, String> {
    let tasks = client.tasks().map_err(|e| format!("{e:#}"))?;
    let dash = client.dashboard().map_err(|e| format!("{e:#}"))?;
    let instance_id = client.instance_id().ok().or(cached_instance_id);
    let reconnect_grace_ms = dash
        .terminal_sessions
        .iter()
        .map(|s| s.reconnect_grace_ms)
        .find(|ms| *ms > 0);
    Ok(CloseStateSummary {
        active_tasks: count_active_tasks(&tasks),
        terminal_session_count: dash.terminal_sessions.len().max(local_workspace_tabs),
        takeover_pty_count: local_takeover_tabs,
        instance_id,
        reconnect_grace_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_explicit_detached_detects_flag_arg_and_env_url() {
        assert!(!resolve_explicit_detached(false, None, None));
        assert!(!resolve_explicit_detached(false, Some("  "), Some("")));
        assert!(resolve_explicit_detached(true, None, None));
        assert!(resolve_explicit_detached(false, Some("http://127.0.0.1:4555"), None));
        assert!(resolve_explicit_detached(false, None, Some("http://127.0.0.1:4555")));
    }

    #[test]
    fn count_active_tasks_counts_only_running_queued_taken_over() {
        let statuses = [
            "running",
            "queued",
            "taken_over",
            "review",
            "done",
            "merged",
            "discarded",
            "failed",
            "timeout",
            "interrupted",
        ];
        let tasks: Vec<Task> = statuses
            .iter()
            .enumerate()
            .map(|(i, st)| {
                serde_json::from_value(serde_json::json!({
                    "id": format!("t-{i}"),
                    "title": format!("Task {i}"),
                    "agent": "codex",
                    "status": st
                }))
                .unwrap()
            })
            .collect();
        assert_eq!(count_active_tasks(&tasks), 3);

        let passive: Vec<Task> = ["review", "done", "merged", "discarded"]
            .iter()
            .enumerate()
            .map(|(i, st)| {
                serde_json::from_value(serde_json::json!({
                    "id": format!("p-{i}"),
                    "title": "Passive",
                    "agent": "codex",
                    "status": st
                }))
                .unwrap()
            })
            .collect();
        assert_eq!(count_active_tasks(&passive), 0);
    }

    #[test]
    fn evaluate_close_policy_covers_every_contract_matrix_row() {
        // Row 1 & Row 4: Idle (0 active tasks, 0 terminal sessions) -> CloseImmediately in both modes
        let idle = CloseStateSummary {
            active_tasks: 0,
            terminal_session_count: 0,
            takeover_pty_count: 0,
            instance_id: Some("inst-idle-1".into()),
            reconnect_grace_ms: None,
        };
        assert!(matches!(
            evaluate_close_policy(CoreAttachmentMode::Attached, Ok(idle.clone())),
            CloseDecision::CloseImmediately {
                action: CloseAction::ShutdownOwnedCore,
                ..
            }
        ));
        match evaluate_close_policy(CoreAttachmentMode::Detached, Ok(idle)) {
            CloseDecision::CloseImmediately {
                action: CloseAction::DetachFromCore,
                notice_en,
                notice_vi,
            } => {
                assert!(notice_en.contains("inst-idle-1"), "{notice_en}");
                assert!(notice_en.contains("keeps running"), "{notice_en}");
                assert!(notice_vi.contains("inst-idle-1"), "{notice_vi}");
                assert!(notice_vi.contains("vẫn tiếp tục chạy nền"), "{notice_vi}");
            }
            other => panic!("Expected CloseImmediately for idle Mode B, got {other:?}"),
        }

        // Row 2: Active tasks in Mode A -> Confirm warning stopping agents + terminal sessions + interrupted
        let busy_tasks = CloseStateSummary {
            active_tasks: 2,
            terminal_session_count: 0,
            takeover_pty_count: 0,
            instance_id: Some("inst-a1".into()),
            reconnect_grace_ms: None,
        };
        match evaluate_close_policy(CoreAttachmentMode::Attached, Ok(busy_tasks)) {
            CloseDecision::Confirm(prompt) => {
                assert_eq!(prompt.action, CloseAction::ShutdownOwnedCore);
                assert!(prompt.detail_en.contains("2 active task"), "{}", prompt.detail_en);
                assert!(prompt.detail_en.contains("stop running agents"), "{}", prompt.detail_en);
                assert!(prompt.detail_en.contains("close terminal sessions"), "{}", prompt.detail_en);
                assert!(prompt.detail_en.contains("interrupted"), "{}", prompt.detail_en);
                assert!(prompt.detail_vi.contains("dừng các agent"), "{}", prompt.detail_vi);
                assert!(prompt.detail_vi.contains("interrupted"), "{}", prompt.detail_vi);
            }
            other => panic!("Expected Confirm for busy Mode A, got {other:?}"),
        }

        // Row 3: Terminal sessions only in Mode A -> Confirm warning
        let busy_terms = CloseStateSummary {
            active_tasks: 0,
            terminal_session_count: 1,
            takeover_pty_count: 0,
            instance_id: Some("inst-a2".into()),
            reconnect_grace_ms: Some(300_000),
        };
        match evaluate_close_policy(CoreAttachmentMode::Attached, Ok(busy_terms)) {
            CloseDecision::Confirm(prompt) => {
                assert_eq!(prompt.action, CloseAction::ShutdownOwnedCore);
                assert!(prompt.detail_en.contains("1 open terminal session"), "{}", prompt.detail_en);
            }
            other => panic!("Expected Confirm for terminal session Mode A, got {other:?}"),
        }

        // Row 2 & Row 3 in Mode B: core keeps running (instanceId), active count, reconnectGraceMs (5 min), takeover PTYs alive
        let busy_mode_b = CloseStateSummary {
            active_tasks: 3,
            terminal_session_count: 2,
            takeover_pty_count: 1,
            instance_id: Some("inst-bg-99".into()),
            reconnect_grace_ms: Some(300_000),
        };
        match evaluate_close_policy(CoreAttachmentMode::Detached, Ok(busy_mode_b)) {
            CloseDecision::Confirm(prompt) => {
                assert_eq!(prompt.action, CloseAction::DetachFromCore);
                assert!(prompt.detail_en.contains("inst-bg-99"), "{}", prompt.detail_en);
                assert!(prompt.detail_en.contains("keeps running"), "{}", prompt.detail_en);
                assert!(prompt.detail_en.contains("3 active task"), "{}", prompt.detail_en);
                assert!(prompt.detail_en.contains("reconnectGraceMs"), "{}", prompt.detail_en);
                assert!(prompt.detail_en.contains("5 min"), "{}", prompt.detail_en);
                assert!(prompt.detail_en.contains("takeover PTY"), "{}", prompt.detail_en);
                assert!(prompt.detail_vi.contains("inst-bg-99"), "{}", prompt.detail_vi);
                assert!(prompt.detail_vi.contains("reconnectGraceMs"), "{}", prompt.detail_vi);
                assert!(prompt.detail_vi.contains("5 phút"), "{}", prompt.detail_vi);
            }
            other => panic!("Expected Confirm for busy Mode B, got {other:?}"),
        }

        // Mode B terminal sessions only (0 active tasks) -> still warns about reconnectGraceMs (5 min)
        let term_only_b = CloseStateSummary {
            active_tasks: 0,
            terminal_session_count: 1,
            takeover_pty_count: 0,
            instance_id: Some("inst-bg-term".into()),
            reconnect_grace_ms: None,
        };
        assert!(matches!(
            evaluate_close_policy(CoreAttachmentMode::Detached, Ok(term_only_b)),
            CloseDecision::Confirm(CloseConfirmPrompt {
                action: CloseAction::DetachFromCore,
                ..
            })
        ));

        // Row 5: Status probe error -> NEVER silently close in either mode
        for mode in [CoreAttachmentMode::Attached, CoreAttachmentMode::Detached] {
            match evaluate_close_policy(mode, Err("connection refused".into())) {
                CloseDecision::Confirm(prompt) => {
                    assert_eq!(prompt.tone, "error");
                    assert!(prompt.detail_en.contains("connection refused"), "{}", prompt.detail_en);
                    assert_eq!(prompt.confirm_label_en, "Confirm Exit");
                    assert_eq!(prompt.confirm_label_vi, "Xác nhận thoát");
                }
                other => panic!("Mode {mode:?} probe error must prompt confirmation, got {other:?}"),
            }
        }
    }

    #[test]
    fn probe_close_state_reads_tasks_dashboard_and_surfaces_http_errors() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        fn spawn_mock(responses: Vec<(u16, &'static str)>) -> (String, std::thread::JoinHandle<()>) {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let handle = std::thread::spawn(move || {
                for (status, body) in responses {
                    let (mut stream, _) = listener.accept().unwrap();
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 512];
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        let n = stream.read(&mut chunk).unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                    }
                    let resp = format!(
                        "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.flush();
                }
            });
            (format!("http://{addr}"), handle)
        }

        // Busy tasks + dashboard terminal session
        let (addr, handle) = spawn_mock(vec![
            (
                200,
                r#"[{"id":"t-1","title":"A","agent":"codex","status":"running"},{"id":"t-2","title":"B","agent":"codex","status":"review"},{"id":"t-3","title":"C","agent":"codex","status":"taken_over"}]"#,
            ),
            (
                200,
                r#"{"generatedAt":1,"tools":[],"terminalSessions":[{"id":"term-1","agent":"codex","title":"Codex","cwd":"C:/x","source":"dashboard","connected":true,"reconnectGraceMs":300000}]}"#,
            ),
            (200, r#"{"ok":true,"service":"agent-fleet","instanceId":"inst-live-probe"}"#),
        ]);
        let backend = Backend::new(&addr, "fixture-token").unwrap();
        let summary = probe_close_state(&backend, None, 0, 1).unwrap();
        assert_eq!(summary.active_tasks, 2);
        assert_eq!(summary.terminal_session_count, 1);
        assert_eq!(summary.takeover_pty_count, 1);
        assert_eq!(summary.instance_id.as_deref(), Some("inst-live-probe"));
        assert_eq!(summary.reconnect_grace_ms, Some(300_000));
        handle.join().unwrap();

        // Failing /api/dashboard must fail probe (never silently return idle)
        let (addr_err, handle_err) = spawn_mock(vec![
            (200, r#"[]"#),
            (500, r#"{"message":"boom"}"#),
        ]);
        let backend_err = Backend::new(&addr_err, "fixture-token").unwrap();
        let err = probe_close_state(&backend_err, None, 0, 0).unwrap_err();
        assert!(err.contains("500"), "{err}");
        handle_err.join().unwrap();
    }
}
