//! Offline profile migration, consistent backup, integrity verification, and safe rollback.
//!
//! Enforces single-writer liveness rules (`core.lock`, `server.pid`, `server.json`) before
//! mutating any profile directory, keeps source profiles 100% untouched, stages imports inside
//! the destination profile, flushes WAL via `PRAGMA wal_checkpoint(TRUNCATE)` + `VACUUM INTO`,
//! converts unowned active tasks/runs to `interrupted`, verifies `user_version == 2` downgrade
//! compatibility, and excludes all tokens/lockfiles from migrations, backups, and manifests.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::c_void;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::core::sqlite::{BindVal, SqliteDb, SqliteVal};
use crate::core::{CorePaths, db_maintenance, now_ms, prices, random_hex};
use crate::protocol::{
    ConnectionHistoryEntry, ProfileBackupResult, ProfileCounts, ProfileImportResult,
    ProfileMigrationManifest, ProfileRollbackResult, ProfileVerifyResult, WorktreeDiagnostic,
};

const SCHEMA_VERSION: u32 = 2;
const MANIFEST_VERSION: u32 = 1;
const REQUIRED_TABLES: [&str; 7] = [
    "plans",
    "tasks",
    "runs",
    "run_model_usage",
    "quota_samples",
    "task_reviews",
    "bench_scores",
];
const SAFE_CONFIG_FILES: [&str; 5] = [
    "desktop-settings.json",
    "fleet.config.json",
    "model-prices.json",
    "model-catalog.json",
    "connection-history.json",
];
const SECRET_AND_LOCK_FILES: [&str; 7] = [
    "token",
    "server.pid",
    "server.json",
    "core.lock",
    "startup-error.json",
    "desktop.log",
    "server.log",
];
const STALE_ACTIVE_STATUSES: [&str; 3] = ["running", "queued", "taken_over"];

#[cfg(windows)]
mod win_lock {
    use super::*;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::process::CommandExt;

    pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_SHARE_NONE: u32 = 0;
    const OPEN_EXISTING: u32 = 3;
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
    const INVALID_HANDLE_VALUE: isize = -1;
    const ERROR_FILE_NOT_FOUND: u32 = 2;
    const ERROR_PATH_NOT_FOUND: u32 = 3;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;

    unsafe extern "system" {
        fn CreateFileW(
            lpFileName: *const u16,
            dwDesiredAccess: u32,
            dwShareMode: u32,
            lpSecurityAttributes: *const c_void,
            dwCreationDisposition: u32,
            dwFlagsAndAttributes: u32,
            hTemplateFile: *mut c_void,
        ) -> *mut c_void;
        fn CloseHandle(hObject: *mut c_void) -> i32;
        fn GetLastError() -> u32;
        fn OpenProcess(dwDesiredAccess: u32, bInheritHandle: i32, dwProcessId: u32) -> *mut c_void;
        fn QueryFullProcessImageNameW(
            hProcess: *mut c_void,
            dwFlags: u32,
            lpExeName: *mut u16,
            lpdwSize: *mut u32,
        ) -> i32;
    }

    pub fn is_lock_file_held(lock_file: &Path) -> bool {
        if !lock_file.exists() {
            return false;
        }
        let mut wide: Vec<u16> = lock_file.as_os_str().encode_wide().collect();
        wide.push(0);
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_NONE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            )
        };
        if handle as isize == INVALID_HANDLE_VALUE || handle.is_null() {
            let err = unsafe { GetLastError() };
            return err != ERROR_FILE_NOT_FOUND && err != ERROR_PATH_NOT_FOUND;
        }
        unsafe {
            CloseHandle(handle);
        }
        false
    }

    pub fn process_image_name(pid: u32) -> Option<String> {
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            return None;
        }
        let mut buffer = [0u16; 1024];
        let mut size = buffer.len() as u32;
        let ok = unsafe { QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut size) };
        unsafe {
            CloseHandle(handle);
        }
        if ok == 0 || size == 0 {
            return None;
        }
        let full = String::from_utf16_lossy(&buffer[..size as usize]);
        Path::new(&full)
            .file_name()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
    }

    pub fn spawn_git_readonly(cwd: &Path, args: &[&str]) -> std::io::Result<std::process::Output> {
        let mut cmd = std::process::Command::new("git");
        cmd.current_dir(cwd)
            .arg("--no-optional-locks")
            .arg("-c")
            .arg("core.quotepath=false")
            .args(args)
            .stdin(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW);
        cmd.output()
    }
}

#[cfg(not(windows))]
mod win_lock {
    use super::*;

    pub fn is_lock_file_held(_lock_file: &Path) -> bool {
        false
    }

    pub fn process_image_name(_pid: u32) -> Option<String> {
        None
    }

    pub fn spawn_git_readonly(cwd: &Path, args: &[&str]) -> std::io::Result<std::process::Output> {
        std::process::Command::new("git")
            .current_dir(cwd)
            .arg("--no-optional-locks")
            .arg("-c")
            .arg("core.quotepath=false")
            .args(args)
            .stdin(std::process::Stdio::null())
            .output()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BackupMetadata {
    version: u32,
    reason: String,
    created_at: u64,
    profile_dir: String,
    had_db: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    user_version: Option<i64>,
    #[serde(default)]
    copied_configs: Vec<String>,
    had_migration_manifest: bool,
    log_files: u64,
    brief_files: u64,
}

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(path: PathBuf) -> Result<Self> {
        fs::create_dir_all(&path)
            .with_context(|| format!("Failed to create staging directory {}", path.display()))?;
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn normalize_path_key(path: &Path) -> String {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(path)
    } else {
        path.to_path_buf()
    };
    let canonical = fs::canonicalize(&abs).unwrap_or(abs);
    let mut out = PathBuf::new();
    for comp in canonical.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !matches!(
                    out.components().next_back(),
                    None | Some(Component::RootDir) | Some(Component::Prefix(_))
                ) {
                    out.pop();
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    let s = out.to_string_lossy().replace('/', "\\");
    let stripped = s.strip_prefix(r"\\?\").unwrap_or(&s);
    stripped.trim_end_matches('\\').to_ascii_lowercase()
}

fn is_fleet_or_node_pid(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    if !crate::win_pty::is_pid_alive(pid) {
        return false;
    }
    if pid == std::process::id() {
        return true;
    }
    let Some(name) = win_lock::process_image_name(pid) else {
        return false;
    };
    name == "node.exe"
        || name.starts_with("agent-fleet-core")
        || name.starts_with("agent_fleet_core")
        || name.starts_with("agent-fleet-slint")
        || name.starts_with("agent_fleet_slint")
        || name.starts_with("agentfleet")
}

fn probe_local_health(port: u16) -> bool {
    if port == 0 {
        return false;
    }
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(500)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
    let req = format!(
        "GET /api/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    );
    if stream.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    while buf.len() < 65_536 {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(_) => break,
        }
    }
    let text = String::from_utf8_lossy(&buf);
    let Some((head, body)) = text.split_once("\r\n\r\n") else {
        return false;
    };
    let Some(status_line) = head.lines().next() else {
        return false;
    };
    if !status_line.contains(" 200 ") {
        return false;
    }
    let Ok(val) = serde_json::from_str::<Value>(body.trim()) else {
        return false;
    };
    val["ok"].as_bool() == Some(true) && val["service"].as_str() == Some("agent-fleet")
}

fn parse_port_from_server_json(val: &Value) -> Option<u16> {
    if let Some(p) = val["port"].as_u64().and_then(|n| u16::try_from(n).ok()).filter(|p| *p > 0) {
        return Some(p);
    }
    let url_str = val["url"].as_str()?;
    let url = reqwest::Url::parse(url_str).ok()?;
    if url.scheme() == "http" && url.host_str() == Some("127.0.0.1") {
        url.port().filter(|p| *p > 0)
    } else {
        None
    }
}

/// Refuses offline mutations when `profile_dir` has a live Node/Rust core (`core.lock`, `server.pid`, or `server.json`).
pub fn ensure_profile_offline(profile_dir: &Path, role: &str) -> Result<()> {
    if !profile_dir.exists() {
        return Ok(());
    }

    let lock_file = profile_dir.join("core.lock");
    if win_lock::is_lock_file_held(&lock_file) {
        bail!(
            "Refusing profile operation: {role} profile '{}' is locked by a live Fleet core (core.lock is held). Close Agent Fleet or run 'fleet server stop' and retry.",
            profile_dir.display()
        );
    }

    let pid_file = profile_dir.join("server.pid");
    if pid_file.is_file()
        && let Ok(raw) = fs::read_to_string(&pid_file)
        && let Ok(pid) = raw.trim().parse::<u32>()
        && is_fleet_or_node_pid(pid)
    {
        bail!(
            "Refusing profile operation: {role} profile '{}' has a live core process (server.pid {pid} is alive). Close Agent Fleet or run 'fleet server stop' and retry.",
            profile_dir.display()
        );
    }

    let server_info = profile_dir.join("server.json");
    if server_info.is_file()
        && let Ok(raw) = fs::read_to_string(&server_info)
        && let Ok(val) = serde_json::from_str::<Value>(&raw)
    {
        if let Some(port) = parse_port_from_server_json(&val)
            && probe_local_health(port)
        {
            bail!(
                "Refusing profile operation: {role} profile '{}' has a live server responding on 127.0.0.1:{port} (server.json). Close Agent Fleet or run 'fleet server stop' and retry.",
                profile_dir.display()
            );
        }
        if let Some(pid) = val["pid"].as_u64().and_then(|n| u32::try_from(n).ok())
            && is_fleet_or_node_pid(pid)
        {
            bail!(
                "Refusing profile operation: {role} profile '{}' has a live core process referenced by server.json (pid {pid}). Close Agent Fleet or run 'fleet server stop' and retry.",
                profile_dir.display()
            );
        }
    }

    Ok(())
}

fn format_stamp(epoch_ms: u64) -> String {
    let total_secs = (epoch_ms / 1000) as i64;
    let millis = (epoch_ms % 1000) as u32;
    let days = total_secs.div_euclid(86_400);
    let secs_of_day = total_secs.rem_euclid(86_400) as u32;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;
    format!("{year:04}{m:02}{d:02}-{hour:02}{minute:02}{second:02}{millis:03}")
}

fn sidecar_path(base: &Path, suffix: &str) -> PathBuf {
    if suffix.is_empty() {
        return base.to_path_buf();
    }
    let mut os = base.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

fn copy_file_verified(src: &Path, dst: &Path) -> Result<()> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    let expected = fs::metadata(src)?.len();
    fs::copy(src, dst).with_context(|| format!("copy {} -> {}", src.display(), dst.display()))?;
    let actual = fs::metadata(dst)?.len();
    if actual != expected {
        bail!(
            "Copied file size mismatch for {}: expected {expected} bytes, got {actual}",
            dst.display()
        );
    }
    Ok(())
}

fn copy_db_with_sidecars(src_db: &Path, dst_db: &Path) -> Result<()> {
    for suffix in ["", "-wal", "-shm"] {
        let src = sidecar_path(src_db, suffix);
        let dst = sidecar_path(dst_db, suffix);
        if src.exists() {
            copy_file_verified(&src, &dst)?;
        } else if dst.exists() {
            fs::remove_file(&dst)
                .with_context(|| format!("remove stale sidecar {}", dst.display()))?;
        }
    }
    Ok(())
}

fn remove_db_with_sidecars(db_path: &Path) {
    for suffix in ["", "-wal", "-shm"] {
        let p = sidecar_path(db_path, suffix);
        if p.exists() {
            let _ = fs::remove_file(p);
        }
    }
}

fn remove_db_sidecars_only(db_path: &Path) {
    for suffix in ["-wal", "-shm"] {
        let p = sidecar_path(db_path, suffix);
        if p.exists() {
            let _ = fs::remove_file(p);
        }
    }
}

fn replace_file_atomically(src_staged: &Path, dst_target: &Path) -> Result<()> {
    if let Some(parent) = dst_target.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = dst_target.with_extension(format!(
        "tmp.{}",
        random_hex(6).unwrap_or_else(|_| std::process::id().to_string())
    ));
    copy_file_verified(src_staged, &tmp)?;
    if let Err(rename_err) = fs::rename(&tmp, dst_target) {
        if dst_target.exists() {
            let _ = fs::remove_file(dst_target);
            if fs::rename(&tmp, dst_target).is_ok() {
                return Ok(());
            }
        }
        let _ = fs::remove_file(&tmp);
        return Err(rename_err).with_context(|| {
            format!(
                "Failed to move {} -> {}",
                src_staged.display(),
                dst_target.display()
            )
        });
    }
    Ok(())
}

fn write_json_atomic(path: &Path, value: &Value) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let rendered = serde_json::to_string_pretty(value)? + "\n";
    let tmp = path.with_extension(format!(
        "json.{}.tmp",
        random_hex(6).unwrap_or_else(|_| std::process::id().to_string())
    ));
    let write_res = (|| -> Result<()> {
        let mut f = File::create(&tmp)?;
        f.write_all(rendered.as_bytes())?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)?;
        Ok(())
    })();
    if write_res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    write_res
}

fn read_json_value(path: &Path) -> Result<Value> {
    let raw = fs::read_to_string(path)
        .with_context(|| format!("Failed to read JSON file {}", path.display()))?;
    let clean = raw.trim_start_matches('\u{feff}');
    serde_json::from_str::<Value>(clean)
        .with_context(|| format!("Invalid JSON in {}", path.display()))
}

fn read_user_version(db: &SqliteDb) -> Result<i64> {
    let row = db
        .query_one("PRAGMA user_version", &[])?
        .context("PRAGMA user_version returned no rows")?;
    match row.get_by_index(0) {
        Some(SqliteVal::Int(v)) => Ok(*v),
        other => bail!("Unexpected PRAGMA user_version value: {other:?}"),
    }
}

fn list_user_tables(db: &SqliteDb) -> Result<BTreeSet<String>> {
    let rows = db.query_all(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
        &[],
    )?;
    let mut tables = BTreeSet::new();
    for row in rows {
        if let Some(SqliteVal::Text(name)) = row.get_by_index(0) {
            tables.insert(name.clone());
        }
    }
    Ok(tables)
}

fn query_table_count(db: &SqliteDb, table: &str, tables: &BTreeSet<String>) -> Result<u64> {
    if !tables.contains(table) {
        return Ok(0);
    }
    let sql = format!("SELECT count(*) AS c FROM \"{table}\"");
    let row = db
        .query_one(&sql, &[])?
        .with_context(|| format!("count returned no rows for {table}"))?;
    row.get_u64("c")
}

fn collect_db_counts(db: &SqliteDb) -> Result<ProfileCounts> {
    let tables = list_user_tables(db)?;
    Ok(ProfileCounts {
        plans: query_table_count(db, "plans", &tables)?,
        tasks: query_table_count(db, "tasks", &tables)?,
        runs: query_table_count(db, "runs", &tables)?,
        run_model_usage: query_table_count(db, "run_model_usage", &tables)?,
        quota_samples: query_table_count(db, "quota_samples", &tables)?,
        reviews: query_table_count(db, "task_reviews", &tables)?,
        bench_scores: query_table_count(db, "bench_scores", &tables)?,
        log_files: 0,
        brief_files: 0,
    })
}

fn list_files_with_ext(dir: &Path, ext: &str) -> Result<Vec<PathBuf>> {
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let path = entry.path();
        if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case(ext))
        {
            out.push(path);
        }
    }
    out.sort();
    Ok(out)
}

fn collect_profile_counts(db: &SqliteDb, profile_dir: &Path) -> Result<ProfileCounts> {
    let mut counts = collect_db_counts(db)?;
    counts.log_files = list_files_with_ext(&profile_dir.join("logs"), "jsonl")?.len() as u64;
    counts.brief_files = list_files_with_ext(&profile_dir.join("briefs"), "md")?.len() as u64;
    Ok(counts)
}

fn detect_excluded_files(dir: &Path) -> Vec<String> {
    let mut excluded = BTreeSet::new();
    for name in SECRET_AND_LOCK_FILES {
        if dir.join(name).exists() {
            excluded.insert(name.to_string());
        }
    }
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let fname = entry.file_name().to_string_lossy().into_owned();
            let lower = fname.to_ascii_lowercase();
            if lower == ".env"
                || lower.starts_with(".env.")
                || lower.ends_with(".key")
                || lower.ends_with(".pem")
                || lower == "auth.json"
                || lower.starts_with("credentials")
            {
                excluded.insert(fname);
            }
        }
    }
    excluded.into_iter().collect()
}

fn export_checkpointed_db(staged_src_db: &Path, out_db: &Path) -> Result<i64> {
    if out_db.exists() {
        remove_db_with_sidecars(out_db);
    }
    if let Some(parent) = out_db.parent() {
        fs::create_dir_all(parent)?;
    }
    let src = SqliteDb::open(staged_src_db)?;
    let _ = src.exec_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    let src_uv = read_user_version(&src)?;
    src.execute(
        "VACUUM INTO ?",
        &[BindVal::Text(out_db.to_string_lossy().into_owned())],
    )?;
    drop(src);

    let out = SqliteDb::open(out_db)?;
    let out_uv = read_user_version(&out)?;
    if out_uv != src_uv {
        out.exec_batch(&format!("PRAGMA user_version = {src_uv};"))?;
    }
    Ok(src_uv)
}

fn convert_active_to_interrupted(db: &SqliteDb, now: u64) -> Result<(Vec<String>, Vec<String>)> {
    let task_rows = db.query_all(
        "SELECT id FROM tasks WHERE status IN ('running', 'queued', 'taken_over') ORDER BY createdAt ASC, id ASC",
        &[],
    )?;
    let mut task_ids = Vec::with_capacity(task_rows.len());
    for row in task_rows {
        task_ids.push(row.get_string("id")?);
    }

    let run_rows = db.query_all(
        "SELECT id FROM runs WHERE status IN ('running', 'queued', 'taken_over') ORDER BY rowid ASC",
        &[],
    )?;
    let mut run_ids = Vec::with_capacity(run_rows.len());
    for row in run_rows {
        run_ids.push(row.get_string("id")?);
    }

    if !task_ids.is_empty() || !run_ids.is_empty() {
        db.exec_batch("BEGIN IMMEDIATE;")?;
        let res = (|| -> Result<()> {
            if !task_ids.is_empty() {
                db.execute(
                    "UPDATE tasks SET status = 'interrupted', finishedAt = COALESCE(finishedAt, ?) WHERE status IN ('running', 'queued', 'taken_over')",
                    &[BindVal::from(now)],
                )?;
            }
            if !run_ids.is_empty() {
                db.execute(
                    "UPDATE runs SET status = 'interrupted', pid = NULL, endedAt = COALESCE(endedAt, ?) WHERE status IN ('running', 'queued', 'taken_over')",
                    &[BindVal::from(now)],
                )?;
            }
            Ok(())
        })();
        match res {
            Ok(()) => db.exec_batch("COMMIT;")?,
            Err(e) => {
                let _ = db.exec_batch("ROLLBACK;");
                return Err(e);
            }
        }
    }

    let _ = STALE_ACTIVE_STATUSES;
    Ok((task_ids, run_ids))
}

fn merge_json_object(dst: &mut Map<String, Value>, src: &Map<String, Value>) {
    for (k, src_val) in src {
        if k.eq_ignore_ascii_case("token") {
            continue;
        }
        match (dst.get_mut(k), src_val) {
            (Some(Value::Object(dst_obj)), Value::Object(src_obj)) => {
                merge_json_object(dst_obj, src_obj);
            }
            _ => {
                dst.insert(k.clone(), src_val.clone());
            }
        }
    }
}

fn sanitize_top_level_object(mut val: Value) -> Value {
    if let Some(obj) = val.as_object_mut() {
        obj.remove("token");
    }
    val
}

fn merge_model_prices_values(src_val: Value, dst_val: Option<Value>) -> Result<Value> {
    let src_validated = prices::validate_model_prices(&src_val)
        .map_err(|e| anyhow::anyhow!("Invalid model-prices.json: {}", e.message))?;
    let Some(dst_existing) = dst_val else {
        return Ok(serde_json::to_value(&src_validated)?);
    };
    let Ok(mut merged) = prices::validate_model_prices(&dst_existing) else {
        return Ok(serde_json::to_value(&src_validated)?);
    };
    for (k, v) in src_validated.models {
        merged.models.insert(k, v);
    }
    for (k, v) in src_validated.credits {
        merged.credits.insert(k, v);
    }
    merged.rank_weights = src_validated.rank_weights;
    let out = serde_json::to_value(&merged)?;
    prices::validate_model_prices(&out)
        .map_err(|e| anyhow::anyhow!("Merged model-prices.json invalid: {}", e.message))?;
    Ok(out)
}

fn merge_connection_history_values(src_val: Value, dst_val: Option<Value>) -> Result<Value> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Hist {
        #[serde(default = "default_hist_ver")]
        version: u32,
        #[serde(default)]
        entries: Vec<ConnectionHistoryEntry>,
    }
    fn default_hist_ver() -> u32 {
        1
    }

    let src_hist: Hist = serde_json::from_value(src_val)
        .context("Invalid connection-history.json structure")?;
    let mut all_entries = src_hist.entries;
    if let Some(dst_existing) = dst_val
        && let Ok(dst_hist) = serde_json::from_value::<Hist>(dst_existing)
    {
        all_entries.extend(dst_hist.entries);
    }

    let mut dedup: BTreeMap<(String, String, u64), ConnectionHistoryEntry> = BTreeMap::new();
    for entry in all_entries {
        let key = (
            entry.id.clone(),
            entry.instance_id.clone().unwrap_or_default(),
            entry.connected_at,
        );
        dedup
            .entry(key)
            .and_modify(|existing| {
                if entry.last_seen_at > existing.last_seen_at {
                    *existing = entry.clone();
                }
            })
            .or_insert(entry);
    }
    let mut merged: Vec<ConnectionHistoryEntry> = dedup.into_values().collect();
    merged.sort_by(|a, b| {
        b.last_seen_at
            .cmp(&a.last_seen_at)
            .then_with(|| b.connected_at.cmp(&a.connected_at))
            .then_with(|| b.id.cmp(&a.id))
    });
    merged.truncate(200);
    Ok(serde_json::json!({
        "version": src_hist.version.max(1),
        "entries": merged,
    }))
}

fn stage_configs(
    src_dir: &Path,
    dst_dir: &Path,
    staged_cfg_dir: &Path,
    warnings: &mut Vec<String>,
) -> Result<Vec<String>> {
    fs::create_dir_all(staged_cfg_dir)?;
    let mut copied = Vec::new();
    for name in SAFE_CONFIG_FILES {
        let src_file = src_dir.join(name);
        if !src_file.is_file() {
            continue;
        }
        let src_val = match read_json_value(&src_file) {
            Ok(v) => v,
            Err(e) => {
                warnings.push(format!("Skipped invalid source config {name}: {e:#}"));
                continue;
            }
        };

        let dst_file = dst_dir.join(name);
        let dst_val = if dst_file.is_file() {
            match read_json_value(&dst_file) {
                Ok(v) => Some(v),
                Err(e) => {
                    warnings.push(format!(
                        "Existing destination {name} was invalid JSON and will be replaced: {e:#}"
                    ));
                    None
                }
            }
        } else {
            None
        };

        let merged_res: Result<Value> = match name {
            "model-prices.json" => merge_model_prices_values(src_val, dst_val),
            "connection-history.json" => merge_connection_history_values(src_val, dst_val),
            _ => {
                let clean_src = sanitize_top_level_object(src_val);
                match (dst_val.map(sanitize_top_level_object), clean_src) {
                    (Some(Value::Object(mut dst_obj)), Value::Object(src_obj)) => {
                        merge_json_object(&mut dst_obj, &src_obj);
                        Ok(Value::Object(dst_obj))
                    }
                    (_, src_other) => Ok(src_other),
                }
            }
        };

        match merged_res {
            Ok(merged) => {
                write_json_atomic(&staged_cfg_dir.join(name), &merged)?;
                copied.push(name.to_string());
            }
            Err(e) => {
                warnings.push(format!("Skipped config {name} during merge: {e:#}"));
            }
        }
    }
    Ok(copied)
}

fn copy_ext_dir(src_dir: &Path, dst_dir: &Path, ext: &str) -> Result<u64> {
    let files = list_files_with_ext(src_dir, ext)?;
    fs::create_dir_all(dst_dir)?;
    for src_file in &files {
        let Some(name) = src_file.file_name() else {
            continue;
        };
        copy_file_verified(src_file, &dst_dir.join(name))?;
    }
    Ok(files.len() as u64)
}

fn replace_ext_dir_from_staged(staged_sub: &Path, dst_sub: &Path, ext: &str) -> Result<()> {
    let existing = list_files_with_ext(dst_sub, ext)?;
    for old_file in existing {
        let _ = fs::remove_file(old_file);
    }
    let staged_files = list_files_with_ext(staged_sub, ext)?;
    if !staged_files.is_empty() {
        fs::create_dir_all(dst_sub)?;
        for f in staged_files {
            if let Some(name) = f.file_name() {
                copy_file_verified(&f, &dst_sub.join(name))?;
            }
        }
    }
    Ok(())
}

fn inspect_worktrees(
    db: &SqliteDb,
    profile_dir: &Path,
) -> Result<(Vec<WorktreeDiagnostic>, Vec<String>)> {
    let plan_rows = db.query_all("SELECT id, repoPath FROM plans", &[])?;
    let mut plan_repos: HashMap<String, String> = HashMap::new();
    for row in plan_rows {
        let id = row.get_string("id")?;
        let repo_path = row.get_string("repoPath")?;
        plan_repos.insert(id, repo_path);
    }

    let task_rows = db.query_all(
        "SELECT id, planId, status, branch, worktreePath, actualBranch FROM tasks ORDER BY createdAt ASC, id ASC",
        &[],
    )?;
    let mut diagnostics = Vec::with_capacity(task_rows.len());
    let mut warnings = Vec::new();
    let mut known_worktree_keys = HashSet::new();

    for row in task_rows {
        let task_id = row.get_string("id")?;
        let plan_id = row.get_string("planId")?;
        let task_status = row.get_string("status")?;
        let branch = row.get_string("branch")?;
        let worktree_path = row.get_string("worktreePath")?;
        let stored_actual_branch = row.get_opt_string("actualBranch")?.filter(|s| !s.is_empty());

        if !worktree_path.is_empty() {
            known_worktree_keys.insert(normalize_path_key(Path::new(&worktree_path)));
        }

        let repo_path = plan_repos.get(&plan_id).cloned().unwrap_or_default();
        let expected_branch = stored_actual_branch.clone().unwrap_or_else(|| branch.clone());
        let repo_exists = !repo_path.is_empty() && Path::new(&repo_path).exists();
        let wt_p = Path::new(&worktree_path);
        let worktree_exists = !worktree_path.is_empty() && wt_p.exists();
        let is_closed = matches!(task_status.as_str(), "merged" | "discarded");

        let mut actual_branch = None;
        let mut valid = true;
        let mut warning = None;

        if worktree_exists {
            match win_lock::spawn_git_readonly(wt_p, &["rev-parse", "--is-inside-work-tree"]) {
                Ok(out) if out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == "true" => {
                    let br_out = win_lock::spawn_git_readonly(wt_p, &["branch", "--show-current"]);
                    let current = br_out
                        .ok()
                        .filter(|o| o.status.success())
                        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                        .unwrap_or_default();
                    if current.is_empty() {
                        let head_sha = win_lock::spawn_git_readonly(wt_p, &["rev-parse", "--short", "HEAD"])
                            .ok()
                            .filter(|o| o.status.success())
                            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                            .filter(|s| !s.is_empty());
                        actual_branch = head_sha.map(|sha| format!("HEAD@{sha}"));
                        if !is_closed {
                            valid = false;
                            warning = Some(format!(
                                "Task {task_id}: worktree '{worktree_path}' is in detached HEAD state (expected '{expected_branch}')"
                            ));
                        }
                    } else {
                        actual_branch = Some(current.clone());
                        if !is_closed && !expected_branch.is_empty() && current != expected_branch {
                            valid = false;
                            warning = Some(format!(
                                "Task {task_id}: worktree branch '{current}' differs from expected '{expected_branch}'"
                            ));
                        }
                    }
                }
                Ok(_) | Err(_) => {
                    if !is_closed {
                        valid = false;
                        warning = Some(format!(
                            "Task {task_id}: worktree path is not a valid git worktree: {worktree_path}"
                        ));
                    }
                }
            }
        } else if !is_closed {
            valid = false;
            warning = Some(if !repo_exists {
                format!(
                    "Task {task_id}: repository path missing ('{repo_path}') and worktree missing ('{worktree_path}')"
                )
            } else {
                format!("Task {task_id}: worktree path missing: {worktree_path}")
            });
        }

        if let Some(ref w) = warning {
            warnings.push(w.clone());
        }

        diagnostics.push(WorktreeDiagnostic {
            task_id,
            plan_id,
            task_status,
            repo_path,
            worktree_path,
            expected_branch,
            actual_branch,
            repo_exists,
            worktree_exists,
            valid,
            warning,
        });
    }

    let wt_root = profile_dir.join("worktrees");
    if wt_root.is_dir()
        && let Ok(repos) = fs::read_dir(&wt_root)
    {
        for repo_entry in repos.flatten() {
            if !repo_entry.file_type().is_ok_and(|ft| ft.is_dir()) {
                continue;
            }
            if let Ok(tasks) = fs::read_dir(repo_entry.path()) {
                for task_entry in tasks.flatten() {
                    if !task_entry.file_type().is_ok_and(|ft| ft.is_dir()) {
                        continue;
                    }
                    let key = normalize_path_key(&task_entry.path());
                    if !known_worktree_keys.contains(&key) {
                        warnings.push(format!(
                            "Orphaned worktree directory on disk (left untouched): {}",
                            task_entry.path().display()
                        ));
                    }
                }
            }
        }
    }

    Ok((diagnostics, warnings))
}

struct SnapshotCreated {
    snapshot_dir: PathBuf,
    db_backup_path: Option<PathBuf>,
    user_version: Option<i64>,
    copied_files: Vec<String>,
    excluded_files: Vec<String>,
    counts: Option<ProfileCounts>,
    warnings: Vec<String>,
}

fn create_profile_backup_snapshot(paths: &CorePaths, reason: &str) -> Result<SnapshotCreated> {
    if !paths.data_dir.is_dir() {
        bail!("Profile directory does not exist: {}", paths.data_dir.display());
    }
    let backups_root = paths.backups_dir();
    fs::create_dir_all(&backups_root)?;

    let hex = random_hex(4).unwrap_or_else(|_| format!("{:08x}", std::process::id()));
    let snapshot_dir = backups_root.join(format!("profile-{reason}-{}-{hex}", format_stamp(now_ms())));
    fs::create_dir_all(&snapshot_dir)?;

    let excluded_files = detect_excluded_files(&paths.data_dir);
    let mut warnings = Vec::new();
    let mut copied_files = Vec::new();
    let mut copied_configs = Vec::new();
    let mut had_db = false;
    let mut db_backup_path = None;
    let mut user_version = None;
    let mut counts = None;

    let src_db = paths.db();
    if src_db.is_file() {
        had_db = true;
        let stage_guard = TempDirGuard::new(snapshot_dir.join(".db-stage"))?;
        let staged_db = stage_guard.path().join("fleet.db");
        copy_db_with_sidecars(&src_db, &staged_db)?;

        let check = db_maintenance::check_database(&staged_db);
        let target_db = snapshot_dir.join("fleet.db");
        if check.ok {
            let uv = export_checkpointed_db(&staged_db, &target_db)?;
            let post = db_maintenance::check_database(&target_db);
            if !post.ok {
                bail!(
                    "Backup database integrity check failed: {}",
                    post.errors.join("; ")
                );
            }
            let db_handle = SqliteDb::open(&target_db)?;
            counts = Some(collect_profile_counts(&db_handle, &paths.data_dir)?);
            user_version = Some(uv);
        } else {
            warnings.push(format!(
                "Database integrity check reported errors before backup ({}); copied database with WAL/SHM sidecars.",
                check.errors.join("; ")
            ));
            copy_db_with_sidecars(&staged_db, &target_db)?;
        }
        drop(stage_guard);
        copied_files.push("fleet.db".to_string());
        db_backup_path = Some(target_db);
    }

    let cfg_backup_dir = snapshot_dir.join("configs");
    fs::create_dir_all(&cfg_backup_dir)?;
    for name in SAFE_CONFIG_FILES {
        let p = paths.data_dir.join(name);
        if p.is_file() {
            copy_file_verified(&p, &cfg_backup_dir.join(name))?;
            copied_configs.push(name.to_string());
            copied_files.push(name.to_string());
        }
    }
    let manifest_file = paths.migration_manifest();
    let had_migration_manifest = manifest_file.is_file();
    if had_migration_manifest {
        copy_file_verified(&manifest_file, &cfg_backup_dir.join("migration-manifest.json"))?;
        copied_files.push("migration-manifest.json".to_string());
    }

    let log_files = copy_ext_dir(&paths.data_dir.join("logs"), &snapshot_dir.join("logs"), "jsonl")?;
    if log_files > 0 {
        copied_files.push(format!("logs/*.jsonl ({log_files})"));
    }
    let brief_files = copy_ext_dir(&paths.data_dir.join("briefs"), &snapshot_dir.join("briefs"), "md")?;
    if brief_files > 0 {
        copied_files.push(format!("briefs/*.md ({brief_files})"));
    }

    let meta = BackupMetadata {
        version: 1,
        reason: reason.to_string(),
        created_at: now_ms(),
        profile_dir: paths.data_dir.to_string_lossy().into_owned(),
        had_db,
        user_version,
        copied_configs,
        had_migration_manifest,
        log_files,
        brief_files,
    };
    write_json_atomic(
        &snapshot_dir.join("backup-meta.json"),
        &serde_json::to_value(&meta)?,
    )?;

    Ok(SnapshotCreated {
        snapshot_dir,
        db_backup_path,
        user_version,
        copied_files,
        excluded_files,
        counts,
        warnings,
    })
}

fn validate_jsonl_logs(logs_dir: &Path, warnings: &mut Vec<String>) -> Result<Vec<String>> {
    let mut invalid = Vec::new();
    for path in list_files_with_ext(logs_dir, "jsonl")? {
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown.jsonl")
            .to_string();
        let file = match File::open(&path) {
            Ok(f) => f,
            Err(_) => {
                invalid.push(name);
                continue;
            }
        };
        let mut reader = BufReader::new(file);
        let mut lines = Vec::new();
        let mut read_ok = true;
        loop {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => lines.push(line),
                Err(_) => {
                    read_ok = false;
                    break;
                }
            }
        }
        if !read_ok {
            invalid.push(name);
            continue;
        }
        let non_empty: Vec<&str> = lines
            .iter()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty())
            .collect();
        for (idx, line) in non_empty.iter().enumerate() {
            if serde_json::from_str::<Value>(line).is_err() {
                if idx + 1 == non_empty.len() {
                    warnings.push(format!("Torn trailing JSONL line in logs/{name}"));
                } else {
                    invalid.push(name.clone());
                    break;
                }
            }
        }
    }
    Ok(invalid)
}

fn validate_briefs(briefs_dir: &Path) -> Result<Vec<String>> {
    let mut errors = Vec::new();
    for path in list_files_with_ext(briefs_dir, "md")? {
        if let Err(e) = fs::read_to_string(&path) {
            let name = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("unknown.md");
            errors.push(format!("Unreadable brief briefs/{name}: {e}"));
        }
    }
    Ok(errors)
}

fn dst_has_existing_profile_data(dst_dir: &Path) -> bool {
    if !dst_dir.is_dir() {
        return false;
    }
    if dst_dir.join("fleet.db").exists() || dst_dir.join("migration-manifest.json").exists() {
        return true;
    }
    for name in SAFE_CONFIG_FILES {
        if dst_dir.join(name).exists() {
            return true;
        }
    }
    list_files_with_ext(&dst_dir.join("logs"), "jsonl")
        .map(|v| !v.is_empty())
        .unwrap_or(false)
        || list_files_with_ext(&dst_dir.join("briefs"), "md")
            .map(|v| !v.is_empty())
            .unwrap_or(false)
}

/// Imports a legacy/existing profile into `dst_dir` without mutating `src_dir`.
pub fn import_profile(src_dir: &Path, dst_dir: &Path, dry_run: bool) -> Result<ProfileImportResult> {
    if !src_dir.is_dir() {
        bail!("Source profile directory does not exist: {}", src_dir.display());
    }
    if normalize_path_key(src_dir) == normalize_path_key(dst_dir) {
        bail!(
            "Source and destination profile directories must be different: {}",
            src_dir.display()
        );
    }

    ensure_profile_offline(src_dir, "source")?;
    ensure_profile_offline(dst_dir, "destination")?;

    let src_db = src_dir.join("fleet.db");
    if !src_db.is_file() {
        bail!("Source database not found: {}", src_db.display());
    }

    let dst_existed_before = dst_has_existing_profile_data(dst_dir);
    let dst_dir_existed_on_disk = dst_dir.exists();

    let staging_parent = if dry_run {
        std::env::temp_dir()
    } else {
        fs::create_dir_all(dst_dir)
            .with_context(|| format!("Failed to create destination directory {}", dst_dir.display()))?;
        dst_dir.to_path_buf()
    };
    let staging_name = format!(
        ".import-staging-{}",
        random_hex(6).unwrap_or_else(|_| std::process::id().to_string())
    );
    let staging_guard = TempDirGuard::new(staging_parent.join(staging_name));
    let staging_guard = match staging_guard {
        Ok(g) => g,
        Err(e) => {
            if !dry_run && !dst_dir_existed_on_disk {
                let _ = fs::remove_dir(dst_dir);
            }
            return Err(e);
        }
    };

    let run_res = (|| -> Result<ProfileImportResult> {
        let src_stage_dir = staging_guard.path().join("src-copy");
        fs::create_dir_all(&src_stage_dir)?;
        let staged_src_db = src_stage_dir.join("fleet.db");
        copy_db_with_sidecars(&src_db, &staged_src_db)?;

        let src_check = db_maintenance::check_database(&staged_src_db);
        if !src_check.ok {
            bail!(
                "Source database integrity check failed before import: {}",
                src_check.errors.join("; ")
            );
        }

        let src_conn = SqliteDb::open(&staged_src_db)?;
        let src_uv = read_user_version(&src_conn)?;
        if src_uv > i64::from(SCHEMA_VERSION) {
            bail!(
                "Unsupported source schema user_version {src_uv}; expected <= {SCHEMA_VERSION}"
            );
        }
        let src_tables = list_user_tables(&src_conn)?;
        for core_table in ["plans", "tasks", "runs"] {
            if !src_tables.contains(core_table) {
                bail!(
                    "Source database '{}' is missing required table '{core_table}'",
                    src_db.display()
                );
            }
        }
        let counts_src = collect_profile_counts(&src_conn, src_dir)?;
        drop(src_conn);

        let dst_stage_dir = staging_guard.path().join("dst-stage");
        fs::create_dir_all(&dst_stage_dir)?;
        let staged_dst_db = dst_stage_dir.join("fleet.db");

        let exported_uv = export_checkpointed_db(&staged_src_db, &staged_dst_db)?;
        if exported_uv < i64::from(SCHEMA_VERSION) {
            // Legacy v0/v1 databases receive additive schema columns/tables in staging so user_version == 2.
            let migrated_store = crate::core::store::Store::open(CorePaths {
                data_dir: dst_stage_dir.clone(),
            })?;
            drop(migrated_store);
        }

        let mut warnings = Vec::new();
        let excluded_files = detect_excluded_files(src_dir);

        let dst_conn = SqliteDb::open(&staged_dst_db)?;
        let (interrupted_task_ids, interrupted_run_ids) =
            convert_active_to_interrupted(&dst_conn, now_ms())?;

        // Verify all 7 tables and user_version == 2, then flush WAL completely into single-file staged DB.
        let dst_tables = list_user_tables(&dst_conn)?;
        for table in REQUIRED_TABLES {
            if !dst_tables.contains(table) {
                bail!("Staged destination database missing required table '{table}'");
            }
        }
        let dst_uv = read_user_version(&dst_conn)?;
        if dst_uv != i64::from(SCHEMA_VERSION) {
            bail!("Staged destination user_version is {dst_uv}, expected {SCHEMA_VERSION}");
        }
        let _ = dst_conn.exec_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode = DELETE;");
        drop(dst_conn);

        let dst_stage_check = db_maintenance::check_database(&staged_dst_db);
        if !dst_stage_check.ok {
            bail!(
                "Staged destination database failed integrity check: {}",
                dst_stage_check.errors.join("; ")
            );
        }

        copy_ext_dir(&src_dir.join("logs"), &dst_stage_dir.join("logs"), "jsonl")?;
        copy_ext_dir(&src_dir.join("briefs"), &dst_stage_dir.join("briefs"), "md")?;
        let copied_configs = stage_configs(
            src_dir,
            dst_dir,
            &dst_stage_dir.join("configs"),
            &mut warnings,
        )?;

        let verify_conn = SqliteDb::open(&staged_dst_db)?;
        let counts_dst = collect_profile_counts(&verify_conn, &dst_stage_dir)?;
        let (worktrees, wt_warnings) = inspect_worktrees(&verify_conn, src_dir)?;
        drop(verify_conn);
        remove_db_sidecars_only(&staged_dst_db);
        warnings.extend(wt_warnings);

        if counts_src != counts_dst {
            bail!(
                "Count parity check failed between source and staged destination: src={counts_src:?}, dst={counts_dst:?}"
            );
        }

        let mut backup_dir_str = None;
        let mut backup_db_str = None;
        if !dry_run && dst_existed_before {
            let dst_paths = CorePaths::from_dir(dst_dir.to_path_buf())?;
            let snap = create_profile_backup_snapshot(&dst_paths, "pre-import")?;
            backup_dir_str = Some(snap.snapshot_dir.to_string_lossy().into_owned());
            backup_db_str = snap
                .db_backup_path
                .map(|p| p.to_string_lossy().into_owned());
            warnings.extend(snap.warnings);
        }

        let manifest = ProfileMigrationManifest {
            schema_version: SCHEMA_VERSION,
            manifest_version: MANIFEST_VERSION,
            migration_id: format!(
                "mig-{}",
                random_hex(6).unwrap_or_else(|_| now_ms().to_string())
            ),
            created_at: now_ms(),
            src_dir: src_dir.to_string_lossy().into_owned(),
            dst_dir: dst_dir.to_string_lossy().into_owned(),
            backup_dir: backup_dir_str.clone(),
            backup_db_path: backup_db_str,
            dst_existed_before,
            db_user_version: dst_uv,
            integrity_ok: true,
            counts_src,
            counts_dst,
            interrupted_task_ids,
            interrupted_run_ids,
            copied_configs: copied_configs.clone(),
            excluded_files,
            worktrees,
            warnings: warnings.clone(),
        };

        if dry_run {
            return Ok(ProfileImportResult {
                ok: true,
                dry_run: true,
                src_dir: manifest.src_dir.clone(),
                dst_dir: manifest.dst_dir.clone(),
                manifest_path: None,
                backup_dir: None,
                manifest: Some(manifest),
                errors: Vec::new(),
                warnings,
            });
        }

        // Publish staged artifacts into dst, restoring from pre-import backup if any step fails.
        let dst_paths = CorePaths::from_dir(dst_dir.to_path_buf())?;
        let publish_res = (|| -> Result<PathBuf> {
            remove_db_sidecars_only(&dst_paths.db());
            replace_file_atomically(&staged_dst_db, &dst_paths.db())?;
            replace_ext_dir_from_staged(&dst_stage_dir.join("logs"), &dst_dir.join("logs"), "jsonl")?;
            replace_ext_dir_from_staged(
                &dst_stage_dir.join("briefs"),
                &dst_dir.join("briefs"),
                "md",
            )?;
            for name in &copied_configs {
                replace_file_atomically(
                    &dst_stage_dir.join("configs").join(name),
                    &dst_dir.join(name),
                )?;
            }
            let final_check = db_maintenance::check_database(&dst_paths.db());
            if !final_check.ok {
                bail!(
                    "Published destination database failed integrity check: {}",
                    final_check.errors.join("; ")
                );
            }
            let manifest_path = dst_paths.migration_manifest();
            write_json_atomic(&manifest_path, &serde_json::to_value(&manifest)?)?;
            Ok(manifest_path)
        })();

        let manifest_path = match publish_res {
            Ok(p) => p,
            Err(err) => {
                if let Some(ref bdir) = backup_dir_str {
                    let _ = restore_backup_into_dst(Path::new(bdir), dst_dir, &copied_configs);
                }
                return Err(err);
            }
        };

        Ok(ProfileImportResult {
            ok: true,
            dry_run: false,
            src_dir: manifest.src_dir.clone(),
            dst_dir: manifest.dst_dir.clone(),
            manifest_path: Some(manifest_path.to_string_lossy().into_owned()),
            backup_dir: backup_dir_str,
            manifest: Some(manifest),
            errors: Vec::new(),
            warnings,
        })
    })();

    drop(staging_guard);
    if run_res.is_err() && !dry_run && !dst_dir_existed_on_disk {
        let _ = fs::remove_dir_all(dst_dir);
    }
    run_res
}

/// Creates a consistent, checkpointed backup snapshot (DB + configs + logs + briefs, zero secrets).
pub fn backup_profile(paths: &CorePaths) -> Result<ProfileBackupResult> {
    if !paths.data_dir.is_dir() {
        bail!("Profile directory does not exist: {}", paths.data_dir.display());
    }
    ensure_profile_offline(&paths.data_dir, "target")?;
    if !paths.db().is_file() {
        bail!("Database file not found: {}", paths.db().display());
    }
    let snap = create_profile_backup_snapshot(paths, "manual")?;
    Ok(ProfileBackupResult {
        ok: true,
        profile_dir: paths.data_dir.to_string_lossy().into_owned(),
        backup_dir: snap.snapshot_dir.to_string_lossy().into_owned(),
        db_backup_path: snap
            .db_backup_path
            .map(|p| p.to_string_lossy().into_owned()),
        user_version: snap.user_version,
        copied_files: snap.copied_files,
        excluded_files: snap.excluded_files,
        counts: snap.counts,
        warnings: snap.warnings,
        errors: Vec::new(),
    })
}

/// Validates SQLite integrity, `user_version == 2`, JSON configs, logs/briefs, and worktrees without mutating the profile.
pub fn verify_profile(paths: &CorePaths) -> Result<ProfileVerifyResult> {
    let profile_str = paths.data_dir.to_string_lossy().into_owned();
    if !paths.data_dir.is_dir() {
        return Ok(ProfileVerifyResult {
            ok: false,
            profile_dir: profile_str,
            errors: vec![format!(
                "Profile directory does not exist: {}",
                paths.data_dir.display()
            )],
            ..Default::default()
        });
    }

    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let mut json_files_checked = Vec::new();
    let mut invalid_json_files = Vec::new();

    for name in SAFE_CONFIG_FILES {
        let p = paths.data_dir.join(name);
        if p.is_file() {
            json_files_checked.push(name.to_string());
            match read_json_value(&p) {
                Ok(val) => {
                    if name == "model-prices.json"
                        && let Err(e) = prices::validate_model_prices(&val)
                    {
                        invalid_json_files.push(name.to_string());
                        errors.push(format!("Invalid {name}: {}", e.message));
                    }
                }
                Err(e) => {
                    invalid_json_files.push(name.to_string());
                    errors.push(format!("Invalid JSON in {name}: {e:#}"));
                }
            }
        }
    }

    let mut parsed_manifest: Option<ProfileMigrationManifest> = None;
    let manifest_path = paths.migration_manifest();
    if manifest_path.is_file() {
        json_files_checked.push("migration-manifest.json".to_string());
        match read_json_value(&manifest_path)
            .and_then(|v| serde_json::from_value::<ProfileMigrationManifest>(v).map_err(Into::into))
        {
            Ok(m) => parsed_manifest = Some(m),
            Err(e) => {
                invalid_json_files.push("migration-manifest.json".to_string());
                errors.push(format!("Invalid migration-manifest.json: {e:#}"));
            }
        }
    }

    let invalid_log_files = validate_jsonl_logs(&paths.data_dir.join("logs"), &mut warnings)?;
    if !invalid_log_files.is_empty() {
        errors.push(format!(
            "Invalid JSONL log files: {}",
            invalid_log_files.join(", ")
        ));
    }
    let brief_errors = validate_briefs(&paths.data_dir.join("briefs"))?;
    errors.extend(brief_errors);

    let db_path = paths.db();
    if !db_path.is_file() {
        errors.push(format!("Database file not found: {}", db_path.display()));
        return Ok(ProfileVerifyResult {
            ok: false,
            profile_dir: profile_str,
            db_exists: false,
            json_files_checked,
            invalid_json_files,
            invalid_log_files,
            warnings,
            errors,
            ..Default::default()
        });
    }

    // Inspect a temporary staged copy so verify_profile NEVER touches the verified profile's WAL/SHM/mtime.
    let temp_dir = std::env::temp_dir().join(format!(
        "fleet-profile-verify-{}",
        random_hex(6).unwrap_or_else(|_| std::process::id().to_string())
    ));
    let guard = TempDirGuard::new(temp_dir)?;
    let staged_db = guard.path().join("fleet.db");
    copy_db_with_sidecars(&db_path, &staged_db)?;

    let db_check = db_maintenance::check_database(&staged_db);
    let db_integrity_ok = db_check.ok;
    if !db_integrity_ok {
        errors.extend(db_check.errors);
    }

    let mut user_version = None;
    let mut downgrade_compatible = false;
    let mut counts = None;
    let mut worktrees = Vec::new();
    let mut missing_log_files = Vec::new();

    if db_integrity_ok {
        let db = SqliteDb::open(&staged_db)?;
        let uv = read_user_version(&db)?;
        user_version = Some(uv);
        let tables = list_user_tables(&db)?;
        let missing_tables: Vec<&str> = REQUIRED_TABLES
            .iter()
            .copied()
            .filter(|t| !tables.contains(*t))
            .collect();
        if !missing_tables.is_empty() {
            errors.push(format!(
                "Database missing required schema tables: {}",
                missing_tables.join(", ")
            ));
        }
        if uv != i64::from(SCHEMA_VERSION) {
            errors.push(format!(
                "Expected SQLite user_version == {SCHEMA_VERSION} for 2.7.45 compatibility, got {uv}"
            ));
        } else if missing_tables.is_empty() {
            downgrade_compatible = true;
        }

        let current_counts = collect_profile_counts(&db, &paths.data_dir)?;
        if let Some(ref manifest) = parsed_manifest
            && current_counts != manifest.counts_dst
        {
            warnings.push(format!(
                "Profile counts differ from migration manifest (manifest={:?}, current={:?})",
                manifest.counts_dst, current_counts
            ));
        }

        // Check for runs that appear to have started without a corresponding JSONL log file.
        let started_runs = db.query_all(
            "SELECT id FROM runs WHERE startedAt IS NOT NULL ORDER BY rowid ASC",
            &[],
        )?;
        for row in started_runs {
            let run_id = row.get_string("id")?;
            let log_rel = format!("logs/{run_id}.jsonl");
            if !paths.data_dir.join(&log_rel).is_file() {
                missing_log_files.push(log_rel.clone());
                warnings.push(format!("Missing log file for started run {run_id}: {log_rel}"));
            }
        }

        let (wt_diags, wt_warnings) = inspect_worktrees(&db, &paths.data_dir)?;
        worktrees = wt_diags;
        warnings.extend(wt_warnings);
        counts = Some(current_counts);
    }

    let ok = db_integrity_ok
        && downgrade_compatible
        && invalid_json_files.is_empty()
        && invalid_log_files.is_empty()
        && errors.is_empty();

    Ok(ProfileVerifyResult {
        ok,
        profile_dir: profile_str,
        db_exists: true,
        db_integrity_ok,
        user_version,
        downgrade_compatible,
        counts,
        json_files_checked,
        invalid_json_files,
        missing_log_files,
        invalid_log_files,
        missing_brief_files: Vec::new(),
        worktrees,
        warnings,
        errors,
    })
}

fn restore_backup_into_dst(
    backup_dir: &Path,
    dst_dir: &Path,
    imported_configs: &[String],
) -> Result<()> {
    if !backup_dir.is_dir() {
        bail!("Backup snapshot directory not found: {}", backup_dir.display());
    }

    let meta_path = backup_dir.join("backup-meta.json");
    let meta: BackupMetadata = serde_json::from_value(read_json_value(&meta_path)?)
        .context("Invalid backup-meta.json in backup snapshot")?;

    let backup_db = backup_dir.join("fleet.db");
    if meta.had_db {
        if !backup_db.is_file() {
            bail!("Backup snapshot is missing fleet.db: {}", backup_db.display());
        }
        let check = db_maintenance::check_database(&backup_db);
        if !check.ok {
            bail!(
                "Backup database failed integrity check: {}",
                check.errors.join("; ")
            );
        }
        remove_db_sidecars_only(&dst_dir.join("fleet.db"));
        replace_file_atomically(&backup_db, &dst_dir.join("fleet.db"))?;
    } else {
        remove_db_with_sidecars(&dst_dir.join("fleet.db"));
    }

    // Restore backed up configs and remove configs introduced only by the rolled-back import.
    let backed_cfg_set: HashSet<&str> = meta.copied_configs.iter().map(String::as_str).collect();
    for cfg in imported_configs {
        if !backed_cfg_set.contains(cfg.as_str()) {
            let p = dst_dir.join(cfg);
            if p.is_file() {
                let _ = fs::remove_file(p);
            }
        }
    }
    let cfg_dir = backup_dir.join("configs");
    for cfg in &meta.copied_configs {
        let src = cfg_dir.join(cfg);
        if src.is_file() {
            replace_file_atomically(&src, &dst_dir.join(cfg))?;
        }
    }

    let manifest_dst = dst_dir.join("migration-manifest.json");
    if meta.had_migration_manifest {
        let prev_manifest = cfg_dir.join("migration-manifest.json");
        if prev_manifest.is_file() {
            replace_file_atomically(&prev_manifest, &manifest_dst)?;
        }
    } else if manifest_dst.is_file() {
        let _ = fs::remove_file(manifest_dst);
    }

    replace_ext_dir_from_staged(&backup_dir.join("logs"), &dst_dir.join("logs"), "jsonl")?;
    replace_ext_dir_from_staged(&backup_dir.join("briefs"), &dst_dir.join("briefs"), "md")?;
    Ok(())
}

fn validate_legacy_source_compatibility(src_dir: &Path) -> Result<(bool, Option<i64>, bool, Option<String>)> {
    if !src_dir.is_dir() {
        return Ok((
            false,
            None,
            false,
            Some(format!("Source profile directory not found: {}", src_dir.display())),
        ));
    }
    let src_db = src_dir.join("fleet.db");
    if !src_db.is_file() {
        return Ok((
            false,
            None,
            false,
            Some(format!("Source database not found: {}", src_db.display())),
        ));
    }
    let temp_dir = std::env::temp_dir().join(format!(
        "fleet-rollback-src-check-{}",
        random_hex(6).unwrap_or_else(|_| std::process::id().to_string())
    ));
    let guard = TempDirGuard::new(temp_dir)?;
    let staged_src = guard.path().join("fleet.db");
    copy_db_with_sidecars(&src_db, &staged_src)?;

    let check = db_maintenance::check_database(&staged_src);
    if !check.ok {
        return Ok((
            false,
            None,
            false,
            Some(format!(
                "Source database integrity check failed: {}",
                check.errors.join("; ")
            )),
        ));
    }

    let db = SqliteDb::open(&staged_src)?;
    let uv = read_user_version(&db)?;
    let tables = list_user_tables(&db)?;
    let has_all_7 = REQUIRED_TABLES.iter().all(|t| tables.contains(*t));
    let ready = uv == i64::from(SCHEMA_VERSION) && has_all_7;
    let warn = if !ready {
        Some(format!(
            "Source profile schema is not compatible with 2.7.45 (user_version={uv}, hasAll7Tables={has_all_7})"
        ))
    } else {
        None
    };
    Ok((true, Some(uv), ready, warn))
}

/// Restores `dst` from its pre-import backup snapshot (or clears fresh imported data) and validates `src` `user_version == 2` compatibility for `2.7.45`.
pub fn rollback_profile(manifest_path: &Path, dry_run: bool) -> Result<ProfileRollbackResult> {
    if !manifest_path.is_file() {
        bail!("Migration manifest not found: {}", manifest_path.display());
    }
    let manifest: ProfileMigrationManifest =
        serde_json::from_value(read_json_value(manifest_path)?)
            .with_context(|| format!("Invalid migration manifest {}", manifest_path.display()))?;

    let src_dir = PathBuf::from(&manifest.src_dir);
    let dst_dir = PathBuf::from(&manifest.dst_dir);
    ensure_profile_offline(&dst_dir, "destination")?;
    ensure_profile_offline(&src_dir, "source")?;

    let mut warnings = Vec::new();
    let (src_integrity_ok, src_user_version, src_ready_for_legacy, src_warn) =
        validate_legacy_source_compatibility(&src_dir)?;
    if let Some(w) = src_warn {
        warnings.push(w);
    }

    if manifest.dst_existed_before {
        let backup_dir_str = manifest
            .backup_dir
            .as_deref()
            .context("Manifest marks dstExistedBefore=true but backupDir is missing")?;
        let backup_dir = PathBuf::from(backup_dir_str);
        if !backup_dir.is_dir() {
            bail!(
                "Pre-import backup directory does not exist: {}",
                backup_dir.display()
            );
        }
        let meta_path = backup_dir.join("backup-meta.json");
        let meta: BackupMetadata = serde_json::from_value(read_json_value(&meta_path)?)
            .context("Invalid backup-meta.json in backup snapshot")?;
        if meta.had_db {
            let backup_db = backup_dir.join("fleet.db");
            let check = db_maintenance::check_database(&backup_db);
            if !check.ok {
                bail!(
                    "Pre-import backup database failed integrity check: {}",
                    check.errors.join("; ")
                );
            }
        }

        if dry_run {
            return Ok(ProfileRollbackResult {
                ok: true,
                dry_run: true,
                manifest_path: manifest_path.to_string_lossy().into_owned(),
                src_dir: manifest.src_dir,
                dst_dir: manifest.dst_dir,
                restored_from: Some(backup_dir_str.to_string()),
                restored_dst: false,
                src_integrity_ok,
                src_user_version,
                src_ready_for_legacy,
                warnings,
                errors: Vec::new(),
            });
        }

        restore_backup_into_dst(&backup_dir, &dst_dir, &manifest.copied_configs)?;
        if meta.had_db {
            let post = db_maintenance::check_database(&dst_dir.join("fleet.db"));
            if !post.ok {
                bail!(
                    "Restored destination database failed integrity check: {}",
                    post.errors.join("; ")
                );
            }
        }
        return Ok(ProfileRollbackResult {
            ok: true,
            dry_run: false,
            manifest_path: manifest_path.to_string_lossy().into_owned(),
            src_dir: manifest.src_dir,
            dst_dir: manifest.dst_dir,
            restored_from: Some(backup_dir_str.to_string()),
            restored_dst: true,
            src_integrity_ok,
            src_user_version,
            src_ready_for_legacy,
            warnings,
            errors: Vec::new(),
        });
    }

    // Destination was newly created for this import: clean imported files on non-dry-run rollback.
    if dry_run {
        return Ok(ProfileRollbackResult {
            ok: src_ready_for_legacy,
            dry_run: true,
            manifest_path: manifest_path.to_string_lossy().into_owned(),
            src_dir: manifest.src_dir,
            dst_dir: manifest.dst_dir,
            restored_from: None,
            restored_dst: false,
            src_integrity_ok,
            src_user_version,
            src_ready_for_legacy,
            warnings,
            errors: if src_ready_for_legacy {
                Vec::new()
            } else {
                vec!["Source profile is not ready for legacy 2.7.45 rollback".to_string()]
            },
        });
    }

    if dst_dir.is_dir() {
        remove_db_with_sidecars(&dst_dir.join("fleet.db"));
        for cfg in &manifest.copied_configs {
            let p = dst_dir.join(cfg);
            if p.is_file() {
                let _ = fs::remove_file(p);
            }
        }
        let _ = fs::remove_dir_all(dst_dir.join("logs"));
        let _ = fs::remove_dir_all(dst_dir.join("briefs"));
        let dst_manifest = dst_dir.join("migration-manifest.json");
        if dst_manifest.is_file() {
            let _ = fs::remove_file(dst_manifest);
        }
    }

    Ok(ProfileRollbackResult {
        ok: true,
        dry_run: false,
        manifest_path: manifest_path.to_string_lossy().into_owned(),
        src_dir: manifest.src_dir,
        dst_dir: manifest.dst_dir,
        restored_from: None,
        restored_dst: true,
        src_integrity_ok,
        src_user_version,
        src_ready_for_legacy,
        warnings,
        errors: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::lock::ProfileLock;
    use crate::core::new_id;
    use crate::core::store::{
        BenchScoreInput, CreatePlanInput, CreateRunInput, CreateTaskInput, ModelUsageDelta,
        QuotaSampleInput, RunPatch, Store, TaskPatch, TaskReviewInput,
    };
    use serde_json::json;
    use std::net::TcpListener;

    struct TestDir {
        path: PathBuf,
    }

    impl TestDir {
        fn new(label: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "fleet-mig-{label}-{}-{}",
                std::process::id(),
                new_id('m')
            ));
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn init_git_repo(repo_dir: &Path) {
        fs::create_dir_all(repo_dir).unwrap();
        let run = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .current_dir(repo_dir)
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        run(&["init", "-b", "main"]);
        run(&["config", "user.name", "Migration Test"]);
        run(&["config", "user.email", "mig@fleet.local"]);
        run(&["config", "commit.gpgSign", "false"]);
        fs::write(repo_dir.join("README.md"), "# Test Repo\n").unwrap();
        run(&["add", "README.md"]);
        run(&["commit", "-m", "initial"]);
    }

    fn add_worktree(repo_dir: &Path, wt_dir: &Path, branch: &str) {
        fs::create_dir_all(wt_dir.parent().unwrap()).unwrap();
        let out = std::process::Command::new("git")
            .current_dir(repo_dir)
            .args([
                "worktree",
                "add",
                "-b",
                branch,
                wt_dir.to_str().unwrap(),
                "main",
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git worktree add failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn seed_rich_profile(profile_dir: &Path, repo_dir: &Path) -> (String, Vec<String>, Vec<String>) {
        let paths = CorePaths::from_dir(profile_dir.to_path_buf()).unwrap();
        let store = Store::open(paths.clone()).unwrap();

        let plan = store
            .create_plan(CreatePlanInput {
                name: "Kế hoạch migration P6".into(),
                repo_path: repo_dir.to_string_lossy().into_owned(),
                base_branch: "main".into(),
                deps_mode: Some("link".into()),
            })
            .unwrap();

        let mut active_task_ids = Vec::new();
        let mut active_run_ids = Vec::new();

        // 1. Completed task in review
        let wt_done = paths.worktree_dir(repo_dir, "t-done");
        add_worktree(repo_dir, &wt_done, "fleet/done-branch");
        let t_done = store
            .create_task(CreateTaskInput {
                id: Some("t-done".into()),
                plan_id: plan.id.clone(),
                agent: "codex".into(),
                title: "Finished task".into(),
                branch: "fleet/done-branch".into(),
                worktree_path: wt_done.to_string_lossy().into_owned(),
                check_cmd: None,
                deps_mode: None,
                timeout_min: None,
            })
            .unwrap();
        store
            .update_task(
                &t_done.id,
                TaskPatch {
                    status: Some("review".into()),
                    finished_at: Some(Some(10_000)),
                    ..Default::default()
                },
            )
            .unwrap();
        let r_done = store
            .create_run(CreateRunInput {
                task_id: t_done.id.clone(),
                agent: "codex".into(),
                brief: "Done brief".into(),
                note: None,
                command_policy: None,
                allowed_commands: None,
                session_id: Some("sess-done".into()),
                model: Some("gpt-5".into()),
                reasoning_effort: None,
                allowed_read_dirs: None,
                timeout_min: None,
                retry_on_quota: None,
            })
            .unwrap();
        store
            .update_run(
                &r_done.id,
                RunPatch {
                    status: Some("done".into()),
                    started_at: Some(Some(9_000)),
                    ended_at: Some(Some(10_000)),
                    ..Default::default()
                },
            )
            .unwrap();
        store
            .append_event(&r_done.id, json!({"kind": "message", "text": "Hoàn tất"}))
            .unwrap();
        fs::write(paths.brief_file(&r_done.id), "# Brief done\n").unwrap();

        store
            .add_model_usage(ModelUsageDelta {
                run_id: r_done.id.clone(),
                task_id: t_done.id.clone(),
                agent: "codex".into(),
                model: "gpt-5".into(),
                day: "2026-11-16".into(),
                input_tokens: Some(100),
                output_tokens: Some(50),
                token_source: "measured".into(),
                ..Default::default()
            })
            .unwrap();
        store
            .add_quota_sample(QuotaSampleInput {
                run_id: r_done.id.clone(),
                agent: "codex".into(),
                model: "gpt-5".into(),
                group: "Codex".into(),
                window: "5h".into(),
                before_used_pct: 10.0,
                after_used_pct: 11.0,
                delta_pct: 1.0,
                tokens: 150,
                before_at: 9_000,
                after_at: 10_000,
                ..Default::default()
            })
            .unwrap();
        store
            .upsert_task_review(TaskReviewInput {
                task_id: t_done.id.clone(),
                run_id: r_done.id.clone(),
                agent: "codex".into(),
                verdict: "pass".into(),
                score: Some(9.5),
                reviewer: "leader".into(),
                ..Default::default()
            })
            .unwrap();
        store
            .add_bench_score(BenchScoreInput {
                model: "gpt-5".into(),
                benchmark: "swe".into(),
                score: 70.0,
                source: "local".into(),
                measured_at: 10_000,
                ..Default::default()
            })
            .unwrap();

        // 2. Active/stale tasks: running, queued, taken_over
        for (idx, status) in ["running", "queued", "taken_over"].iter().enumerate() {
            let tid = format!("t-act-{idx}");
            let wt = paths.worktree_dir(repo_dir, &tid);
            let branch = format!("fleet/act-{idx}");
            add_worktree(repo_dir, &wt, &branch);
            let task = store
                .create_task(CreateTaskInput {
                    id: Some(tid.clone()),
                    plan_id: plan.id.clone(),
                    agent: "codex".into(),
                    title: format!("Active {status}"),
                    branch,
                    worktree_path: wt.to_string_lossy().into_owned(),
                    check_cmd: None,
                    deps_mode: None,
                    timeout_min: None,
                })
                .unwrap();
            store
                .update_task(
                    &task.id,
                    TaskPatch {
                        status: Some((*status).to_string()),
                        ..Default::default()
                    },
                )
                .unwrap();
            let run = store
                .create_run(CreateRunInput {
                    task_id: task.id.clone(),
                    agent: "codex".into(),
                    brief: format!("Brief {status}"),
                    note: None,
                    command_policy: None,
                    allowed_commands: None,
                    session_id: Some(format!("sess-{idx}")),
                    model: None,
                    reasoning_effort: None,
                    allowed_read_dirs: None,
                    timeout_min: None,
                    retry_on_quota: None,
                })
                .unwrap();
            store
                .update_run(
                    &run.id,
                    RunPatch {
                        status: Some((*status).to_string()),
                        pid: Some(Some(54321)),
                        started_at: Some(Some(11_000)),
                        ..Default::default()
                    },
                )
                .unwrap();
            store
                .append_event(&run.id, json!({"kind": "status", "status": status}))
                .unwrap();
            fs::write(paths.brief_file(&run.id), format!("# Brief {status}\n")).unwrap();
            active_task_ids.push(task.id);
            active_run_ids.push(run.id);
        }

        drop(store);

        // Write safe configs + secrets/lock artifacts on src
        fs::write(
            profile_dir.join("desktop-settings.json"),
            r#"{"theme":"dark","appearance":{"style":"warm"}}"#,
        )
        .unwrap();
        fs::write(
            profile_dir.join("fleet.config.json"),
            r#"{"port":4511,"maxParallelTotal":6}"#,
        )
        .unwrap();
        fs::write(
            profile_dir.join("model-prices.json"),
            serde_json::to_string_pretty(&prices::default_prices()).unwrap(),
        )
        .unwrap();
        fs::write(
            profile_dir.join("model-catalog.json"),
            r#"{"agents":{"codex":{"pinned":["gpt-5"]}}}"#,
        )
        .unwrap();
        fs::write(
            profile_dir.join("connection-history.json"),
            r#"{"version":1,"entries":[{"id":"codex:c","toolId":"codex","toolName":"Codex CLI","pid":123,"cwd":"C:/repo","lastCommand":"fleet list","connectedAt":100,"lastSeenAt":200,"requestCount":2}]}"#,
        )
        .unwrap();
        fs::write(profile_dir.join("token"), "super-secret-legacy-token-do-not-copy").unwrap();
        fs::write(profile_dir.join("server.pid"), "999999999").unwrap();
        fs::write(
            profile_dir.join("server.json"),
            r#"{"url":"http://127.0.0.1:59991","port":59991,"instanceId":"old-inst","pid":999999999,"startedAt":1}"#,
        )
        .unwrap();
        fs::write(profile_dir.join("core.lock"), "pid=999999999\n").unwrap();

        (plan.id, active_task_ids, active_run_ids)
    }

    #[test]
    fn import_flushes_wal_converts_active_excludes_secrets_and_verifies_parity() {
        let root = TestDir::new("e2e");
        let repo_dir = root.path.join("repo");
        init_git_repo(&repo_dir);
        let src_dir = root.path.join("src-profile");
        let dst_dir = root.path.join("dst-native");

        let (_plan_id, active_tasks, active_runs) = seed_rich_profile(&src_dir, &repo_dir);

        // Snapshot an active WAL state (rows written ONLY in fleet.db-wal, not yet checkpointed into fleet.db)
        // by copying (fleet.db, fleet.db-wal, fleet.db-shm) while a WAL connection has wal_autocheckpoint = 0.
        let src_wal_dir = root.path.join("src-wal-snapshot");
        fs::create_dir_all(&src_wal_dir).unwrap();
        for item in ["desktop-settings.json", "fleet.config.json", "model-prices.json", "model-catalog.json", "connection-history.json", "token", "server.pid", "server.json", "core.lock"] {
            let p = src_dir.join(item);
            if p.is_file() {
                fs::copy(&p, src_wal_dir.join(item)).unwrap();
            }
        }
        copy_ext_dir(&src_dir.join("logs"), &src_wal_dir.join("logs"), "jsonl").unwrap();
        copy_ext_dir(&src_dir.join("briefs"), &src_wal_dir.join("briefs"), "md").unwrap();
        {
            let db = SqliteDb::open(&src_dir.join("fleet.db")).unwrap();
            db.exec_batch("PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;")
                .unwrap();
            db.execute(
                "INSERT INTO bench_scores (id, model, agent, provider, benchmark, score, scale, source, url, evaluator, taskId, note, measuredAt) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                &[
                    "bs-wal-only".into(),
                    "gpt-5-wal".into(),
                    BindVal::Null,
                    BindVal::Null,
                    "swe-wal".into(),
                    88.5.into(),
                    BindVal::Null,
                    "local".into(),
                    BindVal::Null,
                    BindVal::Null,
                    BindVal::Null,
                    BindVal::Null,
                    12_000i64.into(),
                ],
            )
            .unwrap();
            let wal_len = fs::metadata(src_dir.join("fleet.db-wal")).unwrap().len();
            assert!(wal_len > 0, "expected non-empty WAL while autocheckpoint=0");
            copy_db_with_sidecars(&src_dir.join("fleet.db"), &src_wal_dir.join("fleet.db")).unwrap();
        }
        let src_dir = src_wal_dir;
        // Prove the raw main fleet.db alone (without -wal) does not yet contain bs-wal-only!
        {
            let raw_only_dir = root.path.join("raw-only-check");
            fs::create_dir_all(&raw_only_dir).unwrap();
            fs::copy(src_dir.join("fleet.db"), raw_only_dir.join("fleet.db")).unwrap();
            let raw_conn = SqliteDb::open(&raw_only_dir.join("fleet.db")).unwrap();
            let raw_count = raw_conn
                .query_one("SELECT count(*) AS c FROM bench_scores WHERE id = 'bs-wal-only'", &[])
                .unwrap()
                .unwrap()
                .get_u64("c")
                .unwrap();
            assert_eq!(raw_count, 0, "bs-wal-only must reside solely in -wal before import");
        }
        // Snapshot src file metadata & token bytes before import to ensure src stays 100% untouched.
        let src_token_before = fs::read_to_string(src_dir.join("token")).unwrap();
        let src_db_bytes_before = fs::read(src_dir.join("fleet.db")).unwrap();
        let src_wal_bytes_before = fs::read(src_dir.join("fleet.db-wal")).unwrap();

        // Dry run must NOT create dst_dir
        let dry = import_profile(&src_dir, &dst_dir, true).unwrap();
        assert!(dry.ok);
        assert!(dry.dry_run);
        assert!(!dst_dir.exists(), "dry-run must not create dst_dir");
        let dry_manifest = dry.manifest.unwrap();
        assert_eq!(dry_manifest.counts_src.bench_scores, 2);
        assert_eq!(dry_manifest.counts_dst, dry_manifest.counts_src);

        // Real import
        let res = import_profile(&src_dir, &dst_dir, false).unwrap();
        assert!(res.ok);
        assert!(!res.dry_run);
        let manifest_path = PathBuf::from(res.manifest_path.as_ref().unwrap());
        assert!(manifest_path.is_file());
        let manifest = res.manifest.unwrap();

        // 1. Src 100% untouched (including main DB and uncheckpointed WAL)
        assert_eq!(fs::read_to_string(src_dir.join("token")).unwrap(), src_token_before);
        assert_eq!(fs::read(src_dir.join("fleet.db")).unwrap(), src_db_bytes_before);
        assert_eq!(fs::read(src_dir.join("fleet.db-wal")).unwrap(), src_wal_bytes_before);

        // 2. WAL row survived + count parity across all 7 tables + logs + briefs
        assert_eq!(manifest.counts_src.plans, 1);
        assert_eq!(manifest.counts_src.tasks, 4);
        assert_eq!(manifest.counts_src.runs, 4);
        assert_eq!(manifest.counts_src.reviews, 1);
        assert_eq!(manifest.counts_src.bench_scores, 2);
        assert_eq!(manifest.counts_src.log_files, 4);
        assert_eq!(manifest.counts_src.brief_files, 4);
        assert_eq!(manifest.counts_dst, manifest.counts_src);
        assert_eq!(manifest.db_user_version, 2);

        // 3. Running / queued / taken_over converted cleanly to interrupted with pid cleared
        assert_eq!(manifest.interrupted_task_ids.len(), 3);
        assert_eq!(manifest.interrupted_run_ids.len(), 3);
        for tid in &active_tasks {
            assert!(manifest.interrupted_task_ids.contains(tid));
        }
        for rid in &active_runs {
            assert!(manifest.interrupted_run_ids.contains(rid));
        }
        let dst_store = Store::open(CorePaths::from_dir(dst_dir.clone()).unwrap()).unwrap();
        assert!(dst_store.list_tasks(None, Some("running")).unwrap().is_empty());
        assert!(dst_store.list_tasks(None, Some("queued")).unwrap().is_empty());
        assert!(dst_store.list_tasks(None, Some("taken_over")).unwrap().is_empty());
        assert_eq!(dst_store.list_tasks(None, Some("interrupted")).unwrap().len(), 3);
        for rid in &active_runs {
            let run = dst_store.get_run(rid).unwrap().unwrap();
            assert_eq!(run.status, "interrupted");
            assert_eq!(run.pid, None);
        }
        assert!(
            dst_store
                .list_bench_scores(None)
                .unwrap()
                .iter()
                .any(|b| b.id == "bs-wal-only"),
            "WAL-only bench score must be preserved in imported DB"
        );
        drop(dst_store);

        // 4. Secrets & lockfiles NEVER copied to dst or leaked into manifest
        for secret_file in ["token", "server.pid", "server.json", "core.lock"] {
            assert!(
                !dst_dir.join(secret_file).exists(),
                "{secret_file} must not be copied to dst"
            );
            assert!(manifest.excluded_files.contains(&secret_file.to_string()));
        }
        let manifest_raw = fs::read_to_string(&manifest_path).unwrap();
        assert!(!manifest_raw.contains("super-secret-legacy-token-do-not-copy"));

        // 5. Configs preserved & valid
        for cfg in SAFE_CONFIG_FILES {
            assert!(dst_dir.join(cfg).is_file(), "missing config {cfg}");
        }

        // 6. Verify profile passes with user_version == 2 & worktrees valid
        let verify = verify_profile(&CorePaths { data_dir: dst_dir.clone() }).unwrap();
        assert!(verify.ok, "verify failed: {:?} {:?}", verify.errors, verify.warnings);
        assert!(verify.db_integrity_ok);
        assert_eq!(verify.user_version, Some(2));
        assert!(verify.downgrade_compatible);
        assert_eq!(verify.worktrees.len(), 4);
        assert!(verify.worktrees.iter().all(|w| w.valid));
    }

    #[test]
    fn refuses_live_core_lock_pid_and_server_json_port() {
        let root = TestDir::new("locks");
        let repo_dir = root.path.join("repo");
        init_git_repo(&repo_dir);
        let src_dir = root.path.join("src");
        let dst_dir = root.path.join("dst");
        seed_rich_profile(&src_dir, &repo_dir);

        // Remove seed's stale lock/pid/server files first
        for f in ["token", "server.pid", "server.json", "core.lock"] {
            let _ = fs::remove_file(src_dir.join(f));
        }

        // 1. core.lock held refuses import & backup
        {
            let src_paths = CorePaths::from_dir(src_dir.clone()).unwrap();
            let mut lock = ProfileLock::acquire(&src_paths, "inst-lock").unwrap();
            let err = import_profile(&src_dir, &dst_dir, false).unwrap_err().to_string();
            assert!(err.contains("source"), "expected source in error: {err}");
            assert!(err.contains("core.lock") || err.contains("server.pid"));

            let b_err = backup_profile(&src_paths).unwrap_err().to_string();
            assert!(b_err.contains("target") || b_err.contains("core.lock") || b_err.contains("server.pid"));
            lock.release();
        }

        // 2. server.pid alive refuses
        fs::write(src_dir.join("server.pid"), format!("{}\n", std::process::id())).unwrap();
        let pid_err = import_profile(&src_dir, &dst_dir, false).unwrap_err().to_string();
        assert!(pid_err.contains("server.pid"), "expected server.pid refusal: {pid_err}");
        let _ = fs::remove_file(src_dir.join("server.pid"));

        // 3. server.json live HTTP /api/health port refuses
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 512];
                let _ = stream.read(&mut buf);
                let body = r#"{"ok":true,"service":"agent-fleet","instanceId":"live-1"}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });
        fs::write(
            src_dir.join("server.json"),
            json!({ "url": format!("http://127.0.0.1:{port}"), "port": port, "instanceId": "live-1" }).to_string(),
        )
        .unwrap();
        let port_err = import_profile(&src_dir, &dst_dir, false).unwrap_err().to_string();
        assert!(port_err.contains("server.json"), "expected server.json port refusal: {port_err}");
        srv.join().unwrap();
        let _ = fs::remove_file(src_dir.join("server.json"));
    }

    #[test]
    fn corrupt_source_fails_before_mutating_dst_and_rollback_restores_dst_and_validates_v2() {
        let root = TestDir::new("rollback");
        let repo_dir = root.path.join("repo");
        init_git_repo(&repo_dir);
        let src_dir = root.path.join("src");
        let dst_dir = root.path.join("dst");
        seed_rich_profile(&src_dir, &repo_dir);

        // Seed existing destination profile before import
        {
            let dst_paths = CorePaths::from_dir(dst_dir.clone()).unwrap();
            let dst_store = Store::open(dst_paths.clone()).unwrap();
            dst_store
                .create_plan(CreatePlanInput {
                    name: "Pre-existing Native Plan".into(),
                    repo_path: repo_dir.to_string_lossy().into_owned(),
                    base_branch: "main".into(),
                    deps_mode: None,
                })
                .unwrap();
            drop(dst_store);
            fs::write(dst_dir.join("desktop-settings.json"), r#"{"theme":"light"}"#).unwrap();
        }

        // Corrupt a copy of src and confirm import refuses BEFORE touching existing dst
        let bad_src = root.path.join("bad-src");
        fs::create_dir_all(&bad_src).unwrap();
        fs::write(bad_src.join("fleet.db"), b"corrupt garbage bytes!!").unwrap();
        let err = import_profile(&bad_src, &dst_dir, false).unwrap_err().to_string();
        assert!(err.contains("integrity check failed"), "got {err}");
        let dst_store_check = Store::open(CorePaths::from_dir(dst_dir.clone()).unwrap()).unwrap();
        assert_eq!(dst_store_check.list_plans().unwrap()[0].name, "Pre-existing Native Plan");
        drop(dst_store_check);

        // Now import valid src onto populated dst
        let imp = import_profile(&src_dir, &dst_dir, false).unwrap();
        assert!(imp.ok);
        assert!(imp.backup_dir.is_some());
        let manifest_path = PathBuf::from(imp.manifest_path.as_ref().unwrap());
        let dst_store_after = Store::open(CorePaths::from_dir(dst_dir.clone()).unwrap()).unwrap();
        assert_eq!(dst_store_after.list_plans().unwrap()[0].name, "Kế hoạch migration P6");
        drop(dst_store_after);

        // Dry-run rollback must NOT revert dst yet
        let dry_rb = rollback_profile(&manifest_path, true).unwrap();
        assert!(dry_rb.ok);
        assert!(dry_rb.dry_run);
        assert!(!dry_rb.restored_dst);
        assert!(dry_rb.src_ready_for_legacy);
        assert_eq!(dry_rb.src_user_version, Some(2));

        // Real rollback restores pre-import dst & confirms src ready for 2.7.45 (user_version == 2)
        let rb = rollback_profile(&manifest_path, false).unwrap();
        assert!(rb.ok);
        assert!(rb.restored_dst);
        assert!(rb.src_integrity_ok);
        assert_eq!(rb.src_user_version, Some(2));
        assert!(rb.src_ready_for_legacy);

        let dst_restored = Store::open(CorePaths::from_dir(dst_dir.clone()).unwrap()).unwrap();
        let plans = dst_restored.list_plans().unwrap();
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].name, "Pre-existing Native Plan");
        drop(dst_restored);
        assert_eq!(
            fs::read_to_string(dst_dir.join("desktop-settings.json")).unwrap().trim(),
            r#"{"theme":"light"}"#
        );

        // Downgrade user_version != 2 detection in verify_profile & missing worktree warning
        let db = SqliteDb::open(&src_dir.join("fleet.db")).unwrap();
        db.exec_batch("PRAGMA user_version = 3;").unwrap();
        drop(db);
        let verify_bad_uv = verify_profile(&CorePaths { data_dir: src_dir.clone() }).unwrap();
        assert!(!verify_bad_uv.ok);
        assert!(!verify_bad_uv.downgrade_compatible);
        assert_eq!(verify_bad_uv.user_version, Some(3));

        // Restore uv=2 and remove a worktree folder to test verify_profile missing worktree warning
        let db = SqliteDb::open(&src_dir.join("fleet.db")).unwrap();
        db.exec_batch("PRAGMA user_version = 2;").unwrap();
        drop(db);
        let missing_wt = src_dir.join("worktrees").join("repo").join("t-done");
        fs::remove_dir_all(&missing_wt).unwrap();
        let verify_wt = verify_profile(&CorePaths { data_dir: src_dir }).unwrap();
        assert!(verify_wt.ok, "missing worktree is warning, not corrupt DB");
        assert!(
            verify_wt
                .warnings
                .iter()
                .any(|w| w.contains("worktree path missing")),
            "expected missing worktree warning: {:?}",
            verify_wt.warnings
        );
    }

    #[test]
    fn backup_profile_creates_consistent_snapshot_without_secrets() {
        let root = TestDir::new("backup");
        let repo_dir = root.path.join("repo");
        init_git_repo(&repo_dir);
        let profile_dir = root.path.join("prof");
        seed_rich_profile(&profile_dir, &repo_dir);
        for f in ["server.pid", "server.json", "core.lock"] {
            let _ = fs::remove_file(profile_dir.join(f));
        }

        // Put an uncheckpointed WAL row into a snapshot copy so backup_profile must flush WAL
        let wal_prof = root.path.join("prof-wal");
        fs::create_dir_all(&wal_prof).unwrap();
        for item in ["desktop-settings.json", "fleet.config.json", "model-prices.json", "model-catalog.json", "connection-history.json", "token"] {
            fs::copy(profile_dir.join(item), wal_prof.join(item)).unwrap();
        }
        copy_ext_dir(&profile_dir.join("logs"), &wal_prof.join("logs"), "jsonl").unwrap();
        copy_ext_dir(&profile_dir.join("briefs"), &wal_prof.join("briefs"), "md").unwrap();
        {
            let db = SqliteDb::open(&profile_dir.join("fleet.db")).unwrap();
            db.exec_batch("PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;")
                .unwrap();
            db.execute(
                "INSERT INTO bench_scores (id, model, agent, provider, benchmark, score, scale, source, url, evaluator, taskId, note, measuredAt) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                &[
                    "bs-bak-wal".into(),
                    "gpt-5".into(),
                    BindVal::Null,
                    BindVal::Null,
                    "swe".into(),
                    91.0.into(),
                    BindVal::Null,
                    "local".into(),
                    BindVal::Null,
                    BindVal::Null,
                    BindVal::Null,
                    BindVal::Null,
                    13_000i64.into(),
                ],
            )
            .unwrap();
            copy_db_with_sidecars(&profile_dir.join("fleet.db"), &wal_prof.join("fleet.db")).unwrap();
        }

        let res = backup_profile(&CorePaths::from_dir(wal_prof).unwrap()).unwrap();
        assert!(res.ok);
        assert_eq!(res.user_version, Some(2));
        let bdir = PathBuf::from(&res.backup_dir);
        assert!(bdir.join("fleet.db").is_file());
        assert!(!bdir.join("token").exists());
        assert!(res.excluded_files.contains(&"token".to_string()));
        assert!(db_maintenance::check_database(&bdir.join("fleet.db")).ok);
        let bdb = SqliteDb::open(&bdir.join("fleet.db")).unwrap();
        let wal_row_count = bdb
            .query_one("SELECT count(*) AS c FROM bench_scores WHERE id = 'bs-bak-wal'", &[])
            .unwrap()
            .unwrap()
            .get_u64("c")
            .unwrap();
        assert_eq!(wal_row_count, 1, "backup_profile must flush WAL into backup DB");
    }

    #[test]
    fn verify_profile_flags_invalid_json_configs_and_corrupt_middle_log_lines() {
        let root = TestDir::new("verify-json");
        let prof = root.path.join("prof");
        let paths = CorePaths::from_dir(prof.clone()).unwrap();
        let store = Store::open(paths.clone()).unwrap();
        drop(store);

        // 1. Torn trailing JSONL line produces warning only (matching Store tail tolerance)
        fs::create_dir_all(prof.join("logs")).unwrap();
        fs::write(
            prof.join("logs").join("r-1.jsonl"),
            "{\"runId\":\"r-1\",\"seq\":1,\"ts\":100,\"event\":{\"kind\":\"message\",\"text\":\"ok\"}}\n{\"runId\":\"r-1\",\"seq\":2",
        )
        .unwrap();
        let torn_ok = verify_profile(&paths).unwrap();
        assert!(torn_ok.ok, "unexpected errors: {:?}", torn_ok.errors);
        assert!(torn_ok.warnings.iter().any(|w| w.contains("Torn trailing JSONL line")));

        // 2. Corrupt JSON in middle of JSONL log fails verify_profile
        fs::write(
            prof.join("logs").join("r-1.jsonl"),
            "{\"runId\":\"r-1\",\"seq\":1}\n{not-json\n{\"runId\":\"r-1\",\"seq\":2}\n",
        )
        .unwrap();
        let bad_log = verify_profile(&paths).unwrap();
        assert!(!bad_log.ok);
        assert!(bad_log.invalid_log_files.contains(&"r-1.jsonl".to_string()));

        // Fix log and corrupt JSON config
        fs::write(
            prof.join("logs").join("r-1.jsonl"),
            "{\"runId\":\"r-1\",\"seq\":1,\"ts\":100,\"event\":{\"kind\":\"message\",\"text\":\"ok\"}}\n",
        )
        .unwrap();
        fs::write(prof.join("fleet.config.json"), "{broken json").unwrap();
        let bad_cfg = verify_profile(&paths).unwrap();
        assert!(!bad_cfg.ok);
        assert!(bad_cfg.invalid_json_files.contains(&"fleet.config.json".to_string()));
    }
}
