//! Dynamic loader for Windows built-in `winsqlite3.dll` (Worker A).

use anyhow::{Context, Result};
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::Path;
use std::sync::{Arc, OnceLock};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryW(lpLibFileName: *const u16) -> *mut c_void;
    fn GetProcAddress(hModule: *mut c_void, lpProcName: *const c_char) -> *mut c_void;
}

pub const SQLITE_OK: i32 = 0;
pub const SQLITE_ERROR: i32 = 1;
pub const SQLITE_ROW: i32 = 100;
pub const SQLITE_DONE: i32 = 101;

pub const SQLITE_INTEGER: i32 = 1;
pub const SQLITE_FLOAT: i32 = 2;
pub const SQLITE_TEXT: i32 = 3;
pub const SQLITE_BLOB: i32 = 4;
pub const SQLITE_NULL: i32 = 5;

pub const SQLITE_OPEN_READONLY: i32 = 0x0000_0001;
pub const SQLITE_OPEN_READWRITE: i32 = 0x0000_0002;
pub const SQLITE_OPEN_CREATE: i32 = 0x0000_0004;
pub const SQLITE_OPEN_FULLMUTEX: i32 = 0x0001_0000;

#[allow(non_snake_case, dead_code)]
pub(crate) struct SqliteApi {
    pub sqlite3_open_v2: unsafe extern "C" fn(
        filename: *const c_char,
        ppDb: *mut *mut c_void,
        flags: c_int,
        zVfs: *const c_char,
    ) -> c_int,
    pub sqlite3_close_v2: unsafe extern "C" fn(db: *mut c_void) -> c_int,
    pub sqlite3_exec: unsafe extern "C" fn(
        db: *mut c_void,
        sql: *const c_char,
        callback: *mut c_void,
        pArg: *mut c_void,
        errmsg: *mut *mut c_char,
    ) -> c_int,
    pub sqlite3_prepare_v2: unsafe extern "C" fn(
        db: *mut c_void,
        zSql: *const c_char,
        nByte: c_int,
        ppStmt: *mut *mut c_void,
        pzTail: *mut *const c_char,
    ) -> c_int,
    pub sqlite3_step: unsafe extern "C" fn(stmt: *mut c_void) -> c_int,
    pub sqlite3_finalize: unsafe extern "C" fn(stmt: *mut c_void) -> c_int,
    pub sqlite3_reset: unsafe extern "C" fn(stmt: *mut c_void) -> c_int,
    pub sqlite3_changes: unsafe extern "C" fn(db: *mut c_void) -> c_int,
    pub sqlite3_errmsg: unsafe extern "C" fn(db: *mut c_void) -> *const c_char,
    pub sqlite3_free: unsafe extern "C" fn(p: *mut c_void),
    pub sqlite3_bind_null: unsafe extern "C" fn(stmt: *mut c_void, idx: c_int) -> c_int,
    pub sqlite3_bind_int64: unsafe extern "C" fn(stmt: *mut c_void, idx: c_int, val: i64) -> c_int,
    pub sqlite3_bind_double: unsafe extern "C" fn(stmt: *mut c_void, idx: c_int, val: f64) -> c_int,
    pub sqlite3_bind_text: unsafe extern "C" fn(
        stmt: *mut c_void,
        idx: c_int,
        val: *const c_char,
        len: c_int,
        dtor: *mut c_void,
    ) -> c_int,
    pub sqlite3_column_count: unsafe extern "C" fn(stmt: *mut c_void) -> c_int,
    pub sqlite3_column_name: unsafe extern "C" fn(stmt: *mut c_void, idx: c_int) -> *const c_char,
    pub sqlite3_column_type: unsafe extern "C" fn(stmt: *mut c_void, idx: c_int) -> c_int,
    pub sqlite3_column_int64: unsafe extern "C" fn(stmt: *mut c_void, idx: c_int) -> i64,
    pub sqlite3_column_double: unsafe extern "C" fn(stmt: *mut c_void, idx: c_int) -> f64,
    pub sqlite3_column_text: unsafe extern "C" fn(stmt: *mut c_void, idx: c_int) -> *const c_char,
    pub sqlite3_libversion: unsafe extern "C" fn() -> *const c_char,
}

unsafe impl Send for SqliteApi {}
unsafe impl Sync for SqliteApi {}

static API: OnceLock<Result<SqliteApi, String>> = OnceLock::new();

impl SqliteApi {
    pub fn get() -> Result<&'static SqliteApi> {
        let res = API.get_or_init(|| Self::load().map_err(|e| format!("{e:#}")));
        match res {
            Ok(api) => Ok(api),
            Err(e) => anyhow::bail!("Failed to load winsqlite3.dll: {e}"),
        }
    }

    fn load() -> Result<Self> {
        let dll_name: Vec<u16> = "winsqlite3.dll\0".encode_utf16().collect();
        let mut handle = unsafe { LoadLibraryW(dll_name.as_ptr()) };
        if handle.is_null() {
            let fallback: Vec<u16> = "C:\\Windows\\System32\\winsqlite3.dll\0"
                .encode_utf16()
                .collect();
            handle = unsafe { LoadLibraryW(fallback.as_ptr()) };
        }
        anyhow::ensure!(
            !handle.is_null(),
            "LoadLibraryW failed to load winsqlite3.dll"
        );

        macro_rules! resolve {
            ($name:ident) => {{
                let cname = std::ffi::CString::new(stringify!($name)).unwrap();
                let proc = unsafe { GetProcAddress(handle, cname.as_ptr()) };
                anyhow::ensure!(
                    !proc.is_null(),
                    "GetProcAddress failed for {}",
                    stringify!($name)
                );
                unsafe { std::mem::transmute(proc) }
            }};
        }

        Ok(Self {
            sqlite3_open_v2: resolve!(sqlite3_open_v2),
            sqlite3_close_v2: resolve!(sqlite3_close_v2),
            sqlite3_exec: resolve!(sqlite3_exec),
            sqlite3_prepare_v2: resolve!(sqlite3_prepare_v2),
            sqlite3_step: resolve!(sqlite3_step),
            sqlite3_finalize: resolve!(sqlite3_finalize),
            sqlite3_reset: resolve!(sqlite3_reset),
            sqlite3_changes: resolve!(sqlite3_changes),
            sqlite3_errmsg: resolve!(sqlite3_errmsg),
            sqlite3_free: resolve!(sqlite3_free),
            sqlite3_bind_null: resolve!(sqlite3_bind_null),
            sqlite3_bind_int64: resolve!(sqlite3_bind_int64),
            sqlite3_bind_double: resolve!(sqlite3_bind_double),
            sqlite3_bind_text: resolve!(sqlite3_bind_text),
            sqlite3_column_count: resolve!(sqlite3_column_count),
            sqlite3_column_name: resolve!(sqlite3_column_name),
            sqlite3_column_type: resolve!(sqlite3_column_type),
            sqlite3_column_int64: resolve!(sqlite3_column_int64),
            sqlite3_column_double: resolve!(sqlite3_column_double),
            sqlite3_column_text: resolve!(sqlite3_column_text),
            sqlite3_libversion: resolve!(sqlite3_libversion),
        })
    }
}

/// Parameter value to bind into a SQLite statement.
#[derive(Clone, Debug, PartialEq)]
pub enum BindVal {
    Null,
    Int(i64),
    Real(f64),
    Text(String),
}

impl From<&str> for BindVal {
    fn from(s: &str) -> Self {
        BindVal::Text(s.to_string())
    }
}

impl From<String> for BindVal {
    fn from(s: String) -> Self {
        BindVal::Text(s)
    }
}

impl From<i64> for BindVal {
    fn from(v: i64) -> Self {
        BindVal::Int(v)
    }
}

impl From<u64> for BindVal {
    fn from(v: u64) -> Self {
        BindVal::Int(v as i64)
    }
}

impl From<i32> for BindVal {
    fn from(v: i32) -> Self {
        BindVal::Int(v as i64)
    }
}

impl From<f64> for BindVal {
    fn from(v: f64) -> Self {
        BindVal::Real(v)
    }
}

impl From<bool> for BindVal {
    fn from(v: bool) -> Self {
        BindVal::Int(if v { 1 } else { 0 })
    }
}

impl<T: Into<BindVal>> From<Option<T>> for BindVal {
    fn from(opt: Option<T>) -> Self {
        match opt {
            Some(v) => v.into(),
            None => BindVal::Null,
        }
    }
}

/// A value read from a SQLite row column.
#[derive(Clone, Debug, PartialEq)]
pub enum SqliteVal {
    Null,
    Int(i64),
    Real(f64),
    Text(String),
}

/// A row returned from a SQLite query.
#[derive(Clone, Debug)]
pub struct Row {
    columns: Arc<[String]>,
    values: Vec<SqliteVal>,
}

impl Row {
    pub fn column_names(&self) -> &[String] {
        &self.columns
    }

    pub fn values(&self) -> &[SqliteVal] {
        &self.values
    }

    pub fn get_val(&self, col: &str) -> Option<&SqliteVal> {
        self.columns
            .iter()
            .position(|c| c == col)
            .and_then(|idx| self.values.get(idx))
    }

    pub fn get_by_index(&self, idx: usize) -> Option<&SqliteVal> {
        self.values.get(idx)
    }

    pub fn get_opt_string(&self, col: &str) -> Result<Option<String>> {
        match self.get_val(col) {
            None => anyhow::bail!("Column not found: {col}"),
            Some(SqliteVal::Null) => Ok(None),
            Some(SqliteVal::Text(s)) => Ok(Some(s.clone())),
            Some(SqliteVal::Int(i)) => Ok(Some(i.to_string())),
            Some(SqliteVal::Real(r)) => Ok(Some(r.to_string())),
        }
    }

    pub fn get_string(&self, col: &str) -> Result<String> {
        self.get_opt_string(col)?
            .with_context(|| format!("Column '{col}' is NULL"))
    }

    pub fn get_opt_i64(&self, col: &str) -> Result<Option<i64>> {
        match self.get_val(col) {
            None => anyhow::bail!("Column not found: {col}"),
            Some(SqliteVal::Null) => Ok(None),
            Some(SqliteVal::Int(i)) => Ok(Some(*i)),
            Some(SqliteVal::Real(r)) => Ok(Some(*r as i64)),
            Some(SqliteVal::Text(s)) => {
                let parsed = s
                    .parse::<i64>()
                    .with_context(|| format!("Cannot parse '{s}' as i64 for column '{col}'"))?;
                Ok(Some(parsed))
            }
        }
    }

    pub fn get_i64(&self, col: &str) -> Result<i64> {
        self.get_opt_i64(col)?
            .with_context(|| format!("Column '{col}' is NULL"))
    }

    pub fn get_opt_u64(&self, col: &str) -> Result<Option<u64>> {
        self.get_opt_i64(col).map(|opt| opt.map(|i| i as u64))
    }

    pub fn get_u64(&self, col: &str) -> Result<u64> {
        self.get_i64(col).map(|i| i as u64)
    }

    pub fn get_opt_f64(&self, col: &str) -> Result<Option<f64>> {
        match self.get_val(col) {
            None => anyhow::bail!("Column not found: {col}"),
            Some(SqliteVal::Null) => Ok(None),
            Some(SqliteVal::Real(r)) => Ok(Some(*r)),
            Some(SqliteVal::Int(i)) => Ok(Some(*i as f64)),
            Some(SqliteVal::Text(s)) => {
                let parsed = s
                    .parse::<f64>()
                    .with_context(|| format!("Cannot parse '{s}' as f64 for column '{col}'"))?;
                Ok(Some(parsed))
            }
        }
    }

    pub fn get_f64(&self, col: &str) -> Result<f64> {
        self.get_opt_f64(col)?
            .with_context(|| format!("Column '{col}' is NULL"))
    }

    pub fn get_opt_bool(&self, col: &str) -> Result<Option<bool>> {
        match self.get_val(col) {
            None => anyhow::bail!("Column not found: {col}"),
            Some(SqliteVal::Null) => Ok(None),
            Some(SqliteVal::Int(i)) => Ok(Some(*i != 0)),
            Some(SqliteVal::Real(r)) => Ok(Some(*r != 0.0)),
            Some(SqliteVal::Text(s)) => Ok(Some(s == "1" || s.eq_ignore_ascii_case("true"))),
        }
    }

    pub fn get_bool(&self, col: &str) -> Result<bool> {
        self.get_opt_bool(col)?
            .with_context(|| format!("Column '{col}' is NULL"))
    }
}

/// RAII statement guard ensuring `sqlite3_finalize` is always invoked.
pub struct StmtGuard<'a> {
    stmt: *mut c_void,
    db: &'a SqliteDb,
}

impl<'a> Drop for StmtGuard<'a> {
    fn drop(&mut self) {
        if !self.stmt.is_null() {
            unsafe {
                (self.db.api.sqlite3_finalize)(self.stmt);
            }
            self.stmt = std::ptr::null_mut();
        }
    }
}

impl<'a> StmtGuard<'a> {
    pub fn bind(&mut self, params: &[BindVal]) -> Result<()> {
        for (i, val) in params.iter().enumerate() {
            let idx = (i + 1) as i32; // 1-based in SQLite!
            let rc = match val {
                BindVal::Null => unsafe { (self.db.api.sqlite3_bind_null)(self.stmt, idx) },
                BindVal::Int(v) => unsafe { (self.db.api.sqlite3_bind_int64)(self.stmt, idx, *v) },
                BindVal::Real(v) => {
                    unsafe { (self.db.api.sqlite3_bind_double)(self.stmt, idx, *v) }
                }
                BindVal::Text(s) => {
                    let c_str = CString::new(s.as_str())
                        .context("Bind text contains interior null byte")?;
                    // SQLITE_TRANSIENT = -1isize
                    let transient = -1isize as *mut c_void;
                    unsafe {
                        (self.db.api.sqlite3_bind_text)(
                            self.stmt,
                            idx,
                            c_str.as_ptr(),
                            s.len() as i32,
                            transient,
                        )
                    }
                }
            };
            if rc != SQLITE_OK {
                let err = self.db.last_error();
                anyhow::bail!("sqlite3_bind failed at index {idx} ({rc}): {err}");
            }
        }
        Ok(())
    }

    pub fn step(&mut self) -> Result<bool> {
        let rc = unsafe { (self.db.api.sqlite3_step)(self.stmt) };
        if rc == SQLITE_ROW {
            Ok(true)
        } else if rc == SQLITE_DONE {
            Ok(false)
        } else {
            let err = self.db.last_error();
            anyhow::bail!("sqlite3_step failed ({rc}): {err}");
        }
    }

    pub fn reset(&mut self) -> Result<()> {
        let rc = unsafe { (self.db.api.sqlite3_reset)(self.stmt) };
        if rc != SQLITE_OK {
            let err = self.db.last_error();
            anyhow::bail!("sqlite3_reset failed ({rc}): {err}");
        }
        Ok(())
    }

    pub fn column_count(&self) -> usize {
        let count = unsafe { (self.db.api.sqlite3_column_count)(self.stmt) };
        count.max(0) as usize
    }

    pub fn column_name(&self, idx: usize) -> String {
        let ptr = unsafe { (self.db.api.sqlite3_column_name)(self.stmt, idx as i32) };
        if ptr.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(ptr) }
                .to_string_lossy()
                .into_owned()
        }
    }

    pub fn read_row(&self, col_names: &Arc<[String]>) -> Row {
        let col_count = col_names.len();
        let mut values = Vec::with_capacity(col_count);
        for i in 0..col_count {
            let idx = i as i32;
            let col_type = unsafe { (self.db.api.sqlite3_column_type)(self.stmt, idx) };
            let val = match col_type {
                SQLITE_INTEGER => {
                    let v = unsafe { (self.db.api.sqlite3_column_int64)(self.stmt, idx) };
                    SqliteVal::Int(v)
                }
                SQLITE_FLOAT => {
                    let v = unsafe { (self.db.api.sqlite3_column_double)(self.stmt, idx) };
                    SqliteVal::Real(v)
                }
                SQLITE_TEXT => {
                    let ptr = unsafe { (self.db.api.sqlite3_column_text)(self.stmt, idx) };
                    if ptr.is_null() {
                        SqliteVal::Text(String::new())
                    } else {
                        let text = unsafe { CStr::from_ptr(ptr) }
                            .to_string_lossy()
                            .into_owned();
                        SqliteVal::Text(text)
                    }
                }
                SQLITE_NULL => SqliteVal::Null,
                _ => {
                    let ptr = unsafe { (self.db.api.sqlite3_column_text)(self.stmt, idx) };
                    if ptr.is_null() {
                        SqliteVal::Null
                    } else {
                        let text = unsafe { CStr::from_ptr(ptr) }
                            .to_string_lossy()
                            .into_owned();
                        SqliteVal::Text(text)
                    }
                }
            };
            values.push(val);
        }
        Row {
            columns: Arc::clone(col_names),
            values,
        }
    }
}

/// RAII handle to an open SQLite database backed by `winsqlite3.dll`.
pub struct SqliteDb {
    handle: *mut c_void,
    api: &'static SqliteApi,
}

unsafe impl Send for SqliteDb {}

impl Drop for SqliteDb {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                (self.api.sqlite3_close_v2)(self.handle);
            }
            self.handle = std::ptr::null_mut();
        }
    }
}

impl SqliteDb {
    /// Open or create database with `SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE | SQLITE_OPEN_FULLMUTEX`.
    pub fn open(path: &Path) -> Result<Self> {
        let api = SqliteApi::get()?;
        let path_str = path
            .to_str()
            .context("Database path is not valid UTF-8")?;
        let c_path = CString::new(path_str).context("Database path contains null byte")?;
        let mut handle: *mut c_void = std::ptr::null_mut();
        let flags = SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE | SQLITE_OPEN_FULLMUTEX;
        let rc = unsafe {
            (api.sqlite3_open_v2)(c_path.as_ptr(), &mut handle, flags, std::ptr::null())
        };
        if rc != SQLITE_OK {
            let err = if !handle.is_null() {
                let msg_ptr = unsafe { (api.sqlite3_errmsg)(handle) };
                let msg = if !msg_ptr.is_null() {
                    unsafe { CStr::from_ptr(msg_ptr) }
                        .to_string_lossy()
                        .into_owned()
                } else {
                    "unknown error".to_string()
                };
                unsafe { (api.sqlite3_close_v2)(handle) };
                msg
            } else {
                format!("Failed to allocate SQLite handle (code {rc})")
            };
            anyhow::bail!("Failed to open SQLite database at {:?}: {}", path, err);
        }
        Ok(Self { handle, api })
    }

    /// Retrieve SQLite version string.
    pub fn libversion() -> Result<&'static str> {
        let api = SqliteApi::get()?;
        let ptr = unsafe { (api.sqlite3_libversion)() };
        if ptr.is_null() {
            Ok("")
        } else {
            let s = unsafe { CStr::from_ptr(ptr) }.to_str()?;
            Ok(s)
        }
    }

    /// Last error message from SQLite.
    pub fn last_error(&self) -> String {
        let ptr = unsafe { (self.api.sqlite3_errmsg)(self.handle) };
        if ptr.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(ptr) }
                .to_string_lossy()
                .into_owned()
        }
    }

    /// Number of rows modified, inserted or deleted by the most recently completed statement.
    pub fn changes(&self) -> usize {
        let n = unsafe { (self.api.sqlite3_changes)(self.handle) };
        n.max(0) as usize
    }

    /// Prepare a statement wrapped in RAII `StmtGuard`.
    pub fn prepare(&self, sql: &str) -> Result<StmtGuard<'_>> {
        let c_sql = CString::new(sql).context("SQL contains null byte")?;
        let mut stmt: *mut c_void = std::ptr::null_mut();
        let rc = unsafe {
            (self.api.sqlite3_prepare_v2)(
                self.handle,
                c_sql.as_ptr(),
                -1,
                &mut stmt,
                std::ptr::null_mut(),
            )
        };
        if rc != SQLITE_OK {
            let err = self.last_error();
            anyhow::bail!("sqlite3_prepare_v2 failed ({rc}): {err} in SQL: {sql}");
        }
        Ok(StmtGuard { stmt, db: self })
    }

    /// Execute a non-query SQL statement with parameters, returning modified rows count.
    pub fn execute(&self, sql: &str, params: &[BindVal]) -> Result<usize> {
        let mut stmt = self.prepare(sql)?;
        stmt.bind(params)?;
        while stmt.step()? {}
        Ok(self.changes())
    }

    /// Execute a query returning all matching rows.
    pub fn query_all(&self, sql: &str, params: &[BindVal]) -> Result<Vec<Row>> {
        let mut stmt = self.prepare(sql)?;
        stmt.bind(params)?;
        let count = stmt.column_count();
        let mut col_names = Vec::with_capacity(count);
        for i in 0..count {
            col_names.push(stmt.column_name(i));
        }
        let col_arc: Arc<[String]> = col_names.into();
        let mut rows = Vec::new();
        while stmt.step()? {
            rows.push(stmt.read_row(&col_arc));
        }
        Ok(rows)
    }

    /// Execute a query expecting at most one row.
    pub fn query_one(&self, sql: &str, params: &[BindVal]) -> Result<Option<Row>> {
        let mut stmt = self.prepare(sql)?;
        stmt.bind(params)?;
        if stmt.step()? {
            let count = stmt.column_count();
            let mut col_names = Vec::with_capacity(count);
            for i in 0..count {
                col_names.push(stmt.column_name(i));
            }
            let col_arc: Arc<[String]> = col_names.into();
            Ok(Some(stmt.read_row(&col_arc)))
        } else {
            Ok(None)
        }
    }

    /// Execute multiple SQL statements separated by semicolons.
    pub fn exec_batch(&self, sql: &str) -> Result<()> {
        let c_sql = CString::new(sql).context("SQL contains null byte")?;
        let mut errmsg: *mut c_char = std::ptr::null_mut();
        let rc = unsafe {
            (self.api.sqlite3_exec)(
                self.handle,
                c_sql.as_ptr(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut errmsg,
            )
        };
        if rc != SQLITE_OK {
            let err = if !errmsg.is_null() {
                let msg = unsafe { CStr::from_ptr(errmsg) }
                    .to_string_lossy()
                    .into_owned();
                unsafe { (self.api.sqlite3_free)(errmsg as *mut c_void) };
                msg
            } else {
                self.last_error()
            };
            anyhow::bail!("sqlite3_exec failed ({rc}): {err}");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_winsqlite3_memory_db() {
        let db = SqliteDb::open(Path::new(":memory:")).expect("open in-memory db");
        let version = SqliteDb::libversion().expect("libversion");
        assert!(!version.is_empty(), "libversion should not be empty");

        db.exec_batch(
            "CREATE TABLE test (id INTEGER PRIMARY KEY, name TEXT NOT NULL, score REAL);",
        )
        .expect("create table");

        let changes = db
            .execute(
                "INSERT INTO test (id, name, score) VALUES (?, ?, ?);",
                &[1i64.into(), "Alice".into(), 95.5f64.into()],
            )
            .expect("insert row");
        assert_eq!(changes, 1);

        let row = db
            .query_one("SELECT * FROM test WHERE id = ?;", &[1i64.into()])
            .expect("query_one")
            .expect("row should exist");

        assert_eq!(row.get_i64("id").unwrap(), 1);
        assert_eq!(row.get_string("name").unwrap(), "Alice");
        assert_eq!(row.get_f64("score").unwrap(), 95.5);
    }
}
