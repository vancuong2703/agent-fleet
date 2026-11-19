//! HTTP client, server discovery, instance pinning, and token mismatch diagnostics (`cli/client.ts`).

use std::env;
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use anyhow::{Context, Result, anyhow, bail};
use reqwest::{Method, Url, blocking::Client, header, redirect::Policy};
use serde_json::{Value, json};

use agent_fleet_core::core::CorePaths;
use agent_fleet_core::win_pty;

use crate::format::{encode_uri_component, normalize_path_lexical, ps_quote};

#[cfg(windows)]
pub(crate) const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
pub(crate) const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

pub(crate) const DEFAULT_SERVER_START_TIMEOUT_MS: u64 = 10_000;

#[allow(dead_code)]
#[derive(Debug)]
pub(crate) struct ApiError {
    pub(crate) status: u16,
    pub(crate) body: Value,
    pub(crate) message: String,
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ApiError {}

pub(crate) fn print_json(value: &Value) -> Result<()> {
    let rendered = serde_json::to_string_pretty(value)?;
    println!("{rendered}");
    let _ = io::stdout().flush();
    Ok(())
}

pub(crate) fn output_value(
    json_mode: bool,
    value: &Value,
    human: impl FnOnce() -> Result<()>,
) -> Result<()> {
    if json_mode {
        print_json(value)
    } else {
        human()
    }
}

// ---------------------------------------------------------------------------
// Client Tool Identification & Header Helpers
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClientTool {
    pub tool_id: &'static str,
    pub tool_name: &'static str,
}

fn non_empty_var(get: &impl Fn(&str) -> Option<String>, key: &str) -> Option<String> {
    get(key).filter(|v| !v.is_empty())
}

pub fn detect_client_tool_from<F>(get: F) -> ClientTool
where
    F: Fn(&str) -> Option<String>,
{
    if let Some(raw) = get("FLEET_CLIENT_TOOL") {
        let trimmed = raw.trim().to_ascii_lowercase();
        if !trimmed.is_empty() {
            return match trimmed.as_str() {
                "agy" | "antigravity" => ClientTool {
                    tool_id: "agy",
                    tool_name: "Antigravity CLI",
                },
                "codex" => ClientTool {
                    tool_id: "codex",
                    tool_name: "Codex CLI",
                },
                "qoder" | "qodercli" => ClientTool {
                    tool_id: "qodercli",
                    tool_name: "Qoder CLI",
                },
                "opencode" => ClientTool {
                    tool_id: "opencode",
                    tool_name: "OpenCode",
                },
                "dsh" | "deepseek" => ClientTool {
                    tool_id: "dsh",
                    tool_name: "DeepSeek Harness",
                },
                "claude" => ClientTool {
                    tool_id: "claude",
                    tool_name: "Claude Code",
                },
                "powershell" | "pwsh" => ClientTool {
                    tool_id: "powershell",
                    tool_name: "PowerShell / Terminal",
                },
                _ => ClientTool {
                    tool_id: "unknown",
                    tool_name: "Fleet CLI",
                },
            };
        }
    }

    let term_is_agy = get("TERM_PROGRAM")
        .is_some_and(|v| v.to_ascii_lowercase().contains("antigravity"));
    if non_empty_var(&get, "ANTIGRAVITY_CLI_ALIAS").is_some()
        || non_empty_var(&get, "ANTIGRAVITY_AGENT").is_some()
        || non_empty_var(&get, "AGY_ACCOUNT").is_some()
        || term_is_agy
    {
        return ClientTool {
            tool_id: "agy",
            tool_name: "Antigravity CLI",
        };
    }

    if non_empty_var(&get, "CODEX_SANDBOX").is_some()
        || non_empty_var(&get, "CODEX_THREAD_ID").is_some()
        || non_empty_var(&get, "CODEX_CI").is_some()
        || non_empty_var(&get, "CODEX_HOME").is_some()
    {
        return ClientTool {
            tool_id: "codex",
            tool_name: "Codex CLI",
        };
    }

    if non_empty_var(&get, "QODER_CLI").is_some()
        || non_empty_var(&get, "QODER_SESSION_ID").is_some()
        || non_empty_var(&get, "QODER_HOME").is_some()
    {
        return ClientTool {
            tool_id: "qodercli",
            tool_name: "Qoder CLI",
        };
    }

    if non_empty_var(&get, "OPENCODE").is_some()
        || non_empty_var(&get, "OPENCODE_SESSION_ID").is_some()
        || non_empty_var(&get, "OPENCODE_SERVER").is_some()
    {
        return ClientTool {
            tool_id: "opencode",
            tool_name: "OpenCode",
        };
    }

    if non_empty_var(&get, "CLAUDECODE").is_some()
        || non_empty_var(&get, "CLAUDE_CODE_ENTRYPOINT").is_some()
    {
        return ClientTool {
            tool_id: "claude",
            tool_name: "Claude Code",
        };
    }

    ClientTool {
        tool_id: "powershell",
        tool_name: "PowerShell / Terminal",
    }
}

pub fn detect_client_tool() -> ClientTool {
    detect_client_tool_from(|key| env::var(key).ok())
}

fn is_fleet_cli_entry(entry: &str) -> bool {
    let base = entry.rsplit(['/', '\\']).next().unwrap_or(entry);
    matches!(
        base.to_ascii_lowercase().as_str(),
        "fleet" | "fleet.exe" | "fleet.ts" | "fleet.js" | "fleet.mjs" | "fleet.cjs"
    )
}

pub fn format_cli_command(entry: &str, args: &[String], route: &str) -> String {
    if is_fleet_cli_entry(entry) && !args.is_empty() {
        format!("fleet {}", args.join(" ")).chars().take(160).collect()
    } else {
        route.to_string()
    }
}

fn current_cli_command(route: &str) -> String {
    let mut it = env::args();
    let entry = it.next().unwrap_or_default();
    let args: Vec<String> = it.collect();
    format_cli_command(&entry, &args, route)
}

// ---------------------------------------------------------------------------
// Server Discovery, Instance Pinning & Token Mismatch
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerInfo {
    pub url: String,
    pub port: Option<u16>,
    pub instance_id: String,
    pub pid: Option<u32>,
    #[allow(dead_code)]
    pub started_at: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HealthProbe {
    pub ok: bool,
    pub instance_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TokenMismatchInfo {
    pub shadow_files: Vec<String>,
    pub real_token_path: String,
    #[allow(dead_code)]
    pub unc_token_path: Option<String>,
    pub powershell: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionInfo {
    pub url: String,
    pub instance_id: Option<String>,
    pub pinned: bool,
    pub instance_pinned: bool,
    pub token_source: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectInfoResult {
    pub url: String,
    pub instance_id: String,
    pub pid: Option<u32>,
    pub port: u16,
    pub data_dir: String,
    #[allow(dead_code)]
    pub source: &'static str,
    pub authenticated: bool,
}

pub fn validate_loopback_url(raw_url: &str) -> Option<String> {
    let url = Url::parse(raw_url).ok()?;
    if url.scheme() != "http"
        || url.host_str() != Some("127.0.0.1")
        || !url.username().is_empty()
        || url.password().is_some()
        || (url.path() != "/" && !url.path().is_empty())
        || url.query().is_some()
        || url.fragment().is_some()
        || url.port() == Some(0)
    {
        return None;
    }
    Some(url.origin().ascii_serialization())
}

fn port_from_origin(origin: &str) -> u16 {
    Url::parse(origin)
        .ok()
        .and_then(|u| u.port_or_known_default())
        .unwrap_or(80)
}

pub(crate) fn resolve_paths() -> Result<CorePaths> {
    if let Ok(paths) = CorePaths::resolve_default() {
        return Ok(paths);
    }
    if let Ok(profile) = env::var("USERPROFILE") {
        let trimmed = profile.trim();
        if !trimmed.is_empty() {
            return CorePaths::from_dir(
                PathBuf::from(trimmed)
                    .join("AppData")
                    .join("Local")
                    .join("AgentFleetDesktop"),
            );
        }
    }
    CorePaths::resolve_default()
}

fn pinned_server() -> Result<Option<String>> {
    let raw = match env::var("FLEET_SERVER_URL") {
        Ok(v) if !v.is_empty() => v,
        _ => return Ok(None),
    };
    let Some(origin) = validate_loopback_url(&raw) else {
        bail!("FLEET_SERVER_URL must be an HTTP loopback origin");
    };
    Ok(Some(origin))
}

fn pinned_instance() -> Option<String> {
    env::var("FLEET_SERVER_INSTANCE")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub fn read_server_info(dir: &Path) -> Option<ServerInfo> {
    let file = dir.join("server.json");
    let content = fs::read_to_string(file).ok()?;
    let data: Value = serde_json::from_str(&content).ok()?;
    let obj = data.as_object()?;
    let raw_url = obj.get("url")?.as_str()?;
    let instance_id = obj.get("instanceId")?.as_str()?.to_string();
    if instance_id.is_empty() {
        return None;
    }
    let origin = validate_loopback_url(raw_url)?;
    let port = obj
        .get("port")
        .and_then(|v| v.as_u64())
        .and_then(|p| u16::try_from(p).ok())
        .filter(|p| *p >= 1)
        .or_else(|| Url::parse(&origin).ok().and_then(|u| u.port()));
    let pid = obj
        .get("pid")
        .and_then(|v| v.as_u64())
        .and_then(|p| u32::try_from(p).ok())
        .filter(|p| *p > 0);
    let started_at = obj
        .get("startedAt")
        .and_then(|v| v.as_u64())
        .filter(|s| *s > 0);

    Some(ServerInfo {
        url: origin,
        port,
        instance_id,
        pid,
        started_at,
    })
}

fn live_server_info(paths: &CorePaths) -> Option<ServerInfo> {
    let info = read_server_info(&paths.data_dir)?;
    if info.pid.is_none_or(win_pty::is_pid_alive) {
        Some(info)
    } else {
        None
    }
}

fn plain_http_client() -> Result<Client> {
    Client::builder()
        .no_proxy()
        .redirect(Policy::none())
        .timeout(None)
        .build()
        .context("Failed to build HTTP client")
}

/// Only a JSON body identifying an Agent Fleet server counts; no auth headers are sent.
pub fn probe_health(base_url: &str, timeout_ms: u64) -> HealthProbe {
    let Ok(client) = plain_http_client() else {
        return HealthProbe {
            ok: false,
            instance_id: None,
        };
    };
    let timeout = Duration::from_millis(timeout_ms.max(1));
    let Ok(resp) = client
        .get(format!("{}/api/health", base_url.trim_end_matches('/')))
        .timeout(timeout)
        .send()
    else {
        return HealthProbe {
            ok: false,
            instance_id: None,
        };
    };
    if !resp.status().is_success() {
        return HealthProbe {
            ok: false,
            instance_id: None,
        };
    }
    let Ok(body) = resp.json::<Value>() else {
        return HealthProbe {
            ok: false,
            instance_id: None,
        };
    };
    if body["ok"].as_bool() != Some(true) || body["service"].as_str() != Some("agent-fleet") {
        return HealthProbe {
            ok: false,
            instance_id: None,
        };
    }
    HealthProbe {
        ok: true,
        instance_id: body["instanceId"].as_str().map(str::to_owned),
    }
}

pub fn instance_mismatch_message(expected: &str, actual: Option<&str>) -> String {
    format!(
        "Connected to a different Fleet session: expected instance {expected}, got {}. \
         Recopy the connection block from the Agent Fleet app and run it in this PowerShell window. \
         The token was not sent.",
        actual.unwrap_or("unknown")
    )
}

fn assert_instance(probe: &HealthProbe) -> Result<()> {
    if let Some(expected) = pinned_instance()
        && probe.instance_id.as_deref() != Some(expected.as_str())
    {
        bail!(instance_mismatch_message(
            &expected,
            probe.instance_id.as_deref()
        ));
    }
    Ok(())
}

fn healthy(base_url: &str, timeout_ms: u64) -> Result<bool> {
    let probe = probe_health(base_url, timeout_ms);
    if !probe.ok {
        return Ok(false);
    }
    assert_instance(&probe)?;
    Ok(true)
}

fn verified_instances_cache() -> &'static Mutex<Vec<(String, String)>> {
    static CACHE: OnceLock<Mutex<Vec<(String, String)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

fn verify_pinned_instance_before_token(base_url: &str) -> Result<()> {
    let Some(expected) = pinned_instance() else {
        return Ok(());
    };
    let key = (base_url.trim_end_matches('/').to_string(), expected);
    if verified_instances_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&key)
    {
        return Ok(());
    }
    let probe = probe_health(base_url, 3_000);
    if !probe.ok {
        bail!("No Fleet server is answering at {base_url}");
    }
    assert_instance(&probe)?;
    verified_instances_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(key);
    Ok(())
}

pub fn configured_server_url(paths: &CorePaths) -> Result<String> {
    if let Some(pinned) = pinned_server()? {
        return Ok(pinned);
    }
    if let Some(info) = live_server_info(paths) {
        return Ok(info.url);
    }
    let cfg = paths.load_config()?;
    Ok(format!("http://127.0.0.1:{}", cfg.port))
}

pub(crate) fn locate_sibling_exe(names: &[&str]) -> Option<PathBuf> {
    let exe = env::current_exe().ok()?;
    let dir = exe.parent()?;
    for name in names {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    // During `cargo test --bin fleet`, the test binary sits inside `target/<profile>/deps/`.
    if dir
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("deps"))
        && let Some(parent) = dir.parent()
    {
        for name in names {
            let candidate = parent.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn startup_error_summary(data_dir: &Path) -> String {
    let path = data_dir.join("startup-error.json");
    let Ok(raw) = fs::read_to_string(path) else {
        return String::new();
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return String::new();
    };
    let code = val["code"].as_str().unwrap_or("startup_error");
    let message = val["message"].as_str().unwrap_or("");
    let head = format!("{code}: {message}").trim().to_string();
    let mut parts = vec![head];
    if let Some(hint) = val["hint"].as_str().filter(|s| !s.is_empty()) {
        parts.push(format!("Hint: {hint}"));
    }
    format!(" Server reported {}", parts.join(" "))
}

pub fn ensure_server(paths: &CorePaths, start_timeout_ms: u64) -> Result<String> {
    if let Some(pinned) = pinned_server()? {
        if healthy(&pinned, 3_000)? {
            return Ok(pinned);
        }
        bail!(
            "Pinned Fleet app is unavailable at {pinned}. Copy the current connection from the app; \
             no second server was started. Run 'fleet connect --auto' or recopy connection from the app."
        );
    }

    if let Some(info) = read_server_info(&paths.data_dir) {
        let pid_alive = info.pid.is_none_or(win_pty::is_pid_alive);
        if pid_alive {
            let probe = probe_health(&info.url, 2_000);
            if probe.ok
                && (info.instance_id.is_empty()
                    || probe.instance_id.as_deref() == Some(info.instance_id.as_str()))
            {
                assert_instance(&probe)?;
                return Ok(info.url);
            }
        }
        // Stale or dead server.json: remove so subsequent invocations don't chase a dead PID/port.
        let _ = fs::remove_file(paths.server_info());
    }

    let config = paths.load_config()?;
    let base_url = format!("http://127.0.0.1:{}", config.port);
    if healthy(&base_url, 3_000)? {
        return Ok(base_url);
    }

    let core_exe = locate_sibling_exe(&["agent-fleet-core.exe"]).ok_or_else(|| {
        let beside = env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("agent-fleet-core.exe")))
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "agent-fleet-core.exe".to_string());
        anyhow!("Could not locate {beside} to start the Fleet server.")
    })?;

    let mut cmd = Command::new(&core_exe);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);

    let mut child = cmd
        .spawn()
        .with_context(|| format!("Failed to spawn {}", core_exe.display()))?;

    let deadline = Instant::now() + Duration::from_millis(start_timeout_ms);
    while Instant::now() < deadline {
        if let Ok(Some(status)) = child.try_wait() {
            bail!(
                "Fleet server exited prematurely ({status}).{}",
                startup_error_summary(&paths.data_dir)
            );
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        std::thread::sleep(remaining.min(Duration::from_millis(200)));
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        let probe_ms = remaining.as_millis().min(500) as u64;
        if healthy(&base_url, probe_ms)? {
            return Ok(base_url);
        }
    }

    let secs = (start_timeout_ms as f64 / 1000.0).round() as u64;
    bail!(
        "Fleet server did not become healthy at {base_url} within {secs} seconds.{}",
        startup_error_summary(&paths.data_dir)
    );
}

fn verify_token_auth(base_url: &str, paths: &CorePaths) -> bool {
    let token_file = paths.token();
    let Ok(raw) = fs::read_to_string(token_file) else {
        return false;
    };
    let token = raw.trim();
    if token.is_empty() {
        return false;
    }
    let Ok(client) = plain_http_client() else {
        return false;
    };
    let Ok(resp) = client
        .get(format!("{base_url}/api/plans"))
        .header("x-fleet-token", token)
        .timeout(Duration::from_secs(3))
        .send()
    else {
        return false;
    };
    resp.status().is_success()
}

pub fn connection_info(paths: &CorePaths) -> Result<ConnectionInfo> {
    let pinned = pinned_server()?;
    let base_url = ensure_server(paths, DEFAULT_SERVER_START_TIMEOUT_MS)?;
    let probe = probe_health(&base_url, 3_000);
    Ok(ConnectionInfo {
        url: base_url,
        instance_id: probe.instance_id,
        pinned: pinned.is_some(),
        instance_pinned: pinned_instance().is_some(),
        token_source: paths.token().to_string_lossy().into_owned(),
    })
}

pub fn connect_info(paths: &CorePaths) -> Result<ConnectInfoResult> {
    let data_dir = paths.data_dir.to_string_lossy().into_owned();

    // 1. Check server.json first (ignoring stale FLEET_SERVER_URL/FLEET_SERVER_INSTANCE in env).
    if let Some(info) = live_server_info(paths) {
        let probe = probe_health(&info.url, 2_000);
        if probe.ok
            && let Some(instance_id) = probe.instance_id
        {
            let port = info.port.unwrap_or_else(|| port_from_origin(&info.url));
            let authenticated = verify_token_auth(&info.url, paths);
            return Ok(ConnectInfoResult {
                url: info.url,
                instance_id,
                pid: info.pid,
                port,
                data_dir,
                source: "server.json",
                authenticated,
            });
        }
    }

    // 2. Check pinned FLEET_SERVER_URL in env.
    if let Ok(Some(pinned)) = pinned_server() {
        let probe = probe_health(&pinned, 2_000);
        if probe.ok
            && let Some(instance_id) = probe.instance_id
        {
            let port = port_from_origin(&pinned);
            let authenticated = verify_token_auth(&pinned, paths);
            return Ok(ConnectInfoResult {
                url: pinned,
                instance_id,
                pid: None,
                port,
                data_dir,
                source: "env",
                authenticated,
            });
        }
    }

    // 3. Check config port.
    let config_port = paths.load_config()?.port;
    let config_url = format!("http://127.0.0.1:{config_port}");
    let probe = probe_health(&config_url, 2_000);
    if probe.ok
        && let Some(instance_id) = probe.instance_id
    {
        let authenticated = verify_token_auth(&config_url, paths);
        return Ok(ConnectInfoResult {
            url: config_url,
            instance_id,
            pid: None,
            port: config_port,
            data_dir,
            source: "config",
            authenticated,
        });
    }

    bail!("No live Fleet server is running. Start the Agent Fleet desktop app or run 'fleet server'.")
}

fn trim_trailing_win_seps(s: &str) -> &str {
    s.trim_end_matches(['\\', '/'])
}

fn win_relative_subpath(base: &str, target: &str) -> Option<String> {
    let base_norm = trim_trailing_win_seps(base).replace('/', "\\");
    let target_norm = trim_trailing_win_seps(target).replace('/', "\\");
    if base_norm.is_empty() || target_norm.len() <= base_norm.len() {
        return None;
    }
    let prefix = &target_norm[..base_norm.len()];
    if !prefix.eq_ignore_ascii_case(&base_norm) {
        return None;
    }
    let rest = &target_norm[base_norm.len()..];
    if !rest.starts_with('\\') {
        return None;
    }
    let rel = rest.trim_start_matches('\\');
    if rel.is_empty() || rel.starts_with("..") {
        None
    } else {
        Some(rel.to_string())
    }
}

pub fn detect_token_mismatch_with_fs<L, E>(
    local_app_data: Option<&str>,
    data_directory: &Path,
    list_dir: L,
    exists: E,
) -> TokenMismatchInfo
where
    L: Fn(&Path) -> Vec<String>,
    E: Fn(&Path) -> bool,
{
    let data_norm = normalize_path_lexical(data_directory);
    let data_str = trim_trailing_win_seps(&data_norm.to_string_lossy()).to_string();
    let real_token_path = format!("{data_str}\\token");
    let mut shadow_files = Vec::new();

    if let Some(lad) = local_app_data.map(trim_trailing_win_seps).filter(|s| !s.is_empty())
        && let Some(rel) = win_relative_subpath(lad, &data_str)
    {
        let packages = PathBuf::from(format!("{lad}\\Packages"));
        for pfn in list_dir(&packages) {
            let candidate = packages
                .join(&pfn)
                .join("LocalCache")
                .join("Local")
                .join(&rel)
                .join("token");
            let candidate_str = candidate.to_string_lossy().into_owned();
            if !candidate_str.eq_ignore_ascii_case(&real_token_path) && exists(&candidate) {
                shadow_files.push(candidate_str);
            }
        }
    }

    let bytes = real_token_path.as_bytes();
    let unc_token_path = if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && bytes[2] == b'\\'
    {
        let drive = (bytes[0] as char).to_ascii_uppercase();
        let rest = &real_token_path[3..];
        Some(format!("\\\\localhost\\{drive}$\\{rest}"))
    } else {
        None
    };

    let ps_target = unc_token_path.as_deref().unwrap_or(&real_token_path);
    let powershell = format!("$env:FLEET_TOKEN_FILE = {}", ps_quote(ps_target));

    TokenMismatchInfo {
        shadow_files,
        real_token_path,
        unc_token_path,
        powershell,
    }
}

pub fn detect_token_mismatch(data_directory: &Path) -> TokenMismatchInfo {
    let lad = env::var("LOCALAPPDATA").ok();
    detect_token_mismatch_with_fs(
        lad.as_deref(),
        data_directory,
        |dir| match fs::read_dir(dir) {
            Ok(entries) => entries
                .filter_map(|e| e.ok())
                .filter_map(|e| e.file_name().into_string().ok())
                .collect(),
            Err(_) => Vec::new(),
        },
        |file| file.exists(),
    )
}

fn format_token_mismatch_message(info: &TokenMismatchInfo) -> String {
    let detail = if info.shadow_files.is_empty() {
        "The token file may be stale or belong to another profile.".to_string()
    } else {
        format!(
            "The CLI is probably reading a redirected AppData copy: {}",
            info.shadow_files.join(", ")
        )
    };
    format!(
        "The Fleet token this CLI read does not match this app (HTTP 401).\n\
         {detail}\n\
         The app's token file is {}.\n\
         Run this in PowerShell, then retry:\n\
         {}",
        info.real_token_path, info.powershell
    )
}

pub fn api_request(
    paths: &CorePaths,
    base_url: &str,
    method: Method,
    route: &str,
    body: Option<&Value>,
    timeout: Option<Duration>,
) -> Result<Value> {
    // Verify pinned instance identity BEFORE reading or transmitting the token.
    verify_pinned_instance_before_token(base_url)?;

    let token_path = paths.token();
    let token = fs::read_to_string(&token_path)
        .with_context(|| format!("Failed to read Fleet token file {}", token_path.display()))?;
    let token = token.trim();
    if token.is_empty() {
        bail!("Fleet token file {} is empty", token_path.display());
    }

    let client_tool = detect_client_tool();
    let cwd = env::current_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let cmd_str = current_cli_command(route);

    let mut headers = header::HeaderMap::new();
    let mut auth_val = header::HeaderValue::from_str(token).context("Invalid token characters")?;
    auth_val.set_sensitive(true);
    headers.insert("x-fleet-token", auth_val);
    headers.insert(
        "x-fleet-client-tool",
        header::HeaderValue::from_static(client_tool.tool_id),
    );
    headers.insert(
        "x-fleet-client-name",
        header::HeaderValue::from_static(client_tool.tool_name),
    );
    headers.insert(
        "x-fleet-client-pid",
        header::HeaderValue::from_str(&std::process::id().to_string())?,
    );
    headers.insert(
        "x-fleet-client-cwd",
        header::HeaderValue::from_str(&encode_uri_component(&cwd))?,
    );
    headers.insert(
        "x-fleet-client-cmd",
        header::HeaderValue::from_str(&encode_uri_component(&cmd_str))?,
    );

    let client = Client::builder()
        .default_headers(headers)
        .no_proxy()
        .redirect(Policy::none())
        .timeout(None)
        .build()
        .context("Failed to create HTTP client")?;

    let url = format!("{}{route}", base_url.trim_end_matches('/'));
    let mut req = client.request(method, &url);
    if let Some(t) = timeout {
        req = req.timeout(t);
    }
    if let Some(payload) = body {
        req = req.json(payload);
    }

    let resp = req
        .send()
        .with_context(|| format!("Fleet API request failed: {url}"))?;
    let status = resp.status().as_u16();
    let text = resp.text().unwrap_or_default();

    let parsed: Value = if text.is_empty() {
        Value::Null
    } else if (200..300).contains(&status) {
        serde_json::from_str(&text).context("Server returned invalid JSON")?
    } else {
        serde_json::from_str(&text).unwrap_or_else(|_| json!({ "message": text }))
    };

    if status == 401 {
        let info = detect_token_mismatch(&paths.data_dir);
        return Err(ApiError {
            status,
            body: parsed,
            message: format_token_mismatch_message(&info),
        }
        .into());
    }
    if !(200..300).contains(&status) {
        let message = parsed
            .get("message")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("Fleet API returned HTTP {status}"));
        return Err(ApiError {
            status,
            body: parsed,
            message,
        }
        .into());
    }
    Ok(parsed)
}

pub fn stop_server(paths: &CorePaths) -> Result<()> {
    let pinned = pinned_server()?;
    let pid = if pinned.is_none() {
        let pid_file = paths.pid_file();
        let raw = fs::read_to_string(&pid_file)
            .with_context(|| format!("Failed to read {}", pid_file.display()))?;
        let parsed: u32 = raw
            .trim()
            .parse()
            .ok()
            .filter(|p| *p > 0)
            .ok_or_else(|| anyhow!("Invalid server PID in {}", pid_file.display()))?;
        Some(parsed)
    } else {
        None
    };

    let base_url = match pinned {
        Some(u) => u,
        None => configured_server_url(paths)?,
    };

    if !healthy(&base_url, 3_000)? {
        bail!("No Fleet server is answering at {base_url}");
    }

    let empty = json!({});
    api_request(paths, &base_url, Method::POST, "/api/shutdown", Some(&empty), None)?;

    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let probe_ms = remaining.as_millis().clamp(1, 500) as u64;
        if !probe_health(&base_url, probe_ms).ok {
            // Wait briefly for `agent-fleet-core` lock/pid cleanup after closing the socket.
            if let Some(target_pid) = pid {
                let cleanup_deadline = deadline.min(Instant::now() + Duration::from_secs(1));
                while Instant::now() < cleanup_deadline
                    && (paths.pid_file().exists() || win_pty::is_pid_alive(target_pid))
                {
                    std::thread::sleep(Duration::from_millis(25));
                }
            }
            return Ok(());
        }
        let sleep_for = deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(200));
        if !sleep_for.is_zero() {
            std::thread::sleep(sleep_for);
        }
    }
    bail!("Fleet server did not stop within 10 seconds")
}
