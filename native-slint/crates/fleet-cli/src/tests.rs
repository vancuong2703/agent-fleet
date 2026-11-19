use std::collections::{BTreeMap, HashMap};
use std::env;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use reqwest::Method;
use serde_json::json;

use agent_fleet_core::core::CorePaths;
use agent_fleet_core::protocol::{DbCheckResult, DbRepairResult, DiffFile, Run, Task, TaskResult};

use crate::client::{
    ApiError, ClientTool, api_request, connect_info, detect_client_tool_from,
    detect_token_mismatch_with_fs, ensure_server, format_cli_command, read_server_info,
    validate_loopback_url,
};
use crate::format::{
    duration, encode_uri_component, format_bench_line, format_db_check, format_db_repair_lines,
    format_result, format_review_line, parse_duration_minutes, parse_measured_at, resolve_path,
    successful_result,
};
use crate::ops::{
    run_db_backup, run_db_check, run_db_repair, run_profile_backup, run_profile_import,
    run_profile_rollback, run_profile_verify,
};
use crate::{FleetCommand, ParsedCli, parse_cli};

static ENV_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

struct EnvGuard {
    saved: Vec<(&'static str, Option<String>)>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl EnvGuard {
    fn set(pairs: &[(&'static str, Option<&str>)]) -> Self {
        let lock = ENV_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut saved = Vec::with_capacity(pairs.len());
        for (k, v) in pairs {
            saved.push((*k, env::var(k).ok()));
            unsafe {
                match v {
                    Some(val) => env::set_var(k, val),
                    None => env::remove_var(k),
                }
            }
        }
        Self { saved, _lock: lock }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (k, old) in self.saved.drain(..).rev() {
            unsafe {
                match old {
                    Some(val) => env::set_var(k, val),
                    None => env::remove_var(k),
                }
            }
        }
    }
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let hex = agent_fleet_core::core::random_hex(6).unwrap();
        let path = env::temp_dir().join(format!("{prefix}-{hex}"));
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn s(items: &[&str]) -> Vec<String> {
    items.iter().map(|v| (*v).to_string()).collect()
}

fn make_task(status: &str) -> Task {
    Task {
        id: "t-123abc".into(),
        plan_id: "p-111aaa".into(),
        title: "T3 Toolbar".into(),
        agent: "fake".into(),
        status: status.into(),
        branch: "fleet/t3".into(),
        worktree_path: "C:\\wt".into(),
        check_cmd: None,
        created_at: 1000,
        finished_at: Some(6000),
        files_snapshot: None,
        files_snapshot_at: None,
        deps_mode: None,
        timeout_min: None,
        actual_branch: None,
    }
}

fn make_run(status: &str) -> Run {
    Run {
        id: "r-111aaa".into(),
        task_id: "t-123abc".into(),
        attempt: 1,
        agent: "fake".into(),
        model: None,
        reasoning_effort: None,
        brief: "hi".into(),
        note: None,
        status: status.into(),
        pid: None,
        exit_code: Some(0),
        started_at: Some(1000),
        ended_at: Some(6000),
        duration_ms: Some(5000),
        check_passed: None,
        input_tokens: None,
        output_tokens: None,
        cost_usd: None,
        final_message: None,
        error_category: None,
        session_id: None,
        command_policy: None,
        allowed_commands: None,
        timeout_min: None,
        allowed_read_dirs: None,
        quota_reset_at: None,
        quota_reset_text: None,
        retry_on_quota: None,
        reported_model: None,
        branch_warning: None,
        wip_committed: None,
    }
}

#[test]
fn parse_cli_accepts_json_anywhere_and_preserves_option_values() {
    let p1 = parse_cli(&s(&["--json", "plan", "list"])).unwrap();
    assert!(p1.json);
    assert_eq!(p1.command, FleetCommand::PlanList);

    let p2 = parse_cli(&s(&["plan", "--json", "create", "My Plan", "--repo", ".", "--deps", "link"])).unwrap();
    assert!(p2.json);
    assert_eq!(
        p2.command,
        FleetCommand::PlanCreate {
            name: "My Plan".into(),
            repo: ".".into(),
            base: None,
            deps: Some("link".into()),
        }
    );

    let p3 = parse_cli(&s(&["diff", "t-1", "--stat", "--json"])).unwrap();
    assert!(p3.json);
    assert_eq!(
        p3.command,
        FleetCommand::Diff {
            id: "t-1".into(),
            stat: true,
        }
    );

    // `--json` passed as the value of `--note` must NOT activate json mode.
    let p4 = parse_cli(&s(&["retry", "t-1", "--note", "--json"])).unwrap();
    assert!(!p4.json);
    match p4.command {
        FleetCommand::Retry {
            note,
            is_continue,
            ..
        } => {
            assert!(!is_continue);
            assert_eq!(note, "--json");
        }
        other => panic!("unexpected: {other:?}"),
    }
}

#[test]
fn parse_cli_covers_run_wait_continue_merge_eval_and_db() {
    let r = parse_cli(&s(&[
        "run",
        "--plan",
        "p-1",
        "--agent",
        "agy",
        "--title",
        "Fix bug",
        "--brief-text",
        "Body",
        "--model",
        "gpt-5",
        "--thinking",
        "default",
        "--command-policy",
        "check-only",
        "--allow-command",
        "npx tsc",
        "--allow-command",
        "npx vitest",
        "--allow-read",
        "C:\\ref1",
        "--allow-read",
        "C:\\ref2",
        "--timeout",
        "45m",
        "--retry-on-quota",
    ]))
    .unwrap();
    assert_eq!(
        r.command,
        FleetCommand::Run {
            plan: "p-1".into(),
            agent: "agy".into(),
            title: "Fix bug".into(),
            brief: None,
            brief_text: Some("Body".into()),
            check: None,
            model: Some("gpt-5".into()),
            thinking: Some("default".into()),
            command_policy: Some("check-only".into()),
            allow_command: s(&["npx tsc", "npx vitest"]),
            deps: None,
            timeout: Some("45m".into()),
            allow_read: s(&["C:\\ref1", "C:\\ref2"]),
            retry_on_quota: true,
        }
    );

    // Conflicting / missing brief rejected
    assert!(parse_cli(&s(&["run", "--plan", "p-1", "--agent", "fake", "--title", "x"])).is_err());
    assert!(parse_cli(&s(&[
        "run",
        "--plan",
        "p-1",
        "--agent",
        "fake",
        "--title",
        "x",
        "--brief",
        "a.md",
        "--brief-text",
        "hi"
    ]))
    .is_err());

    let w = parse_cli(&s(&["wait", "t-1", "t-2", "--timeout", "90s", "--any"])).unwrap();
    assert_eq!(
        w.command,
        FleetCommand::Wait {
            ids: s(&["t-1", "t-2"]),
            timeout_ms: 90_000,
            any: true,
        }
    );

    let cont = parse_cli(&s(&["continue", "t-1", "--note", "keep going", "--no-session"])).unwrap();
    assert!(matches!(
        cont.command,
        FleetCommand::Retry {
            is_continue: true,
            no_session: true,
            ..
        }
    ));

    let m = parse_cli(&s(&["merge", "t-1", "--force", "--allow-dirty-unrelated"])).unwrap();
    assert_eq!(
        m.command,
        FleetCommand::Merge {
            id: "t-1".into(),
            force: true,
            allow_dirty_unrelated: true,
        }
    );

    let rev = parse_cli(&s(&[
        "review",
        "t-one",
        "--score",
        "-0.5",
    ]))
    .is_err();
    assert!(rev);
    assert!(parse_cli(&s(&["review", "t-one", "--verdict", "pass", "--score", "11"])).is_err());
    assert!(parse_cli(&s(&["review", "t-one", "--verdict", "pass", "--score", "NaN"])).is_err());
    assert!(parse_cli(&s(&["review", "t-one", "--verdict", "pass", "--defects", "1.5"])).is_err());

    let ok_rev = parse_cli(&s(&[
        "review",
        "t-one",
        "--verdict",
        "partial",
        "--score",
        "8.5",
        "--defects",
        "2",
        "--run",
        "r-2",
    ]))
    .unwrap();
    assert_eq!(
        ok_rev.command,
        FleetCommand::Review {
            task_id: "t-one".into(),
            verdict: "partial".into(),
            score: Some(8.5),
            defects: Some(2),
            category: None,
            note: None,
            run: Some("r-2".into()),
        }
    );

    assert!(parse_cli(&s(&[
        "bench",
        "add",
        "--model",
        "m",
        "--benchmark",
        "b",
        "--score",
        "1",
        "--source",
        "web",
        "--at",
        "2026-02-30"
    ]))
    .is_err());
    let ba = parse_cli(&s(&[
        "bench",
        "add",
        "--model",
        "gpt-6",
        "--benchmark",
        "swe",
        "--score",
        "62.4",
        "--scale",
        "%",
        "--source",
        "web",
        "--url",
        "https://example.com",
        "--at",
        "2026-11-01",
    ]))
    .unwrap();
    assert!(matches!(
        ba.command,
        FleetCommand::BenchAdd {
            at: Some(1793491200000),
            ..
        }
    ));

    assert_eq!(parse_cli(&s(&["db", "check"])).unwrap().command, FleetCommand::DbCheck);
    assert_eq!(parse_cli(&s(&["db", "backup"])).unwrap().command, FleetCommand::DbBackup);
    assert_eq!(
        parse_cli(&s(&["db", "repair", "--yes"])).unwrap().command,
        FleetCommand::DbRepair { yes: true }
    );
    assert_eq!(parse_cli(&s(&["server"])).unwrap().command, FleetCommand::ServerRun);
    assert_eq!(
        parse_cli(&s(&["server", "--json", "stop"])).unwrap(),
        ParsedCli {
            json: true,
            command: FleetCommand::ServerStop
        }
    );
    assert_eq!(
        parse_cli(&s(&["connect", "--auto", "--shell", "bash"])).unwrap().command,
        FleetCommand::Connect {
            auto: true,
            shell: "bash".into()
        }
    );
    assert!(parse_cli(&s(&["connect", "--shell", "zsh"])).is_err());
}

#[test]
fn duration_parsers_match_js_contract() {
    assert_eq!(duration("30m").unwrap(), 1_800_000);
    assert_eq!(duration("90s").unwrap(), 90_000);
    assert_eq!(duration("2h").unwrap(), 7_200_000);
    assert_eq!(duration("0.001m").unwrap(), 60);
    assert_eq!(duration("0.05s").unwrap(), 50);
    assert_eq!(duration("0.00001h").unwrap(), 36);
    assert_eq!(duration("0s").unwrap(), 0);
    assert!(duration("oops").is_err());
    assert!(duration("-1s").is_err());
    assert!(duration("10M").is_err());
    assert!(duration("600h").is_err());

    assert_eq!(parse_duration_minutes("30m"), Some(30.0));
    assert_eq!(parse_duration_minutes("90s"), Some(1.5));
    assert_eq!(parse_duration_minutes("2h"), Some(120.0));
    assert_eq!(parse_duration_minutes("15"), Some(15.0));
    assert_eq!(parse_duration_minutes("1d"), Some(1440.0));
    assert_eq!(parse_duration_minutes("0"), None);
    assert_eq!(parse_duration_minutes("oops"), None);
}

#[test]
fn format_result_and_successful_result_match_js_output() {
    let mut run = make_run("done");
    run.check_passed = Some(true);
    run.duration_ms = Some(65_000);
    run.model = Some("Qwen4-Max-Preview".into());
    run.reported_model = Some("auto".into());
    run.final_message = Some("Hoàn tất".into());
    let res = TaskResult {
        task: make_task("review"),
        run: Some(run),
        files: vec![DiffFile {
            path: "fake.txt".into(),
            added: 1,
            removed: 0,
            binary: None,
        }],
    };
    assert!(successful_result(&res));
    let rendered = format_result(&res);
    assert!(rendered.contains("t-123abc  review  fake  T3 Toolbar  (check ✓, 1m5s)"));
    assert!(rendered.contains("model: Qwen4-Max-Preview (thật: auto)"));
    assert!(rendered.contains("Hoàn tất"));
    assert!(rendered.contains("fake.txt  +1 -0"));

    // Failed check on legacy `done` task must fail successful_result and show diagnostic.
    let mut bad_run = make_run("done");
    bad_run.check_passed = Some(false);
    bad_run.error_category = Some("check".into());
    let bad_res = TaskResult {
        task: make_task("done"),
        run: Some(bad_run),
        files: vec![],
    };
    assert!(!successful_result(&bad_res));
    let diag = format_result(&bad_res);
    assert!(diag.contains("Kiểm tra thất bại"));
    assert!(diag.contains("fleet log t-123abc"));

    // Legacy done with errorCategory="permission" & checkPassed=true must fail.
    let mut perm_run = make_run("done");
    perm_run.check_passed = Some(true);
    perm_run.error_category = Some("permission".into());
    assert!(!successful_result(&TaskResult {
        task: make_task("done"),
        run: Some(perm_run),
        files: vec![],
    }));
}

#[test]
fn detect_client_tool_matches_override_and_env_precedence() {
    let from_map = |entries: &[(&str, &str)]| {
        let map: HashMap<String, String> = entries
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        detect_client_tool_from(move |k| map.get(k).cloned())
    };

    assert_eq!(
        from_map(&[("FLEET_CLIENT_TOOL", "antigravity")]).tool_id,
        "agy"
    );
    assert_eq!(from_map(&[("FLEET_CLIENT_TOOL", "qoder")]).tool_id, "qodercli");
    assert_eq!(from_map(&[("FLEET_CLIENT_TOOL", "deepseek")]).tool_id, "dsh");
    assert_eq!(from_map(&[("FLEET_CLIENT_TOOL", "pwsh")]).tool_id, "powershell");
    assert_eq!(
        from_map(&[("FLEET_CLIENT_TOOL", "custom-tool")]),
        ClientTool {
            tool_id: "unknown",
            tool_name: "Fleet CLI",
        }
    );

    assert_eq!(from_map(&[("AGY_ACCOUNT", "work")]).tool_id, "agy");
    assert_eq!(from_map(&[("TERM_PROGRAM", "Antigravity")]).tool_id, "agy");
    assert_eq!(from_map(&[("CODEX_THREAD_ID", "th-1")]).tool_id, "codex");
    assert_eq!(from_map(&[("QODER_SESSION_ID", "qs-1")]).tool_id, "qodercli");
    assert_eq!(from_map(&[("OPENCODE", "1")]).tool_id, "opencode");
    assert_eq!(from_map(&[("CLAUDECODE", "1")]).tool_id, "claude");
    assert_eq!(from_map(&[]).tool_id, "powershell");

    assert_eq!(
        format_cli_command("C:\\bin\\fleet.exe", &s(&["plan", "list"]), "/api/plans"),
        "fleet plan list"
    );
    assert_eq!(
        format_cli_command("node.exe", &s(&["x"]), "/api/plans"),
        "/api/plans"
    );
    assert_eq!(
        encode_uri_component("route/model#high"),
        "route%2Fmodel%23high"
    );
}

#[test]
fn validate_loopback_url_and_token_mismatch_match_client_ts() {
    assert_eq!(
        validate_loopback_url("http://127.0.0.1:4500"),
        Some("http://127.0.0.1:4500".into())
    );
    assert_eq!(
        validate_loopback_url("http://127.0.0.1:49123/"),
        Some("http://127.0.0.1:49123".into())
    );
    for bad in [
        "https://127.0.0.1:4500",
        "http://localhost:4500",
        "http://example.com",
        "http://127.0.0.1:4500/path",
        "http://user:secret@127.0.0.1:4500",
        "http://127.0.0.1:4500/?key=secret",
        "http://127.0.0.1:0",
    ] {
        assert_eq!(validate_loopback_url(bad), None, "should reject {bad}");
    }

    let local = r"C:\Users\Real User\AppData\Local";
    let data = PathBuf::from(format!(r"{local}\AgentFleetDesktop"));
    let shadow = format!(
        r"{local}\Packages\Host.Pfn_abc\LocalCache\Local\AgentFleetDesktop\token"
    );
    let info = detect_token_mismatch_with_fs(
        Some(local),
        &data,
        |dir| {
            if dir == Path::new(&format!(r"{local}\Packages")) {
                vec!["Host.Pfn_abc".into(), "Other_x".into()]
            } else {
                vec![]
            }
        },
        |f| f == Path::new(&shadow),
    );
    assert_eq!(info.shadow_files, vec![shadow]);
    assert_eq!(
        info.powershell,
        r"$env:FLEET_TOKEN_FILE = '\\localhost\C$\Users\Real User\AppData\Local\AgentFleetDesktop\token'"
    );

    let apostrophe = detect_token_mismatch_with_fs(
        Some(local),
        Path::new(r"C:\O'Brien\data"),
        |_| vec![],
        |_| false,
    );
    assert!(apostrophe.powershell.contains("O''Brien"));
}

#[test]
fn instance_mismatch_never_sends_token_and_headers_are_recorded() {
    let dir = TempDir::new("fleet-cli-inst");
    let token_path = dir.path.join("token");
    let secret = "test-cli-secret-never-leak";
    fs::write(&token_path, secret).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let url = format!("http://{addr}");

    let server_thread = std::thread::spawn(move || {
        let mut saw_token_on_mismatch = false;
        let mut captured_headers = String::new();
        for i in 0..2 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 1024];
            loop {
                let n = stream.read(&mut chunk).unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
                if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            let raw = String::from_utf8_lossy(&buf).to_string();
            let body = if i == 0 {
                if raw.to_ascii_lowercase().contains("x-fleet-token") {
                    saw_token_on_mismatch = true;
                }
                r#"{"ok":true,"service":"agent-fleet","instanceId":"inst-actual"}"#
            } else {
                if raw.starts_with("GET /api/health") {
                    r#"{"ok":true,"service":"agent-fleet","instanceId":"inst-actual"}"#
                } else {
                    captured_headers = raw;
                    r#"[]"#
                }
            };
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
        }
        (saw_token_on_mismatch, captured_headers)
    });

    let paths = CorePaths::from_dir(dir.path.clone()).unwrap();

    // 1. Mismatch instance: must fail BEFORE sending x-fleet-token.
    {
        let _guard = EnvGuard::set(&[
            ("FLEET_DATA_DIR", Some(dir.path.to_str().unwrap())),
            ("FLEET_TOKEN_FILE", Some(token_path.to_str().unwrap())),
            ("FLEET_SERVER_URL", Some(&url)),
            ("FLEET_SERVER_INSTANCE", Some("inst-expected")),
            ("FLEET_CLIENT_TOOL", Some("codex")),
        ]);
        let err = ensure_server(&paths, 1_000).unwrap_err().to_string();
        assert!(err.contains("expected instance inst-expected"));
        assert!(err.contains("got inst-actual"));
    }

    // 2. Direct API request without pinning verifies headers are sent.
    {
        let _guard = EnvGuard::set(&[
            ("FLEET_DATA_DIR", Some(dir.path.to_str().unwrap())),
            ("FLEET_TOKEN_FILE", Some(token_path.to_str().unwrap())),
            ("FLEET_SERVER_URL", None),
            ("FLEET_SERVER_INSTANCE", None),
            ("FLEET_CLIENT_TOOL", Some("codex")),
        ]);
        let val = api_request(&paths, &url, Method::GET, "/api/plans", None, None).unwrap();
        assert_eq!(val, json!([]));
    }

    let (saw_token_on_mismatch, captured) = server_thread.join().unwrap();
    assert!(!saw_token_on_mismatch);
    let lower = captured.to_ascii_lowercase();
    assert!(lower.contains(&format!("x-fleet-token: {secret}")));
    assert!(lower.contains("x-fleet-client-tool: codex"));
    assert!(lower.contains("x-fleet-client-name: codex cli"));
    assert!(lower.contains("x-fleet-client-pid:"));
    assert!(lower.contains("x-fleet-client-cwd:"));
    assert!(lower.contains("x-fleet-client-cmd:"));
}

#[test]
fn db_offline_commands_behave_correctly_without_spawning_server() {
    let dir = TempDir::new("fleet-cli-db");
    let paths = CorePaths::from_dir(dir.path.clone()).unwrap();

    // 1. db repair without --yes exits 1 without creating server files.
    {
        let _guard = EnvGuard::set(&[
            ("FLEET_DATA_DIR", Some(dir.path.to_str().unwrap())),
            ("FLEET_SERVER_URL", None),
            ("FLEET_SERVER_INSTANCE", None),
        ]);
        let code = run_db_repair(&paths, false, false).unwrap();
        assert_eq!(code, 1);
        assert!(!paths.server_info().exists());
        assert!(!paths.pid_file().exists());
    }

    // 2. db repair --yes refuses when a server answers /api/health on pinned URL.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let url = format!("http://{addr}");
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 512];
        let _ = stream.read(&mut buf);
        let body = r#"{"ok":true,"service":"agent-fleet","instanceId":"inst-live"}"#;
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(resp.as_bytes());
    });
    {
        let _pin = EnvGuard::set(&[
            ("FLEET_DATA_DIR", Some(dir.path.to_str().unwrap())),
            ("FLEET_SERVER_URL", Some(&url)),
            ("FLEET_SERVER_INSTANCE", None),
        ]);
        let err = run_db_repair(&paths, true, false).unwrap_err().to_string();
        assert!(err.contains(&format!("A Fleet server is running at {url}")));
    }
    handle.join().unwrap();

    // 3. Real offline db check / backup / repair on missing & populated DB without any server.
    {
        let _guard = EnvGuard::set(&[
            ("FLEET_DATA_DIR", Some(dir.path.to_str().unwrap())),
            ("FLEET_SERVER_URL", None),
            ("FLEET_SERVER_INSTANCE", None),
        ]);
        assert_eq!(run_db_check(&paths, false).unwrap(), 1);
        assert!(!paths.db().exists());

        let store = agent_fleet_core::core::store::Store::open(paths.clone()).unwrap();
        drop(store);
        fs::write(
            dir.path.join("fleet.config.json"),
            json!({ "port": 59997 }).to_string(),
        )
        .unwrap();
        assert_eq!(run_db_check(&paths, false).unwrap(), 0);
        assert_eq!(run_db_backup(&paths, false).unwrap(), 0);
        assert_eq!(run_db_repair(&paths, true, false).unwrap(), 0);
        assert!(!paths.server_info().exists());
        assert!(!paths.pid_file().exists());
    }

    // 4. Formatting parity for db check / repair outputs.
    assert_eq!(
        format_db_check(&DbCheckResult {
            ok: true,
            errors: vec![],
            inconclusive: None,
        }),
        "database ok"
    );
    assert_eq!(
        format_db_check(&DbCheckResult {
            ok: false,
            errors: vec!["bad index".into()],
            inconclusive: None,
        }),
        "database damaged:\nbad index"
    );
    let mut counts = BTreeMap::new();
    counts.insert("plans".into(), 1);
    counts.insert("runs".into(), 30);
    let repair_lines = format_db_repair_lines(&DbRepairResult {
        ok: true,
        backup_path: "C:\\data\\backups\\repair-1.db".into(),
        errors: vec![],
        row_counts: counts,
        strategy: "reindex".into(),
    });
    assert_eq!(
        repair_lines,
        vec![
            "backup: C:\\data\\backups\\repair-1.db",
            "repair ok",
            "plans: 1",
            "runs: 30",
        ]
    );
}

#[test]
fn read_server_info_connect_info_and_401_mismatch_work_end_to_end() {
    let dir = TempDir::new("fleet-cli-conninfo");
    let token_path = dir.path.join("token");
    let secret = "test-401-secret-token";
    fs::write(&token_path, secret).unwrap();

    // Reject unsafe/malformed server.json entries
    fs::write(
        dir.path.join("server.json"),
        r#"{"url":"http://example.com","instanceId":"bad"}"#,
    )
    .unwrap();
    assert!(read_server_info(&dir.path).is_none());

    // Start a mock HTTP server handling /api/health, /api/plans (200), then /api/plans (401)
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let url = format!("http://{addr}");
    let port = addr.port();

    let handle = std::thread::spawn(move || {
        for idx in 0..3 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 1024];
            loop {
                let n = stream.read(&mut chunk).unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
                if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            let raw = String::from_utf8_lossy(&buf).to_string();
            let (status_line, body) = if raw.starts_with("GET /api/health") {
                (
                    "200 OK",
                    r#"{"ok":true,"service":"agent-fleet","instanceId":"live-inst-1"}"#,
                )
            } else if idx == 2 {
                ("401 Unauthorized", r#"{"message":"Unauthorized"}"#)
            } else {
                ("200 OK", r#"[]"#)
            };
            let resp = format!(
                "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
        }
    });

    let my_pid = std::process::id();
    fs::write(
        dir.path.join("server.json"),
        json!({
            "url": url,
            "port": port,
            "instanceId": "live-inst-1",
            "pid": my_pid,
            "startedAt": 1700000000000u64,
        })
        .to_string(),
    )
    .unwrap();

    let info_parsed = read_server_info(&dir.path).unwrap();
    assert_eq!(info_parsed.port, Some(port));
    assert_eq!(info_parsed.pid, Some(my_pid));
    assert_eq!(info_parsed.started_at, Some(1700000000000));

    let paths = CorePaths::from_dir(dir.path.clone()).unwrap();
    {
        // connectInfo must ignore stale env and use live server.json
        let _guard = EnvGuard::set(&[
            ("FLEET_DATA_DIR", Some(dir.path.to_str().unwrap())),
            ("FLEET_TOKEN_FILE", Some(token_path.to_str().unwrap())),
            ("FLEET_SERVER_URL", Some("http://127.0.0.1:49999")),
            ("FLEET_SERVER_INSTANCE", Some("stale-inst")),
        ]);
        let ci = connect_info(&paths).unwrap();
        assert_eq!(ci.url, url);
        assert_eq!(ci.instance_id, "live-inst-1");
        assert_eq!(ci.port, port);
        assert_eq!(ci.pid, Some(my_pid));
        assert_eq!(ci.source, "server.json");
        assert!(ci.authenticated);
    }
    {
        // 401 returns TokenMismatchError without leaking token
        let _guard = EnvGuard::set(&[
            ("FLEET_DATA_DIR", Some(dir.path.to_str().unwrap())),
            ("FLEET_TOKEN_FILE", Some(token_path.to_str().unwrap())),
            ("FLEET_SERVER_URL", None),
            ("FLEET_SERVER_INSTANCE", None),
        ]);
        let err = api_request(&paths, &url, Method::GET, "/api/plans", None, None).unwrap_err();
        let api_err = err.downcast_ref::<ApiError>().unwrap();
        assert_eq!(api_err.status, 401);
        assert!(api_err.message.contains("does not match this app"));
        assert!(api_err.message.contains("$env:FLEET_TOKEN_FILE = "));
        assert!(!api_err.message.contains(secret));
    }

    handle.join().unwrap();
}

#[test]
fn stale_pid_server_json_is_cleaned_up_in_ensure_server() {
    let dir = TempDir::new("fleet-cli-stale-pid");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let port = addr.port();
    let url = format!("http://{addr}");

    fs::write(
        dir.path.join("fleet.config.json"),
        json!({ "port": port }).to_string(),
    )
    .unwrap();
    fs::write(
        dir.path.join("server.json"),
        json!({
            "url": "http://127.0.0.1:49998",
            "port": 49998,
            "instanceId": "dead-inst",
            "pid": u32::MAX - 10,
            "startedAt": 1700000000000u64,
        })
        .to_string(),
    )
    .unwrap();

    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 512];
        let _ = stream.read(&mut buf);
        let body = r#"{"ok":true,"service":"agent-fleet","instanceId":"cfg-inst"}"#;
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(resp.as_bytes());
    });

    let paths = CorePaths::from_dir(dir.path.clone()).unwrap();
    let _guard = EnvGuard::set(&[
        ("FLEET_DATA_DIR", Some(dir.path.to_str().unwrap())),
        ("FLEET_SERVER_URL", None),
        ("FLEET_SERVER_INSTANCE", None),
    ]);
    let found = ensure_server(&paths, 1_000).unwrap();
    assert_eq!(found, url);
    assert!(!dir.path.join("server.json").exists());
    handle.join().unwrap();
}

#[test]
fn eval_lines_dates_and_paths_format_accurately() {
    assert_eq!(
        format_review_line(&json!({
            "id": "rv-1",
            "taskId": "t-1",
            "model": null,
            "verdict": "pass",
            "score": 8.5,
            "defects": 0,
            "note": "Tốt"
        })),
        "rv-1  t-1  unknown  pass  score 8.5/10  defects 0  Tốt"
    );
    assert_eq!(
        format_bench_line(&json!({
            "id": "bs-1",
            "model": "gpt-6",
            "benchmark": "swe",
            "score": 62.4,
            "scale": "%",
            "source": "web",
            "measuredAt": 1793491200000u64,
            "url": "https://example.com"
        })),
        "bs-1  gpt-6  swe  62.4 %  web  2026-11-01  https://example.com"
    );
    assert!(parse_measured_at("2024-02-29").is_ok());
    assert!(parse_measured_at("2025-02-29").is_err());
    assert!(parse_measured_at("2026-11-01T00:00:00Z").is_ok());
    assert_eq!(resolve_path(r"C:\a\b\..\c"), PathBuf::from(r"C:\a\c"));
}

#[test]
fn parse_cli_covers_profile_commands_and_validation() {
    let imp = parse_cli(&s(&[
        "profile",
        "import",
        r"C:\old\AgentFleetDesktop",
        "--to",
        r"C:\new\AgentFleetNative",
        "--dry-run",
        "--json",
    ]))
    .unwrap();
    assert!(imp.json);
    assert_eq!(
        imp.command,
        FleetCommand::ProfileImport {
            src: r"C:\old\AgentFleetDesktop".into(),
            to: Some(r"C:\new\AgentFleetNative".into()),
            dry_run: true,
        }
    );

    let imp_default_dst = parse_cli(&s(&["--json", "profile", "import", r"C:\src"])).unwrap();
    assert!(imp_default_dst.json);
    assert_eq!(
        imp_default_dst.command,
        FleetCommand::ProfileImport {
            src: r"C:\src".into(),
            to: None,
            dry_run: false,
        }
    );
    assert!(parse_cli(&s(&["profile", "import"])).is_err());
    assert!(parse_cli(&s(&["profile", "import", "a", "b"])).is_err());

    let bak = parse_cli(&s(&[
        "profile",
        "--json",
        "backup",
        "--data-dir",
        r"C:\prof",
    ]))
    .unwrap();
    assert!(bak.json);
    assert_eq!(
        bak.command,
        FleetCommand::ProfileBackup {
            data_dir: Some(r"C:\prof".into()),
        }
    );
    assert_eq!(
        parse_cli(&s(&["profile", "backup"])).unwrap().command,
        FleetCommand::ProfileBackup { data_dir: None }
    );
    assert!(parse_cli(&s(&["profile", "backup", "extra"])).is_err());

    let ver_dir = parse_cli(&s(&["profile", "verify", r"C:\prof", "--json"])).unwrap();
    assert!(ver_dir.json);
    assert_eq!(
        ver_dir.command,
        FleetCommand::ProfileVerify {
            dir: Some(r"C:\prof".into()),
        }
    );
    assert_eq!(
        parse_cli(&s(&["profile", "verify"])).unwrap().command,
        FleetCommand::ProfileVerify { dir: None }
    );
    assert!(parse_cli(&s(&["profile", "verify", "a", "b"])).is_err());

    let rb = parse_cli(&s(&[
        "profile",
        "rollback",
        "--manifest",
        r"C:\dst\migration-manifest.json",
        "--dry-run",
        "--json",
    ]))
    .unwrap();
    assert!(rb.json);
    assert_eq!(
        rb.command,
        FleetCommand::ProfileRollback {
            manifest: r"C:\dst\migration-manifest.json".into(),
            dry_run: true,
        }
    );
    assert!(parse_cli(&s(&["profile", "rollback"])).is_err());
    assert!(parse_cli(&s(&["profile", "unknown"])).is_err());
}

#[test]
fn profile_offline_commands_execute_and_refuse_live_server() {
    let root = TempDir::new("fleet-cli-profile");
    let src = root.path.join("src");
    let dst = root.path.join("dst");
    let src_paths = CorePaths::from_dir(src.clone()).unwrap();
    let store = agent_fleet_core::core::store::Store::open(src_paths.clone()).unwrap();
    drop(store);
    fs::write(src.join("token"), "cli-test-secret-token").unwrap();

    // 1. Offline backup, import, verify, rollback succeed
    assert_eq!(run_profile_backup(&src_paths, true).unwrap(), 0);
    assert_eq!(run_profile_import(&src, &dst, false, true).unwrap(), 0);
    assert!(!dst.join("token").exists());
    assert_eq!(
        run_profile_verify(&CorePaths { data_dir: dst.clone() }, true).unwrap(),
        0
    );
    let manifest_path = dst.join("migration-manifest.json");
    assert!(manifest_path.is_file());

    // 2. Live lock refuses offline import & rollback
    {
        let mut lock = agent_fleet_core::core::lock::ProfileLock::acquire(&src_paths, "live-1").unwrap();
        assert!(run_profile_import(&src, &dst, false, false).is_err());
        assert_eq!(run_profile_import(&src, &dst, false, true).unwrap(), 1);
        assert!(run_profile_rollback(&manifest_path, false, false).is_err());
        lock.release();
    }

    // 3. Offline rollback succeeds once lock released
    assert_eq!(run_profile_rollback(&manifest_path, false, true).unwrap(), 0);
    assert!(!dst.join("fleet.db").exists());
}
