#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app_state;
mod backend;
mod bus;
mod cli_args;
mod clipboard;
mod close_policy;
mod demo;
mod pages;
mod preferences;
mod term_session;
mod terminal;

pub use agent_fleet_core::protocol;
pub use fleet_slint_ui::*;

use anyhow::{Context, Result};
use app_state::{AppController, UiEvent};
use backend::{Backend, CoreAttachmentMode};
use bus::BusCommand;
use close_policy::resolve_explicit_detached;
use preferences::PreferencesStore;
use slint::ComponentHandle;
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    sync::mpsc,
    time::{Duration, Instant},
};

fn save_snapshot(app: &App, path: &str) -> Result<()> {
    let pixels = app
        .window()
        .take_snapshot()
        .context("Slint renderer snapshot")?;
    let output: Box<dyn std::io::Write> = if path == "-" {
        Box::new(std::io::stdout())
    } else {
        if let Some(parent) =
            std::path::Path::new(path)
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent).ok();
        }
        Box::new(std::fs::File::create(path).context("Create snapshot output file")?)
    };
    let mut encoder =
        png::Encoder::new(std::io::BufWriter::new(output), pixels.width(), pixels.height());
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()?
        .write_image_data(pixels.as_bytes())
        .context("Write PNG pixels")?;
    Ok(())
}

fn main() -> Result<()> {
    let demo = cli_args::has_flag("--demo");
    let capture_flags = cli_args::demo_capture_flags();
    let detached_flag = cli_args::has_flag("--detached");
    let server_url_arg = cli_args::argument("--server-url");
    let token_file_arg = cli_args::argument("--token-file");
    let directory = cli_args::argument("--data-dir")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("FLEET_DATA_DIR").map(PathBuf::from))
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default())
                .join("AgentFleetDesktop")
        });

    backend::configure_cli_overrides(server_url_arg.as_deref(), token_file_arg.as_deref())?;
    let env_server_url = std::env::var("FLEET_SERVER_URL").ok();
    let explicit_detached = resolve_explicit_detached(
        detached_flag,
        server_url_arg.as_deref(),
        env_server_url.as_deref(),
    );

    if cli_args::has_flag("--smoke") {
        return cli_args::run_smoke(&directory);
    }
    if cli_args::has_flag("--fixture-terminal-smoke") {
        return cli_args::run_fixture_terminal_smoke(&directory);
    }
    if cli_args::has_flag("--local-pty-smoke") {
        return cli_args::run_local_pty_smoke();
    }

    let app = App::new()?;
    let width = cli_args::argument("--width")
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(1360);
    let height = cli_args::argument("--height")
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(860);
    app.window().set_size(slint::PhysicalSize::new(width, height));
    {
        let tokens = app.global::<ThemeTokens>();
        tokens.set_viewport_width(width as f32);
        tokens.set_viewport_height(height as f32);
    }

    let prefs_store = PreferencesStore::load_from_dir(&directory);
    let cli_dark = if cli_args::has_flag("--dark") {
        Some(true)
    } else if cli_args::has_flag("--light") {
        Some(false)
    } else {
        None
    };
    let cli_warm = match cli_args::argument("--style").as_deref() {
        Some("warm") => Some(true),
        Some("plain") => Some(false),
        _ => None,
    };
    let cli_english = match cli_args::argument("--lang").as_deref() {
        Some("en") => Some(true),
        Some("vi") => Some(false),
        _ => None,
    };

    let capture_path = cli_args::argument("--capture");
    let is_capture = capture_path.is_some();
    let detail_tab_arg = cli_args::argument("--detail-tab");
    let detail_agent_arg = cli_args::normalize_detail_agent(cli_args::argument("--detail-agent"));
    let terminal_flag = cli_args::has_flag("--terminal");
    let page_arg = cli_args::argument("--page");
    let open_agent_arg = cli_args::argument("--open-agent");

    let initial_mode = if demo || is_capture || explicit_detached {
        CoreAttachmentMode::Detached
    } else {
        CoreAttachmentMode::Attached
    };
    let initial_mode_label = if demo {
        "DEMO"
    } else {
        initial_mode.as_label()
    };
    let allow_close = Rc::new(Cell::new(demo || is_capture));

    let cli_page = page_arg
        .as_deref()
        .map(cli_args::parse_cli_page)
        .transpose()?;
    let initial_settings_open = cli_page.is_some_and(|(_, open)| open);

    let data_dir_str = directory.to_string_lossy().to_string();
    {
        let shell = app.global::<ShellState>();
        shell.set_core_mode_label(initial_mode_label.into());
        shell.set_data_dir(data_dir_str.as_str().into());
        shell.set_demo_expanded(capture_flags.demo_expanded);
        shell.set_demo_launcher(capture_flags.demo_launcher);
        if terminal_flag || open_agent_arg.is_some() {
            shell.set_active_page("terminal".into());
            shell.set_show_terminal(true);
            if initial_settings_open {
                shell.set_settings_open(true);
            }
        } else if let Some(ref agent_id) = detail_agent_arg {
            shell.set_active_page("agents".into());
            shell.set_show_terminal(false);
            if initial_settings_open {
                shell.set_settings_open(true);
            }
            app.global::<AgentsState>()
                .set_detail_agent(agent_id.as_str().into());
        } else if let Some((page, settings_open)) = cli_page {
            shell.set_active_page(page.into());
            shell.set_show_terminal(page == "terminal");
            shell.set_settings_open(settings_open);
        } else {
            shell.set_active_page("dashboard".into());
            shell.set_show_terminal(false);
        }
    }
    if let Some(tab) = detail_tab_arg {
        app.global::<JobDetailState>().set_detail_tab(tab.into());
    }
    app.global::<SettingsState>()
        .set_data_dir(data_dir_str.as_str().into());
    app.global::<DiagnosticsState>()
        .set_data_dir(data_dir_str.into());

    let initial_history_tool_filter = app
        .global::<DiagnosticsState>()
        .get_history_tool_filter()
        .to_string();
    let (event_tx, event_rx) = mpsc::channel::<UiEvent>();
    let ctrl = Rc::new(RefCell::new(AppController::new(
        directory,
        demo,
        is_capture,
        explicit_detached,
        open_agent_arg.clone(),
        prefs_store,
        cli_dark,
        cli_warm,
        cli_english,
        initial_settings_open,
        initial_history_tool_filter,
        event_tx,
    )));

    {
        let mut c = ctrl.borrow_mut();
        if c.demo && c.english() {
            let cm = &mut *c;
            demo::localize_demo_data(
                cm.demo_data.as_mut(),
                cm.dash_snapshot.as_mut(),
                cm.leader_guide.as_mut(),
                true,
            );
        }
        if let Some(ref agent_id) = detail_agent_arg {
            c.dash_catalog_agent = agent_id.clone();
        }
        c.set_demo_capture_flags(capture_flags.demo_expanded, capture_flags.demo_launcher);
        pages::settings::sync_appearance(&c, &app);
        {
            let (font_sans, font_display) =
                preferences::resolve_font_families(c.effective_font());
            let tokens = app.global::<ThemeTokens>();
            tokens.set_font_sans(font_sans.into());
            tokens.set_font_display(font_display.into());
        }
        pages::jobs::sync_metadata_ui(&mut c, &app);
        c.render_from_cache(&app);
        pages::terminal::sync_ui(&mut c, &app);
        pages::eval::sync_weights(&c, &app);
        pages::render_all_p5(&c, &app);
        if let Some(ref agent_id) = detail_agent_arg {
            pages::agents::open_agent_detail(&mut c, &app, agent_id);
        }
        if c.demo {
            pages::jobs::trigger_agent_metadata(&mut c, &app, false);
        } else if is_capture {
            // Headless --capture against an externally managed fixture/server skips core auto-launch.
            c.start_live_session(&app);
        } else {
            c.spawn_core_boot(&app);
        }
    }

    pages::register_all(&app, &ctrl);

    // --------------------------------------------------------- Close policy & confirmation callbacks
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        let allow_close_flag = allow_close.clone();
        app.window().on_close_requested(move || {
            if allow_close_flag.get() || demo || is_capture {
                let _ = slint::quit_event_loop();
                return slint::CloseRequestResponse::HideWindow;
            }
            let Some(app) = weak.upgrade() else {
                let _ = slint::quit_event_loop();
                return slint::CloseRequestResponse::HideWindow;
            };
            let Ok(mut st) = c.try_borrow_mut() else {
                return slint::CloseRequestResponse::KeepWindowShown;
            };
            if st.close_in_progress || app.global::<ShellState>().get_close_confirm_open() {
                return slint::CloseRequestResponse::KeepWindowShown;
            }
            if st.core_booting {
                st.close_in_progress = true;
                st.pending_close_on_boot = true;
                return slint::CloseRequestResponse::KeepWindowShown;
            }
            st.begin_close_probe();
            slint::CloseRequestResponse::KeepWindowShown
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        app.global::<ShellState>().on_close_confirm_cancel(move || {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            st.close_in_progress = false;
            st.pending_close_on_boot = false;
            st.pending_close_decision = None;
            let shell = app.global::<ShellState>();
            shell.set_close_confirm_busy(false);
            shell.set_close_confirm_open(false);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        let allow_close_flag = allow_close.clone();
        app.global::<ShellState>().on_close_confirm_proceed(move || {
            let Some(app) = weak.upgrade() else { return; };
            {
                let mut st = c.borrow_mut();
                if allow_close_flag.get() {
                    return;
                }
                st.close_in_progress = true;
                st.pending_close_on_boot = false;
                st.pending_close_decision = None;
            }
            allow_close_flag.set(true);
            let shell = app.global::<ShellState>();
            shell.set_close_confirm_busy(true);
            shell.set_close_confirm_open(false);
            let _ = app.window().hide();
            let _ = slint::quit_event_loop();
        });
    }

    if (demo || is_capture)
        && !capture_flags.demo_launcher
        && let Some(agent) = open_agent_arg
    {
        app.global::<TerminalUiState>()
            .invoke_open_terminal(agent.into());
    }

    // ------------------------------------------------------------- 33ms UI pump timer
    let timer = slint::Timer::default();
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        let allow_close_flag = allow_close.clone();
        timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(33),
            move || {
                let Some(app) = weak.upgrade() else { return; };
                let mut should_quit = false;
                {
                    let mut st = c.borrow_mut();

                    while let Ok(ev) = event_rx.try_recv() {
                        st.apply_ui_event(&app, ev);
                    }
                    if st.close_approved {
                        should_quit = true;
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
                        app.global::<SettingsState>().set_save_ok_notice(false);
                    }
                    if st.leader_copied_until.is_some_and(|t| Instant::now() >= t) {
                        st.leader_copied_until = None;
                        st.leader_copied_message.clear();
                        pages::connections::render(&st, &app);
                    }

                    let history_filter = app
                        .global::<DiagnosticsState>()
                        .get_history_tool_filter()
                        .to_string();
                    if history_filter != st.last_history_tool_filter {
                        st.last_history_tool_filter = history_filter;
                        pages::connections::render(&st, &app);
                    }

                    let settings_open = app.global::<ShellState>().get_settings_open();
                    if settings_open && !st.last_settings_open {
                        st.ensure_page_loaded(&app, "settings");
                    }
                    st.last_settings_open = settings_open;

                    if !st.demo
                        && !is_capture
                        && st.bus_tx.is_some()
                        && !st.obs_polling
                        && st.last_obs_poll.elapsed() >= Duration::from_secs(6)
                    {
                        st.trigger_observability_poll();
                    }

                    pages::terminal::sync_ui(&mut st, &app);
                }
                if should_quit {
                    allow_close_flag.set(true);
                    let _ = app.window().hide();
                    let _ = slint::quit_event_loop();
                }
            },
        );
    }

    let capture_timer = slint::Timer::default();
    let capture_error: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    if let Some(path) = capture_path {
        let weak = app.as_weak();
        let error = capture_error.clone();
        let allow_close_flag = allow_close.clone();
        capture_timer.start(
            slint::TimerMode::SingleShot,
            Duration::from_secs(2),
            move || {
                allow_close_flag.set(true);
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

    // Cleanly drop UI callbacks before closing workers and applying Mode A vs Mode B exit policy.
    let (bus_tx, attachment_mode, owned_core, close_dir) = {
        let mut st = ctrl.borrow_mut();
        (
            st.bus_tx.take(),
            st.attachment_mode,
            st.owned_core.take(),
            st.directory.clone(),
        )
    };
    if let Some(tx) = bus_tx {
        let _ = tx.send(BusCommand::Stop);
    }
    drop(app);
    drop(timer);
    drop(capture_timer);

    if is_capture || attachment_mode == CoreAttachmentMode::Attached {
        ctrl.borrow_mut()
            .terminal_mgr
            .shutdown_all(Duration::from_secs(5));
    } else {
        // Mode B (Detached): never DELETE remote terminal sessions or kill PTYs on UI close;
        // let the OS close sockets so the core starts the reconnectGraceMs timer cleanly.
        let tabs = std::mem::take(&mut ctrl.borrow_mut().terminal_mgr);
        std::mem::forget(tabs);
    }

    if attachment_mode == CoreAttachmentMode::Attached {
        if let Some(owned) = owned_core {
            if let Ok(client) = Backend::from_directory(&close_dir) {
                client.shutdown_core_gracefully(Some(owned), Duration::from_secs(12));
            } else {
                Backend::terminate_owned_core(owned);
            }
        }
    } else {
        // Mode B: never call /api/shutdown or hold/terminate a job handle to an external core.
        drop(owned_core);
    }

    if let Some(error) = capture_error.borrow_mut().take() {
        anyhow::bail!(error);
    }
    Ok(())
}
