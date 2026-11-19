//! Vertical-slice page modules, shared helpers, and bulk registration/render orchestration.

pub mod agents;
pub mod common;
pub mod connections;
pub mod dashboard;
pub mod eval;
pub mod job_detail;
pub mod jobs;
pub mod settings;
pub mod terminal;
pub mod usage;

use crate::app_state::AppController;
use fleet_slint_ui::App;
use std::cell::RefCell;
use std::rc::Rc;

/// Registers all Slint global callbacks across the 9 interactive page modules.
pub fn register_all(app: &App, ctrl: &Rc<RefCell<AppController>>) {
    dashboard::register(app, ctrl);
    agents::register(app, ctrl);
    jobs::register(app, ctrl);
    job_detail::register(app, ctrl);
    terminal::register(app, ctrl);
    eval::register(app, ctrl);
    usage::register(app, ctrl);
    connections::register(app, ctrl);
    settings::register(app, ctrl);
}

/// Renders all P5 overview/telemetry panels and sidebar hardware summary.
pub fn render_all_p5(ctrl: &AppController, app: &App) {
    settings::render_sidebar_hardware(ctrl, app);
    dashboard::render(ctrl, app);
    agents::render(ctrl, app);
    eval::render(ctrl, app);
    usage::render(ctrl, app);
    connections::render(ctrl, app);
}
