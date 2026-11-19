//! Offline SQLite integrity check, backup, and repair (`server/db-maintenance.ts`).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use anyhow::{Context, Result};

use crate::core::now_ms;
use crate::core::sqlite::{BindVal, SqliteDb, SqliteVal};
use crate::protocol::{DbCheckResult, DbRepairResult};

const BACKUP_MAX_AGE_MS: u64 = 24 * 60 * 60 * 1000;
const MAX_BACKUPS: usize = 5;
const MAX_INTEGRITY_ERRORS: usize = 20;
const SIDECARS: [&str; 3] = ["", "-wal", "-shm"];

#[cfg(windows)]
mod win_time {
    #[repr(C)]
    pub struct FileTime {
        pub dw_low_date_time: u32,
        pub dw_high_date_time: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    pub struct SystemTime {
        pub w_year: u16,
        pub w_month: u16,
        pub w_day_of_week: u16,
        pub w_day: u16,
        pub w_hour: u16,
        pub w_minute: u16,
        pub w_second: u16,
        pub w_milliseconds: u16,
    }

    unsafe extern "system" {
        pub fn FileTimeToSystemTime(ft: *const FileTime, st: *mut SystemTime) -> i32;
        pub fn SystemTimeToTzSpecificLocalTime(
            tz: *const core::ffi::c_void,
            utc: *const SystemTime,
            local: *mut SystemTime,
        ) -> i32;
    }

    pub fn local_parts(epoch_ms: u64) -> Option<(u16, u16, u16, u16, u16, u16, u16)> {
        // 1970-01-01 in Windows FILETIME (100-ns ticks since 1601-01-01).
        const EPOCH_DIFF_TICKS: u64 = 116_444_736_000_000_000;
        let ticks = EPOCH_DIFF_TICKS.saturating_add(epoch_ms.saturating_mul(10_000));
        let ft = FileTime {
            dw_low_date_time: (ticks & 0xffff_ffff) as u32,
            dw_high_date_time: (ticks >> 32) as u32,
        };
        let mut utc = SystemTime::default();
        let mut local = SystemTime::default();
        unsafe {
            if FileTimeToSystemTime(&ft, &mut utc) == 0 {
                return None;
            }
            if SystemTimeToTzSpecificLocalTime(core::ptr::null(), &utc, &mut local) != 0 {
                Some((
                    local.w_year,
                    local.w_month,
                    local.w_day,
                    local.w_hour,
                    local.w_minute,
                    local.w_second,
                    (epoch_ms % 1000) as u16,
                ))
            } else {
                Some((
                    utc.w_year,
                    utc.w_month,
                    utc.w_day,
                    utc.w_hour,
                    utc.w_minute,
                    utc.w_second,
                    (epoch_ms % 1000) as u16,
                ))
            }
        }
    }
}

fn utc_parts_fallback(epoch_ms: u64) -> (i64, u32, u32, u32, u32, u32, u32) {
    let total_secs = (epoch_ms / 1000) as i64;
    let millis = (epoch_ms % 1000) as u32;
    let days = total_secs.div_euclid(86_400);
    let secs_of_day = total_secs.rem_euclid(86_400) as u32;
    // Howard Hinnant's civil-from-days algorithm.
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
    (year, m as u32, d as u32, hour, minute, second, millis)
}

fn format_stamp(epoch_ms: u64) -> String {
    #[cfg(windows)]
    if let Some((y, m, d, hh, mm, ss, ms)) = win_time::local_parts(epoch_ms) {
        return format!("{y:04}{m:02}{d:02}-{hh:02}{mm:02}{ss:02}{ms:03}");
    }
    let (y, m, d, hh, mm, ss, ms) = utc_parts_fallback(epoch_ms);
    format!("{y:04}{m:02}{d:02}-{hh:02}{mm:02}{ss:02}{ms:03}")
}

fn unique_backup_path(backup_dir: &Path, prefix: &str, base_ms: u64) -> PathBuf {
    for offset in 0..10_000_u64 {
        let candidate = backup_dir.join(format!("{prefix}-{}.db", format_stamp(base_ms + offset)));
        if !candidate.exists() {
            return candidate;
        }
    }
    backup_dir.join(format!(
        "{prefix}-{}-{}.db",
        format_stamp(base_ms),
        std::process::id()
    ))
}

fn sidecar_path(base: &Path, suffix: &str) -> PathBuf {
    if suffix.is_empty() {
        return base.to_path_buf();
    }
    let mut os = base.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

fn escape_ident(name: &str) -> String {
    name.replace('"', "\"\"")
}

fn is_corruption_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("malformed")
        || lower.contains("sqlite_corrupt")
        || lower.contains("sqlite_notadb")
        || lower.contains("file is not a database")
        || lower.contains("failed (11):")
        || lower.contains("failed (26):")
}

fn sqlite_val_to_string(val: Option<&SqliteVal>) -> String {
    match val {
        Some(SqliteVal::Text(s)) => s.clone(),
        Some(SqliteVal::Int(n)) => n.to_string(),
        Some(SqliteVal::Real(r)) => r.to_string(),
        _ => String::new(),
    }
}

fn bind_sqlite_val(val: Option<&SqliteVal>) -> BindVal {
    match val {
        None | Some(SqliteVal::Null) => BindVal::Null,
        Some(SqliteVal::Int(n)) => BindVal::Int(*n),
        Some(SqliteVal::Real(r)) => BindVal::Real(*r),
        Some(SqliteVal::Text(s)) => BindVal::Text(s.clone()),
    }
}

/// Checks whether a filename matches `fleet-YYYYMMDD-HHMMSSmmm.db`.
fn is_fleet_backup_name(name: &str) -> bool {
    let b = name.as_bytes();
    b.len() == 27
        && b.starts_with(b"fleet-")
        && b.ends_with(b".db")
        && b[6..14].iter().all(u8::is_ascii_digit)
        && b[14] == b'-'
        && b[15..24].iter().all(u8::is_ascii_digit)
}

fn list_backups_desc(backup_dir: &Path) -> Result<Vec<(String, PathBuf)>> {
    let entries = match fs::read_dir(backup_dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("read backup dir {}", backup_dir.display())),
    };
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_fleet_backup_name(&name) && entry.file_type()?.is_file() {
            found.push((name, entry.path()));
        }
    }
    found.sort_by(|a, b| b.0.cmp(&a.0));
    Ok(found)
}

/// Runs `PRAGMA integrity_check` on `db_path` without creating a missing file.
pub fn check_database(db_path: &Path) -> DbCheckResult {
    if db_path != Path::new(":memory:") && !db_path.exists() {
        return DbCheckResult {
            ok: false,
            errors: vec![format!("Database file not found: {}", db_path.display())],
            inconclusive: Some(true),
        };
    }

    let db = match SqliteDb::open(db_path) {
        Ok(db) => db,
        Err(e) => {
            let msg = format!("{e:#}");
            return DbCheckResult {
                ok: false,
                inconclusive: (!is_corruption_error(&msg)).then_some(true),
                errors: vec![msg],
            };
        }
    };

    let rows = match db.query_all("PRAGMA integrity_check", &[]) {
        Ok(rows) => rows,
        Err(e) => {
            let msg = format!("{e:#}");
            return DbCheckResult {
                ok: false,
                inconclusive: (!is_corruption_error(&msg)).then_some(true),
                errors: vec![msg],
            };
        }
    };

    if rows.is_empty() {
        return DbCheckResult {
            ok: false,
            errors: vec!["PRAGMA integrity_check returned no rows".into()],
            inconclusive: Some(true),
        };
    }

    let mut errors = Vec::new();
    for row in &rows {
        let line = sqlite_val_to_string(row.get_by_index(0));
        let trimmed = line.trim();
        if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("ok") {
            errors.push(trimmed.to_string());
            if errors.len() >= MAX_INTEGRITY_ERRORS {
                break;
            }
        }
    }

    if errors.is_empty() {
        DbCheckResult {
            ok: true,
            errors: Vec::new(),
            inconclusive: None,
        }
    } else {
        DbCheckResult {
            ok: false,
            errors,
            inconclusive: None,
        }
    }
}

/// Creates a consistent online backup via `VACUUM INTO` and keeps at most 5 newest backups.
pub fn backup_database(db_path: &Path, backup_dir: &Path) -> Result<PathBuf> {
    if db_path != Path::new(":memory:") && !db_path.exists() {
        anyhow::bail!("Database file not found: {}", db_path.display());
    }
    fs::create_dir_all(backup_dir)
        .with_context(|| format!("create backup dir {}", backup_dir.display()))?;

    let dest = unique_backup_path(backup_dir, "fleet", now_ms());
    let db = SqliteDb::open(db_path)?;
    if let Err(e) = db.execute(
        "VACUUM INTO ?",
        &[BindVal::Text(dest.to_string_lossy().into_owned())],
    ) {
        let _ = fs::remove_file(&dest);
        return Err(e);
    }
    drop(db);

    if let Ok(backups) = list_backups_desc(backup_dir) {
        for (_, old_path) in backups.into_iter().skip(MAX_BACKUPS) {
            let _ = fs::remove_file(old_path);
        }
    }

    Ok(dest)
}

/// Creates a backup if no `fleet-*.db` backup exists within the last 24 hours.
pub fn ensure_recent_backup(
    db_path: &Path,
    backup_dir: &Path,
    now_ms: u64,
) -> (Option<PathBuf>, Option<String>) {
    match list_backups_desc(backup_dir) {
        Ok(backups) => {
            if let Some((_, latest)) = backups.first() {
                if let Ok(meta) = fs::metadata(latest) {
                    if let Ok(modified) = meta.modified() {
                        if let Ok(dur) = modified.duration_since(UNIX_EPOCH) {
                            let mtime_ms = dur.as_millis() as u64;
                            if now_ms.saturating_sub(mtime_ms) < BACKUP_MAX_AGE_MS {
                                return (None, None);
                            }
                        }
                    }
                }
            }
        }
        Err(e) => return (None, Some(format!("Backup check failed: {e:#}"))),
    }

    match backup_database(db_path, backup_dir) {
        Ok(path) => (Some(path), None),
        Err(e) => (None, Some(format!("Backup failed: {e:#}"))),
    }
}

fn copy_with_sidecars(src_base: &Path, dst_base: &Path) -> Result<()> {
    for suffix in SIDECARS {
        let src = sidecar_path(src_base, suffix);
        let dst = sidecar_path(dst_base, suffix);
        if src.exists() {
            let src_len = fs::metadata(&src)?.len();
            fs::copy(&src, &dst)
                .with_context(|| format!("copy {} -> {}", src.display(), dst.display()))?;
            let dst_len = fs::metadata(&dst)?.len();
            if dst_len != src_len {
                anyhow::bail!(
                    "Backup size mismatch for {}: expected {} bytes, got {}",
                    dst.display(),
                    src_len,
                    dst_len
                );
            }
        } else if dst.exists() {
            fs::remove_file(&dst).with_context(|| format!("remove stale {}", dst.display()))?;
        }
    }
    Ok(())
}

fn remove_with_sidecars(base: &Path) {
    for suffix in SIDECARS {
        let p = sidecar_path(base, suffix);
        if p.exists() {
            let _ = fs::remove_file(p);
        }
    }
}

fn count_all_tables(db_path: &Path) -> Result<BTreeMap<String, u64>> {
    let db = SqliteDb::open(db_path)?;
    let tables = db.query_all(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
        &[],
    )?;
    let mut counts = BTreeMap::new();
    for row in tables {
        let name = sqlite_val_to_string(row.get_by_index(0));
        if name.is_empty() {
            continue;
        }
        let sql = format!("SELECT count(*) AS c FROM \"{}\" NOT INDEXED", escape_ident(&name));
        let count_row = db
            .query_one(&sql, &[])?
            .with_context(|| format!("count returned no rows for table {name}"))?;
        let count = count_row.get_u64("c")?;
        counts.insert(name, count);
    }
    Ok(counts)
}

fn verify_no_row_loss(
    before: &BTreeMap<String, u64>,
    after: &BTreeMap<String, u64>,
) -> std::result::Result<(), String> {
    if before.len() != after.len() {
        return Err(format!(
            "Table count mismatch after repair: expected {}, got {}",
            before.len(),
            after.len()
        ));
    }
    for (table, expected) in before {
        match after.get(table) {
            Some(actual) if actual == expected => {}
            Some(actual) => {
                return Err(format!(
                    "Row count mismatch in table {table}: expected {expected}, got {actual}"
                ));
            }
            None => {
                return Err(format!("Table missing after repair: {table}"));
            }
        }
    }
    Ok(())
}

fn try_reindex(db_path: &Path) -> Result<()> {
    let db = SqliteDb::open(db_path)?;
    db.exec_batch("REINDEX;")?;
    Ok(())
}

fn try_recreate_indexes(db_path: &Path) -> Result<()> {
    let db = SqliteDb::open(db_path)?;
    let rows = db.query_all(
        "SELECT name, sql FROM sqlite_master WHERE type = 'index' AND sql IS NOT NULL ORDER BY name",
        &[],
    )?;
    let mut indexes = Vec::with_capacity(rows.len());
    for row in rows {
        let name = row.get_string("name")?;
        let sql = row.get_string("sql")?;
        indexes.push((name, sql));
    }

    let mut drop_failed = false;
    for (name, _) in &indexes {
        let sql = format!("DROP INDEX IF EXISTS \"{}\";", escape_ident(name));
        if db.exec_batch(&sql).is_err() {
            drop_failed = true;
        }
    }

    let db = if drop_failed {
        db.exec_batch("PRAGMA writable_schema = ON;")?;
        for (name, _) in &indexes {
            let _ = db.execute(
                "DELETE FROM sqlite_master WHERE type = 'index' AND name = ?",
                &[BindVal::Text(name.clone())],
            );
        }
        db.exec_batch("PRAGMA writable_schema = OFF;")?;
        drop(db);
        SqliteDb::open(db_path)?
    } else {
        db
    };

    for (_, sql) in &indexes {
        let trimmed = sql.trim().trim_end_matches(';');
        if !trimmed.is_empty() {
            db.exec_batch(&format!("{trimmed};"))?;
        }
    }
    db.exec_batch("VACUUM;")?;
    Ok(())
}

fn try_rebuild(db_path: &Path, backup_dir: &Path) -> Result<()> {
    let temp_path = unique_backup_path(backup_dir, "rebuild-tmp", now_ms());
    remove_with_sidecars(&temp_path);

    let res = (|| -> Result<()> {
        let src = SqliteDb::open(db_path)?;
        let dst = SqliteDb::open(&temp_path)?;

        let objects = src.query_all(
            "SELECT type, name, sql FROM sqlite_master
             WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%'
             ORDER BY CASE type
                 WHEN 'table' THEN 0
                 WHEN 'view' THEN 1
                 WHEN 'index' THEN 2
                 WHEN 'trigger' THEN 3
                 ELSE 4
             END, name",
            &[],
        )?;

        let user_version: i64 = src
            .query_one("PRAGMA user_version", &[])?
            .and_then(|r| match r.get_by_index(0) {
                Some(SqliteVal::Int(n)) => Some(*n),
                _ => None,
            })
            .unwrap_or(0);

        let mut tables = Vec::new();
        let mut deferred = Vec::new();
        for obj in objects {
            let kind = obj.get_string("type")?;
            let name = obj.get_string("name")?;
            let sql = obj.get_string("sql")?;
            if kind == "table" {
                tables.push((name, sql));
            } else {
                deferred.push(sql);
            }
        }

        dst.exec_batch("BEGIN IMMEDIATE;")?;
        let copy_res = (|| -> Result<()> {
            for (table_name, table_sql) in &tables {
                let ddl = table_sql.trim().trim_end_matches(';');
                dst.exec_batch(&format!("{ddl};"))?;

                let pragma_sql = format!("PRAGMA table_info(\"{}\")", escape_ident(table_name));
                let col_rows = src.query_all(&pragma_sql, &[])?;
                let mut cols = Vec::with_capacity(col_rows.len());
                for col in col_rows {
                    let cname = col.get_string("name")?;
                    cols.push(cname);
                }
                if cols.is_empty() {
                    continue;
                }

                let quoted_cols: Vec<String> = cols
                    .iter()
                    .map(|c| format!("\"{}\"", escape_ident(c)))
                    .collect();
                let placeholders: Vec<&str> = vec!["?"; cols.len()];
                let select_sql = format!(
                    "SELECT {} FROM \"{}\" NOT INDEXED",
                    quoted_cols.join(", "),
                    escape_ident(table_name)
                );
                let insert_sql = format!(
                    "INSERT INTO \"{}\" ({}) VALUES ({})",
                    escape_ident(table_name),
                    quoted_cols.join(", "),
                    placeholders.join(", ")
                );

                let mut sel = src.prepare(&select_sql)?;
                let col_names: Arc<[String]> = Arc::from(
                    (0..sel.column_count())
                        .map(|i| sel.column_name(i))
                        .collect::<Vec<_>>(),
                );
                let mut ins = dst.prepare(&insert_sql)?;
                while sel.step()? {
                    let row = sel.read_row(&col_names);
                    let mut binds = Vec::with_capacity(cols.len());
                    for idx in 0..cols.len() {
                        binds.push(bind_sqlite_val(row.get_by_index(idx)));
                    }
                    ins.reset()?;
                    ins.bind(&binds)?;
                    ins.step()?;
                }
            }

            for sql in &deferred {
                let ddl = sql.trim().trim_end_matches(';');
                if !ddl.is_empty() {
                    dst.exec_batch(&format!("{ddl};"))?;
                }
            }
            dst.exec_batch(&format!("PRAGMA user_version = {user_version};"))?;
            Ok(())
        })();

        match copy_res {
            Ok(()) => dst.exec_batch("COMMIT;")?,
            Err(e) => {
                let _ = dst.exec_batch("ROLLBACK;");
                return Err(e);
            }
        }

        drop(dst);
        drop(src);

        let verify = check_database(&temp_path);
        if !verify.ok {
            anyhow::bail!("Rebuilt DB failed integrity check: {}", verify.errors.join("; "));
        }

        // Remove stale WAL/SHM on destination before replacing main DB bytes.
        for suffix in ["-wal", "-shm"] {
            let p = sidecar_path(db_path, suffix);
            if p.exists() {
                let _ = fs::remove_file(p);
            }
        }
        let expected_len = fs::metadata(&temp_path)?.len();
        fs::copy(&temp_path, db_path)
            .with_context(|| format!("replace {} with rebuilt DB", db_path.display()))?;
        let actual_len = fs::metadata(db_path)?.len();
        if actual_len != expected_len {
            anyhow::bail!(
                "Replaced DB size mismatch: expected {expected_len}, got {actual_len}"
            );
        }
        Ok(())
    })();

    remove_with_sidecars(&temp_path);
    res
}

fn repair_database_inner(
    db_path: &Path,
    backup_dir: &Path,
    forced_strategy: Option<&str>,
) -> DbRepairResult {
    if db_path != Path::new(":memory:") && !db_path.exists() {
        return DbRepairResult {
            ok: false,
            backup_path: String::new(),
            errors: vec![format!("Database file not found: {}", db_path.display())],
            row_counts: BTreeMap::new(),
            strategy: "none".into(),
        };
    }

    if let Err(e) = fs::create_dir_all(backup_dir) {
        return DbRepairResult {
            ok: false,
            backup_path: String::new(),
            errors: vec![format!("Failed to create backup dir: {e:#}")],
            row_counts: BTreeMap::new(),
            strategy: "none".into(),
        };
    }

    let backup_main = unique_backup_path(backup_dir, "repair", now_ms());
    if let Err(e) = copy_with_sidecars(db_path, &backup_main) {
        remove_with_sidecars(&backup_main);
        return DbRepairResult {
            ok: false,
            backup_path: String::new(),
            errors: vec![format!("Failed to back up database before repair: {e:#}")],
            row_counts: BTreeMap::new(),
            strategy: "none".into(),
        };
    }

    let before_counts_res = count_all_tables(db_path);

    if forced_strategy.is_none() {
        let initial = check_database(db_path);
        if initial.ok {
            if let Ok(counts) = before_counts_res {
                remove_with_sidecars(&backup_main);
                return DbRepairResult {
                    ok: true,
                    backup_path: String::new(),
                    errors: Vec::new(),
                    row_counts: counts,
                    strategy: "none".into(),
                };
            }
        }
    }

    let strategies: Vec<&str> = match forced_strategy {
        Some(s) => vec![s],
        None => vec!["reindex", "recreate-indexes", "rebuild"],
    };

    let mut errors = Vec::new();
    for (idx, strategy) in strategies.iter().enumerate() {
        if idx > 0 {
            if let Err(e) = copy_with_sidecars(&backup_main, db_path) {
                errors.push(format!("Restore before {strategy} failed: {e:#}"));
                break;
            }
        }

        let step_res = match *strategy {
            "reindex" => try_reindex(db_path),
            "recreate-indexes" => try_recreate_indexes(db_path),
            "rebuild" => try_rebuild(db_path, backup_dir),
            other => Err(anyhow::anyhow!("Unknown repair strategy: {other}")),
        };
        if let Err(e) = step_res {
            errors.push(format!("{strategy}: {e:#}"));
            continue;
        }

        let post_check = check_database(db_path);
        if !post_check.ok {
            errors.push(format!(
                "{strategy} integrity check failed: {}",
                post_check.errors.join("; ")
            ));
            continue;
        }

        let after_counts = match count_all_tables(db_path) {
            Ok(c) => c,
            Err(e) => {
                errors.push(format!("{strategy} row count failed: {e:#}"));
                continue;
            }
        };

        if let Ok(ref before_counts) = before_counts_res {
            if let Err(msg) = verify_no_row_loss(before_counts, &after_counts) {
                errors.push(format!("{strategy}: {msg}"));
                continue;
            }
        }

        return DbRepairResult {
            ok: true,
            backup_path: backup_main.to_string_lossy().into_owned(),
            errors: Vec::new(),
            row_counts: after_counts,
            strategy: (*strategy).to_string(),
        };
    }

    if let Err(e) = copy_with_sidecars(&backup_main, db_path) {
        errors.push(format!("Restore from backup failed: {e:#}"));
    }

    DbRepairResult {
        ok: false,
        backup_path: backup_main.to_string_lossy().into_owned(),
        errors,
        row_counts: before_counts_res.unwrap_or_default(),
        strategy: "none".into(),
    }
}

/// Attempts offline repair (`reindex` -> `recreate-indexes` -> `rebuild`) with zero row loss.
pub fn repair_database(db_path: &Path, backup_dir: &Path) -> DbRepairResult {
    repair_database_inner(db_path, backup_dir, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::sqlite::BindVal;
    use crate::core::store::{CreatePlanInput, CreateRunInput, CreateTaskInput, Store};
    use crate::core::{new_id, CorePaths};

    fn make_temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "fleet-db-maint-{label}-{}-{}",
            std::process::id(),
            new_id('t')
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn seed_store_with_runs(data_dir: &Path, run_count: usize) -> PathBuf {
        let paths = CorePaths::from_dir(data_dir.to_path_buf()).expect("core paths");
        let store = Store::open(paths.clone()).expect("open store");
        let plan = store
            .create_plan(CreatePlanInput {
                name: "Maintenance plan".into(),
                repo_path: "C:\\repo".into(),
                base_branch: "main".into(),
                deps_mode: None,
            })
            .expect("create plan");
        let task = store
            .create_task(CreateTaskInput {
                id: None,
                plan_id: plan.id,
                agent: "codex".into(),
                title: "Test task".into(),
                branch: "fleet/test".into(),
                worktree_path: "C:\\repo\\.worktrees\\test".into(),
                check_cmd: None,
                deps_mode: None,
                timeout_min: None,
            })
            .expect("create task");
        for _ in 0..run_count {
            store
                .create_run(CreateRunInput {
                    task_id: task.id.clone(),
                    agent: "codex".into(),
                    brief: "Do work".into(),
                    note: None,
                    command_policy: None,
                    allowed_commands: None,
                    session_id: None,
                    model: None,
                    reasoning_effort: None,
                    allowed_read_dirs: None,
                    timeout_min: None,
                    retry_on_quota: None,
                })
                .expect("create run");
        }
        drop(store);

        // Flush WAL into the main DB file so raw byte manipulation targets real pages cleanly.
        let db = SqliteDb::open(&paths.db()).expect("reopen db");
        db.exec_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode = DELETE;")
            .expect("flush wal");
        drop(db);
        paths.db()
    }

    fn corrupt_runs_index(db_path: &Path, header_corrupt: bool) {
        let db = SqliteDb::open(db_path).expect("open for rootpage lookup");
        let rootpage = db
            .query_one(
                "SELECT rootpage FROM sqlite_master WHERE type = 'index' AND name = 'idx_runs_taskId'",
                &[],
            )
            .expect("query rootpage")
            .expect("rootpage exists")
            .get_i64("rootpage")
            .expect("rootpage int") as usize;
        drop(db);

        let mut bytes = fs::read(db_path).expect("read db bytes");
        let raw_ps = u16::from_be_bytes([bytes[16], bytes[17]]) as usize;
        let page_size = if raw_ps == 1 { 65_536 } else { raw_ps };

        // Walk down interior index pages (0x02) until we hit a leaf index page (0x0a).
        let mut page_num = rootpage;
        let mut page_start = (page_num - 1) * page_size;
        for _ in 0..8 {
            let page_type = bytes[page_start];
            if page_type == 0x0a {
                break;
            }
            assert_eq!(page_type, 0x02, "expected interior index page");
            let cell_offset = u16::from_be_bytes([bytes[page_start + 12], bytes[page_start + 13]]) as usize;
            let abs_cell = page_start + cell_offset;
            page_num = u32::from_be_bytes([
                bytes[abs_cell],
                bytes[abs_cell + 1],
                bytes[abs_cell + 2],
                bytes[abs_cell + 3],
            ]) as usize;
            page_start = (page_num - 1) * page_size;
        }

        if header_corrupt {
            bytes[page_start] = 0x99;
        } else {
            // Corrupt indexed payload bytes in the leaf cell content area while keeping B-tree framing intact.
            let cell_area_start =
                u16::from_be_bytes([bytes[page_start + 5], bytes[page_start + 6]]) as usize;
            assert!(cell_area_start > 0 && cell_area_start + 16 <= page_size);
            for b in &mut bytes[page_start + cell_area_start..page_start + page_size] {
                *b ^= 0x55;
            }
        }
        fs::write(db_path, bytes).expect("write corrupted bytes");
    }

    #[test]
    fn healthy_check_and_missing_file_behavior() {
        let dir = make_temp_dir("healthy");
        let missing = dir.join("missing.db");
        let missing_res = check_database(&missing);
        assert!(!missing_res.ok);
        assert_eq!(missing_res.inconclusive, Some(true));
        assert!(!missing.exists(), "check_database must not create missing DB");

        let db_path = seed_store_with_runs(&dir, 5);
        let healthy = check_database(&db_path);
        assert!(healthy.ok, "unexpected errors: {:?}", healthy.errors);
        assert!(healthy.errors.is_empty());
        assert_eq!(healthy.inconclusive, None);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn non_sqlite_and_locked_database_distinction() {
        let dir = make_temp_dir("locked-and-garbage");
        let garbage = dir.join("garbage.db");
        fs::write(&garbage, b"this is definitely not a sqlite database file!!").unwrap();
        let garbage_res = check_database(&garbage);
        assert!(!garbage_res.ok);
        assert_eq!(garbage_res.inconclusive, None);
        assert!(!garbage_res.errors.is_empty());

        let db_path = seed_store_with_runs(&dir, 2);
        let locker = SqliteDb::open(&db_path).expect("open locker");
        locker.exec_batch("BEGIN EXCLUSIVE;").expect("exclusive lock");
        let locked_res = check_database(&db_path);
        assert!(!locked_res.ok);
        assert_eq!(locked_res.inconclusive, Some(true));
        drop(locker);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn repairs_corrupted_runs_index_with_reindex_and_zero_row_loss() {
        let dir = make_temp_dir("reindex");
        let backup_dir = dir.join("backups");
        let db_path = seed_store_with_runs(&dir, 30);

        corrupt_runs_index(&db_path, false);
        let broken = check_database(&db_path);
        assert!(!broken.ok);
        assert_eq!(broken.inconclusive, None);

        let repaired = repair_database(&db_path, &backup_dir);
        assert!(repaired.ok, "repair failed: {:?}", repaired.errors);
        assert_eq!(repaired.strategy, "reindex");
        assert_eq!(repaired.row_counts.get("runs").copied(), Some(30));
        assert!(Path::new(&repaired.backup_path).exists());

        let after = check_database(&db_path);
        assert!(after.ok, "still broken: {:?}", after.errors);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn repairs_corrupt_index_header_via_recreate_indexes() {
        let dir = make_temp_dir("recreate");
        let backup_dir = dir.join("backups");
        let db_path = seed_store_with_runs(&dir, 12);

        corrupt_runs_index(&db_path, true);
        let broken = check_database(&db_path);
        assert!(!broken.ok);

        let repaired = repair_database(&db_path, &backup_dir);
        assert!(repaired.ok, "repair failed: {:?}", repaired.errors);
        assert_eq!(repaired.strategy, "recreate-indexes");
        assert_eq!(repaired.row_counts.get("runs").copied(), Some(12));

        let after = check_database(&db_path);
        assert!(after.ok, "post-check errors: {:?}", after.errors);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rebuild_preserves_rows_schema_and_user_version() {
        let dir = make_temp_dir("rebuild");
        let backup_dir = dir.join("backups");
        let db_path = seed_store_with_runs(&dir, 9);

        let repaired = repair_database_inner(&db_path, &backup_dir, Some("rebuild"));
        assert!(repaired.ok, "rebuild failed: {:?}", repaired.errors);
        assert_eq!(repaired.strategy, "rebuild");
        assert_eq!(repaired.row_counts.get("runs").copied(), Some(9));

        let db = SqliteDb::open(&db_path).expect("reopen rebuilt db");
        let uv = db
            .query_one("PRAGMA user_version", &[])
            .unwrap()
            .unwrap()
            .get_by_index(0)
            .cloned();
        assert_eq!(uv, Some(SqliteVal::Int(2)));
        let idx = db
            .query_one(
                "SELECT count(*) AS c FROM sqlite_master WHERE type = 'index' AND name = 'idx_runs_taskId'",
                &[],
            )
            .unwrap()
            .unwrap()
            .get_u64("c")
            .unwrap();
        assert_eq!(idx, 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn repair_none_discards_backup_and_unrecoverable_restores_backup() {
        let dir = make_temp_dir("none-and-restore");
        let backup_dir = dir.join("backups");
        let db_path = seed_store_with_runs(&dir, 4);

        let healthy = repair_database(&db_path, &backup_dir);
        assert!(healthy.ok);
        assert_eq!(healthy.strategy, "none");
        assert!(healthy.backup_path.is_empty());
        assert_eq!(fs::read_dir(&backup_dir).unwrap().count(), 0);

        let junk = dir.join("unrecoverable.db");
        let payload = b"not a database and impossible to parse!!";
        fs::write(&junk, payload).unwrap();
        let wal = sidecar_path(&junk, "-wal");
        fs::write(&wal, b"sidecar-wal-bytes").unwrap();

        let failed = repair_database(&junk, &backup_dir);
        assert!(!failed.ok);
        assert_eq!(failed.strategy, "none");
        assert!(Path::new(&failed.backup_path).exists());
        assert_eq!(fs::read(&junk).unwrap(), payload);
        assert_eq!(fs::read(&wal).unwrap(), b"sidecar-wal-bytes");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn backup_pruning_and_recent_backup_window() {
        let dir = make_temp_dir("backup-prune");
        let backup_dir = dir.join("backups");
        let db_path = seed_store_with_runs(&dir, 3);

        for i in 0..7 {
            let created = backup_database(&db_path, &backup_dir).expect("backup");
            assert!(created.exists());
            let name = created.file_name().unwrap().to_string_lossy().into_owned();
            assert!(is_fleet_backup_name(&name), "bad backup filename: {name}");
            let _ = i;
        }
        let retained = list_backups_desc(&backup_dir).unwrap();
        assert_eq!(retained.len(), 5, "should retain at most 5 newest backups");

        let now = now_ms();
        let (skipped_path, skipped_warn) = ensure_recent_backup(&db_path, &backup_dir, now + 1_000);
        assert!(skipped_path.is_none());
        assert!(skipped_warn.is_none());

        let (fresh_path, fresh_warn) =
            ensure_recent_backup(&db_path, &backup_dir, now + 25 * 60 * 60 * 1000);
        assert!(fresh_path.is_some());
        assert!(fresh_warn.is_none());
        assert_eq!(list_backups_desc(&backup_dir).unwrap().len(), 5);

        let missing_dir = dir.join("missing.db");
        let (err_path, err_warn) =
            ensure_recent_backup(&missing_dir, &dir.join("empty-backups"), now);
        assert!(err_path.is_none());
        assert!(err_warn.is_some());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn checks_max_twenty_integrity_errors_bound() {
        let dir = make_temp_dir("max-errors");
        let db_path = dir.join("custom.db");
        let db = SqliteDb::open(&db_path).unwrap();
        db.exec_batch(
            "CREATE TABLE items (id INTEGER PRIMARY KEY, code TEXT NOT NULL);
             CREATE INDEX idx_items_code ON items(code);",
        )
        .unwrap();
        for i in 0..80 {
            db.execute(
                "INSERT INTO items (id, code) VALUES (?, ?)",
                &[BindVal::Int(i), BindVal::Text(format!("code-{i:03}"))],
            )
            .unwrap();
        }
        db.exec_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode = DELETE;")
            .unwrap();
        let rootpage = db
            .query_one(
                "SELECT rootpage FROM sqlite_master WHERE type = 'index' AND name = 'idx_items_code'",
                &[],
            )
            .unwrap()
            .unwrap()
            .get_i64("rootpage")
            .unwrap() as usize;
        drop(db);

        let mut bytes = fs::read(&db_path).unwrap();
        let raw_ps = u16::from_be_bytes([bytes[16], bytes[17]]) as usize;
        let page_size = if raw_ps == 1 { 65_536 } else { raw_ps };
        let page_start = (rootpage - 1) * page_size;
        let cell_area_start =
            u16::from_be_bytes([bytes[page_start + 5], bytes[page_start + 6]]) as usize;
        for b in &mut bytes[page_start + cell_area_start..page_start + page_size] {
            *b ^= 0x33;
        }
        fs::write(&db_path, bytes).unwrap();

        let res = check_database(&db_path);
        assert!(!res.ok);
        assert!(res.errors.len() <= 20 && !res.errors.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }
}
