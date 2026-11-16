//! Agent CLI adapters: command construction and per-run JSONL parsers.
#![allow(dead_code)]

use serde_json::Value;

use crate::core::{AgentConfig, FleetError};

pub mod metadata;
pub mod permissions;
pub mod codex;
pub mod qodercli;
pub mod agy;
pub mod opencode;
pub mod dsh;
pub mod fake;
// Wave 0 exposes this only in the UI binary, not lib.rs. Reuse the same source
// until the leader can expose crate::dsh_bridge when wiring the core library.
#[path = "../../dsh_bridge.rs"]
mod dsh_bridge;
pub use metadata::{configured_model, is_auto_model, with_metadata};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeadlessSpec {
    pub cmd: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub stdin: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InteractiveSpec {
    pub cmd: String,
    pub args: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetectResult {
    pub ok: bool,
    pub version: Option<String>,
    pub reason: Option<String>,
}

#[derive(Clone, Debug)]
pub struct HeadlessInput<'a> {
    pub bin: &'a str,
    pub brief: &'a str,
    pub brief_file: &'a str,
    pub cwd: &'a str,
    pub extra_args: &'a [String],
    pub session_id: Option<&'a str>,
}

#[derive(Clone, Debug)]
pub struct InteractiveInput<'a> {
    pub bin: &'a str,
    pub cwd: &'a str,
    pub session_id: Option<&'a str>,
    pub model: Option<&'a str>,
}

pub trait LineParser: Send {
    fn parse(&mut self, line: &str, stream: &str) -> Vec<Value>;
}

impl<F: FnMut(&str, &str) -> Vec<Value> + Send> LineParser for F {
    fn parse(&mut self, line: &str, stream: &str) -> Vec<Value> { self(line, stream) }
}

pub trait AgentAdapter: Send + Sync {
    fn id(&self) -> &str;
    fn headless_supported(&self) -> bool;
    fn detect(&self, cfg: &AgentConfig) -> DetectResult;
    fn headless(&self, input: &HeadlessInput<'_>) -> Result<HeadlessSpec, FleetError>;
    fn create_parser(&self) -> Box<dyn LineParser>;
    fn final_message(&self, events: &[Value]) -> Option<String> {
        default_final_message(events)
    }
    fn interactive(&self, input: &InteractiveInput<'_>) -> InteractiveSpec;
}

pub fn default_final_message(events: &[Value]) -> Option<String> {
    events
        .iter()
        .rev()
        .find(|ev| ev["kind"].as_str() == Some("message"))
        .and_then(|ev| ev["text"].as_str())
        .map(str::to_owned)
}

pub fn raw_event(line: &str, stream: &str) -> Value {
    serde_json::json!({
        "kind": "raw",
        "stream": stream,
        "text": line,
    })
}

pub fn get_adapter(id: &str) -> Box<dyn AgentAdapter> {
    match id {
        "codex" => Box::new(codex::CodexAdapter),
        "qodercli" => Box::new(qodercli::QoderAdapter),
        "agy" => Box::new(agy::AgyAdapter),
        "opencode" => Box::new(opencode::OpencodeAdapter),
        "dsh" => Box::new(dsh::DshAdapter),
        "fake" => Box::new(fake::FakeAdapter),
        _ => Box::new(PlaceholderAdapter(id.to_owned())),
    }
}

struct PlaceholderAdapter(String);
impl AgentAdapter for PlaceholderAdapter {
    fn id(&self) -> &str { &self.0 }
    fn headless_supported(&self) -> bool { false }
    fn detect(&self, cfg: &AgentConfig) -> DetectResult {
        unavailable(if cfg.bin.as_ref().is_some_and(|s| !s.is_empty()) { "chưa hỗ trợ" } else { "chưa cài" })
    }
    fn headless(&self, _: &HeadlessInput<'_>) -> Result<HeadlessSpec, FleetError> {
        Err(FleetError::bad_request(format!("Chưa có adapter cho agent \"{}\"", self.0)))
    }
    fn create_parser(&self) -> Box<dyn LineParser> { Box::new(|l: &str, s: &str| vec![raw_event(l, s)]) }
    fn interactive(&self, i: &InteractiveInput<'_>) -> InteractiveSpec { interactive_spec(i, None) }
}

fn unavailable(reason: impl Into<String>) -> DetectResult {
    DetectResult { ok: false, version: None, reason: Some(reason.into()) }
}

/// Bounded, hidden version probe. Drain both pipes concurrently to avoid pipe deadlocks.
pub fn detect_cli(bin: Option<&str>, args: Option<&[&str]>, env: Option<&[(&str, &str)]>) -> DetectResult {
    use std::{io::Read, process::{Command, Stdio}, sync::mpsc, time::{Duration, Instant}};
    let Some(bin) = bin.filter(|s| !s.is_empty() && std::path::Path::new(s).exists()) else { return unavailable("chưa cài"); };
    let mut cmd = Command::new(bin);
    cmd.args(args.unwrap_or(&["--version"])).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    if let Some(env) = env { cmd.envs(env.iter().copied()); }
    #[cfg(windows)] {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = match cmd.spawn() { Ok(c) => c, Err(e) => return unavailable(e.to_string()) };
    let (tx, rx) = mpsc::channel();
    // Keep only the first diagnostic line, while still draining arbitrarily large output.
    fn drain(mut pipe: impl Read) -> String {
        let mut bytes = Vec::new();
        let mut chunk = [0; 4096];
        while let Ok(n) = pipe.read(&mut chunk) { if n == 0 { break; } if bytes.len() < 65536 { bytes.extend_from_slice(&chunk[..n]); } }
        String::from_utf8_lossy(&bytes).lines().map(str::trim).find(|s| !s.is_empty()).unwrap_or("").to_owned()
    }
    let out = child.stdout.take().unwrap();
    let err = child.stderr.take().unwrap();
    let tx_out = tx.clone();
    std::thread::spawn(move || { let _ = tx_out.send((true, drain(out))); });
    std::thread::spawn(move || { let _ = tx.send((false, drain(err))); });
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            Ok(None) => { let _ = child.kill(); let _ = child.wait(); return unavailable("CLI version probe timed out after 10000ms"); }
            Err(e) => { let _ = child.kill(); let _ = child.wait(); return unavailable(e.to_string()); }
        }
    };
    let (mut stdout, mut stderr) = (String::new(), String::new());
    for _ in 0..2 {
        if let Ok((is_out, text)) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            if is_out { stdout = text; } else { stderr = text; }
        }
    }
    if !status.success() { return unavailable(if stderr.is_empty() { format!("CLI exited with {status}") } else { stderr }); }
    if stdout.is_empty() { unavailable("không đọc được phiên bản") }
    else { DetectResult { ok: true, version: Some(stdout), reason: None } }
}

pub fn parse_json_record(line: &str) -> Option<Value> {
    serde_json::from_str::<Value>(line).ok().filter(Value::is_object)
}

#[derive(Default)]
pub struct UsageKeys<'a> {
    pub input: Option<&'a str>, pub output: Option<&'a str>, pub cost: Option<&'a str>,
    pub cached: Option<&'a str>, pub reasoning: Option<&'a str>, pub input_excludes_cache: bool,
}

pub fn usage_from(record: &Value, keys: UsageKeys<'_>) -> Value {
    let mut event = serde_json::json!({"kind":"usage"});
    let mut reported = false;
    for (key, target) in [(keys.input, "inputTokens"), (keys.output, "outputTokens"), (keys.cached, "cachedInputTokens"), (keys.reasoning, "reasoningTokens"), (keys.cost, "costUsd")] {
        if let Some(value) = key.and_then(|k| record[k].as_f64()).filter(|v| v.is_finite()) {
            event[target] = record[key.unwrap()].clone();
            if target != "costUsd" && value > 0.0 { reported = true; }
        }
    }
    if keys.input_excludes_cache {
        if let (Some(input), Some(cache)) = (event["inputTokens"].as_f64(), event["cachedInputTokens"].as_f64()) {
            event["inputTokens"] = number_value(input + cache);
        }
        event["inputIncludesCache"] = Value::Bool(true);
    }
    if reported { event["tokenSource"] = "reported".into(); }
    event
}

// Keep integral counters readable by downstream Value::as_u64 consumers.
fn number_value(value: f64) -> Value {
    if value.fract() == 0.0 && value >= 0.0 && value < u64::MAX as f64 { Value::from(value as u64) }
    else if value.fract() == 0.0 && value >= i64::MIN as f64 && value < 0.0 { Value::from(value as i64) }
    else { serde_json::json!(value) }
}

fn strings(args: &[&str]) -> Vec<String> { args.iter().map(|s| (*s).to_owned()).collect() }
fn spec(i: &HeadlessInput<'_>, args: Vec<String>) -> HeadlessSpec {
    HeadlessSpec { cmd: i.bin.to_owned(), args, env: vec![], stdin: None }
}
fn interactive_spec(i: &InteractiveInput<'_>, resume_flag: Option<&str>) -> InteractiveSpec {
    let args = match (resume_flag, i.session_id.filter(|s| !s.is_empty())) {
        (Some(flag), Some(id)) => strings(&[flag, id]), _ => vec![],
    };
    InteractiveSpec { cmd: i.bin.to_owned(), args }
}
fn string_at<'a>(v: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| v[*k].as_str())
}
fn with_optional(mut event: Value, key: &str, value: Option<&str>) -> Value {
    if let Some(v) = value { event[key] = v.into(); } event
}
fn events_or_raw(events: Vec<Value>, line: &str, stream: &str) -> Vec<Value> {
    if events.is_empty() { vec![raw_event(line, stream)] } else { events }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn json_and_usage_preserve_unknown_zero_and_reported() {
        for line in ["bad", "null", "[]", "3", "\"text\""] { assert!(parse_json_record(line).is_none()); }
        assert!(parse_json_record("{}").is_some());
        let keys = || UsageKeys { input: Some("i"), cached: Some("c"), input_excludes_cache: true, ..Default::default() };
        let zero = usage_from(&serde_json::json!({"i":0,"c":0}), keys());
        assert!(zero.get("tokenSource").is_none());
        assert_eq!(zero["inputTokens"].as_f64(), Some(0.0));
        let cache = usage_from(&serde_json::json!({"i":2,"c":3}), keys());
        assert_eq!(cache["inputTokens"].as_f64(), Some(5.0));
        assert_eq!(cache["tokenSource"], "reported");
        assert!(usage_from(&serde_json::json!({}), keys()).get("inputTokens").is_none());
    }
    #[test]
    fn registry_and_missing_cli() {
        for id in ["fake","codex","qodercli","agy","opencode","dsh"] { assert_eq!(get_adapter(id).id(), id); assert!(get_adapter(id).headless_supported()); }
        assert!(!get_adapter("other").headless_supported());
        assert_eq!(detect_cli(None, None, None).reason.as_deref(), Some("chưa cài"));
        assert_eq!(detect_cli(Some("missing-agent.exe"), None, None).reason.as_deref(), Some("chưa cài"));
    }
    fn input<'a>(args: &'a [String]) -> HeadlessInput<'a> {
        HeadlessInput { bin:r"C:\bin\agent.exe", brief:"Sửa \"lỗi\" ở 'đây'\nDòng 2 — ✓", brief_file:r"C:\tmp\brief.md", cwd:r"C:\wt\repo có dấu", extra_args:args, session_id:Some("sess-123") }
    }
    #[test]
    fn headless_argv_env_and_resume_match_reference() {
        let extra = strings(&["--foo"]); let i = input(&extra);
        let codex = get_adapter("codex").headless(&i).unwrap();
        let mut expected = strings(&["exec","--json","-s","workspace-write","-C",i.cwd]);
        expected.extend(codex::codex_sandbox_args());
        expected.extend(strings(&["--add-dir",r"C:\tmp\npm-cache","-c",r#"shell_environment_policy.set.NPM_CONFIG_CACHE="C:\\tmp\\npm-cache""#,"--foo","resume","sess-123","-"]));
        assert_eq!(codex.args,expected); assert_eq!(codex.stdin.as_deref(),Some(i.brief));
        assert_eq!(codex.env,vec![("NPM_CONFIG_CACHE".into(),r"C:\tmp\npm-cache".into())]);
        assert_eq!(get_adapter("agy").headless(&i).unwrap().args,strings(&["--output-format","stream-json","--mode","accept-edits","--conversation","sess-123","--foo","-p",i.brief]));
        assert_eq!(get_adapter("opencode").headless(&i).unwrap().args,strings(&["run","--standalone","--format","json","--auto","--session","sess-123","--foo","--",i.brief]));
        let qoder = get_adapter("qodercli").headless(&i).unwrap();
        let mut expected = strings(&["-p","-o","stream-json","--permission-mode","auto","-r","sess-123","-w",i.cwd]);
        expected.extend(strings(&qodercli::QODER_NO_MCP_ARGS)); expected.extend(strings(&["--foo","--",i.brief]));
        assert_eq!(qoder.args,expected);
        let own = strings(&["--mcp-config","mine.json"]);
        assert!(!get_adapter("qodercli").headless(&input(&own)).unwrap().args.contains(&"--strict-mcp-config".into()));
        for (id,flag) in [("codex","resume"),("agy","--conversation"),("qodercli","-r"),("opencode","--session")] {
            let i = InteractiveInput { bin:"agent.exe",cwd:"C:\\wt",session_id:Some("session"),model:None };
            assert_eq!(get_adapter(id).interactive(&i).args,strings(&[flag,"session"]));
        }
    }
    #[test]
    fn every_real_fixture_line_is_retained() {
        let fixtures = [
            ("codex",include_str!("../../../../server/adapters/__fixtures__/codex/success.stdout.txt")),
            ("qodercli",include_str!("../../../../server/adapters/__fixtures__/qodercli/success.stdout.txt")),
            ("agy",include_str!("../../../../server/adapters/__fixtures__/agy/success.stdout.txt")),
            ("opencode",include_str!("../../../../server/adapters/__fixtures__/opencode/success.stdout.txt")),
            ("dsh",include_str!("../../../../server/adapters/__fixtures__/dsh/basic.jsonl")),
        ];
        for (id,fixture) in fixtures {
            let mut parser = get_adapter(id).create_parser();
            for line in fixture.lines().filter(|s| !s.is_empty()) { assert!(!parser.parse(line,"stdout").is_empty(),"{id} lost a fixture line"); }
            assert_eq!(parser.parse("[]","stderr"),vec![raw_event("[]","stderr")]);
        }
    }
    #[test]
    fn real_version_probe_first_line_empty_failure_and_env() {
        let cmd = std::env::var("COMSPEC").unwrap_or_else(|_| "C:\\Windows\\System32\\cmd.exe".into());
        let result = detect_cli(Some(&cmd),Some(&["/d","/c","echo v-test&&echo second"]),None);
        assert!(result.ok); assert_eq!(result.version.as_deref(),Some("v-test"));
        let result = detect_cli(Some(&cmd),Some(&["/d","/c","exit 0"]),None);
        assert_eq!(result.reason.as_deref(),Some("không đọc được phiên bản"));
        let result = detect_cli(Some(&cmd),Some(&["/d","/c","echo failed 1>&2 & exit /b 3"]),None);
        assert_eq!(result.reason.as_deref(),Some("failed"));
        let result = detect_cli(Some(&cmd),Some(&["/d","/c","echo %FLEET_ADAPTER_PROBE%"]),Some(&[("FLEET_ADAPTER_PROBE","isolated-env")]));
        assert_eq!(result.version.as_deref(),Some("isolated-env"));
    }
    #[test]
    fn version_probe_times_out_and_reaps_the_process() {
        let ps = std::path::PathBuf::from(std::env::var_os("SystemRoot").expect("Windows system root"))
            .join("System32/WindowsPowerShell/v1.0/powershell.exe");
        let started = std::time::Instant::now();
        let result = detect_cli(Some(&ps.to_string_lossy()),Some(&["-NoLogo","-NoProfile","-NonInteractive","-Command","Start-Sleep -Seconds 30"]),None);
        assert!(!result.ok); assert_eq!(result.reason.as_deref(),Some("CLI version probe timed out after 10000ms"));
        assert!(started.elapsed() >= std::time::Duration::from_secs(10));
        assert!(started.elapsed() < std::time::Duration::from_secs(20));
    }
}
