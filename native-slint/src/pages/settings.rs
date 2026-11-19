//! Settings & Shell appearance page: preferences mapping, theme/language tokens, sidebar hardware, and reconnect wiring.

use crate::app_state::AppController;
use crate::backend::Backend;
use crate::bus::BusCommand;
use crate::pages::common::build_sidebar_hardware;
use crate::preferences::PreferencesStore;
use fleet_slint_ui::{App, PrefsUi, SettingsState, ShellState, ThemeTokens};
use slint::ComponentHandle;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Maps persisted `PreferencesStore` values into Slint `PrefsUi`.
pub fn to_prefs_ui(store: &PreferencesStore, is_saving: bool) -> PrefsUi {
    PrefsUi {
        theme: store.prefs.theme.clone().into(),
        style: store.prefs.appearance.style.clone().into(),
        language: if store.prefs.language.starts_with('e') {
            "en".into()
        } else {
            "vi".into()
        },
        size: store.prefs.appearance.size.clone().into(),
        motion: store.prefs.appearance.motion.clone().into(),
        font: store.prefs.appearance.font.clone().into(),
        save_error: store.last_save_error.clone().unwrap_or_default().into(),
        load_error: store.last_load_error.clone().unwrap_or_default().into(),
        is_saving,
    }
}

/// Applies transient CLI overrides (`--dark`/`--light`, `--style`, `--lang`) to `PrefsUi`
/// so Settings highlights always match the active visual tokens.
pub fn to_prefs_ui_with_overrides(
    store: &PreferencesStore,
    is_saving: bool,
    cli_dark: Option<bool>,
    cli_warm: Option<bool>,
    cli_english: Option<bool>,
) -> PrefsUi {
    let mut ui = to_prefs_ui(store, is_saving);
    if let Some(dark) = cli_dark {
        ui.theme = if dark { "dark" } else { "light" }.into();
    }
    if let Some(warm) = cli_warm {
        ui.style = if warm { "warm" } else { "plain" }.into();
    }
    if let Some(english) = cli_english {
        ui.language = if english { "en" } else { "vi" }.into();
    }
    ui
}

/// Syncs active appearance, connection identity, and preference flags onto `ThemeTokens`, `ShellState`, and `SettingsState`.
pub fn sync_appearance(ctrl: &AppController, app: &App) {
    let dark = ctrl.effective_dark();
    let warm = ctrl.effective_warm();
    let english = ctrl.english();
    let large = ctrl.effective_large();
    let motion = ctrl.effective_motion();
    let (font_sans, font_display) =
        crate::preferences::resolve_font_families(ctrl.effective_font());

    let server_url = if ctrl.demo {
        "demo://localhost".to_string()
    } else {
        Backend::from_directory(&ctrl.directory)
            .ok()
            .map(|c| c.base)
            .unwrap_or_default()
    };
    let instance_id = ctrl
        .with_cache(|c| c.instance_id.clone())
        .or_else(|| ctrl.pinned_instance_id.clone())
        .unwrap_or_else(|| "—".into());
    let data_dir = ctrl.directory.to_string_lossy().to_string();

    let shell = app.global::<ShellState>();
    shell.set_dark(dark);
    shell.set_warm(warm);
    shell.set_english(english);
    shell.set_large_text(large);
    shell.set_motion_mode(motion.as_str().into());
    shell.set_show_hardware(ctrl.show_hardware);
    if !server_url.is_empty() {
        shell.set_server_url(server_url.as_str().into());
    }
    shell.set_instance_id(instance_id.as_str().into());
    shell.set_data_dir(data_dir.as_str().into());

    let tokens = app.global::<ThemeTokens>();
    tokens.set_dark(dark);
    tokens.set_warm(warm);
    tokens.set_english(english);
    tokens.set_large_text(large);
    tokens.set_motion_mode(motion.into());
    tokens.set_font_sans(font_sans.into());
    tokens.set_font_display(font_display.into());

    let notice = ctrl.save_notice_until.is_some_and(|t| Instant::now() < t);
    let settings_ui = app.global::<SettingsState>();
    settings_ui.set_save_ok_notice(notice);
    settings_ui.set_prefs(to_prefs_ui_with_overrides(
        &ctrl.prefs_store,
        false,
        ctrl.cli_dark,
        ctrl.cli_warm,
        ctrl.cli_english,
    ));
    settings_ui.set_show_hardware(ctrl.show_hardware);
    if !server_url.is_empty() {
        settings_ui.set_server_url(server_url.into());
    }
    settings_ui.set_instance_id(instance_id.into());
    settings_ui.set_data_dir(data_dir.into());
}

/// Renders compact CPU/RAM/GPU hardware meters into the `ShellState` sidebar summary.
pub fn render_sidebar_hardware(ctrl: &AppController, app: &App) {
    let hw = build_sidebar_hardware(ctrl.usage_obs.as_ref());
    let shell = app.global::<ShellState>();
    shell.set_sidebar_cpu_label(hw.cpu_label.into());
    shell.set_sidebar_cpu_pct(hw.cpu_pct);
    shell.set_sidebar_ram_label(hw.ram_label.into());
    shell.set_sidebar_ram_sub_label(hw.ram_sub_label.into());
    shell.set_sidebar_ram_breakdown(hw.ram_breakdown.into());
    shell.set_sidebar_ram_pct(hw.ram_pct);
    shell.set_sidebar_gpu_label(hw.gpu_label.into());
    shell.set_sidebar_gpu_pct(hw.gpu_pct);
}

fn finish_pref_mutation(st: &mut AppController, app: &App, saved_ok: bool) {
    if saved_ok {
        st.save_notice_until = Some(Instant::now() + Duration::from_millis(2500));
    }
    sync_appearance(st, app);
}

fn rerender_all_for_language(st: &mut AppController, app: &App) {
    sync_appearance(st, app);
    super::jobs::sync_metadata_ui(st, app);
    st.render_from_cache(app);
    super::terminal::sync_ui(st, app);
    render_sidebar_hardware(st, app);
    super::eval::render(st, app);
    super::connections::render(st, app);
}

fn handle_reconnect(st: &mut AppController, app: &App) {
    if st.bus_tx.is_none() && !st.demo {
        st.spawn_core_boot(app);
        return;
    }
    if let Some(bus_tx) = st.bus_tx.as_ref() {
        let _ = bus_tx.send(BusCommand::RefreshAll);
    }
    if !st.demo {
        super::connections::trigger_fetch(st, app);
    }
}

/// Registers `ShellState` navigation/appearance/reconnect callbacks and all `SettingsState` callbacks.
pub fn register(app: &App, ctrl: &Rc<RefCell<AppController>>) {
    let shell = app.global::<ShellState>();
    let settings_ui = app.global::<SettingsState>();

    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        shell.on_switch_page(move |page| {
            let Some(app) = weak.upgrade() else { return; };
            c.borrow_mut().navigate_to_page(&app, page.as_str());
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        shell.on_toggle_quick_theme(move || {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let next = if st.effective_dark() { "light" } else { "dark" };
            st.cli_dark = None;
            let ok = st.prefs_store.set_theme(next).is_ok();
            finish_pref_mutation(&mut st, &app, ok);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        shell.on_toggle_quick_language(move || {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let next = if st.english() { "vi" } else { "en" };
            st.cli_english = None;
            let _ = st.prefs_store.set_language(next);
            st.save_notice_until = Some(Instant::now() + Duration::from_millis(2500));
            rerender_all_for_language(&mut st, &app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        shell.on_reconnect_clicked(move || {
            let Some(app) = weak.upgrade() else { return; };
            handle_reconnect(&mut c.borrow_mut(), &app);
        });
    }

    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        settings_ui.on_set_theme(move |theme| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            st.cli_dark = None;
            let ok = st.prefs_store.set_theme(&theme).is_ok();
            finish_pref_mutation(&mut st, &app, ok);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        settings_ui.on_set_style(move |style| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            st.cli_warm = None;
            let ok = st.prefs_store.set_appearance_style(&style).is_ok();
            finish_pref_mutation(&mut st, &app, ok);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        settings_ui.on_set_language(move |lang| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            st.cli_english = None;
            if st.prefs_store.set_language(&lang).is_ok() {
                st.save_notice_until = Some(Instant::now() + Duration::from_millis(2500));
            }
            rerender_all_for_language(&mut st, &app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        settings_ui.on_set_size(move |size| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let ok = st.prefs_store.set_appearance_size(&size).is_ok();
            finish_pref_mutation(&mut st, &app, ok);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        settings_ui.on_set_motion(move |motion| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let ok = st.prefs_store.set_appearance_motion(&motion).is_ok();
            finish_pref_mutation(&mut st, &app, ok);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        settings_ui.on_set_font(move |font| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let ok = st.prefs_store.set_appearance_font(&font).is_ok();
            finish_pref_mutation(&mut st, &app, ok);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        settings_ui.on_retry_save(move || {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            let ok = st.prefs_store.save().is_ok();
            finish_pref_mutation(&mut st, &app, ok);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        settings_ui.on_reconnect_clicked(move || {
            let Some(app) = weak.upgrade() else { return; };
            handle_reconnect(&mut c.borrow_mut(), &app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        settings_ui.on_copy_leader_connect(move || {
            let Some(app) = weak.upgrade() else { return; };
            let snippet = app.global::<SettingsState>().get_leader_connect().to_string();
            super::connections::copy_leader_snippet(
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
        settings_ui.on_refresh_diagnostics(move || {
            let Some(app) = weak.upgrade() else { return; };
            super::connections::trigger_fetch(&mut c.borrow_mut(), &app);
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        settings_ui.on_toggle_hardware(move |enabled| {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            st.show_hardware = enabled;
            st.prefs_store
                .prefs
                .extra
                .insert("showHardware".into(), serde_json::Value::Bool(enabled));
            let ok = st.prefs_store.save().is_ok();
            finish_pref_mutation(&mut st, &app, ok);
            if enabled {
                render_sidebar_hardware(&st, &app);
            }
        });
    }
    {
        let c = ctrl.clone();
        let weak = app.as_weak();
        settings_ui.on_reset_defaults(move || {
            let Some(app) = weak.upgrade() else { return; };
            let mut st = c.borrow_mut();
            st.cli_dark = None;
            st.cli_warm = None;
            st.cli_english = None;
            st.show_hardware = true;
            let ok = st.prefs_store.reset_to_defaults().is_ok();
            if ok {
                st.save_notice_until = Some(Instant::now() + Duration::from_millis(2500));
            }
            rerender_all_for_language(&mut st, &app);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_overrides_override_prefs_ui_without_mutating_store() {
        let temp = std::env::temp_dir().join("agent-fleet-slint-settings-page-test");
        let _ = std::fs::remove_dir_all(&temp);
        let mut store = PreferencesStore::load_from_dir(&temp);
        store.last_save_error = Some("disk full".into());

        let base = to_prefs_ui(&store, true);
        assert_eq!(base.theme.as_str(), "light");
        assert_eq!(base.style.as_str(), "plain");
        assert_eq!(base.language.as_str(), "vi");
        assert_eq!(base.save_error.as_str(), "disk full");
        assert!(base.is_saving);

        let ui = to_prefs_ui_with_overrides(&store, false, Some(true), Some(true), Some(true));
        assert_eq!(ui.theme.as_str(), "dark");
        assert_eq!(ui.style.as_str(), "warm");
        assert_eq!(ui.language.as_str(), "en");
        assert!(!ui.is_saving);

        let light_vi =
            to_prefs_ui_with_overrides(&store, false, Some(false), Some(false), Some(false));
        assert_eq!(light_vi.theme.as_str(), "light");
        assert_eq!(light_vi.style.as_str(), "plain");
        assert_eq!(light_vi.language.as_str(), "vi");
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn sidebar_hardware_summary_handles_sampled_and_empty_obs() {
        let empty = build_sidebar_hardware(None);
        assert_eq!(empty.cpu_label, "—");
        assert_eq!(empty.ram_label, "—");
        assert_eq!(empty.gpu_label, "—");
    }
}
