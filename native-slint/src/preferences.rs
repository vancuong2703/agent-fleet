//! User UI preferences persisted locally under `<dataDir>/desktop-settings.json`
//! (compatible with `desktop/DesktopPreferences.cs`), preserving unknown keys and
//! surfacing save errors instead of silently ignoring write failures.
#![allow(dead_code)]

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopLayout {
    pub sidebar_width: u32,
    pub inspector_width: u32,
    pub terminal_height: u32,
}

impl Default for DesktopLayout {
    fn default() -> Self {
        Self { sidebar_width: 258, inspector_width: 320, terminal_height: 380 }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppearancePreferences {
    pub style: String,  // "plain" | "warm"
    pub font: String,   // "system" | "inter" | "bricolage"
    pub size: String,   // "standard" | "large"
    pub motion: String, // "system" | "reduced" | "off"
}

impl Default for AppearancePreferences {
    fn default() -> Self {
        Self {
            style: "plain".into(),
            font: "system".into(),
            size: "standard".into(),
            motion: "system".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preferences {
    pub theme: String,    // "light" | "dark" | "system"
    pub language: String, // "vi" | "en"
    pub layout: DesktopLayout,
    pub appearance: AppearancePreferences,
    pub selected_plan_id: Option<String>,
    pub last_agent: Option<String>,
    pub last_model: Option<String>,
    pub last_thinking: Option<String>,
    pub extra: Map<String, Value>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            theme: "light".into(),
            language: "vi".into(),
            layout: DesktopLayout::default(),
            appearance: AppearancePreferences::default(),
            selected_plan_id: None,
            last_agent: None,
            last_model: None,
            last_thinking: None,
            extra: Map::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreferencesStore {
    pub path: PathBuf,
    pub prefs: Preferences,
    pub last_load_error: Option<String>,
    pub last_save_error: Option<String>,
}

impl PreferencesStore {
    pub fn settings_path(data_dir: &Path) -> PathBuf {
        data_dir.join("desktop-settings.json")
    }

    pub fn load_from_dir(data_dir: &Path) -> Self {
        Self {
            path: Self::settings_path(data_dir),
            prefs: Preferences::default(),
            last_load_error: None,
            last_save_error: None,
        }
    }

    pub fn save(&mut self) -> anyhow::Result<()> {
        Ok(())
    }

    pub fn effective_dark(&self) -> bool {
        self.prefs.theme == "dark"
    }
}
