//! Antigravity NDJSON: step text buffers, real usage and permission diagnostics.
use std::collections::BTreeMap;
use serde_json::{json, Value};
use super::*;
pub fn permission_denied(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    ["permission check failed","user denied permission","headless mode cannot prompt","auto-denied"].iter().any(|p| text.contains(p))
}
fn agy_usage(usage: &Value) -> Value {
    usage_from(usage, UsageKeys { input:Some("input_tokens"), cached:Some("cache_read_tokens"), output:Some("output_tokens"), reasoning:Some("thinking_tokens"), input_excludes_cache:true, ..Default::default() })
}
pub fn create_agy_parser() -> Box<dyn LineParser> {
    // JSON step_index is numeric, including fractional indices in malformed-but-valid input.
    let mut pending: BTreeMap<String,String> = BTreeMap::new();
    let mut emitted = false;
    Box::new(move |line: &str, stream: &str| {
        let Some(r) = parse_json_record(line) else {
            let mut events = vec![raw_event(line,stream)];
            if stream == "stderr" && line.starts_with("jetski:") && permission_denied(line) { events.push(json!({"kind":"error","category":"permission","text":line})); }
            return events;
        };
        let mut events = vec![];
        match r["event"].as_str().unwrap_or("") {
            "init" => if let Some(id) = r["conversation_id"].as_str() { events.push(json!({"kind":"session","id":id})); },
            "step_update" if r["step_update"].is_object() => {
                let step = &r["step_update"];
                let index = step["step_index"].as_f64().unwrap_or(-1.0).to_string();
                let state = step["state"].as_str().unwrap_or("");
                if step["usage"].is_object() {
                    let mut usage = agy_usage(&step["usage"]); usage["usageScope"] = "delta".into(); usage["usageId"] = format!("step-{index}").into(); events.push(usage);
                }
                match step["step_type"].as_str().unwrap_or("") {
                    "agent_response" => {
                        if let Some(delta) = step["text_delta"].as_str() { pending.entry(index.clone()).or_default().push_str(delta); }
                        if state != "DONE" { events.push(raw_event(line,stream)); }
                        else if let Some(text) = pending.remove(&index).filter(|s| !s.is_empty()) { emitted = true; events.push(json!({"kind":"message","text":text})); }
                    }
                    "tool" => {
                        let info = &step["tool_info"];
                        let error = info["error"]["message"].as_str().filter(|s| !s.is_empty() && permission_denied(s));
                        if state == "ERROR" && error.is_some() {
                            events.push(raw_event(line,stream)); events.push(json!({"kind":"error","category":"permission","text":error.unwrap()}));
                        } else if state != "DONE" { events.push(raw_event(line,stream)); }
                        else {
                            let name = step["tool_name"].as_str().or(info["name"].as_str()).unwrap_or("");
                            let parameters = &info["parameters"];
                            let path = string_at(parameters,&["Path","path","file_path","filePath"]);
                            if let Some(path) = path.filter(|_| matches!(name,"write_file"|"write_to_file"|"replace_file_content"|"multi_replace_file_content"|"sed_file")) { events.push(json!({"kind":"file_edit","path":path})); }
                            else { events.push(with_optional(json!({"kind":"tool","name":name}),"detail",path.or_else(|| string_at(parameters,&["CommandLine","command"])))); }
                        }
                    }
                    _ => {},
                }
            }
            "result" => {
                let mut sorted: Vec<_> = pending.iter().collect();
                sorted.sort_by(|(a,_),(b,_)| a.parse::<f64>().unwrap_or(-1.0).total_cmp(&b.parse::<f64>().unwrap_or(-1.0)));
                for (_,text) in sorted { if !text.is_empty() { events.push(json!({"kind":"message","text":text})); emitted = true; } }
                pending.clear();
                let result = &r["result"];
                if result["usage"].is_object() { let mut usage = agy_usage(&result["usage"]); usage["usageScope"] = "cumulative".into(); events.push(usage); }
                if !emitted { if let Some(text) = result["response"].as_str().filter(|s| !s.is_empty()) { events.push(json!({"kind":"message","text":text})); emitted = true; } }
                if let Some(status) = result["status"].as_str().filter(|s| !s.is_empty() && *s != "SUCCESS") {
                    let fallback = format!("AGY ended with status {status}");
                    let text = result["error"]["message"].as_str().or(result["error"].as_str()).or(result["response"].as_str()).unwrap_or(&fallback);
                    events.push(json!({"kind":"error","category":if permission_denied(text) {"permission"} else {"agent"},"text":text}));
                }
            }
            _ => {},
        }
        events_or_raw(events,line,stream)
    })
}
pub struct AgyAdapter;
impl AgentAdapter for AgyAdapter {
    fn id(&self) -> &str { "agy" }
    fn headless_supported(&self) -> bool { true }
    fn detect(&self, cfg: &AgentConfig) -> DetectResult { detect_cli(cfg.bin.as_deref(),None,None) }
    fn headless(&self, i: &HeadlessInput<'_>) -> Result<HeadlessSpec,FleetError> {
        let mut args = strings(&["--output-format","stream-json","--mode","accept-edits"]);
        if let Some(id) = i.session_id.filter(|s| !s.is_empty()) { args.extend(strings(&["--conversation",id])); }
        args.extend_from_slice(i.extra_args); args.extend(strings(&["-p",i.brief])); Ok(spec(i,args))
    }
    fn create_parser(&self) -> Box<dyn LineParser> { create_agy_parser() }
    fn interactive(&self, i: &InteractiveInput<'_>) -> InteractiveSpec { interactive_spec(i,Some("--conversation")) }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn real_fixture_and_permission_errors() {
        let mut p = create_agy_parser();
        let events: Vec<_> = include_str!("../../../../../../server/adapters/__fixtures__/agy/success.stdout.txt").lines().flat_map(|l| p.parse(l,"stdout")).collect();
        assert_eq!(events.iter().filter(|e| e["kind"] == "message").count(),1);
        let usage: Vec<_> = events.iter().filter(|e| e["kind"] == "usage").collect(); assert_eq!(usage.len(),3);
        assert_eq!(usage[1]["inputTokens"].as_f64(),Some(10803.0));
        assert_eq!(usage[2]["inputTokens"].as_f64(),Some(21326.0));
        let text = "jetski: headless mode cannot prompt, auto-denied";
        assert!(p.parse(text,"stderr").iter().any(|e| e["category"] == "permission"));
        assert_eq!(p.parse(text,"stdout").len(),1);
        assert!(p.parse(r#"{"event":"step_update","step_update":{"state":"ERROR","step_type":"tool","tool_info":{"error":{"message":"user denied permission"}}}}"#,"stdout").iter().any(|e| e["category"] == "permission"));
    }
    #[test]
    fn buffers_flush_in_numeric_step_order() {
        let mut p = create_agy_parser();
        for (i,text) in [(10,"ten"),(2,"two")] { p.parse(&json!({"event":"step_update","step_update":{"step_index":i,"step_type":"agent_response","text_delta":text}}).to_string(),"stdout"); }
        let events = p.parse(r#"{"event":"result","result":{"response":"duplicate","status":"SUCCESS"}}"#,"stdout");
        assert_eq!(events,json!([{"kind":"message","text":"two"},{"kind":"message","text":"ten"}]).as_array().unwrap().clone());
    }
}
