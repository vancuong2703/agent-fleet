//! Win32 process identity and descendant cleanup. Never select by image name.
#![allow(dead_code)]

use std::{collections::{HashMap, HashSet}, ffi::c_void, io, path::Path};
use crate::core::FleetError;

type Handle = *mut c_void;
const QUERY: u32 = 0x1000;
const SYNCHRONIZE: u32 = 0x0010_0000;

#[repr(C)]
#[derive(Default)]
struct FileTime { low: u32, high: u32 }

#[repr(C)]
struct ProcessEntry {
    size: u32, usage: u32, pid: u32, heap: usize, module: u32, threads: u32,
    parent: u32, priority: i32, flags: u32, exe: [u16; 260],
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
    fn CloseHandle(handle: Handle) -> i32;
    fn QueryFullProcessImageNameW(process: Handle, flags: u32, name: *mut u16, size: *mut u32) -> i32;
    fn GetProcessTimes(process: Handle, creation: *mut FileTime, exit: *mut FileTime,
        kernel: *mut FileTime, user: *mut FileTime) -> i32;
    fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> Handle;
    fn Process32FirstW(snapshot: Handle, entry: *mut ProcessEntry) -> i32;
    fn Process32NextW(snapshot: Handle, entry: *mut ProcessEntry) -> i32;
    fn TerminateProcess(process: Handle, code: u32) -> i32;
    fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
}

struct OwnedHandle(Handle);
impl Drop for OwnedHandle { fn drop(&mut self) { unsafe { CloseHandle(self.0); } } }

fn open(pid: u32, access: u32) -> io::Result<OwnedHandle> {
    let handle = unsafe { OpenProcess(access, 0, pid) };
    if handle.is_null() { Err(io::Error::last_os_error()) } else { Ok(OwnedHandle(handle)) }
}

fn creation_ms(process: &OwnedHandle) -> io::Result<u64> {
    let (mut birth, mut exit, mut kernel, mut user) = (
        FileTime::default(), FileTime::default(), FileTime::default(), FileTime::default());
    if unsafe { GetProcessTimes(process.0, &mut birth, &mut exit, &mut kernel, &mut user) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((((birth.high as u64) << 32) | birth.low as u64)
        .saturating_sub(116_444_736_000_000_000) / 10_000)
}

fn snapshot() -> io::Result<HashMap<u32, u32>> {
    let raw = unsafe { CreateToolhelp32Snapshot(2, 0) };
    if raw == -1isize as Handle { return Err(io::Error::last_os_error()); }
    let snapshot = OwnedHandle(raw);
    let mut entry: ProcessEntry = unsafe { std::mem::zeroed() };
    entry.size = std::mem::size_of::<ProcessEntry>() as u32;
    if unsafe { Process32FirstW(snapshot.0, &mut entry) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut parents = HashMap::new();
    loop {
        parents.insert(entry.pid, entry.parent);
        if unsafe { Process32NextW(snapshot.0, &mut entry) } == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(18) { return Err(error); }
            break;
        }
    }
    Ok(parents)
}

fn terminate(process: &OwnedHandle) -> io::Result<()> {
    if unsafe { WaitForSingleObject(process.0, 0) } == 0 { return Ok(()); }
    if unsafe { TerminateProcess(process.0, 1) } == 0 {
        let error = io::Error::last_os_error();
        // When we already hold PROCESS_TERMINATE, ACCESS_DENIED indicates the
        // process is already mid-teardown (e.g. from TerminateJobObject).
        let wait_ms = if error.raw_os_error() == Some(5) { 5000 } else { 0 };
        if unsafe { WaitForSingleObject(process.0, wait_ms) } == 0 { return Ok(()); }
        return Err(error);
    }
    if unsafe { WaitForSingleObject(process.0, 5000) } != 0 {
        return Err(io::Error::other("Process did not exit after termination"));
    }
    Ok(())
}

pub fn is_alive(pid: u32) -> bool {
    crate::win_pty::is_pid_alive(pid)
}

pub fn process_image(pid: u32) -> Option<String> {
    if pid == 0 { return None; }
    let process = open(pid, QUERY | SYNCHRONIZE).ok()?;
    if unsafe { WaitForSingleObject(process.0, 0) } != 258 { return None; }
    let mut name = vec![0u16; 32768];
    let mut size = name.len() as u32;
    if unsafe { QueryFullProcessImageNameW(process.0, 0, name.as_mut_ptr(), &mut size) } == 0 {
        return None;
    }
    let name = String::from_utf16_lossy(&name[..size as usize]);
    Path::new(&name).file_name().map(|s| s.to_string_lossy().to_lowercase())
}

pub fn kill_tree(pid: u32) -> Result<(), FleetError> {
    use std::os::windows::process::CommandExt;
    if pid == 0 { return Ok(()); }
    // Keep the root identity alive while descendant cleanup runs. Its numeric
    // PID must not be recycled into an unrelated process before root termination.
    let identity = open(pid, SYNCHRONIZE).ok();
    let cleanup = cleanup_process_tree(pid, 0);
    if identity.as_ref().is_some_and(|p| unsafe { WaitForSingleObject(p.0, 0) } == 0) { return cleanup; }
    if !is_alive(pid) { return cleanup; }
    let killed = open(pid, SYNCHRONIZE | 1).and_then(|p| terminate(&p));
    if killed.is_err() && is_alive(pid) {
        let status = std::process::Command::new("taskkill.exe")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .creation_flags(0x0800_0000).stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null()).status();
        if is_alive(pid) {
            return Err(FleetError::internal(format!("Unable to terminate process {pid}: {status:?}")));
        }
    }
    cleanup
}

/// Reap descendants, even after the launcher exits. The root is excluded.
/// Keep verified handles open until termination to avoid PID reuse races.
pub fn cleanup_process_tree(root_pid: u32, started_at_ms: u64) -> Result<(), FleetError> {
    if root_pid == 0 { return Ok(()); }
    let run = || -> io::Result<()> {
        let parents = snapshot()?;
        // If the launcher is still queryable, reject stale parent-PID links
        // belonging to an earlier incarnation of this numeric PID as well.
        let root = open(root_pid, QUERY).ok();
        let root_birth = root.as_ref().and_then(|p| creation_ms(p).ok()).unwrap_or(started_at_ms);
        let mut births = HashMap::from([(root_pid, started_at_ms.max(root_birth))]);
        let mut considered = HashSet::from([root_pid]);
        let mut descendants = Vec::new();
        let mut first_error = None;
        loop {
            let mut added = false;
            for (&pid, &parent) in &parents {
                if considered.contains(&pid) { continue; }
                let Some(&parent_birth) = births.get(&parent) else { continue; };
                considered.insert(pid);
                let process = match open(pid, QUERY | SYNCHRONIZE | 1) {
                    Ok(p) => p,
                    Err(e) if e.raw_os_error() == Some(87) => continue,
                    // Identity cannot be checked: never kill the candidate.
                    Err(e) => { first_error.get_or_insert(e); continue; },
                };
                let birth = match creation_ms(&process) {
                    Ok(birth) => birth,
                    Err(e) => { first_error.get_or_insert(e); continue; }
                };
                if birth < started_at_ms || birth < parent_birth { continue; }
                births.insert(pid, birth);
                descendants.push(process);
                added = true;
            }
            if !added { break; }
        }
        for process in descendants.iter().rev() {
            if let Err(e) = terminate(process) { first_error.get_or_insert(e); }
        }
        match first_error { Some(e) => Err(e), None => Ok(()) }
    };
    run().map_err(|e| FleetError::internal(format!("Process tree cleanup failed: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::{BufRead, BufReader, Write}, process::{Command, Stdio}, time::Duration};

    struct Children(Vec<u32>);
    impl Drop for Children {
        fn drop(&mut self) { for &pid in &self.0 { let _ = kill_tree(pid); } }
    }

    #[test]
    fn image_and_liveness_use_running_process_identity() {
        assert!(is_alive(std::process::id()));
        let expected = std::env::current_exe().unwrap().file_name().unwrap().to_string_lossy().to_lowercase();
        assert_eq!(process_image(std::process::id()), Some(expected));
        assert!(!is_alive(0));
        assert_eq!(process_image(0), None);
        assert_eq!(process_image(u32::MAX - 10), None);
        kill_tree(u32::MAX - 10).unwrap();
    }

    #[test]
    fn cleanup_reaps_orphan_grandchild_but_preserves_sibling_and_older_child() {
        let node = crate::win_pty::find_node_binary().expect("node.exe");
        let mut owned = Children(Vec::new());
        let mut sibling = Command::new(&node).args(["-e", "setInterval(()=>{},1000)"])
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        owned.0.push(sibling.id());
        let script = r#"const {spawn}=require('child_process');
const old=spawn(process.execPath,['-e','setInterval(()=>{},1000)'],{detached:true,stdio:'ignore'});
old.unref(); console.log(old.pid);
process.stdin.once('data',()=>{
 const mid=spawn(process.execPath,['-e',`const c=require('child_process').spawn(process.execPath,['-e','setInterval(()=>{},1000)'],{detached:true,stdio:'ignore'});console.log(c.pid);setInterval(()=>{},1000);`],{detached:true,stdio:['ignore','pipe','ignore']});
 console.log(mid.pid); mid.stdout.once('data', data=>{process.stdout.write(data,()=>process.exit(0));});mid.unref();
});"#;
        let mut root = Command::new(&node).args(["-e", script]).stdin(Stdio::piped())
            .stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        owned.0.push(root.id());
        let mut lines = BufReader::new(root.stdout.take().unwrap());
        let read_pid = |lines: &mut BufReader<std::process::ChildStdout>| {
            let mut line = String::new(); lines.read_line(&mut line).unwrap();
            line.trim().parse::<u32>().unwrap()
        };
        let older = read_pid(&mut lines); owned.0.push(older);
        std::thread::sleep(Duration::from_millis(30));
        let since = crate::core::now_ms();
        root.stdin.take().unwrap().write_all(b"go").unwrap();
        let mid = read_pid(&mut lines); owned.0.push(mid);
        let grandchild = read_pid(&mut lines); owned.0.push(grandchild);
        root.wait().unwrap();
        assert!(is_alive(mid) && is_alive(grandchild));
        cleanup_process_tree(root.id(), since).unwrap();
        assert!(!is_alive(mid), "orphan child survived");
        assert!(!is_alive(grandchild), "orphan grandchild survived");
        assert!(is_alive(older), "child born before this invocation was killed");
        assert!(is_alive(sibling.id()), "unrelated sibling was killed");
        drop(owned);
        sibling.wait().unwrap();
    }

    #[test]
    fn kill_tree_terminates_root_and_child() {
        let node = crate::win_pty::find_node_binary().unwrap();
        let mut root = Command::new(node).args(["-e", "const c=require('child_process').spawn(process.execPath,['-e','setInterval(()=>{},1000)'],{stdio:'ignore'});console.log(c.pid);setInterval(()=>{},1000)"])
            .stdout(Stdio::piped()).spawn().unwrap();
        let mut line = String::new();
        BufReader::new(root.stdout.take().unwrap()).read_line(&mut line).unwrap();
        let child: u32 = line.trim().parse().unwrap();
        let _owned = Children(vec![root.id(), child]);
        kill_tree(root.id()).unwrap();
        assert!(!is_alive(child) && !is_alive(root.id()));
        root.wait().unwrap();
        assert_eq!(process_image(root.id()), None);
    }
}
