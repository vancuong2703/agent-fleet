#![cfg(windows)]
#![allow(non_camel_case_types)]
#![allow(dead_code)]

//! std-only Win32 pseudo console (ConPTY) plus Job Object supervision.
//!
//! [`OwnedPty`] owns the pseudoconsole, the ConPTY pipes, the child process
//! handle, a kill-on-close [`JobGuard`] and a background thread draining the
//! output pipe. Dropping the value closes the job handle, which makes Windows
//! terminate the whole process tree (children and grandchildren) through
//! `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
//!
//! The module deliberately uses only `std` + raw `kernel32` declarations so it
//! can be compiled standalone (`rustc --test src/win_pty.rs`) as well as inside
//! the Slint binary.

use std::{
    collections::HashMap,
    ffi::{OsStr, OsString, c_void},
    io,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering},
        mpsc::{self, RecvTimeoutError},
    },
    time::{Duration, Instant},
};

// ---------------------------------------------------------------------------
// Win32 types, constants and imports (x86_64 Windows).
// ---------------------------------------------------------------------------

type HANDLE = *mut c_void;
type HPCON = *mut c_void;
type BOOL = i32;
type HRESULT = i32;

const INVALID_HANDLE_VALUE: HANDLE = -1isize as HANDLE;
const S_OK: HRESULT = 0;

const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_MORE_DATA: u32 = 234;

const WAIT_OBJECT_0: u32 = 0;
const WAIT_TIMEOUT: u32 = 258;

const STILL_ACTIVE: u32 = 259;

const PROCESS_TERMINATE: u32 = 0x0001;
const PROCESS_SET_QUOTA: u32 = 0x0100;
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const SYNCHRONIZE: u32 = 0x0010_0000;

const CREATE_SUSPENDED: u32 = 0x0000_0004;
const CREATE_UNICODE_ENVIRONMENT: u32 = 0x0000_0400;
const EXTENDED_STARTUPINFO_PRESENT: u32 = 0x0008_0000;
const STARTF_USESTDHANDLES: u32 = 0x0000_0100;

const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;
const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: u32 = 9;
const JOB_OBJECT_BASIC_PROCESS_ID_LIST: u32 = 3;

const PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE: usize = 0x0002_0016;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct COORD {
    x: i16,
    y: i16,
}

#[repr(C)]
#[derive(Default)]
struct STARTUPINFOW {
    cb: u32,
    lp_reserved: *mut u16,
    lp_desktop: *mut u16,
    lp_title: *mut u16,
    dw_x: u32,
    dw_y: u32,
    dw_x_size: u32,
    dw_y_size: u32,
    dw_x_count_chars: u32,
    dw_y_count_chars: u32,
    dw_fill_attribute: u32,
    dw_flags: u32,
    w_show_window: u16,
    cb_reserved2: u16,
    lp_reserved2: *mut u8,
    h_std_input: HANDLE,
    h_std_output: HANDLE,
    h_std_error: HANDLE,
}

#[repr(C)]
#[derive(Default)]
struct STARTUPINFOEXW {
    startup_info: STARTUPINFOW,
    attribute_list: *mut c_void,
}

#[repr(C)]
#[derive(Default)]
struct PROCESS_INFORMATION {
    h_process: HANDLE,
    h_thread: HANDLE,
    process_id: u32,
    thread_id: u32,
}

#[repr(C)]
#[derive(Default)]
struct JOBOBJECT_BASIC_LIMIT_INFORMATION {
    per_process_user_time_limit: i64,
    per_job_user_time_limit: i64,
    limit_flags: u32,
    minimum_working_set_size: usize,
    maximum_working_set_size: usize,
    active_process_limit: u32,
    affinity: usize,
    priority_class: u32,
    scheduling_class: u32,
}

#[repr(C)]
#[derive(Default)]
struct IO_COUNTERS {
    read_operation_count: u64,
    write_operation_count: u64,
    other_operation_count: u64,
    read_transfer_count: u64,
    write_transfer_count: u64,
    other_transfer_count: u64,
}

#[repr(C)]
#[derive(Default)]
struct JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
    basic_limit_information: JOBOBJECT_BASIC_LIMIT_INFORMATION,
    io_info: IO_COUNTERS,
    process_memory_limit: usize,
    job_memory_limit: usize,
    peak_process_memory_used: usize,
    peak_job_memory_used: usize,
}

#[repr(C)]
#[derive(Default)]
struct PROCESS_MEMORY_COUNTERS_EX {
    cb: u32,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
    private_usage: usize,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateJobObjectW(attributes: *const c_void, name: *const u16) -> HANDLE;
    fn SetInformationJobObject(job: HANDLE, class: u32, info: *const c_void, len: u32) -> BOOL;
    fn QueryInformationJobObject(
        job: HANDLE,
        class: u32,
        info: *mut c_void,
        len: u32,
        returned: *mut u32,
    ) -> BOOL;
    fn AssignProcessToJobObject(job: HANDLE, process: HANDLE) -> BOOL;
    fn TerminateJobObject(job: HANDLE, exit_code: u32) -> BOOL;

    fn GetCurrentProcess() -> HANDLE;
    fn K32GetProcessMemoryInfo(
        process: HANDLE,
        counters: *mut PROCESS_MEMORY_COUNTERS_EX,
        cb: u32,
    ) -> BOOL;

    fn OpenProcess(access: u32, inherit: BOOL, process_id: u32) -> HANDLE;
    fn TerminateProcess(process: HANDLE, exit_code: u32) -> BOOL;
    fn GetExitCodeProcess(process: HANDLE, code: *mut u32) -> BOOL;
    fn WaitForSingleObject(handle: HANDLE, milliseconds: u32) -> u32;
    fn GetProcessId(handle: HANDLE) -> u32;
    fn CloseHandle(handle: HANDLE) -> BOOL;

    fn GetLastError() -> u32;

    fn CreatePipe(
        read: *mut HANDLE,
        write: *mut HANDLE,
        attributes: *const c_void,
        size: u32,
    ) -> BOOL;
    fn ReadFile(
        file: HANDLE,
        buffer: *mut u8,
        len: u32,
        read: *mut u32,
        overlapped: *mut c_void,
    ) -> BOOL;
    fn WriteFile(
        file: HANDLE,
        buffer: *const u8,
        len: u32,
        written: *mut u32,
        overlapped: *mut c_void,
    ) -> BOOL;

    fn CreatePseudoConsole(
        size: COORD,
        input: HANDLE,
        output: HANDLE,
        flags: u32,
        console: *mut HPCON,
    ) -> HRESULT;
    fn ResizePseudoConsole(console: HPCON, size: COORD) -> HRESULT;
    fn ClosePseudoConsole(console: HPCON);

    fn InitializeProcThreadAttributeList(
        list: *mut c_void,
        count: u32,
        flags: u32,
        size: *mut usize,
    ) -> BOOL;
    fn UpdateProcThreadAttribute(
        list: *mut c_void,
        flags: u32,
        attribute: usize,
        value: *const c_void,
        size: usize,
        previous: *mut c_void,
        returned: *mut usize,
    ) -> BOOL;
    fn DeleteProcThreadAttributeList(list: *mut c_void);

    fn CreateProcessW(
        application: *const u16,
        command_line: *mut u16,
        process_attributes: *const c_void,
        thread_attributes: *const c_void,
        inherit: BOOL,
        flags: u32,
        environment: *const c_void,
        cwd: *const u16,
        startup: *const STARTUPINFOW,
        info: *mut PROCESS_INFORMATION,
    ) -> BOOL;
    fn ResumeThread(thread: HANDLE) -> u32;
}

// ---------------------------------------------------------------------------
// Error helpers.
// ---------------------------------------------------------------------------

fn win32_error_code(what: &str, code: u32) -> io::Error {
    let kind = io::Error::from_raw_os_error(code as i32).kind();
    io::Error::new(kind, format!("{what} failed (Win32 error {code})"))
}

fn win32_error(what: &str) -> io::Error {
    let code = unsafe { GetLastError() };
    win32_error_code(what, code)
}

fn hresult_error(what: &str, result: HRESULT) -> io::Error {
    io::Error::other(format!("{what} failed (HRESULT 0x{:08X})", result as u32))
}

// ---------------------------------------------------------------------------
// Owned handles.
// ---------------------------------------------------------------------------

/// A Win32 handle with an atomic slot so the value can move between threads and
/// be closed exactly once (idempotent, safe during unwinding).
struct RawHandle {
    handle: AtomicPtr<c_void>,
}

impl RawHandle {
    fn new(raw: HANDLE, what: &str) -> io::Result<Self> {
        if raw.is_null() || raw == INVALID_HANDLE_VALUE {
            return Err(win32_error(what));
        }
        Ok(Self::from_owned(raw))
    }

    fn from_owned(raw: HANDLE) -> Self {
        Self { handle: AtomicPtr::new(raw) }
    }

    fn get(&self) -> HANDLE {
        self.handle.load(Ordering::SeqCst)
    }

    fn is_open(&self) -> bool {
        !self.get().is_null()
    }

    fn close(&mut self) {
        let raw = self.handle.swap(std::ptr::null_mut(), Ordering::SeqCst);
        if !raw.is_null() && raw != INVALID_HANDLE_VALUE {
            unsafe { CloseHandle(raw) };
        }
    }
}

impl Drop for RawHandle {
    fn drop(&mut self) {
        self.close();
    }
}

/// `HPCON` wrapper: closing the pseudoconsole is a blocking call, therefore it
/// must only happen while the output drain thread is still reading.
struct PseudoConsole {
    handle: AtomicPtr<c_void>,
}

impl PseudoConsole {
    fn new(raw: HPCON) -> Self {
        Self { handle: AtomicPtr::new(raw) }
    }

    fn raw(&self) -> HPCON {
        self.handle.load(Ordering::SeqCst)
    }

    fn close(&mut self) {
        let raw = self.handle.swap(std::ptr::null_mut(), Ordering::SeqCst);
        if !raw.is_null() {
            unsafe { ClosePseudoConsole(raw) };
        }
    }
}

impl Drop for PseudoConsole {
    fn drop(&mut self) {
        self.close();
    }
}

// ---------------------------------------------------------------------------
// Command line / environment / path encoding.
// ---------------------------------------------------------------------------

/// Quote one argument following the `CommandLineToArgvW` / MSVCRT rules so that
/// `CreateProcessW` (and the child's CRT) reconstruct the exact UTF-8 string.
fn quote_arg(arg: &str) -> String {
    let needs_quotes = arg.is_empty()
        || arg
            .chars()
            .any(|c| matches!(c, ' ' | '\t' | '\n' | '\u{b}' | '"'));
    if !needs_quotes {
        return arg.to_string();
    }

    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                // 2n+1 backslashes: n literal ones plus one escaping the quote.
                out.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            other => {
                out.extend(std::iter::repeat_n('\\', backslashes));
                out.push(other);
                backslashes = 0;
            }
        }
    }
    // Trailing backslashes would otherwise escape the closing quote.
    out.extend(std::iter::repeat_n('\\', backslashes * 2));
    out.push('"');
    out
}

fn build_command_line(cmd: &str, args: &[String]) -> String {
    let mut line = quote_arg(cmd);
    for arg in args {
        line.push(' ');
        line.push_str(&quote_arg(arg));
    }
    line
}

fn to_wide_null(text: &str) -> Vec<u16> {
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    if wide.last() != Some(&0) {
        wide.push(0);
    }
    wide
}

fn os_to_wide_null(text: &OsStr) -> Vec<u16> {
    let mut wide: Vec<u16> = text.encode_wide().collect();
    if wide.last() != Some(&0) {
        wide.push(0);
    }
    wide
}

/// Build a Windows environment block (`KEY=VALUE\0...\0\0`) in UTF-16.
///
/// Names are deduplicated case-insensitively (Windows semantics) and the block
/// is sorted by upper-cased name as `CreateProcessW` expects.
fn environment_block<I>(vars: I, overrides: &[(String, String)]) -> Vec<u16>
where
    I: IntoIterator<Item = (OsString, OsString)>,
{
    let key = |name: &OsStr| name.to_string_lossy().to_uppercase();
    let mut entries: Vec<(OsString, OsString)> = Vec::new();
    let mut positions: HashMap<String, usize> = HashMap::new();

    let mut insert = |name: OsString, value: OsString, entries: &mut Vec<(OsString, OsString)>| {
        if name.is_empty() || name.to_string_lossy().contains('=') {
            return;
        }
        match positions.get(&key(&name)).copied() {
            Some(index) => entries[index] = (name, value),
            None => {
                positions.insert(key(&name), entries.len());
                entries.push((name, value));
            }
        }
    };

    for (name, value) in vars {
        insert(name, value, &mut entries);
    }
    for (name, value) in overrides {
        insert(OsString::from(name), OsString::from(value), &mut entries);
    }

    entries.sort_by(|a, b| key(&a.0).cmp(&key(&b.0)));

    let mut block: Vec<u16> = Vec::new();
    for (name, value) in &entries {
        block.extend(name.encode_wide());
        block.push(u16::from(b'='));
        block.extend(value.encode_wide());
        block.push(0);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    block
}

fn environment_block_for_process(overrides: &[(String, String)]) -> Vec<u16> {
    environment_block(std::env::vars_os(), overrides)
}

fn create_pipe(what: &str) -> io::Result<(RawHandle, RawHandle)> {
    let mut read: HANDLE = std::ptr::null_mut();
    let mut write: HANDLE = std::ptr::null_mut();
    if unsafe { CreatePipe(&mut read, &mut write, std::ptr::null(), 0) } == 0 {
        return Err(win32_error(what));
    }
    Ok((RawHandle::from_owned(read), RawHandle::from_owned(write)))
}

// ---------------------------------------------------------------------------
// Process liveness.
// ---------------------------------------------------------------------------

/// Returns `true` while `pid` refers to a running process.
pub fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE, 0, pid) };
    if raw.is_null() {
        // Access denied means the process exists but is not inspectable.
        return unsafe { GetLastError() } == ERROR_ACCESS_DENIED;
    }
    let handle = RawHandle::from_owned(raw);
    let wait = unsafe { WaitForSingleObject(handle.get(), 0) };
    if wait == WAIT_OBJECT_0 {
        return false;
    }
    let mut code = 0u32;
    if unsafe { GetExitCodeProcess(handle.get(), &mut code) } == 0 {
        return false;
    }
    code == STILL_ACTIVE
}

// ---------------------------------------------------------------------------
// Process memory and runtime discovery.
// ---------------------------------------------------------------------------

/// Returns the current process's private committed bytes (`PrivateUsage`, falling
/// back to `WorkingSetSize` if `PrivateUsage` is zero).
pub fn current_process_private_bytes() -> Option<u64> {
    let mut counters = PROCESS_MEMORY_COUNTERS_EX {
        cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..Default::default()
    };
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) };
    if ok == 0 {
        return None;
    }
    let bytes = if counters.private_usage > 0 {
        counters.private_usage
    } else {
        counters.working_set_size
    };
    (bytes > 0).then_some(bytes as u64)
}

/// Locates `node.exe` across `PATH`, bundled/repo runtimes relative to the
/// executable/cwd, and standard Windows install paths.
pub fn find_node_binary() -> Option<PathBuf> {
    let mut anchors = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        anchors.push(parent.to_path_buf());
    }
    if let Ok(cwd) = std::env::current_dir() {
        anchors.push(cwd);
    }
    if let Some(manifest) = option_env!("CARGO_MANIFEST_DIR") {
        if let Some(repo_root) = crate::core::find_repo_root_from(manifest) {
            anchors.push(repo_root);
        }
        anchors.push(PathBuf::from(manifest));
    }
    find_node_in(
        std::env::var_os("PATH").as_deref(),
        std::env::var_os("LOCALAPPDATA").as_deref(),
        std::env::var_os("ProgramFiles").as_deref(),
        &anchors,
    )
}

fn find_node_in(
    path_env: Option<&OsStr>,
    local_app_data: Option<&OsStr>,
    program_files: Option<&OsStr>,
    anchors: &[PathBuf],
) -> Option<PathBuf> {
    if let Some(path) = path_env {
        for directory in std::env::split_paths(path) {
            if directory.as_os_str().is_empty() {
                continue;
            }
            for name in ["node.exe", "node"] {
                let candidate = directory.join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }

    for anchor in anchors {
        let mut cursor = Some(anchor.as_path());
        while let Some(directory) = cursor {
            for relative in [
                Path::new("runtime").join("node.exe"),
                Path::new("dist").join("AgentFleet-2.7.43").join("runtime").join("node.exe"),
                Path::new("node.exe").to_path_buf(),
            ] {
                let candidate = directory.join(relative);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
            if let Ok(entries) = std::fs::read_dir(directory.join("dist")) {
                let mut dist_dirs: Vec<PathBuf> = entries
                    .filter_map(|entry| entry.ok().map(|item| item.path()))
                    .filter(|path| {
                        path.is_dir()
                            && path
                                .file_name()
                                .and_then(|name| name.to_str())
                                .is_some_and(|name| name.starts_with("AgentFleet-"))
                    })
                    .collect();
                dist_dirs.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
                for dist_dir in dist_dirs {
                    let candidate = dist_dir.join("runtime").join("node.exe");
                    if candidate.is_file() {
                        return Some(candidate);
                    }
                }
            }
            cursor = directory.parent();
        }
    }

    let mut fallbacks = vec![
        PathBuf::from(r"C:\TOOL\agent-fleet-upgrade\dist\AgentFleet-2.7.43\runtime\node.exe"),
        PathBuf::from(r"C:\Program Files\nodejs\node.exe"),
    ];
    if let Some(pf) = program_files {
        fallbacks.push(PathBuf::from(pf).join("nodejs").join("node.exe"));
    }
    if let Some(lad) = local_app_data {
        fallbacks.push(PathBuf::from(lad).join("Programs").join("nodejs").join("node.exe"));
    }
    fallbacks.into_iter().find(|candidate| candidate.is_file())
}

// ---------------------------------------------------------------------------
// Job objects.
// ---------------------------------------------------------------------------

/// A Windows job object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` set: closing
/// the handle (including from `Drop` during unwinding) terminates every process
/// still assigned to it, grandchildren included.
pub struct JobGuard {
    handle: RawHandle,
}

impl JobGuard {
    pub fn new_kill_on_close() -> io::Result<Self> {
        let raw = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        let handle = RawHandle::new(raw, "CreateJobObjectW")?;

        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = unsafe {
            SetInformationJobObject(
                handle.get(),
                JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
                &info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION as *const c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok == 0 {
            return Err(win32_error("SetInformationJobObject"));
        }
        Ok(Self { handle })
    }

    /// Assign an existing process (opened by PID) to the job.
    pub fn assign_pid(&self, pid: u32) -> io::Result<()> {
        let raw = unsafe { OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid) };
        let process = RawHandle::new(raw, "OpenProcess(assign)")?;
        self.assign_handle(process.get())
    }

    fn assign_handle(&self, process: HANDLE) -> io::Result<()> {
        if unsafe { AssignProcessToJobObject(self.handle.get(), process) } == 0 {
            return Err(win32_error("AssignProcessToJobObject"));
        }
        Ok(())
    }

    /// Every PID that is currently a live member of the job.
    pub fn process_ids(&self) -> io::Result<Vec<u32>> {
        // `JOBOBJECT_BASIC_PROCESS_ID_LIST` is two DWORDs followed by ULONG_PTR
        // entries; backing the buffer with u64 keeps it 8-byte aligned.
        let mut capacity = 1usize;
        loop {
            let words = 1 + capacity;
            let mut buffer = vec![0u64; words];
            let mut returned = 0u32;
            let ok = unsafe {
                QueryInformationJobObject(
                    self.handle.get(),
                    JOB_OBJECT_BASIC_PROCESS_ID_LIST,
                    buffer.as_mut_ptr() as *mut c_void,
                    (words * std::mem::size_of::<u64>()) as u32,
                    &mut returned,
                )
            };
            if ok == 0 {
                let code = unsafe { GetLastError() };
                if code == ERROR_MORE_DATA {
                    let assigned = read_u32_at(&buffer, 0) as usize;
                    capacity = assigned.max(capacity + 1);
                    if capacity > 65_536 {
                        return Err(io::Error::other("job process list is unreasonably large"));
                    }
                    continue;
                }
                return Err(win32_error_code("QueryInformationJobObject", code));
            }

            let count = read_u32_at(&buffer, 4) as usize;
            let mut ids = Vec::with_capacity(count);
            for index in 0..count {
                // `ProcessIdList` starts immediately after the two DWORD header fields (byte 8).
                let raw = read_usize_at(&buffer, 8 + index * std::mem::size_of::<usize>());
                let pid = raw as u32;
                if pid != 0 {
                    ids.push(pid);
                }
            }
            return Ok(ids);
        }
    }

    pub fn terminate(&self, exit_code: u32) -> io::Result<()> {
        if unsafe { TerminateJobObject(self.handle.get(), exit_code) } == 0 {
            return Err(win32_error("TerminateJobObject"));
        }
        Ok(())
    }

    fn close(&mut self) {
        self.handle.close();
    }
}

impl Drop for JobGuard {
    fn drop(&mut self) {
        // Closing the last job handle triggers KILL_ON_JOB_CLOSE.
        self.handle.close();
    }
}

fn read_u32_at(buffer: &[u64], byte_offset: usize) -> u32 {
    let base = buffer.as_ptr() as *const u8;
    unsafe { std::ptr::read_unaligned(base.add(byte_offset) as *const u32) }
}

// Headless children use an explicit inheritance allowlist, unlike ConPTY.
#[repr(C)]
struct PipeSecurityAttributes {
    length: u32,
    descriptor: *mut c_void,
    inherit: BOOL,
}

const PROC_THREAD_ATTRIBUTE_HANDLE_LIST: usize = 0x0002_0002;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const HANDLE_FLAG_INHERIT: u32 = 1;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetHandleInformation(handle: HANDLE, mask: u32, flags: u32) -> BOOL;
    fn DuplicateHandle(source_process: HANDLE, source: HANDLE, target_process: HANDLE,
        target: *mut HANDLE, access: u32, inherit: BOOL, options: u32) -> BOOL;
}

/// A piped child owned by a kill-on-close job from its very first instruction.
pub struct JobPipedChild {
    pub pid: u32,
    pub job: JobGuard,
    pub stdin: Option<std::fs::File>,
    pub stdout: Option<std::fs::File>,
    pub stderr: Option<std::fs::File>,
    process_handle: RawHandle,
}

impl JobPipedChild {
    pub fn try_wait(&self) -> io::Result<Option<u32>> {
        match unsafe { WaitForSingleObject(self.process_handle.get(), 0) } {
            WAIT_TIMEOUT => Ok(None),
            WAIT_OBJECT_0 => {
                let mut code = 0;
                if unsafe { GetExitCodeProcess(self.process_handle.get(), &mut code) } == 0 {
                    return Err(win32_error("GetExitCodeProcess"));
                }
                Ok(Some(code))
            }
            _ => Err(win32_error("WaitForSingleObject")),
        }
    }

    pub fn wait(&self) -> io::Result<u32> {
        if unsafe { WaitForSingleObject(self.process_handle.get(), u32::MAX) } != WAIT_OBJECT_0 {
            return Err(win32_error("WaitForSingleObject"));
        }
        self.try_wait()?.ok_or_else(|| io::Error::other("child is still running"))
    }

    pub fn terminate(&self, code: u32) -> io::Result<()> { self.job.terminate(code) }

    /// The service can retain a handle for cancellation while the runner owns IO.
    pub fn duplicate_job(&self) -> io::Result<JobGuard> {
        let mut raw = std::ptr::null_mut();
        let current = unsafe { GetCurrentProcess() };
        if unsafe { DuplicateHandle(current, self.job.handle.get(), current, &mut raw, 0, 0, 2) } == 0 {
            return Err(win32_error("DuplicateHandle(job)"));
        }
        Ok(JobGuard { handle: RawHandle::from_owned(raw) })
    }
}

impl Drop for JobPipedChild {
    fn drop(&mut self) {
        // A service may still hold a duplicate job handle; completion still reaps helpers.
        let _ = self.job.terminate(1);
    }
}

fn inheritable_pipe(parent_reads: bool) -> io::Result<(RawHandle, RawHandle)> {
    let attributes = PipeSecurityAttributes {
        length: std::mem::size_of::<PipeSecurityAttributes>() as u32,
        descriptor: std::ptr::null_mut(), inherit: 1,
    };
    let (mut read, mut write) = (std::ptr::null_mut(), std::ptr::null_mut());
    if unsafe { CreatePipe(&mut read, &mut write, &attributes as *const _ as *const c_void, 0) } == 0 {
        return Err(win32_error("CreatePipe(headless)"));
    }
    let (read, write) = (RawHandle::from_owned(read), RawHandle::from_owned(write));
    let parent = if parent_reads { read.get() } else { write.get() };
    if unsafe { SetHandleInformation(parent, HANDLE_FLAG_INHERIT, 0) } == 0 {
        return Err(win32_error("SetHandleInformation"));
    }
    Ok((read, write))
}

/// stdin is returned to the caller so large input can be written concurrently
/// with output draining and watchdogs. Drop it after writing to deliver EOF.
pub fn spawn_piped_in_job(cmd: &str, args: &[String], cwd: &Path,
    env_overrides: &[(String, String)]) -> io::Result<JobPipedChild> {
    spawn_piped_command_line_in_job(&build_command_line(cmd, args), cwd, env_overrides)
}

/// Raw command line variant for cmd.exe /s /c (CRT escaping would corrupt it).
pub fn spawn_piped_command_line_in_job(command_line: &str, cwd: &Path,
    env_overrides: &[(String, String)]) -> io::Result<JobPipedChild> {
    spawn_piped_command_line_with_assign(command_line, cwd, env_overrides,
        |job, process| job.assign_handle(process))
}

fn spawn_piped_command_line_with_assign(command_line: &str, cwd: &Path,
    env_overrides: &[(String, String)],
    assign: impl FnOnce(&JobGuard, HANDLE) -> io::Result<()>) -> io::Result<JobPipedChild> {
    use std::os::windows::io::FromRawHandle;
    if command_line.contains('\0') || command_line.encode_utf16().count() > 30_000 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput,
            "Brief quá dài cho dòng lệnh (giới hạn ~32k ký tự trên Windows), hoặc chứa NUL"));
    }
    let job = JobGuard::new_kill_on_close()?;
    let (input_read, input_write) = inheritable_pipe(false)?;
    let (output_read, output_write) = inheritable_pipe(true)?;
    let (error_read, error_write) = inheritable_pipe(true)?;
    let handles = [input_read.get(), output_write.get(), error_write.get()];
    let mut size = 0;
    unsafe { InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size); }
    if size == 0 { return Err(win32_error("InitializeProcThreadAttributeList(size)")); }
    let mut storage = vec![0usize; size / std::mem::size_of::<usize>() + 2];
    let pointer = storage.as_mut_ptr() as *mut c_void;
    if unsafe { InitializeProcThreadAttributeList(pointer, 1, 0, &mut size) } == 0 {
        return Err(win32_error("InitializeProcThreadAttributeList"));
    }
    let _guard = AttrListGuard { pointer };
    if unsafe { UpdateProcThreadAttribute(pointer, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
        handles.as_ptr() as *const c_void, std::mem::size_of_val(&handles),
        std::ptr::null_mut(), std::ptr::null_mut()) } == 0 {
        return Err(win32_error("UpdateProcThreadAttribute(HANDLE_LIST)"));
    }
    let mut startup = STARTUPINFOEXW::default();
    startup.startup_info.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    startup.startup_info.dw_flags = STARTF_USESTDHANDLES;
    startup.startup_info.h_std_input = handles[0];
    startup.startup_info.h_std_output = handles[1];
    startup.startup_info.h_std_error = handles[2];
    startup.attribute_list = pointer;
    let mut line = to_wide_null(command_line);
    let directory = os_to_wide_null(cwd.as_os_str());
    let environment = environment_block_for_process(env_overrides);
    let mut info = PROCESS_INFORMATION::default();
    if unsafe { CreateProcessW(std::ptr::null(), line.as_mut_ptr(), std::ptr::null(),
        std::ptr::null(), 1, EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT
        | CREATE_SUSPENDED | CREATE_NO_WINDOW, environment.as_ptr() as *const c_void,
        directory.as_ptr(), &startup as *const _ as *const STARTUPINFOW, &mut info) } == 0 {
        return Err(win32_error("CreateProcessW(headless)"));
    }
    let process = RawHandle::from_owned(info.h_process);
    let thread = RawHandle::from_owned(info.h_thread);
    if let Err(error) = assign(&job, process.get()) {
        unsafe { TerminateProcess(process.get(), 1); }
        return Err(error);
    }
    if unsafe { ResumeThread(thread.get()) } == u32::MAX {
        let error = win32_error("ResumeThread");
        unsafe { TerminateProcess(process.get(), 1); }
        return Err(error);
    }
    // Transfer just the parent pipe ends to File; child ends close on return.
    let into_file = |handle: RawHandle| {
        let raw = handle.handle.swap(std::ptr::null_mut(), Ordering::SeqCst);
        unsafe { std::fs::File::from_raw_handle(raw) }
    };
    Ok(JobPipedChild { pid: info.process_id, job,
        stdin: Some(into_file(input_write)), stdout: Some(into_file(output_read)),
        stderr: Some(into_file(error_read)), process_handle: process })
}

fn read_usize_at(buffer: &[u64], byte_offset: usize) -> usize {
    let base = buffer.as_ptr() as *const u8;
    unsafe { std::ptr::read_unaligned(base.add(byte_offset) as *const usize) }
}

// ---------------------------------------------------------------------------
// PTY configuration and owned process.
// ---------------------------------------------------------------------------

pub struct PtyConfig<'a> {
    pub cmd: &'a str,
    pub args: &'a [String],
    pub cwd: Option<&'a Path>,
    pub cols: i16,
    pub rows: i16,
    pub env_overrides: &'a [(String, String)],
}

impl<'a> PtyConfig<'a> {
    pub fn new(cmd: &'a str) -> Self {
        Self { cmd, args: &[], cwd: None, cols: 80, rows: 24, env_overrides: &[] }
    }
}

/// Delete the attribute list on every exit path.
struct AttrListGuard {
    pointer: *mut c_void,
}

impl Drop for AttrListGuard {
    fn drop(&mut self) {
        if !self.pointer.is_null() {
            unsafe { DeleteProcThreadAttributeList(self.pointer) };
        }
    }
}

/// A spawned ConPTY process tree. Dropping the value kills the tree.
pub struct OwnedPty {
    pid: u32,
    job: JobGuard,
    console: PseudoConsole,
    input: RawHandle,
    process: RawHandle,
    output: Option<mpsc::Receiver<Vec<u8>>>,
    reader_done: Arc<AtomicBool>,
    last_size: Mutex<(i16, i16)>,
    closed: bool,
}

impl OwnedPty {
    pub fn spawn(config: PtyConfig<'_>) -> io::Result<Self> {
        if config.cmd.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "pty command is empty"));
        }
        let cols = config.cols.max(1);
        let rows = config.rows.max(1);

        // Create the job first: if anything below fails, dropping it cleans up.
        let job = JobGuard::new_kill_on_close()?;

        let (input_read, input_write) = create_pipe("CreatePipe(stdin)")?;
        let (output_read, output_write) = create_pipe("CreatePipe(stdout)")?;

        let mut console_raw: HPCON = std::ptr::null_mut();
        let result = unsafe {
            CreatePseudoConsole(
                COORD { x: cols, y: rows },
                input_read.get(),
                output_write.get(),
                0,
                &mut console_raw,
            )
        };
        if result != S_OK {
            return Err(hresult_error("CreatePseudoConsole", result));
        }
        let console = PseudoConsole::new(console_raw);

        // The pseudoconsole took its own references; the parent must not keep
        // these ends open or the pipes never reach EOF.
        drop(input_read);
        drop(output_write);

        let command_line = build_command_line(config.cmd, config.args);
        let mut command_line_wide = to_wide_null(&command_line);
        let cwd_wide = config.cwd.map(|path| os_to_wide_null(path.as_os_str()));
        let cwd_pointer = cwd_wide.as_ref().map_or(std::ptr::null(), |wide| wide.as_ptr());
        let environment = environment_block_for_process(config.env_overrides);

        // PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE attribute list.
        let mut attribute_size = 0usize;
        unsafe {
            InitializeProcThreadAttributeList(
                std::ptr::null_mut(),
                1,
                0,
                &mut attribute_size,
            );
        }
        if attribute_size == 0 {
            return Err(win32_error("InitializeProcThreadAttributeList(size)"));
        }
        let mut attribute_storage =
            vec![0usize; attribute_size / std::mem::size_of::<usize>() + 2];
        let attribute_pointer = attribute_storage.as_mut_ptr() as *mut c_void;
        if unsafe {
            InitializeProcThreadAttributeList(attribute_pointer, 1, 0, &mut attribute_size)
        } == 0
        {
            return Err(win32_error("InitializeProcThreadAttributeList"));
        }
        let _attribute_guard = AttrListGuard { pointer: attribute_pointer };

        let console_value = console.raw();
        if unsafe {
            UpdateProcThreadAttribute(
                attribute_pointer,
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
                console_value as *const c_void,
                std::mem::size_of::<HPCON>(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        } == 0
        {
            return Err(win32_error("UpdateProcThreadAttribute"));
        }

        let mut startup: STARTUPINFOEXW = STARTUPINFOEXW::default();
        startup.startup_info.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
        // Override inherited pipe handles from redirected parents so ConPTY binds the child's stdio.
        startup.startup_info.dw_flags = STARTF_USESTDHANDLES;
        startup.attribute_list = attribute_pointer;

        let mut process_info = PROCESS_INFORMATION::default();
        let flags =
            EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | CREATE_SUSPENDED;
        let created = unsafe {
            CreateProcessW(
                std::ptr::null(),
                command_line_wide.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                flags,
                environment.as_ptr() as *const c_void,
                cwd_pointer,
                &startup as *const STARTUPINFOEXW as *const STARTUPINFOW,
                &mut process_info,
            )
        };
        if created == 0 {
            return Err(win32_error("CreateProcessW"));
        }

        let process = RawHandle::from_owned(process_info.h_process);
        let thread = RawHandle::from_owned(process_info.h_thread);

        // Assign before resuming: a suspended child cannot fork an orphan that
        // escapes the job before `AssignProcessToJobObject` runs.
        if let Err(err) = job.assign_handle(process.get()) {
            unsafe { TerminateProcess(process.get(), 1) };
            return Err(err);
        }

        let resumed = unsafe { ResumeThread(thread.get()) };
        if resumed == u32::MAX {
            let err = win32_error("ResumeThread");
            unsafe { TerminateProcess(process.get(), 1) };
            return Err(err);
        }
        drop(thread);

        let pid = unsafe { GetProcessId(process.get()) };
        let pid = if pid == 0 { process_info.process_id } else { pid };

        // Drain the output pipe on a background thread. It must never block on
        // the receiver so `ClosePseudoConsole` cannot deadlock on a full pipe.
        let (sender, receiver) = mpsc::channel();
        let reader_done = Arc::new(AtomicBool::new(false));
        let done_flag = Arc::clone(&reader_done);
        let mut reader_handle = output_read;
        std::thread::Builder::new()
            .name("fleet-pty-reader".into())
            .spawn(move || {
                let mut buffer = vec![0u8; 8192];
                loop {
                    let mut read = 0u32;
                    let ok = unsafe {
                        ReadFile(
                            reader_handle.get(),
                            buffer.as_mut_ptr(),
                            buffer.len() as u32,
                            &mut read,
                            std::ptr::null_mut(),
                        )
                    };
                    if ok == 0 || read == 0 {
                        break;
                    }
                    // A dropped receiver must not stop the drain.
                    let _ = sender.send(buffer[..read as usize].to_vec());
                }
                done_flag.store(true, Ordering::SeqCst);
                reader_handle.close();
            })?;

        Ok(Self {
            pid,
            job,
            console,
            input: input_write,
            process,
            output: Some(receiver),
            reader_done,
            last_size: Mutex::new((cols, rows)),
            closed: false,
        })
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn job_pids(&self) -> io::Result<Vec<u32>> {
        self.job.process_ids()
    }

    pub fn take_output_rx(&mut self) -> Option<mpsc::Receiver<Vec<u8>>> {
        self.output.take()
    }

    pub fn write_all(&self, data: &[u8]) -> io::Result<()> {
        let handle = self.input.get();
        if handle.is_null() {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "pty input is closed"));
        }
        let mut offset = 0usize;
        while offset < data.len() {
            let mut written = 0u32;
            let ok = unsafe {
                WriteFile(
                    handle,
                    data[offset..].as_ptr(),
                    (data.len() - offset) as u32,
                    &mut written,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                return Err(win32_error("WriteFile(pty input)"));
            }
            if written == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "WriteFile(pty input) wrote 0 bytes",
                ));
            }
            offset += written as usize;
        }
        Ok(())
    }

    /// Resize the pseudoconsole. Invalid sizes and repeated sizes are no-ops.
    pub fn resize(&self, cols: i16, rows: i16) -> io::Result<()> {
        if cols <= 0 || rows <= 0 {
            return Ok(());
        }
        let mut last = self
            .last_size
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if *last == (cols, rows) {
            return Ok(());
        }
        let handle = self.console.raw();
        if handle.is_null() {
            return Err(io::Error::other("pty console is closed"));
        }
        let result = unsafe { ResizePseudoConsole(handle, COORD { x: cols, y: rows }) };
        if result != S_OK {
            return Err(hresult_error("ResizePseudoConsole", result));
        }
        *last = (cols, rows);
        Ok(())
    }

    pub fn try_wait(&self) -> io::Result<Option<u32>> {
        let handle = self.process.get();
        if handle.is_null() {
            return Err(io::Error::other("pty has been shut down"));
        }
        let mut code = 0u32;
        if unsafe { GetExitCodeProcess(handle, &mut code) } == 0 {
            return Err(win32_error("GetExitCodeProcess"));
        }
        if code == STILL_ACTIVE { Ok(None) } else { Ok(Some(code)) }
    }

    /// Close stdin, kill the job, then close the pseudoconsole while the reader
    /// thread is still draining. Idempotent; never blocks on a full pipe.
    pub fn shutdown(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;

        // 1. EOF for the child's stdin.
        self.input.close();
        // 2. Terminate the whole tree, then release the job handle.
        let _ = self.job.terminate(0);
        self.job.close();
        // 3. Tear down the pseudoconsole. The reader thread keeps draining so
        //    this call cannot deadlock on a full output pipe.
        self.console.close();
        // 4. Let the reader observe EOF and close its own handle.
        let deadline = Instant::now() + Duration::from_millis(300);
        while !self.reader_done.load(Ordering::SeqCst) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        // 5. Remaining handles.
        self.process.close();
    }
}

impl Drop for OwnedPty {
    fn drop(&mut self) {
        self.shutdown();
    }
}

// ---------------------------------------------------------------------------
// Local ConPTY smoke and shared helpers.
// ---------------------------------------------------------------------------

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

static TEMP_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_dir_name(label: &str) -> String {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    let seq = TEMP_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{label} {}-{stamp}-{seq}", std::process::id())
}

fn create_unique_temp_dir(label: &str) -> io::Result<(PathBuf, TempDirGuard)> {
    let leaf = unique_dir_name(label);
    let mut bases = vec![std::env::temp_dir()];
    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        bases.push(parent.to_path_buf());
    }
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        bases.push(PathBuf::from(profile).join("AppData").join("LocalLow").join("AgentFleetTemp"));
    }
    if let Ok(cwd) = std::env::current_dir() {
        bases.push(cwd.join(".tmp"));
    }

    let mut last_err = None;
    for base in bases {
        let candidate = base.join(&leaf);
        match std::fs::create_dir_all(&candidate) {
            Ok(()) => return Ok((candidate.clone(), TempDirGuard(candidate))),
            Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
                last_err = Some(err);
            }
            Err(err) => return Err(err),
        }
    }
    Err(last_err.unwrap_or_else(|| io::Error::new(io::ErrorKind::PermissionDenied, "no writable temp directory")))
}

fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\x1b' {
            out.push(ch);
            continue;
        }
        match chars.peek().copied() {
            Some('[') => {
                chars.next();
                for next in chars.by_ref() {
                    if ('\x40'..='\x7e').contains(&next) {
                        break;
                    }
                }
            }
            Some(']') => {
                chars.next();
                while let Some(next) = chars.next() {
                    if next == '\x07' {
                        break;
                    }
                    if next == '\x1b' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            Some(_) => {
                chars.next();
            }
            None => {}
        }
    }
    out
}

fn parse_pid(text: &str, prefix: &str) -> Option<u32> {
    // Strip ConPTY VT sequences (such as `\x1b[H` right before `CHILD_PID=`)
    // so only real identifier prefixes like `GRAND` in `GRANDCHILD_PID=` remain.
    let clean = strip_ansi(text);
    let mut from = 0usize;
    while let Some(found) = clean[from..].find(prefix) {
        let start = from + found;
        let before = clean[..start].chars().next_back();
        if !matches!(before, Some(character) if character.is_ascii_alphanumeric() || character == '_')
        {
            let digits: String = clean[start + prefix.len()..]
                .chars()
                .take_while(|character| character.is_ascii_digit())
                .collect();
            return digits.parse().ok();
        }
        from = start + prefix.len();
    }
    None
}

fn read_until(
    receiver: &mpsc::Receiver<Vec<u8>>,
    needle: &str,
    timeout: Duration,
) -> String {
    let deadline = Instant::now() + timeout;
    let mut raw = Vec::new();
    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let slice = remaining.min(Duration::from_millis(100));
        match receiver.recv_timeout(slice) {
            Ok(chunk) => {
                raw.extend_from_slice(&chunk);
                // Decode the accumulated buffer so multi-byte UTF-8 sequences split across reads stay intact.
                let text = String::from_utf8_lossy(&raw);
                if strip_ansi(&text).contains(needle) {
                    return text.into_owned();
                }
            }
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    String::from_utf8_lossy(&raw).into_owned()
}

fn wait_until(timeout: Duration, mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if done() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

const LOCAL_PTY_SMOKE_SCRIPT: &str = r#"import { spawn } from 'node:child_process';

const grandchild = spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000);'], {
  stdio: ['ignore', 'ignore', 'ignore'],
  windowsHide: true,
});
const grandchildPid = Number.isInteger(grandchild.pid) ? grandchild.pid : 0;

process.stdout.write(`CHILD_PID=${process.pid}\r\n`);
process.stdout.write(`GRANDCHILD_PID=${grandchildPid}\r\n`);
process.stdout.write('\x1b[32mTiếng Việt\x1b[0m\r\n');
process.stdout.write('PTY_READY\r\n');

process.stdin.setEncoding('utf8');
let buffer = '';
process.stdin.on('data', (chunk) => {
  buffer += chunk;
  const lines = buffer.split(/\r\n|\r|\n/);
  buffer = lines.pop() ?? '';
  for (const line of lines) {
    const trimmed = line.replace(/[\x00-\x1f]/g, '').trim();
    if (!trimmed) continue;
    process.stdout.write(`PTY_ECHO:${trimmed}\r\n`);
  }
});

const keepAlive = setInterval(() => {}, 1000);
const stop = () => {
  clearInterval(keepAlive);
  try { grandchild.kill(); } catch { /* already gone */ }
  process.exit(0);
};
process.on('SIGTERM', stop);
process.on('SIGINT', stop);
process.on('SIGHUP', stop);
"#;

/// Runs an end-to-end ConPTY + Job Object smoke test using a self-contained Node
/// fixture inside a temporary workspace containing spaces and Vietnamese text.
pub fn run_local_pty_smoke() -> io::Result<String> {
    let node = find_node_binary().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "node.exe not found on PATH, bundled runtime, or standard Windows paths",
        )
    })?;

    let (workspace, _cleanup) = create_unique_temp_dir("agent fleet local pty smoke tiếng Việt")?;

    let fixture = workspace.join("local-pty-smoke.mjs");
    std::fs::write(&fixture, LOCAL_PTY_SMOKE_SCRIPT)?;

    let node_text = node.to_string_lossy().into_owned();
    let args = vec![fixture.to_string_lossy().into_owned()];
    let mut pty = OwnedPty::spawn(PtyConfig {
        cmd: &node_text,
        args: &args,
        cwd: Some(&workspace),
        cols: 80,
        rows: 24,
        env_overrides: &[],
    })?;
    let receiver = pty
        .take_output_rx()
        .ok_or_else(|| io::Error::other("missing ConPTY output receiver"))?;

    let banner = read_until(&receiver, "PTY_READY", Duration::from_secs(20));
    let clean_banner = strip_ansi(&banner);
    if !clean_banner.contains("PTY_READY") {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            format!("local pty fixture never became ready; output={banner:?}"),
        ));
    }
    if !banner.contains('\x1b') || !clean_banner.contains("Tiếng Việt") {
        return Err(io::Error::other(format!(
            "local pty fixture missing ANSI escape or UTF-8 Vietnamese output; output={banner:?}"
        )));
    }

    let child_pid = parse_pid(&banner, "CHILD_PID=")
        .ok_or_else(|| io::Error::other(format!("missing CHILD_PID in {banner:?}")))?;
    let grandchild_pid = parse_pid(&banner, "GRANDCHILD_PID=")
        .ok_or_else(|| io::Error::other(format!("missing GRANDCHILD_PID in {banner:?}")))?;
    if child_pid != pty.pid() || grandchild_pid == 0 {
        return Err(io::Error::other(format!(
            "unexpected PIDs child={child_pid} (expected {}) grandchild={grandchild_pid}",
            pty.pid()
        )));
    }

    pty.write_all(b"ping-local\r\n")?;
    let echoed = read_until(&receiver, "PTY_ECHO:ping-local", Duration::from_secs(10));
    if !strip_ansi(&echoed).contains("PTY_ECHO:ping-local") {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            format!("stdin echo failed; output={echoed:?}"),
        ));
    }

    pty.resize(100, 30)?;

    let job_pids = pty.job_pids()?;
    if !job_pids.contains(&child_pid) || !job_pids.contains(&grandchild_pid) {
        return Err(io::Error::other(format!(
            "job_pids {job_pids:?} missing child={child_pid} or grandchild={grandchild_pid}"
        )));
    }
    if !is_pid_alive(child_pid) || !is_pid_alive(grandchild_pid) {
        return Err(io::Error::other(format!(
            "expected child={child_pid} and grandchild={grandchild_pid} alive before drop"
        )));
    }

    drop(pty);
    drop(receiver);

    let killed = wait_until(Duration::from_secs(5), || {
        !is_pid_alive(child_pid) && !is_pid_alive(grandchild_pid)
    });
    if !killed {
        return Err(io::Error::other(format!(
            "processes survived OwnedPty drop: child_alive={}, grandchild_alive={}",
            is_pid_alive(child_pid),
            is_pid_alive(grandchild_pid)
        )));
    }

    Ok("LOCAL CONPTY SMOKE OK: child+grandchild killed, UTF-8/ANSI/resize verified".to_string())
}

// ---------------------------------------------------------------------------
// Tests.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    #[test]
    fn piped_child_inherits_only_the_three_stdio_handles() {
        #[repr(C)]
        #[derive(Default)]
        struct FileTime {
            low: u32,
            high: u32,
        }
        #[repr(C)]
        #[derive(Default)]
        struct ByHandleFileInformation {
            file_attributes: u32,
            creation_time: FileTime,
            last_access_time: FileTime,
            last_write_time: FileTime,
            volume_serial_number: u32,
            file_size_high: u32,
            file_size_low: u32,
            number_of_links: u32,
            file_index_high: u32,
            file_index_low: u32,
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn CreateFileW(
                name: *const u16,
                access: u32,
                share: u32,
                security: *const std::ffi::c_void,
                creation: u32,
                flags: u32,
                template: super::HANDLE,
            ) -> super::HANDLE;
            fn GetFileInformationByHandle(
                file: super::HANDLE,
                info: *mut ByHandleFileInformation,
            ) -> super::BOOL;
        }
        let node = super::find_node_binary().unwrap();
        let (cwd, _cleanup) = super::create_unique_temp_dir("piped inherit check").unwrap();
        let sentinel_path = cwd.join("sentinel.txt");
        let wide_path = super::os_to_wide_null(sentinel_path.as_os_str());
        let security = super::PipeSecurityAttributes {
            length: std::mem::size_of::<super::PipeSecurityAttributes>() as u32,
            descriptor: std::ptr::null_mut(),
            inherit: 1,
        };
        let raw_extra = unsafe {
            CreateFileW(
                wide_path.as_ptr(),
                0xC000_0000, // GENERIC_READ | GENERIC_WRITE
                7,           // FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE
                &security as *const _ as *const std::ffi::c_void,
                2,    // CREATE_ALWAYS
                0x80, // FILE_ATTRIBUTE_NORMAL
                std::ptr::null_mut(),
            )
        };
        assert_ne!(
            raw_extra,
            -1isize as super::HANDLE,
            "CreateFileW failed: {:?}",
            super::win32_error("CreateFileW")
        );
        let extra_file = super::RawHandle::from_owned(raw_extra);
        let mut expected_info = ByHandleFileInformation::default();
        assert_ne!(
            unsafe { GetFileInformationByHandle(extra_file.get(), &mut expected_info) },
            0
        );
        let child = super::spawn_piped_in_job(
            &node.to_string_lossy(),
            &["-e".into(), "setInterval(()=>{},1000)".into()],
            &cwd,
            &[],
        )
        .unwrap();
        // Inspect the spawned child's own handle table directly so concurrent
        // tests using std::process::Command cannot keep unrelated inheritable handles open.
        let mut dup_raw = std::ptr::null_mut();
        let dup_ok = unsafe {
            super::DuplicateHandle(
                child.process_handle.get(),
                extra_file.get(),
                super::GetCurrentProcess(),
                &mut dup_raw,
                0,
                0,
                2,
            )
        };
        if dup_ok != 0 {
            let dup = super::RawHandle::from_owned(dup_raw);
            let mut child_info = ByHandleFileInformation::default();
            if unsafe { GetFileInformationByHandle(dup.get(), &mut child_info) } != 0 {
                assert_ne!(
                    (
                        child_info.volume_serial_number,
                        child_info.file_index_high,
                        child_info.file_index_low
                    ),
                    (
                        expected_info.volume_serial_number,
                        expected_info.file_index_high,
                        expected_info.file_index_low
                    ),
                    "child inherited an unrelated inheritable file handle"
                );
            }
        }
        drop(child);
        drop(extra_file);
    }

    #[test]
    fn piped_child_roundtrips_unicode_and_is_owned_before_running() {
        use std::io::{Read, Write};
        let node = super::find_node_binary().expect("node.exe");
        let (cwd, _cleanup) = super::create_unique_temp_dir("piped child tiếng Việt").unwrap();
        let mut child = super::spawn_piped_in_job(&node.to_string_lossy(), &[
            "-e".into(), "process.stdin.setEncoding('utf8');let s='';process.stdin.on('data',v=>s+=v);process.stdin.on('end',()=>{process.stdout.write(s);process.stderr.write(process.env.FLEET_PIPE_TEST);});".into()
        ], &cwd, &[("FLEET_PIPE_TEST".into(), "stderr ✓".into())]).unwrap();
        assert!(child.job.process_ids().unwrap().contains(&child.pid));
        child.stdin.take().unwrap().write_all("Sửa \"lỗi\" — ✓".as_bytes()).unwrap();
        let mut stdout = String::new();
        child.stdout.take().unwrap().read_to_string(&mut stdout).unwrap();
        let mut stderr = String::new();
        child.stderr.take().unwrap().read_to_string(&mut stderr).unwrap();
        assert_eq!(child.wait().unwrap(), 0);
        assert_eq!(stdout, "Sửa \"lỗi\" — ✓");
        assert_eq!(stderr, "stderr ✓");
    }

    #[test]
    fn piped_assign_failure_never_executes_child() {
        let node = super::find_node_binary().unwrap();
        let (cwd, _cleanup) = super::create_unique_temp_dir("piped assign denied").unwrap();
        let marker = cwd.join("must-not-run.txt");
        let mut pid = 0;
        let result = super::spawn_piped_command_line_with_assign(
            &super::build_command_line(&node.to_string_lossy(), &[
                "-e".into(), "require('fs').writeFileSync('must-not-run.txt','ran')".into()]),
            &cwd, &[], |_, process| {
                pid = unsafe { super::GetProcessId(process) };
                Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "injected assign failure"))
            });
        assert!(result.is_err());
        assert!(pid > 0);
        super::wait_until(std::time::Duration::from_secs(3), || !super::is_pid_alive(pid));
        assert!(!super::is_pid_alive(pid));
        assert!(!marker.exists(), "suspended child executed outside ownership");
    }

    #[test]
    fn piped_drop_kills_detached_descendants_with_duplicate_job_retained() {
        use std::io::{BufRead, BufReader};
        let node = super::find_node_binary().unwrap();
        let cwd = std::env::current_dir().unwrap();
        let mut child = super::spawn_piped_in_job(&node.to_string_lossy(), &[
            "-e".into(), "const c=require('child_process').spawn(process.execPath,['-e','setInterval(()=>{},1000)'],{detached:true,stdio:'ignore'});console.log(c.pid);setInterval(()=>{},1000)".into()
        ], &cwd, &[]).unwrap();
        let retained = child.duplicate_job().unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
        let descendant: u32 = line.trim().parse().unwrap();
        let root = child.pid;
        assert!(retained.process_ids().unwrap().contains(&descendant));
        drop(child);
        super::wait_until(std::time::Duration::from_secs(3), || !super::is_pid_alive(root) && !super::is_pid_alive(descendant));
        assert!(!super::is_pid_alive(root) && !super::is_pid_alive(descendant));
        drop(retained);
    }
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;

    #[test]
    fn struct_layouts_match_win64() {
        assert_eq!(std::mem::size_of::<COORD>(), 4);
        assert_eq!(std::mem::size_of::<STARTUPINFOW>(), 104);
        assert_eq!(std::mem::size_of::<STARTUPINFOEXW>(), 112);
        assert_eq!(std::mem::size_of::<PROCESS_INFORMATION>(), 24);
        assert_eq!(std::mem::size_of::<JOBOBJECT_BASIC_LIMIT_INFORMATION>(), 64);
        assert_eq!(std::mem::size_of::<IO_COUNTERS>(), 48);
        assert_eq!(std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>(), 144);
        assert_eq!(std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>(), 80);
        assert_eq!(std::mem::align_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>(), 8);
        assert_eq!(std::mem::align_of::<STARTUPINFOEXW>(), 8);
        assert_eq!(std::mem::align_of::<PROCESS_MEMORY_COUNTERS_EX>(), 8);
    }

    #[test]
    fn win32_cmd_quoting_handles_spaces_quotes_vietnamese() {
        assert_eq!(quote_arg("node"), "node");
        assert_eq!(quote_arg(r"C:\Windows\System32\cmd.exe"), r"C:\Windows\System32\cmd.exe");
        assert_eq!(
            quote_arg(r"C:\Program Files\nodejs\node.exe"),
            r#""C:\Program Files\nodejs\node.exe""#
        );
        assert_eq!(
            quote_arg(r"H:\Dự án\agent fleet\pty-tree.mjs"),
            "\"H:\\Dự án\\agent fleet\\pty-tree.mjs\""
        );
        assert_eq!(quote_arg(r#"a"b"#), "\"a\\\"b\"");
        assert_eq!(quote_arg(r"C:\path with space\"), "\"C:\\path with space\\\\\"");
        assert_eq!(quote_arg(""), "\"\"");
        // Backslashes not followed by '"' stay literal in CommandLineToArgvW.
        assert_eq!(quote_arg("a\\\\b c"), "\"a\\\\b c\"");

        let line = build_command_line(
            r"C:\Program Files\node.exe",
            &[
                r"H:\Dự án\agent fleet\pty-tree.mjs".to_string(),
                "--label".to_string(),
                "tiếng việt".to_string(),
                String::new(),
            ],
        );
        assert_eq!(
            line,
            r#""C:\Program Files\node.exe" "H:\Dự án\agent fleet\pty-tree.mjs" --label "tiếng việt" """#
        );

        let wide = to_wide_null("Tiếng Việt");
        assert_eq!(wide.last(), Some(&0));
        assert_eq!(
            String::from_utf16_lossy(&wide[..wide.len() - 1]),
            "Tiếng Việt"
        );

        let vars = vec![
            (OsString::from("Path"), OsString::from(r"C:\Windows")),
            (OsString::from("FLEET_PTY"), OsString::from("0")),
            (OsString::from("FLEET_VIET"), OsString::from("Tiếng Việt")),
            (OsString::from("FLEET_PTY"), OsString::from("dup-ignored")),
        ];
        let overrides = vec![
            ("PATH".to_string(), r"C:\Custom Folder\bin".to_string()),
            ("FLEET_PTY_NEW".to_string(), "1".to_string()),
        ];
        let block = environment_block(vars, &overrides);
        assert_eq!(decode_block(&block), vec![
            "FLEET_PTY=dup-ignored".to_string(),
            "FLEET_PTY_NEW=1".to_string(),
            "FLEET_VIET=Tiếng Việt".to_string(),
            "PATH=C:\\Custom Folder\\bin".to_string(),
        ]);
        assert_eq!(&block[block.len() - 2..], &[0u16, 0]);

        let empty = environment_block(std::iter::empty(), &[]);
        assert_eq!(empty, vec![0, 0]);
    }

    #[test]
    fn pid_liveness_probe_matches_self() {
        assert!(is_pid_alive(std::process::id()));
        assert!(!is_pid_alive(0));
        assert!(!is_pid_alive(0xFFFF_FFF0));
    }

    #[test]
    fn node_discovery_and_process_memory_probe_work() {
        let node = find_node_binary().expect("node.exe must be discoverable");
        assert!(node.is_file(), "discovered node path {} does not exist", node.display());

        let (fake_root, _cleanup) =
            create_unique_temp_dir("agent fleet node discovery").expect("create fake root");
        let runtime_dir = fake_root.join("dist").join("AgentFleet-2.7.43").join("runtime");
        std::fs::create_dir_all(&runtime_dir).expect("create fake runtime dir");
        let fake_node = runtime_dir.join("node.exe");
        std::fs::write(&fake_node, b"stub").expect("write stub node.exe");

        let from_anchor = find_node_in(Some(OsStr::new("")), None, None, &[fake_root.clone()]);
        assert_eq!(from_anchor.as_deref(), Some(fake_node.as_path()));

        let lad_root = fake_root.join("lad");
        let lad_node = lad_root.join("Programs").join("nodejs").join("node.exe");
        std::fs::create_dir_all(lad_node.parent().expect("lad parent")).expect("create lad dir");
        std::fs::write(&lad_node, b"stub").expect("write lad stub");
        let from_lad = find_node_in(
            Some(OsStr::new("")),
            Some(lad_root.as_os_str()),
            None,
            &[],
        );
        assert!(from_lad.is_some());

        let bytes = current_process_private_bytes().expect("current_process_private_bytes");
        assert!(bytes > 0);
    }

    #[test]
    fn job_guard_assign_terminate_and_drop() {
        let node = find_node().expect("node.exe must be discoverable");
        let job = JobGuard::new_kill_on_close().expect("create job object");

        let mut child = std::process::Command::new(&node)
            .args(["-e", "setInterval(() => {}, 1000)"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn node");
        let child_pid = child.id();

        job.assign_pid(child_pid).expect("assign pid to job");
        assert!(
            job.process_ids().expect("process ids").contains(&child_pid),
            "job did not list the assigned process"
        );
        assert!(is_pid_alive(child_pid));

        job.terminate(7).expect("terminate job");
        wait_until(Duration::from_secs(10), || !is_pid_alive(child_pid));
        assert!(!is_pid_alive(child_pid), "terminate left the child alive");
        assert!(child.wait().is_ok());
        drop(job);
    }

    #[test]
    fn job_object_kills_grandchild_and_survives_drop() {
        let node = find_node().expect("node.exe must be discoverable");
        let fixture = fixture_path().expect("test/fixtures/renew/pty-tree.mjs must exist");

        let (workspace, _cleanup) =
            create_unique_temp_dir("agent fleet pty thử nghiệm").expect("create temp workspace");

        let node_text = node.to_string_lossy().into_owned();
        let args = vec![fixture.to_string_lossy().into_owned()];
        let overrides = vec![("FLEET_PTY_FIXTURE".to_string(), "pty-tree".to_string())];
        let mut pty = OwnedPty::spawn(PtyConfig {
            cmd: &node_text,
            args: &args,
            cwd: Some(&workspace),
            cols: 80,
            rows: 24,
            env_overrides: &overrides,
        })
        .expect("spawn node inside ConPTY");
        let receiver = pty.take_output_rx().expect("output receiver");

        let banner = read_until(&receiver, "PTY_READY", Duration::from_secs(20));
        assert!(
            banner.contains("PTY_READY"),
            "fixture never became ready, output was {banner:?}"
        );
        let child_pid = parse_pid(&banner, "CHILD_PID=").expect("CHILD_PID line");
        let grandchild_pid =
            parse_pid(&banner, "GRANDCHILD_PID=").expect("GRANDCHILD_PID line");
        assert_eq!(child_pid, pty.pid(), "fixture reported a different child pid");
        assert_ne!(grandchild_pid, 0, "fixture failed to spawn its grandchild");

        pty.write_all(b"ping-p1\r\n").expect("write to pty");
        let echoed = read_until(&receiver, "PTY_ECHO:ping-p1", Duration::from_secs(10));
        assert!(
            strip_ansi(&echoed).contains("PTY_ECHO:ping-p1"),
            "stdin round trip failed, output was {echoed:?}"
        );

        pty.resize(90, 30).expect("first resize");
        pty.resize(90, 30).expect("duplicate resize must be a no-op");
        pty.resize(0, 10).expect("invalid resize must be ignored");
        pty.resize(100, 40).expect("second resize");

        let job_pids = pty.job_pids().expect("query job pids");
        assert!(
            job_pids.contains(&child_pid),
            "job pids {job_pids:?} missing child {child_pid}"
        );
        assert!(
            job_pids.contains(&grandchild_pid),
            "job pids {job_pids:?} missing grandchild {grandchild_pid}"
        );
        assert_eq!(pty.try_wait().expect("try_wait"), None);
        assert!(is_pid_alive(child_pid));
        assert!(is_pid_alive(grandchild_pid));

        drop(pty);
        drop(receiver);
        wait_until(Duration::from_secs(3), || {
            !is_pid_alive(child_pid) && !is_pid_alive(grandchild_pid)
        });
        assert!(!is_pid_alive(child_pid), "child {child_pid} survived OwnedPty drop");
        assert!(
            !is_pid_alive(grandchild_pid),
            "grandchild {grandchild_pid} survived OwnedPty drop"
        );
    }

    #[test]
    fn local_pty_smoke_passes() {
        let message = run_local_pty_smoke().expect("run_local_pty_smoke");
        assert_eq!(
            message,
            "LOCAL CONPTY SMOKE OK: child+grandchild killed, UTF-8/ANSI/resize verified"
        );
    }

    #[test]
    fn thirty_sessions_open_close_without_orphans_or_linear_ram_growth() {
        let node = find_node_binary().expect("node.exe must be discoverable");
        let fixture = fixture_path().expect("test/fixtures/renew/pty-tree.mjs must exist");

        let (workspace, _cleanup) =
            create_unique_temp_dir("agent fleet 30 sessions").expect("create temp workspace");

        fn process_creation_time(pid: u32) -> Option<(u32, u32)> {
            #[repr(C)]
            #[derive(Default)]
            struct FileTime {
                low: u32,
                high: u32,
            }
            #[link(name = "kernel32")]
            unsafe extern "system" {
                fn GetProcessTimes(
                    process: HANDLE,
                    creation: *mut FileTime,
                    exit: *mut FileTime,
                    kernel: *mut FileTime,
                    user: *mut FileTime,
                ) -> BOOL;
            }
            let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
            if raw.is_null() {
                return None;
            }
            let handle = RawHandle::from_owned(raw);
            let (mut c, mut e, mut k, mut u) = (
                FileTime::default(),
                FileTime::default(),
                FileTime::default(),
                FileTime::default(),
            );
            if unsafe { GetProcessTimes(handle.get(), &mut c, &mut e, &mut k, &mut u) } == 0 {
                return None;
            }
            Some((c.high, c.low))
        }

        let node_text = node.to_string_lossy().into_owned();
        let args = vec![fixture.to_string_lossy().into_owned()];
        let mut all_pids: Vec<(u32, Option<(u32, u32)>)> = Vec::with_capacity(60);
        let mut private_after_5 = None;

        for session in 1..=30usize {
            let mut pty = OwnedPty::spawn(PtyConfig {
                cmd: &node_text,
                args: &args,
                cwd: Some(&workspace),
                cols: 80,
                rows: 24,
                env_overrides: &[],
            })
            .unwrap_or_else(|err| panic!("session {session} spawn failed: {err}"));
            let receiver = pty.take_output_rx().expect("output receiver");

            let banner = read_until(&receiver, "PTY_READY", Duration::from_secs(20));
            assert!(
                banner.contains("PTY_READY"),
                "session {session} never became ready; output={banner:?}"
            );
            let child_pid = parse_pid(&banner, "CHILD_PID=").expect("CHILD_PID");
            let grandchild_pid = parse_pid(&banner, "GRANDCHILD_PID=").expect("GRANDCHILD_PID");
            assert_eq!(child_pid, pty.pid());
            assert_ne!(grandchild_pid, 0);

            let job_pids = pty.job_pids().expect("query job pids");
            assert!(
                job_pids.contains(&child_pid) && job_pids.contains(&grandchild_pid),
                "session {session} job_pids {job_pids:?} missing child={child_pid}/grandchild={grandchild_pid}"
            );

            all_pids.push((child_pid, process_creation_time(child_pid)));
            all_pids.push((grandchild_pid, process_creation_time(grandchild_pid)));

            drop(pty);
            drop(receiver);

            let cleaned = wait_until(Duration::from_secs(5), || {
                !is_pid_alive(child_pid) && !is_pid_alive(grandchild_pid)
            });
            assert!(
                cleaned,
                "session {session} left orphan alive: child={child_pid} ({}), grandchild={grandchild_pid} ({})",
                is_pid_alive(child_pid),
                is_pid_alive(grandchild_pid)
            );

            if session == 5 {
                private_after_5 = current_process_private_bytes();
            }
        }

        assert_eq!(all_pids.len(), 60);
        let surviving: Vec<u32> = all_pids
            .into_iter()
            .filter_map(|(pid, ctime)| {
                let alive = is_pid_alive(pid)
                    && match ctime {
                        Some(expected) => process_creation_time(pid) == Some(expected),
                        None => true,
                    };
                alive.then_some(pid)
            })
            .collect();
        assert!(surviving.is_empty(), "orphaned PIDs remained alive: {surviving:?}");

        let baseline = private_after_5.expect("private bytes after session 5");
        let after_30 = current_process_private_bytes().expect("private bytes after session 30");
        let delta = after_30.saturating_sub(baseline);
        assert!(
            delta < 32 * 1024 * 1024,
            "private bytes grew too much across 25 post-warmup sessions: baseline={baseline}, after_30={after_30}, delta={delta}"
        );
    }

    #[test]
    fn detached_descendant_and_nested_job_stay_under_kill_on_close() {
        let node = find_node_binary().expect("node.exe must be discoverable");
        let (workspace, _cleanup) =
            create_unique_temp_dir("agent fleet detached nested job").expect("create temp workspace");

        let detached_script = workspace.join("detached-tree.mjs");
        std::fs::write(
            &detached_script,
            r#"import { spawn } from 'node:child_process';

const detached = spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000);'], {
  detached: true,
  stdio: 'ignore',
  windowsHide: true,
});
const detachedPid = Number.isInteger(detached.pid) ? detached.pid : 0;

process.stdout.write(`CHILD_PID=${process.pid}\r\n`);
process.stdout.write(`DETACHED_PID=${detachedPid}\r\n`);
process.stdout.write('PTY_READY\r\n');

setInterval(() => {}, 1000);
"#,
        )
        .expect("write detached-tree.mjs");

        let node_text = node.to_string_lossy().into_owned();
        let args = vec![detached_script.to_string_lossy().into_owned()];
        let mut pty = OwnedPty::spawn(PtyConfig {
            cmd: &node_text,
            args: &args,
            cwd: Some(&workspace),
            cols: 80,
            rows: 24,
            env_overrides: &[],
        })
        .expect("spawn detached-tree inside ConPTY");
        let receiver = pty.take_output_rx().expect("output receiver");

        let banner = read_until(&receiver, "PTY_READY", Duration::from_secs(20));
        assert!(
            banner.contains("PTY_READY"),
            "detached fixture never became ready; output={banner:?}"
        );
        let child_pid = parse_pid(&banner, "CHILD_PID=").expect("CHILD_PID");
        let detached_pid = parse_pid(&banner, "DETACHED_PID=").expect("DETACHED_PID");
        assert_eq!(child_pid, pty.pid());
        assert_ne!(detached_pid, 0);

        let job_pids = pty.job_pids().expect("query job pids");
        assert!(
            job_pids.contains(&child_pid),
            "job_pids {job_pids:?} missing child {child_pid}"
        );
        assert!(
            job_pids.contains(&detached_pid),
            "job_pids {job_pids:?} missing detached descendant {detached_pid}"
        );
        assert!(is_pid_alive(child_pid));
        assert!(is_pid_alive(detached_pid));

        drop(pty);
        drop(receiver);
        let pty_killed = wait_until(Duration::from_secs(5), || {
            !is_pid_alive(child_pid) && !is_pid_alive(detached_pid)
        });
        assert!(
            pty_killed,
            "detached descendant survived OwnedPty drop: child_alive={}, detached_alive={}",
            is_pid_alive(child_pid),
            is_pid_alive(detached_pid)
        );

        // Verify nested JobGuard + KILL_ON_JOB_CLOSE without calling terminate().
        let nested_script = workspace.join("nested-job.mjs");
        std::fs::write(
            &nested_script,
            r#"import { spawn } from 'node:child_process';
import readline from 'node:readline';

const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.once('line', () => {
  const detached = spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000);'], {
    detached: true,
    stdio: 'ignore',
    windowsHide: true,
  });
  process.stdout.write(`DETACHED_PID=${detached.pid}\n`);
});
setInterval(() => {}, 1000);
"#,
        )
        .expect("write nested-job.mjs");

        let outer = JobGuard::new_kill_on_close().expect("outer job");
        let inner = JobGuard::new_kill_on_close().expect("inner nested job");
        let mut child = std::process::Command::new(&node)
            .arg(&nested_script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn nested-job child");
        let outer_child_pid = child.id();

        outer.assign_pid(outer_child_pid).expect("assign outer job");
        inner.assign_pid(outer_child_pid).expect("assign nested inner job");

        {
            let stdin = child.stdin.as_mut().expect("child stdin");
            stdin.write_all(b"go\n").expect("signal child");
            stdin.flush().expect("flush child stdin");
        }
        let mut reader = BufReader::new(child.stdout.take().expect("child stdout"));
        let mut line = String::new();
        reader.read_line(&mut line).expect("read DETACHED_PID");
        let outer_detached_pid = parse_pid(&line, "DETACHED_PID=")
            .unwrap_or_else(|| panic!("missing DETACHED_PID in {line:?}"));

        let inner_pids = inner.process_ids().expect("inner job pids");
        assert!(
            inner_pids.contains(&outer_child_pid) && inner_pids.contains(&outer_detached_pid),
            "inner nested job {inner_pids:?} missing child={outer_child_pid} or detached={outer_detached_pid}"
        );

        drop(inner);
        let inner_killed = wait_until(Duration::from_secs(5), || {
            !is_pid_alive(outer_child_pid) && !is_pid_alive(outer_detached_pid)
        });
        assert!(
            inner_killed,
            "nested JobGuard drop left processes alive: child={}, detached={}",
            is_pid_alive(outer_child_pid),
            is_pid_alive(outer_detached_pid)
        );
        let _ = child.wait();
        assert!(outer.process_ids().expect("outer job pids after inner drop").is_empty());
        drop(outer);
    }

    // -- test helpers -------------------------------------------------------

    fn decode_block(block: &[u16]) -> Vec<String> {
        let mut entries = Vec::new();
        let mut current = String::new();
        for &unit in block {
            if unit == 0 {
                if !current.is_empty() {
                    entries.push(std::mem::take(&mut current));
                }
            } else {
                current.push(char::from_u32(unit as u32).unwrap_or('\u{fffd}'));
            }
        }
        entries
    }

    fn find_node() -> Option<PathBuf> {
        find_node_binary()
    }

    fn fixture_path() -> Option<PathBuf> {
        let relative = Path::new("test/fixtures/renew/pty-tree.mjs");
        let mut roots: Vec<PathBuf> = Vec::new();
        if let Ok(current) = std::env::current_dir() {
            roots.push(current);
        }
        if let Ok(exe) = std::env::current_exe()
            && let Some(parent) = exe.parent()
        {
            roots.push(parent.to_path_buf());
        }
        if let Some(manifest) = option_env!("CARGO_MANIFEST_DIR") {
            if let Some(repo_root) = crate::core::find_repo_root_from(manifest) {
                roots.push(repo_root);
            }
            roots.push(PathBuf::from(manifest));
        }
        for root in roots {
            let mut cursor = Some(root.as_path());
            while let Some(directory) = cursor {
                let candidate = directory.join(relative);
                if candidate.is_file() {
                    return Some(candidate);
                }
                cursor = directory.parent();
            }
        }
        let fallback = PathBuf::from(r"C:\TOOL\agent-fleet-upgrade\test\fixtures\renew\pty-tree.mjs");
        fallback.is_file().then_some(fallback)
    }

}
