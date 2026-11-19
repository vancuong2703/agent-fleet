//! Offline `--demo` fixture dataset spanning all 8 UI pages.

use crate::bus::{BusStatus, FleetCache};
use crate::pages::common::noon_anchor_ms;
use agent_fleet_core::protocol::*;
use std::collections::{BTreeMap, HashMap};

/// Offline fixture dataset shown by `--demo`.
pub struct DemoData {
    pub cache: FleetCache,
    pub agents: Vec<AgentInfo>,
    pub models_by_agent: HashMap<String, AgentModelList>,
    pub reasoning_by_agent: HashMap<String, ReasoningOptions>,
    pub diffs_by_task: HashMap<String, Vec<DiffFile>>,
    pub patches_by_task: HashMap<String, String>,
    pub reviews_by_task: HashMap<String, Vec<TaskReview>>,
    pub dashboard: DashboardSnapshot,
    pub eval: EvalResponse,
    pub model_prices: ModelPrices,
    pub bench_scores: Vec<BenchScore>,
    pub usage_report: UsageReport,
    pub observability: ObservabilitySnapshot,
    pub connections: Vec<ConnectedClient>,
    pub connection_history: Vec<ConnectionHistoryEntry>,
    pub stats: Vec<AgentStats>,
    pub leader_guide: LeaderGuideResponse,
}

fn codex_demo_highlight(english: bool) -> String {
    if english {
        "Plan ChatGPT Pro · 5h 84% · Week 48%".into()
    } else {
        "Plan ChatGPT Pro · 5h 84% · Tuần 48%".into()
    }
}

fn demo_leader_guide(english: bool) -> LeaderGuideResponse {
    let header_comment = if english {
        "# Agent Fleet connection active · http://127.0.0.1:4500"
    } else {
        "# Kết nối Agent Fleet đang mở · http://127.0.0.1:4500"
    };
    let leader_connect = [
        header_comment,
        "$env:FLEET_DATA_DIR = 'C:\\Users\\demo\\AppData\\Local\\AgentFleetDesktop'",
        "$env:FLEET_SERVER_URL = 'http://127.0.0.1:4500'",
        "$env:FLEET_SERVER_INSTANCE = 'demo-0.5.0'",
        "function fleet { & 'C:\\Program Files\\AgentFleet\\fleet.exe' @args }",
        "fleet connection",
        "fleet plan list --json",
        "fleet list --json",
    ]
    .join("\n");
    let content = if english {
        format!(
            "# Leader handoff — Agent Fleet\n\n\
             App is running on this machine. Use the connection below in PowerShell to dispatch and monitor jobs.\n\n\
             ```powershell\n{leader_connect}\n```"
        )
    } else {
        format!(
            "# Bàn giao cho leader — Agent Fleet\n\n\
             App đang chạy trên máy này. Dùng kết nối dưới đây trong PowerShell để giao việc và theo dõi.\n\n\
             ```powershell\n{leader_connect}\n```"
        )
    };
    LeaderGuideResponse {
        base_url: "http://127.0.0.1:4500".into(),
        data_dir: "C:\\Users\\demo\\AppData\\Local\\AgentFleetDesktop".into(),
        connect: leader_connect,
        content,
    }
}

/// Applies language-dependent demo strings onto active controller caches.
pub fn localize_demo_data(
    demo_data: Option<&mut DemoData>,
    dash_snapshot: Option<&mut DashboardSnapshot>,
    leader_guide: Option<&mut LeaderGuideResponse>,
    english: bool,
) {
    let update_snapshot = |snap: &mut DashboardSnapshot| {
        if let Some(codex) = snap.tools.iter_mut().find(|t| t.agent == "codex")
            && let Some(check) = codex.last_check.as_mut()
        {
            check.highlights = Some(vec![codex_demo_highlight(english)]);
        }
    };
    if let Some(snap) = dash_snapshot {
        update_snapshot(snap);
    }
    let localized_guide = demo_leader_guide(english);
    if let Some(guide) = leader_guide {
        *guide = localized_guide.clone();
    }
    if let Some(demo) = demo_data {
        update_snapshot(&mut demo.dashboard);
        demo.leader_guide = localized_guide;
    }
}

/// Builds a complete deterministic-relative offline fixture dataset for `--demo` and UI captures.
pub fn build_demo_data() -> DemoData {
    build_demo_data_with_lang(false)
}

/// Builds `--demo` fixtures localized for Vietnamese (`english == false`) or English (`english == true`).
pub fn build_demo_data_with_lang(english: bool) -> DemoData {
    let now = agent_fleet_core::core::now_ms().max(1_794_700_600_000);
    let anchor_noon = noon_anchor_ms(now);
    let day_at = |offset: u64| {
        agent_fleet_core::core::local_day_from_ms(anchor_noon.saturating_sub(offset * 86_400_000))
    };
    let today_day = day_at(0);

    let mut cache = FleetCache::default();
    cache.status = BusStatus::Live;
    cache.instance_id = Some("demo-0.5.0".into());
    cache.plans = vec![
        Plan {
            id: "plan-demo-1".into(),
            name: "AgentFleetSlint 0.5.0".into(),
            slug: "agent-fleet-slint".into(),
            repo_path: "C:\\TOOL\\agent-fleet-upgrade".into(),
            base_branch: "main".into(),
            created_at: now - 3_600_000,
            deps_mode: Some("none".into()),
        },
        Plan {
            id: "plan-demo-2".into(),
            name: "Studio Art".into(),
            slug: "studio-art".into(),
            repo_path: "C:\\TOOL\\studio_art".into(),
            base_branch: "main".into(),
            created_at: now - 7_200_000,
            deps_mode: Some("link".into()),
        },
    ];
    let t1 = Task {
        id: "t-demo01".into(),
        plan_id: "plan-demo-1".into(),
        title: "Tích hợp view model & điều khiển Jobs".into(),
        agent: "codex".into(),
        status: "running".into(),
        branch: "fleet/demo/t-demo01".into(),
        worktree_path: "".into(),
        check_cmd: Some("npx tsc --noEmit".into()),
        created_at: now - 180_000,
        finished_at: None,
        files_snapshot: None,
        files_snapshot_at: None,
        deps_mode: Some("none".into()),
        timeout_min: Some(30.0),
        actual_branch: None,
    };
    let t2 = Task {
        id: "t-demo02".into(),
        plan_id: "plan-demo-1".into(),
        title: "Terminal ConPTY đa tab và copy vùng chọn".into(),
        agent: "opencode".into(),
        status: "review".into(),
        branch: "fleet/demo/t-demo02".into(),
        worktree_path: "".into(),
        check_cmd: Some("cargo test".into()),
        created_at: now - 540_000,
        finished_at: Some(now - 455_000),
        files_snapshot: None,
        files_snapshot_at: None,
        deps_mode: Some("none".into()),
        timeout_min: Some(30.0),
        actual_branch: None,
    };
    let t3 = Task {
        id: "t-demo03".into(),
        plan_id: "plan-demo-1".into(),
        title: "Kiểm tra check lint & force-merge guard".into(),
        agent: "dsh".into(),
        status: "failed".into(),
        branch: "fleet/demo/t-demo03".into(),
        worktree_path: "".into(),
        check_cmd: Some("npm test".into()),
        created_at: now - 900_000,
        finished_at: Some(now - 858_000),
        files_snapshot: None,
        files_snapshot_at: None,
        deps_mode: Some("none".into()),
        timeout_min: Some(30.0),
        actual_branch: None,
    };
    let t4 = Task {
        id: "t-demo04".into(),
        plan_id: "plan-demo-1".into(),
        title: "Đo tương phản WCAG AA Light/Dark/Warm".into(),
        agent: "qodercli".into(),
        status: "merged".into(),
        branch: "fleet/demo/t-demo04".into(),
        worktree_path: "".into(),
        check_cmd: None,
        created_at: now - 1_500_000,
        finished_at: Some(now - 1_410_000),
        files_snapshot: None,
        files_snapshot_at: None,
        deps_mode: Some("none".into()),
        timeout_min: Some(30.0),
        actual_branch: None,
    };
    let t5 = Task {
        id: "t-demo05".into(),
        plan_id: "plan-demo-2".into(),
        title: "Audit responsive breakpoints và dark theme".into(),
        agent: "agy".into(),
        status: "done".into(),
        branch: "fleet/demo/t-demo05".into(),
        worktree_path: "".into(),
        check_cmd: Some("npm run test:e2e".into()),
        created_at: now - 1_100_000,
        finished_at: Some(now - 1_042_000),
        files_snapshot: None,
        files_snapshot_at: None,
        deps_mode: Some("none".into()),
        timeout_min: Some(30.0),
        actual_branch: None,
    };
    cache.tasks = vec![t1, t2, t3, t4, t5];

    cache.runs_by_task.insert(
        "t-demo01".into(),
        vec![Run {
            id: "r-demo01".into(),
            task_id: "t-demo01".into(),
            attempt: 1,
            agent: "codex".into(),
            model: Some("gpt-5.4".into()),
            reasoning_effort: Some("high".into()),
            brief: "Tích hợp view_model.rs và app.slint".into(),
            note: None,
            status: "running".into(),
            pid: Some(4201),
            exit_code: None,
            started_at: Some(now - 180_000),
            ended_at: None,
            duration_ms: None,
            check_passed: None,
            input_tokens: Some(4200),
            output_tokens: Some(1800),
            cost_usd: None,
            final_message: None,
            error_category: None,
            session_id: Some("sess-demo-1".into()),
            command_policy: Some("default".into()),
            allowed_commands: None,
            timeout_min: Some(30.0),
            allowed_read_dirs: None,
            quota_reset_at: None,
            quota_reset_text: None,
            retry_on_quota: None,
            reported_model: Some("gpt-5.4".into()),
            branch_warning: None,
            wip_committed: None,
        }],
    );
    cache.runs_by_task.insert(
        "t-demo02".into(),
        vec![Run {
            id: "r-demo02".into(),
            task_id: "t-demo02".into(),
            attempt: 1,
            agent: "opencode".into(),
            model: Some("deepseek/deepseek-chat".into()),
            reasoning_effort: None,
            brief: "Terminal canvas và tab retention".into(),
            note: None,
            status: "done".into(),
            pid: None,
            exit_code: Some(0),
            started_at: Some(now - 540_000),
            ended_at: Some(now - 455_000),
            duration_ms: Some(85_000),
            check_passed: Some(true),
            input_tokens: Some(9800),
            output_tokens: Some(3400),
            cost_usd: None,
            final_message: Some("Hoàn tất terminal đa tab.".into()),
            error_category: None,
            session_id: Some("sess-demo-2".into()),
            command_policy: Some("default".into()),
            allowed_commands: None,
            timeout_min: Some(30.0),
            allowed_read_dirs: None,
            quota_reset_at: None,
            quota_reset_text: None,
            retry_on_quota: None,
            reported_model: Some("deepseek/deepseek-chat".into()),
            branch_warning: None,
            wip_committed: None,
        }],
    );
    cache.runs_by_task.insert(
        "t-demo03".into(),
        vec![Run {
            id: "r-demo03".into(),
            task_id: "t-demo03".into(),
            attempt: 1,
            agent: "dsh".into(),
            model: Some("deepseek-reasoner".into()),
            reasoning_effort: None,
            brief: "Kiểm tra merge gate".into(),
            note: None,
            status: "failed".into(),
            pid: None,
            exit_code: Some(1),
            started_at: Some(now - 900_000),
            ended_at: Some(now - 858_000),
            duration_ms: Some(42_000),
            check_passed: Some(false),
            input_tokens: None,
            output_tokens: None,
            cost_usd: None,
            final_message: None,
            error_category: Some("check".into()),
            session_id: None,
            command_policy: Some("read_only".into()),
            allowed_commands: None,
            timeout_min: Some(30.0),
            allowed_read_dirs: None,
            quota_reset_at: None,
            quota_reset_text: None,
            retry_on_quota: None,
            reported_model: Some("deepseek-reasoner".into()),
            branch_warning: None,
            wip_committed: None,
        }],
    );
    cache.runs_by_task.insert(
        "t-demo04".into(),
        vec![Run {
            id: "r-demo04".into(),
            task_id: "t-demo04".into(),
            attempt: 1,
            agent: "qodercli".into(),
            model: Some("DeepSeek-Flash".into()),
            reasoning_effort: None,
            brief: "Đo tương phản WCAG AA".into(),
            note: None,
            status: "done".into(),
            pid: None,
            exit_code: Some(0),
            started_at: Some(now - 1_500_000),
            ended_at: Some(now - 1_410_000),
            duration_ms: Some(90_000),
            check_passed: Some(true),
            input_tokens: Some(16_000),
            output_tokens: Some(4_700),
            cost_usd: None,
            final_message: Some("Đạt chuẩn WCAG AA trên 3 theme.".into()),
            error_category: None,
            session_id: Some("sess-demo-4".into()),
            command_policy: Some("default".into()),
            allowed_commands: None,
            timeout_min: Some(30.0),
            allowed_read_dirs: None,
            quota_reset_at: None,
            quota_reset_text: None,
            retry_on_quota: None,
            reported_model: Some("DeepSeek-Flash".into()),
            branch_warning: None,
            wip_committed: None,
        }],
    );
    cache.runs_by_task.insert(
        "t-demo05".into(),
        vec![Run {
            id: "r-demo05".into(),
            task_id: "t-demo05".into(),
            attempt: 1,
            agent: "agy".into(),
            model: Some("gemini-3.8-pro".into()),
            reasoning_effort: None,
            brief: "Audit responsive breakpoints và dark theme".into(),
            note: None,
            status: "done".into(),
            pid: None,
            exit_code: Some(0),
            started_at: Some(now - 1_100_000),
            ended_at: Some(now - 1_042_000),
            duration_ms: Some(58_000),
            check_passed: Some(true),
            input_tokens: Some(14_000),
            output_tokens: Some(4_200),
            cost_usd: Some(0.042),
            final_message: Some("Đã kiểm tra breakpoints và contrast Light/Dark.".into()),
            error_category: None,
            session_id: Some("sess-demo-5".into()),
            command_policy: Some("default".into()),
            allowed_commands: None,
            timeout_min: Some(30.0),
            allowed_read_dirs: None,
            quota_reset_at: None,
            quota_reset_text: None,
            retry_on_quota: None,
            reported_model: Some("gemini-3.8-pro".into()),
            branch_warning: None,
            wip_committed: None,
        }],
    );

    cache.file_counts.insert(
        "t-demo01".into(),
        TaskFileCount {
            files: 3,
            binary: 0,
            added: 214,
            removed: 48,
            at: now - 120_000,
            source: "git".into(),
        },
    );
    cache.file_counts.insert(
        "t-demo02".into(),
        TaskFileCount {
            files: 2,
            binary: 0,
            added: 704,
            removed: 12,
            at: now - 455_000,
            source: "git".into(),
        },
    );
    cache.file_counts.insert(
        "t-demo04".into(),
        TaskFileCount {
            files: 2,
            binary: 0,
            added: 64,
            removed: 10,
            at: now - 1_410_000,
            source: "git".into(),
        },
    );
    cache.file_counts.insert(
        "t-demo05".into(),
        TaskFileCount {
            files: 4,
            binary: 0,
            added: 156,
            removed: 28,
            at: now - 1_042_000,
            source: "git".into(),
        },
    );
    cache.usage_by_task.insert(
        "t-demo02".into(),
        TaskUsageSummary {
            task_id: "t-demo02".into(),
            total_tokens: Some(13_200),
            measured: true,
            model: Some("deepseek-chat".into()),
        },
    );
    cache.usage_by_task.insert(
        "t-demo03".into(),
        TaskUsageSummary {
            task_id: "t-demo03".into(),
            total_tokens: None,
            measured: false,
            model: Some("deepseek-reasoner".into()),
        },
    );
    cache.usage_by_task.insert(
        "t-demo05".into(),
        TaskUsageSummary {
            task_id: "t-demo05".into(),
            total_tokens: Some(18_200),
            measured: true,
            model: Some("gemini-3.8-pro".into()),
        },
    );

    let agents = vec![
        AgentInfo {
            id: "codex".into(),
            ok: true,
            version: Some("0.x".into()),
            reason: None,
            max_parallel: 3,
        },
        AgentInfo {
            id: "qodercli".into(),
            ok: true,
            version: Some("0.18.4".into()),
            reason: None,
            max_parallel: 2,
        },
        AgentInfo {
            id: "agy".into(),
            ok: true,
            version: Some("2.1.0".into()),
            reason: None,
            max_parallel: 2,
        },
        AgentInfo {
            id: "opencode".into(),
            ok: true,
            version: Some("1.x".into()),
            reason: None,
            max_parallel: 3,
        },
        AgentInfo {
            id: "dsh".into(),
            ok: true,
            version: Some("native".into()),
            reason: None,
            max_parallel: 4,
        },
    ];

    let mut diffs_by_task = HashMap::new();
    diffs_by_task.insert(
        "t-demo02".into(),
        vec![
            DiffFile {
                path: "native-slint/ui/terminal_panel.slint".into(),
                added: 704,
                removed: 0,
                binary: Some(false),
            },
            DiffFile {
                path: "native-slint/src/term_session.rs".into(),
                added: 42,
                removed: 12,
                binary: Some(false),
            },
        ],
    );

    let mut patches_by_task = HashMap::new();
    patches_by_task.insert(
        "t-demo02".into(),
        "diff --git a/native-slint/ui/terminal_panel.slint b/native-slint/ui/terminal_panel.slint\n+ export component TerminalPanel inherits Rectangle {\n+     in property <[TerminalTabRow]> tabs;\n".into(),
    );

    let mut reviews_by_task = HashMap::new();
    reviews_by_task.insert(
        "t-demo02".into(),
        vec![TaskReview {
            id: "rv-demo-1".into(),
            task_id: "t-demo02".into(),
            run_id: "r-demo02".into(),
            agent: "opencode".into(),
            model: Some("deepseek-chat".into()),
            provider: None,
            score: Some(9.0),
            defects: 0,
            verdict: "pass".into(),
            category: Some("parity".into()),
            note: Some("Terminal đa tab giữ nguyên scrollback khi đổi tab.".into()),
            reviewer: "leader".into(),
            created_at: now - 400_000,
        }],
    );

    let mut models_by_agent = HashMap::new();
    models_by_agent.insert(
        "codex".into(),
        AgentModelList {
            agent: "codex".into(),
            default_model: Some("gpt-5.4".into()),
            verified: true,
            fetched_at: Some(now - 60_000),
            models: vec![
                AgentModel {
                    id: "gpt-5.4".into(),
                    label: "GPT-5.4".into(),
                    pinned: true,
                    hidden: false,
                    manual_rates: ModelRates { credit: None, pct5h: Some(1.4), pct_week: Some(0.3) },
                    calibrated: vec![CalibratedRate { unit: "pct5h".into(), per1_m: Some(1.25), samples: 6, enough: true }],
                    tokens7d: Some(182_400),
                },
                AgentModel {
                    id: "gpt-5.3-codex".into(),
                    label: "GPT-5.3 Codex".into(),
                    pinned: false,
                    hidden: false,
                    manual_rates: ModelRates::default(),
                    calibrated: vec![],
                    tokens7d: Some(48_200),
                },
                AgentModel {
                    id: "o4-mini".into(),
                    label: "o4-mini (legacy)".into(),
                    pinned: false,
                    hidden: true,
                    manual_rates: ModelRates::default(),
                    calibrated: vec![],
                    tokens7d: None,
                },
            ],
        },
    );
    models_by_agent.insert(
        "qodercli".into(),
        AgentModelList {
            agent: "qodercli".into(),
            default_model: Some("DeepSeek-Flash".into()),
            verified: true,
            fetched_at: Some(now - 60_000),
            models: vec![
                AgentModel {
                    id: "DeepSeek-Flash".into(),
                    label: "DeepSeek-Flash".into(),
                    pinned: true,
                    hidden: false,
                    manual_rates: ModelRates { credit: Some(0.5), pct5h: None, pct_week: None },
                    calibrated: vec![CalibratedRate { unit: "credit".into(), per1_m: Some(0.48), samples: 8, enough: true }],
                    tokens7d: Some(310_000),
                },
                AgentModel {
                    id: "Qwen3.8-Coder".into(),
                    label: "Qwen 3.8 Coder".into(),
                    pinned: false,
                    hidden: false,
                    manual_rates: ModelRates { credit: Some(1.0), pct5h: None, pct_week: None },
                    calibrated: vec![],
                    tokens7d: Some(64_000),
                },
            ],
        },
    );
    models_by_agent.insert(
        "agy".into(),
        AgentModelList {
            agent: "agy".into(),
            default_model: Some("gemini-3.8-pro".into()),
            verified: true,
            fetched_at: Some(now - 60_000),
            models: vec![
                AgentModel {
                    id: "gemini-3.8-pro".into(),
                    label: "Gemini 3.8 Pro".into(),
                    pinned: true,
                    hidden: false,
                    manual_rates: ModelRates::default(),
                    calibrated: vec![],
                    tokens7d: Some(92_000),
                },
                AgentModel {
                    id: "claude-sonnet-5.5".into(),
                    label: "Claude Sonnet 5.5".into(),
                    pinned: false,
                    hidden: false,
                    manual_rates: ModelRates::default(),
                    calibrated: vec![],
                    tokens7d: None,
                },
            ],
        },
    );
    models_by_agent.insert(
        "opencode".into(),
        AgentModelList {
            agent: "opencode".into(),
            default_model: Some("deepseek/deepseek-chat".into()),
            verified: true,
            fetched_at: Some(now - 60_000),
            models: vec![
                AgentModel {
                    id: "deepseek/deepseek-chat".into(),
                    label: "DeepSeek Chat".into(),
                    pinned: true,
                    hidden: false,
                    manual_rates: ModelRates::default(),
                    calibrated: vec![],
                    tokens7d: Some(145_000),
                },
                AgentModel {
                    id: "openrouter/qwen3:free".into(),
                    label: "Qwen3 (Free)".into(),
                    pinned: false,
                    hidden: false,
                    manual_rates: ModelRates::default(),
                    calibrated: vec![],
                    tokens7d: Some(0),
                },
            ],
        },
    );
    models_by_agent.insert(
        "dsh".into(),
        AgentModelList {
            agent: "dsh".into(),
            default_model: Some("deepseek-reasoner".into()),
            verified: true,
            fetched_at: Some(now - 60_000),
            models: vec![AgentModel {
                id: "deepseek-reasoner".into(),
                label: "DeepSeek Reasoner (DSH)".into(),
                pinned: true,
                hidden: false,
                manual_rates: ModelRates::default(),
                calibrated: vec![],
                tokens7d: Some(54_000),
            }],
        },
    );

    let mut reasoning_by_agent = HashMap::new();
    reasoning_by_agent.insert(
        "codex".into(),
        ReasoningOptions {
            levels: vec!["low".into(), "medium".into(), "high".into()],
            current: Some("medium".into()),
            source: "demo".into(),
        },
    );

    let dashboard = DashboardSnapshot {
        generated_at: now - 30_000,
        tools: vec![
            DashboardTool {
                agent: "codex".into(),
                title: "Codex".into(),
                configured_bin: Some("C:\\Users\\demo\\codex.exe".into()),
                installed: true,
                last_check: Some(DashboardCheck {
                    checked_at: now - 45_000,
                    status: "ready".into(),
                    version: Some("0.38.0".into()),
                    account: DashboardAccount {
                        state: "authenticated".into(),
                        label: None,
                        source: "codex login status".into(),
                        reason: None,
                    },
                    quota: DashboardBalance {
                        remaining: Some(84.0),
                        unit: Some("percent".into()),
                        reset_at: Some("18:30".into()),
                        source: "codex app-server".into(),
                        reason: None,
                    },
                    credits: DashboardBalance::default(),
                    details: None,
                    quotas: None,
                    plan: Some(PlanInfo { name: "ChatGPT Pro".into(), tier: "pro".into(), renews_at: None, source: "auth.json".into() }),
                    current_model: Some(CurrentModel { id: "gpt-5.4".into(), label: "GPT-5.4".into(), effort: Some(Some("high".into())) }),
                    models: None,
                    quota_windows: Some(vec![
                        DashboardQuotaWindow { group: "Codex".into(), window: "5h".into(), remaining_pct: Some(84.0), used: None, limit: None, unit: "percent".into(), reset_at: Some(Some("18:30".into())) },
                        DashboardQuotaWindow { group: "Codex".into(), window: "week".into(), remaining_pct: Some(48.0), used: None, limit: None, unit: "percent".into(), reset_at: Some(Some("Mon".into())) },
                    ]),
                    key_pools: None,
                    highlights: Some(vec![codex_demo_highlight(english)]),
                    probes: vec![
                        DashboardProbeItem {
                            command: "codex --version".into(),
                            ok: true,
                            exit_code: Some(0),
                            summary: "codex-cli 0.38.0".into(),
                            output: Some("codex-cli 0.38.0".into()),
                        },
                        DashboardProbeItem {
                            command: "codex app-server status".into(),
                            ok: true,
                            exit_code: Some(0),
                            summary: "5h 84% · week 48% · ChatGPT Pro".into(),
                            output: Some("Account: authenticated (auth.json)\nPlan: ChatGPT Pro\n5h window: 84% remaining (resets 18:30)\nWeek window: 48% remaining (resets Mon)".into()),
                        },
                    ],
                }),
                suggestions: vec![],
            },
            DashboardTool {
                agent: "qodercli".into(),
                title: "Qoder CLI".into(),
                configured_bin: Some("C:\\Users\\demo\\.qoder\\bin\\qodercli.exe".into()),
                installed: true,
                last_check: Some(DashboardCheck {
                    checked_at: now - 44_000,
                    status: "ready".into(),
                    version: Some("0.18.4".into()),
                    account: DashboardAccount {
                        state: "authenticated".into(),
                        label: None,
                        source: "qodercli status".into(),
                        reason: None,
                    },
                    quota: DashboardBalance {
                        remaining: Some(37.0),
                        unit: Some("percent".into()),
                        reset_at: Some("2026-12-01".into()),
                        source: "/usage".into(),
                        reason: None,
                    },
                    credits: DashboardBalance {
                        remaining: Some(739.0),
                        unit: Some("credits".into()),
                        reset_at: None,
                        source: "/usage".into(),
                        reason: None,
                    },
                    details: None,
                    quotas: None,
                    plan: Some(PlanInfo { name: "Qoder Pro".into(), tier: "pro".into(), renews_at: None, source: "/usage".into() }),
                    current_model: Some(CurrentModel { id: "DeepSeek-Flash".into(), label: "DeepSeek-Flash".into(), effort: None }),
                    models: Some(vec![
                        ModelOffer {
                            id: "DeepSeek-Flash".into(),
                            label: "DeepSeek-Flash".into(),
                            multiplier: Some(0.5),
                            original_multiplier: Some(1.0),
                            promo: Some("50% off".into()),
                            context_tokens: Some(128_000),
                            provider: Some("deepseek".into()),
                            source: "catalog".into(),
                        },
                        ModelOffer {
                            id: "Qwen3.8-Flash".into(),
                            label: "Qwen3.8-Flash".into(),
                            multiplier: Some(0.1),
                            original_multiplier: Some(1.0),
                            promo: Some("90% off".into()),
                            context_tokens: Some(128_000),
                            provider: Some("qwen".into()),
                            source: "catalog".into(),
                        },
                    ]),
                    quota_windows: Some(vec![DashboardQuotaWindow {
                        group: "Plan Credits".into(),
                        window: "month".into(),
                        remaining_pct: Some(37.0),
                        used: Some(Some(1261.0)),
                        limit: Some(Some(2000.0)),
                        unit: "credits".into(),
                        reset_at: Some(Some("2026-12-01".into())),
                    }]),
                    key_pools: None,
                    highlights: Some(vec!["DeepSeek-Flash 0.5x · 739/2000 credits".into()]),
                    probes: vec![],
                }),
                suggestions: vec![],
            },
            DashboardTool {
                agent: "agy".into(),
                title: "Antigravity (AGY)".into(),
                configured_bin: Some("C:\\Users\\demo\\agy.exe".into()),
                installed: true,
                last_check: Some(DashboardCheck {
                    checked_at: now - 43_000,
                    status: "ready".into(),
                    version: Some("2.1.0".into()),
                    account: DashboardAccount {
                        state: "authenticated".into(),
                        label: None,
                        source: "agy".into(),
                        reason: None,
                    },
                    quota: DashboardBalance {
                        remaining: Some(92.0),
                        unit: Some("percent".into()),
                        reset_at: None,
                        source: "agy status".into(),
                        reason: None,
                    },
                    credits: DashboardBalance {
                        remaining: Some(320.0),
                        unit: Some("credits".into()),
                        reset_at: None,
                        source: "agy status".into(),
                        reason: None,
                    },
                    details: None,
                    quotas: None,
                    plan: Some(PlanInfo { name: "AGY Ultra".into(), tier: "ultra".into(), renews_at: None, source: "agy".into() }),
                    current_model: Some(CurrentModel { id: "gemini-3.8-pro".into(), label: "Gemini 3.8 Pro".into(), effort: None }),
                    models: None,
                    quota_windows: Some(vec![
                        DashboardQuotaWindow { group: "GEMINI MODELS".into(), window: "5h".into(), remaining_pct: Some(92.0), used: None, limit: None, unit: "percent".into(), reset_at: None },
                        DashboardQuotaWindow { group: "GEMINI MODELS".into(), window: "week".into(), remaining_pct: Some(74.0), used: None, limit: None, unit: "percent".into(), reset_at: Some(Some("Mon".into())) },
                        DashboardQuotaWindow { group: "CLAUDE & GPT".into(), window: "5h".into(), remaining_pct: Some(89.0), used: None, limit: None, unit: "percent".into(), reset_at: Some(Some("18:10".into())) },
                        DashboardQuotaWindow { group: "CLAUDE & GPT".into(), window: "week".into(), remaining_pct: Some(14.0), used: None, limit: None, unit: "percent".into(), reset_at: Some(Some("Mon".into())) },
                        DashboardQuotaWindow { group: "GEMINI 4 ARGON".into(), window: "week".into(), remaining_pct: Some(42.0), used: None, limit: None, unit: "percent".into(), reset_at: Some(Some("Mon".into())) },
                    ]),
                    key_pools: None,
                    highlights: Some(vec!["Gemini 92% · Claude/GPT 14%".into()]),
                    probes: vec![],
                }),
                suggestions: vec![],
            },
            DashboardTool {
                agent: "opencode".into(),
                title: "OpenCode".into(),
                configured_bin: Some("C:\\Users\\demo\\opencode-cli.exe".into()),
                installed: true,
                last_check: Some(DashboardCheck {
                    checked_at: now - 42_000,
                    status: "ready".into(),
                    version: Some("1.4.2".into()),
                    account: DashboardAccount {
                        state: "authenticated".into(),
                        label: Some("BYOK / Harbor pool".into()),
                        source: "opencode auth list".into(),
                        reason: None,
                    },
                    quota: DashboardBalance::default(),
                    credits: DashboardBalance::default(),
                    details: None,
                    quotas: None,
                    plan: None,
                    current_model: Some(CurrentModel { id: "deepseek/deepseek-chat".into(), label: "DeepSeek Chat".into(), effort: None }),
                    models: Some(vec![
                        ModelOffer {
                            id: "deepseek/deepseek-chat".into(),
                            label: "DeepSeek Chat (Pooled)".into(),
                            multiplier: None,
                            original_multiplier: None,
                            promo: Some("Harbor pool".into()),
                            context_tokens: Some(128_000),
                            provider: Some("deepseek".into()),
                            source: "config".into(),
                        },
                        ModelOffer {
                            id: "openrouter/qwen3:free".into(),
                            label: "Qwen3 (Free)".into(),
                            multiplier: Some(0.0),
                            original_multiplier: None,
                            promo: Some("FREE".into()),
                            context_tokens: Some(128_000),
                            provider: Some("openrouter".into()),
                            source: "config".into(),
                        },
                    ]),
                    quota_windows: None,
                    key_pools: Some(vec![KeyPool {
                        name: "harbor-pool".into(),
                        total: 4,
                        ok: 3,
                        exhausted: 1,
                        remaining_pct: Some(75.0),
                        limit_label: "RPM/TPM".into(),
                        reset_at: None,
                        keys: vec![KeyPoolKey { label: "...A1B2".into(), status: "ok".into(), pct: Some(80.0) }],
                    }]),
                    highlights: Some(vec!["harbor-pool: 3/4 keys active (1 exhausted)".into()]),
                    probes: vec![],
                }),
                suggestions: vec![],
            },
            DashboardTool {
                agent: "dsh".into(),
                title: "DeepSeek Harness".into(),
                configured_bin: Some("C:\\Users\\demo\\DeepSeek Harness.exe".into()),
                installed: true,
                last_check: Some(DashboardCheck {
                    checked_at: now - 41_000,
                    status: "ready".into(),
                    version: Some("1.2.0".into()),
                    account: DashboardAccount::default(),
                    quota: DashboardBalance::default(),
                    credits: DashboardBalance::default(),
                    details: None,
                    quotas: None,
                    plan: None,
                    current_model: Some(CurrentModel { id: "deepseek-reasoner".into(), label: "DeepSeek Reasoner".into(), effort: None }),
                    models: None,
                    quota_windows: None,
                    key_pools: None,
                    highlights: Some(vec!["cordis.patch.yml · DeepSeek 1017 profile".into()]),
                    probes: vec![],
                }),
                suggestions: vec![],
            },
        ],
        terminal_sessions: vec![],
    };

    let mut prices_models = BTreeMap::new();
    prices_models.insert(
        "gpt-5.4".into(),
        ModelPrice {
            input: Some(2.5),
            cached_input: Some(0.25),
            output: Some(10.0),
            billing: Some("api".into()),
            ..Default::default()
        },
    );
    prices_models.insert(
        "deepseek-chat".into(),
        ModelPrice {
            input: Some(0.27),
            cached_input: Some(0.07),
            output: Some(1.10),
            billing: Some("api".into()),
            aliases: Some(vec!["deepseek/deepseek-chat".into()]),
            ..Default::default()
        },
    );
    prices_models.insert(
        "DeepSeek-Flash".into(),
        ModelPrice {
            input: Some(0.14),
            cached_input: Some(0.02),
            output: Some(0.28),
            billing: Some("included".into()),
            ..Default::default()
        },
    );
    let model_prices = ModelPrices {
        currency: "USD".into(),
        models: prices_models,
        credits: BTreeMap::new(),
        rank_weights: RankWeights::default(),
    };

    let bench_scores = vec![
        BenchScore {
            id: "bench-demo-1".into(),
            model: "gpt-5.4".into(),
            agent: Some("codex".into()),
            provider: Some("openai".into()),
            benchmark: "SWE-bench Verified".into(),
            score: 74.2,
            scale: Some("%".into()),
            source: "web".into(),
            url: Some("https://www.swebench.com".into()),
            evaluator: Some("leader".into()),
            task_id: None,
            note: Some("Demo reference score".into()),
            measured_at: now - 86_400_000,
        },
        BenchScore {
            id: "bench-demo-2".into(),
            model: "deepseek-chat".into(),
            agent: Some("opencode".into()),
            provider: Some("deepseek".into()),
            benchmark: "Local Rust Parity Suite".into(),
            score: 88.5,
            scale: Some("%".into()),
            source: "local".into(),
            url: None,
            evaluator: Some("leader".into()),
            task_id: Some("t-demo02".into()),
            note: None,
            measured_at: now - 3_600_000,
        },
    ];

    let eval = EvalResponse {
        rows: vec![
            EvalRow {
                id: "[\"codex\",\"openai\",\"gpt-5.4\"]".into(),
                model: "gpt-5.4".into(),
                agent: Some("codex".into()),
                provider: Some("openai".into()),
                price_key: Some("gpt-5.4".into()),
                price_configured: Some(true),
                user_score: Some(92.0),
                identity_verified: true,
                runs: 8,
                success_rate: Some(0.875),
                avg_duration_ms: Some(46_200.0),
                tokens: EvalTokens { input: Some(128_000), cached: Some(64_000), output: Some(24_500), total: Some(152_500) },
                speed: EvalSpeed { out_tps: Some(42.6), total_tps: Some(180.0), samples: 8 },
                review: EvalReviewSummary { count: 5, scored: 5, avg_score: Some(9.1), defects: 1, pass: 4, partial: 1, fail: 0 },
                bench: vec![bench_scores[0].clone()],
                cost: EvalCost { usd: Some(0.421), equivalent_usd: Some(0.421), basis: "price".into(), per_run_usd: Some(0.0526), coverage: 8, total_runs: 8 },
                rank: Some(1),
                rank_score: Some(89.4),
                provisional: false,
                warnings: vec![],
            },
            EvalRow {
                id: "[\"opencode\",\"deepseek\",\"deepseek/deepseek-chat\"]".into(),
                model: "deepseek/deepseek-chat".into(),
                agent: Some("opencode".into()),
                provider: Some("deepseek".into()),
                price_key: Some("deepseek-chat".into()),
                price_configured: Some(true),
                user_score: Some(88.0),
                identity_verified: true,
                runs: 6,
                success_rate: Some(1.0),
                avg_duration_ms: Some(38_000.0),
                tokens: EvalTokens { input: Some(96_000), cached: Some(40_000), output: Some(18_200), total: Some(114_200) },
                speed: EvalSpeed { out_tps: Some(58.4), total_tps: Some(210.0), samples: 6 },
                review: EvalReviewSummary { count: 4, scored: 4, avg_score: Some(8.6), defects: 1, pass: 3, partial: 1, fail: 0 },
                bench: vec![bench_scores[1].clone()],
                cost: EvalCost { usd: Some(0.0379), equivalent_usd: Some(0.0379), basis: "price".into(), per_run_usd: Some(0.0063), coverage: 6, total_runs: 6 },
                rank: Some(2),
                rank_score: Some(86.7),
                provisional: false,
                warnings: vec![],
            },
            EvalRow {
                id: "[\"qodercli\",null,\"DeepSeek-Flash\"]".into(),
                model: "DeepSeek-Flash".into(),
                agent: Some("qodercli".into()),
                provider: None,
                price_key: Some("DeepSeek-Flash".into()),
                price_configured: Some(true),
                user_score: None,
                identity_verified: true,
                runs: 2,
                success_rate: Some(1.0),
                avg_duration_ms: Some(29_000.0),
                tokens: EvalTokens { input: Some(32_000), cached: Some(12_000), output: Some(9_400), total: Some(41_400) },
                speed: EvalSpeed { out_tps: Some(71.2), total_tps: Some(240.0), samples: 2 },
                review: EvalReviewSummary { count: 1, scored: 1, avg_score: Some(8.2), defects: 0, pass: 1, partial: 0, fail: 0 },
                bench: vec![],
                cost: EvalCost { usd: None, equivalent_usd: Some(0.0057), basis: "none".into(), per_run_usd: None, coverage: 0, total_runs: 2 },
                rank: None,
                rank_score: Some(82.1),
                provisional: true,
                warnings: vec!["Only 2 finished runs (needs >= 3 for official rank)".into()],
            },
        ],
        days: 30,
        category: None,
        categories: vec!["parity".into(), "ui".into()],
        generated_at: now - 30_000,
        rank_weights: RankWeights::default(),
    };

    let usage_report = UsageReport {
        days: 7,
        generated_at: now - 25_000,
        totals: UsageReportMetrics {
            tokens: UsageReportTokens {
                input: Some(612_000),
                cached: Some(254_000),
                output: Some(122_400),
                total: Some(734_400),
                uncached_input: Some(358_000),
            },
            runs: 34,
            incomplete_input_entries: None,
            cost: UsageReportCost {
                market_usd: Some(1.1322),
                priced_entries: 30,
                total_entries: 34,
            },
        },
        by_agent: vec![
            UsageReportAgentRow {
                agent: "codex".into(),
                metrics: UsageReportMetrics {
                    tokens: UsageReportTokens { input: Some(264_000), cached: Some(112_000), output: Some(49_500), total: Some(313_500), uncached_input: Some(152_000) },
                    runs: 12,
                    incomplete_input_entries: None,
                    cost: UsageReportCost { market_usd: Some(0.842), priced_entries: 12, total_entries: 12 },
                },
            },
            UsageReportAgentRow {
                agent: "opencode".into(),
                metrics: UsageReportMetrics {
                    tokens: UsageReportTokens { input: Some(168_000), cached: Some(72_000), output: Some(34_200), total: Some(202_200), uncached_input: Some(96_000) },
                    runs: 9,
                    incomplete_input_entries: None,
                    cost: UsageReportCost { market_usd: Some(0.0882), priced_entries: 9, total_entries: 9 },
                },
            },
            UsageReportAgentRow {
                agent: "agy".into(),
                metrics: UsageReportMetrics {
                    tokens: UsageReportTokens { input: Some(112_000), cached: Some(46_000), output: Some(23_100), total: Some(135_100), uncached_input: Some(66_000) },
                    runs: 7,
                    incomplete_input_entries: None,
                    cost: UsageReportCost { market_usd: Some(0.184), priced_entries: 7, total_entries: 7 },
                },
            },
            UsageReportAgentRow {
                agent: "qodercli".into(),
                metrics: UsageReportMetrics {
                    tokens: UsageReportTokens { input: Some(68_000), cached: Some(24_000), output: Some(15_600), total: Some(83_600), uncached_input: Some(44_000) },
                    runs: 4,
                    incomplete_input_entries: None,
                    cost: UsageReportCost { market_usd: Some(0.018), priced_entries: 2, total_entries: 4 },
                },
            },
            UsageReportAgentRow {
                agent: "dsh".into(),
                metrics: UsageReportMetrics {
                    tokens: UsageReportTokens { input: None, cached: None, output: None, total: None, uncached_input: None },
                    runs: 2,
                    incomplete_input_entries: Some(2),
                    cost: UsageReportCost { market_usd: None, priced_entries: 0, total_entries: 2 },
                },
            },
        ],
        by_model: vec![
            UsageReportModelRow {
                agent: "codex".into(),
                model: "gpt-5.4".into(),
                provider: Some("openai".into()),
                metrics: UsageReportMetrics {
                    tokens: UsageReportTokens { input: Some(264_000), cached: Some(112_000), output: Some(49_500), total: Some(313_500), uncached_input: Some(152_000) },
                    runs: 12,
                    incomplete_input_entries: None,
                    cost: UsageReportCost { market_usd: Some(0.842), priced_entries: 12, total_entries: 12 },
                },
            },
            UsageReportModelRow {
                agent: "opencode".into(),
                model: "deepseek-chat".into(),
                provider: Some("deepseek".into()),
                metrics: UsageReportMetrics {
                    tokens: UsageReportTokens { input: Some(168_000), cached: Some(72_000), output: Some(34_200), total: Some(202_200), uncached_input: Some(96_000) },
                    runs: 9,
                    incomplete_input_entries: None,
                    cost: UsageReportCost { market_usd: Some(0.0882), priced_entries: 9, total_entries: 9 },
                },
            },
            UsageReportModelRow {
                agent: "agy".into(),
                model: "gemini-3.8-pro".into(),
                provider: Some("google".into()),
                metrics: UsageReportMetrics {
                    tokens: UsageReportTokens { input: Some(112_000), cached: Some(46_000), output: Some(23_100), total: Some(135_100), uncached_input: Some(66_000) },
                    runs: 7,
                    incomplete_input_entries: None,
                    cost: UsageReportCost { market_usd: Some(0.184), priced_entries: 7, total_entries: 7 },
                },
            },
        ],
        daily: vec![
            UsageReportDailyRow {
                day: day_at(6),
                metrics: UsageReportMetrics {
                    tokens: UsageReportTokens { input: Some(48_000), cached: Some(18_000), output: Some(10_200), total: Some(58_200), uncached_input: Some(30_000) },
                    runs: 3,
                    incomplete_input_entries: None,
                    cost: UsageReportCost { market_usd: Some(0.089), priced_entries: 3, total_entries: 3 },
                },
            },
            UsageReportDailyRow {
                day: day_at(5),
                metrics: UsageReportMetrics {
                    tokens: UsageReportTokens { input: Some(76_000), cached: Some(32_000), output: Some(15_400), total: Some(91_400), uncached_input: Some(44_000) },
                    runs: 4,
                    incomplete_input_entries: None,
                    cost: UsageReportCost { market_usd: Some(0.141), priced_entries: 4, total_entries: 4 },
                },
            },
            UsageReportDailyRow {
                day: day_at(4),
                metrics: UsageReportMetrics {
                    tokens: UsageReportTokens { input: Some(64_000), cached: Some(26_000), output: Some(12_800), total: Some(76_800), uncached_input: Some(38_000) },
                    runs: 3,
                    incomplete_input_entries: None,
                    cost: UsageReportCost { market_usd: Some(0.118), priced_entries: 3, total_entries: 3 },
                },
            },
            UsageReportDailyRow {
                day: day_at(3),
                metrics: UsageReportMetrics {
                    tokens: UsageReportTokens { input: Some(92_000), cached: Some(38_000), output: Some(18_900), total: Some(110_900), uncached_input: Some(54_000) },
                    runs: 5,
                    incomplete_input_entries: None,
                    cost: UsageReportCost { market_usd: Some(0.172), priced_entries: 4, total_entries: 5 },
                },
            },
            UsageReportDailyRow {
                day: day_at(2),
                metrics: UsageReportMetrics {
                    tokens: UsageReportTokens { input: Some(76_000), cached: Some(24_000), output: Some(13_000), total: Some(89_000), uncached_input: Some(52_000) },
                    runs: 3,
                    incomplete_input_entries: None,
                    cost: UsageReportCost { market_usd: Some(0.1476), priced_entries: 2, total_entries: 3 },
                },
            },
            UsageReportDailyRow {
                day: day_at(1),
                metrics: UsageReportMetrics {
                    tokens: UsageReportTokens { input: Some(110_000), cached: Some(50_000), output: Some(21_000), total: Some(131_000), uncached_input: Some(60_000) },
                    runs: 7,
                    incomplete_input_entries: None,
                    cost: UsageReportCost { market_usd: Some(0.212), priced_entries: 7, total_entries: 7 },
                },
            },
            UsageReportDailyRow {
                day: today_day,
                metrics: UsageReportMetrics {
                    tokens: UsageReportTokens { input: Some(146_000), cached: Some(66_000), output: Some(31_100), total: Some(177_100), uncached_input: Some(80_000) },
                    runs: 9,
                    incomplete_input_entries: None,
                    cost: UsageReportCost { market_usd: Some(0.2526), priced_entries: 7, total_entries: 9 },
                },
            },
        ],
    };

    let resource_sample = ResourceSample {
        sampled_at: now - 15_000,
        scope: "desktop".into(),
        cpu_percent: Some(6.4),
        memory_bytes: 288 * 1024 * 1024,
        private_memory_bytes: Some(264 * 1024 * 1024),
        app_memory_bytes: Some(118 * 1024 * 1024),
        agent_memory_bytes: Some(146 * 1024 * 1024),
        top_processes: Some(vec![
            ProcessResourceSample {
                pid: 4201,
                parent_pid: 1200,
                name: "codex.exe".into(),
                cpu_time_ms: 14_200.0,
                cpu_percent: Some(4.1),
                memory_bytes: 152 * 1024 * 1024,
                private_memory_bytes: Some(146 * 1024 * 1024),
                started_at: Some(now - 180_000),
            },
            ProcessResourceSample {
                pid: 1200,
                parent_pid: 4,
                name: "agent-fleet-slint.exe".into(),
                cpu_time_ms: 5_800.0,
                cpu_percent: Some(1.6),
                memory_bytes: 84 * 1024 * 1024,
                private_memory_bytes: Some(76 * 1024 * 1024),
                started_at: Some(now - 3_600_000),
            },
            ProcessResourceSample {
                pid: 1188,
                parent_pid: 4,
                name: "agent-fleet-core.exe".into(),
                cpu_time_ms: 2_100.0,
                cpu_percent: Some(0.7),
                memory_bytes: 46 * 1024 * 1024,
                private_memory_bytes: Some(42 * 1024 * 1024),
                started_at: Some(now - 3_600_000),
            },
        ]),
        peak_memory_bytes: 312 * 1024 * 1024,
        cpu_time_ms: 22_100.0,
        process_count: 3,
        gpu: Some(GpuSample {
            name: "Software / Direct2D".into(),
            utilization_percent: Some(2.0),
            memory_bytes: Some(48 * 1024 * 1024),
            scope: Some("desktop-process-tree".into()),
        }),
    };

    let observability = ObservabilitySnapshot {
        sampled_at: now - 15_000,
        app: ObservabilityAppInfo {
            version: "0.5.0".into(),
            platform: "win32".into(),
            node_version: "rust-core".into(),
            uptime_ms: 3_600_000,
            desktop: true,
        },
        resource: resource_sample.clone(),
        history: vec![resource_sample],
        system: SystemInfo {
            total_memory_bytes: 32 * 1024 * 1024 * 1024,
            used_memory_bytes: 14 * 1024 * 1024 * 1024,
            logical_cpu_count: 16,
        },
        usage: UsageSummary {
            plan_id: None,
            task_count: 5,
            run_count: 34,
            completed_runs: 30,
            input_tokens: Some(612_000),
            output_tokens: Some(122_400),
            cost_usd: Some(1.1322),
            credits: None,
            reported_credits: None,
            coverage: UsageCoverage { token_runs: 32, cost_runs: 30, credit_runs: 0, total_runs: 34 },
            resources: UsageResourceSummary { measured_runs: 30, peak_memory_bytes: Some(312 * 1024 * 1024), observed_cpu_time_ms: Some(22_100.0) },
        },
        plans: vec![],
        runs: vec![],
        active_jobs: vec![],
        usage_by_tool: vec![],
        usage_by_model: vec![],
        notes: vec![
            "Demo telemetry sample · App RAM (Fleet UI + Core) is separated from active Agent CLI child processes.".into(),
        ],
    };

    let connections = vec![
        ConnectedClient {
            id: "agy:C:\\TOOL\\agent-fleet-upgrade".into(),
            tool_id: "agy".into(),
            tool_name: "Antigravity CLI".into(),
            pid: Some(18420),
            project_name: Some("agent-fleet-upgrade".into()),
            cwd: Some("C:\\TOOL\\agent-fleet-upgrade".into()),
            last_command: "fleet run --plan plan-demo-1 --agent codex".into(),
            connected_at: now - 600_000,
            last_seen_at: now - 12_000,
            request_count: 14,
        },
        ConnectedClient {
            id: "powershell:C:\\TOOL\\agent-fleet-upgrade".into(),
            tool_id: "powershell".into(),
            tool_name: "PowerShell / Terminal".into(),
            pid: Some(9210),
            project_name: Some("agent-fleet-upgrade".into()),
            cwd: Some("C:\\TOOL\\agent-fleet-upgrade".into()),
            last_command: "fleet list --json".into(),
            connected_at: now - 1_200_000,
            last_seen_at: now - 45_000,
            request_count: 6,
        },
    ];

    let connection_history = vec![
        ConnectionHistoryEntry {
            id: "hist-agy-1".into(),
            tool_id: "agy".into(),
            tool_name: "Antigravity CLI".into(),
            pid: Some(18420),
            project_name: Some("agent-fleet-upgrade".into()),
            cwd: Some("C:\\TOOL\\agent-fleet-upgrade".into()),
            last_command: "fleet run --plan plan-demo-1 --agent codex".into(),
            connected_at: now - 600_000,
            last_seen_at: now - 12_000,
            request_count: 14,
            instance_id: Some("demo-0.5.0".into()),
        },
        ConnectionHistoryEntry {
            id: "hist-ps-1".into(),
            tool_id: "powershell".into(),
            tool_name: "PowerShell / Terminal".into(),
            pid: Some(9210),
            project_name: Some("agent-fleet-upgrade".into()),
            cwd: Some("C:\\TOOL\\agent-fleet-upgrade".into()),
            last_command: "fleet list --json".into(),
            connected_at: now - 1_200_000,
            last_seen_at: now - 45_000,
            request_count: 6,
            instance_id: Some("demo-0.5.0".into()),
        },
        ConnectionHistoryEntry {
            id: "hist-codex-0".into(),
            tool_id: "codex".into(),
            tool_name: "Codex CLI".into(),
            pid: Some(4201),
            project_name: Some("agent-fleet-upgrade".into()),
            cwd: Some("C:\\TOOL\\agent-fleet-upgrade".into()),
            last_command: "fleet status --json".into(),
            connected_at: now - 3_600_000,
            last_seen_at: now - 900_000,
            request_count: 9,
            instance_id: Some("demo-0.5.0".into()),
        },
        ConnectionHistoryEntry {
            id: "hist-qoder-0".into(),
            tool_id: "qodercli".into(),
            tool_name: "Qoder CLI".into(),
            pid: None,
            project_name: None,
            cwd: Some("C:\\TOOL\\studio_art".into()),
            last_command: "fleet plan list --json".into(),
            connected_at: now - 5_400_000,
            last_seen_at: now - 2_400_000,
            request_count: 3,
            instance_id: Some("demo-0.5.0".into()),
        },
    ];

    let stats = vec![
        AgentStats {
            agent: "codex".into(),
            runs: 12,
            success_rate: Some(0.92),
            avg_duration_ms: Some(46_000.0),
            retry_rate: Some(0.08),
            merge_rate: Some(0.83),
            cost_usd: Some(0.842),
        },
        AgentStats {
            agent: "opencode".into(),
            runs: 9,
            success_rate: Some(0.89),
            avg_duration_ms: Some(38_000.0),
            retry_rate: Some(0.11),
            merge_rate: Some(0.78),
            cost_usd: Some(0.0882),
        },
        AgentStats {
            agent: "agy".into(),
            runs: 7,
            success_rate: Some(1.0),
            avg_duration_ms: Some(58_000.0),
            retry_rate: Some(0.0),
            merge_rate: Some(0.86),
            cost_usd: Some(0.184),
        },
        AgentStats {
            agent: "qodercli".into(),
            runs: 4,
            success_rate: Some(1.0),
            avg_duration_ms: Some(32_000.0),
            retry_rate: Some(0.0),
            merge_rate: Some(1.0),
            cost_usd: Some(0.018),
        },
        AgentStats {
            agent: "dsh".into(),
            runs: 2,
            success_rate: Some(0.5),
            avg_duration_ms: Some(42_000.0),
            retry_rate: Some(0.5),
            merge_rate: Some(0.0),
            cost_usd: None,
        },
    ];

    let leader_guide = demo_leader_guide(english);

    DemoData {
        cache,
        agents,
        models_by_agent,
        reasoning_by_agent,
        diffs_by_task,
        patches_by_task,
        reviews_by_task,
        dashboard,
        eval,
        model_prices,
        bench_scores,
        usage_report,
        observability,
        connections,
        connection_history,
        stats,
        leader_guide,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_data_completeness_across_pages() {
        let demo = build_demo_data();
        assert_eq!(demo.cache.status, BusStatus::Live);
        assert_eq!(demo.cache.plans.len(), 2);
        assert_eq!(demo.cache.tasks.len(), 5);
        assert_eq!(demo.cache.runs_by_task.len(), 5);
        assert_eq!(demo.agents.len(), 5);
        assert_eq!(demo.models_by_agent.len(), 5);
        assert_eq!(demo.dashboard.tools.len(), 5);
        assert_eq!(demo.eval.rows.len(), 3);
        assert_eq!(demo.bench_scores.len(), 2);
        assert_eq!(demo.usage_report.daily.len(), 7);
        assert_eq!(demo.connections.len(), 2);
        assert_eq!(demo.connection_history.len(), 4);
        assert_eq!(demo.stats.len(), 5);
        assert!(!demo.diffs_by_task.is_empty());
        assert!(!demo.patches_by_task.is_empty());
        assert!(!demo.reviews_by_task.is_empty());
        assert!(!demo.leader_guide.connect.is_empty());
        assert!(!demo.leader_guide.content.is_empty());
    }

    #[test]
    fn demo_localization_avoids_hardcoded_vietnamese_in_english_mode() {
        let mut demo_vi = build_demo_data();
        let codex_vi = demo_vi
            .dashboard
            .tools
            .iter()
            .find(|t| t.agent == "codex")
            .unwrap()
            .last_check
            .as_ref()
            .unwrap();
        assert!(codex_vi.account.label.is_none());
        assert!(
            codex_vi
                .highlights
                .as_ref()
                .unwrap()
                .iter()
                .any(|h| h.contains("Tuần 48%"))
        );

        let demo_en = build_demo_data_with_lang(true);
        let codex_en = demo_en
            .dashboard
            .tools
            .iter()
            .find(|t| t.agent == "codex")
            .unwrap()
            .last_check
            .as_ref()
            .unwrap();
        assert!(codex_en.account.label.is_none());
        assert!(
            codex_en
                .highlights
                .as_ref()
                .unwrap()
                .iter()
                .any(|h| h.contains("Week 48%"))
        );
        assert!(demo_en.leader_guide.content.contains("Leader handoff"));

        let mut snap = demo_vi.dashboard.clone();
        let mut guide = demo_vi.leader_guide.clone();
        localize_demo_data(Some(&mut demo_vi), Some(&mut snap), Some(&mut guide), true);
        assert!(guide.connect.contains("connection active"));
        assert!(
            snap.tools
                .iter()
                .find(|t| t.agent == "codex")
                .unwrap()
                .last_check
                .as_ref()
                .unwrap()
                .highlights
                .as_ref()
                .unwrap()
                .iter()
                .any(|h| h.contains("Week 48%"))
        );
    }
}
