//! OpenCode standalone JSONL and process-local MCP suppression.
use std::collections::HashSet;
use serde_json::{json, Value};
use super::*;

fn no_mcp_config(content: &str) -> Option<String> {
    let config: Value = serde_json::from_str(content).ok()?;
    let mcp = config["mcp"].as_object()?;
    let mut off = serde_json::Map::new();
    for (name, entry) in mcp {
        if let Some(server) = entry.as_object().filter(|_| entry["enabled"] != false) {
            let mut server = server.clone(); server.insert("enabled".into(),false.into()); off.insert(name.clone(),Value::Object(server));
        }
    }
    (!off.is_empty()).then(|| json!({"mcp":off}).to_string())
}
pub fn opencode_no_mcp_env() -> Vec<(String,String)> {
    if std::env::var("OPENCODE_CONFIG_CONTENT").is_ok_and(|s| !s.is_empty()) { return vec![]; }
    crate::core::resolve_opencode_config().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|s| no_mcp_config(&s))
        .map(|s| vec![("OPENCODE_CONFIG_CONTENT".into(),s)]).unwrap_or_default()
}
pub fn create_opencode_parser() -> Box<dyn LineParser> {
    let mut sessions = HashSet::new();
    Box::new(move |line: &str, stream: &str| {
        let Some(r) = parse_json_record(line) else { return vec![raw_event(line,stream)]; };
        let mut events = vec![];
        if let Some(id) = r["sessionID"].as_str() { if sessions.insert(id.to_owned()) { events.push(json!({"kind":"session","id":id})); } }
        let part = &r["part"];
        match r["type"].as_str().unwrap_or("") {
            "text" => if let Some(text) = part["text"].as_str() { events.push(json!({"kind":"message","text":text})); },
            "error" => {
                let ty = r["error"]["type"].as_str().unwrap_or("");
                let text = r["error"]["message"].as_str().unwrap_or(if ty.is_empty() { "OpenCode error" } else { ty });
                let source = format!("{ty} {text}").to_ascii_lowercase();
                let auth = ty.to_ascii_lowercase();
                let category = if source.contains("quota") || source.contains("allowance") || one_gap(&source,"rate","limit") || one_gap(&source,"insufficient","credit") || one_gap(&source,"insufficient","balance") { "quota" }
                    else if auth.contains("auth") || one_gap(&auth,"api","key") || auth.contains("forbidden") { "auth" } else { "agent" };
                events.push(json!({"kind":"error","text":text,"category":category}));
            }
            "tool_use" => if let Some(tool) = part["tool"].as_str() {
                let state = &part["state"]; let input = &state["input"];
                let path = string_at(input,&["path","filePath"]);
                if let Some(path) = path.filter(|_| matches!(tool,"write"|"edit")) { events.push(json!({"kind":"file_edit","path":path})); }
                else { events.push(with_optional(json!({"kind":"tool","name":tool}),"detail",state["title"].as_str().or(input["command"].as_str()).or(path))); }
            },
            "step_finish" if part.is_object() => {
                let tokens = &part["tokens"];
                let mut usage = usage_from(tokens,UsageKeys { input:Some("input"), output:Some("output"), reasoning:Some("reasoning"), ..Default::default() });
                usage["inputIncludesCache"] = true.into();
                if let Some(cache) = tokens["cache"]["read"].as_f64() {
                    usage["inputTokens"] = number_value(usage["inputTokens"].as_f64().unwrap_or(0.0)+cache);
                    usage["cachedInputTokens"] = tokens["cache"]["read"].clone();
                    if cache > 0.0 { usage["tokenSource"] = "reported".into(); }
                }
                if part["cost"].is_number() { usage["costUsd"] = part["cost"].clone(); }
                events.push(usage);
            }
            _ => {},
        }
        events_or_raw(events,line,stream)
    })
}
fn one_gap(source: &str, left: &str, right: &str) -> bool {
    source.match_indices(left).any(|(i,_)| {
        let tail = &source[i+left.len()..];
        tail.starts_with(right) || tail.chars().next().is_some_and(|c| !matches!(c,'\r'|'\n'|'\u{2028}'|'\u{2029}') && tail[c.len_utf8()..].starts_with(right))
    })
}
pub struct OpencodeAdapter;
impl AgentAdapter for OpencodeAdapter {
    fn id(&self) -> &str { "opencode" }
    fn headless_supported(&self) -> bool { true }
    fn detect(&self, cfg: &AgentConfig) -> DetectResult { detect_cli(cfg.bin.as_deref(),None,None) }
    fn headless(&self, i: &HeadlessInput<'_>) -> Result<HeadlessSpec,FleetError> {
        let mut args = strings(&["run","--standalone","--format","json","--auto"]);
        if let Some(id) = i.session_id.filter(|s| !s.is_empty()) { args.extend(strings(&["--session",id])); }
        args.extend_from_slice(i.extra_args); args.extend(strings(&["--",i.brief]));
        let mut result = spec(i,args); result.env = opencode_no_mcp_env(); Ok(result)
    }
    fn create_parser(&self) -> Box<dyn LineParser> { create_opencode_parser() }
    fn interactive(&self, i: &InteractiveInput<'_>) -> InteractiveSpec { interactive_spec(i,Some("--session")) }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn real_fixture_and_errors() {
        let mut p = create_opencode_parser();
        let events: Vec<_> = include_str!("../../../../../../server/adapters/__fixtures__/opencode/success.stdout.txt").lines().flat_map(|l| p.parse(l,"stdout")).collect();
        assert_eq!(events.iter().filter(|e| e["kind"] == "session").count(),1);
        let usage: Vec<_> = events.iter().filter(|e| e["kind"] == "usage").collect();
        assert_eq!(usage.len(),2); assert_eq!(usage.iter().map(|e| e["inputTokens"].as_f64().unwrap()).sum::<f64>(),15530.0);
        for (ty,category) in [("provider.quota","quota"),("provider.auth","auth"),("tool.failed","agent")] {
            let events = p.parse(&json!({"type":"error","error":{"type":ty,"message":"boom"}}).to_string(),"stdout"); assert_eq!(events[0]["category"],category);
        }
    }
    #[test]
    fn cache_only_and_mcp_overlay() {
        let mut p = create_opencode_parser();
        let events = p.parse(r#"{"type":"step_finish","part":{"tokens":{"cache":{"read":9}}}}"#,"stdout");
        assert_eq!(events[0]["inputTokens"].as_f64(),Some(9.0)); assert_eq!(events[0]["tokenSource"],"reported");
        let config = r#"{"model":"keep","mcp":{"blender":{"command":["uvx"],"enabled":true},"off":{"enabled":false}}}"#;
        let overlay: Value = serde_json::from_str(&no_mcp_config(config).unwrap()).unwrap();
        assert_eq!(overlay,json!({"mcp":{"blender":{"command":["uvx"],"enabled":false}}}));
        assert!(no_mcp_config("bad").is_none()); assert!(no_mcp_config("{}").is_none());
    }
}
