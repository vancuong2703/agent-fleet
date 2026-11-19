//! Headless execution independent of concrete adapters. Wave 2 supplies a spec
//! and fresh metadata-wrapped parser/meter factories for each startup attempt.
#![allow(dead_code)]

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use serde_json::Value;
use serde_json::json;
use std::{collections::HashSet, io::{self, Read, Write}, path::{Path, PathBuf},
    sync::{atomic::Ordering, mpsc}, thread, time::{Duration, Instant}};
use crate::core::adapters::{HeadlessSpec, LineParser};
use crate::win_pty::{JobPipedChild, spawn_piped_in_job, spawn_piped_command_line_in_job};

#[derive(Clone, Debug)]
pub struct RunOutcome {
    pub status: String,
    pub exit_code: Option<i64>,
    pub final_message: Option<String>,
    pub error_category: Option<String>,
    pub session_id: Option<String>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
    pub check_passed: Option<bool>,
    pub quota_reset_at: Option<u64>,
    pub quota_reset_text: Option<String>,
}

impl Default for RunOutcome {
    fn default() -> Self {
        Self {
            status: "failed".to_string(),
            exit_code: None,
            final_message: None,
            error_category: None,
            session_id: None,
            input_tokens: None,
            output_tokens: None,
            cost_usd: None,
            check_passed: None,
            quota_reset_at: None,
            quota_reset_text: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct RunnerTimeouts {
    pub total_ms: u64,
    pub idle_ms: u64,
    pub network_ms: Option<u64>,
}

pub struct RunAttemptContext<'a> {
    pub agent: &'a str,
    pub bin: &'a str,
    pub extra_args: &'a [String],
    pub brief: &'a str,
    pub prompt: Option<&'a str>,
    pub brief_file: &'a str,
    pub cwd: &'a str,
    pub session_id: Option<&'a str>,
    pub check_cmd: Option<&'a str>,
    pub timeouts: RunnerTimeouts,
    pub aborted: Arc<AtomicBool>,
    pub on_spawn: &'a mut dyn FnMut(u32, crate::win_pty::JobGuard),
    pub on_event: &'a mut dyn FnMut(Value),
}

pub type LineMeter = Box<dyn FnMut(&str) -> Vec<Value> + Send>;

/// The context remains the Wave 0 contract. Supplying factories here avoids a
/// dependency on the adapter registry or token meter being built in Wave 1A/1C.
pub struct RunAttemptInput<'a> {
    pub context: RunAttemptContext<'a>,
    pub headless_spec: HeadlessSpec,
    pub parser_factory: Box<dyn FnMut() -> Box<dyn LineParser> + 'a>,
    pub meter_factory: Option<Box<dyn FnMut() -> LineMeter + 'a>>,
    pub selected_model: Option<&'a str>,
    pub retry_on_qoder_auto_fallback: bool,
    pub is_opencode: bool,
}

pub const MAX_QODER_MODEL_FALLBACK_RETRIES: usize = 2;
const PROGRESS_KINDS: &[&str] = &["message", "command", "file_edit", "tool", "check", "status"];

// Stream text and check output are untrusted CLI output. Apply the same token
// shapes as dsh_bridge before anything reaches the service's JSONL callback.
fn redact_text(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    while cursor < bytes.len() {
        let rest = &text[cursor..];
        let jwt = rest.starts_with("eyJ");
        let key = rest.starts_with("sk-");
        if jwt || key {
            let count = bytes[cursor + 3..].iter().take_while(|b|
                b.is_ascii_alphanumeric() || matches!(**b, b'_' | b'-') || (jwt && **b == b'.')).count();
            if count >= if jwt { 15 } else { 10 } {
                out.push_str("[redacted]"); cursor += 3 + count; continue;
            }
        }
        if rest.get(..13).is_some_and(|s| s.eq_ignore_ascii_case("authorization")) {
            let tail = &rest[13..];
            if tail.trim_start().starts_with(':') || tail.starts_with("\":") {
                let end = rest.find(['\r', '\n']).unwrap_or(rest.len());
                out.push_str("[redacted header]"); cursor += end; continue;
            }
        }
        let ch = rest.chars().next().expect("nonempty remainder");
        out.push(ch); cursor += ch.len_utf8();
    }
    out
}

fn redact_event(event: &mut Value) {
    match event {
        Value::String(text) => *text = redact_text(text),
        Value::Array(values) => for value in values { redact_event(value); },
        Value::Object(fields) => for (key, value) in fields {
            if key.eq_ignore_ascii_case("authorization") { *value = json!("[redacted]"); }
            else { redact_event(value); }
        },
        _ => {}
    }
}

fn network_command(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    let bytes = text.as_bytes();
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    for name in ["curl", "wget", "invoke-webrequest", "iwr", "invoke-restmethod", "irm", "start-bitstransfer", "aria2c"] {
        for (start, _) in text.match_indices(name) {
            if start > 0 && (word(bytes[start - 1]) || matches!(bytes[start - 1], b'.' | b'-')) { continue; }
            let mut end = start + name.len();
            if text[end..].starts_with(".exe") { end += 4; }
            if end == bytes.len() || (!word(bytes[end]) && bytes[end] != b'-') { return true; }
        }
    }
    false
}

fn started_network_step(event: &Value) -> Option<&str> {
    let text = match event["kind"].as_str()? {
        "command" if event.get("exitCode").is_none() => event["cmd"].as_str()?,
        "tool" => {
            let name = event["name"].as_str()?.to_ascii_lowercase();
            if !["bash", "shell", "powershell", "pwsh", "run_command", "runcommand", "execute_command", "executecommand"].contains(&name.as_str()) { return None; }
            event["detail"].as_str()?
        }
        _ => return None,
    };
    network_command(text).then_some(text)
}

struct AttemptState<'a> {
    outcome: RunOutcome,
    on_event: &'a mut dyn FnMut(Value),
    usage_ids: HashSet<String>,
    current_model: Option<String>,
    current_provider: Option<String>,
    last_error: Option<String>,
    stopped: Option<&'static str>,
    system_error: Option<String>,
    network: Option<(Instant, String)>,
    started: Instant,
    warned: bool,
    warn_enabled: bool,
    timeouts: RunnerTimeouts,
}

impl AttemptState<'_> {
    fn emit(&mut self, mut event: Value) {
        redact_event(&mut event);
        let kind = event["kind"].as_str().unwrap_or("").to_owned();
        if kind == "model" {
            self.current_model = event["model"].as_str().map(str::to_owned);
            self.current_provider = event["provider"].as_str().map(str::to_owned);
        } else if kind == "usage" && event["model"].as_str().is_none_or(str::is_empty)
            && event["usageScope"] != "cumulative" {
            if let Some(model) = &self.current_model {
                event["model"] = json!(model);
                if let Some(provider) = &self.current_provider { event["provider"] = json!(provider); }
            }
        }
        if PROGRESS_KINDS.contains(&kind.as_str()) {
            self.network = None;
            if self.timeouts.network_ms.is_some_and(|n| n > 0) && self.stopped.is_none() {
                if let Some(cmd) = started_network_step(&event) {
                    let mut preview: String = cmd.chars().take(120).collect();
                    if cmd.chars().count() > 120 { preview.push('…'); }
                    self.network = Some((Instant::now(), preview));
                }
            }
        }
        match kind.as_str() {
            "error" => {
                self.last_error = Some(event["category"].as_str().unwrap_or("agent").to_owned());
                if event["category"] == "quota" {
                    self.outcome.quota_reset_at = event["resetAt"].as_u64();
                    self.outcome.quota_reset_text = event["resetText"].as_str().map(str::to_owned);
                }
            }
            "session" => self.outcome.session_id = event["id"].as_str().map(str::to_owned),
            "message" => self.outcome.final_message = event["text"].as_str().map(str::to_owned),
            "usage" if event["attributionOnly"] != true => {
                let scope = event["usageScope"].as_str().unwrap_or("delta");
                let duplicate = event["usageId"].as_str().filter(|s| !s.is_empty()).is_some_and(|id| {
                    !self.usage_ids.insert(format!("{}/{}/{}/{}",
                        event["provider"].as_str().unwrap_or(""), event["model"].as_str().unwrap_or(""), scope, id))
                });
                if !duplicate {
                    let cumulative = scope == "cumulative";
                    for (name, total) in [("inputTokens", &mut self.outcome.input_tokens),
                        ("outputTokens", &mut self.outcome.output_tokens)] {
                        if let Some(value) = event[name].as_u64() {
                            *total = Some(if cumulative { value } else { total.unwrap_or(0).saturating_add(value) });
                        }
                    }
                    if let Some(value) = event["costUsd"].as_f64().filter(|n| n.is_finite() && *n >= 0.0) {
                        self.outcome.cost_usd = Some(if cumulative { value } else { self.outcome.cost_usd.unwrap_or(0.0) + value });
                    }
                }
            }
            _ => {}
        }
        (self.on_event)(event);
    }

    fn tick(&mut self, aborted: &AtomicBool, last_line: Instant, running: bool) {
        if self.stopped.is_some() || self.system_error.is_some() { return; }
        if aborted.load(Ordering::SeqCst) { self.stopped = Some("interrupted"); return; }
        let elapsed = self.started.elapsed().as_millis();
        let total = self.timeouts.total_ms;
        let warn_delay = total as u128 * 8 / 10;
        if total >= 100 && self.warn_enabled && !self.warned && elapsed >= warn_delay {
            self.warned = true;
            let remaining = total - warn_delay as u64;
            self.emit(json!({"kind":"warning", "code":"timeout_approaching", "remainingMs":remaining,
                "text":format!("Cảnh báo: còn khoảng {} phút ({}s), hãy chạy kiểm tra và commit ngay.",
                    ((remaining as f64 / 60000.0).round() as u64).max(1), (remaining as f64 / 1000.0).round() as u64)}));
        }
        if total > 0 && elapsed >= total as u128 { self.stopped = Some("timeout"); return; }
        if !running { return; }
        if last_line.elapsed().as_millis() >= self.timeouts.idle_ms as u128 {
            self.stopped = Some("timeout"); return;
        }
        if let (Some((started, cmd)), Some(ms)) = (&self.network, self.timeouts.network_ms) {
            if ms > 0 && started.elapsed().as_millis() >= ms as u128 {
                let minutes = ((ms as f64 / 60000.0) * 100.0).round() / 100.0;
                let text = format!("Lệnh mạng không phản hồi sau {minutes} phút: {cmd}");
                self.emit(json!({"kind":"error", "category":"system", "text":text}));
                self.stopped = Some("timeout");
            }
        }
    }
}

fn sandbox_env_overrides(cwd: &Path) -> io::Result<Vec<(String, String)>> {
    let base = cwd.join(".fleet-tmp");
    for sub in ["tmp", "npm-cache", "vite-cache"] { std::fs::create_dir_all(base.join(sub))?; }
    Ok([("TMP", "tmp"), ("TEMP", "tmp"), ("TMPDIR", "tmp"),
        ("npm_config_cache", "npm-cache"), ("NPM_CONFIG_CACHE", "npm-cache"), ("VITE_CACHE_DIR", "vite-cache")]
        .into_iter().map(|(key, sub)| (key.to_owned(), base.join(sub).to_string_lossy().into_owned())).collect())
}

// Peek before reading: each pipe has exactly one reader, so reads never block.
// This lets the drain deadline stop threads even if an inherited pipe stays open.
#[link(name = "kernel32")]
unsafe extern "system" {
    fn PeekNamedPipe(pipe: *mut std::ffi::c_void, buffer: *mut std::ffi::c_void,
        size: u32, read: *mut u32, available: *mut u32, left: *mut u32) -> i32;
}

enum IoEvent { Chunk(usize, Vec<u8>), Error(io::Error), Done(usize) }

struct PipeReaders {
    stop: Arc<AtomicBool>,
    threads: Vec<thread::JoinHandle<()>>,
}
impl Drop for PipeReaders {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        for handle in self.threads.drain(..) { let _ = handle.join(); }
    }
}

fn pipe_reader(mut file: std::fs::File, stream: usize, sender: mpsc::Sender<IoEvent>,
    stop: Arc<AtomicBool>) -> io::Result<thread::JoinHandle<()>> {
    use std::os::windows::io::AsRawHandle;
    thread::Builder::new().name(format!("fleet-pipe-{stream}")).spawn(move || {
        let mut buffer = [0u8; 8192];
        while !stop.load(Ordering::SeqCst) {
            let mut available = 0;
            if unsafe { PeekNamedPipe(file.as_raw_handle(), std::ptr::null_mut(), 0,
                std::ptr::null_mut(), &mut available, std::ptr::null_mut()) } == 0 {
                let error = io::Error::last_os_error();
                if error.kind() != io::ErrorKind::BrokenPipe {
                    let _ = sender.send(IoEvent::Error(error));
                }
                break;
            }
            if available == 0 { thread::sleep(Duration::from_millis(5)); continue; }
            let count = available.min(buffer.len() as u32) as usize;
            match file.read(&mut buffer[..count]) {
                Ok(0) => break,
                Ok(n) => if sender.send(IoEvent::Chunk(stream, buffer[..n].to_vec())).is_err() { break; },
                Err(e) if e.kind() == io::ErrorKind::BrokenPipe => break,
                Err(e) => { let _ = sender.send(IoEvent::Error(e)); break; }
            }
        }
        let _ = sender.send(IoEvent::Done(stream));
    })
}

fn append_limited(output: &mut String, text: &str) {
    let text = redact_text(text);
    let mut used = output.encode_utf16().count();
    for ch in text.chars() {
        used += ch.len_utf16();
        if used > 20_000 { break; }
        output.push(ch);
    }
}

/// A single owned process. Timers continue through checkCmd and across retries.
fn execute(state: &mut AttemptState<'_>, mut child: JobPipedChild,
    stdin: Option<&str>, aborted: &AtomicBool, is_opencode: bool, started_at: u64,
    mut on_line: impl FnMut(&mut AttemptState<'_>, &str, &str) -> bool,
    mut output: Option<&mut String>) -> io::Result<(Option<i64>, bool)> {
    let (sender, receiver) = mpsc::channel();
    let mut readers = PipeReaders { stop: Arc::new(AtomicBool::new(false)), threads: Vec::new() };
    for (stream, file) in [child.stdout.take(), child.stderr.take()].into_iter().enumerate() {
        readers.threads.push(pipe_reader(file.expect("piped output"), stream, sender.clone(), readers.stop.clone())?);
    }
    let writer = if let Some(mut file) = child.stdin.take() {
        let input = stdin.unwrap_or("").as_bytes().to_vec();
        let tx = sender.clone();
        Some(thread::Builder::new().name("fleet-stdin".to_owned()).spawn(move || {
            if let Err(e) = file.write_all(&input) {
                if e.kind() != io::ErrorKind::BrokenPipe && e.raw_os_error() != Some(232) {
                    let _ = tx.send(IoEvent::Error(e));
                }
            }
        })?)
    } else { None };
    drop(sender);
    let mut pending = [Vec::new(), Vec::new()];
    let mut done = 0;
    let mut last_line = Instant::now();
    let mut exited = None;
    let mut exit_code = None;
    let mut retry = false;
    let mut killed = false;
    loop {
        if exited.is_none() {
            if let Some(code) = child.try_wait()? { exit_code = Some(code as i64); exited = Some(Instant::now()); }
        }
        state.tick(aborted, last_line, exited.is_none());
        if (retry || state.stopped.is_some() || state.system_error.is_some()) && !killed {
            child.terminate(1)?;
            killed = true;
        }
        if exited.is_some_and(|time| done >= 2 || time.elapsed() >= Duration::from_secs(2)) { break; }
        match receiver.recv_timeout(Duration::from_millis(5)) {
            Ok(IoEvent::Chunk(stream, chunk)) => {
                pending[stream].extend(chunk);
                while let Some(end) = pending[stream].iter().position(|b| *b == b'\n') {
                    let bytes: Vec<_> = pending[stream].drain(..=end).collect();
                    if let Some(out) = output.as_deref_mut() { append_limited(out, &String::from_utf8_lossy(&bytes)); }
                    let line = String::from_utf8_lossy(&bytes[..bytes.len() - 1]);
                    let line = line.strip_suffix('\r').unwrap_or(&line);
                    last_line = Instant::now();
                    if !retry { retry = on_line(state, line, if stream == 0 { "stdout" } else { "stderr" }); }
                }
            }
            Ok(IoEvent::Error(error)) => state.system_error = Some(error.to_string()),
            Ok(IoEvent::Done(stream)) => {
                done += 1;
                if !pending[stream].is_empty() {
                    let bytes = std::mem::take(&mut pending[stream]);
                    let line = String::from_utf8_lossy(&bytes);
                    last_line = Instant::now();
                    if let Some(out) = output.as_deref_mut() { append_limited(out, &line); }
                    if !retry { retry = on_line(state, line.strip_suffix('\r').unwrap_or(&line), if stream == 0 { "stdout" } else { "stderr" }); }
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => { done = 2; thread::sleep(Duration::from_millis(5)); }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
    drop(readers);
    // Include chunks queued just before the deadline; reader threads are joined.
    for event in receiver.try_iter() {
        match event {
            IoEvent::Chunk(stream, bytes) => pending[stream].extend(bytes),
            IoEvent::Error(e) => state.system_error = Some(e.to_string()),
            IoEvent::Done(_) => {}
        }
    }
    for (stream, bytes) in pending.into_iter().enumerate() {
        if bytes.is_empty() { continue; }
        let text = String::from_utf8_lossy(&bytes);
        if let Some(out) = output.as_deref_mut() { append_limited(out, &text); }
        for line in text.split_terminator('\n') {
            if !retry { retry = on_line(state, line.strip_suffix('\r').unwrap_or(line), if stream == 0 { "stdout" } else { "stderr" }); }
        }
    }
    state.network = None;
    // Always release helpers before checking or returning, even if the service
    // retained a duplicate job handle in on_spawn.
    child.terminate(1)?;
    if is_opencode {
        crate::core::process::cleanup_process_tree(child.pid, started_at)
            .map_err(|e| io::Error::other(format!("OpenCode process cleanup failed: {e}")))?;
    }
    if let Some(writer) = writer { let _ = writer.join(); }
    Ok((exit_code, retry))
}

pub fn run_attempt(mut input: RunAttemptInput<'_>) -> RunOutcome {
    let ctx = &mut input.context;
    let mut state = AttemptState {
        outcome: RunOutcome { session_id: ctx.session_id.map(str::to_owned), ..RunOutcome::default() },
        on_event: ctx.on_event, usage_ids: HashSet::new(), current_model: None, current_provider: None,
        last_error: None, stopped: None, system_error: None, network: None, started: Instant::now(),
        warned: false, warn_enabled: true, timeouts: ctx.timeouts.clone(),
    };
    state.emit(json!({"kind":"status", "status":"running"}));
    if let Some(model) = input.selected_model { state.emit(json!({"kind":"model", "model":model, "source":"configured"})); }
    let run = (|| -> io::Result<()> {
        let cwd = std::path::absolute(ctx.cwd)?;
        let mut env = sandbox_env_overrides(&cwd)?;
        env.extend(input.headless_spec.env.clone());
        env.push(("PWD".to_owned(), cwd.to_string_lossy().into_owned()));
        for (key, value) in &input.headless_spec.env {
            if key.eq_ignore_ascii_case("npm_config_cache") { std::fs::create_dir_all(value)?; }
        }
        let brief = PathBuf::from(ctx.brief_file);
        let brief = if brief.is_absolute() { brief } else { cwd.join(brief) };
        if let Some(parent) = brief.parent() { std::fs::create_dir_all(parent)?; }
        std::fs::write(brief, ctx.brief)?;
        if ctx.aborted.load(Ordering::SeqCst) { state.stopped = Some("interrupted"); return Ok(()); }
        let guard = input.retry_on_qoder_auto_fallback && input.selected_model
            .is_some_and(|m| !m.eq_ignore_ascii_case("auto"));
        let attempts = if guard { MAX_QODER_MODEL_FALLBACK_RETRIES + 1 } else { 1 };
        state.started = Instant::now();
        for attempt in 0..attempts {
            state.tick(&ctx.aborted, Instant::now(), false);
            if state.stopped.is_some() { break; }
            let mut parser = (input.parser_factory)();
            let mut meter = input.meter_factory.as_mut().map(|factory| factory());
            let spec = &input.headless_spec;
            let started_at = crate::core::now_ms();
            let child = spawn_piped_in_job(&spec.cmd, &spec.args, &cwd, &env)?;
            (ctx.on_spawn)(child.pid, child.duplicate_job()?);
            let selected = input.selected_model.unwrap_or("");
            let (code, retry) = execute(&mut state, child, spec.stdin.as_deref(), &ctx.aborted,
                input.is_opencode, started_at, |state, line, stream| {
                    let aggregate = ctx.agent == "qodercli" && serde_json::from_str::<Value>(line)
                        .ok().is_some_and(|v| v["type"] == "result");
                    for mut event in parser.parse(line, stream) {
                        if guard && event["kind"] == "model" && event["source"] == "reported"
                            && event["model"].as_str().is_some_and(|m| m.eq_ignore_ascii_case("auto")) {
                            if attempt + 1 < attempts {
                                state.emit(json!({"kind":"warning", "code":"model_mismatch", "text":format!(
                                    "Qoder rơi về model \"auto\" thay vì \"{selected}\" khi khởi động (lần {}/{}); đang dừng sớm và thử lại...", attempt + 1, attempts)}));
                            } else { state.emit(event); }
                            return true;
                        }
                        if aggregate && event["kind"] == "usage" { event["usageScope"] = json!("cumulative"); }
                        state.emit(event);
                    }
                    if stream == "stdout" {
                        if let Some(meter) = &mut meter { for event in meter(line) { state.emit(event); } }
                    }
                    false
                }, None)?;
            state.outcome.exit_code = code;
            if retry && state.stopped.is_none() && state.system_error.is_none() {
                if attempt + 1 < attempts {
                    state.current_model = input.selected_model.map(str::to_owned);
                    state.current_provider = None;
                    continue;
                }
                state.emit(json!({"kind":"error", "category":"agent", "text":format!(
                    "Qoder rơi về model \"auto\" thay vì \"{selected}\" sau {attempts} lần thử khởi động.")}));
                state.outcome.exit_code = Some(1);
            }
            break;
        }
        state.warn_enabled = false;
        if state.stopped.is_none() && state.system_error.is_none() && state.outcome.exit_code == Some(0) {
            if let Some(cmd) = ctx.check_cmd {
                // Direct CreateProcessW is the equivalent of CommandExt::raw_arg:
                // cmd /s must receive its outer quotes verbatim, without CRT escaping.
                let line = format!("cmd.exe /d /s /c \"{cmd}\"");
                let mut output = String::new();
                let result = spawn_piped_command_line_in_job(&line, &cwd, &env).and_then(|child|
                    execute(&mut state, child, None, &ctx.aborted, false,
                        crate::core::now_ms(), |_, _, _| false, Some(&mut output)));
                let passed = match result {
                    Ok((code, _)) => code == Some(0) && state.stopped.is_none() && state.system_error.is_none(),
                    Err(e) => { append_limited(&mut output, &e.to_string()); state.system_error = Some(e.to_string()); false }
                };
                state.outcome.check_passed = Some(passed);
                state.emit(json!({"kind":"check", "cmd":cmd, "passed":passed, "output":output}));
                if !passed && state.stopped.is_none() {
                    let category = if state.system_error.is_some() { "system" } else { state.last_error.as_deref().unwrap_or("check") };
                    state.emit(json!({"kind":"error", "category":category, "text":format!("Check failed: {cmd}")}));
                }
            }
        }
        Ok(())
    })();
    if let Err(e) = run { state.system_error = Some(e.to_string()); }
    if let Some(error) = state.system_error.clone() { state.emit(json!({"kind":"error", "category":"system", "text":error})); }
    state.outcome.status = state.stopped.unwrap_or(if state.system_error.is_some()
        || state.outcome.exit_code != Some(0) || state.last_error.is_some() { "failed" } else { "done" }).to_owned();
    if state.outcome.status == "failed" {
        state.outcome.error_category = Some(if state.system_error.is_some() { "system".to_owned() }
            else { state.last_error.unwrap_or_else(|| "agent".to_owned()) });
    }
    state.outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    struct JsonParser;
    impl LineParser for JsonParser {
        fn parse(&mut self, line: &str, stream: &str) -> Vec<Value> {
            vec![serde_json::from_str(line).unwrap_or_else(|_| json!({"kind":"raw", "stream":stream, "text":line}))]
        }
    }
    static SEQ: AtomicU64 = AtomicU64::new(0);
    struct Workspace(PathBuf);
    impl Workspace {
        fn new() -> Self {
            let path = std::env::current_dir().unwrap().join(".fleet-tmp").join(format!(
                "runner tiếng Việt {} {}", std::process::id(), SEQ.fetch_add(1, Ordering::SeqCst)));
            std::fs::create_dir_all(&path).unwrap(); Self(path)
        }
    }
    impl Drop for Workspace { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }

    struct Options<'a> {
        timeouts: RunnerTimeouts,
        check: Option<&'a str>,
        stdin: Option<String>,
        env: Vec<(String, String)>,
        retry: bool,
        meter: bool,
        opencode: bool,
        parser_agent: Option<&'a str>,
        aborted: Arc<AtomicBool>,
    }
    impl Default for Options<'_> {
        fn default() -> Self { Self {
            timeouts: RunnerTimeouts { total_ms: 10_000, idle_ms: 5_000, network_ms: Some(250) },
            check: None, stdin: None, env: Vec::new(), retry: false, meter: false, opencode: false,
            parser_agent: None, aborted: Arc::new(AtomicBool::new(false)),
        } }
    }

    fn attempt(cwd: &Workspace, script: &str, opts: Options<'_>) -> (RunOutcome, Vec<Value>, Vec<u32>) {
        let node = crate::win_pty::find_node_binary().expect("node.exe").to_string_lossy().into_owned();
        let directory = cwd.0.to_string_lossy().into_owned();
        let brief = cwd.0.join("nested/brief.md").to_string_lossy().into_owned();
        let parser_agent = opts.parser_agent.map(str::to_owned);
        let mut events = Vec::new();
        let mut pids = Vec::new();
        let mut retained = Vec::new();
        let mut on_spawn = |pid, job| { pids.push(pid); retained.push(job); };
        let mut on_event = |event| events.push(event);
        let result = run_attempt(RunAttemptInput {
            context: RunAttemptContext { agent: if opts.retry { "qodercli" } else { "fake" },
                bin: &node, extra_args: &[], brief: "Sửa \"lỗi\" — ✓", prompt: None,
                brief_file: &brief, cwd: &directory, session_id: None, check_cmd: opts.check,
                timeouts: opts.timeouts, aborted: opts.aborted, on_spawn: &mut on_spawn, on_event: &mut on_event },
            headless_spec: HeadlessSpec { cmd: node.clone(), args: vec!["-e".into(), script.into()], env: opts.env, stdin: opts.stdin },
            parser_factory: Box::new(move || match parser_agent.as_deref() {
                Some(id) => crate::core::adapters::get_adapter(id).create_parser(),
                None => Box::new(JsonParser),
            }),
            meter_factory: if opts.meter { Some(Box::new(|| {
                let mut measured = false;
                Box::new(move |_: &str| {
                    if measured { return Vec::new(); }
                    measured = true;
                    vec![json!({"kind":"usage", "inputTokens":1})]
                }) as LineMeter
            })) } else { None },
            selected_model: if opts.retry { Some("chosen-model") } else { None },
            retry_on_qoder_auto_fallback: opts.retry, is_opencode: opts.opencode,
        });
        for &pid in &pids { assert!(!crate::core::process::is_alive(pid), "root {pid} survived attempt"); }
        (result, events, pids)
    }

    fn emit(event: Value) -> String { format!("console.log({});", serde_json::to_string(&event.to_string()).unwrap()) }
    fn hung(event: Value) -> String { format!("{}setInterval(()=>{{}},1000);", emit(event)) }

    #[test]
    fn network_command_boundaries_and_shell_tools_match_node_contract() {
        for text in ["curl x", "wget.exe x", "powershell -c \"Invoke-WebRequest x\"", "iwr x", "irm x", "Invoke-RestMethod x", "Start-BitsTransfer x y", "aria2c x", "C:\\tools\\curl.exe -L x"] {
            assert!(network_command(text), "missed {text}");
        }
        for text in ["scurl x", "curling x", "my-curl x", "curl-wrapper", "file.curl", "aria2cmd"] { assert!(!network_command(text), "false positive {text}"); }
        assert!(started_network_step(&json!({"kind":"command", "cmd":"curl x", "exitCode":0})).is_none());
        assert!(started_network_step(&json!({"kind":"tool", "name":"Read", "detail":"curl x"})).is_none());
        for name in ["Bash", "shell", "powershell", "pwsh", "run_command", "execute_command"] {
            assert!(started_network_step(&json!({"kind":"tool", "name":name, "detail":"iwr x"})).is_some());
        }
    }

    #[test]
    fn network_watchdog_kills_curl_iwr_and_aria2c_processes() {
        for cmd in ["curl http://example.invalid", "iwr http://example.invalid", "aria2c http://example.invalid"] {
            let (result, events, _) = attempt(&Workspace::new(), &hung(json!({"kind":"command", "cmd":cmd})), Options::default());
            assert_eq!(result.status, "timeout");
            assert!(events.iter().any(|v| v["kind"] == "error" && v["text"].as_str().unwrap_or("").starts_with("Lệnh mạng không phản hồi sau ")));
        }
    }

    #[test]
    fn message_cancels_network_but_usage_raw_session_model_error_do_not() {
        for kind in ["message", "usage", "raw", "session", "model", "error"] {
            let event = json!({"kind":kind, "text":"progress", "inputTokens":1});
            let script = format!("{}setInterval(()=>{{{}}},40);setTimeout(()=>process.exit(0),700);",
                emit(json!({"kind":"tool", "name":"Bash", "detail":"curl http://x"})), emit(event));
            let (result, events, _) = attempt(&Workspace::new(), &script, Options::default());
            assert_eq!(result.status, if kind == "message" { "done" } else { "timeout" }, "{kind}: {events:?}");
        }
    }

    #[test]
    fn total_warns_at_eighty_percent_and_idle_timeout_is_independent() {
        let options = Options { timeouts: RunnerTimeouts { total_ms: 700, idle_ms: 5_000, network_ms: None }, ..Options::default() };
        let (result, events, _) = attempt(&Workspace::new(), "setInterval(()=>{},1000)", options);
        assert_eq!(result.status, "timeout");
        let warnings: Vec<_> = events.iter().filter(|v| v["code"] == "timeout_approaching").collect();
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0]["remainingMs"], 140);
        let options = Options { timeouts: RunnerTimeouts { total_ms: 10_000, idle_ms: 200, network_ms: None }, ..Options::default() };
        let (result, events, _) = attempt(&Workspace::new(), "setInterval(()=>{},1000)", options);
        assert_eq!(result.status, "timeout");
        assert!(!events.iter().any(|v| v["code"] == "timeout_approaching"));
    }

    #[test]
    fn qoder_auto_fallback_is_bounded_to_three_fresh_attempts() {
        let script = hung(json!({"kind":"model", "model":"AuTo", "source":"reported"}));
        let (result, events, pids) = attempt(&Workspace::new(), &script, Options { retry: true, ..Options::default() });
        assert_eq!(pids.len(), 3);
        assert_eq!(result.status, "failed"); assert_eq!(result.exit_code, Some(1));
        assert_eq!(result.error_category.as_deref(), Some("agent"));
        assert_eq!(events.iter().filter(|v| v["code"] == "model_mismatch").count(), 2);
        assert!(events.iter().any(|v| v["kind"] == "error" && v["text"].as_str().unwrap_or("").contains("sau 3 lần")));
    }

    #[test]
    fn qoder_retry_can_succeed_after_first_fallback() {
        let script = format!("const fs=require('fs');if(!fs.existsSync('attempt')){{fs.writeFileSync('attempt','1');{}setInterval(()=>{{}},1000);}}else{{{}{}}}",
            emit(json!({"kind":"model", "model":"auto", "source":"reported"})),
            emit(json!({"kind":"model", "model":"chosen-model", "source":"reported"})), emit(json!({"kind":"message", "text":"ok"})));
        let (result, _, pids) = attempt(&Workspace::new(), &script, Options { retry: true, ..Options::default() });
        assert_eq!(pids.len(), 2); assert_eq!(result.status, "done"); assert_eq!(result.final_message.as_deref(), Some("ok"));
    }

    #[test]
    fn usage_dedup_attribution_cumulative_model_inheritance_and_quota() {
        let cwd = Workspace::new();
        let script: String = [
            json!({"kind":"model", "model":"one", "provider":"p"}),
            json!({"kind":"usage", "inputTokens":10, "outputTokens":2, "costUsd":0.1, "usageId":"one"}),
            json!({"kind":"usage", "inputTokens":10, "outputTokens":2, "costUsd":0.1, "usageId":"one"}),
            json!({"kind":"usage", "inputTokens":300, "costUsd":99, "attributionOnly":true}),
            json!({"kind":"usage", "inputTokens":24, "outputTokens":5, "costUsd":0.3, "usageScope":"cumulative", "usageId":"final"}),
            json!({"kind":"error", "category":"quota", "resetAt":1234, "resetText":"later"}),
        ].into_iter().map(emit).collect();
        let (result, events, _) = attempt(&cwd, &script, Options::default());
        assert_eq!((result.input_tokens, result.output_tokens, result.cost_usd), (Some(24), Some(5), Some(0.3)));
        assert_eq!((result.quota_reset_at, result.quota_reset_text.as_deref()), (Some(1234), Some("later")));
        assert_eq!(events[2]["model"], "one"); assert_eq!(events[2]["provider"], "p");
        assert!(events.iter().find(|v| v["usageScope"] == "cumulative").unwrap().get("model").is_none());
    }

    #[test]
    fn check_pass_and_failure_preserve_permission_category_and_cmd_quotes() {
        for check in ["echo \"quoted check\"", "exit /b 7"] {
            let (result, events, _) = attempt(&Workspace::new(), &emit(json!({"kind":"error", "category":"permission", "text":"denied"})),
                Options { check: Some(check), ..Options::default() });
            assert_eq!(result.status, "failed");
            assert_eq!(result.error_category.as_deref(), Some("permission"));
            assert_eq!(result.check_passed, Some(check.starts_with("echo")));
            assert!(events.iter().any(|v| v["kind"] == "check"));
        }
    }

    #[test]
    fn check_quoted_executable_output_limit_and_timeout() {
        let cwd = Workspace::new();
        std::fs::write(cwd.0.join("check.cjs"), "process.stdout.write('x'.repeat(25000));").unwrap();
        let node = crate::win_pty::find_node_binary().unwrap();
        let cmd = format!("\"{}\" check.cjs", node.display());
        let (result, events, _) = attempt(&cwd, "", Options { check: Some(&cmd), ..Options::default() });
        assert_eq!(result.check_passed, Some(true));
        assert_eq!(events.iter().find(|v| v["kind"] == "check").unwrap()["output"].as_str().unwrap(), "x".repeat(20_000));
        let (result, _, _) = attempt(&cwd, "", Options { check: Some("for /l %i in (0,0,1) do @rem"),
            timeouts: RunnerTimeouts { total_ms: 1200, idle_ms: 5000, network_ms: None }, ..Options::default() });
        assert_eq!(result.status, "timeout"); assert_eq!(result.check_passed, Some(false));
    }

    #[test]
    fn sandbox_env_brief_stdin_and_unterminated_unicode_line_roundtrip() {
        let cwd = Workspace::new();
        let script = "let s='';process.stdin.setEncoding('utf8');process.stdin.on('data',x=>s+=x);process.stdin.on('end',()=>process.stdout.write(JSON.stringify({kind:'message',text:JSON.stringify({s,pwd:process.env.PWD,tmp:process.env.TMP,cache:process.env.npm_config_cache})})));";
        let custom = cwd.0.join("external-temp").to_string_lossy().into_owned();
        let (result, _, _) = attempt(&cwd, script, Options { stdin: Some("tiếng Việt ✓".into()), env: vec![("TMP".into(), custom.clone())], ..Options::default() });
        assert_eq!(result.status, "done");
        let value: Value = serde_json::from_str(result.final_message.as_deref().unwrap()).unwrap();
        assert_eq!(value["s"], "tiếng Việt ✓"); assert_eq!(value["tmp"], custom);
        assert_eq!(value["pwd"], cwd.0.to_string_lossy().as_ref());
        assert!(cwd.0.join(".fleet-tmp/tmp").is_dir());
        assert!(cwd.0.join(".fleet-tmp/npm-cache").is_dir());
        assert!(cwd.0.join(".fleet-tmp/vite-cache").is_dir());
        assert_eq!(std::fs::read_to_string(cwd.0.join("nested/brief.md")).unwrap(), "Sửa \"lỗi\" — ✓");
    }

    #[test]
    fn broken_stdin_and_oversize_command_fail_without_hanging() {
        let (result, _, _) = attempt(&Workspace::new(), "process.exit(7)", Options { stdin: Some("x".repeat(1_000_000)), ..Options::default() });
        assert_eq!(result.status, "failed"); assert_eq!(result.exit_code, Some(7));
        let (result, events, pids) = attempt(&Workspace::new(), &"x".repeat(30_001), Options::default());
        assert!(pids.is_empty()); assert_eq!(result.error_category.as_deref(), Some("system"));
        assert!(events.iter().any(|v| v["text"].as_str().unwrap_or("").contains("Brief quá dài cho dòng lệnh")));
    }

    #[test]
    fn opencode_drain_is_bounded_and_detached_child_is_gone_before_outcome() {
        let script = "const c=require('child_process').spawn(process.execPath,['-e','setInterval(()=>{},1000)'],{detached:true,stdio:['ignore',process.stdout,process.stderr]});console.log(JSON.stringify({kind:'message',text:String(c.pid)}));c.unref();";
        let started = Instant::now();
        let (result, _, _) = attempt(&Workspace::new(), script, Options { opencode: true, ..Options::default() });
        assert_eq!(result.status, "done"); assert!(started.elapsed() < Duration::from_secs(5));
        assert!(!crate::core::process::is_alive(result.final_message.unwrap().parse().unwrap()));
    }

    #[test]
    fn abort_before_spawn_and_during_execution_is_interrupted() {
        let aborted = Arc::new(AtomicBool::new(true));
        let (result, _, pids) = attempt(&Workspace::new(), "", Options { aborted, ..Options::default() });
        assert_eq!(result.status, "interrupted"); assert!(pids.is_empty());
        let aborted = Arc::new(AtomicBool::new(false));
        let flag = aborted.clone();
        let handle = thread::spawn(move || { thread::sleep(Duration::from_millis(500)); flag.store(true, Ordering::SeqCst); });
        let (result, _, _) = attempt(&Workspace::new(), "setInterval(()=>{},1000)", Options { aborted, ..Options::default() });
        handle.join().unwrap(); assert_eq!(result.status, "interrupted");
    }

    #[test]
    fn factories_reset_the_meter_on_each_qoder_retry() {
        let script = format!("{}{}setInterval(()=>{{}},1000);", emit(json!({"kind":"message", "text":"boot"})),
            emit(json!({"kind":"model", "model":"auto", "source":"reported"})));
        let (result, _, pids) = attempt(&Workspace::new(), &script, Options { retry: true, meter: true, ..Options::default() });
        assert_eq!(pids.len(), 3);
        assert_eq!(result.input_tokens, Some(3));
    }

    #[test]
    fn output_and_events_redact_credentials_before_delivery() {
        let credential = ["sk", "-", "syntheticcredential123"].concat();
        let jwt = ["ey", "J", "syntheticpayload123456.abc.signature"].concat();
        let script = emit(json!({"kind":"message", "text":format!("{credential} {jwt}\nAuthorization: Bearer fixture-header-value")}));
        let (result, events, _) = attempt(&Workspace::new(), &script, Options::default());
        let serialized = serde_json::to_string(&events).unwrap();
        for value in [&credential, &jwt, &"fixture-header-value".to_owned()] { assert!(!serialized.contains(value)); }
        assert!(result.final_message.unwrap().contains("[redacted]"));
        let mut output = String::new();
        append_limited(&mut output, &format!("{}{credential}", "x".repeat(19995)));
        assert!(!output.contains("sk-"), "truncation exposed a credential prefix");
        let mut unicode = String::new(); append_limited(&mut unicode, &"😀".repeat(15000));
        assert_eq!(unicode.encode_utf16().count(), 20_000);
    }

    #[test]
    fn lines_reset_idle_and_eof_flushes_before_process_exit() {
        let msg = emit(json!({"kind":"message", "text":"progress"}));
        let script = format!("{msg}setInterval(()=>{{{msg}}},250);setTimeout(()=>process.exit(0),2200);");
        let options = Options { timeouts: RunnerTimeouts { total_ms: 10_000, idle_ms: 1000, network_ms: None }, ..Options::default() };
        assert_eq!(attempt(&Workspace::new(), &script, options).0.status, "done");
        // stdout EOF must flush its non-newline tail while the process lives.
        let script = "process.stdout.end(JSON.stringify({kind:'message',text:'tail'}));setTimeout(()=>process.exit(0),400);";
        let (result, events, _) = attempt(&Workspace::new(), script, Options::default());
        assert_eq!(result.final_message.as_deref(), Some("tail"));
        assert_eq!(events.iter().filter(|v| v["kind"] == "message").count(), 1);
    }

    #[test]
    fn abort_during_check_is_stoppable_and_failed_check_gets_check_category() {
        let workspace = Workspace::new();
        let marker = workspace.0.join("check-started.txt");
        let aborted = Arc::new(AtomicBool::new(false));
        let flag = aborted.clone();
        let done_watching = Arc::new(AtomicBool::new(false));
        let stop_watch = done_watching.clone();
        let thread = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(15);
            while !marker.exists() && !stop_watch.load(Ordering::SeqCst) && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(20));
            }
            thread::sleep(Duration::from_millis(80));
            flag.store(true, Ordering::SeqCst);
        });
        let result = attempt(&workspace, "", Options {
            aborted,
            check: Some("echo ok > check-started.txt && for /l %i in (0,0,1) do @rem"),
            ..Options::default()
        }).0;
        done_watching.store(true, Ordering::SeqCst);
        thread.join().unwrap();
        assert_eq!(result.status, "interrupted"); assert_eq!(result.check_passed, Some(false));
        let result = attempt(&Workspace::new(), "", Options { check: Some("exit /b 7"), ..Options::default() }).0;
        assert_eq!(result.error_category.as_deref(), Some("check"));
    }

    #[test]
    fn all_five_real_adapters_synthetic_errors_and_quotas_through_runner() {
        let cases: &[(&str, Value, &str)] = &[
            ("codex", json!({"type":"error", "message":"exceeded your current quota with sk-secretcodex999"}), "quota"),
            ("qodercli", json!({"type":"assistant", "message":{"content":[{"type":"text","text":"failure sk-qodersecret999"}]}}), "agent"),
            ("agy", json!({"event":"result", "result":{"status":"ERROR", "error":{"message":"user denied permission for sk-agysecret999"}}}), "permission"),
            ("opencode", json!({"type":"error", "error":{"type":"provider.auth", "message":"invalid api key sk-ocsecret999"}}), "auth"),
            ("dsh", json!({"type":"final", "finishReason":"error", "error":"402 insufficient balance sk-dshsecret999"}), "quota"),
        ];
        for (agent, payload, expected_category) in cases {
            let script = format!("console.log({});process.exit(4);", serde_json::to_string(&payload.to_string()).unwrap());
            let (result, events, _) = attempt(
                &Workspace::new(),
                &script,
                Options { parser_agent: Some(agent), ..Options::default() },
            );
            assert_eq!(result.status, "failed", "{agent}");
            assert_eq!(result.exit_code, Some(4), "{agent}");
            assert_eq!(result.error_category.as_deref(), Some(*expected_category), "{agent}: {events:?}");
            let serialized = serde_json::to_string(&events).unwrap() + &result.final_message.unwrap_or_default();
            assert!(!serialized.contains("sk-"), "{agent} leaked token: {serialized}");
        }
    }
}
