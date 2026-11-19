//! Operations, connection, server, database maintenance, and profile migration handlers.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use anyhow::{Context, Result, anyhow, bail};
use reqwest::Method;
use serde_json::json;

use agent_fleet_core::core::{CorePaths, db_maintenance, migration};
use agent_fleet_core::protocol::{
    AgentInfo, ProfileBackupResult, ProfileImportResult, ProfileRollbackResult,
};

#[cfg(windows)]
use crate::client::{CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW};
use crate::client::{
    DEFAULT_SERVER_START_TIMEOUT_MS, api_request, configured_server_url, connect_info,
    connection_info, ensure_server, locate_sibling_exe, output_value, print_json, probe_health,
    resolve_paths, stop_server,
};
use crate::format::{
    encode_uri_component, format_db_check, format_db_repair_lines, format_profile_backup_lines,
    format_profile_import_lines, format_profile_rollback_lines, format_profile_verify_lines,
    ps_quote, resolve_path,
};

pub(crate) fn doctor(json_mode: bool) -> Result<i32> {
    let paths = resolve_paths()?;
    let base_url = ensure_server(&paths, DEFAULT_SERVER_START_TIMEOUT_MS)?;
    let raw = api_request(&paths, &base_url, Method::GET, "/api/agents", None, None)?;
    let agents: Vec<AgentInfo> = serde_json::from_value(raw.clone())?;
    output_value(json_mode, &raw, || {
        for a in &agents {
            let status = if a.ok { "ok" } else { "unavailable" };
            let detail = a
                .version
                .as_deref()
                .or(a.reason.as_deref())
                .unwrap_or("");
            println!(
                "{}  {}  {}  maxParallel {}",
                a.id, status, detail, a.max_parallel
            );
        }
        Ok(())
    })?;
    Ok(0)
}

pub(crate) fn connection(json_mode: bool) -> Result<i32> {
    let paths = resolve_paths()?;
    let info = connection_info(&paths)?;
    // Authenticated call: 401 raises TokenMismatchError with exact PowerShell fix.
    let _ = api_request(&paths, &info.url, Method::GET, "/api/plans", None, None)?;
    let result = json!({
        "url": info.url,
        "instanceId": info.instance_id,
        "pinned": info.pinned,
        "instancePinned": info.instance_pinned,
        "tokenSource": info.token_source,
        "authenticated": true,
    });
    output_value(json_mode, &result, || {
        println!("url: {}", info.url);
        println!(
            "instanceId: {}{}",
            info.instance_id.as_deref().unwrap_or("unknown"),
            if info.instance_pinned {
                " (pinned)"
            } else {
                " (not pinned)"
            }
        );
        println!(
            "server pinned: {}",
            if info.pinned { "yes" } else { "no" }
        );
        println!("token file: {}", info.token_source);
        println!("authenticated: ok");
        Ok(())
    })?;
    Ok(0)
}

pub(crate) fn connect(shell: String, json_mode: bool) -> Result<i32> {
    let paths = resolve_paths()?;
    match connect_info(&paths) {
        Ok(info) => {
            let ps_commands = [
                format!("$env:FLEET_DATA_DIR = {}", ps_quote(&info.data_dir)),
                format!("$env:FLEET_SERVER_URL = {}", ps_quote(&info.url)),
                format!(
                    "$env:FLEET_SERVER_INSTANCE = {}",
                    ps_quote(&info.instance_id)
                ),
            ]
            .join("; ");
            if json_mode {
                let payload = json!({
                    "url": info.url,
                    "port": info.port,
                    "instanceId": info.instance_id,
                    "pid": info.pid,
                    "dataDir": info.data_dir,
                    "authenticated": info.authenticated,
                    "powershell": ps_commands,
                });
                print_json(&payload)?;
                return Ok(0);
            }
            match shell.as_str() {
                "powershell" => {
                    println!("$env:FLEET_DATA_DIR = {}", ps_quote(&info.data_dir));
                    println!("$env:FLEET_SERVER_URL = {}", ps_quote(&info.url));
                    println!(
                        "$env:FLEET_SERVER_INSTANCE = {}",
                        ps_quote(&info.instance_id)
                    );
                }
                "bash" => {
                    println!("export FLEET_DATA_DIR={}", ps_quote(&info.data_dir));
                    println!("export FLEET_SERVER_URL={}", ps_quote(&info.url));
                    println!(
                        "export FLEET_SERVER_INSTANCE={}",
                        ps_quote(&info.instance_id)
                    );
                }
                "cmd" => {
                    println!("set FLEET_DATA_DIR={}", info.data_dir);
                    println!("set FLEET_SERVER_URL={}", info.url);
                    println!("set FLEET_SERVER_INSTANCE={}", info.instance_id);
                }
                _ => {}
            }
            Ok(0)
        }
        Err(err) => {
            eprintln!("{err}");
            Ok(1)
        }
    }
}

pub(crate) fn ui(json_mode: bool) -> Result<i32> {
    let paths = resolve_paths()?;
    let base_url = ensure_server(&paths, DEFAULT_SERVER_START_TIMEOUT_MS)?;
    if let Some(ui_exe) = locate_sibling_exe(&["AgentFleetSlint.exe", "agent-fleet-slint.exe"]) {
        let mut cmd = Command::new(&ui_exe);
        cmd.arg("--data-dir")
            .arg(&paths.data_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP);
        cmd.spawn()
            .with_context(|| format!("Failed to launch {}", ui_exe.display()))?;
        let payload = json!({
            "exe": ui_exe.to_string_lossy().into_owned(),
            "url": base_url,
        });
        output_value(json_mode, &payload, || {
            println!("{}", ui_exe.display());
            Ok(())
        })?;
        return Ok(0);
    }

    let token_path = paths.token();
    let token = fs::read_to_string(&token_path)
        .with_context(|| format!("Failed to read Fleet token file {}", token_path.display()))?;
    let url = format!("{base_url}/auth?token={}", encode_uri_component(token.trim()));
    let mut cmd = Command::new("cmd.exe");
    cmd.args(["/c", "start", "", &url])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let status = cmd.status().context("Could not launch browser")?;
    if !status.success() {
        bail!(
            "Could not open browser ({})",
            status
                .code()
                .map_or_else(|| "unknown".to_string(), |c| c.to_string())
        );
    }
    output_value(json_mode, &json!({ "url": url }), || {
        println!("{url}");
        Ok(())
    })?;
    Ok(0)
}

pub(crate) fn server_run() -> Result<i32> {
    let core_exe = locate_sibling_exe(&["agent-fleet-core.exe"]).ok_or_else(|| {
        let beside = env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("agent-fleet-core.exe")))
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "agent-fleet-core.exe".to_string());
        anyhow!("Could not locate {beside}")
    })?;
    let status = Command::new(&core_exe)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .with_context(|| format!("Failed to run {}", core_exe.display()))?;
    Ok(status.code().unwrap_or(1))
}

pub(crate) fn server_stop(json_mode: bool) -> Result<i32> {
    let paths = resolve_paths()?;
    stop_server(&paths)?;
    output_value(json_mode, &json!({ "stopped": true }), || {
        println!("stopped");
        Ok(())
    })?;
    Ok(0)
}

pub(crate) fn db_check(json_mode: bool) -> Result<i32> {
    let paths = resolve_paths()?;
    run_db_check(&paths, json_mode)
}

pub(crate) fn db_backup(json_mode: bool) -> Result<i32> {
    let paths = resolve_paths()?;
    run_db_backup(&paths, json_mode)
}

pub(crate) fn db_repair(yes: bool, json_mode: bool) -> Result<i32> {
    let paths = resolve_paths()?;
    run_db_repair(&paths, yes, json_mode)
}

pub(crate) fn profile_import(
    src: String,
    to: Option<String>,
    dry_run: bool,
    json_mode: bool,
) -> Result<i32> {
    let src_dir = resolve_path(&src);
    let dst_dir = match to {
        Some(d) => resolve_path(&d),
        None => CorePaths::native_default_dir()?,
    };
    run_profile_import(&src_dir, &dst_dir, dry_run, json_mode)
}

pub(crate) fn profile_backup(data_dir: Option<String>, json_mode: bool) -> Result<i32> {
    let dir = resolve_profile_target_dir(data_dir.as_deref())?;
    run_profile_backup(&CorePaths { data_dir: dir }, json_mode)
}

pub(crate) fn profile_verify(dir: Option<String>, json_mode: bool) -> Result<i32> {
    let target = resolve_profile_target_dir(dir.as_deref())?;
    run_profile_verify(&CorePaths { data_dir: target }, json_mode)
}

pub(crate) fn profile_rollback(
    manifest: String,
    dry_run: bool,
    json_mode: bool,
) -> Result<i32> {
    let manifest_path = resolve_path(&manifest);
    run_profile_rollback(&manifest_path, dry_run, json_mode)
}

pub(crate) fn run_db_check(paths: &CorePaths, json_mode: bool) -> Result<i32> {
    let result = db_maintenance::check_database(&paths.db());
    let val = serde_json::to_value(&result)?;
    output_value(json_mode, &val, || {
        println!("{}", format_db_check(&result));
        Ok(())
    })?;
    Ok(if result.ok { 0 } else { 1 })
}

pub(crate) fn run_db_backup(paths: &CorePaths, json_mode: bool) -> Result<i32> {
    let backup_dir = paths.data_dir.join("backups");
    let backup_path = db_maintenance::backup_database(&paths.db(), &backup_dir)?;
    let backup_str = backup_path.to_string_lossy().into_owned();
    output_value(json_mode, &json!({ "backupPath": backup_str }), || {
        println!("{backup_str}");
        Ok(())
    })?;
    Ok(0)
}

pub(crate) fn run_db_repair(paths: &CorePaths, yes: bool, json_mode: bool) -> Result<i32> {
    let db_path = paths.db();
    let backup_dir = paths.data_dir.join("backups");
    if !yes {
        eprintln!(
            "This will repair {} offline:\n  \
             1. back up the database into {}\n  \
             2. REINDEX; if that fails, recreate the indexes; if that fails, rebuild from table scans\n  \
             3. verify with an integrity check\n  \
             4. report row counts\n\
             Run again with --yes to proceed.",
            db_path.display(),
            backup_dir.display()
        );
        return Ok(1);
    }

    let url = configured_server_url(paths)?;
    if probe_health(&url, 2_000).ok {
        bail!(
            "A Fleet server is running at {url}. Close the Agent Fleet app (or run fleet server stop) before repairing the database."
        );
    }

    let result = db_maintenance::repair_database(&db_path, &backup_dir);
    let val = serde_json::to_value(&result)?;
    output_value(json_mode, &val, || {
        for line in format_db_repair_lines(&result) {
            println!("{line}");
        }
        Ok(())
    })?;
    Ok(if result.ok { 0 } else { 1 })
}

fn resolve_profile_target_dir(explicit: Option<&str>) -> Result<PathBuf> {
    if let Some(dir) = explicit {
        return Ok(resolve_path(dir));
    }
    if let Ok(env_dir) = env::var("FLEET_DATA_DIR")
        && !env_dir.trim().is_empty()
    {
        return Ok(PathBuf::from(env_dir.trim()));
    }
    if let Ok(lad) = env::var("LOCALAPPDATA")
        && !lad.trim().is_empty()
    {
        return Ok(PathBuf::from(lad.trim()).join("AgentFleetDesktop"));
    }
    if let Ok(profile) = env::var("USERPROFILE")
        && !profile.trim().is_empty()
    {
        return Ok(PathBuf::from(profile.trim())
            .join("AppData")
            .join("Local")
            .join("AgentFleetDesktop"));
    }
    Ok(resolve_paths()?.data_dir)
}

pub(crate) fn run_profile_import(
    src_dir: &Path,
    dst_dir: &Path,
    dry_run: bool,
    json_mode: bool,
) -> Result<i32> {
    match migration::import_profile(src_dir, dst_dir, dry_run) {
        Ok(res) => {
            let val = serde_json::to_value(&res)?;
            output_value(json_mode, &val, || {
                for line in format_profile_import_lines(&res) {
                    println!("{line}");
                }
                Ok(())
            })?;
            Ok(if res.ok { 0 } else { 1 })
        }
        Err(err) if json_mode => {
            let failure = ProfileImportResult {
                ok: false,
                dry_run,
                src_dir: src_dir.to_string_lossy().into_owned(),
                dst_dir: dst_dir.to_string_lossy().into_owned(),
                errors: vec![format!("{err:#}")],
                ..Default::default()
            };
            print_json(&serde_json::to_value(&failure)?)?;
            Ok(1)
        }
        Err(err) => Err(err),
    }
}

pub(crate) fn run_profile_backup(paths: &CorePaths, json_mode: bool) -> Result<i32> {
    match migration::backup_profile(paths) {
        Ok(res) => {
            let val = serde_json::to_value(&res)?;
            output_value(json_mode, &val, || {
                for line in format_profile_backup_lines(&res) {
                    println!("{line}");
                }
                Ok(())
            })?;
            Ok(if res.ok { 0 } else { 1 })
        }
        Err(err) if json_mode => {
            let failure = ProfileBackupResult {
                ok: false,
                profile_dir: paths.data_dir.to_string_lossy().into_owned(),
                errors: vec![format!("{err:#}")],
                ..Default::default()
            };
            print_json(&serde_json::to_value(&failure)?)?;
            Ok(1)
        }
        Err(err) => Err(err),
    }
}

pub(crate) fn run_profile_verify(paths: &CorePaths, json_mode: bool) -> Result<i32> {
    let res = migration::verify_profile(paths)?;
    let val = serde_json::to_value(&res)?;
    output_value(json_mode, &val, || {
        for line in format_profile_verify_lines(&res) {
            println!("{line}");
        }
        Ok(())
    })?;
    Ok(if res.ok { 0 } else { 1 })
}

pub(crate) fn run_profile_rollback(
    manifest_path: &Path,
    dry_run: bool,
    json_mode: bool,
) -> Result<i32> {
    match migration::rollback_profile(manifest_path, dry_run) {
        Ok(res) => {
            let val = serde_json::to_value(&res)?;
            output_value(json_mode, &val, || {
                for line in format_profile_rollback_lines(&res) {
                    println!("{line}");
                }
                Ok(())
            })?;
            Ok(if res.ok { 0 } else { 1 })
        }
        Err(err) if json_mode => {
            let failure = ProfileRollbackResult {
                ok: false,
                dry_run,
                manifest_path: manifest_path.to_string_lossy().into_owned(),
                errors: vec![format!("{err:#}")],
                ..Default::default()
            };
            print_json(&serde_json::to_value(&failure)?)?;
            Ok(1)
        }
        Err(err) => Err(err),
    }
}
