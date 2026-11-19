//! Shared Rust core contract modules: paths, config, IDs, errors, and live bus.

pub mod adapters;
pub mod dashboard_status;
pub mod db_maintenance;
pub mod eval;
pub mod http_server;
pub mod lock;
pub mod migration;
pub mod observability;
pub mod prices;
pub mod process;
pub mod pty_manager;
pub mod quota;
pub mod runner;
pub mod service;
pub mod sqlite;
pub mod store;
pub mod token_meter;
pub mod usage;
pub mod worktree;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::protocol::BusMsg;

#[link(name = "bcrypt")]
unsafe extern "system" {
    fn BCryptGenRandom(
        h_algorithm: *mut c_void,
        pb_buffer: *mut u8,
        cb_buffer: u32,
        dw_flags: u32,
    ) -> i32;
}

const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;

/// Walk ancestors from `manifest_dir` (e.g. `env!("CARGO_MANIFEST_DIR")`) to locate the repo root.
pub(crate) fn find_repo_root_from(manifest_dir: &str) -> Option<PathBuf> {
    Path::new(manifest_dir)
        .ancestors()
        .find(|dir| dir.join("shared").join("model-prices.json").is_file())
        .map(Path::to_path_buf)
}

/// Fill buffer with OS CSPRNG bytes (`BCryptGenRandom`).
pub fn random_bytes(buf: &mut [u8]) -> Result<()> {
    let status = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            buf.as_mut_ptr(),
            buf.len() as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    anyhow::ensure!(status >= 0, "BCryptGenRandom failed with NTSTATUS 0x{:08x}", status as u32);
    Ok(())
}

/// Generate `byte_len * 2` lowercase hex characters.
pub fn random_hex(byte_len: usize) -> Result<String> {
    let mut bytes = vec![0u8; byte_len];
    random_bytes(&mut bytes)?;
    let mut out = String::with_capacity(byte_len * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    Ok(out)
}

/// Generate a RFC-4122 v4 UUID string.
pub fn random_uuid_v4() -> Result<String> {
    let mut b = [0u8; 16];
    random_bytes(&mut b)?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    Ok(format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    ))
}

const BASE36: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";

/// Generate `<prefix>-<6 base36 chars>` matching `server/ids.ts#newId`.
pub fn new_id(prefix: char) -> String {
    let mut bytes = [0u8; 6];
    if random_bytes(&mut bytes).is_err() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        for (i, slot) in bytes.iter_mut().enumerate() {
            *slot = ((nanos >> (i * 8)) & 0xff) as u8;
        }
    }
    let mut out = String::with_capacity(8);
    out.push(prefix);
    out.push('-');
    for b in bytes {
        out.push(BASE36[(b as usize) % BASE36.len()] as char);
    }
    out
}

/// Parity with `server/ids.ts#slugify` (strip Vietnamese/Latin diacritics, `[a-z0-9-]`, max 40, fallback `"plan"`).
pub fn slugify(input: &str) -> String {
    let mut ascii = String::with_capacity(input.len());
    for ch in input.chars() {
        if ('\u{0300}'..='\u{036f}').contains(&ch) {
            continue;
        }
        if let Some(mapped) = fold_latin_char(ch) {
            ascii.push(mapped);
        } else {
            ascii.push(ch);
        }
    }
    let mut slug = String::new();
    let mut pending_dash = false;
    for ch in ascii.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() {
            if pending_dash && !slug.is_empty() {
                slug.push('-');
            }
            pending_dash = false;
            slug.push(lower);
        } else {
            pending_dash = true;
        }
    }
    let mut trimmed = slug.trim_matches('-').chars().take(40).collect::<String>();
    while trimmed.ends_with('-') {
        trimmed.pop();
    }
    if trimmed.is_empty() {
        "plan".to_string()
    } else {
        trimmed
    }
}

fn fold_latin_char(ch: char) -> Option<char> {
    match ch {
        'à' | 'á' | 'ả' | 'ã' | 'ạ' | 'ă' | 'ằ' | 'ắ' | 'ẳ' | 'ẵ' | 'ặ' | 'â' | 'ầ' | 'ấ' | 'ẩ' | 'ẫ' | 'ậ' | 'ä' | 'å' => Some('a'),
        'À' | 'Á' | 'Ả' | 'Ã' | 'Ạ' | 'Ă' | 'Ằ' | 'Ắ' | 'Ẳ' | 'Ẵ' | 'Ặ' | 'Â' | 'Ầ' | 'Ấ' | 'Ẩ' | 'Ẫ' | 'Ậ' | 'Ä' | 'Å' => Some('A'),
        'đ' => Some('d'),
        'Đ' => Some('D'),
        'è' | 'é' | 'ẻ' | 'ẽ' | 'ẹ' | 'ê' | 'ề' | 'ế' | 'ể' | 'ễ' | 'ệ' | 'ë' => Some('e'),
        'È' | 'É' | 'Ẻ' | 'Ẽ' | 'Ẹ' | 'Ê' | 'Ề' | 'Ế' | 'Ể' | 'Ễ' | 'Ệ' | 'Ë' => Some('E'),
        'ì' | 'í' | 'ỉ' | 'ĩ' | 'ị' | 'î' | 'ï' => Some('i'),
        'Ì' | 'Í' | 'Ỉ' | 'Ĩ' | 'Ị' | 'Î' | 'Ï' => Some('I'),
        'ò' | 'ó' | 'ỏ' | 'õ' | 'ọ' | 'ô' | 'ồ' | 'ố' | 'ổ' | 'ỗ' | 'ộ' | 'ơ' | 'ờ' | 'ớ' | 'ở' | 'ỡ' | 'ợ' | 'ö' | 'ø' => Some('o'),
        'Ò' | 'Ó' | 'Ỏ' | 'Õ' | 'Ọ' | 'Ô' | 'Ồ' | 'Ố' | 'Ổ' | 'Ỗ' | 'Ộ' | 'Ơ' | 'Ờ' | 'Ớ' | 'Ở' | 'Ỡ' | 'Ợ' | 'Ö' | 'Ø' => Some('O'),
        'ù' | 'ú' | 'ủ' | 'ũ' | 'ụ' | 'ư' | 'ừ' | 'ứ' | 'ử' | 'ữ' | 'ự' | 'û' | 'ü' => Some('u'),
        'Ù' | 'Ú' | 'Ủ' | 'Ũ' | 'Ụ' | 'Ư' | 'Ừ' | 'Ứ' | 'Ử' | 'Ữ' | 'Ự' | 'Û' | 'Ü' => Some('U'),
        'ỳ' | 'ý' | 'ỷ' | 'ỹ' | 'ỵ' | 'ÿ' => Some('y'),
        'Ỳ' | 'Ý' | 'Ỷ' | 'Ỹ' | 'Ỵ' | 'Ÿ' => Some('Y'),
        'ñ' => Some('n'),
        'Ñ' => Some('N'),
        'ç' => Some('c'),
        'Ç' => Some('C'),
        _ => None,
    }
}

/// Epoch milliseconds matching JS `Date.now()`.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorCode {
    NotFound,
    BadRequest,
    AgentUnavailable,
    Conflict,
    InvalidState,
    DbCorrupt,
    Internal,
}

impl ErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotFound => "not_found",
            Self::BadRequest => "bad_request",
            Self::AgentUnavailable => "agent_unavailable",
            Self::Conflict => "conflict",
            Self::InvalidState => "invalid_state",
            Self::DbCorrupt => "db_corrupt",
            Self::Internal => "internal_error",
        }
    }

    pub fn http_status(self) -> u16 {
        match self {
            Self::NotFound => 404,
            Self::BadRequest => 400,
            Self::AgentUnavailable | Self::Conflict | Self::InvalidState => 409,
            Self::DbCorrupt => 503,
            Self::Internal => 500,
        }
    }
}

#[derive(Clone, Debug)]
pub struct FleetError {
    pub code: ErrorCode,
    pub message: String,
}

impl FleetError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn not_found(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::NotFound, msg)
    }

    pub fn bad_request(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::BadRequest, msg)
    }

    pub fn invalid_state(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidState, msg)
    }

    pub fn conflict(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::Conflict, msg)
    }

    pub fn agent_unavailable(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::AgentUnavailable, msg)
    }

    pub fn internal(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::Internal, msg)
    }
}

impl fmt::Display for FleetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code.as_str(), self.message)
    }
}

impl std::error::Error for FleetError {}

impl From<anyhow::Error> for FleetError {
    fn from(value: anyhow::Error) -> Self {
        if let Some(fe) = value.downcast_ref::<FleetError>() {
            return fe.clone();
        }
        Self::internal(value.to_string())
    }
}

/// Profile filesystem paths (`server/paths.ts`).
#[derive(Clone, Debug)]
pub struct CorePaths {
    pub data_dir: PathBuf,
}

impl CorePaths {
    pub fn resolve_default() -> Result<Self> {
        if let Ok(explicit) = std::env::var("FLEET_DATA_DIR")
            && !explicit.trim().is_empty()
        {
            return Self::from_dir(PathBuf::from(explicit.trim()));
        }
        let local_app_data = std::env::var("LOCALAPPDATA")
            .context("Neither FLEET_DATA_DIR nor LOCALAPPDATA is set")?;
        Self::from_dir(PathBuf::from(local_app_data).join("AgentFleetDesktop"))
    }

    pub fn native_default_dir() -> Result<PathBuf> {
        Self::native_default_dir_from(
            non_empty_env_path("FLEET_NATIVE_DATA_DIR"),
            non_empty_env_path("LOCALAPPDATA"),
            user_home_dir(),
        )
    }

    fn native_default_dir_from(
        explicit: Option<PathBuf>,
        local_app_data: Option<PathBuf>,
        home: Option<PathBuf>,
    ) -> Result<PathBuf> {
        if let Some(dir) = explicit {
            return Ok(dir);
        }
        let base = local_app_data
            .or_else(|| home.map(|h| h.join("AppData").join("Local")))
            .context("Neither LOCALAPPDATA nor USERPROFILE is set")?;
        Ok(base.join("AgentFleetNative"))
    }

    pub fn resolve_native_default() -> Result<Self> {
        Self::from_dir(Self::native_default_dir()?)
    }

    pub fn from_dir(dir: PathBuf) -> Result<Self> {
        fs::create_dir_all(&dir)?;
        Ok(Self { data_dir: dir })
    }

    pub fn db(&self) -> PathBuf {
        self.data_dir.join("fleet.db")
    }

    pub fn backups_dir(&self) -> PathBuf {
        self.data_dir.join("backups")
    }

    pub fn migration_manifest(&self) -> PathBuf {
        self.data_dir.join("migration-manifest.json")
    }

    pub fn token(&self) -> PathBuf {
        if let Ok(explicit) = std::env::var("FLEET_TOKEN_FILE")
            && !explicit.trim().is_empty()
        {
            return PathBuf::from(explicit.trim());
        }
        self.data_dir.join("token")
    }

    pub fn config(&self) -> PathBuf {
        self.data_dir.join("fleet.config.json")
    }

    pub fn pid_file(&self) -> PathBuf {
        self.data_dir.join("server.pid")
    }

    pub fn server_info(&self) -> PathBuf {
        self.data_dir.join("server.json")
    }

    pub fn lock_file(&self) -> PathBuf {
        self.data_dir.join("core.lock")
    }

    pub fn model_catalog(&self) -> PathBuf {
        self.data_dir.join("model-catalog.json")
    }

    pub fn model_prices(&self) -> PathBuf {
        self.data_dir.join("model-prices.json")
    }

    pub fn connection_history(&self) -> PathBuf {
        self.data_dir.join("connection-history.json")
    }

    pub fn terminal_workspace(&self, agent: &str) -> PathBuf {
        let dir = self.data_dir.join("terminal-workspaces").join(agent);
        let _ = fs::create_dir_all(&dir);
        dir
    }

    pub fn agy_status_workspace(&self) -> PathBuf {
        let dir = self.data_dir.join("status-workspaces").join("agy");
        let _ = fs::create_dir_all(&dir);
        dir
    }

    /// Build the run log path without creating the parent `logs` directory.
    pub fn log_file_path(&self, run_id: &str) -> PathBuf {
        self.data_dir.join("logs").join(format!("{run_id}.jsonl"))
    }

    pub fn log_file(&self, run_id: &str) -> PathBuf {
        let dir = self.data_dir.join("logs");
        let _ = fs::create_dir_all(&dir);
        self.log_file_path(run_id)
    }

    pub fn brief_file(&self, run_id: &str) -> PathBuf {
        let dir = self.data_dir.join("briefs");
        let _ = fs::create_dir_all(&dir);
        dir.join(format!("{run_id}.md"))
    }

    pub fn worktree_dir(&self, repo_path: &Path, task_id: &str) -> PathBuf {
        let repo_name = repo_path
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("repo");
        self.data_dir.join("worktrees").join(repo_name).join(task_id)
    }

    pub fn read_or_create_token(&self) -> Result<String> {
        let path = self.token();
        if path.exists() {
            let existing = fs::read_to_string(&path)?.trim().to_string();
            if !existing.is_empty() {
                return Ok(existing);
            }
        }
        let token = random_hex(16)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&path, &token)?;
        Ok(token)
    }

    pub fn load_config(&self) -> Result<FleetConfig> {
        let path = self.config();
        if !path.exists() {
            let cfg = config_with_defaults(&serde_json::json!({}));
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            let rendered = serde_json::to_string_pretty(&cfg)? + "\n";
            fs::write(&path, rendered)?;
            return Ok(cfg);
        }
        let raw = fs::read_to_string(&path)?;
        let value = serde_json::from_str::<serde_json::Value>(&raw).unwrap_or_else(|_| serde_json::json!({}));
        Ok(config_with_defaults(&value))
    }
}

fn is_batch_script(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".cmd") || lower.ends_with(".bat")
}

fn where_exe_in(
    name: &str,
    path_var: Option<&std::ffi::OsStr>,
    pathext_var: Option<&str>,
) -> Option<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path_val = path_var?;
    let has_ext = Path::new(trimmed).extension().is_some();
    if has_ext {
        if is_batch_script(trimmed) {
            return None;
        }
        for dir in std::env::split_paths(path_val) {
            if dir.as_os_str().is_empty() {
                continue;
            }
            let candidate = dir.join(trimmed);
            if candidate.is_file() {
                return Some(candidate.to_string_lossy().into_owned());
            }
        }
        return None;
    }

    let raw_exts = pathext_var
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(".com;.exe");
    let exts: Vec<String> = raw_exts
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            let lower = s.to_ascii_lowercase();
            if lower.starts_with('.') {
                lower
            } else {
                format!(".{lower}")
            }
        })
        .filter(|ext| !is_batch_script(ext))
        .collect();
    if exts.is_empty() {
        return None;
    }

    for dir in std::env::split_paths(path_val) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        for ext in &exts {
            let candidate = dir.join(format!("{trimmed}{ext}"));
            if candidate.is_file() {
                return Some(candidate.to_string_lossy().into_owned());
            }
        }
    }
    None
}

fn where_exe(name: &str) -> Option<String> {
    let path_var = std::env::var_os("PATH");
    let pathext_var = std::env::var("PATHEXT").ok();
    where_exe_in(name, path_var.as_deref(), pathext_var.as_deref())
}

fn known_agent_paths(agent: &str) -> Vec<PathBuf> {
    let profile = user_home_dir();
    let local_app_data = non_empty_env_path("LOCALAPPDATA")
        .or_else(|| profile.as_ref().map(|h| h.join("AppData").join("Local")));
    match agent {
        "codex" => local_app_data
            .map(|l| vec![l.join("Programs").join("OpenAI").join("Codex").join("bin").join("codex.exe")])
            .unwrap_or_default(),
        "qodercli" => profile
            .map(|h| vec![h.join(".qoder").join("bin").join("qodercli").join("qodercli.exe")])
            .unwrap_or_default(),
        "agy" => local_app_data
            .map(|l| vec![l.join("agy").join("bin").join("agy.exe")])
            .unwrap_or_default(),
        "opencode" => local_app_data
            .map(|l| vec![l.join("Programs").join("ai.opencode.desktop").join("resources").join("opencode-cli.exe")])
            .unwrap_or_default(),
        "dsh" => local_app_data
            .map(|l| vec![l.join("Programs").join("DeepSeek Harness").join("DeepSeek Harness.exe")])
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// Locate an agent executable (`PATH` + `PATHEXT` first skipping `.cmd`/`.bat`, then known install paths).
pub fn detect_bin(agent: &str) -> Option<String> {
    if agent == "fake" {
        return std::env::current_exe().ok().map(|p| p.to_string_lossy().into_owned());
    }
    if let Some(found) = where_exe(agent) {
        return Some(found);
    }
    for candidate in known_agent_paths(agent) {
        if candidate.exists() {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    None
}

fn default_key_pool_config() -> Option<String> {
    user_home_dir().map(|h| {
        h.join(".config")
            .join("opencode")
            .join("key-pool.json")
            .to_string_lossy()
            .into_owned()
    })
}

fn config_with_defaults(raw: &serde_json::Value) -> FleetConfig {
    let as_usize = |v: Option<&serde_json::Value>, fallback: usize| -> usize {
        v.and_then(|v| v.as_f64())
            .filter(|n| n.is_finite() && *n >= 0.0)
            .map(|n| n as usize)
            .unwrap_or(fallback)
    };
    let as_f64 = |v: Option<&serde_json::Value>, fallback: f64| -> f64 {
        v.and_then(|v| v.as_f64())
            .filter(|n| n.is_finite())
            .unwrap_or(fallback)
    };
    let as_non_negative = |v: Option<&serde_json::Value>, fallback: f64| -> f64 {
        v.and_then(|v| v.as_f64())
            .filter(|n| n.is_finite() && *n >= 0.0)
            .unwrap_or(fallback)
    };
    let as_str_non_empty = |v: Option<&serde_json::Value>| -> Option<String> {
        v.and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let raw_agents = raw.get("agents").and_then(|v| v.as_object());
    let mut agents = BTreeMap::new();
    for id in ["codex", "qodercli", "agy", "opencode", "dsh"] {
        let entry = raw_agents.and_then(|m| m.get(id)).and_then(|v| v.as_object());
        let has_bin = entry.is_some_and(|e| e.contains_key("bin"));
        let bin = if has_bin {
            as_str_non_empty(entry.and_then(|e| e.get("bin")))
        } else {
            detect_bin(id)
        };
        let max_parallel = as_usize(entry.and_then(|e| e.get("maxParallel")), 2).max(1);
        let extra_args = entry
            .and_then(|e| e.get("extraArgs"))
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| item.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        agents.insert(
            id.to_string(),
            AgentConfig {
                bin,
                max_parallel,
                extra_args,
            },
        );
    }
    let timeouts_raw = raw.get("timeouts");
    let key_pool_config = as_str_non_empty(
        raw.get("dashboard")
            .and_then(|d| d.get("opencode"))
            .and_then(|o| o.get("keyPoolConfig")),
    )
    .or_else(default_key_pool_config);
    FleetConfig {
        port: u16::try_from(as_usize(raw.get("port"), 4500)).unwrap_or(4500),
        agents,
        max_parallel_total: as_usize(raw.get("maxParallelTotal"), 4),
        timeouts: TimeoutConfig {
            total_min: as_f64(timeouts_raw.and_then(|t| t.get("totalMin")), 60.0),
            idle_min: as_f64(timeouts_raw.and_then(|t| t.get("idleMin")), 10.0),
            network_min: Some(as_non_negative(
                timeouts_raw.and_then(|t| t.get("networkMin")),
                5.0,
            )),
        },
        dashboard: DashboardConfig {
            opencode: DashboardOpenCodeConfig { key_pool_config },
        },
    }
}

fn non_empty_env_path(key: &str) -> Option<PathBuf> {
    std::env::var(key)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

pub fn user_home_dir() -> Option<PathBuf> {
    non_empty_env_path("USERPROFILE").or_else(|| non_empty_env_path("HOME"))
}

pub fn resolve_codex_home() -> Option<PathBuf> {
    non_empty_env_path("CODEX_HOME").or_else(|| user_home_dir().map(|h| h.join(".codex")))
}

pub fn resolve_dsh_home() -> Option<PathBuf> {
    non_empty_env_path("DSH_HOME").or_else(|| user_home_dir().map(|h| h.join(".dsh")))
}

pub fn resolve_opencode_config() -> Option<PathBuf> {
    non_empty_env_path("OPENCODE_CONFIG").or_else(|| {
        user_home_dir().map(|h| h.join(".config").join("opencode").join("opencode.json"))
    })
}

/// Convert UNIX epoch milliseconds to local `YYYY-MM-DD` (Windows local timezone parity with JS Date).
pub fn local_day_from_ms(epoch_ms: u64) -> String {
    #[repr(C)]
    #[allow(non_snake_case)]
    struct SystemTimeWin {
        wYear: u16,
        wMonth: u16,
        wDayOfWeek: u16,
        wDay: u16,
        wHour: u16,
        wMinute: u16,
        wSecond: u16,
        wMilliseconds: u16,
    }
    #[repr(C)]
    #[allow(non_snake_case)]
    struct FileTime {
        dwLowDateTime: u32,
        dwHighDateTime: u32,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn FileTimeToSystemTime(ft: *const FileTime, st: *mut SystemTimeWin) -> i32;
        fn SystemTimeToTzSpecificLocalTime(
            tz: *const c_void,
            utc: *const SystemTimeWin,
            local: *mut SystemTimeWin,
        ) -> i32;
    }
    // Windows FILETIME starts at 1601-01-01 in 100-ns intervals (11_644_473_600 s before UNIX epoch).
    let ticks = (epoch_ms / 1000).saturating_add(11_644_473_600).saturating_mul(10_000_000)
        .saturating_add((epoch_ms % 1000).saturating_mul(10_000));
    let ft = FileTime {
        dwLowDateTime: (ticks & 0xffff_ffff) as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut utc = SystemTimeWin { wYear: 0, wMonth: 0, wDayOfWeek: 0, wDay: 0, wHour: 0, wMinute: 0, wSecond: 0, wMilliseconds: 0 };
    let mut local = SystemTimeWin { wYear: 0, wMonth: 0, wDayOfWeek: 0, wDay: 0, wHour: 0, wMinute: 0, wSecond: 0, wMilliseconds: 0 };
    unsafe {
        if FileTimeToSystemTime(&ft, &mut utc) != 0 {
            if SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) != 0 {
                return format!("{:04}-{:02}-{:02}", local.wYear, local.wMonth, local.wDay);
            }
            return format!("{:04}-{:02}-{:02}", utc.wYear, utc.wMonth, utc.wDay);
        }
    }
    "1970-01-01".to_string()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentConfig {
    #[serde(default)]
    pub bin: Option<String>,
    #[serde(default = "default_agent_parallel")]
    pub max_parallel: usize,
    #[serde(default)]
    pub extra_args: Vec<String>,
}

fn default_agent_parallel() -> usize {
    2
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            bin: None,
            max_parallel: 2,
            extra_args: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimeoutConfig {
    #[serde(default = "default_total_min")]
    pub total_min: f64,
    #[serde(default = "default_idle_min")]
    pub idle_min: f64,
    #[serde(default = "default_network_min")]
    pub network_min: Option<f64>,
}

fn default_total_min() -> f64 {
    60.0
}
fn default_idle_min() -> f64 {
    10.0
}
fn default_network_min() -> Option<f64> {
    Some(5.0)
}

impl Default for TimeoutConfig {
    fn default() -> Self {
        Self {
            total_min: 60.0,
            idle_min: 10.0,
            network_min: Some(5.0),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardOpenCodeConfig {
    #[serde(default)]
    pub key_pool_config: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardConfig {
    #[serde(default)]
    pub opencode: DashboardOpenCodeConfig,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FleetConfig {
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default = "default_agents")]
    pub agents: BTreeMap<String, AgentConfig>,
    #[serde(default = "default_max_parallel_total")]
    pub max_parallel_total: usize,
    #[serde(default)]
    pub timeouts: TimeoutConfig,
    #[serde(default)]
    pub dashboard: DashboardConfig,
}

fn default_port() -> u16 {
    4500
}
fn default_max_parallel_total() -> usize {
    4
}
fn default_agents() -> BTreeMap<String, AgentConfig> {
    let mut map = BTreeMap::new();
    for id in ["codex", "qodercli", "agy", "opencode", "dsh"] {
        map.insert(id.to_string(), AgentConfig::default());
    }
    map
}

impl Default for FleetConfig {
    fn default() -> Self {
        Self {
            port: 4500,
            agents: default_agents(),
            max_parallel_total: 4,
            timeouts: TimeoutConfig::default(),
            dashboard: DashboardConfig::default(),
        }
    }
}

/// Thread-safe event bus broadcasting `BusMsg` to wait listeners and WS clients.
#[derive(Clone, Default)]
pub struct CoreBus {
    subscribers: Arc<Mutex<Vec<(u64, std::sync::mpsc::Sender<BusMsg>)>>>,
    next_id: Arc<Mutex<u64>>,
}

impl CoreBus {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn subscribe(&self) -> (u64, std::sync::mpsc::Receiver<BusMsg>) {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut next = self.next_id.lock().unwrap_or_else(|e| e.into_inner());
        *next += 1;
        let id = *next;
        drop(next);
        self.subscribers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((id, tx));
        (id, rx)
    }

    pub fn unsubscribe(&self, id: u64) {
        let mut subs = self.subscribers.lock().unwrap_or_else(|e| e.into_inner());
        subs.retain(|(sub_id, _)| *sub_id != id);
    }

    pub fn emit(&self, msg: BusMsg) {
        let mut subs = self.subscribers.lock().unwrap_or_else(|e| e.into_inner());
        subs.retain(|(_, tx)| tx.send(msg.clone()).is_ok());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_with_defaults_preserves_explicit_null_and_zero_network() {
        let parsed = config_with_defaults(&serde_json::json!({
            "maxParallelTotal": 0,
            "agents": { "codex": { "bin": null, "maxParallel": 3 } },
            "timeouts": { "networkMin": 0 }
        }));
        assert_eq!(parsed.max_parallel_total, 0);
        assert_eq!(parsed.agents["codex"].bin, None);
        assert_eq!(parsed.agents["codex"].max_parallel, 3);
        assert_eq!(parsed.timeouts.network_min, Some(0.0));
        assert!(parsed.dashboard.opencode.key_pool_config.is_some());
    }

    #[test]
    fn native_default_paths_and_backup_helpers() {
        let dir = CorePaths::native_default_dir_from(
            None,
            Some(PathBuf::from(r"C:\Users\Alice\AppData\Local")),
            None,
        )
        .unwrap();
        assert_eq!(dir, PathBuf::from(r"C:\Users\Alice\AppData\Local\AgentFleetNative"));

        let fallback = CorePaths::native_default_dir_from(
            None,
            None,
            Some(PathBuf::from(r"C:\Users\Alice")),
        )
        .unwrap();
        assert_eq!(fallback, PathBuf::from(r"C:\Users\Alice\AppData\Local\AgentFleetNative"));

        let explicit = CorePaths::native_default_dir_from(
            Some(PathBuf::from(r"D:\CustomNative")),
            Some(PathBuf::from(r"C:\Ignored")),
            None,
        )
        .unwrap();
        assert_eq!(explicit, PathBuf::from(r"D:\CustomNative"));

        let paths = CorePaths { data_dir: PathBuf::from(r"D:\Profiles\Native") };
        assert_eq!(paths.backups_dir(), PathBuf::from(r"D:\Profiles\Native\backups"));
        assert_eq!(
            paths.migration_manifest(),
            PathBuf::from(r"D:\Profiles\Native\migration-manifest.json")
        );
    }

    #[test]
    fn where_exe_in_skips_cmd_bat_and_resolves_fast_without_spawns() {
        let root = std::env::temp_dir().join(format!(
            "fleet-where-test-{}-{}",
            std::process::id(),
            new_id('w')
        ));
        let dir1 = root.join("dir1");
        let dir2 = root.join("dir2");
        fs::create_dir_all(&dir1).unwrap();
        fs::create_dir_all(&dir2).unwrap();

        fs::write(dir1.join("tool.cmd"), "@echo off\n").unwrap();
        fs::write(dir1.join("tool.bat"), "@echo off\n").unwrap();
        fs::write(dir1.join("onlybat.bat"), "@echo off\n").unwrap();
        let expected_exe = dir2.join("tool.exe");
        fs::write(&expected_exe, b"MZ").unwrap();

        let joined_path = std::env::join_paths([&dir1, &dir2]).unwrap();
        assert_eq!(
            where_exe_in("tool", Some(&joined_path), Some(".COM;.CMD;.BAT;.EXE")),
            Some(expected_exe.to_string_lossy().into_owned())
        );
        assert_eq!(
            where_exe_in("tool", Some(&joined_path), None),
            Some(expected_exe.to_string_lossy().into_owned())
        );
        assert_eq!(
            where_exe_in("onlybat", Some(&joined_path), Some(".BAT;.CMD;.EXE")),
            None
        );
        assert_eq!(
            where_exe_in("tool.cmd", Some(&joined_path), Some(".EXE")),
            None
        );
        assert_eq!(
            where_exe_in("tool.exe", Some(&joined_path), Some(".EXE")),
            Some(expected_exe.to_string_lossy().into_owned())
        );

        let started = std::time::Instant::now();
        for _ in 0..25 {
            assert_eq!(
                where_exe_in("tool", Some(&joined_path), Some(".COM;.EXE;.BAT;.CMD")),
                Some(expected_exe.to_string_lossy().into_owned())
            );
        }
        let elapsed = started.elapsed();
        assert!(
            elapsed < std::time::Duration::from_millis(50),
            "25 PATH lookups took too long: {elapsed:?}"
        );

        let _ = fs::remove_dir_all(&root);
    }
}
