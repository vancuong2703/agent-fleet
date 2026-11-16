//! Single-writer profile lock (`core.lock`), PID check, and `server.json` (Worker C).

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::ffi::c_void;
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use crate::core::CorePaths;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerInfo {
    pub url: String,
    pub port: u16,
    pub instance_id: String,
    pub pid: u32,
    pub started_at: u64,
}

#[link(name = "kernel32")]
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
    fn GetCurrentProcessId() -> u32;
    fn OpenProcess(dwDesiredAccess: u32, bInheritHandle: i32, dwProcessId: u32) -> *mut c_void;
    fn QueryFullProcessImageNameW(
        hProcess: *mut c_void,
        dwFlags: u32,
        lpExeName: *mut u16,
        lpdwSize: *mut u32,
    ) -> i32;
    fn WriteFile(
        hFile: *mut c_void,
        lpBuffer: *const u8,
        nNumberOfBytesToWrite: u32,
        lpNumberOfBytesWritten: *mut u32,
        lpOverlapped: *mut c_void,
    ) -> i32;
}

const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_SHARE_NONE: u32 = 0;
const OPEN_ALWAYS: u32 = 4;
const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
const INVALID_HANDLE_VALUE: isize = -1;
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;

fn to_wide_null(path: &Path) -> Vec<u16> {
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    wide
}

fn get_process_image_name(pid: u32) -> Option<String> {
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
    let full_path = String::from_utf16_lossy(&buffer[..size as usize]);
    Path::new(&full_path)
        .file_name()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
}

#[derive(Debug)]
pub struct ProfileLock {
    paths: CorePaths,
    instance_id: String,
    pid: u32,
    lock_handle: Mutex<Option<isize>>,
    released: AtomicBool,
}

impl ProfileLock {
    pub fn acquire(paths: &CorePaths, instance_id: &str) -> Result<Self> {
        let current_pid = unsafe { GetCurrentProcessId() };

        // 1. Check server.pid: if alive and matches a fleet runner image, refuse
        let pid_file = paths.pid_file();
        if pid_file.exists() {
            if let Ok(raw) = fs::read_to_string(&pid_file) {
                if let Ok(pid) = raw.trim().parse::<u32>() {
                    if pid != current_pid && crate::win_pty::is_pid_alive(pid) {
                        if let Some(image_name) = get_process_image_name(pid) {
                            if matches!(
                                image_name.as_str(),
                                "node.exe" | "agent-fleet-core.exe" | "agent-fleet-slint.exe"
                            ) {
                                anyhow::bail!(
                                    "Profile {} already has a live Fleet writer (pid {pid})",
                                    paths.data_dir.display()
                                );
                            }
                        }
                    }
                }
            }
        }

        // 2. Open core.lock with exclusive sharing mode (0)
        let lock_file = paths.lock_file();
        let wide = to_wide_null(&lock_file);
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_NONE,
                std::ptr::null(),
                OPEN_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            )
        };
        if handle as isize == INVALID_HANDLE_VALUE || handle.is_null() {
            anyhow::bail!(
                "Profile {} is already locked by another Fleet core writer (core.lock)",
                paths.data_dir.display()
            );
        }

        // 3. Write metadata to lock file and write current PID to server.pid
        let meta = format!("pid={current_pid}\ninstanceId={instance_id}\n");
        let mut written = 0u32;
        unsafe {
            WriteFile(
                handle,
                meta.as_bytes().as_ptr(),
                meta.len() as u32,
                &mut written,
                std::ptr::null_mut(),
            );
        }
        fs::write(paths.pid_file(), format!("{current_pid}\n"))?;

        Ok(Self {
            paths: paths.clone(),
            instance_id: instance_id.to_string(),
            pid: current_pid,
            lock_handle: Mutex::new(Some(handle as isize)),
            released: AtomicBool::new(false),
        })
    }

    pub fn write_server_info(&self, url: &str, port: u16, started_at: u64) -> Result<()> {
        let info = ServerInfo {
            url: url.to_string(),
            port,
            instance_id: self.instance_id.clone(),
            pid: self.pid,
            started_at,
        };
        let json = serde_json::to_string_pretty(&info)?;
        let tmp = self
            .paths
            .data_dir
            .join(format!("server.json.{}.tmp", self.pid));
        fs::write(&tmp, json)?;
        fs::rename(&tmp, self.paths.server_info())?;
        Ok(())
    }

    pub fn release(&mut self) {
        if self.released.swap(true, Ordering::SeqCst) {
            return;
        }

        // 1. Remove server.pid
        let _ = fs::remove_file(self.paths.pid_file());

        // 2. Remove server.json ONLY if it parses as JSON whose pid == current_pid and instanceId == own_instance_id
        let server_info = self.paths.server_info();
        if server_info.exists() {
            if let Ok(content) = fs::read_to_string(&server_info) {
                if let Ok(info) = serde_json::from_str::<ServerInfo>(&content) {
                    if info.pid == self.pid && info.instance_id == self.instance_id {
                        let _ = fs::remove_file(&server_info);
                    }
                }
            }
        }

        // 3. Close lock handle first before deleting core.lock
        if let Ok(mut guard) = self.lock_handle.lock() {
            if let Some(h) = guard.take() {
                unsafe {
                    CloseHandle(h as *mut c_void);
                }
            }
        }

        // 4. Optionally remove core.lock cleanly after handle is closed
        let _ = fs::remove_file(self.paths.lock_file());
    }
}

impl Drop for ProfileLock {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_test_paths() -> (tempfile_dir::TempDir, CorePaths) {
        let temp = tempfile_dir::TempDir::new("fleet-lock-test");
        let paths = CorePaths::from_dir(temp.path().to_path_buf()).unwrap();
        (temp, paths)
    }

    // Helper for self-cleaning tempdir
    mod tempfile_dir {
        use std::path::{Path, PathBuf};

        pub struct TempDir {
            path: PathBuf,
        }

        impl TempDir {
            pub fn new(prefix: &str) -> Self {
                let id = crate::core::random_hex(6).unwrap();
                let path = std::env::temp_dir().join(format!("{prefix}-{id}"));
                std::fs::create_dir_all(&path).unwrap();
                Self { path }
            }

            pub fn path(&self) -> &Path {
                &self.path
            }
        }

        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.path);
            }
        }
    }

    #[test]
    fn test_acquire_release_cycle() {
        let (_temp, paths) = create_test_paths();

        let mut lock1 = ProfileLock::acquire(&paths, "inst-1").expect("first acquire succeeds");
        assert!(paths.pid_file().exists());

        // Second acquire on the same dir must fail with "already locked"
        let lock2_err = ProfileLock::acquire(&paths, "inst-2").expect_err("second acquire must fail");
        let msg = lock2_err.to_string();
        assert!(
            msg.contains("already locked") || msg.contains("core.lock"),
            "expected lock error, got {msg}"
        );

        // Release first lock
        lock1.release();
        assert!(!paths.pid_file().exists());

        // Now another acquire succeeds
        let mut lock3 = ProfileLock::acquire(&paths, "inst-3").expect("acquire after release succeeds");
        lock3.release();
    }

    #[test]
    fn test_server_info_cleanup_ownership() {
        let (_temp, paths) = create_test_paths();

        let mut lock = ProfileLock::acquire(&paths, "inst-test").unwrap();
        lock.write_server_info("http://127.0.0.1:4500", 4500, 1_000).unwrap();
        assert!(paths.server_info().exists());

        // Tamper server.json to represent another instance
        let tampered = ServerInfo {
            url: "http://127.0.0.1:4500".into(),
            port: 4500,
            instance_id: "other-inst".into(),
            pid: 999_999,
            started_at: 1_000,
        };
        fs::write(paths.server_info(), serde_json::to_string(&tampered).unwrap()).unwrap();

        // Release lock — should NOT delete server.json because instance/pid do not match!
        lock.release();
        assert!(paths.server_info().exists(), "tampered server.json must remain");

        // Cleanup tampered file
        let _ = fs::remove_file(paths.server_info());
    }

    #[test]
    fn test_server_info_matching_cleanup() {
        let (_temp, paths) = create_test_paths();

        let mut lock = ProfileLock::acquire(&paths, "inst-match").unwrap();
        lock.write_server_info("http://127.0.0.1:4500", 4500, 2_000).unwrap();
        assert!(paths.server_info().exists());

        // Release lock — should delete matching server.json
        lock.release();
        assert!(!paths.server_info().exists(), "matching server.json must be removed");
    }
}
