//! DeepSeek Harness: reuse the existing bridge commands and normalize committed steps.
use std::{collections::HashSet, path::{Path, PathBuf}, process::Command};
use serde_json::{json, Value};
use super::*;
use super::dsh_bridge as bridge;
pub const DSH_UNKNOWN_MODEL: &str = bridge::DSH_UNKNOWN_MODEL;

pub fn profile_model(yaml: &str) -> Option<String> {
    let mut in_block = false; let mut provider = None; let mut model = None;
    for line in yaml.lines() {
        let trimmed = line.trim_start();
        if !in_block {
            if let Some(value) = trimmed.strip_prefix('-').and_then(|s| s.trim_start().strip_prefix("id:")) {
                let value = value.trim_start();
                if value.strip_prefix("agent-default-model").is_some_and(|tail| tail.is_empty() || !tail.chars().next().is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')) { in_block = true; }
            }
            continue;
        }
        if !line.is_empty() && !line.starts_with(char::is_whitespace) { break; }
        let Some((key,value)) = trimmed.split_once(':') else { continue; };
        let value = value.split('#').next().unwrap_or("").trim().trim_matches(['\'', '"']).trim();
        if value.is_empty() { continue; }
        match key { "provider" if provider.is_none() => provider = Some(value.to_owned()), "model" if model.is_none() => model = Some(value.to_owned()), _ => {} }
    }
    model.map(|m| if let Some(p) = provider { format!("{p}/{m}") } else { m })
}
pub fn read_headless_model() -> String {
    crate::core::resolve_dsh_home().and_then(|home| std::fs::read_to_string(home.join("profiles/headless/cordis.patch.yml")).ok())
        .and_then(|s| profile_model(&s)).unwrap_or_else(|| DSH_UNKNOWN_MODEL.into())
}
pub fn external_temp_dir(cwd: &str) -> PathBuf { bridge::resolve_external_temp_dir(Path::new(cwd)) }
pub fn dsh_cli_args(bin: &str) -> Vec<String> {
    let spec = bridge::DshInstallSpec::new(bin,PathBuf::new());
    vec!["--expose-internals".into(),spec.runtime_cli_entry().unwrap_or_default().to_string_lossy().into_owned()]
}
fn resolve_spec(bin: &str) -> Option<bridge::DshInstallSpec> {
    let source_root = crate::core::find_repo_root_from(env!("CARGO_MANIFEST_DIR"))?;
    let exe_root = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_owned));
    // Preserve an explicitly configured executable, while reusing bridge discovery.
    for root in std::iter::once(source_root).chain(exe_root) {
        if let Some(mut spec) = bridge::resolve_default_dsh_spec(&root) { spec.electron_exe = bin.into(); return Some(spec); }
        for entry in [root.join("plugins/dsh-chat/bin/dsh-chat.mjs"),root.join("resources/plugins/dsh-chat/bin/dsh-chat.mjs")] {
            if entry.is_file() { return Some(bridge::DshInstallSpec::new(bin,entry)); }
        }
    }
    None
}
fn from_command(command: &Command, stdin: Option<String>) -> HeadlessSpec {
    HeadlessSpec {
        cmd:command.get_program().to_string_lossy().into_owned(),
        args:command.get_args().map(|a| a.to_string_lossy().into_owned()).collect(),
        env:command.get_envs().filter_map(|(k,v)| v.map(|v| (k.to_string_lossy().into_owned(),v.to_string_lossy().into_owned()))).collect(), stdin,
    }
}
fn electron_interactive(bin: &str, args: &[String]) -> InteractiveSpec {
    // InteractiveSpec has no env field. Scope Electron-as-Node to the shell's
    // child instead of relying on an undocumented ConPTY environment override.
    let quote = |s: &str| format!("'{}'",s.replace('\'',"''"));
    let argv = std::iter::once(bin).chain(args.iter().map(String::as_str)).map(quote).collect::<Vec<_>>().join(" ");
    InteractiveSpec { cmd:"powershell.exe".into(), args:strings(&["-NoLogo","-NoProfile","-Command",&format!("$env:ELECTRON_RUN_AS_NODE='1'; & {argv}")]) }
}
fn error_event(code: Option<&str>, text: &str) -> Value {
    if codex::is_quota_error_text(text) { return codex::error_event(text); }
    let lower = text.to_ascii_lowercase();
    let status = lower.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').any(|w| matches!(w,"503"|"429"));
    let system = code == Some("SERVER") || status || ["network","socket hang up","econnreset","etimedout","fetch failed"].iter().any(|s| lower.contains(s));
    json!({"kind":"error","category":if system {"system"} else {"agent"},"text":text})
}
pub fn create_dsh_parser(model: Option<&str>) -> Box<dyn LineParser> {
    create_dsh_parser_with_selection(None,model)
}
/// Priority required by P0-B §6 #7: explicit selection, JSONL report, profile.
pub fn create_dsh_parser_with_selection(selected: Option<&str>, profile: Option<&str>) -> Box<dyn LineParser> {
    let selected = selected.filter(|s| !s.trim().is_empty()).map(str::to_owned);
    let mut model = selected.clone().or_else(|| profile.map(str::to_owned)).unwrap_or_else(read_headless_model);
    let mut selected_emitted = false;
    let mut sessions = HashSet::new(); let mut steps = HashSet::new(); let mut last_text = None::<String>;
    Box::new(move |line: &str, stream: &str| {
        let Some(r) = parse_json_record(line) else { return vec![raw_event(line,stream)]; };
        let mut events = vec![];
        if !selected_emitted {
            if let Some(selected) = &selected { events.push(json!({"kind":"model","model":selected,"source":"selected"})); }
            selected_emitted = true;
        }
        if let Some(id) = r["sessionId"].as_str() { if sessions.insert(id.to_owned()) { events.push(json!({"kind":"session","id":id})); } }
        let ty = r["type"].as_str().unwrap_or("");
        match ty {
            "model" => if let Some(reported) = r["model"].as_str().filter(|s| !s.trim().is_empty() && s.encode_utf16().count() <= 200) {
                if selected.is_none() { model = reported.into(); }
                let mut event = json!({"kind":"model","model":reported,"source":"reported"});
                if let Some(effort) = r["effort"].as_str() { event["reasoningEffort"] = effort.into(); }
                events.push(event);
            },
            "tool_call" => if let Some(tool) = r["tool"].as_str() {
                let parsed_args = r["arguments"].as_str().and_then(parse_json_record);
                let input = if r["input"].is_object() { &r["input"] } else { parsed_args.as_ref().unwrap_or(&r["arguments"]) };
                let path = string_at(input,&["file_path","filePath"]);
                if let Some(path) = path.filter(|_| matches!(tool,"write"|"edit")) { events.push(json!({"kind":"file_edit","path":path})); }
                else { events.push(with_optional(json!({"kind":"tool","name":tool}),"detail",string_at(input,&["command","description"]).or(path))); }
            },
            "text" => if let Some(text) = r["text"].as_str().filter(|s| !s.is_empty()) { last_text = Some(text.into()); events.push(json!({"kind":"message","text":text})); },
            "status" | "step_end" if (ty == "step_end" || r["phase"] == "step_end") && r["usage"].is_object() => {
                let id = if ty == "status" { Some(format!("step-{}-{}",r["turn"].as_f64().unwrap_or(0.0),r["step"].as_f64().unwrap_or(0.0))) }
                    else { r["stepId"].as_str().filter(|s| !s.is_empty()).map(str::to_owned) };
                if let Some(id) = id.filter(|id| steps.insert(id.clone())) {
                    if selected.is_none() { if let Some(reported) = r["model"].as_str() { model = reported.into(); } }
                    let mut usage = usage_from(&r["usage"],UsageKeys { input:Some("inputTokens"), output:Some("outputTokens"), cached:Some("cacheReadTokens"), reasoning:if ty == "step_end" {Some("reasoningTokens")} else {None}, input_excludes_cache:true, ..Default::default() });
                    usage["model"] = model.clone().into(); usage["usageScope"] = "delta".into(); usage["usageId"] = id.into(); events.push(usage);
                }
            }
            "interaction_required" => events.push(json!({"kind":"error","category":"agent","text":format!("DSH requires an interactive {}. Open this task in the DSH terminal.",r["kind"].as_str().unwrap_or("answer"))})),
            "final" => {
                if let Some(finish) = r["finishReason"].as_str().filter(|s| !s.is_empty() && *s != "completed") {
                    events.push(error_event(r["errorCode"].as_str(),r["error"].as_str().unwrap_or(&format!("DeepSeek Harness ended: {finish}"))));
                } else if r["reason"]["kind"] == "error" {
                    let e = &r["reason"]["error"]; events.push(error_event(e["code"].as_str(),e["message"].as_str().unwrap_or("DeepSeek Harness error")));
                } else if let Some(text) = r["text"].as_str().filter(|s| !s.is_empty() && Some(*s) != last_text.as_deref()) { events.push(json!({"kind":"message","text":text})); }
            }
            _ => {},
        }
        events_or_raw(events,line,stream)
    })
}
pub struct DshAdapter;
impl AgentAdapter for DshAdapter {
    fn id(&self) -> &str { "dsh" }
    fn headless_supported(&self) -> bool { true }
    fn detect(&self, cfg: &AgentConfig) -> DetectResult {
        let args = cfg.bin.as_deref().map(dsh_cli_args).map(|mut a| { a.push("-V".into()); a });
        let borrowed = args.as_ref().map(|a| a.iter().map(String::as_str).collect::<Vec<_>>());
        detect_cli(cfg.bin.as_deref(),borrowed.as_deref(),Some(&[("ELECTRON_RUN_AS_NODE","1")]))
    }
    fn headless(&self, i: &HeadlessInput<'_>) -> Result<HeadlessSpec,FleetError> {
        let spec = resolve_spec(i.bin).ok_or_else(|| FleetError::bad_request("DSH Chat frontend is not installed"))?;
        let opts = bridge::DshRunOptions { cwd:i.cwd.into(),brief:i.brief.into(),..Default::default() };
        let command = bridge::build_headless_command(&spec,&opts).map_err(FleetError::bad_request)?;
        let mut result = from_command(&command,Some(i.brief.into()));
        // Keep overrides after defaults and before resume/stdin, exactly as Node.
        result.args.pop(); result.args.extend_from_slice(i.extra_args);
        if let Some(id) = i.session_id.filter(|s| !s.is_empty()) { result.args.extend(strings(&["--session",id])); }
        result.args.push("-".into()); Ok(result)
    }
    fn create_parser(&self) -> Box<dyn LineParser> { create_dsh_parser(None) }
    fn interactive(&self, i: &InteractiveInput<'_>) -> InteractiveSpec {
        let Some(spec) = resolve_spec(i.bin) else { return interactive_spec(i,None); };
        // The check command already resolves the bridge entry/install pair and carrier env.
        let command = bridge::build_check_command(&spec);
        let mut args = from_command(&command,None).args; args.pop(); args.extend(strings(&["--cwd",i.cwd]));
        if let Some(id) = i.session_id.filter(|s| !s.is_empty()) { args.extend(strings(&["--session",id])); }
        if let Some(model) = i.model.filter(|s| !s.is_empty()) { args.extend(strings(&["--model",model])); }
        if let Some(node) = crate::win_pty::find_node_binary() {
            InteractiveSpec { cmd:node.to_string_lossy().into_owned(),args }
        } else { electron_interactive(i.bin,&args) }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn real_fixtures_and_countable_steps() {
        let mut parser = create_dsh_parser(Some("profile/model"));
        let events: Vec<_> = include_str!("../../../../../../server/adapters/__fixtures__/dsh/basic.jsonl").lines().flat_map(|l| parser.parse(l,"stdout")).collect();
        assert_eq!(events.iter().filter(|e| e["kind"] == "session").count(),1);
        assert_eq!(events.iter().filter(|e| e["kind"] == "message").count(),1);
        let usage: Vec<_> = events.iter().filter(|e| e["kind"] == "usage").collect();
        assert_eq!(usage.len(),3); assert_eq!(usage.iter().map(|e| e["inputTokens"].as_f64().unwrap()).sum::<f64>(),29227.0);
        assert!(usage.iter().all(|e| e.get("attributionOnly").is_none()));
        let mut parser = create_dsh_parser(Some("profile/model"));
        let events: Vec<_> = include_str!("../../../../../../test/fixtures/renew/dsh-real-smoke.jsonl").lines().flat_map(|l| parser.parse(l,"stdout")).collect();
        let usage: Vec<_> = events.iter().filter(|e| e["kind"] == "usage").collect();
        assert_eq!(usage.len(),1); assert_eq!(usage[0]["model"],"local-test/fast");
    }
    #[test]
    fn selected_model_dedupe_and_error_categories() {
        let mut p = create_dsh_parser_with_selection(Some("selected/model"),Some("profile/model"));
        p.parse(r#"{"type":"model","model":"reported/model","effort":"high"}"#,"stdout");
        let step = r#"{"type":"step_end","stepId":"step-1-1","model":"reported/model","usage":{"inputTokens":2}}"#;
        assert_eq!(p.parse(step,"stdout")[0]["model"],"selected/model");
        assert!(!p.parse(step,"stdout").iter().any(|e| e["kind"] == "usage"));
        assert!(!p.parse(r#"{"type":"status","phase":"step_end","turn":1,"step":1,"usage":{"inputTokens":2}}"#,"stdout").iter().any(|e| e["kind"] == "usage"));
        for (text,category) in [("503 overloaded","system"),("network failed","system"),("402 insufficient balance","quota"),("boom","agent")] {
            assert_eq!(p.parse(&json!({"type":"final","finishReason":"error","error":text}).to_string(),"stdout")[0]["category"],category);
        }
        assert_eq!(p.parse(r#"{"type":"interaction_required","kind":"approval"}"#,"stdout")[0]["category"],"agent");
        assert_eq!(error_event(Some("SERVER"),"boom")["category"],"system");
    }
    #[test]
    fn profile_and_external_temp() {
        assert_eq!(profile_model("- id: agent-default-model\n  config:\n    provider: local\n    model: 'fast'\n- id: other\n  model: wrong\n").as_deref(),Some("local/fast"));
        assert!(profile_model("- id: other\n  model: no").is_none());
        let cwd = std::env::temp_dir().join("dsh-workspace");
        assert!(!external_temp_dir(&cwd.to_string_lossy()).starts_with(&cwd));
    }
    #[test]
    fn bridge_launch_specs_and_interactive_carrier() {
        let extras = strings(&["--permission","danger-full-access","--model","local-test/code#high"]);
        let i = HeadlessInput { bin:r"C:\DSH install\DeepSeek Harness.exe",brief:"Sửa 'lỗi'\nnext",brief_file:"brief.md",cwd:r"C:\repo có dấu",extra_args:&extras,session_id:Some("session-old") };
        let spec = DshAdapter.headless(&i).unwrap();
        assert_eq!(spec.cmd,i.bin); assert!(spec.args[0].ends_with("dsh-chat.mjs"));
        assert_eq!(spec.args[1],"run"); assert_eq!(spec.args.last().unwrap(),"-");
        assert!(spec.args.windows(2).any(|a| a == ["--approval-policy","never"]));
        assert!(spec.args.windows(2).any(|a| a == ["--session","session-old"]));
        assert_eq!(spec.stdin.as_deref(),Some(i.brief));
        assert!(spec.env.contains(&("ELECTRON_RUN_AS_NODE".into(),"1".into())));
        assert!(spec.env.contains(&("DSH_CHAT_FLEET".into(),"1".into())));
        let temp = spec.env.iter().find(|(k,_)| k == "TMP").unwrap().1.clone();
        assert!(!Path::new(&temp).starts_with(i.cwd));
        assert!(spec.env.contains(&("TEMP".into(),temp.clone())) && spec.env.contains(&("TMPDIR".into(),temp)));
        let shell = electron_interactive("C:\\DSH's\\runtime.exe",&strings(&["entry.mjs","--cwd","C:\\repo's path"]));
        assert_eq!(shell.args.last().unwrap(),"$env:ELECTRON_RUN_AS_NODE='1'; & 'C:\\DSH''s\\runtime.exe' 'entry.mjs' '--cwd' 'C:\\repo''s path'");
        let i = InteractiveInput { bin:i.bin,cwd:i.cwd,session_id:Some("session-old"),model:Some("local-test/code#high") };
        let spec = DshAdapter.interactive(&i);
        if spec.cmd != "powershell.exe" { assert!(spec.args.windows(2).any(|a| a == ["--model","local-test/code#high"])); }
    }
}
