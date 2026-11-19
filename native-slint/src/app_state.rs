//! Core application controller state, background event types, lifecycle, and event dispatch.

use crate::backend::{Backend, CoreAttachmentMode, OwnedCoreHandle};
use crate::bus::{self, BusCommand, BusStatus, FleetCache};
use crate::close_policy::{
    CloseConfirmPrompt, CloseDecision, evaluate_close_policy, probe_close_state,
};
use crate::demo::{DemoData, build_demo_data};
use crate::pages::common::{
    DEFAULT_VND_RATE, MetadataRequestTracker, current_epoch_ms, initial_plan_selection, is_http_404,
};
use crate::preferences::PreferencesStore;
use crate::terminal::{TerminalManager, TerminalState};
use crate::pages::connections::ws_status_presentation;
use crate::pages::job_detail::merge_conflict_summary;
use crate::pages::jobs::pick_preferred_agent;
use agent_fleet_core::protocol::{
    AgentInfo, AgentModelList, AgentStats, BenchScore, ConnectedClient, ConnectionHistoryEntry,
    DashboardSnapshot, DashboardTool, DiffFile, EvalResponse, LeaderGuideResponse, MergeResult,
    ModelPrices, ObservabilitySnapshot, Plan, ReasoningOptions, RetryTaskRequest, Run, Task,
    TaskDiffResponse, TaskReview, UsageReport,
};
use fleet_slint_ui::{
    AgentsState, App, DiagnosticsState, EvalState, JobDetailState, JobsState, SettingsState,
    ShellState, TerminalUiState,
};
use slint::ComponentHandle;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

#[derive(Clone, Debug)]
pub struct TermTabMeta {
    pub agent: String,
    pub plan_id: Option<String>,
    pub task_id: Option<String>,
    pub started_at_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskActionKind {
    Stop,
    MarkDone,
    Retry,
    Continue,
    Discard,
}

pub fn spawn_task_action(
    dir: PathBuf,
    tx: mpsc::Sender<UiEvent>,
    task_id: String,
    kind: TaskActionKind,
    req: Option<RetryTaskRequest>,
) {
    std::thread::spawn(move || {
        let result = Backend::from_directory(&dir)
            .and_then(|c| match kind {
                TaskActionKind::Stop => c.stop_task(&task_id),
                TaskActionKind::MarkDone => c.mark_task_done(&task_id),
                TaskActionKind::Discard => c.discard_task(&task_id),
                TaskActionKind::Retry => {
                    c.retry_task(&task_id, false, req.as_ref().expect("retry payload"))?;
                    Ok(())
                }
                TaskActionKind::Continue => {
                    c.retry_task(&task_id, true, req.as_ref().expect("continue payload"))?;
                    Ok(())
                }
            })
            .map_err(|e| format!("{e:#}"));
        let _ = tx.send(UiEvent::ActionFinished {
            task_id,
            kind,
            result,
        });
    });
}

pub enum UiEvent {
    AgentsLoaded {
        result: std::result::Result<Vec<AgentInfo>, String>,
    },
    ModelsLoaded {
        generation: u64,
        agent: String,
        preferred_model: Option<String>,
        preferred_thinking: Option<String>,
        models: std::result::Result<AgentModelList, String>,
        reasoning: std::result::Result<ReasoningOptions, String>,
    },
    ReasoningLoaded {
        generation: u64,
        agent: String,
        model: Option<String>,
        preferred_thinking: Option<String>,
        reasoning: std::result::Result<ReasoningOptions, String>,
    },
    PlanCreated {
        result: std::result::Result<Plan, String>,
    },
    TaskSubmitted {
        result: std::result::Result<Task, String>,
    },
    DetailLoaded {
        task_id: String,
        diff: std::result::Result<TaskDiffResponse, String>,
        reviews: std::result::Result<Vec<TaskReview>, String>,
    },
    DiffLoaded {
        task_id: String,
        result: std::result::Result<TaskDiffResponse, String>,
    },
    ActionFinished {
        task_id: String,
        kind: TaskActionKind,
        result: std::result::Result<(), String>,
    },
    MergeFinished {
        task_id: String,
        result: std::result::Result<MergeResult, String>,
    },
    TakeoverReady {
        task_id: String,
        title: String,
        result: std::result::Result<(), String>,
    },
    ReviewMutated {
        task_id: String,
        result: std::result::Result<(), String>,
    },
    CoreReady {
        result: std::result::Result<(CoreAttachmentMode, Option<OwnedCoreHandle>, Option<String>), String>,
    },
    CloseProbeFinished {
        result: std::result::Result<crate::close_policy::CloseStateSummary, String>,
    },
    DashboardLoaded {
        generation: u64,
        snapshot: std::result::Result<DashboardSnapshot, String>,
        stats: std::result::Result<Vec<AgentStats>, String>,
        usage_report: std::result::Result<UsageReport, String>,
        observability: Option<std::result::Result<ObservabilitySnapshot, String>>,
    },
    DashboardCheckStep {
        generation: u64,
        index: usize,
        total: usize,
        current_agent: Option<String>,
        completed_tool: Option<(String, std::result::Result<DashboardTool, String>)>,
        snapshot: Option<DashboardSnapshot>,
        errors: Vec<String>,
        finished: bool,
    },
    DashboardCatalogLoaded {
        generation: u64,
        agent: String,
        result: std::result::Result<AgentModelList, String>,
    },
    EvalLoaded {
        generation: u64,
        eval: std::result::Result<EvalResponse, String>,
        prices: std::result::Result<ModelPrices, String>,
        benches: std::result::Result<Vec<BenchScore>, String>,
    },
    EvalPricesSaved {
        result: std::result::Result<(EvalResponse, ModelPrices, Vec<BenchScore>), String>,
    },
    EvalBenchMutated {
        clear_form: bool,
        result: std::result::Result<(EvalResponse, ModelPrices, Vec<BenchScore>), String>,
    },
    UsageLoaded {
        generation: u64,
        report: std::result::Result<UsageReport, String>,
        observability: std::result::Result<ObservabilitySnapshot, String>,
        stats: std::result::Result<Vec<AgentStats>, String>,
        dashboard: Option<DashboardSnapshot>,
    },
    ObservabilityLoaded {
        generation: u64,
        result: std::result::Result<ObservabilitySnapshot, String>,
    },
    DiagnosticsLoaded {
        generation: u64,
        connections: std::result::Result<Vec<ConnectedClient>, String>,
        connection_history: std::result::Result<Vec<ConnectionHistoryEntry>, String>,
        leader_guide: std::result::Result<LeaderGuideResponse, String>,
    },
    ConnectionHistoryCleared {
        result: std::result::Result<Vec<ConnectionHistoryEntry>, String>,
    },
}

pub struct AppController {
    pub directory: PathBuf,
    pub demo: bool,
    pub demo_expanded: bool,
    pub demo_launcher: bool,
    pub cache: Arc<Mutex<FleetCache>>,
    pub demo_data: Option<DemoData>,
    pub bus_tx: Option<mpsc::Sender<BusCommand>>,
    pub event_tx: mpsc::Sender<UiEvent>,
    pub prefs_store: PreferencesStore,
    pub cli_dark: Option<bool>,
    pub cli_warm: Option<bool>,
    pub cli_english: Option<bool>,
    pub show_hardware: bool,

    pub terminal_mgr: TerminalManager,
    pub demo_term_state: Option<Arc<Mutex<TerminalState>>>,
    pub demo_term_started_ms: u64,
    pub last_term_size: (u16, u16),
    pub term_search_idx: HashMap<u64, usize>,
    pub term_tab_meta: HashMap<u64, TermTabMeta>,

    pub agents: Vec<AgentInfo>,
    pub current_models: Option<AgentModelList>,
    pub current_reasoning: Option<ReasoningOptions>,
    pub tracker: MetadataRequestTracker,

    pub selected_plan_id: Option<String>,
    pub all_plans_selected: bool,
    pub jobs_group_by_batch: bool,
    pub selected_agent_id: String,
    pub selected_model_id: Option<String>,
    pub selected_thinking: Option<String>,
    pub command_policy: String,

    pub status_filter: String,
    pub search_query: String,
    pub selected_job_id: Option<String>,
    pub selected_run_idx: usize,
    pub last_seen_task_sig: Option<(String, String, usize)>,

    pub diff_files: Vec<DiffFile>,
    pub diff_patch: String,
    pub diff_loading: bool,
    pub diff_error: String,
    pub reviews: Vec<TaskReview>,
    pub reviews_loading: bool,
    pub reviews_error: String,
    pub action_busy: bool,
    pub action_error: String,
    pub merge_conflict_files: String,
    pub force_merge_prompt: bool,
    pub save_notice_until: Option<Instant>,

    pub core_booting: bool,
    pub pending_open_agent: Option<String>,
    pub attachment_mode: CoreAttachmentMode,
    pub owned_core: Option<OwnedCoreHandle>,
    pub explicit_detached: bool,
    pub pinned_instance_id: Option<String>,
    pub close_in_progress: bool,
    pub close_approved: bool,
    pub pending_close_on_boot: bool,
    pub pending_close_decision: Option<CloseConfirmPrompt>,

    pub dash_snapshot: Option<DashboardSnapshot>,
    pub stats_cache: Option<Vec<AgentStats>>,
    pub dash_usage_report: Option<UsageReport>,
    pub dash_loading: bool,
    pub dash_checking_all: bool,
    pub dash_checking_agent: Option<String>,
    pub dash_checking_progress: String,
    pub dash_error: String,
    pub dash_notice: String,
    pub dash_notice_tone: String,
    pub dash_catalog_agent: String,
    pub dash_catalog: HashMap<String, AgentModelList>,
    pub dash_catalog_loading: bool,
    pub dash_catalog_error: String,
    pub dash_gen: u64,
    pub dash_catalog_gen: u64,
    pub dash_loaded_once: bool,

    pub eval_data: Option<EvalResponse>,
    pub eval_prices: Option<ModelPrices>,
    pub eval_benches: Vec<BenchScore>,
    pub eval_loading: bool,
    pub eval_saving: bool,
    pub eval_error: String,
    pub eval_save_message: String,
    pub eval_save_error: String,
    pub eval_days: u64,
    pub eval_show_all: bool,
    pub eval_gen: u64,
    pub eval_loaded_once: bool,

    pub usage_report: Option<UsageReport>,
    pub usage_obs: Option<ObservabilitySnapshot>,
    pub usage_stats: Option<Vec<AgentStats>>,
    pub usage_days: u64,
    pub usage_vnd_rate: String,
    pub usage_loading: bool,
    pub usage_error: String,
    pub usage_gen: u64,
    pub usage_loaded_once: bool,
    pub obs_gen: u64,
    pub obs_polling: bool,
    pub last_obs_poll: Instant,

    pub connections: Vec<ConnectedClient>,
    pub connection_history: Vec<ConnectionHistoryEntry>,
    pub leader_guide: Option<LeaderGuideResponse>,
    pub connections_loading: bool,
    pub connections_error: String,
    pub guide_error: String,
    pub diagnostics_error: String,
    pub connections_gen: u64,
    pub leader_copied_until: Option<Instant>,
    pub leader_copied_message: String,
    pub diagnostics_loaded_once: bool,
    pub last_history_tool_filter: String,
    pub last_settings_open: bool,
}

impl AppController {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        directory: PathBuf,
        demo: bool,
        is_capture: bool,
        explicit_detached: bool,
        open_agent_arg: Option<String>,
        prefs_store: PreferencesStore,
        cli_dark: Option<bool>,
        cli_warm: Option<bool>,
        cli_english: Option<bool>,
        initial_settings_open: bool,
        initial_history_tool_filter: String,
        event_tx: mpsc::Sender<UiEvent>,
    ) -> Self {
        let initial_mode = if demo || is_capture || explicit_detached {
            CoreAttachmentMode::Detached
        } else {
            CoreAttachmentMode::Attached
        };
        let demo_data = if demo { Some(build_demo_data()) } else { None };
        let demo_term_started_ms = if demo { current_epoch_ms() } else { 0 };
        let demo_term_state = if demo {
            let mut s = TerminalState::new();
            s.active = true;
            s.status = if cli_english.unwrap_or(false) {
                "Demo terminal · no live agent"
            } else {
                "Terminal minh họa · không có tiến trình agent"
            }
            .into();
            s.buffer.feed_bytes(
                "\x1b[32mAgent Fleet\x1b[0m  ·  Rust + Slint 0.5.0\r\n\r\n\
                 \x1b[1mTerminal ANSI native (đa tab · cuộn · tìm kiếm)\x1b[0m\r\n\
                 Tiếng Việt: công việc, nhật ký, đánh giá.\r\n\r\n\
                 \x1b[31m● lỗi\x1b[0m   \x1b[33m● đang chạy\x1b[0m   \x1b[36m● kết nối\x1b[0m\r\n\r\n> "
                    .as_bytes(),
            );
            Some(Arc::new(Mutex::new(s)))
        } else {
            None
        };

        let show_hardware = prefs_store
            .prefs
            .extra
            .get("showHardware")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let (selected_plan_id, initial_all_plans_selected) =
            initial_plan_selection(prefs_store.prefs.selected_plan_id.clone());
        let selected_agent_id = prefs_store
            .prefs
            .last_agent
            .clone()
            .unwrap_or_else(|| "codex".into());
        let selected_model_id = prefs_store.prefs.last_model.clone();
        let selected_thinking = prefs_store.prefs.last_thinking.clone();

        let initial_agents = demo_data
            .as_ref()
            .map(|d| d.agents.clone())
            .unwrap_or_default();
        let initial_dash_snapshot = demo_data.as_ref().map(|d| d.dashboard.clone());
        let initial_stats = demo_data.as_ref().map(|d| d.stats.clone());
        let initial_dash_usage_report = demo_data.as_ref().map(|d| d.usage_report.clone());
        let initial_dash_catalog = demo_data
            .as_ref()
            .map(|d| d.models_by_agent.clone())
            .unwrap_or_default();
        let initial_eval_data = demo_data.as_ref().map(|d| d.eval.clone());
        let initial_eval_prices = demo_data.as_ref().map(|d| d.model_prices.clone());
        let initial_eval_benches = demo_data
            .as_ref()
            .map(|d| d.bench_scores.clone())
            .unwrap_or_default();
        let initial_usage_report = demo_data.as_ref().map(|d| d.usage_report.clone());
        let initial_usage_obs = demo_data.as_ref().map(|d| d.observability.clone());
        let initial_connections = demo_data
            .as_ref()
            .map(|d| d.connections.clone())
            .unwrap_or_default();
        let initial_connection_history = demo_data
            .as_ref()
            .map(|d| d.connection_history.clone())
            .unwrap_or_default();
        let initial_leader_guide = demo_data.as_ref().map(|d| d.leader_guide.clone());

        Self {
            directory,
            demo,
            demo_expanded: false,
            demo_launcher: false,
            cache: Arc::new(Mutex::new(FleetCache::default())),
            demo_data,
            bus_tx: None,
            event_tx,
            prefs_store,
            cli_dark,
            cli_warm,
            cli_english,
            show_hardware,
            terminal_mgr: TerminalManager::new(),
            demo_term_state,
            demo_term_started_ms,
            last_term_size: (0, 0),
            term_search_idx: HashMap::new(),
            term_tab_meta: HashMap::new(),
            agents: initial_agents,
            current_models: None,
            current_reasoning: None,
            tracker: MetadataRequestTracker::default(),
            selected_plan_id,
            all_plans_selected: initial_all_plans_selected,
            jobs_group_by_batch: true,
            selected_agent_id,
            selected_model_id,
            selected_thinking,
            command_policy: "default".into(),
            status_filter: "all".into(),
            search_query: String::new(),
            selected_job_id: None,
            selected_run_idx: 0,
            last_seen_task_sig: None,
            diff_files: Vec::new(),
            diff_patch: String::new(),
            diff_loading: false,
            diff_error: String::new(),
            reviews: Vec::new(),
            reviews_loading: false,
            reviews_error: String::new(),
            action_busy: false,
            action_error: String::new(),
            merge_conflict_files: String::new(),
            force_merge_prompt: false,
            save_notice_until: None,
            core_booting: false,
            pending_open_agent: if !demo && !is_capture {
                open_agent_arg
            } else {
                None
            },
            attachment_mode: initial_mode,
            owned_core: None,
            explicit_detached,
            pinned_instance_id: None,
            close_in_progress: false,
            close_approved: false,
            pending_close_on_boot: false,
            pending_close_decision: None,
            dash_snapshot: initial_dash_snapshot,
            stats_cache: initial_stats.clone(),
            dash_usage_report: initial_dash_usage_report,
            dash_loading: false,
            dash_checking_all: false,
            dash_checking_agent: None,
            dash_checking_progress: String::new(),
            dash_error: String::new(),
            dash_notice: String::new(),
            dash_notice_tone: "info".into(),
            dash_catalog_agent: "codex".into(),
            dash_catalog: initial_dash_catalog,
            dash_catalog_loading: false,
            dash_catalog_error: String::new(),
            dash_gen: 0,
            dash_catalog_gen: 0,
            dash_loaded_once: demo,
            eval_data: initial_eval_data,
            eval_prices: initial_eval_prices,
            eval_benches: initial_eval_benches,
            eval_loading: false,
            eval_saving: false,
            eval_error: String::new(),
            eval_save_message: String::new(),
            eval_save_error: String::new(),
            eval_days: 30,
            eval_show_all: false,
            eval_gen: 0,
            eval_loaded_once: demo,
            usage_report: initial_usage_report,
            usage_obs: initial_usage_obs,
            usage_stats: initial_stats,
            usage_days: 7,
            usage_vnd_rate: format!("{:.0}", DEFAULT_VND_RATE),
            usage_loading: false,
            usage_error: String::new(),
            usage_gen: 0,
            usage_loaded_once: demo,
            obs_gen: 0,
            obs_polling: false,
            last_obs_poll: Instant::now(),
            connections: initial_connections,
            connection_history: initial_connection_history,
            leader_guide: initial_leader_guide,
            connections_loading: false,
            connections_error: String::new(),
            guide_error: String::new(),
            diagnostics_error: String::new(),
            connections_gen: 0,
            leader_copied_until: None,
            leader_copied_message: String::new(),
            diagnostics_loaded_once: demo,
            last_history_tool_filter: initial_history_tool_filter,
            last_settings_open: initial_settings_open,
        }
    }

    pub fn english(&self) -> bool {
        self.cli_english
            .unwrap_or_else(|| self.prefs_store.prefs.language.starts_with('e'))
    }

    pub fn effective_dark(&self) -> bool {
        self.cli_dark
            .unwrap_or_else(|| self.prefs_store.effective_dark())
    }

    pub fn effective_warm(&self) -> bool {
        self.cli_warm
            .unwrap_or_else(|| self.prefs_store.prefs.appearance.style == "warm")
    }

    pub fn effective_large(&self) -> bool {
        self.prefs_store.prefs.appearance.size == "large"
    }

    pub fn effective_motion(&self) -> String {
        self.prefs_store.prefs.appearance.motion.clone()
    }

    pub fn effective_font(&self) -> &str {
        self.prefs_store.prefs.appearance.font.as_str()
    }

    pub fn set_demo_capture_flags(&mut self, expanded: bool, launcher: bool) {
        self.demo_expanded = expanded;
        self.demo_launcher = launcher;
        if launcher {
            self.demo_term_state = None;
            self.demo_term_started_ms = 0;
            self.term_tab_meta.clear();
        }
    }

    pub fn effective_now_ms(&self) -> u64 {
        if let Some(demo) = self.demo_data.as_ref() {
            demo.dashboard.generated_at + 30_000
        } else {
            current_epoch_ms()
        }
    }

    pub fn with_cache<R>(&self, f: impl FnOnce(&FleetCache) -> R) -> R {
        if let Some(demo) = self.demo_data.as_ref() {
            f(&demo.cache)
        } else {
            let guard = self.cache.lock().unwrap();
            f(&guard)
        }
    }

    pub fn ordered_runs_for_task<'a>(&self, cache: &'a FleetCache, task_id: &str) -> Vec<&'a Run> {
        let Some(runs) = cache.runs_by_task.get(task_id) else {
            return Vec::new();
        };
        let mut sorted: Vec<&Run> = runs.iter().collect();
        sorted.sort_by(|a, b| b.attempt.cmp(&a.attempt));
        sorted
    }

    pub fn trigger_observability_poll(&mut self) {
        if self.demo || self.obs_polling {
            return;
        }
        self.obs_gen = self.obs_gen.wrapping_add(1);
        let gen_id = self.obs_gen;
        self.obs_polling = true;
        self.last_obs_poll = Instant::now();
        let dir = self.directory.clone();
        let tx = self.event_tx.clone();
        std::thread::spawn(move || {
            let result = Backend::from_directory(&dir)
                .and_then(|c| c.observability_with_timeout(None, Duration::from_secs(30)))
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(UiEvent::ObservabilityLoaded {
                generation: gen_id,
                result,
            });
        });
    }

    pub fn ensure_page_loaded(&mut self, app: &App, page: &str) {
        match page {
            "dashboard" | "agents" => {
                if !self.dash_loaded_once && !self.dash_loading {
                    crate::pages::dashboard::trigger_fetch(self, app);
                }
            }
            "eval" => {
                if !self.eval_loaded_once && !self.eval_loading {
                    crate::pages::eval::trigger_fetch(self, app);
                }
            }
            "usage" => {
                if !self.usage_loaded_once && !self.usage_loading {
                    crate::pages::usage::trigger_fetch(self, app);
                }
            }
            "connections" | "guide" | "settings" => {
                if !self.diagnostics_loaded_once && !self.connections_loading {
                    crate::pages::connections::trigger_fetch(self, app);
                }
            }
            _ => {}
        }
    }

    pub fn navigate_to_page(&mut self, app: &App, page: &str) {
        let shell = app.global::<ShellState>();
        shell.set_mobile_nav_open(false);
        if page == "settings" {
            shell.set_settings_open(true);
            self.ensure_page_loaded(app, "settings");
            return;
        }
        app.global::<AgentsState>().set_detail_agent("".into());
        shell.set_settings_open(false);
        shell.set_active_page(page.into());
        shell.set_show_terminal(page == "terminal");
        if page == "terminal" {
            crate::pages::terminal::sync_ui(self, app);
        } else {
            self.ensure_page_loaded(app, page);
        }
    }

    pub fn start_live_session(&mut self, app: &App) {
        if self.demo {
            return;
        }
        if self.bus_tx.is_none() {
            self.bus_tx = Some(bus::spawn_bus_worker(
                self.directory.clone(),
                self.cache.clone(),
            ));
        }
        let dir = self.directory.clone();
        let tx = self.event_tx.clone();
        std::thread::spawn(move || {
            let result = Backend::from_directory(&dir)
                .and_then(|client| client.agents())
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(UiEvent::AgentsLoaded { result });
        });
        let shell = app.global::<ShellState>();
        let page = shell.get_active_page().to_string();
        self.ensure_page_loaded(app, page.as_str());
        if shell.get_settings_open() {
            self.ensure_page_loaded(app, "settings");
        }
        if !matches!(page.as_str(), "dashboard" | "agents" | "usage") {
            self.trigger_observability_poll();
        }
        if let Some(agent) = self.pending_open_agent.take() {
            shell.set_active_page("terminal".into());
            shell.set_show_terminal(true);
            app.global::<TerminalUiState>()
                .invoke_open_terminal(agent.into());
        }
    }

    pub fn spawn_core_boot(&mut self, app: &App) {
        if self.demo || self.core_booting {
            return;
        }
        self.core_booting = true;
        let english = self.english();
        let shell = app.global::<ShellState>();
        shell.set_connection_tone("warn".into());
        shell.set_connection_label(
            if english {
                "Starting core..."
            } else {
                "Đang khởi động lõi..."
            }
            .into(),
        );
        shell.set_offline_notice("".into());
        app.global::<JobsState>().set_list_error("".into());

        let dir = self.directory.clone();
        let tx = self.event_tx.clone();
        let explicit_detached = self.explicit_detached;
        std::thread::spawn(move || {
            let result = Backend::connect_or_spawn(&dir, explicit_detached)
                .map(|(client, mode, owned)| {
                    let instance_id = client.instance_id().ok();
                    (mode, owned, instance_id)
                })
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(UiEvent::CoreReady { result });
        });
    }

    pub fn begin_close_probe(&mut self) {
        self.close_in_progress = true;
        let dir = self.directory.clone();
        let tx = self.event_tx.clone();
        let cached_instance_id = self
            .pinned_instance_id
            .clone()
            .or_else(|| self.with_cache(|c| c.instance_id.clone()));
        let tabs = self.terminal_mgr.tab_snapshots();
        let local_workspace_tabs = tabs.iter().filter(|t| t.active && !t.is_task_takeover).count();
        let local_takeover_tabs = tabs.iter().filter(|t| t.active && t.is_task_takeover).count();
        std::thread::spawn(move || {
            let result = Backend::from_directory(&dir)
                .map_err(|e| format!("{e:#}"))
                .and_then(|client| {
                    probe_close_state(
                        &client,
                        cached_instance_id,
                        local_workspace_tabs,
                        local_takeover_tabs,
                    )
                });
            let _ = tx.send(UiEvent::CloseProbeFinished { result });
        });
    }

    pub fn apply_close_decision(&mut self, app: &App, decision: CloseDecision) {
        let english = self.english();
        let shell = app.global::<ShellState>();
        match decision {
            CloseDecision::CloseImmediately {
                notice_en,
                notice_vi,
                ..
            } => {
                self.close_in_progress = false;
                self.close_approved = true;
                self.pending_close_decision = None;
                shell.set_close_confirm_open(false);
                if self.attachment_mode == CoreAttachmentMode::Detached {
                    shell.set_connection_label(if english { notice_en } else { notice_vi }.into());
                }
            }
            CloseDecision::Confirm(prompt) => {
                self.close_in_progress = false;
                self.close_approved = false;
                shell.set_close_confirm_title(
                    if english {
                        prompt.title_en.as_str()
                    } else {
                        prompt.title_vi.as_str()
                    }
                    .into(),
                );
                shell.set_close_confirm_detail(
                    if english {
                        prompt.detail_en.as_str()
                    } else {
                        prompt.detail_vi.as_str()
                    }
                    .into(),
                );
                shell.set_close_confirm_action_label(
                    if english {
                        prompt.confirm_label_en.as_str()
                    } else {
                        prompt.confirm_label_vi.as_str()
                    }
                    .into(),
                );
                shell.set_close_confirm_tone(prompt.tone.into());
                shell.set_close_confirm_busy(false);
                shell.set_close_confirm_open(true);
                self.pending_close_decision = Some(prompt);
            }
        }
    }

    pub fn render_from_cache(&mut self, app: &App) {
        let english = self.english();
        let (ws_token, conn_label, conn_tone, instance_id, offline_notice, list_error, active_count) =
            self.with_cache(|cache| {
                let (ws_tok, label, tone) = ws_status_presentation(&cache.status, english);
                let offline = match &cache.status {
                    BusStatus::Offline { reason } => reason.clone(),
                    BusStatus::InstanceChanged => label.clone(),
                    _ => String::new(),
                };
                let active_count = cache
                    .tasks
                    .iter()
                    .filter(|t| matches!(t.status.as_str(), "queued" | "running" | "taken_over"))
                    .count();
                let list_err = cache.last_refresh_error.clone().unwrap_or_default();
                (
                    ws_tok,
                    label,
                    tone,
                    cache.instance_id.clone().unwrap_or_else(|| "—".into()),
                    offline,
                    list_err,
                    active_count,
                )
            });

        let server_url = if self.demo {
            Some("demo://localhost".to_string())
        } else {
            Backend::from_directory(&self.directory)
                .ok()
                .map(|client| client.base)
        };

        let shell = app.global::<ShellState>();
        shell.set_connection_label(conn_label.into());
        shell.set_connection_tone(conn_tone.into());
        shell.set_instance_id(instance_id.clone().into());
        shell.set_offline_notice(offline_notice.into());
        shell.set_active_jobs_count(active_count as i32);
        if let Some(ref url) = server_url {
            shell.set_server_url(url.as_str().into());
        }

        let settings_ui = app.global::<SettingsState>();
        settings_ui.set_ws_status(ws_token.into());
        settings_ui.set_instance_id(instance_id.into());
        if let Some(ref url) = server_url {
            settings_ui.set_server_url(url.as_str().into());
        }

        let diag_ui = app.global::<DiagnosticsState>();
        diag_ui.set_ws_status(ws_token.into());
        if let Some(ref url) = server_url {
            diag_ui.set_server_url(url.as_str().into());
        }

        let jobs_ui = app.global::<JobsState>();
        jobs_ui.set_loading(false);
        jobs_ui.set_list_error(list_error.into());

        crate::pages::jobs::render(self, app);
        crate::pages::dashboard::render(self, app);
        crate::pages::agents::render(self, app);
        crate::pages::usage::render(self, app);
    }

    pub fn apply_ui_event(&mut self, app: &App, event: UiEvent) {
        let english = self.english();
        match event {
            UiEvent::AgentsLoaded { result } => match result {
                Ok(agents) => {
                    self.agents = agents;
                    let idx = pick_preferred_agent(
                        &self.agents,
                        self.prefs_store
                            .prefs
                            .last_agent
                            .as_deref()
                            .or(Some(self.selected_agent_id.as_str())),
                    );
                    if let Some(chosen) = self.agents.get(idx) {
                        self.selected_agent_id = chosen.id.clone();
                    }
                    crate::pages::jobs::sync_metadata_ui(self, app);
                    crate::pages::jobs::trigger_agent_metadata(self, app, false);
                }
                Err(err) => {
                    app.global::<JobsState>().set_models_error(err.into());
                }
            },
            UiEvent::ModelsLoaded {
                generation,
                agent,
                preferred_model,
                preferred_thinking,
                models,
                reasoning,
            } => {
                if !self.tracker.accepts(generation, &agent) {
                    return;
                }
                let jobs_ui = app.global::<JobsState>();
                jobs_ui.set_models_loading(false);
                match models {
                    Ok(list) => {
                        self.current_models = Some(list);
                        jobs_ui.set_models_error("".into());
                    }
                    Err(err) => {
                        self.current_models = None;
                        jobs_ui.set_models_error(err.into());
                    }
                }
                if let Ok(r) = reasoning {
                    self.current_reasoning = Some(r);
                } else {
                    self.current_reasoning = None;
                }
                self.selected_model_id = preferred_model;
                self.selected_thinking = preferred_thinking;
                crate::pages::jobs::sync_metadata_ui(self, app);
            }
            UiEvent::ReasoningLoaded {
                generation,
                agent,
                model,
                preferred_thinking,
                reasoning,
            } => {
                if !self
                    .tracker
                    .accepts_reasoning(generation, &agent, model.as_deref())
                {
                    return;
                }
                match reasoning {
                    Ok(r) => {
                        self.current_reasoning = Some(r);
                    }
                    Err(_) => {
                        self.current_reasoning = None;
                    }
                }
                self.selected_thinking = preferred_thinking;
                crate::pages::jobs::sync_metadata_ui(self, app);
            }
            UiEvent::PlanCreated { result } => {
                let jobs_ui = app.global::<JobsState>();
                jobs_ui.set_plan_submitting(false);
                match result {
                    Ok(plan) => {
                        jobs_ui.set_plan_error("".into());
                        jobs_ui.set_create_plan_open(false);
                        jobs_ui.set_draft_plan_name("".into());
                        jobs_ui.set_draft_repo_path("".into());
                        jobs_ui.set_draft_base_branch("main".into());
                        self.selected_plan_id = Some(plan.id.clone());
                        self.all_plans_selected = false;
                        let _ = self.prefs_store.set_selected_plan(Some(plan.id));
                        crate::pages::settings::sync_appearance(self, app);
                        if let Some(bus_tx) = self.bus_tx.as_ref() {
                            let _ = bus_tx.send(BusCommand::RefreshAll);
                        }
                    }
                    Err(err) => {
                        // Keep drafts intact on validation/server error so user edits without retyping.
                        jobs_ui.set_plan_error(err.into());
                    }
                }
            }
            UiEvent::TaskSubmitted { result } => {
                let jobs_ui = app.global::<JobsState>();
                jobs_ui.set_compose_submitting(false);
                match result {
                    Ok(task) => {
                        jobs_ui.set_compose_error("".into());
                        jobs_ui.set_compose_title("".into());
                        jobs_ui.set_compose_brief("".into());
                        jobs_ui.set_compose_check_cmd("".into());
                        jobs_ui.set_composer_expanded(false);
                        self.selected_job_id = Some(task.id);
                        if let Some(bus_tx) = self.bus_tx.as_ref() {
                            let _ = bus_tx.send(BusCommand::RefreshAll);
                        }
                    }
                    Err(err) => {
                        jobs_ui.set_compose_error(err.into());
                    }
                }
            }
            UiEvent::DetailLoaded {
                task_id,
                diff,
                reviews,
            } => {
                if self.selected_job_id.as_deref() != Some(task_id.as_str()) {
                    return;
                }
                self.diff_loading = false;
                self.reviews_loading = false;
                match diff {
                    Ok(d) => {
                        self.diff_files = d.files;
                        self.diff_patch = d.patch;
                        self.diff_error.clear();
                    }
                    Err(err) => {
                        self.diff_files.clear();
                        self.diff_patch.clear();
                        self.diff_error = err;
                    }
                }
                match reviews {
                    Ok(r) => {
                        self.reviews = r;
                        self.reviews_error.clear();
                    }
                    Err(err) => {
                        self.reviews.clear();
                        self.reviews_error = err;
                    }
                }
                crate::pages::job_detail::render(self, app);
            }
            UiEvent::DiffLoaded { task_id, result } => {
                if self.selected_job_id.as_deref() != Some(task_id.as_str()) {
                    return;
                }
                self.diff_loading = false;
                match result {
                    Ok(d) => {
                        self.diff_files = d.files;
                        self.diff_patch = d.patch;
                        self.diff_error.clear();
                    }
                    Err(err) => {
                        self.diff_error = err;
                    }
                }
                crate::pages::job_detail::render(self, app);
            }
            UiEvent::ActionFinished {
                task_id,
                kind,
                result,
            } => {
                self.action_busy = false;
                if self.selected_job_id.as_deref() != Some(task_id.as_str()) {
                    return;
                }
                match result {
                    Ok(()) => {
                        self.action_error.clear();
                        if matches!(kind, TaskActionKind::Retry | TaskActionKind::Continue) {
                            app.global::<JobDetailState>().set_retry_note("".into());
                        }
                        if let Some(bus_tx) = self.bus_tx.as_ref() {
                            let _ = bus_tx.send(BusCommand::RefreshAll);
                        }
                    }
                    Err(err) => {
                        self.action_error = err;
                    }
                }
                crate::pages::job_detail::render(self, app);
            }
            UiEvent::MergeFinished { task_id, result } => {
                self.action_busy = false;
                if self.selected_job_id.as_deref() != Some(task_id.as_str()) {
                    return;
                }
                match result {
                    Ok(merge) => {
                        if merge.ok {
                            self.action_error.clear();
                            self.merge_conflict_files.clear();
                            self.force_merge_prompt = false;
                            if let Some(bus_tx) = self.bus_tx.as_ref() {
                                let _ = bus_tx.send(BusCommand::RefreshAll);
                            }
                        } else {
                            let (msg, files) = merge_conflict_summary(&merge, english);
                            self.action_error = msg;
                            self.merge_conflict_files = files;
                            self.force_merge_prompt =
                                merge.reason.as_deref() == Some("dirty_unrelated")
                                    || merge.reason.as_deref() == Some("force_required");
                        }
                    }
                    Err(err) => {
                        if err.contains("--force")
                            || err.to_ascii_lowercase().contains("failed check")
                        {
                            self.force_merge_prompt = true;
                        }
                        self.action_error = err;
                    }
                }
                crate::pages::job_detail::render(self, app);
            }
            UiEvent::TakeoverReady {
                task_id,
                title,
                result,
            } => {
                self.action_busy = false;
                match result {
                    Ok(()) => {
                        self.action_error.clear();
                        match Backend::from_directory(&self.directory) {
                            Ok(client) => {
                                let (agent, plan_id) = self.with_cache(|cache| {
                                    cache
                                        .tasks
                                        .iter()
                                        .find(|t| t.id == task_id)
                                        .map(|t| (t.agent.clone(), Some(t.plan_id.clone())))
                                        .unwrap_or_default()
                                });
                                let tab_id = self.terminal_mgr.open_task_pty_tab(
                                    client,
                                    task_id.clone(),
                                    title,
                                );
                                self.term_tab_meta.insert(
                                    tab_id,
                                    TermTabMeta {
                                        agent,
                                        plan_id,
                                        task_id: Some(task_id),
                                        started_at_ms: current_epoch_ms(),
                                    },
                                );
                                let shell = app.global::<ShellState>();
                                shell.set_active_page("terminal".into());
                                shell.set_show_terminal(true);
                                crate::pages::terminal::sync_ui(self, app);
                            }
                            Err(err) => {
                                self.action_error = format!("{err:#}");
                            }
                        }
                        if let Some(bus_tx) = self.bus_tx.as_ref() {
                            let _ = bus_tx.send(BusCommand::RefreshAll);
                        }
                    }
                    Err(err) => {
                        self.action_error = err;
                    }
                }
                crate::pages::job_detail::render(self, app);
            }
            UiEvent::ReviewMutated { task_id, result } => {
                self.action_busy = false;
                if self.selected_job_id.as_deref() != Some(task_id.as_str()) {
                    return;
                }
                match result {
                    Ok(()) => {
                        self.action_error.clear();
                        crate::pages::job_detail::trigger_detail_fetch(self, app, &task_id);
                    }
                    Err(err) => {
                        self.reviews_error = err;
                        crate::pages::job_detail::render(self, app);
                    }
                }
            }
            UiEvent::CoreReady { result } => {
                self.core_booting = false;
                let pending_close = self.pending_close_on_boot;
                self.pending_close_on_boot = false;
                let shell = app.global::<ShellState>();
                let jobs_ui = app.global::<JobsState>();
                match result {
                    Ok((mode, owned_core, instance_id)) => {
                        self.attachment_mode = mode;
                        self.owned_core = owned_core;
                        self.pinned_instance_id = instance_id;
                        shell.set_core_mode_label(mode.as_label().into());
                        shell.set_offline_notice("".into());
                        jobs_ui.set_list_error("".into());
                        self.start_live_session(app);
                        if pending_close {
                            self.begin_close_probe();
                        }
                    }
                    Err(err) => {
                        self.owned_core = None;
                        if self.explicit_detached {
                            self.attachment_mode = CoreAttachmentMode::Detached;
                            shell.set_core_mode_label("DETACHED".into());
                        }
                        jobs_ui.set_loading(false);
                        shell.set_connection_tone("bad".into());
                        shell.set_connection_label(
                            if english {
                                "Core unavailable"
                            } else {
                                "Lỗi khởi động lõi"
                            }
                            .into(),
                        );
                        jobs_ui.set_list_error(err.clone().into());
                        shell.set_offline_notice(err.clone().into());
                        if pending_close {
                            let decision = evaluate_close_policy(self.attachment_mode, Err(err));
                            self.apply_close_decision(app, decision);
                        }
                    }
                }
            }
            UiEvent::CloseProbeFinished { result } => {
                let decision = evaluate_close_policy(self.attachment_mode, result);
                self.apply_close_decision(app, decision);
            }
            UiEvent::DashboardLoaded {
                generation,
                snapshot,
                stats,
                usage_report,
                observability,
            } => {
                if generation != self.dash_gen {
                    return;
                }
                self.dash_loading = false;
                let mut errs: Vec<String> = Vec::new();
                match snapshot {
                    Ok(snap) => {
                        self.dash_snapshot = Some(snap);
                    }
                    Err(err) => {
                        if !errs.contains(&err) {
                            errs.push(err);
                        }
                    }
                }
                match stats {
                    Ok(s) => {
                        self.stats_cache = Some(s);
                    }
                    Err(err) => {
                        if !is_http_404(&err) && !errs.contains(&err) {
                            errs.push(err);
                        }
                    }
                }
                match usage_report {
                    Ok(r) => {
                        self.dash_usage_report = Some(r);
                    }
                    Err(err) => {
                        if !is_http_404(&err) && !errs.contains(&err) {
                            errs.push(err);
                        }
                    }
                }
                if let Some(obs_res) = observability {
                    match obs_res {
                        Ok(obs) => {
                            self.usage_obs = Some(obs);
                        }
                        Err(err) => {
                            if !is_http_404(&err) && !errs.contains(&err) {
                                errs.push(err);
                            }
                        }
                    }
                }
                self.dash_error = errs.join(" · ");
                crate::pages::settings::render_sidebar_hardware(self, app);
                crate::pages::dashboard::render(self, app);
                crate::pages::agents::render(self, app);
            }
            UiEvent::DashboardCheckStep {
                generation,
                index,
                total,
                current_agent,
                completed_tool,
                snapshot,
                errors,
                finished,
            } => {
                if generation != self.dash_gen {
                    return;
                }
                if let Some((agent, res)) = completed_tool
                    && let Ok(tool) = res
                    && let Some(snap) = self.dash_snapshot.as_mut()
                {
                    if let Some(slot) = snap.tools.iter_mut().find(|t| t.agent == agent) {
                        *slot = tool;
                    } else {
                        snap.tools.push(tool);
                    }
                }
                if let Some(snap) = snapshot {
                    self.dash_snapshot = Some(snap);
                }
                if finished {
                    self.dash_checking_all = false;
                    self.dash_checking_agent = None;
                    self.dash_checking_progress.clear();
                    if errors.is_empty() {
                        self.dash_notice_tone = "ok".into();
                        self.dash_notice = if english {
                            "CLI status check completed."
                        } else {
                            "Đã kiểm tra xong trạng thái Agent CLI."
                        }
                        .into();
                    } else {
                        self.dash_notice_tone = "warn".into();
                        self.dash_notice = errors.join(" · ");
                    }
                } else {
                    self.dash_checking_agent = current_agent;
                    if total > 1 {
                        self.dash_checking_progress =
                            format!("{}/{}", (index + 1).min(total), total);
                    }
                }
                crate::pages::dashboard::render(self, app);
                crate::pages::agents::render(self, app);
            }
            UiEvent::DashboardCatalogLoaded {
                generation,
                agent,
                result,
            } => {
                if generation != self.dash_catalog_gen {
                    return;
                }
                self.dash_catalog_loading = false;
                match result {
                    Ok(list) => {
                        self.dash_catalog.insert(agent, list);
                        self.dash_catalog_error.clear();
                    }
                    Err(err) => {
                        self.dash_catalog_error = err;
                    }
                }
                crate::pages::agents::render(self, app);
            }
            UiEvent::EvalLoaded {
                generation,
                eval,
                prices,
                benches,
            } => {
                if generation != self.eval_gen {
                    return;
                }
                self.eval_loading = false;
                let mut err_msgs: Vec<String> = Vec::new();
                match eval {
                    Ok(data) => self.eval_data = Some(data),
                    Err(err) => err_msgs.push(err),
                }
                match prices {
                    Ok(p) => {
                        self.eval_prices = Some(p);
                        crate::pages::eval::sync_weights(self, app);
                    }
                    Err(err) => err_msgs.push(err),
                }
                match benches {
                    Ok(b) => self.eval_benches = b,
                    Err(err) => err_msgs.push(err),
                }
                self.eval_error = err_msgs.join(" · ");
                crate::pages::eval::render(self, app);
            }
            UiEvent::EvalPricesSaved { result } => {
                self.eval_saving = false;
                match result {
                    Ok((eval, prices, benches)) => {
                        self.eval_data = Some(eval);
                        self.eval_prices = Some(prices);
                        self.eval_benches = benches;
                        self.eval_error.clear();
                        self.eval_save_error.clear();
                        self.eval_save_message = if english {
                            "Saved pricing & ranking configuration."
                        } else {
                            "Đã lưu cấu hình giá & trọng số."
                        }
                        .into();
                        crate::pages::eval::sync_weights(self, app);
                    }
                    Err(err) => {
                        self.eval_save_message.clear();
                        self.eval_save_error = err;
                    }
                }
                crate::pages::eval::render(self, app);
            }
            UiEvent::EvalBenchMutated { clear_form, result } => {
                self.eval_saving = false;
                match result {
                    Ok((eval, prices, benches)) => {
                        self.eval_data = Some(eval);
                        self.eval_prices = Some(prices);
                        self.eval_benches = benches;
                        self.eval_error.clear();
                        self.eval_save_error.clear();
                        self.eval_save_message = if english {
                            "Updated benchmark scores."
                        } else {
                            "Đã cập nhật điểm benchmark."
                        }
                        .into();
                        if clear_form {
                            let eval_ui = app.global::<EvalState>();
                            eval_ui.set_bench_name("".into());
                            eval_ui.set_bench_score("".into());
                            eval_ui.set_bench_url("".into());
                        }
                    }
                    Err(err) => {
                        self.eval_save_message.clear();
                        self.eval_save_error = err;
                    }
                }
                crate::pages::eval::render(self, app);
            }
            UiEvent::UsageLoaded {
                generation,
                report,
                observability,
                stats,
                dashboard,
            } => {
                if generation != self.usage_gen {
                    return;
                }
                self.usage_loading = false;
                let mut err_msgs: Vec<String> = Vec::new();
                match report {
                    Ok(r) => self.usage_report = Some(r),
                    Err(err) => {
                        if !err_msgs.contains(&err) {
                            err_msgs.push(err);
                        }
                    }
                }
                match observability {
                    Ok(o) => self.usage_obs = Some(o),
                    Err(err) => {
                        if !is_http_404(&err) && !err_msgs.contains(&err) {
                            err_msgs.push(err);
                        }
                    }
                }
                match stats {
                    Ok(s) => self.usage_stats = Some(s),
                    Err(err) => {
                        if !is_http_404(&err) && !err_msgs.contains(&err) {
                            err_msgs.push(err);
                        }
                    }
                }
                if let Some(snap) = dashboard {
                    self.dash_snapshot = Some(snap);
                }
                self.usage_error = err_msgs.join(" · ");
                crate::pages::settings::render_sidebar_hardware(self, app);
                crate::pages::usage::render(self, app);
            }
            UiEvent::ObservabilityLoaded { generation, result } => {
                if generation != self.obs_gen {
                    return;
                }
                self.obs_polling = false;
                if let Ok(obs) = result {
                    self.usage_obs = Some(obs);
                    crate::pages::settings::render_sidebar_hardware(self, app);
                    if self.usage_loaded_once {
                        crate::pages::usage::render(self, app);
                    }
                }
            }
            UiEvent::DiagnosticsLoaded {
                generation,
                connections,
                connection_history,
                leader_guide,
            } => {
                if generation != self.connections_gen {
                    return;
                }
                self.connections_loading = false;
                let mut err_msgs: Vec<String> = Vec::new();
                match connections {
                    Ok(c) => {
                        self.connections = c;
                        self.connections_error.clear();
                    }
                    Err(err) => {
                        self.connections_error = err.clone();
                        if !err_msgs.contains(&err) {
                            err_msgs.push(err);
                        }
                    }
                }
                match connection_history {
                    Ok(h) => {
                        self.connection_history = h;
                    }
                    Err(err) => {
                        if !is_http_404(&err) {
                            if self.connections_error.is_empty() {
                                self.connections_error = err.clone();
                            }
                            if !err_msgs.contains(&err) {
                                err_msgs.push(err);
                            }
                        }
                    }
                }
                match leader_guide {
                    Ok(g) => {
                        self.leader_guide = Some(g);
                        self.guide_error.clear();
                    }
                    Err(err) => {
                        self.guide_error = err.clone();
                        if !err_msgs.contains(&err) {
                            err_msgs.push(err);
                        }
                    }
                }
                self.diagnostics_error = err_msgs.join(" · ");
                crate::pages::connections::render(self, app);
            }
            UiEvent::ConnectionHistoryCleared { result } => {
                self.connections_loading = false;
                match result {
                    Ok(entries) => {
                        self.connection_history = entries;
                        self.connections_error.clear();
                    }
                    Err(err) => {
                        self.connections_error = err;
                    }
                }
                crate::pages::connections::render(self, app);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_controller(demo: bool) -> AppController {
        let temp = std::env::temp_dir().join("agent-fleet-slint-app-state-test");
        let _ = std::fs::remove_dir_all(&temp);
        let prefs = PreferencesStore::load_from_dir(&temp);
        let (tx, _rx) = mpsc::channel();
        let ctrl = AppController::new(
            temp.clone(),
            demo,
            false,
            false,
            None,
            prefs,
            Some(true),
            Some(false),
            Some(true),
            false,
            "all".into(),
            tx,
        );
        let _ = std::fs::remove_dir_all(&temp);
        ctrl
    }

    #[test]
    fn controller_initializes_demo_and_accessors() {
        let ctrl = sample_controller(true);
        assert!(ctrl.demo);
        assert_eq!(ctrl.attachment_mode, CoreAttachmentMode::Detached);
        assert!(ctrl.english());
        assert!(ctrl.effective_dark());
        assert!(!ctrl.effective_warm());
        assert!(!ctrl.effective_large());
        assert_eq!(ctrl.effective_motion(), "system");
        assert!(ctrl.dash_loaded_once);
        assert!(ctrl.eval_loaded_once);
        assert!(ctrl.usage_loaded_once);
        assert!(ctrl.diagnostics_loaded_once);
        assert_eq!(ctrl.agents.len(), 5);
        assert!(ctrl.demo_term_state.is_some());
        let expected_now = ctrl.demo_data.as_ref().unwrap().dashboard.generated_at + 30_000;
        assert_eq!(ctrl.effective_now_ms(), expected_now);
        let task_count = ctrl.with_cache(|c| c.tasks.len());
        assert_eq!(task_count, 5);
    }

    #[test]
    fn ordered_runs_for_task_sorts_descending_by_attempt() {
        let ctrl = sample_controller(false);
        let base_run = |id: &str, attempt: u64| Run {
            id: id.into(),
            task_id: "t-1".into(),
            attempt,
            agent: "codex".into(),
            model: None,
            reasoning_effort: None,
            brief: String::new(),
            note: None,
            status: "done".into(),
            pid: None,
            exit_code: Some(0),
            started_at: None,
            ended_at: None,
            duration_ms: None,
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
        };
        {
            let mut guard = ctrl.cache.lock().unwrap();
            guard.runs_by_task.insert(
                "t-1".into(),
                vec![base_run("r-1", 1), base_run("r-3", 3), base_run("r-2", 2)],
            );
        }
        let attempts: Vec<u64> = ctrl.with_cache(|c| {
            ctrl.ordered_runs_for_task(c, "t-1")
                .into_iter()
                .map(|r| r.attempt)
                .collect()
        });
        assert_eq!(attempts, vec![3, 2, 1]);
    }

    #[test]
    fn demo_capture_flags_clear_demo_terminal_and_effective_font_reads_prefs() {
        let mut ctrl = sample_controller(true);
        assert!(ctrl.demo_term_state.is_some());
        assert!(!ctrl.demo_expanded);
        assert!(!ctrl.demo_launcher);
        assert_eq!(ctrl.effective_font(), "system");

        ctrl.set_demo_capture_flags(true, true);
        assert!(ctrl.demo_expanded);
        assert!(ctrl.demo_launcher);
        assert!(ctrl.demo_term_state.is_none());
        assert_eq!(ctrl.demo_term_started_ms, 0);
        assert!(ctrl.term_tab_meta.is_empty());

        let temp = std::env::temp_dir().join(format!("agent-fleet-slint-font-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp);
        let mut prefs = PreferencesStore::load_from_dir(&temp);
        prefs.set_appearance_font("inter").unwrap();
        ctrl.prefs_store = prefs;
        assert_eq!(ctrl.effective_font(), "inter");
        let _ = std::fs::remove_dir_all(&temp);
    }
}
