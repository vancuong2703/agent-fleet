//! User UI preferences persisted locally under `<dataDir>/desktop-settings.json`
//! (compatible with `desktop/DesktopPreferences.cs`), preserving unknown keys and
//! surfacing save errors instead of silently ignoring write failures.
#![allow(dead_code)]

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

/// Whitelisted `theme` values, in the same order as the C# desktop client.
pub const THEMES: [&str; 3] = ["light", "dark", "system"];
/// Whitelisted `language` values.
pub const LANGUAGES: [&str; 2] = ["vi", "en"];
/// Whitelisted `appearance.style` values.
pub const APPEARANCE_STYLES: [&str; 2] = ["plain", "warm"];
/// Whitelisted `appearance.font` values.
pub const APPEARANCE_FONTS: [&str; 3] = ["system", "inter", "bricolage"];

/// Maps `appearance.font` (`"system" | "inter" | "bricolage"`) to `(font_sans, font_display)`
/// matching `web/src/styles/reference.css` `[data-font]` rules.
pub fn resolve_font_families(font: &str) -> (&'static str, &'static str) {
    match font {
        // The Slint software renderer draws system Segoe UI unhinted (grainy), so the native
        // app uses its embedded Inter for "system" too; web keeps its own CSS mapping.
        "bricolage" => ("Inter", "Bricolage Grotesque"),
        _ => ("Inter", "Inter"),
    }
}
/// Whitelisted `appearance.size` values.
pub const APPEARANCE_SIZES: [&str; 2] = ["standard", "large"];
/// Whitelisted `appearance.motion` values.
pub const APPEARANCE_MOTIONS: [&str; 3] = ["system", "reduced", "off"];

pub const THEME_DEFAULT: &str = "light";
pub const LANGUAGE_DEFAULT: &str = "vi";
pub const SIDEBAR_WIDTH_RANGE: (u32, u32) = (190, 420);
pub const INSPECTOR_WIDTH_RANGE: (u32, u32) = (260, 520);
pub const TERMINAL_HEIGHT_RANGE: (u32, u32) = (240, 2000);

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

impl Preferences {
    /// Strict whitelist normalization mirroring `desktop/DesktopPreferences.cs` and
    /// `web/src/appearance.ts`: unknown values fall back to the default, never to raw input.
    pub fn normalized(raw: &Value) -> Self {
        let mut prefs = Self::default();
        let Some(root) = raw.as_object() else { return prefs };

        prefs.extra = root
            .iter()
            .filter(|(key, _)| {
                !matches!(
                    key.as_str(),
                    "theme"
                        | "language"
                        | "layout"
                        | "appearance"
                        | "selectedPlanId"
                        | "lastAgent"
                        | "lastModel"
                        | "lastThinking"
                )
            })
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();

        prefs.theme = allowed(root.get("theme"), &THEMES, THEME_DEFAULT);
        prefs.language = allowed(root.get("language"), &LANGUAGES, LANGUAGE_DEFAULT);
        prefs.layout = read_layout(root.get("layout"));
        prefs.appearance = read_appearance(root.get("appearance"));
        prefs.selected_plan_id = optional_string(root.get("selectedPlanId"));
        prefs.last_agent = optional_string(root.get("lastAgent"));
        prefs.last_model = optional_string(root.get("lastModel"));
        prefs.last_thinking = optional_string(root.get("lastThinking"));
        prefs
    }

    /// Serialized form that keeps every unknown key so the C# desktop client never loses settings.
    pub fn to_value(&self) -> Value {
        let mut map = self.extra.clone();
        map.insert("theme".into(), Value::String(self.theme.clone()));
        map.insert("language".into(), Value::String(self.language.clone()));
        map.insert("layout".into(), serde_json::to_value(&self.layout).unwrap_or(Value::Null));
        map.insert("appearance".into(), serde_json::to_value(&self.appearance).unwrap_or(Value::Null));
        map.insert("selectedPlanId".into(), nullable(&self.selected_plan_id));
        map.insert("lastAgent".into(), nullable(&self.last_agent));
        map.insert("lastModel".into(), nullable(&self.last_model));
        map.insert("lastThinking".into(), nullable(&self.last_thinking));
        Value::Object(map)
    }
}

fn allowed(source: Option<&Value>, whitelist: &[&str], fallback: &str) -> String {
    source
        .and_then(Value::as_str)
        .filter(|value| whitelist.contains(value))
        .unwrap_or(fallback)
        .to_string()
}

fn optional_string(source: Option<&Value>) -> Option<String> {
    source.and_then(Value::as_str).map(str::to_string)
}

fn nullable(value: &Option<String>) -> Value {
    match value {
        Some(text) => Value::String(text.clone()),
        None => Value::Null,
    }
}

fn clamp_dimension(source: Option<&Value>, key: &str, fallback: u32, min: u32, max: u32) -> u32 {
    let number = source.and_then(Value::as_object).and_then(|object| object.get(key)).and_then(|value| {
        if let Some(unsigned) = value.as_u64() {
            Some(unsigned as f64)
        } else {
            value.as_f64().filter(|number| number.is_finite())
        }
    });
    match number {
        Some(number) if number.is_finite() => number.clamp(min as f64, max as f64).round() as u32,
        _ => fallback,
    }
}

fn read_layout(source: Option<&Value>) -> DesktopLayout {
    let fallback = DesktopLayout::default();
    DesktopLayout {
        sidebar_width: clamp_dimension(
            source,
            "sidebarWidth",
            fallback.sidebar_width,
            SIDEBAR_WIDTH_RANGE.0,
            SIDEBAR_WIDTH_RANGE.1,
        ),
        inspector_width: clamp_dimension(
            source,
            "inspectorWidth",
            fallback.inspector_width,
            INSPECTOR_WIDTH_RANGE.0,
            INSPECTOR_WIDTH_RANGE.1,
        ),
        terminal_height: clamp_dimension(
            source,
            "terminalHeight",
            fallback.terminal_height,
            TERMINAL_HEIGHT_RANGE.0,
            TERMINAL_HEIGHT_RANGE.1,
        ),
    }
}

fn read_appearance(source: Option<&Value>) -> AppearancePreferences {
    let fallback = AppearancePreferences::default();
    AppearancePreferences {
        style: allowed(source.and_then(|value| value.get("style")), &APPEARANCE_STYLES, &fallback.style),
        font: allowed(source.and_then(|value| value.get("font")), &APPEARANCE_FONTS, &fallback.font),
        size: allowed(source.and_then(|value| value.get("size")), &APPEARANCE_SIZES, &fallback.size),
        motion: allowed(source.and_then(|value| value.get("motion")), &APPEARANCE_MOTIONS, &fallback.motion),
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

    /// Never fails: a missing, unreadable or corrupt file keeps safe defaults and records
    /// `last_load_error` so the UI can show a banner instead of crashing the app.
    pub fn load_from_dir(data_dir: &Path) -> Self {
        let path = Self::settings_path(data_dir);
        let mut store = Self {
            path,
            prefs: Preferences::default(),
            last_load_error: None,
            last_save_error: None,
        };
        if !store.path.exists() {
            return store;
        }
        match std::fs::read(&store.path)
            .with_context(|| format!("Không đọc được {}", store.path.display()))
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).context("desktop-settings.json không phải JSON hợp lệ"))
        {
            Ok(value) => store.prefs = Preferences::normalized(&value),
            Err(error) => {
                store.prefs = Preferences::default();
                store.last_load_error = Some(format!("{error:#}"));
            }
        }
        store
    }

    /// Loads from a `PreferencesStore::settings_path` file when present.
    pub fn load(&mut self) {
        let reloaded = Self::load_from_dir(self.path.parent().unwrap_or_else(|| Path::new(".")));
        self.prefs = reloaded.prefs;
        self.last_load_error = reloaded.last_load_error;
    }

    /// Atomic save through `<path>.tmp` then rename, so a crash never truncates the settings.
    /// A failed write is reported to the UI *and* returned to the caller.
    pub fn save(&mut self) -> Result<()> {
        let result = self.write_atomically();
        match result {
            Ok(()) => {
                self.last_save_error = None;
                Ok(())
            }
            Err(error) => {
                let message = format!("{error:#}");
                self.last_save_error = Some(message.clone());
                Err(anyhow::anyhow!(message))
            }
        }
    }

    fn write_atomically(&self) -> Result<()> {
        let parent = self.path.parent().filter(|parent| !parent.as_os_str().is_empty()).map(Path::to_path_buf)
            .context("Đường dẫn thiết lập không có thư mục cha")?;
        std::fs::create_dir_all(&parent).with_context(|| format!("Không tạo được thư mục {}", parent.display()))?;
        let temporary = self.temp_path();
        let payload = serde_json::to_vec_pretty(&self.prefs.to_value())?;
        std::fs::write(&temporary, &payload).with_context(|| format!("Không ghi được {}", temporary.display()))?;
        atomic_replace(&temporary, &self.path)
    }

    fn temp_path(&self) -> PathBuf {
        let mut name = self.path.file_name().map(|name| name.to_os_string()).unwrap_or_default();
        name.push(".tmp");
        self.path.with_file_name(name)
    }

    /// `true` when the active theme resolves to a dark UI.
    pub fn effective_dark(&self) -> bool {
        match self.prefs.theme.as_str() {
            "dark" => true,
            "light" => false,
            _ => system_prefers_dark(),
        }
    }

    pub fn set_theme(&mut self, theme: &str) -> Result<()> {
        self.prefs.theme = validated(theme, &THEMES, "Theme", THEME_DEFAULT)?;
        self.save()
    }

    pub fn set_language(&mut self, language: &str) -> Result<()> {
        self.prefs.language = validated(language, &LANGUAGES, "Ngôn ngữ", LANGUAGE_DEFAULT)?;
        self.save()
    }

    pub fn set_layout(&mut self, layout: DesktopLayout) -> Result<()> {
        self.prefs.layout = layout;
        self.save()
    }

    pub fn set_sidebar_width(&mut self, width: u32) -> Result<()> {
        self.prefs.layout.sidebar_width = width.clamp(SIDEBAR_WIDTH_RANGE.0, SIDEBAR_WIDTH_RANGE.1);
        self.save()
    }

    pub fn set_inspector_width(&mut self, width: u32) -> Result<()> {
        self.prefs.layout.inspector_width = width.clamp(INSPECTOR_WIDTH_RANGE.0, INSPECTOR_WIDTH_RANGE.1);
        self.save()
    }

    pub fn set_terminal_height(&mut self, height: u32) -> Result<()> {
        self.prefs.layout.terminal_height = height.clamp(TERMINAL_HEIGHT_RANGE.0, TERMINAL_HEIGHT_RANGE.1);
        self.save()
    }

    pub fn set_appearance_style(&mut self, style: &str) -> Result<()> {
        self.prefs.appearance.style = validated(style, &APPEARANCE_STYLES, "Kiểu giao diện", "plain")?;
        self.save()
    }

    pub fn set_appearance_font(&mut self, font: &str) -> Result<()> {
        self.prefs.appearance.font = validated(font, &APPEARANCE_FONTS, "Phông chữ", "system")?;
        self.save()
    }

    pub fn set_appearance_size(&mut self, size: &str) -> Result<()> {
        self.prefs.appearance.size = validated(size, &APPEARANCE_SIZES, "Cỡ chữ", "standard")?;
        self.save()
    }

    pub fn set_appearance_motion(&mut self, motion: &str) -> Result<()> {
        self.prefs.appearance.motion = validated(motion, &APPEARANCE_MOTIONS, "Hiệu ứng chuyển động", "system")?;
        self.save()
    }

    pub fn set_selected_plan(&mut self, plan_id: Option<String>) -> Result<()> {
        self.prefs.selected_plan_id = plan_id.filter(|plan| !plan.trim().is_empty());
        self.save()
    }

    /// Remembers what the composer last used so reopening the app restores the same agent/model.
    pub fn set_composer_defaults(&mut self, agent: Option<String>, model: Option<String>, thinking: Option<String>) -> Result<()> {
        self.prefs.last_agent = agent.filter(|value| !value.trim().is_empty());
        self.prefs.last_model = model.filter(|value| !value.trim().is_empty());
        self.prefs.last_thinking = thinking.filter(|value| !value.trim().is_empty());
        self.save()
    }

    /// Resets theme, language, appearance, and hardware sidebar visibility to calm defaults and persists.
    pub fn reset_to_defaults(&mut self) -> Result<()> {
        self.prefs.theme = THEME_DEFAULT.into();
        self.prefs.language = LANGUAGE_DEFAULT.into();
        self.prefs.appearance = AppearancePreferences::default();
        self.prefs
            .extra
            .insert("showHardware".into(), Value::Bool(true));
        self.save()
    }
}

fn validated(value: &str, whitelist: &[&str], label: &str, fallback: &str) -> Result<String> {
    if whitelist.contains(&value) {
        Ok(value.to_string())
    } else if value.trim().is_empty() {
        Ok(fallback.to_string())
    } else {
        anyhow::bail!("{label} không hợp lệ.")
    }
}

/// Atomic on POSIX; on Windows `rename` refuses to replace an existing file, so fall back to
/// an explicit remove-then-rename instead of losing the save entirely.
fn atomic_replace(source: &Path, destination: &Path) -> Result<()> {
    match std::fs::rename(source, destination) {
        Ok(()) => Ok(()),
        Err(first_error) => {
            if destination.exists() {
                std::fs::remove_file(destination)
                    .with_context(|| format!("Không thay thế được {}", destination.display()))?;
                return std::fs::rename(source, destination)
                    .with_context(|| format!("Không thay thế được {}", destination.display()));
            }
            Err(first_error).with_context(|| format!("Không thay thế được {}", destination.display()))
        }
    }
}

// Raw Win32 registry FFI keeps the dependency list unchanged (Cargo.toml is out of scope).
#[cfg(windows)]
mod registry {
    use std::ffi::{OsStr, c_void};
    use std::iter;
    use std::os::windows::ffi::OsStrExt;

    pub const HKEY_CURRENT_USER: *mut c_void = 0x8000_0001u32 as usize as *mut c_void;
    const KEY_READ: u32 = 0x2_0019;
    const REG_DWORD: u32 = 4;
    const ERROR_SUCCESS: i32 = 0;

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegOpenKeyExW(key: *mut c_void, sub_key: *const u16, options: u32, desired: u32, result: *mut *mut c_void) -> i32;
        fn RegQueryValueExW(key: *mut c_void, value_name: *const u16, reserved: *mut u32, kind: *mut u32, data: *mut u8, size: *mut u32) -> i32;
        fn RegCloseKey(key: *mut c_void) -> i32;
    }

    fn wide(text: &str) -> Vec<u16> {
        OsStr::new(text).encode_wide().chain(iter::once(0)).collect()
    }

    /// Reads one DWORD value; `None` when the key or value is unavailable.
    pub fn read_dword(sub_key: &str, value_name: &str) -> Option<u32> {
        let mut key: *mut c_void = std::ptr::null_mut();
        if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, wide(sub_key).as_ptr(), 0, KEY_READ, &mut key) } != ERROR_SUCCESS {
            return None;
        }
        let mut kind = 0u32;
        let mut data = 0u32;
        let mut size = std::mem::size_of::<u32>() as u32;
        let status = unsafe {
            RegQueryValueExW(key, wide(value_name).as_ptr(), std::ptr::null_mut(), &mut kind, &mut data as *mut u32 as *mut u8, &mut size)
        };
        let _ = unsafe { RegCloseKey(key) };
        if status == ERROR_SUCCESS && kind == REG_DWORD && size as usize == std::mem::size_of::<u32>() {
            Some(data)
        } else {
            None
        }
    }

    /// `AppsUseLightTheme == 0` means the Windows shell is in dark mode.
    pub fn apps_use_light_theme() -> Option<u32> {
        read_dword(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize", "AppsUseLightTheme")
    }
}

#[cfg(not(windows))]
mod registry {
    pub fn apps_use_light_theme() -> Option<u32> {
        None
    }
}

/// Windows `"system"` themes follow the shell's AppsUseLightTheme value; elsewhere we keep light.
fn system_prefers_dark() -> bool {
    registry::apps_use_light_theme().is_some_and(|value| value == 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("fleet-prefs-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_settings(dir: &Path, body: &str) {
        fs::write(dir.join("desktop-settings.json"), body).unwrap();
    }

    #[test]
    fn defaults_are_light_plain_and_vietnamese_when_file_is_missing() {
        let dir = temp_dir("missing");
        let store = PreferencesStore::load_from_dir(&dir);
        assert_eq!(store.prefs.theme, "light");
        assert!(store.prefs.language.starts_with('v'));
        assert_eq!(store.prefs.appearance, AppearancePreferences::default());
        assert_eq!(store.prefs.layout, DesktopLayout { sidebar_width: 258, inspector_width: 320, terminal_height: 380 });
        assert!(store.last_load_error.is_none());
        assert!(store.last_save_error.is_none());
        assert_eq!(store.path, PreferencesStore::settings_path(&dir));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn normalizes_invalid_values_and_clamps_layout_dimensions() {
        let dir = temp_dir("normalize");
        write_settings(
            &dir,
            r#"{"theme":"neon","language":"fr","layout":{"sidebarWidth":12,"inspectorWidth":9999,"terminalHeight":-5},
               "appearance":{"style":"neon","font":"comic","size":"huge","motion":"hyper"},
               "selectedPlanId":"plan-1","lastAgent":"codex","lastModel":"gpt","lastThinking":"high"}"#,
        );
        let store = PreferencesStore::load_from_dir(&dir);
        assert_eq!(store.prefs.theme, "light");
        assert_eq!(store.prefs.language, "vi");
        assert_eq!(store.prefs.layout.sidebar_width, 190);
        assert_eq!(store.prefs.layout.inspector_width, 520);
        assert_eq!(store.prefs.layout.terminal_height, 240);
        assert_eq!(store.prefs.appearance.style, "plain");
        assert_eq!(store.prefs.appearance.font, "system");
        assert_eq!(store.prefs.appearance.size, "standard");
        assert_eq!(store.prefs.appearance.motion, "system");
        assert_eq!(store.prefs.selected_plan_id.as_deref(), Some("plan-1"));
        assert_eq!(store.prefs.last_agent.as_deref(), Some("codex"));
        assert_eq!(store.prefs.last_model.as_deref(), Some("gpt"));
        assert_eq!(store.prefs.last_thinking.as_deref(), Some("high"));
        assert!(store.last_load_error.is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn roundtrip_preserves_unknown_desktop_keys() {
        let dir = temp_dir("roundtrip");
        write_settings(
            &dir,
            r#"{"theme":"dark","windowBounds":{"width":1280,"height":800},"onboardingDone":true,"notes":["a","b"],"appearance":{"style":"warm"}}"#,
        );
        let mut store = PreferencesStore::load_from_dir(&dir);
        assert_eq!(store.prefs.theme, "dark");
        assert_eq!(store.prefs.appearance.style, "warm");
        store.prefs.language = "en".into();
        store.set_sidebar_width(300).unwrap();

        let saved: Value = serde_json::from_slice(&fs::read(&dir.join("desktop-settings.json")).unwrap()).unwrap();
        assert_eq!(saved["windowBounds"]["height"], 800);
        assert_eq!(saved["onboardingDone"], true);
        assert_eq!(saved["notes"][1], "b");
        assert_eq!(saved["theme"], "dark");
        assert_eq!(saved["language"], "en");
        assert_eq!(saved["layout"]["sidebarWidth"], 300);

        let reloaded = PreferencesStore::load_from_dir(&dir);
        assert_eq!(reloaded.prefs.extra["windowBounds"]["width"], 1280);
        assert_eq!(reloaded.prefs.theme, "dark");
        assert_eq!(reloaded.prefs.language, "en");
        assert_eq!(reloaded.prefs.layout.sidebar_width, 300);
        assert!(reloaded.last_load_error.is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_json_falls_back_to_default_and_records_load_error() {
        let dir = temp_dir("corrupt");
        write_settings(&dir, "{ this is not json");
        let store = PreferencesStore::load_from_dir(&dir);
        assert_eq!(store.prefs, Preferences::default());
        let error = store.last_load_error.as_deref().unwrap_or_default();
        assert!(error.contains("desktop-settings.json"), "unexpected error: {error}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_reports_failure_with_error_and_recovers_after_success() {
        let dir = temp_dir("save-error");
        let target = dir.join("writable");
        fs::create_dir_all(&target).unwrap();
        // Occupy the `.tmp` path with a directory so the atomic write must fail.
        let blocked = dir.join("blocked");
        fs::create_dir_all(blocked.join("desktop-settings.json.tmp")).unwrap();
        let mut store = PreferencesStore::load_from_dir(&blocked);

        let error = store.save().unwrap_err();
        assert!(store.last_save_error.is_some());
        assert!(store.last_save_error.as_deref().unwrap_or_default().contains("desktop-settings.json.tmp"));
        assert!(error.to_string().contains("desktop-settings.json.tmp"));

        store.path = target.join("desktop-settings.json");
        store.set_theme("dark").unwrap();
        assert!(store.last_save_error.is_none());
        assert_eq!(store.prefs.theme, "dark");
        let saved: Value = serde_json::from_slice(&fs::read(&store.path).unwrap()).unwrap();
        assert_eq!(saved["theme"], "dark");
        assert!(!store.path.with_file_name("desktop-settings.json.tmp").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn setters_validate_whitelists_and_persist() {
        let dir = temp_dir("setters");
        let mut store = PreferencesStore::load_from_dir(&dir);
        assert!(store.set_theme("neon").is_err());
        assert!(store.set_language("fr").is_err());
        assert!(store.set_appearance_style("fancy").is_err());
        assert!(store.set_appearance_font("comic").is_err());
        assert!(store.set_appearance_size("tiny").is_err());
        assert!(store.set_appearance_motion("hyper").is_err());
        assert_eq!(store.prefs.theme, "light");

        store.set_theme("system").unwrap();
        store.set_language("en").unwrap();
        store.set_appearance_style("warm").unwrap();
        store.set_appearance_font("inter").unwrap();
        store.set_appearance_size("large").unwrap();
        store.set_appearance_motion("reduced").unwrap();
        store.set_selected_plan(Some("plan-9".into())).unwrap();
        store.set_composer_defaults(Some("codex".into()), Some("gpt-5".into()), Some("high".into())).unwrap();
        store.set_inspector_width(9999).unwrap();
        store.set_terminal_height(1).unwrap();

        let reloaded = PreferencesStore::load_from_dir(&dir);
        assert_eq!(reloaded.prefs.theme, "system");
        assert_eq!(reloaded.prefs.language, "en");
        assert_eq!(reloaded.prefs.appearance.style, "warm");
        assert_eq!(reloaded.prefs.appearance.font, "inter");
        assert_eq!(reloaded.prefs.appearance.size, "large");
        assert_eq!(reloaded.prefs.appearance.motion, "reduced");
        assert_eq!(reloaded.prefs.selected_plan_id.as_deref(), Some("plan-9"));
        assert_eq!(reloaded.prefs.last_thinking.as_deref(), Some("high"));
        assert_eq!(reloaded.prefs.layout.inspector_width, 520);
        assert_eq!(reloaded.prefs.layout.terminal_height, 240);

        store.set_appearance_font("bricolage").unwrap();
        assert_eq!(
            PreferencesStore::load_from_dir(&dir).prefs.appearance.font,
            "bricolage"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_font_families_maps_whitelisted_and_unknown_values() {
        assert_eq!(resolve_font_families("system"), ("Inter", "Inter"));
        assert_eq!(resolve_font_families("inter"), ("Inter", "Inter"));
        assert_eq!(
            resolve_font_families("bricolage"),
            ("Inter", "Bricolage Grotesque")
        );
        assert_eq!(resolve_font_families("unknown"), ("Inter", "Inter"));
        assert_eq!(resolve_font_families(""), ("Inter", "Inter"));
    }

    #[test]
    fn effective_dark_follows_explicit_theme_and_reads_windows_registry_for_system() {
        let dir = temp_dir("dark");
        let mut store = PreferencesStore::load_from_dir(&dir);
        store.prefs.theme = "dark".into();
        assert!(store.effective_dark());
        store.prefs.theme = "light".into();
        assert!(!store.effective_dark());
        store.prefs.theme = "system".into();
        let expected = registry::apps_use_light_theme().is_some_and(|value| value == 0);
        assert_eq!(store.effective_dark(), expected);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reset_to_defaults_restores_appearance_language_and_hardware() {
        let dir = temp_dir("reset");
        write_settings(
            &dir,
            r#"{"theme":"dark","language":"en","showHardware":false,"windowBounds":{"width":1280},"appearance":{"style":"warm","font":"bricolage","size":"large","motion":"off"}}"#,
        );
        let mut store = PreferencesStore::load_from_dir(&dir);
        store.reset_to_defaults().unwrap();
        assert_eq!(store.prefs.theme, "light");
        assert_eq!(store.prefs.language, "vi");
        assert_eq!(store.prefs.appearance, AppearancePreferences::default());
        assert_eq!(store.prefs.extra.get("showHardware"), Some(&Value::Bool(true)));
        assert_eq!(store.prefs.extra["windowBounds"]["width"], 1280);

        let reloaded = PreferencesStore::load_from_dir(&dir);
        assert_eq!(reloaded.prefs.theme, "light");
        assert_eq!(reloaded.prefs.language, "vi");
        assert_eq!(reloaded.prefs.appearance, AppearancePreferences::default());
        assert_eq!(reloaded.prefs.extra.get("showHardware"), Some(&Value::Bool(true)));
        let _ = fs::remove_dir_all(&dir);
    }
}
