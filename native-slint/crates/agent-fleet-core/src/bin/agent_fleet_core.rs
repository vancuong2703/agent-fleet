use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};
use serde::Serialize;

use agent_fleet_core::core::db_maintenance;
use agent_fleet_core::core::http_server::HttpServer;
use agent_fleet_core::core::lock::ProfileLock;
use agent_fleet_core::core::migration;
use agent_fleet_core::core::service::TaskService;
use agent_fleet_core::core::store::Store;
use agent_fleet_core::core::{now_ms, random_uuid_v4, CoreBus, CorePaths};
use agent_fleet_core::protocol::{
    ProfileBackupResult, ProfileImportResult, ProfileMigrationManifest, ProfileRollbackResult,
};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetConsoleCtrlHandler(
        handler_routine: Option<unsafe extern "system" fn(u32) -> i32>,
        add: i32,
    ) -> i32;
}

static GLOBAL_SHUTDOWN: Mutex<Option<Box<dyn Fn() + Send + Sync + 'static>>> = Mutex::new(None);

unsafe extern "system" fn ctrl_handler(ctrl_type: u32) -> i32 {
    // 0 = CTRL_C_EVENT, 1 = CTRL_BREAK_EVENT, 2 = CTRL_CLOSE_EVENT
    if ctrl_type == 0 || ctrl_type == 1 || ctrl_type == 2 {
        if let Ok(guard) = GLOBAL_SHUTDOWN.lock() {
            if let Some(ref trigger) = *guard {
                trigger();
                return 1;
            }
        }
    }
    0
}

#[derive(Debug, Default, PartialEq, Eq)]
struct CoreCliArgs {
    data_dir: Option<PathBuf>,
    port: Option<u16>,
    fake_agent_script: Option<PathBuf>,
    print_ready: bool,
    repair_db: bool,
    import_profile: Option<PathBuf>,
    backup_profile: bool,
    verify_profile: bool,
    rollback_profile: Option<PathBuf>,
    dry_run: bool,
    json: bool,
}

fn parse_core_args(raw_args: &[String]) -> Result<CoreCliArgs> {
    let mut parsed = CoreCliArgs::default();
    let mut args = raw_args.iter();

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--data-dir" => {
                let val = args
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("Missing value for --data-dir"))?;
                parsed.data_dir = Some(PathBuf::from(val));
            }
            "--port" => {
                let val = args
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("Missing value for --port"))?;
                let p: u16 = val.parse().context("Invalid --port value")?;
                parsed.port = Some(p);
            }
            "--fake-agent-script" => {
                let val = args
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("Missing value for --fake-agent-script"))?;
                parsed.fake_agent_script = Some(PathBuf::from(val));
            }
            "--print-ready" => {
                parsed.print_ready = true;
            }
            "--repair-db" => {
                parsed.repair_db = true;
            }
            "--import-profile" => {
                let val = args
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("Missing value for --import-profile"))?;
                parsed.import_profile = Some(PathBuf::from(val));
            }
            "--backup-profile" => {
                parsed.backup_profile = true;
            }
            "--verify-profile" => {
                parsed.verify_profile = true;
            }
            "--rollback-profile" => {
                let val = args
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("Missing value for --rollback-profile"))?;
                parsed.rollback_profile = Some(PathBuf::from(val));
            }
            "--dry-run" => {
                parsed.dry_run = true;
            }
            "--json" => {
                parsed.json = true;
            }
            _ => {
                bail!("Unknown argument: {arg}");
            }
        }
    }

    let action_count = usize::from(parsed.repair_db)
        + usize::from(parsed.import_profile.is_some())
        + usize::from(parsed.backup_profile)
        + usize::from(parsed.verify_profile)
        + usize::from(parsed.rollback_profile.is_some());
    if action_count > 1 {
        bail!("Specify only one offline maintenance/migration flag at a time.");
    }

    Ok(parsed)
}

fn resolve_existing_or_default_dir(data_dir_arg: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(dir) = data_dir_arg {
        return Ok(dir);
    }
    if let Ok(explicit) = std::env::var("FLEET_DATA_DIR")
        && !explicit.trim().is_empty()
    {
        return Ok(PathBuf::from(explicit.trim()));
    }
    let local_app_data = std::env::var("LOCALAPPDATA")
        .context("Neither FLEET_DATA_DIR nor LOCALAPPDATA is set")?;
    Ok(PathBuf::from(local_app_data).join("AgentFleetDesktop"))
}

fn print_json_stdout<T: Serialize>(value: &T) -> Result<()> {
    println!("{}", serde_json::to_string(value)?);
    let _ = std::io::stdout().flush();
    Ok(())
}

fn handle_offline_migration(cli: &CoreCliArgs) -> Result<Option<i32>> {
    if let Some(ref src_dir) = cli.import_profile {
        let dst_dir = match &cli.data_dir {
            Some(dir) => dir.clone(),
            None => CorePaths::native_default_dir()?,
        };
        return match migration::import_profile(src_dir, &dst_dir, cli.dry_run) {
            Ok(res) => {
                if cli.json {
                    print_json_stdout(&res)?;
                } else {
                    println!(
                        "import {}: {} -> {} (user_version={}, interrupted tasks={}, runs={})",
                        if res.dry_run { "dry-run ok" } else { "ok" },
                        res.src_dir,
                        res.dst_dir,
                        res.manifest.as_ref().map(|m| m.db_user_version).unwrap_or(0),
                        res.manifest
                            .as_ref()
                            .map(|m| m.interrupted_task_ids.len())
                            .unwrap_or(0),
                        res.manifest
                            .as_ref()
                            .map(|m| m.interrupted_run_ids.len())
                            .unwrap_or(0),
                    );
                }
                Ok(Some(if res.ok { 0 } else { 1 }))
            }
            Err(err) => {
                if cli.json {
                    let failure = ProfileImportResult {
                        ok: false,
                        dry_run: cli.dry_run,
                        src_dir: src_dir.to_string_lossy().into_owned(),
                        dst_dir: dst_dir.to_string_lossy().into_owned(),
                        errors: vec![format!("{err:#}")],
                        ..Default::default()
                    };
                    print_json_stdout(&failure)?;
                } else {
                    eprintln!("{err:#}");
                }
                Ok(Some(1))
            }
        };
    }

    if cli.backup_profile {
        let target_dir = resolve_existing_or_default_dir(cli.data_dir.clone())?;
        let paths = CorePaths {
            data_dir: target_dir.clone(),
        };
        return match migration::backup_profile(&paths) {
            Ok(res) => {
                if cli.json {
                    print_json_stdout(&res)?;
                } else {
                    println!("backup ok: {}", res.backup_dir);
                }
                Ok(Some(if res.ok { 0 } else { 1 }))
            }
            Err(err) => {
                if cli.json {
                    let failure = ProfileBackupResult {
                        ok: false,
                        profile_dir: target_dir.to_string_lossy().into_owned(),
                        errors: vec![format!("{err:#}")],
                        ..Default::default()
                    };
                    print_json_stdout(&failure)?;
                } else {
                    eprintln!("{err:#}");
                }
                Ok(Some(1))
            }
        };
    }

    if cli.verify_profile {
        let target_dir = resolve_existing_or_default_dir(cli.data_dir.clone())?;
        let paths = CorePaths {
            data_dir: target_dir,
        };
        let res = migration::verify_profile(&paths)?;
        if cli.json {
            print_json_stdout(&res)?;
        } else if res.ok {
            println!(
                "verify ok: {} (user_version={})",
                res.profile_dir,
                res.user_version.unwrap_or(0)
            );
        } else {
            eprintln!("verify failed: {}", res.errors.join("; "));
        }
        return Ok(Some(if res.ok { 0 } else { 1 }));
    }

    if let Some(ref manifest_path) = cli.rollback_profile {
        if let Some(ref explicit_dir) = cli.data_dir
            && manifest_path.is_file()
            && let Ok(raw) = fs::read_to_string(manifest_path)
            && let Ok(m) = serde_json::from_str::<ProfileMigrationManifest>(raw.trim_start_matches('\u{feff}'))
            && !paths_match_lexical(explicit_dir, Path::new(&m.dst_dir))
        {
            bail!(
                "--data-dir '{}' does not match manifest destination '{}'",
                explicit_dir.display(),
                m.dst_dir
            );
        }
        return match migration::rollback_profile(manifest_path, cli.dry_run) {
            Ok(res) => {
                if cli.json {
                    print_json_stdout(&res)?;
                } else {
                    println!(
                        "rollback {}: dst={}, srcReadyForLegacy={}",
                        if res.dry_run { "dry-run ok" } else { "ok" },
                        res.dst_dir,
                        res.src_ready_for_legacy
                    );
                }
                Ok(Some(if res.ok { 0 } else { 1 }))
            }
            Err(err) => {
                if cli.json {
                    let failure = ProfileRollbackResult {
                        ok: false,
                        dry_run: cli.dry_run,
                        manifest_path: manifest_path.to_string_lossy().into_owned(),
                        errors: vec![format!("{err:#}")],
                        ..Default::default()
                    };
                    print_json_stdout(&failure)?;
                } else {
                    eprintln!("{err:#}");
                }
                Ok(Some(1))
            }
        };
    }

    Ok(None)
}

fn paths_match_lexical(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        fs::canonicalize(p)
            .unwrap_or_else(|_| p.to_path_buf())
            .to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase()
    };
    norm(a) == norm(b)
}

fn main() -> Result<()> {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let cli = parse_core_args(&raw_args)?;

    if let Some(exit_code) = handle_offline_migration(&cli)? {
        if exit_code != 0 {
            std::process::exit(exit_code);
        }
        return Ok(());
    }

    let paths = match cli.data_dir {
        Some(dir) => CorePaths::from_dir(dir)?,
        None => CorePaths::resolve_default()?,
    };

    if cli.repair_db {
        let result = db_maintenance::repair_database(&paths.db(), &paths.backups_dir());
        println!("{}", serde_json::to_string(&result)?);
        let _ = std::io::stdout().flush();
        if !result.ok {
            std::process::exit(1);
        }
        return Ok(());
    }

    fs::create_dir_all(&paths.data_dir)?;
    let instance_id = random_uuid_v4()?;

    // Acquire profile lock before opening SQLite or touching token
    let mut lock = ProfileLock::acquire(&paths, &instance_id)?;

    if paths.db().exists() {
        let (_backup_path, backup_warning) = db_maintenance::ensure_recent_backup(
            &paths.db(),
            &paths.backups_dir(),
            now_ms(),
        );
        if let Some(warning) = backup_warning {
            eprintln!("{warning}");
        }
    }

    let token = paths.read_or_create_token()?;
    let config = paths.load_config()?;

    let port = cli
        .port
        .or_else(|| {
            std::env::var("FLEET_SERVER_PORT")
                .ok()
                .and_then(|p| p.parse().ok())
        })
        .unwrap_or(config.port);

    let fake_agent_script = cli.fake_agent_script.or_else(|| {
        std::env::var("FLEET_FAKE_AGENT_SCRIPT")
            .ok()
            .map(PathBuf::from)
    });

    let store = Arc::new(Store::open(paths.clone())?);
    let bus = CoreBus::new();
    let service = TaskService::new(
        store.clone(),
        bus.clone(),
        paths.clone(),
        config,
        fake_agent_script,
    );

    // Run recovery BEFORE opening HTTP port
    service.recover()?;

    // Bind HTTP/1.1 and WebSocket server
    let server = HttpServer::bind(
        port,
        token,
        instance_id,
        store.clone(),
        service.clone(),
        bus,
    )?;
    let bound_port = server.port();
    let url = format!("http://127.0.0.1:{bound_port}");
    lock.write_server_info(&url, bound_port, now_ms())?;

    println!("Agent fleet server on http://127.0.0.1:{bound_port}");
    let _ = std::io::stdout().flush();

    if cli.print_ready {
        println!("READY");
        let _ = std::io::stdout().flush();
    }

    // Install Win32 console control handler for Ctrl+C / Ctrl+Break
    let handle = server.handle();
    {
        let mut guard = GLOBAL_SHUTDOWN.lock().unwrap();
        *guard = Some(Box::new(move || {
            handle.request_shutdown();
        }));
    }
    unsafe {
        SetConsoleCtrlHandler(Some(ctrl_handler), 1);
    }

    // Run server accept loop until shutdown
    server.run();

    // Clean shutdown sequence
    server.pty_manager().kill_all();
    server.dashboard_terminals().close_all();
    service.close();
    // Release the server/service's Store references before releasing the profile lock.
    drop(server);
    drop(service);
    drop(store);
    lock.release();

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_string()).collect()
    }

    #[test]
    fn parses_profile_migration_flags_and_rejects_conflicts() {
        let imp = parse_core_args(&s(&[
            "--data-dir",
            r"C:\dst",
            "--import-profile",
            r"C:\src",
            "--dry-run",
            "--json",
        ]))
        .unwrap();
        assert_eq!(imp.data_dir, Some(PathBuf::from(r"C:\dst")));
        assert_eq!(imp.import_profile, Some(PathBuf::from(r"C:\src")));
        assert!(imp.dry_run);
        assert!(imp.json);

        let bak = parse_core_args(&s(&["--backup-profile", "--json"])).unwrap();
        assert!(bak.backup_profile);
        assert!(bak.json);

        let ver = parse_core_args(&s(&["--verify-profile", "--data-dir", r"C:\prof"])).unwrap();
        assert!(ver.verify_profile);
        assert_eq!(ver.data_dir, Some(PathBuf::from(r"C:\prof")));

        let rb = parse_core_args(&s(&[
            "--rollback-profile",
            r"C:\dst\migration-manifest.json",
            "--dry-run",
        ]))
        .unwrap();
        assert_eq!(
            rb.rollback_profile,
            Some(PathBuf::from(r"C:\dst\migration-manifest.json"))
        );
        assert!(rb.dry_run);

        assert!(parse_core_args(&s(&["--backup-profile", "--verify-profile"])).is_err());
        assert!(parse_core_args(&s(&["--import-profile"])).is_err());
    }

    #[test]
    fn offline_migration_flags_execute_import_backup_verify_rollback_end_to_end() {
        let root = std::env::temp_dir().join(format!(
            "fleet-core-mig-cli-{}-{}",
            std::process::id(),
            agent_fleet_core::core::new_id('c')
        ));
        let src = root.join("src");
        let dst = root.join("dst");
        let src_paths = CorePaths::from_dir(src.clone()).unwrap();
        let store = Store::open(src_paths.clone()).unwrap();
        drop(store);
        fs::write(src.join("token"), "core-cli-secret-token").unwrap();

        let bak_cli = parse_core_args(&s(&[
            "--data-dir",
            src.to_str().unwrap(),
            "--backup-profile",
            "--json",
        ]))
        .unwrap();
        assert_eq!(handle_offline_migration(&bak_cli).unwrap(), Some(0));

        let dry_imp = parse_core_args(&s(&[
            "--data-dir",
            dst.to_str().unwrap(),
            "--import-profile",
            src.to_str().unwrap(),
            "--dry-run",
            "--json",
        ]))
        .unwrap();
        assert_eq!(handle_offline_migration(&dry_imp).unwrap(), Some(0));
        assert!(!dst.exists());

        let imp = parse_core_args(&s(&[
            "--data-dir",
            dst.to_str().unwrap(),
            "--import-profile",
            src.to_str().unwrap(),
            "--json",
        ]))
        .unwrap();
        assert_eq!(handle_offline_migration(&imp).unwrap(), Some(0));
        assert!(!dst.join("token").exists());

        let ver = parse_core_args(&s(&[
            "--data-dir",
            dst.to_str().unwrap(),
            "--verify-profile",
            "--json",
        ]))
        .unwrap();
        assert_eq!(handle_offline_migration(&ver).unwrap(), Some(0));

        let manifest = dst.join("migration-manifest.json");
        let rb = parse_core_args(&s(&[
            "--rollback-profile",
            manifest.to_str().unwrap(),
            "--json",
        ]))
        .unwrap();
        assert_eq!(handle_offline_migration(&rb).unwrap(), Some(0));
        assert!(!dst.join("fleet.db").exists());

        let _ = fs::remove_dir_all(&root);
    }
}
