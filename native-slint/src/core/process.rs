//! Win32 process ownership & descendant cleanup helpers (Wave 0 contract stub — Worker 1B implements).
#![allow(dead_code)]

use crate::core::FleetError;

pub fn is_alive(pid: u32) -> bool {
    crate::win_pty::is_pid_alive(pid)
}

pub fn process_image(_pid: u32) -> Option<String> {
    None
}

pub fn kill_tree(_pid: u32) -> Result<(), FleetError> {
    Ok(())
}

pub fn cleanup_process_tree(_root_pid: u32, _started_at_ms: u64) -> Result<(), FleetError> {
    Ok(())
}
