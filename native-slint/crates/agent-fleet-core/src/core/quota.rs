//! Read-only quota probes and sampling. Raw account/RPC payloads never leave here.

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::core::CorePaths;
use crate::core::store::QuotaSampleInput;
use crate::protocol::QuotaSample;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaWindow {
    pub group: String,
    pub window: String,
    pub remaining_pct: Option<f64>,
    pub unit: String,
    pub reset_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandProbeResult {
    pub command: String,
    pub kind: String,
    pub ok: bool,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

pub(crate) struct ProbeChild {
    pub child: Child,
    job: crate::win_pty::JobGuard,
}

impl ProbeChild {
    pub(crate) fn stop(&mut self) {
        self.child.stdin.take();
        let _ = self.job.terminate(1);
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for ProbeChild {
    fn drop(&mut self) { self.stop(); }
}

/// Even read-only probes may spawn descendants (notably OpenCode). Suspend
/// before assigning the kill-on-close job so no descendant can escape.
pub(crate) fn spawn_probe(command: &mut Command) -> io::Result<ProbeChild> {
    use std::os::windows::process::CommandExt;
    let job = crate::win_pty::JobGuard::new_kill_on_close()?;
    command.creation_flags(0x0000_0004 | 0x0800_0000); // CREATE_SUSPENDED | CREATE_NO_WINDOW
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn()?;
    if let Err(error) = job.assign_pid(child.id()) {
        let _ = child.kill(); let _ = child.wait(); return Err(error);
    }
    if let Err(error) = resume_probe_thread(child.id()) {
        let _ = job.terminate(1); let _ = child.kill(); let _ = child.wait();
        return Err(error);
    }
    Ok(ProbeChild { child, job })
}

fn resume_probe_thread(pid: u32) -> io::Result<()> {
    use std::ffi::c_void;
    // Layout/signatures match the locked Windows SDK bindings (ToolHelp).
    #[repr(C)]
    struct ThreadEntry { size: u32, usage: u32, thread_id: u32, owner_pid: u32, base_priority: i32, delta_priority: i32, flags: u32 }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> *mut c_void;
        fn Thread32First(snapshot: *mut c_void, entry: *mut ThreadEntry) -> i32;
        fn Thread32Next(snapshot: *mut c_void, entry: *mut ThreadEntry) -> i32;
        fn OpenThread(access: u32, inherit: i32, thread_id: u32) -> *mut c_void;
        fn ResumeThread(thread: *mut c_void) -> u32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }
    let snapshot = unsafe { CreateToolhelp32Snapshot(0x0000_0004, 0) }; // TH32CS_SNAPTHREAD
    if snapshot == -1isize as *mut c_void { return Err(io::Error::last_os_error()); }
    let mut entry: ThreadEntry = unsafe { std::mem::zeroed() };
    entry.size = std::mem::size_of::<ThreadEntry>() as u32;
    let mut found = unsafe { Thread32First(snapshot, &mut entry) } != 0;
    let result = loop {
        if !found { break Err(io::Error::other("Suspended probe thread not found")); }
        if entry.owner_pid == pid {
            // CREATE_SUSPENDED means this process has not run any user code;
            // its initial thread is the only thread it can have started.
            let thread = unsafe { OpenThread(0x0002, 0, entry.thread_id) }; // THREAD_SUSPEND_RESUME
            if thread.is_null() { break Err(io::Error::last_os_error()); }
            let resumed = unsafe { ResumeThread(thread) };
            let error = (resumed == u32::MAX).then(io::Error::last_os_error);
            unsafe { CloseHandle(thread); }
            break match error { Some(error) => Err(error), None => Ok(()) };
        }
        entry.size = std::mem::size_of::<ThreadEntry>() as u32;
        found = unsafe { Thread32Next(snapshot, &mut entry) } != 0;
    };
    unsafe { CloseHandle(snapshot); }
    result
}

pub(crate) fn probe_chunks(child: &mut ProbeChild) -> Receiver<(bool, Vec<u8>)> {
    let (tx, rx) = mpsc::sync_channel(16);
    let stdout = child.child.stdout.take();
    let stderr = child.child.stderr.take();
    let readers: Vec<(bool, Box<dyn Read + Send>)> = stdout.into_iter().map(|r| (true, Box::new(r) as Box<dyn Read + Send>))
        .chain(stderr.into_iter().map(|r| (false, Box::new(r) as Box<dyn Read + Send>))).collect();
    for (stdout, mut reader) in readers {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let mut buffer = [0u8; 8192];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(length) => if tx.send((stdout, buffer[..length].to_vec())).is_err() { break; },
                }
            }
        });
    }
    rx
}

pub(crate) fn auth_required(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    ["authentication required", "waiting for authentication", "you are not logged", "not logged in",
        "please log in", "please login", "login required", "oauth", "sign in to continue"]
        .iter().any(|marker| text.contains(marker))
}

pub(crate) struct ProbeOutput {
    pub ok: bool,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub timed_out: bool,
    pub auth_required: bool,
}

pub(crate) fn run_probe(command: &mut Command, timeout: Duration, max_bytes: usize, inspect_auth: bool) -> io::Result<ProbeOutput> {
    let mut child = spawn_probe(command)?;
    child.child.stdin.take();
    let rx = probe_chunks(&mut child);
    let deadline = Instant::now() + timeout;
    let mut stdout = Vec::new();
    let mut inspected = String::new();
    let mut received = 0usize;
    let mut result = ProbeOutput { ok: false, exit_code: None, stdout: String::new(), timed_out: false, auth_required: false };
    let mut exited_at = None;
    loop {
        if Instant::now() >= deadline { result.timed_out = true; break; }
        match rx.recv_timeout(Duration::from_millis(10)) {
            Ok((is_stdout, chunk)) => {
                received = received.saturating_add(chunk.len());
                if received > max_bytes { break; }
                if inspect_auth {
                    inspected.push_str(&String::from_utf8_lossy(&chunk));
                    if auth_required(&inspected) { result.auth_required = true; break; }
                    // Keep a bounded suffix, at a UTF-8 boundary, for split markers.
                    if inspected.len() > 4000 {
                        let mut start = inspected.len() - 4000;
                        while !inspected.is_char_boundary(start) { start += 1; }
                        inspected.drain(..start);
                    }
                }
                if is_stdout { stdout.extend_from_slice(&chunk); }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let status = child.child.try_wait()?;
                if let Some(status) = status { result.exit_code = status.code(); result.ok = status.success(); break; }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        if let Some(status) = child.child.try_wait()? {
            // A detached descendant may still hold the pipe. Kill the entire
            // owned job after exit and give queued output a bounded drain.
            result.exit_code = status.code();
            let exited = exited_at.get_or_insert_with(|| { let _ = child.job.terminate(1); Instant::now() });
            if exited.elapsed() >= Duration::from_millis(200) { result.ok = status.success(); break; }
        }
    }
    child.stop();
    if !result.auth_required { result.stdout = String::from_utf8_lossy(&stdout).into_owned(); }
    Ok(result)
}

/// Strip CSI/OSC terminal controls before parsing the read-only reports.
pub(crate) fn strip_ansi(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            match chars.next() {
                Some('[') => { for c in chars.by_ref() { if ('@'..='~').contains(&c) { break; } } }
                Some(']') => { while let Some(c) = chars.next() { if c == '\u{7}' || (c == '\u{1b}' && chars.peek() == Some(&'\\')) { if c == '\u{1b}' { chars.next(); } break; } } }
                _ => {}
            }
        } else if !c.is_control() || matches!(c, '\n' | '\r' | '\t') { out.push(c); }
    }
    out
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CodexQuotaData {
    pub windows: Vec<QuotaWindow>,
    pub credits: Option<f64>,
}

pub fn codex_quota_data(value: &Value) -> CodexQuotaData {
    let mut data = CodexQuotaData { windows: Vec::new(), credits: None };
    let entries: Vec<(&str, &Value)> = match value["rateLimitsByLimitId"].as_object().filter(|b| !b.is_empty()) {
        Some(buckets) => buckets.iter().map(|(id, bucket)| (id.as_str(), bucket)).collect(),
        None => vec![("codex", &value["rateLimits"])],
    };
    for (id, bucket) in entries {
        let lower = id.to_ascii_lowercase();
        if id.is_empty() || id.len() > 80 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
            || lower.contains("eyj") || lower.contains("sk-") { continue; }
        for key in ["primary", "secondary"] {
            let item = &bucket[key];
            let Some(used) = item["usedPercent"].as_f64().filter(|v| v.is_finite() && *v >= 0.0 && *v <= 100.0) else { continue; };
            let window = match item["windowDurationMins"].as_f64() { Some(300.0) => "5h", Some(10080.0) => "week", _ => continue };
            let reset = item["resetsAt"].as_f64().filter(|v| v.is_finite() && *v > 0.0 && *v < 8.64e12)
                .map(|v| format_timestamp((v * 1000.0).trunc() as u64));
            data.windows.push(QuotaWindow { group: if id == "codex" { "Codex".into() } else { id.into() },
                window: window.into(), remaining_pct: Some(100.0 - used), unit: "percent".into(), reset_at: reset });
        }
    }
    let balance = &value["rateLimits"]["credits"]["balance"];
    data.credits = balance.as_f64().or_else(|| balance.as_str().filter(|s| plain_decimal(s)).and_then(|s| s.parse().ok()))
        .filter(|v| v.is_finite() && *v >= 0.0);
    data
}

fn plain_decimal(value: &str) -> bool {
    let mut parts = value.split('.');
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    digits(parts.next().unwrap_or("")) && parts.next().is_none_or(digits) && parts.next().is_none()
}

pub fn codex_status(bin: &str) -> CommandProbeResult {
    let mut command = Command::new(bin);
    command.arg("app-server");
    codex_status_command(&mut command, Duration::from_secs(8))
}

fn codex_status_command(command: &mut Command, timeout: Duration) -> CommandProbeResult {
    let mut result = CommandProbeResult { command: "codex app-server account/rateLimits/read".into(), kind: "status".into(), ok: false,
        exit_code: None, stdout: String::new(), stderr: "Codex quota RPC unavailable. Retry the check.".into() };
    let Ok(mut child) = spawn_probe(command) else { return result; };
    let rx = probe_chunks(&mut child);
    let initialize = json!({"method":"initialize", "id":1, "params":{"clientInfo":{"name":"agent_fleet", "version":"1.0.0"}}});
    if child.child.stdin.as_mut().is_none_or(|stdin| writeln!(stdin, "{initialize}").is_err()) { return result; }
    let deadline = Instant::now() + timeout;
    let mut buffer = Vec::new();
    let mut received = 0usize;
    let mut initialized = false;
    'rpc: while Instant::now() < deadline {
        match rx.recv_timeout(Duration::from_millis(10)) {
            Ok((true, chunk)) => {
                received = received.saturating_add(chunk.len());
                if received > 1024 * 1024 { break; }
                buffer.extend_from_slice(&chunk);
                while let Some(end) = buffer.iter().position(|b| *b == b'\n') {
                    let line: Vec<u8> = buffer.drain(..=end).collect();
                    let Ok(message) = serde_json::from_slice::<Value>(&line) else { continue; };
                    match message["id"].as_u64() {
                        Some(1) if !initialized => {
                            if message.get("error").is_some_and(|e| !e.is_null()) { break 'rpc; }
                            initialized = true;
                            let request = "{\"method\":\"initialized\"}\n{\"method\":\"account/rateLimits/read\",\"id\":2}\n";
                            if child.child.stdin.as_mut().is_none_or(|stdin| stdin.write_all(request.as_bytes()).is_err()) { break 'rpc; }
                        }
                        Some(2) if initialized => {
                            if !message.get("error").is_some_and(|e| !e.is_null()) {
                                let data = codex_quota_data(&message["result"]);
                                result.ok = !data.windows.is_empty(); result.exit_code = Some(0);
                                result.stdout = serde_json::to_string(&data).unwrap_or_default();
                                result.stderr = if result.ok { String::new() } else { "Codex returned no supported quota windows.".into() };
                            }
                            break 'rpc;
                        }
                        _ => {}
                    }
                }
            }
            Ok((false, _)) => {} // Discard raw stderr, including account/login details.
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
    child.stop();
    result
}

pub fn agy_version(bin: &str) -> String {
    run_probe(Command::new(bin).arg("--version"), Duration::from_secs(2), 64_000, false)
        .ok().filter(|r| r.ok).map(|r| r.stdout.trim().to_string()).unwrap_or_default()
}

pub fn supports_agy_reports(version: &str) -> bool {
    version.split(|c: char| !c.is_ascii_digit() && c != '.').filter(|s| !s.is_empty()).any(|part| {
        let pieces: Vec<_> = part.split('.').collect();
        if pieces.len() != 3 { return false; }
        let parsed: Option<Vec<u64>> = pieces.iter().map(|s| s.parse().ok()).collect();
        parsed.is_some_and(|v| (v[0], v[1], v[2]) >= (1, 5, 8))
    })
}

pub const AGY_AUTH_REQUIRED: &str = "AGY authentication required. Open AGY and sign in, then check again.";

fn agy_report(bin: &str, paths: &CorePaths, slash: &str) -> CommandProbeResult {
    let args = ["-p", slash, "--output-format", "text", "--print-timeout", "5s"];
    let label = format!("{} {}", Path::new(bin).file_name().unwrap_or_default().to_string_lossy(), args.join(" "));
    let mut result = CommandProbeResult { command: label, kind: "status".into(), ok: false, exit_code: None,
        stdout: String::new(), stderr: "AGY report unavailable: command failed.".into() };
    let mut command = Command::new(bin);
    command.args(args).current_dir(paths.agy_status_workspace());
    if let Ok(output) = run_probe(&mut command, Duration::from_secs(20), 1024 * 1024, true) {
        if output.auth_required { result.stderr = AGY_AUTH_REQUIRED.into(); return result; }
        result.ok = output.ok && !output.stdout.trim().is_empty();
        result.exit_code = output.exit_code;
        result.stdout = output.stdout.chars().take(64_000).collect();
        result.stderr = if output.timed_out { "AGY report unavailable: timed out.".into() }
            else if !output.ok { "AGY report unavailable: command failed.".into() }
            else if result.stdout.trim().is_empty() { "AGY returned an empty report.".into() } else { String::new() };
    }
    result
}

pub fn agy_status_reports(bin: &str, paths: &CorePaths, version: &str, usage_only: bool) -> Vec<CommandProbeResult> {
    if !supports_agy_reports(version) {
        return vec![CommandProbeResult { command: "AGY print status".into(), kind: "status".into(), ok: false,
            exit_code: None, stdout: String::new(), stderr: "Fast AGY reports require CLI 1.5.8 or newer. No interactive terminal was opened.".into() }];
    }
    let usage = agy_report(bin, paths, "/usage");
    if !usage.ok || usage_only { vec![usage] } else { vec![usage, agy_report(bin, paths, "/credits")] }
}

fn percentage(text: &str) -> Option<f64> {
    let end = text.find('%')?;
    let prefix = text[..end].trim_end();
    let start = prefix.char_indices().rev().find(|(_, c)| !c.is_ascii_digit() && *c != '.' && *c != '-')
        .map_or(0, |(i, c)| i + c.len_utf8());
    prefix[start..].parse::<f64>().ok().filter(|v| v.is_finite() && *v >= 0.0 && *v <= 100.0)
}

pub fn parse_codex_status(text: &str) -> Vec<QuotaWindow> {
    // codex_status already emits the sanitized RPC shape.
    if let Ok(data) = serde_json::from_str::<CodexQuotaData>(text) { return data.windows; }
    let text = strip_ansi(text);
    let mut windows = Vec::new();
    for line in text.lines() {
        let lower = line.to_ascii_lowercase();
        let Some((window, rest)) = [("5h", "5h"), ("Weekly", "week")].iter().find_map(|(label, window)| {
            let start = lower.find(&label.to_ascii_lowercase())? + label.len();
            let suffix = line[start..].trim_start();
            suffix.to_ascii_lowercase().starts_with("limit:").then(|| (*window, &suffix["limit:".len()..]))
        }) else { continue; };
        let Some(remaining) = percentage(rest) else { continue; };
        let percent_tail = rest.split_once('%').map(|(_, tail)| tail.trim_start().to_ascii_lowercase());
        if !percent_tail.is_some_and(|tail| tail.starts_with("left")) || windows.iter().any(|w: &QuotaWindow| w.window == window) { continue; }
        let reset_at = rest.to_ascii_lowercase().find("(resets").and_then(|i| rest[i + 7..].split(')').next())
            .map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
        windows.push(QuotaWindow { group: "Codex".into(), window: window.into(), remaining_pct: Some(remaining), unit: "percent".into(), reset_at });
    }
    windows
}

fn agy_group(value: &str) -> bool {
    matches!(value.to_ascii_uppercase().as_str(), "GEMINI MODELS" | "CLAUDE AND GPT MODELS" | "GEMINI 4 ARGON")
}

fn agy_window(value: &str) -> Option<&'static str> {
    let value = value.to_ascii_lowercase().split_whitespace().collect::<Vec<_>>().join(" ");
    if value.contains("five hour limit remaining") { Some("5h") }
    else if value.contains("weekly limit") { Some("week") } else { None }
}

pub fn parse_agy_status(text: &str) -> Vec<QuotaWindow> {
    let text = strip_ansi(text);
    let lines: Vec<_> = text.lines().map(str::trim).collect();
    let mut windows: Vec<QuotaWindow> = Vec::new();
    let mut group = "";
    for (index, line) in lines.iter().enumerate() {
        let fields: Vec<_> = line.split('\t').collect();
        let parsed = if fields.len() >= 3 {
            if !agy_group(fields[0]) { continue; }
            let label = fields[1].to_ascii_lowercase();
            let window = match label.as_str() {
                "five hour limit remaining" => "5h",
                "weekly limit" | "weekly limit remaining" | "gemini 4 argon weekly limit" | "gemini 4 argon weekly limit remaining" => "week",
                _ => continue,
            };
            let Some(number) = fields[2].strip_suffix('%').filter(|s| plain_decimal(s)).and_then(|s| s.parse::<f64>().ok()).filter(|v| *v <= 100.0) else { continue; };
            let reset = fields.get(3).filter(|s| parse_timestamp(s).is_some()).map(|s| (*s).to_string());
            Some((fields[0].to_ascii_uppercase(), window, number, reset))
        } else {
            if agy_group(line) { group = line; continue; }
            if group.is_empty() { continue; }
            let Some(window) = agy_window(line) else { continue; };
            let mut portion = vec![*line];
            for next in lines.iter().skip(index + 1).take(4) {
                if agy_group(next) || agy_window(next).is_some() { break; }
                portion.push(next);
            }
            let Some(remaining) = portion.iter().find_map(|line| percentage(line)) else { continue; };
            let reset = portion.iter().find_map(|line| {
                line.to_ascii_lowercase().find("refreshes in ").map(|start| format!("Làm mới sau {}", line[start + 13..].trim()))
            });
            Some((group.to_string(), window, remaining, reset))
        };
        if let Some((group, window, remaining, reset_at)) = parsed {
            let row = QuotaWindow { group, window: window.into(), remaining_pct: Some(remaining), unit: "percent".into(), reset_at };
            if let Some(existing) = windows.iter_mut().find(|w| w.group == row.group && w.window == row.window) { *existing = row; }
            else { windows.push(row); }
        }
    }
    windows
}

// Gregorian civil-date arithmetic keeps these probes independent of timezone
// settings and avoids adding a date/time crate to the locked core.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = year - i64::from(month <= 2);
    let era = year.div_euclid(400);
    let yoe = year - era * 400;
    let mp = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468
}

pub(crate) fn parse_timestamp(value: &str) -> Option<u64> {
    if !value.is_ascii() || value.len() < 20 { return None; }
    let n = |start, end| value.get(start..end)?.parse::<i64>().ok();
    let (year, month, day, hour, minute, second) = (n(0, 4)?, n(5, 7)?, n(8, 10)?, n(11, 13)?, n(14, 16)?, n(17, 19)?);
    if &value[4..5] != "-" || &value[7..8] != "-" || !matches!(&value[10..11], "T" | "t" | " ")
        || &value[13..14] != ":" || &value[16..17] != ":" || !(1..=12).contains(&month) || !(1..=31).contains(&day)
        || !(0..24).contains(&hour) || !(0..60).contains(&minute) || !(0..60).contains(&second) { return None; }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let max_day = match month { 2 => if leap { 29 } else { 28 }, 4 | 6 | 9 | 11 => 30, _ => 31 };
    if day > max_day { return None; }
    let mut tail = &value[19..];
    let mut milliseconds = 0;
    if let Some(fraction) = tail.strip_prefix('.') {
        let end = fraction.find(|c: char| !c.is_ascii_digit()).unwrap_or(fraction.len());
        if end == 0 { return None; }
        let digits = &fraction[..end];
        milliseconds = format!("{digits:0<3}")[..3].parse::<i64>().ok()?;
        tail = &fraction[end..];
    }
    let offset = match tail {
        "Z" | "z" => 0,
        tail if tail.len() == 6 && matches!(&tail[..1], "+" | "-") && &tail[3..4] == ":" => {
            let hours = tail[1..3].parse::<i64>().ok()?;
            let minutes = tail[4..6].parse::<i64>().ok()?;
            if hours > 23 || minutes > 59 { return None; }
            (hours * 60 + minutes) * 60 * if tail.starts_with('-') { -1 } else { 1 }
        }
        _ => return None,
    };
    let seconds = days_from_civil(year, month, day) * 86400 + hour * 3600 + minute * 60 + second - offset;
    u64::try_from(seconds * 1000 + milliseconds).ok()
}

fn format_timestamp(ms: u64) -> String {
    let days = (ms / 86_400_000) as i64 + 719468;
    let era = days.div_euclid(146097);
    let doe = days - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    year += i64::from(month <= 2);
    let year = if year > 9999 { format!("+{year:06}") } else { format!("{year:04}") };
    format!("{year}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z", ms / 3_600_000 % 24, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
}

#[derive(Clone, Debug, PartialEq)]
pub struct CodexRolloutWindow {
    pub window: String,
    pub before_used_pct: f64,
    pub after_used_pct: f64,
    pub before_at: u64,
    pub after_at: u64,
    pub reset_at: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct QuotaWindowInput {
    pub group: String,
    pub window: String,
    pub before_used_pct: f64,
    pub after_used_pct: f64,
    pub before_at: u64,
    pub after_at: u64,
    pub reset_at: Option<u64>,
}

fn find_rollout_file(dir: &Path, suffix: &str, depth: usize) -> Option<PathBuf> {
    if depth > 6 { return None; }
    let mut entries: Vec<_> = fs::read_dir(dir).ok()?.filter_map(Result::ok).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in &entries {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if entry.file_type().ok().is_some_and(|t| t.is_file()) && name.starts_with("rollout-") && name.ends_with(suffix) { return Some(entry.path()); }
    }
    for entry in entries {
        if entry.file_type().ok().is_some_and(|t| t.is_dir() && !t.is_symlink()) {
            if let Some(file) = find_rollout_file(&entry.path(), suffix, depth + 1) { return Some(file); }
        }
    }
    None
}

pub fn read_codex_rollout(session_id: &str, sessions_dir: &Path) -> Option<Vec<CodexRolloutWindow>> {
    use std::io::{BufRead, BufReader};
    if session_id.is_empty() || session_id.contains(['\\', '/']) { return None; }
    let path = find_rollout_file(sessions_dir, &format!("-{session_id}.jsonl"), 0)?;
    let file = fs::File::open(path).ok()?;
    type Observation = (f64, u64, Option<u64>);
    let mut buckets: [(Option<Observation>, Option<Observation>); 2] = [(None, None), (None, None)];
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        let Ok(event) = serde_json::from_str::<Value>(&line) else { continue; };
        if event["type"] != "event_msg" || event["payload"]["type"] != "token_count" { continue; }
        let Some(at) = event["timestamp"].as_str().and_then(parse_timestamp) else { continue; };
        for (index, key) in ["primary", "secondary"].iter().enumerate() {
            let item = &event["payload"]["rate_limits"][key];
            let Some(used) = item["used_percent"].as_f64().filter(|v| v.is_finite()) else { continue; };
            let reset = item["resets_at"].as_f64().filter(|v| v.is_finite() && *v >= 0.0 && *v <= u64::MAX as f64 / 1000.0).map(|v| (v * 1000.0) as u64);
            let observation = (used, at, reset);
            buckets[index].0.get_or_insert(observation);
            buckets[index].1 = Some(observation);
        }
    }
    let windows: Vec<_> = buckets.iter().zip(["5h", "week"]).filter_map(|((first, last), window)| {
        let (first, last) = (first.as_ref()?, last.as_ref()?);
        Some(CodexRolloutWindow { window: window.into(), before_used_pct: first.0, after_used_pct: last.0,
            before_at: first.1, after_at: last.1, reset_at: last.2 })
    }).collect();
    if windows.is_empty() { None } else { Some(windows) }
}

#[derive(Clone, Debug)]
pub struct QuotaSamplingInput {
    pub run_id: String,
    pub agent: String,
    pub model: String,
    pub tokens: u64,
    pub started_at: u64,
    pub ended_at: u64,
    pub overlapping_tokens: u64,
    pub windows: Vec<QuotaWindowInput>,
    pub history: Vec<QuotaSample>,
}

pub fn build_quota_samples(input: &QuotaSamplingInput) -> Vec<QuotaSampleInput> {
    input.windows.iter().map(|window| {
        let raw_delta = window.after_used_pct - window.before_used_pct;
        let total = input.tokens as f64 + input.overlapping_tokens as f64;
        let delta = if total > 0.0 { raw_delta * input.tokens as f64 / total } else { 0.0 };
        let mut reason = if window.reset_at.is_some_and(|reset| reset > window.before_at && reset < window.after_at) { Some("reset") }
            else if raw_delta < 0.0 { Some("negative") } else { None };
        if reason.is_none() && input.tokens > 0 {
            let mut history: Vec<_> = input.history.iter().filter(|s| !s.excluded && s.agent == input.agent && s.model == input.model
                && s.window == window.window && s.tokens > 0).map(|s| s.delta_pct / s.tokens as f64).collect();
            if history.len() >= 3 {
                history.sort_by(f64::total_cmp);
                let middle = history.len() / 2;
                let typical = if history.len() % 2 == 0 { (history[middle - 1] + history[middle]) / 2.0 } else { history[middle] };
                if typical > 0.0 && delta / input.tokens as f64 >= 3.0 * typical { reason = Some("outlier"); }
            }
        }
        QuotaSampleInput { run_id: input.run_id.clone(), agent: input.agent.clone(), model: input.model.clone(), group: window.group.clone(),
            window: window.window.clone(), before_used_pct: window.before_used_pct, after_used_pct: window.after_used_pct,
            delta_pct: delta, tokens: input.tokens, before_at: window.before_at, after_at: window.after_at, reset_at: window.reset_at,
            excluded: reason.is_some(), reason: reason.map(str::to_string) }
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("fleet-quota-{}", crate::core::random_uuid_v4().unwrap()));
            fs::create_dir_all(&dir).unwrap(); Self(dir)
        }
    }
    impl Drop for Temp { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }

    #[test]
    fn codex_quota_data_keeps_only_supported_quota_fields() {
        let payload = json!({"accountId":"private-account", "rateLimitsByLimitId":{
            "codex":{"primary":{"usedPercent":38,"windowDurationMins":300,"resetsAt":1794234004},
                "secondary":{"usedPercent":0,"windowDurationMins":10080,"resetsAt":null},"resetCreditId":"private-credit-id"},
            "other":{"primary":{"usedPercent":100,"windowDurationMins":300}},
            "bad id":{"primary":{"usedPercent":10,"windowDurationMins":300}},
            "eyJ-hidden":{"primary":{"usedPercent":10,"windowDurationMins":300}},
            "sk-hidden":{"primary":{"usedPercent":10,"windowDurationMins":300}},
            "unsupported":{"primary":{"usedPercent":10,"windowDurationMins":30}},
            "invalid":{"primary":{"usedPercent":101,"windowDurationMins":300}}
        },"rateLimits":{"credits":{"balance":"12.5","secret":"private-secret"}}});
        let data = codex_quota_data(&payload);
        assert_eq!(data.windows.len(), 3); assert_eq!(data.credits, Some(12.5));
        let primary = data.windows.iter().find(|w| w.group == "Codex" && w.window == "5h").unwrap();
        assert_eq!(primary.remaining_pct, Some(62.0)); assert_eq!(primary.reset_at.as_deref(), Some("2026-11-09T14:20:04.000Z"));
        let serialized = serde_json::to_string(&data).unwrap();
        for sensitive in ["private-", "accountId", "resetCreditId", "eyJ", "sk-"] { assert!(!serialized.contains(sensitive)); }
        let fallback = codex_quota_data(&json!({"rateLimits":{"primary":{"usedPercent":100,"windowDurationMins":300},"credits":{"balance":0}}}));
        assert_eq!(fallback.windows[0].remaining_pct, Some(0.0)); assert_eq!(fallback.credits, Some(0.0));
        assert!(codex_quota_data(&json!({})).windows.is_empty());
        for balance in [json!(-1), json!("-1"), json!("1e3"), json!("NaN"), json!(null)] {
            assert_eq!(codex_quota_data(&json!({"rateLimits":{"credits":{"balance":balance}}})).credits, None);
        }
    }

    #[test]
    fn codex_status_fixture_and_sanitized_rpc_parse_to_windows() {
        let text = include_str!("../../../../../server/adapters/__fixtures__/codex/dashboard-status.txt");
        let windows = parse_codex_status(text);
        assert_eq!(windows.len(), 2); assert_eq!(windows[0].window, "5h"); assert_eq!(windows[0].remaining_pct, Some(38.0));
        assert_eq!(windows[0].reset_at.as_deref(), Some("8:30 PM")); assert_eq!(windows[1].window, "week");
        let data = CodexQuotaData { windows:windows.clone(), credits:None };
        assert_eq!(parse_codex_status(&serde_json::to_string(&data).unwrap()), windows);
        assert!(parse_codex_status("5h limit: 101% left\nWeekly limit: -2% left").is_empty());
        assert_eq!(parse_codex_status("\x1b[32m5h limit: 0% left\x1b[0m")[0].remaining_pct, Some(0.0));
        assert_eq!(parse_codex_status("5h limit:███85% left")[0].remaining_pct, Some(85.0));
        assert_eq!(parse_codex_status("5h    limit:███85%left (resets 8:30 PM)")[0].reset_at.as_deref(), Some("8:30 PM"));
        assert!(parse_codex_status("5h\nWeekly\nunknown").is_empty());
    }

    #[test]
    fn agy_print_fixture_and_tui_keep_all_groups_separate() {
        let usage = include_str!("../../../../../server/adapters/__fixtures__/agy/print-usage-1.5.8.txt");
        let credits = include_str!("../../../../../server/adapters/__fixtures__/agy/print-credits-1.5.8.txt");
        let windows = parse_agy_status(&format!("{usage}\n{credits}"));
        assert_eq!(windows.len(), 5);
        assert_eq!(windows[0].group, "GEMINI MODELS"); assert_eq!(windows[0].window, "week"); assert_eq!(windows[0].remaining_pct, Some(62.0));
        assert_eq!(windows[1].window, "5h"); assert_eq!(windows[1].remaining_pct, Some(85.0));
        assert_eq!(windows[3].remaining_pct, Some(100.0)); assert_eq!(windows[4].group, "GEMINI 4 ARGON");
        assert_eq!(windows[4].remaining_pct, Some(7.0));
        assert_eq!(windows[4].reset_at.as_deref(), Some("2026-11-18T14:59:38Z"));
        let tui = "GEMINI MODELS\nFive Hour Limit Remaining\n80%\nRefreshes in 2h\nWeekly Limit Remaining\n42%\nRefreshes in 3d\nCLAUDE AND GPT MODELS\nWeekly Limit Remaining\n20%\n";
        let windows = parse_agy_status(tui); assert_eq!(windows.len(), 3);
        assert_eq!(windows[0].reset_at.as_deref(), Some("Làm mới sau 2h")); assert_eq!(windows[1].remaining_pct, Some(42.0));
        assert!(parse_agy_status("Unknown\tWeekly Limit Remaining\t20%\nGEMINI MODELS\tWeekly Limit Remaining\t101%").is_empty());
    }

    #[test]
    fn rollout_fixture_first_last_and_bounded_depth() {
        let temp = Temp::new(); let day = temp.0.join("2026/11/09"); fs::create_dir_all(&day).unwrap();
        let fixture = include_str!("../../../../../server/adapters/__fixtures__/codex/rollout-sample.jsonl");
        fs::write(day.join("rollout-2026-11-09-sess.jsonl"), format!("{{torn\n{fixture}\n{{invalid")).unwrap();
        let windows = read_codex_rollout("sess", &temp.0).unwrap(); assert_eq!(windows.len(), 2);
        assert_eq!((windows[0].before_used_pct, windows[0].after_used_pct), (37.0, 44.0));
        assert_eq!((windows[1].before_used_pct, windows[1].after_used_pct), (76.0, 78.5));
        assert_eq!(windows[0].before_at, parse_timestamp("2026-11-09T08:00:00Z").unwrap());
        assert_eq!(windows[0].after_at, parse_timestamp("2026-11-09T08:20:00Z").unwrap());
        assert_eq!(windows[0].reset_at, Some(1794234004 * 1000));
        for id in ["", "missing", "../sess", "a\\sess"] { assert!(read_codex_rollout(id, &temp.0).is_none()); }
        let level6 = temp.0.join("a/b/c/d/e/f"); fs::create_dir_all(&level6).unwrap();
        fs::write(level6.join("rollout-at-six.jsonl"), fixture).unwrap(); assert!(read_codex_rollout("six", &temp.0).is_some());
        let level7 = level6.join("g"); fs::create_dir_all(&level7).unwrap();
        fs::write(level7.join("rollout-at-seven.jsonl"), fixture).unwrap(); assert!(read_codex_rollout("seven", &temp.0).is_none());
    }

    fn window(before: f64, after: f64, reset: Option<u64>) -> QuotaWindowInput {
        QuotaWindowInput { group:"Codex".into(), window:"5h".into(), before_used_pct:before, after_used_pct:after,
            before_at:1000, after_at:2000, reset_at:reset }
    }
    fn input() -> QuotaSamplingInput {
        QuotaSamplingInput { run_id:"run".into(), agent:"codex".into(), model:"gpt".into(), tokens:100,
            started_at:1000, ended_at:2000, overlapping_tokens:300, windows:vec![window(10.0, 14.0, None)], history:Vec::new() }
    }

    #[test]
    fn samples_split_overlapping_tokens_and_keep_zero_real() {
        let mut input = input(); let samples = build_quota_samples(&input);
        assert_eq!(samples[0].delta_pct, 1.0); assert!(!samples[0].excluded); assert_eq!(samples[0].reason, None);
        input.tokens = 0; input.overlapping_tokens = 0;
        assert_eq!(build_quota_samples(&input)[0].delta_pct, 0.0);
    }

    #[test]
    fn samples_exclude_reset_negative_and_at_least_three_times_median() {
        let mut input = input(); input.overlapping_tokens = 0;
        input.history = (0..3).map(|i| QuotaSample { id:format!("h{i}"), run_id:format!("h{i}"), agent:"codex".into(), model:"gpt".into(), group:"Codex".into(),
            window:"5h".into(), before_used_pct:0.0, after_used_pct:1.0, delta_pct:1.0, tokens:100,
            before_at:0, after_at:100, reset_at:None, excluded:false, reason:None }).collect();
        input.windows = vec![window(50.0, 48.0, Some(1500)), window(50.0, 48.0, None), window(10.0, 13.0, None), window(10.0, 12.0, None)];
        let samples = build_quota_samples(&input);
        assert_eq!(samples.iter().map(|s| s.reason.as_deref()).collect::<Vec<_>>(), [Some("reset"), Some("negative"), Some("outlier"), None]);
        input.history[0].excluded = true; assert!(!build_quota_samples(&input)[2].excluded);
        input.history[0].excluded = false; input.history[0].model = "another".into(); assert!(!build_quota_samples(&input)[2].excluded);
        input.windows = vec![window(10.0, 10.0, Some(1000)), window(10.0, 10.0, Some(2000))];
        assert!(build_quota_samples(&input).iter().all(|s| !s.excluded));
    }

    #[test]
    fn timestamps_support_fraction_timezone_and_leap_day() {
        assert_eq!(parse_timestamp("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_timestamp("2026-11-09T08:00:00Z"), parse_timestamp("2026-11-09T15:00:00+07:00"));
        assert_eq!(parse_timestamp("2026-11-09T08:00:00.1Z"), parse_timestamp("2026-11-09T08:00:00Z").map(|n| n + 100));
        assert!(parse_timestamp("2024-02-29T00:00:00Z").is_some()); assert!(parse_timestamp("2026-02-29T00:00:00Z").is_none());
        for value in ["bad", "2026-13-01T00:00:00Z", "2026-11-09T25:00:00Z", "2026-11-09T08:00:00+99:00"] { assert!(parse_timestamp(value).is_none()); }
        for ms in [0, 1, 1794211200123, 951782400000] { assert_eq!(parse_timestamp(&format_timestamp(ms)), Some(ms)); }
    }

    #[test]
    fn agy_version_gate_and_auth_markers_are_read_only() {
        for version in ["1.5.8", "agy 1.5.9", "1.6.0", "2.0.0"] { assert!(supports_agy_reports(version)); }
        for version in ["", "garbage", "1.5.7", "1.4.99", "0.9.0"] { assert!(!supports_agy_reports(version)); }
        let temp = Temp::new(); let paths = CorePaths { data_dir:temp.0.clone() };
        let reports = agy_status_reports("missing.exe", &paths, "1.5.7", false);
        assert_eq!(reports.len(), 1); assert!(!reports[0].ok); assert!(!paths.data_dir.join("status-workspaces").exists());
        for text in ["Waiting for Authentication", "please log in", "OAuth https://invalid.example"] { assert!(auth_required(text)); }
        assert!(!auth_required("Weekly Limit Remaining 62%"));
    }

    fn powershell(script: &str) -> Command {
        let mut cmd = Command::new("powershell.exe");
        cmd.args(["-NoProfile", "-NonInteractive", "-Command", script]); cmd
    }

    #[test]
    fn bounded_probe_drains_both_pipes_and_kills_on_auth_timeout_or_overflow() {
        let mut cmd = powershell("[Console]::Out.Write('hello'); [Console]::Error.Write('discarded')");
        let output = run_probe(&mut cmd, Duration::from_secs(5), 64_000, true).unwrap();
        assert!(output.ok); assert_eq!(output.stdout, "hello"); assert_eq!(output.exit_code, Some(0));
        let mut cmd = powershell("[Console]::Out.Write('Waiting for authentication'); [Console]::Out.Flush(); Start-Sleep -Seconds 30");
        let start = Instant::now(); let output = run_probe(&mut cmd, Duration::from_secs(5), 64_000, true).unwrap();
        assert!(output.auth_required); assert!(output.stdout.is_empty()); assert!(start.elapsed() < Duration::from_secs(5));
        let mut cmd = powershell("Start-Sleep -Seconds 30");
        let output = run_probe(&mut cmd, Duration::from_millis(100), 64_000, false).unwrap(); assert!(output.timed_out); assert!(!output.ok);
        let mut cmd = powershell("[Console]::Out.Write(('x' * 10000)); Start-Sleep -Seconds 30");
        let output = run_probe(&mut cmd, Duration::from_secs(5), 32, false).unwrap(); assert!(!output.ok); assert!(output.stdout.len() <= 32);
    }

    #[test]
    fn probe_job_kills_detached_descendants_without_touching_unrelated_process() {
        let mut unrelated = spawn_probe(&mut powershell("Start-Sleep -Seconds 30")).unwrap();
        let mut command = powershell("$p = Start-Process powershell.exe -WindowStyle Hidden -ArgumentList '-NoProfile -NonInteractive -Command Start-Sleep -Seconds 30' -PassThru; [Console]::Out.WriteLine($p.Id); [Console]::Out.Flush(); Start-Sleep -Seconds 30");
        let mut child = spawn_probe(&mut command).unwrap(); let root = child.child.id();
        child.child.stdin.take();
        let rx = probe_chunks(&mut child);
        let (_, chunk) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let descendant = String::from_utf8_lossy(&chunk).trim().parse::<u32>().unwrap();
        assert!(crate::win_pty::is_pid_alive(descendant));
        child.stop();
        let deadline = Instant::now() + Duration::from_secs(2);
        while crate::win_pty::is_pid_alive(descendant) && Instant::now() < deadline { std::thread::sleep(Duration::from_millis(10)); }
        assert!(!crate::win_pty::is_pid_alive(root)); assert!(!crate::win_pty::is_pid_alive(descendant));
        assert!(unrelated.child.try_wait().unwrap().is_none()); unrelated.stop();
    }

    #[test]
    fn codex_rpc_handshake_fragmented_reply_redaction_and_timeout() {
        let script = r#"
            $init = [Console]::ReadLine() | ConvertFrom-Json
            if ($init.method -ne 'initialize' -or $init.id -ne 1) { exit 2 }
            [Console]::Out.WriteLine('{"id":1,"result":{}}'); [Console]::Out.Flush()
            $ready = [Console]::ReadLine() | ConvertFrom-Json
            $read = [Console]::ReadLine() | ConvertFrom-Json
            if ($ready.method -ne 'initialized' -or $read.method -ne 'account/rateLimits/read' -or $read.id -ne 2) { exit 3 }
            [Console]::Out.Write('{"id":2,"result":'); [Console]::Out.Flush()
            Start-Sleep -Milliseconds 10
            [Console]::Out.WriteLine('{"rateLimits":{"primary":{"usedPercent":100,"windowDurationMins":300},"credits":{"balance":"0"}},"accountId":"private-account"}}')
            [Console]::Error.Write('private-stderr'); [Console]::Out.Flush()
            Start-Sleep -Seconds 30
        "#;
        let result = codex_status_command(&mut powershell(script), Duration::from_secs(5));
        assert!(result.ok); assert_eq!(result.exit_code, Some(0));
        let data: CodexQuotaData = serde_json::from_str(&result.stdout).unwrap();
        assert_eq!(data.windows[0].remaining_pct, Some(0.0)); assert_eq!(data.credits, Some(0.0));
        assert!(!format!("{result:?}").contains("private-"));
        let start = Instant::now();
        let result = codex_status_command(&mut powershell("Start-Sleep -Seconds 30"), Duration::from_millis(100));
        assert!(!result.ok); assert!(result.stdout.is_empty()); assert!(start.elapsed() < Duration::from_secs(2));
    }
}
