#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod backend;
mod bus;
mod dsh_bridge;
mod preferences;
use agent_fleet_core::protocol;
mod term_session;
mod terminal;
mod view_model;
#[cfg(windows)]
use agent_fleet_core::win_pty;

use anyhow::{Context, Result};
use backend::Backend;
use bus::{BusCommand, FleetCache};
use preferences::PreferencesStore;
use protocol::{
    AgentInfo, AgentModelList, CreatePlanRequest, CreateTaskRequest, DiffFile, MergeResult,
    MergeTaskRequest, Plan, ReasoningOptions, RetryTaskRequest, Run, Task, TaskDiffResponse,
    TaskReview,
};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::{
    cell::RefCell,
    collections::HashMap,
    path::PathBuf,
    rc::Rc,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};
use terminal::{TerminalManager, TerminalState};
use view_model::{
    DemoData, MetadataRequestTracker, build_demo_data, build_review_input, empty_job_row,
    filter_tasks, merge_conflict_summary, pick_preferred_agent, reconcile_models,
    reconcile_thinking, retry_inherited_params, screen_to_terminal_rows, to_agent_options,
    to_diff_file_rows, to_job_rows, to_plan_options, to_prefs_ui_with_overrides, to_review_rows,
    to_run_options, to_terminal_tab_rows, ws_status_presentation,
};

slint::include_modules!();

#[cfg(windows)]
mod clipboard {
    use anyhow::Result;
    use std::ffi::c_void;
    use std::iter;

    const CF_UNICODETEXT: u32 = 13;
    const GMEM_MOVEABLE: u32 = 0x0002;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn OpenClipboard(hwnd_new_owner: *mut c_void) -> i32;
        fn EmptyClipboard() -> i32;
        fn SetClipboardData(u_format: u32, h_mem: *mut c_void) -> *mut c_void;
        fn CloseClipboard() -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalAlloc(u_flags: u32, dw_bytes: usize) -> *mut c_void;
        fn GlobalLock(h_mem: *mut c_void) -> *mut c_void;
        fn GlobalUnlock(h_mem: *mut c_void) -> i32;
        fn GlobalFree(h_mem: *mut c_void) -> *mut c_void;
    }

    pub fn copy_text(text: &str) -> Result<()> {
        let wide: Vec<u16> = text.encode_utf16().chain(iter::once(0)).collect();
        let bytes = wide.len() * std::mem::size_of::<u16>();
        unsafe {
            anyhow::ensure!(OpenClipboard(std::ptr::null_mut()) != 0, "Không mở được clipboard");
            if EmptyClipboard() == 0 {
                CloseClipboard();
                anyhow::bail!("Không xoá được clipboard");
            }
            let handle = GlobalAlloc(GMEM_MOVEABLE, bytes);
            if handle.is_null() {
                CloseClipboard();
                anyhow::bail!("Không cấp phát được bộ nhớ clipboard");
            }
            let ptr = GlobalLock(handle) as *mut u16;
            if ptr.is_null() {
                GlobalFree(handle);
                CloseClipboard();
                anyhow::bail!("Không khoá được bộ nhớ clipboard");
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
            GlobalUnlock(handle);
            let res = SetClipboardData(CF_UNICODETEXT, handle);
            CloseClipboard();
            if res.is_null() {
                GlobalFree(handle);
                anyhow::bail!("Không ghi được vào clipboard");
            }
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod clipboard {
    pub fn copy_text(_text: &str) -> anyhow::Result<()> {
        anyhow::bail!("OS clipboard chỉ hỗ trợ trên Windows")
    }
}

fn argument(name: &str) -> Option<String> {
    std::env::args().skip_while(|arg| arg != name).nth(1)
}

fn has_flag(name: &str) -> bool {
    std::env::args().any(|arg| arg == name)
}

fn save_snapshot(app: &App, path: &str) -> Result<()> {
    let pixels = app.window().take_snapshot().context("Slint renderer snapshot")?;
    let output: Box<dyn std::io::Write> = if path == "-" {
        Box::new(std::io::stdout())
    } else {
        if let Some(parent) = std::path::Path::new(path).parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).ok();
        }
        Box::new(std::fs::File::create(path).context("Create snapshot output file")?)
    };
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(output), pixels.width(), pixels.height());
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()?
        .write_image_data(pixels.as_bytes())
        .context("Write PNG pixels")?;
    Ok(())
}

#[derive(Clone, Copy, Debug)]
enum TaskActionKind {
    Stop,
    MarkDone,
    Retry,
    Continue,
    Discard,
}

enum UiEvent {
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
}

struct AppController {
    directory: PathBuf,
    demo: bool,
    cache: Arc<Mutex<FleetCache>>,
    demo_data: Option<DemoData>,
    bus_tx: Option<mpsc::Sender<BusCommand>>,
    event_tx: mpsc::Sender<UiEvent>,
    prefs_store: PreferencesStore,
    cli_dark: Option<bool>,
    cli_warm: Option<bool>,
    cli_english: Option<bool>,

    terminal_mgr: TerminalManager,
    demo_term_state: Option<Arc<Mutex<TerminalState>>>,
    last_term_size: (u16, u16),
    term_search_idx: HashMap<u64, usize>,

    agents: Vec<AgentInfo>,
    current_models: Option<AgentModelList>,
    current_reasoning: Option<ReasoningOptions>,
    tracker: MetadataRequestTracker,

    selected_plan_id: Option<String>,
    selected_agent_id: String,
    selected_model_id: Option<String>,
    selected_thinking: Option<String>,
    command_policy: String,

    status_filter: String,
    search_query: String,
    selected_job_id: Option<String>,
    selected_run_idx: usize,
    last_seen_task_sig: Option<(String, String, usize)>,

    diff_files: Vec<DiffFile>,
    diff_patch: String,
    diff_loading: bool,
    diff_error: String,
    reviews: Vec<TaskReview>,
    reviews_loading: bool,
    reviews_error: String,
    action_busy: bool,
    action_error: String,
    merge_conflict_files: String,
    force_merge_prompt: bool,
    save_notice_until: Option<Instant>,
}

impl AppController {
    fn english(&self) -> bool {
        self.cli_english
            .unwrap_or_else(|| self.prefs_store.prefs.language.starts_with('e'))
    }

    fn effective_dark(&self) -> bool {
        self.cli_dark
            .unwrap_or_else(|| self.prefs_store.effective_dark())
    }

    fn effective_warm(&self) -> bool {
        self.cli_warm
            .unwrap_or_else(|| self.prefs_store.prefs.appearance.style == "warm")
    }

    fn effective_large(&self) -> bool {
        self.prefs_store.prefs.appearance.size == "large"
    }

    fn effective_motion(&self) -> String {
        self.prefs_store.prefs.appearance.motion.clone()
    }

    fn sync_appearance(&self, app: &App) {
        let dark = self.effective_dark();
        let warm = self.effective_warm();
        let english = self.english();
        let large = self.effective_large();
        let motion = self.effective_motion();

        app.set_dark(dark);
        app.set_warm(warm);
        app.set_english(english);
        app.set_large_text(large);
        app.set_motion_mode(motion.as_str().into());

        let tokens = app.global::<ThemeTokens>();
        tokens.set_dark(dark);
        tokens.set_warm(warm);
        tokens.set_english(english);
        tokens.set_large_text(large);
        tokens.set_motion_mode(motion.into());

        let notice = self.save_notice_until.is_some_and(|t| Instant::now() < t);
        app.set_save_ok_notice(notice);
        app.set_prefs(to_prefs_ui_with_overrides(
            &self.prefs_store,
            false,
            self.cli_dark,
            self.cli_warm,
            self.cli_english,
        ));
    }

    fn with_cache<R>(&self, f: impl FnOnce(&FleetCache) -> R) -> R {
        if let Some(demo) = self.demo_data.as_ref() {
            f(&demo.cache)
        } else {
            let guard = self.cache.lock().unwrap();
            f(&guard)
        }
    }

    fn ordered_runs_for_task<'a>(&self, cache: &'a FleetCache, task_id: &str) -> Vec<&'a Run> {
        let Some(runs) = cache.runs_by_task.get(task_id) else {
            return Vec::new();
        };
        let mut sorted: Vec<&Run> = runs.iter().collect();
        sorted.sort_by(|a, b| b.attempt.cmp(&a.attempt));
        sorted
    }

    fn sync_metadata_ui(&mut self, app: &App) {
        let english = self.english();
        let agent_opts = to_agent_options(&self.agents, english);
        let agent_idx = pick_preferred_agent(&self.agents, Some(&self.selected_agent_id));
        if let Some(a) = agent_opts.get(agent_idx) {
            self.selected_agent_id = a.id.to_string();
        }
        app.set_agents(ModelRc::new(VecModel::from(agent_opts)));
        app.set_selected_agent_idx(agent_idx as i32);

        let (model_opts, model_idx, resolved_model) = reconcile_models(
            self.current_models.as_ref(),
            self.selected_model_id.as_deref(),
            english,
        );
        self.selected_model_id = resolved_model;
        app.set_models(ModelRc::new(VecModel::from(model_opts)));
        app.set_selected_model_idx(model_idx as i32);

        let (think_opts, think_idx, resolved_think, note) = reconcile_thinking(
            self.current_reasoning.as_ref(),
            self.selected_thinking.as_deref(),
            english,
        );
        self.selected_thinking = resolved_think;
        app.set_thinkings(ModelRc::new(VecModel::from(think_opts)));
        app.set_selected_thinking_idx(think_idx as i32);
        app.set_thinking_note(note.into());
    }

    fn trigger_agent_metadata(&mut self, app: &App, refresh: bool) {
        let agent = self.selected_agent_id.clone();
        let pref_model = self.selected_model_id.clone();
        let pref_think = self.selected_thinking.clone();
        let generation = self.tracker.begin(&agent, pref_model.as_deref());

        if let Some(demo) = self.demo_data.as_ref() {
            self.current_models = demo.models_by_agent.get(&agent).cloned();
            self.current_reasoning = demo.reasoning_by_agent.get(&agent).cloned();
            app.set_models_loading(false);
            app.set_models_error("".into());
            self.sync_metadata_ui(app);
            return;
        }

        app.set_models_loading(true);
        app.set_models_error("".into());
        let dir = self.directory.clone();
        let tx = self.event_tx.clone();
        std::thread::spawn(move || {
            let result = Backend::from_directory(&dir);
            let (models, reasoning) = match result {
                Ok(client) => {
                    let m = client.agent_models(&agent, refresh).map_err(|e| format!("{e:#}"));
                    let r = client
                        .agent_reasoning(&agent, pref_model.as_deref())
                        .map_err(|e| format!("{e:#}"));
                    (m, r)
                }
                Err(e) => {
                    let msg = format!("{e:#}");
                    (Err(msg.clone()), Err(msg))
                }
            };
            let _ = tx.send(UiEvent::ModelsLoaded {
                generation,
                agent,
                preferred_model: pref_model,
                preferred_thinking: pref_think,
                models,
                reasoning,
            });
        });
    }

    fn trigger_reasoning_only(&mut self) {
        let agent = self.selected_agent_id.clone();
        let model = self.selected_model_id.clone();
        let pref_think = self.selected_thinking.clone();
        let generation = self.tracker.begin(&agent, model.as_deref());

        if self.demo {
            return;
        }
        let dir = self.directory.clone();
        let tx = self.event_tx.clone();
        std::thread::spawn(move || {
            let reasoning = Backend::from_directory(&dir)
                .and_then(|c| c.agent_reasoning(&agent, model.as_deref()))
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(UiEvent::ReasoningLoaded {
                generation,
                agent,
                model,
                preferred_thinking: pref_think,
                reasoning,
            });
        });
    }

    fn trigger_detail_fetch(&mut self, app: &App, task_id: &str) {
        if let Some(demo) = self.demo_data.as_ref() {
            self.diff_files = demo.diffs_by_task.get(task_id).cloned().unwrap_or_default();
            self.diff_patch = demo.patches_by_task.get(task_id).cloned().unwrap_or_default();
            self.diff_loading = false;
            self.diff_error.clear();
            self.reviews = demo.reviews_by_task.get(task_id).cloned().unwrap_or_default();
            self.reviews_loading = false;
            self.reviews_error.clear();
            self.render_detail_only(app);
            return;
        }

        self.diff_loading = true;
        self.diff_error.clear();
        self.reviews_loading = true;
        self.reviews_error.clear();
        app.set_diff_loading(true);
        app.set_reviews_loading(true);

        if let Some(bus_tx) = self.bus_tx.as_ref() {
            let latest_run_id = self.with_cache(|cache| {
                let runs = self.ordered_runs_for_task(cache, task_id);
                runs.get(self.selected_run_idx)
                    .or_else(|| runs.first())
                    .map(|r| r.id.clone())
            });
            if let Some(run_id) = latest_run_id {
                let _ = bus_tx.send(BusCommand::CatchUpRun {
                    task_id: task_id.to_string(),
                    run_id,
                });
            }
        }

        let dir = self.directory.clone();
        let tx = self.event_tx.clone();
        let tid = task_id.to_string();
        std::thread::spawn(move || {
            let (diff, reviews) = match Backend::from_directory(&dir) {
                Ok(client) => (
                    client.task_diff(&tid).map_err(|e| format!("{e:#}")),
                    client.task_reviews(&tid).map_err(|e| format!("{e:#}")),
                ),
                Err(e) => {
                    let msg = format!("{e:#}");
                    (Err(msg.clone()), Err(msg))
                }
            };
            let _ = tx.send(UiEvent::DetailLoaded {
                task_id: tid,
                diff,
                reviews,
            });
        });
    }

    fn render_from_cache(&mut self, app: &App) {
        let english = self.english();
        let (
            ws_token,
            conn_label,
            conn_tone,
            instance_id,
            offline_notice,
            list_error,
            plans_snapshot,
            tasks_snapshot,
            active_count,
            selected_sig,
        ) = self.with_cache(|cache| {
            let (ws_tok, label, tone) = ws_status_presentation(&cache.status, english);
            let offline = match &cache.status {
                bus::BusStatus::Offline { reason } => reason.clone(),
                bus::BusStatus::InstanceChanged => label.clone(),
                _ => String::new(),
            };
            let active_count = cache
                .tasks
                .iter()
                .filter(|t| matches!(t.status.as_str(), "queued" | "running" | "taken_over"))
                .count();
            let list_err = cache.last_refresh_error.clone().unwrap_or_default();
            let sig = self.selected_job_id.as_deref().and_then(|id| {
                cache.tasks.iter().find(|t| t.id == id).map(|t| {
                    let run_count = cache.runs_by_task.get(id).map_or(0, Vec::len);
                    (t.id.clone(), t.status.clone(), run_count)
                })
            });
            (
                ws_tok,
                label,
                tone,
                cache.instance_id.clone().unwrap_or_else(|| "—".into()),
                offline,
                list_err,
                cache.plans.clone(),
                cache.tasks.clone(),
                active_count,
                sig,
            )
        });

        app.set_loading(false);
        app.set_ws_status(ws_token.into());
        app.set_connection_label(conn_label.into());
        app.set_connection_tone(conn_tone.into());
        app.set_instance_id(instance_id.into());
        app.set_offline_notice(offline_notice.into());
        app.set_list_error(list_error.into());
        app.set_active_jobs_count(active_count as i32);

        if self.demo {
            app.set_server_url("demo://localhost".into());
        } else if let Ok(client) = Backend::from_directory(&self.directory) {
            app.set_server_url(client.base.into());
        }

        // Reconcile selected plan ID with actual server plan list.
        if plans_snapshot.is_empty() {
            self.selected_plan_id = None;
            app.set_selected_plan_idx(-1);
        } else {
            let found_idx = self
                .selected_plan_id
                .as_deref()
                .and_then(|pid| plans_snapshot.iter().position(|p| p.id == pid));
            let idx = found_idx.unwrap_or(0);
            self.selected_plan_id = Some(plans_snapshot[idx].id.clone());
            app.set_selected_plan_idx(idx as i32);
            if app.get_term_plan_idx() < 0 {
                app.set_term_plan_idx(idx as i32);
            }
        }
        app.set_plans(ModelRc::new(VecModel::from(to_plan_options(&plans_snapshot))));

        // Filter & build job rows.
        let job_rows = self.with_cache(|cache| {
            let filtered = filter_tasks(
                &tasks_snapshot,
                self.selected_plan_id.as_deref(),
                &self.status_filter,
                &self.search_query,
            );
            to_job_rows(cache, &filtered, english)
        });

        let prev_sel = self.selected_job_id.clone();
        let next_idx = self
            .selected_job_id
            .as_deref()
            .and_then(|id| job_rows.iter().position(|r| r.id.as_str() == id))
            .or_else(|| if job_rows.is_empty() { None } else { Some(0) });

        match next_idx {
            Some(idx) => {
                let id = job_rows[idx].id.to_string();
                self.selected_job_id = Some(id.clone());
                app.set_selected_job_idx(idx as i32);
                app.set_selected_job_id(id.clone().into());
                app.set_has_selection(true);
                app.set_selected_job(job_rows[idx].clone());
            }
            None => {
                self.selected_job_id = None;
                app.set_selected_job_idx(-1);
                app.set_selected_job_id("".into());
                app.set_has_selection(false);
                app.set_selected_job(empty_job_row());
            }
        }
        app.set_jobs(ModelRc::new(VecModel::from(job_rows)));

        // Auto-fetch diff/reviews/logs when selection changed OR a run finished/changed state.
        let selection_changed = prev_sel != self.selected_job_id;
        let state_changed = selected_sig != self.last_seen_task_sig;
        self.last_seen_task_sig = selected_sig;
        if selection_changed {
            self.selected_run_idx = 0;
            self.action_error.clear();
            self.merge_conflict_files.clear();
            self.force_merge_prompt = false;
        }
        if (selection_changed || state_changed)
            && let Some(tid) = self.selected_job_id.clone()
        {
            self.trigger_detail_fetch(app, &tid);
        }

        // Update runs & logs for selected task.
        self.render_detail_only(app);
    }

    fn render_detail_only(&mut self, app: &App) {
        let english = self.english();
        let Some(tid) = self.selected_job_id.clone() else {
            app.set_runs(ModelRc::new(VecModel::from(Vec::new())));
            app.set_logs_text("".into());
            app.set_diff_files(ModelRc::new(VecModel::from(Vec::new())));
            app.set_diff_patch("".into());
            app.set_reviews(ModelRc::new(VecModel::from(Vec::new())));
            return;
        };

        let (run_opts, logs_text) = self.with_cache(|cache| {
            let runs_vec = cache
                .runs_by_task
                .get(&tid)
                .map(|v| v.as_slice())
                .unwrap_or(&[]);
            let usage_rows = cache
                .usage_rows_by_task
                .get(&tid)
                .map(|v| v.as_slice());
            let run_opts = to_run_options(runs_vec, usage_rows, english);
            let ordered = self.ordered_runs_for_task(cache, &tid);
            let chosen_run = ordered.get(self.selected_run_idx).or_else(|| ordered.first());
            let logs = match chosen_run {
                Some(run) => cache
                    .logs_by_run
                    .get(&run.id)
                    .map(|buf| {
                        let s = buf.formatted();
                        if s.is_empty() {
                            if english {
                                "No log lines recorded yet."
                            } else {
                                "Chưa có dòng nhật ký nào."
                            }
                            .into()
                        } else {
                            s
                        }
                    })
                    .unwrap_or_else(|| {
                        if let Some(msg) = run.final_message.as_deref().filter(|m| !m.trim().is_empty()) {
                            msg.trim().to_string()
                        } else if !run.brief.trim().is_empty() {
                            format!("[brief] {}", run.brief)
                        } else {
                            String::new()
                        }
                    }),
                None => String::new(),
            };
            (run_opts, logs)
        });

        let clamped_idx = if run_opts.is_empty() {
            0
        } else {
            self.selected_run_idx.min(run_opts.len() - 1)
        };
        self.selected_run_idx = clamped_idx;
        app.set_runs(ModelRc::new(VecModel::from(run_opts)));
        app.set_selected_run_idx(clamped_idx as i32);
        app.set_logs_text(logs_text.into());
        app.set_logs_loading(false);

        app.set_diff_files(ModelRc::new(VecModel::from(to_diff_file_rows(
            &self.diff_files,
            english,
        ))));
        app.set_diff_patch(self.diff_patch.as_str().into());
        app.set_diff_loading(self.diff_loading);
        app.set_diff_error(self.diff_error.as_str().into());

        app.set_reviews(ModelRc::new(VecModel::from(to_review_rows(&self.reviews))));
        app.set_reviews_loading(self.reviews_loading);
        app.set_reviews_error(self.reviews_error.as_str().into());

        app.set_action_busy(self.action_busy);
        app.set_action_error(self.action_error.as_str().into());
        app.set_merge_conflict_files(self.merge_conflict_files.as_str().into());
        app.set_force_merge_prompt(self.force_merge_prompt);
    }

    fn sync_terminal_ui(&mut self, app: &App) {
        let tabs = self.terminal_mgr.tab_snapshots();
        if !tabs.is_empty() {
            let tab_rows = to_terminal_tab_rows(&tabs);
            app.set_terminal_tab_count(tab_rows.len() as i32);
            app.set_term_tabs(ModelRc::new(VecModel::from(tab_rows)));
            app.set_term_has_active_tab(self.terminal_mgr.active_tab_id().is_some());

            let size = (
                app.get_columns().clamp(10, 300) as u16,
                app.get_rows().clamp(3, 100) as u16,
            );
            if let Some(state_arc) = self.terminal_mgr.active_state() {
                let parser_size = state_arc.lock().unwrap().screen().size();
                if size != self.last_term_size
                    || parser_size.0.get() != size.1
                    || parser_size.1.get() != size.0
                {
                    self.last_term_size = size;
                    self.terminal_mgr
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

        if let Some(demo_arc) = self.demo_term_state.as_ref() {
            let demo_tabs = vec![crate::TerminalTabRow {
                tab_id: 1,
                title: "codex · demo".into(),
                status: if self.english() {
                    "Demo PTY"
                } else {
                    "Terminal minh họa"
                }
                .into(),
                active: true,
                is_takeover: false,
                task_id: "".into(),
                agent: "codex".into(),
            }];
            app.set_terminal_tab_count(1);
            app.set_term_tabs(ModelRc::new(VecModel::from(demo_tabs)));
            app.set_term_has_active_tab(true);
            let size = (
                app.get_columns().clamp(10, 300) as u16,
                app.get_rows().clamp(3, 100) as u16,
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

        app.set_terminal_tab_count(0);
        app.set_term_tabs(ModelRc::new(VecModel::from(Vec::new())));
        app.set_term_has_active_tab(false);
        app.set_terminal_active(false);
        app.set_terminal_status(
            if self.english() {
                "No session open"
            } else {
                "Chưa mở phiên"
            }
            .into(),
        );
    }

    fn apply_ui_event(&mut self, app: &App, event: UiEvent) {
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
                    self.sync_metadata_ui(app);
                    self.trigger_agent_metadata(app, false);
                }
                Err(err) => {
                    app.set_models_error(err.into());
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
                app.set_models_loading(false);
                match models {
                    Ok(list) => {
                        self.current_models = Some(list);
                        app.set_models_error("".into());
                    }
                    Err(err) => {
                        self.current_models = None;
                        app.set_models_error(err.into());
                    }
                }
                if let Ok(r) = reasoning {
                    self.current_reasoning = Some(r);
                } else {
                    self.current_reasoning = None;
                }
                self.selected_model_id = preferred_model;
                self.selected_thinking = preferred_thinking;
                self.sync_metadata_ui(app);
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
                self.sync_metadata_ui(app);
            }
            UiEvent::PlanCreated { result } => {
                app.set_plan_submitting(false);
                match result {
                    Ok(plan) => {
                        app.set_plan_error("".into());
                        app.set_create_plan_open(false);
                        app.set_draft_plan_name("".into());
                        app.set_draft_repo_path("".into());
                        app.set_draft_base_branch("main".into());
                        self.selected_plan_id = Some(plan.id.clone());
                        let _ = self.prefs_store.set_selected_plan(Some(plan.id));
                        self.sync_appearance(app);
                        if let Some(bus_tx) = self.bus_tx.as_ref() {
                            let _ = bus_tx.send(BusCommand::RefreshAll);
                        }
                    }
                    Err(err) => {
                        // Keep drafts intact on validation/server error so user edits without retyping.
                        app.set_plan_error(err.into());
                    }
                }
            }
            UiEvent::TaskSubmitted { result } => {
                app.set_compose_submitting(false);
                match result {
                    Ok(task) => {
                        app.set_compose_error("".into());
                        app.set_compose_title("".into());
                        app.set_compose_brief("".into());
                        app.set_compose_check_cmd("".into());
                        app.set_composer_expanded(false);
                        self.selected_job_id = Some(task.id);
                        if let Some(bus_tx) = self.bus_tx.as_ref() {
                            let _ = bus_tx.send(BusCommand::RefreshAll);
                        }
                    }
                    Err(err) => {
                        app.set_compose_error(err.into());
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
                self.render_detail_only(app);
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
                self.render_detail_only(app);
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
                            app.set_retry_note("".into());
                        }
                        if let Some(bus_tx) = self.bus_tx.as_ref() {
                            let _ = bus_tx.send(BusCommand::RefreshAll);
                        }
                    }
                    Err(err) => {
                        self.action_error = err;
                    }
                }
                self.render_detail_only(app);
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
                            self.force_merge_prompt = merge.reason.as_deref() == Some("dirty_unrelated")
                                || merge.reason.as_deref() == Some("force_required");
                        }
                    }
                    Err(err) => {
                        if err.contains("--force") || err.to_ascii_lowercase().contains("failed check") {
                            self.force_merge_prompt = true;
                        }
                        self.action_error = err;
                    }
                }
                self.render_detail_only(app);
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
                                self.terminal_mgr.open_task_pty_tab(client, task_id, title);
                                app.set_active_page("terminal".into());
                                app.set_show_terminal(true);
                                self.sync_terminal_ui(app);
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
                self.render_detail_only(app);
            }
            UiEvent::ReviewMutated { task_id, result } => {
                self.action_busy = false;
                if self.selected_job_id.as_deref() != Some(task_id.as_str()) {
                    return;
                }
                match result {
                    Ok(()) => {
                        self.action_error.clear();
                        self.trigger_detail_fetch(app, &task_id);
                    }
                    Err(err) => {
                        self.reviews_error = err;
                        self.render_detail_only(app);
                    }
                }
            }
        }
    }
}

fn render_terminal_state(app: &App, state: &TerminalState) {
    let screen = state.screen();
    app.set_terminal_rows(screen_to_terminal_rows(screen));
    let (r, c) = screen.cursor_position();
    app.set_cursor_row(r.into());
    app.set_cursor_col(c.into());
    app.set_cursor_visible(!screen.hide_cursor() && screen.scrollback() == 0);
    app.set_terminal_status(state.status.as_str().into());
    app.set_search_status(state.search_status.as_str().into());
    app.set_terminal_active(state.active);
}

fn jump_search_hit(state: &mut TerminalState, idx_slot: &mut usize, step: isize, english: bool) {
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

fn spawn_task_action(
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

fn st_has_demo_create_plan(
    ctrl: &Rc<RefCell<AppController>>,
    app: &App,
    name: String,
    repo_path: String,
    base_branch: String,
) -> bool {
    let created = {
        let mut st = ctrl.borrow_mut();
        let Some(demo) = st.demo_data.as_mut() else {
            return false;
        };
        let p = Plan {
            id: format!("plan-demo-{}", demo.cache.plans.len() + 1),
            name,
            slug: "demo-plan".into(),
            repo_path,
            base_branch: if base_branch.is_empty() { "main".into() } else { base_branch },
            created_at: 1_794_701_000_000,
            deps_mode: Some("none".into()),
        };
        demo.cache.plans.push(p.clone());
        p
    };
    let mut st = ctrl.borrow_mut();
    st.apply_ui_event(app, UiEvent::PlanCreated { result: Ok(created) });
    st.render_from_cache(app);
    true
}

fn main() -> Result<()> {
    let demo = has_flag("--demo");
    let directory = argument("--data-dir")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("FLEET_DATA_DIR").map(PathBuf::from))
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default())
                .join("AgentFleetDesktop")
        });

    if has_flag("--smoke") {
        let client = Backend::from_directory(&directory)?;
        let tasks = client.tasks()?;
        let logs = tasks.first().map(|t| client.logs(&t.id)).transpose()?;
        println!(
            "SMOKE OK: {} jobs; selected log {} bytes",
            tasks.len(),
            logs.as_ref().map_or(0, String::len)
        );
        return Ok(());
    }

    if has_flag("--fixture-terminal-smoke") {
        let client = Backend::from_directory(&directory)?;
        let state = Arc::new(Mutex::new(TerminalState::new()));
        state.lock().unwrap().active = true;
        let tx = terminal::start(client, "codex".into(), state.clone());
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut sent = false;
        loop {
            let s = state.lock().unwrap();
            let text = s.screen().contents();
            if !s.active {
                anyhow::bail!("Terminal fixture stopped: {}", s.status);
            }
            if text.contains("SLINT_READY") && !sent {
                drop(s);
                tx.send(terminal::Command::Resize(100, 30))?;
                tx.send(terminal::Command::Input("SLINT_INPUT\r".into()))?;
                sent = true;
                std::thread::sleep(Duration::from_millis(30));
                continue;
            } else if sent
                && text.contains("ECHO:SLINT_INPUT")
                && s.screen().size().0.get() == 30
                && s.screen().size().1.get() == 100
            {
                assert!(text.contains("Tiếng Việt"));
                drop(s);
                break;
            }
            if Instant::now() > deadline {
                let contents_tail: String = text.chars().rev().take(120).collect::<String>().chars().rev().collect();
                let sz = s.screen().size();
                let diag = format!(
                    "Terminal fixture timeout (sent={sent}, status={}, size={}x{}, tail={contents_tail:?})",
                    s.status, sz.1.get(), sz.0.get()
                );
                drop(s);
                let _ = tx.send(terminal::Command::Stop);
                anyhow::bail!(diag);
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        tx.send(terminal::Command::Stop)?;
        while state.lock().unwrap().active && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(30));
        }
        anyhow::ensure!(!state.lock().unwrap().active, "Terminal cleanup timeout");
        println!("TERMINAL SMOKE OK: ANSI, UTF-8, input, resize, session cleanup");
        return Ok(());
    }

    if has_flag("--local-pty-smoke") {
        #[cfg(windows)]
        {
            println!("{}", win_pty::run_local_pty_smoke()?);
            return Ok(());
        }
        #[cfg(not(windows))]
        {
            anyhow::bail!("--local-pty-smoke is only supported on Windows");
        }
    }

    let app = App::new()?;
    let width = argument("--width").and_then(|s| s.parse::<u32>().ok()).unwrap_or(1360);
    let height = argument("--height").and_then(|s| s.parse::<u32>().ok()).unwrap_or(860);
    app.window().set_size(slint::PhysicalSize::new(width, height));
    app.global::<ThemeTokens>().set_viewport_width(width as f32);

    let prefs_store = PreferencesStore::load_from_dir(&directory);
    let cli_dark = if has_flag("--dark") {
        Some(true)
    } else if has_flag("--light") {
        Some(false)
    } else {
        None
    };
    let cli_warm = match argument("--style").as_deref() {
        Some("warm") => Some(true),
        Some("plain") => Some(false),
        _ => None,
    };
    let cli_english = match argument("--lang").as_deref() {
        Some("en") => Some(true),
        Some("vi") => Some(false),
        _ => None,
    };

    let (event_tx, event_rx) = mpsc::channel::<UiEvent>();
    let demo_data = if demo { Some(build_demo_data()) } else { None };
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
            "\x1b[32mAgent Fleet\x1b[0m  ·  Rust + Slint 0.2.0\r\n\r\n\
             \x1b[1mTerminal ANSI native (đa tab · cuộn · tìm kiếm)\x1b[0m\r\n\
             Tiếng Việt: công việc, nhật ký, đánh giá.\r\n\r\n\
             \x1b[31m● lỗi\x1b[0m   \x1b[33m● đang chạy\x1b[0m   \x1b[36m● kết nối\x1b[0m\r\n\r\n> "
                .as_bytes(),
        );
        Some(Arc::new(Mutex::new(s)))
    } else {
        None
    };

    let cache = Arc::new(Mutex::new(FleetCache::default()));
    let bus_tx = if demo {
        None
    } else {
        Some(bus::spawn_bus_worker(directory.clone(), cache.clone()))
    };

    let selected_plan_id = prefs_store.prefs.selected_plan_id.clone();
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

    let ctrl = Rc::new(RefCell::new(AppController {
        directory: directory.clone(),
        demo,
        cache,
        demo_data,
        bus_tx,
        event_tx,
        prefs_store,
        cli_dark,
        cli_warm,
        cli_english,
        terminal_mgr: TerminalManager::new(),
        demo_term_state,
        last_term_size: (0, 0),
        term_search_idx: HashMap::new(),
        agents: initial_agents,
        current_models: None,
        current_reasoning: None,
        tracker: MetadataRequestTracker::default(),
        selected_plan_id,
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
    }));

    app.set_data_dir(directory.to_string_lossy().as_ref().into());
    {
        let mut c = ctrl.borrow_mut();
        c.sync_appearance(&app);
        c.sync_metadata_ui(&app);
        c.render_from_cache(&app);
        c.sync_terminal_ui(&app);
        if c.demo {
            c.trigger_agent_metadata(&app, false);
        }
    }

    if !demo {
        let dir = directory.clone();
        let tx = ctrl.borrow().event_tx.clone();
        std::thread::spawn(move || {
            let result = Backend::from_directory(&dir)
                .and_then(|client| client.agents())
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(UiEvent::AgentsLoaded { result });
        });
    }

    // ------------------------------------------------------------- Page & Theme callbacks
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_switch_page(move |page| {
            let Some(app) = weak.upgrade() else { return; };
            app.set_active_page(page.clone());
            app.set_show_terminal(page.as_str() == "terminal");
            if page.as_str() == "terminal" {
                c.borrow_mut().sync_terminal_ui(&app);
            }
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_toggle_quick_theme(move || {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let next = if st.effective_dark() { "light" } else { "dark" };
            st.cli_dark = None;
            let _ = st.prefs_store.set_theme(next);
            st.save_notice_until = Some(Instant::now() + Duration::from_millis(2500));
            st.sync_appearance(&app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_toggle_quick_language(move || {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let next = if st.english() { "vi" } else { "en" };
            st.cli_english = None;
            let _ = st.prefs_store.set_language(next);
            st.save_notice_until = Some(Instant::now() + Duration::from_millis(2500));
            st.sync_appearance(&app);
            st.sync_metadata_ui(&app);
            st.render_from_cache(&app);
            st.sync_terminal_ui(&app);
        });
    }

    // ------------------------------------------------------------- JobsPanel callbacks
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_select_plan(move |idx| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let pid = st.with_cache(|cache| {
                cache.plans.get(idx as usize).map(|p| p.id.clone())
            });
            st.selected_plan_id = pid.clone();
            st.selected_job_id = None;
            let _ = st.prefs_store.set_selected_plan(pid);
            st.sync_appearance(&app);
            st.render_from_cache(&app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_create_plan(move |name, repo_path, base_branch| {
            let Some(app) = weak.upgrade() else { return; };
            let name_trim = name.trim().to_string();
            let repo_trim = repo_path.trim().to_string();
            let branch_trim = base_branch.trim().to_string();
            let english = c.borrow().english();
            if name_trim.is_empty() || repo_trim.is_empty() {
                app.set_plan_error(
                    if english {
                        "Plan name and repo path are required."
                    } else {
                        "Cần nhập tên đợt và đường dẫn repo."
                    }
                    .into(),
                );
                return;
            }
            if st_has_demo_create_plan(&c, &app, name_trim.clone(), repo_trim.clone(), branch_trim.clone()) {
                return;
            }
            app.set_plan_error("".into());
            app.set_plan_submitting(true);
            let dir = c.borrow().directory.clone();
            let tx = c.borrow().event_tx.clone();
            let req = CreatePlanRequest {
                name: name_trim,
                repo_path: repo_trim,
                base_branch: if branch_trim.is_empty() { None } else { Some(branch_trim) },
                deps_mode: None,
            };
            std::thread::spawn(move || {
                let result = Backend::from_directory(&dir)
                    .and_then(|client| client.create_plan(&req))
                    .map_err(|e| format!("{e:#}"));
                let _ = tx.send(UiEvent::PlanCreated { result });
            });
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_select_agent(move |idx| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let opts = to_agent_options(&st.agents, st.english());
            let Some(chosen) = opts.get(idx as usize) else { return; };
            st.selected_agent_id = chosen.id.to_string();
            st.selected_model_id = None;
            st.selected_thinking = None;
            let agent_copy = Some(st.selected_agent_id.clone());
            let _ = st.prefs_store.set_composer_defaults(agent_copy, None, None);
            st.sync_appearance(&app);
            st.trigger_agent_metadata(&app, false);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_select_model(move |idx| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let (models, _, _) = reconcile_models(
                st.current_models.as_ref(),
                st.selected_model_id.as_deref(),
                st.english(),
            );
            let chosen = models
                .get(idx as usize)
                .map(|m| m.id.to_string())
                .filter(|s| !s.is_empty());
            st.selected_model_id = chosen.clone();
            let agent_copy = Some(st.selected_agent_id.clone());
            let think_copy = st.selected_thinking.clone();
            let _ = st.prefs_store.set_composer_defaults(agent_copy, chosen, think_copy);
            st.sync_appearance(&app);
            st.trigger_reasoning_only();
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_refresh_models(move || {
            let Some(app) = weak.upgrade() else { return; };
            c.borrow_mut().trigger_agent_metadata(&app, true);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_select_thinking(move |idx| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let (options, _, _, _) = reconcile_thinking(
                st.current_reasoning.as_ref(),
                st.selected_thinking.as_deref(),
                st.english(),
            );
            let chosen = options
                .get(idx as usize)
                .map(|t| t.value.to_string())
                .filter(|s| !s.is_empty());
            st.selected_thinking = chosen.clone();
            let agent_copy = Some(st.selected_agent_id.clone());
            let model_copy = st.selected_model_id.clone();
            let _ = st.prefs_store.set_composer_defaults(agent_copy, model_copy, chosen);
            st.sync_appearance(&app);
        });
    }
    {
        let c = ctrl.clone();
        app.on_select_policy(move |policy| {
            c.borrow_mut().command_policy = policy.into();
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_submit_task(move |title, brief, check_cmd| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let english = st.english();
            let Some(plan_id) = st.selected_plan_id.clone() else {
                app.set_compose_error(
                    if english {
                        "Select or create a plan first."
                    } else {
                        "Hãy chọn hoặc tạo đợt trước khi giao việc."
                    }
                    .into(),
                );
                return;
            };
            let title_s = title.trim().to_string();
            let brief_s = brief.trim().to_string();
            if title_s.is_empty() || brief_s.is_empty() {
                app.set_compose_error(
                    if english {
                        "Title and brief are required."
                    } else {
                        "Cần nhập tiêu đề và mô tả công việc."
                    }
                    .into(),
                );
                return;
            }
            if st.demo {
                let new_task = Task {
                    id: format!("t-demo{:02}", st.with_cache(|cache| cache.tasks.len() + 1)),
                    plan_id,
                    title: title_s,
                    agent: st.selected_agent_id.clone(),
                    status: "queued".into(),
                    branch: "fleet/demo/new".into(),
                    worktree_path: "".into(),
                    check_cmd: Some(check_cmd.trim().to_string()).filter(|s| !s.is_empty()),
                    created_at: 1_794_701_000_000,
                    finished_at: None,
                    files_snapshot: None,
                    files_snapshot_at: None,
                    deps_mode: None,
                    timeout_min: None,
                    actual_branch: None,
                };
                if let Some(d) = st.demo_data.as_mut() {
                    d.cache.tasks.push(new_task.clone());
                }
                st.apply_ui_event(&app, UiEvent::TaskSubmitted { result: Ok(new_task) });
                st.render_from_cache(&app);
                return;
            }
            app.set_compose_error("".into());
            app.set_compose_submitting(true);
            let req = CreateTaskRequest {
                plan_id,
                agent: st.selected_agent_id.clone(),
                title: title_s,
                brief: brief_s,
                check_cmd: Some(check_cmd.trim().to_string()).filter(|s| !s.is_empty()),
                model: st.selected_model_id.clone(),
                reasoning_effort: st.selected_thinking.clone().map(Some),
                deps_mode: None,
                timeout_min: None,
                retry_on_quota: None,
                command_policy: Some(st.command_policy.clone()),
                allowed_commands: None,
                allowed_read_dirs: None,
            };
            let dir = st.directory.clone();
            let tx = st.event_tx.clone();
            std::thread::spawn(move || {
                let result = Backend::from_directory(&dir)
                    .and_then(|client| client.create_task(&req))
                    .map_err(|e| format!("{e:#}"));
                let _ = tx.send(UiEvent::TaskSubmitted { result });
            });
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_search_changed(move |query| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            st.search_query = query.into();
            st.render_from_cache(&app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_filter_changed(move |filter| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            st.status_filter = filter.into();
            st.render_from_cache(&app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_refresh_jobs(move || {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            if let Some(bus_tx) = st.bus_tx.as_ref() {
                let _ = bus_tx.send(BusCommand::RefreshAll);
            }
            if let Some(tid) = st.selected_job_id.clone() {
                st.trigger_detail_fetch(&app, &tid);
            }
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_select_job(move |id| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            st.selected_job_id = Some(id.to_string());
            st.selected_run_idx = 0;
            st.render_from_cache(&app);
        });
    }

    // ------------------------------------------------------------- JobDetail callbacks
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_select_run(move |idx| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            st.selected_run_idx = idx.max(0) as usize;
            if let (Some(bus_tx), Some(tid)) = (st.bus_tx.as_ref(), st.selected_job_id.as_deref()) {
                let run_id = st.with_cache(|cache| {
                    st.ordered_runs_for_task(cache, tid)
                        .get(st.selected_run_idx)
                        .map(|r| r.id.clone())
                });
                if let Some(rid) = run_id {
                    let _ = bus_tx.send(BusCommand::CatchUpRun {
                        task_id: tid.to_string(),
                        run_id: rid,
                    });
                }
            }
            st.render_detail_only(&app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_reload_logs(move || {
            let Some(_app) = weak.upgrade() else { return; };
            let st = c.borrow();
            if let (Some(bus_tx), Some(tid)) = (st.bus_tx.as_ref(), st.selected_job_id.as_deref()) {
                let run_id = st.with_cache(|cache| {
                    let runs = st.ordered_runs_for_task(cache, tid);
                    runs.get(st.selected_run_idx)
                        .or_else(|| runs.first())
                        .map(|r| r.id.clone())
                });
                if let Some(rid) = run_id {
                    let _ = bus_tx.send(BusCommand::CatchUpRun {
                        task_id: tid.to_string(),
                        run_id: rid,
                    });
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_reload_diff(move || {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let Some(tid) = st.selected_job_id.clone() else { return; };
            if st.demo {
                st.trigger_detail_fetch(&app, &tid);
                return;
            }
            st.diff_loading = true;
            st.diff_error.clear();
            app.set_diff_loading(true);
            let dir = st.directory.clone();
            let tx = st.event_tx.clone();
            std::thread::spawn(move || {
                let result = Backend::from_directory(&dir)
                    .and_then(|c| c.task_diff(&tid))
                    .map_err(|e| format!("{e:#}"));
                let _ = tx.send(UiEvent::DiffLoaded { task_id: tid, result });
            });
        });
    }
    {
        let _c = ctrl.clone();
        app.on_select_detail_tab(move |_tab| {});
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_stop_job(move || {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let Some(tid) = st.selected_job_id.clone() else { return; };
            if st.demo {
                if let Some(d) = st.demo_data.as_mut() {
                    if let Some(t) = d.cache.tasks.iter_mut().find(|t| t.id == tid) {
                        t.status = "interrupted".into();
                    }
                }
                st.render_from_cache(&app);
                return;
            }
            st.action_busy = true;
            st.action_error.clear();
            app.set_action_busy(true);
            spawn_task_action(
                st.directory.clone(),
                st.event_tx.clone(),
                tid,
                TaskActionKind::Stop,
                None,
            );
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_takeover_job(move || {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let Some(tid) = st.selected_job_id.clone() else { return; };
            let (title, status) = st.with_cache(|cache| {
                cache
                    .tasks
                    .iter()
                    .find(|t| t.id == tid)
                    .map(|t| (t.title.clone(), t.status.clone()))
                    .unwrap_or_else(|| (tid.clone(), String::new()))
            });
            if st.demo {
                app.set_active_page("terminal".into());
                app.set_show_terminal(true);
                st.sync_terminal_ui(&app);
                return;
            }
            st.action_busy = true;
            st.action_error.clear();
            app.set_action_busy(true);
            let dir = st.directory.clone();
            let tx = st.event_tx.clone();
            std::thread::spawn(move || {
                // Tasks already in `taken_over` already own a live PTY; only POST /takeover from `running`.
                let result = Backend::from_directory(&dir)
                    .and_then(|c| {
                        if status == "taken_over" {
                            Ok(())
                        } else {
                            c.takeover_task(&tid)
                        }
                    })
                    .map_err(|e| format!("{e:#}"));
                let _ = tx.send(UiEvent::TakeoverReady {
                    task_id: tid,
                    title,
                    result,
                });
            });
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_mark_done_job(move || {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let Some(tid) = st.selected_job_id.clone() else { return; };
            if st.demo {
                if let Some(d) = st.demo_data.as_mut() {
                    if let Some(t) = d.cache.tasks.iter_mut().find(|t| t.id == tid) {
                        t.status = "done".into();
                    }
                }
                st.render_from_cache(&app);
                return;
            }
            st.action_busy = true;
            st.action_error.clear();
            app.set_action_busy(true);
            spawn_task_action(
                st.directory.clone(),
                st.event_tx.clone(),
                tid,
                TaskActionKind::MarkDone,
                None,
            );
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_retry_job(move |note, is_continue| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let Some(tid) = st.selected_job_id.clone() else { return; };
            let (model, reasoning_effort) = st.with_cache(|cache| {
                let runs = st.ordered_runs_for_task(cache, &tid);
                let chosen = runs.get(st.selected_run_idx).copied().or_else(|| runs.first().copied());
                retry_inherited_params(chosen)
            });
            if st.demo {
                if let Some(d) = st.demo_data.as_mut() {
                    if let Some(t) = d.cache.tasks.iter_mut().find(|t| t.id == tid) {
                        t.status = "running".into();
                    }
                }
                app.set_retry_note("".into());
                st.render_from_cache(&app);
                return;
            }
            st.action_busy = true;
            st.action_error.clear();
            app.set_action_busy(true);
            let req = RetryTaskRequest {
                agent: None,
                note: note.trim().to_string(),
                model,
                reasoning_effort,
                resume_session: if is_continue { Some(true) } else { None },
                timeout_min: None,
                retry_on_quota: None,
                command_policy: None,
                allowed_commands: None,
                allowed_read_dirs: None,
            };
            spawn_task_action(
                st.directory.clone(),
                st.event_tx.clone(),
                tid,
                if is_continue {
                    TaskActionKind::Continue
                } else {
                    TaskActionKind::Retry
                },
                Some(req),
            );
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_merge_job(move |force| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let Some(tid) = st.selected_job_id.clone() else { return; };
            if st.demo {
                if let Some(d) = st.demo_data.as_mut() {
                    if let Some(t) = d.cache.tasks.iter_mut().find(|t| t.id == tid) {
                        t.status = "merged".into();
                    }
                }
                st.force_merge_prompt = false;
                st.render_from_cache(&app);
                return;
            }
            st.action_busy = true;
            st.action_error.clear();
            st.merge_conflict_files.clear();
            app.set_action_busy(true);
            let req = MergeTaskRequest {
                force: if force { Some(true) } else { None },
                allow_dirty_unrelated: None,
            };
            let dir = st.directory.clone();
            let tx = st.event_tx.clone();
            std::thread::spawn(move || {
                let result = Backend::from_directory(&dir)
                    .and_then(|c| c.merge_task(&tid, &req))
                    .map_err(|e| format!("{e:#}"));
                let _ = tx.send(UiEvent::MergeFinished {
                    task_id: tid,
                    result,
                });
            });
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_cancel_force_merge(move || {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            st.force_merge_prompt = false;
            st.action_error.clear();
            st.merge_conflict_files.clear();
            st.render_detail_only(&app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_discard_job(move || {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let Some(tid) = st.selected_job_id.clone() else { return; };
            if st.demo {
                if let Some(d) = st.demo_data.as_mut() {
                    if let Some(t) = d.cache.tasks.iter_mut().find(|t| t.id == tid) {
                        t.status = "discarded".into();
                    }
                }
                st.render_from_cache(&app);
                return;
            }
            st.action_busy = true;
            st.action_error.clear();
            app.set_action_busy(true);
            spawn_task_action(
                st.directory.clone(),
                st.event_tx.clone(),
                tid,
                TaskActionKind::Discard,
                None,
            );
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_submit_review(move |verdict, score, defects, category, note| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let Some(tid) = st.selected_job_id.clone() else { return; };
            let run_id = st.with_cache(|cache| {
                let runs = st.ordered_runs_for_task(cache, &tid);
                runs.get(st.selected_run_idx)
                    .or_else(|| runs.first())
                    .map(|r| r.id.clone())
            });
            let req = build_review_input(
                run_id.clone(),
                &verdict,
                &score,
                &defects,
                &category,
                &note,
            );
            if st.demo {
                let next_id = format!("rv-demo-{}", st.reviews.len() + 2);
                if let Some(d) = st.demo_data.as_mut() {
                    let entry = TaskReview {
                        id: next_id,
                        task_id: tid.clone(),
                        run_id: run_id.unwrap_or_default(),
                        agent: "codex".into(),
                        model: None,
                        provider: None,
                        score: req.score,
                        defects: req.defects.unwrap_or(0),
                        verdict: req.verdict,
                        category: req.category,
                        note: req.note,
                        reviewer: "leader".into(),
                        created_at: 1_794_701_000_000,
                    };
                    d.reviews_by_task.entry(tid.clone()).or_default().insert(0, entry);
                }
                st.trigger_detail_fetch(&app, &tid);
                return;
            }
            st.action_busy = true;
            app.set_action_busy(true);
            let dir = st.directory.clone();
            let tx = st.event_tx.clone();
            std::thread::spawn(move || {
                let result = Backend::from_directory(&dir)
                    .and_then(|c| c.upsert_review(&tid, &req).map(|_| ()))
                    .map_err(|e| format!("{e:#}"));
                let _ = tx.send(UiEvent::ReviewMutated {
                    task_id: tid,
                    result,
                });
            });
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_delete_review(move |review_id| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let Some(tid) = st.selected_job_id.clone() else { return; };
            if st.demo {
                if let Some(d) = st.demo_data.as_mut() {
                    if let Some(list) = d.reviews_by_task.get_mut(&tid) {
                        list.retain(|r| r.id != review_id.as_str());
                    }
                }
                st.trigger_detail_fetch(&app, &tid);
                return;
            }
            st.action_busy = true;
            app.set_action_busy(true);
            let rid = review_id.to_string();
            let dir = st.directory.clone();
            let tx = st.event_tx.clone();
            std::thread::spawn(move || {
                let result = Backend::from_directory(&dir)
                    .and_then(|c| c.delete_review(&rid))
                    .map_err(|e| format!("{e:#}"));
                let _ = tx.send(UiEvent::ReviewMutated {
                    task_id: tid,
                    result,
                });
            });
        });
    }

    // ------------------------------------------------------------- TerminalPanel callbacks
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_term_open_tab(move || {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let opts = to_agent_options(&st.agents, st.english());
            let agent = opts
                .get(app.get_term_agent_idx().max(0) as usize)
                .map(|a| a.id.to_string())
                .unwrap_or_else(|| "codex".into());
            let plan_id = st.with_cache(|cache| {
                let pidx = app.get_term_plan_idx();
                if pidx >= 0 {
                    cache.plans.get(pidx as usize).map(|p| p.id.clone())
                } else {
                    None
                }
            });
            if st.demo {
                app.set_active_page("terminal".into());
                app.set_show_terminal(true);
                st.sync_terminal_ui(&app);
                return;
            }
            match Backend::from_directory(&st.directory) {
                Ok(client) => {
                    let count = st.terminal_mgr.tab_snapshots().len() + 1;
                    let title = format!("{agent} #{count}");
                    st.terminal_mgr.open_workspace_tab(client, agent, plan_id, title);
                    st.sync_terminal_ui(&app);
                }
                Err(err) => {
                    app.set_terminal_status(format!("{err:#}").into());
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_open_terminal(move |agent| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let agent_s = agent.to_string();
            if st.demo {
                app.set_active_page("terminal".into());
                app.set_show_terminal(true);
                st.sync_terminal_ui(&app);
                return;
            }
            match Backend::from_directory(&st.directory) {
                Ok(client) => {
                    let count = st.terminal_mgr.tab_snapshots().len() + 1;
                    let title = format!("{agent_s} #{count}");
                    let pid = st.selected_plan_id.clone();
                    st.terminal_mgr.open_workspace_tab(client, agent_s, pid, title);
                    st.sync_terminal_ui(&app);
                }
                Err(err) => {
                    app.set_terminal_status(format!("{err:#}").into());
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_term_select_tab(move |tab_id| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            if tab_id > 0 && st.terminal_mgr.select_tab(tab_id as u64) {
                st.sync_terminal_ui(&app);
            }
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_term_close_tab(move |tab_id| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            if tab_id > 0 {
                st.terminal_mgr.close_tab(tab_id as u64);
                st.sync_terminal_ui(&app);
            }
        });
    }
    {
        let _c = ctrl.clone();
        app.on_term_select_agent(move |_idx| {});
    }
    {
        let _c = ctrl.clone();
        app.on_term_select_plan(move |_idx| {});
    }
    {
        let c = ctrl.clone();
        app.on_terminal_key(move |text, ctrl_mod, alt_mod, shift_mod| {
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
        app.on_send_paste(move |text| {
            c.borrow()
                .terminal_mgr
                .send_to_active(terminal::Command::Paste(text.to_string()));
        });
    }
    {
        let c = ctrl.clone();
        app.on_send_ctrl_c(move || {
            c.borrow()
                .terminal_mgr
                .send_to_active(terminal::Command::Input("\x03".into()));
        });
    }
    {
        let c = ctrl.clone();
        app.on_send_enter(move || {
            c.borrow()
                .terminal_mgr
                .send_to_active(terminal::Command::Input("\r".into()));
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_copy_selection(move || {
            let Some(app) = weak.upgrade() else { return; };
            let st = c.borrow();
            let english = st.english();
            let active_arc = st
                .terminal_mgr
                .active_state()
                .or_else(|| st.demo_term_state.clone());
            let Some(state_arc) = active_arc else { return; };

            let extracted = {
                let guard = state_arc.lock().unwrap();
                if app.get_term_sel_has_range() {
                    let from = term_session::CellPos {
                        row: app.get_term_sel_start_row().max(0) as usize,
                        col: app.get_term_sel_start_col().max(0) as usize,
                    };
                    let to = term_session::CellPos {
                        row: app.get_term_sel_end_row().max(0) as usize,
                        col: app.get_term_sel_end_col().max(0) as usize,
                    };
                    guard.buffer.extract_selection(from, to)
                } else {
                    guard.screen().contents()
                }
            };
            app.set_screen_text(extracted.clone().into());
            match clipboard::copy_text(&extracted) {
                Ok(()) => {
                    app.set_search_status(
                        if english {
                            "Copied selection"
                        } else {
                            "Đã chép vùng chọn"
                        }
                        .into(),
                    );
                }
                Err(err) => {
                    app.set_search_status(format!("{err}").into());
                    app.set_show_screen_text(true);
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_scroll_terminal(move |delta| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            if !st
                .terminal_mgr
                .send_to_active(terminal::Command::Scroll(delta))
                && let Some(demo_arc) = st.demo_term_state.as_ref()
            {
                demo_arc.lock().unwrap().buffer.scroll_lines(delta);
            }
            st.sync_terminal_ui(&app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_term_search_changed(move |query| {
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
            st.sync_terminal_ui(&app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_term_search_next(move || {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let tab_id = st.terminal_mgr.active_tab_id().unwrap_or(0);
            let english = st.english();
            let mut idx = *st.term_search_idx.get(&tab_id).unwrap_or(&0);
            if let Some(state_arc) = st
                .terminal_mgr
                .active_state()
                .or_else(|| st.demo_term_state.clone())
            {
                let mut guard = state_arc.lock().unwrap();
                jump_search_hit(&mut guard, &mut idx, 1, english);
            }
            st.term_search_idx.insert(tab_id, idx);
            st.sync_terminal_ui(&app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_term_search_prev(move || {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let tab_id = st.terminal_mgr.active_tab_id().unwrap_or(0);
            let english = st.english();
            let mut idx = *st.term_search_idx.get(&tab_id).unwrap_or(&0);
            if let Some(state_arc) = st
                .terminal_mgr
                .active_state()
                .or_else(|| st.demo_term_state.clone())
            {
                let mut guard = state_arc.lock().unwrap();
                jump_search_hit(&mut guard, &mut idx, -1, english);
            }
            st.term_search_idx.insert(tab_id, idx);
            st.sync_terminal_ui(&app);
        });
    }

    // ------------------------------------------------------------- SettingsPanel callbacks
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_set_theme(move |theme| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            st.cli_dark = None;
            if st.prefs_store.set_theme(&theme).is_ok() {
                st.save_notice_until = Some(Instant::now() + Duration::from_millis(2500));
            }
            st.sync_appearance(&app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_set_style(move |style| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            st.cli_warm = None;
            if st.prefs_store.set_appearance_style(&style).is_ok() {
                st.save_notice_until = Some(Instant::now() + Duration::from_millis(2500));
            }
            st.sync_appearance(&app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_set_language(move |lang| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            st.cli_english = None;
            if st.prefs_store.set_language(&lang).is_ok() {
                st.save_notice_until = Some(Instant::now() + Duration::from_millis(2500));
            }
            st.sync_appearance(&app);
            st.sync_metadata_ui(&app);
            st.render_from_cache(&app);
            st.sync_terminal_ui(&app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_set_size(move |size| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            if st.prefs_store.set_appearance_size(&size).is_ok() {
                st.save_notice_until = Some(Instant::now() + Duration::from_millis(2500));
            }
            st.sync_appearance(&app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_set_motion(move |motion| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            if st.prefs_store.set_appearance_motion(&motion).is_ok() {
                st.save_notice_until = Some(Instant::now() + Duration::from_millis(2500));
            }
            st.sync_appearance(&app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_set_font(move |font| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            if st.prefs_store.set_appearance_font(&font).is_ok() {
                st.save_notice_until = Some(Instant::now() + Duration::from_millis(2500));
            }
            st.sync_appearance(&app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.on_retry_save(move || {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            if st.prefs_store.save().is_ok() {
                st.save_notice_until = Some(Instant::now() + Duration::from_millis(2500));
            }
            st.sync_appearance(&app);
        });
    }
    {
        let c = ctrl.clone();
        app.on_reconnect_clicked(move || {
            if let Some(bus_tx) = c.borrow().bus_tx.as_ref() {
                let _ = bus_tx.send(BusCommand::RefreshAll);
            }
        });
    }

    // Apply CLI page/agent overrides before entering event loop.
    if let Some(tab) = argument("--detail-tab") {
        app.set_detail_tab(tab.into());
    }
    if has_flag("--terminal") {
        app.set_active_page("terminal".into());
        app.set_show_terminal(true);
    } else if let Some(page) = argument("--page") {
        app.set_show_terminal(page == "terminal");
        app.set_active_page(page.into());
    }
    if let Some(agent) = argument("--open-agent") {
        app.set_active_page("terminal".into());
        app.set_show_terminal(true);
        app.invoke_open_terminal(agent.into());
    }

    // ------------------------------------------------------------- 33ms UI pump timer
    let timer = slint::Timer::default();
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(33),
            move || {
                let Some(app) = weak.upgrade() else { return; };
                let mut st = c.borrow_mut();

                while let Ok(ev) = event_rx.try_recv() {
                    st.apply_ui_event(&app, ev);
                }

                let cache_dirty = {
                    let mut guard = st.cache.lock().unwrap();
                    let dirty = guard.dirty;
                    guard.dirty = false;
                    dirty
                };
                if cache_dirty && !st.demo {
                    st.render_from_cache(&app);
                }

                if st.save_notice_until.is_some_and(|t| Instant::now() >= t) {
                    st.save_notice_until = None;
                    app.set_save_ok_notice(false);
                }

                st.sync_terminal_ui(&app);
            },
        );
    }

    let capture_timer = slint::Timer::default();
    let capture_error: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    if let Some(path) = argument("--capture") {
        let weak = app.as_weak();
        let error = capture_error.clone();
        capture_timer.start(
            slint::TimerMode::SingleShot,
            Duration::from_secs(2),
            move || {
                if let Some(app) = weak.upgrade() {
                    if let Err(e) = save_snapshot(&app, &path) {
                        *error.borrow_mut() = Some(format!("Capture failed: {e:#}"));
                    }
                }
                let _ = slint::quit_event_loop();
            },
        );
    }

    app.run()?;
    timer.stop();
    capture_timer.stop();

    // Cleanly drop UI callbacks before closing workers, and wait for every live PTY session DELETE.
    let bus_tx = ctrl.borrow_mut().bus_tx.take();
    if let Some(tx) = bus_tx {
        let _ = tx.send(BusCommand::Stop);
    }
    drop(app);
    drop(timer);
    drop(capture_timer);

    ctrl.borrow_mut()
        .terminal_mgr
        .shutdown_all(Duration::from_secs(5));

    if let Some(error) = capture_error.borrow_mut().take() {
        anyhow::bail!(error);
    }
    Ok(())
}
