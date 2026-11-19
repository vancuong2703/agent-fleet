//! Qoder stream-json adapter (including model aliases and empty MCP config).
use serde_json::{json, Value};
use super::*;
pub const QODER_NO_MCP_ARGS: [&str;3] = ["--strict-mcp-config","--mcp-config",r#"{"mcpServers":{}}"#];
pub fn normalize_qoder_cli_model_arg(model: &str) -> String {
    let trimmed = model.trim();
    if trimmed.eq_ignore_ascii_case("qwen4-max-preview") { "qmodel_latest".into() } else { trimmed.into() }
}
fn normalize_args(args: &[String]) -> Vec<String> {
    let mut result = vec![]; let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if matches!(arg.as_str(),"-m"|"--model") && args.get(i+1).is_some_and(|s| !s.is_empty() && !s.starts_with('-')) {
            result.push(arg.clone()); i += 1; result.push(normalize_qoder_cli_model_arg(&args[i]));
        } else if let Some(model) = arg.strip_prefix("--model=") { result.push(format!("--model={}",normalize_qoder_cli_model_arg(model))); }
        else { result.push(arg.clone()); }
        i += 1;
    }
    result
}
pub fn parse_qoder_line(line: &str, stream: &str) -> Vec<Value> {
    let Some(r) = parse_json_record(line) else { return vec![raw_event(line,stream)]; };
    let mut events = vec![];
    match r["type"].as_str().unwrap_or("") {
        "system" if r["subtype"] == "init" => if let Some(id) = r["session_id"].as_str() { events.push(json!({"kind":"session","id":id})); },
        "assistant" => {
            if let Some(content) = r["message"]["content"].as_array() {
                for part in content {
                    match part["type"].as_str().unwrap_or("") {
                        "text" => if let Some(text) = part["text"].as_str().filter(|s| !s.is_empty()) { events.push(json!({"kind":"message","text":text})); },
                        "tool_use" => {
                            let name = part["name"].as_str().unwrap_or(""); let input = &part["input"];
                            let path = string_at(input,&["file_path","filePath"]);
                            if let Some(path) = path.filter(|_| matches!(name,"Write"|"Edit")) { events.push(json!({"kind":"file_edit","path":path})); }
                            else { events.push(with_optional(json!({"kind":"tool","name":name}),"detail",string_at(input,&["command","description","file_path","filePath"]))); }
                        }
                        _ => {},
                    }
                }
            }
        }
        "result" => {
            // Node intentionally leaves tokenSource unset on Qoder result totals.
            let mut event = json!({"kind":"usage"});
            for (value,key) in [(&r["total_cost_usd"],"costUsd"),(&r["usage"]["input_tokens"],"inputTokens"),(&r["usage"]["output_tokens"],"outputTokens")] {
                if value.is_number() { event[key] = value.clone(); }
            }
            events.push(event);
        }
        _ => {},
    }
    events_or_raw(events,line,stream)
}
pub struct QoderAdapter;
impl AgentAdapter for QoderAdapter {
    fn id(&self) -> &str { "qodercli" }
    fn headless_supported(&self) -> bool { true }
    fn detect(&self, cfg: &AgentConfig) -> DetectResult { detect_cli(cfg.bin.as_deref(),None,None) }
    fn headless(&self, i: &HeadlessInput<'_>) -> Result<HeadlessSpec,FleetError> {
        let mut args = strings(&["-p","-o","stream-json","--permission-mode","auto"]);
        if let Some(id) = i.session_id.filter(|s| !s.is_empty()) { args.extend(strings(&["-r",id])); }
        args.extend(strings(&["-w",i.cwd]));
        if !i.extra_args.iter().any(|s| s == "--mcp-config") { args.extend(strings(&QODER_NO_MCP_ARGS)); }
        args.extend(normalize_args(i.extra_args)); args.extend(strings(&["--",i.brief]));
        Ok(spec(i,args))
    }
    fn create_parser(&self) -> Box<dyn LineParser> { Box::new(parse_qoder_line) }
    fn interactive(&self, i: &InteractiveInput<'_>) -> InteractiveSpec { interactive_spec(i,Some("-r")) }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fixtures_and_aliases() {
        for fixture in [include_str!("../../../../../../server/adapters/__fixtures__/qodercli/success.stdout.txt"), include_str!("../../../../../../server/adapters/__fixtures__/qodercli/result-only-1.1.85.jsonl")] {
            let mut parser = with_metadata(Box::new(parse_qoder_line),"qodercli",None);
            let events: Vec<_> = fixture.lines().flat_map(|l| parser.parse(l,"stdout")).collect();
            assert!(events.iter().any(|e| e["kind"] == "usage"));
            assert!(events.iter().any(|e| e["kind"] == "model"));
        }
        assert_eq!(normalize_args(&strings(&["-m","qWEN4-mAx-PREview","--model=Qwen4-Max-Preview","--foo"])),strings(&["-m","qmodel_latest","--model=qmodel_latest","--foo"]));
    }
}
