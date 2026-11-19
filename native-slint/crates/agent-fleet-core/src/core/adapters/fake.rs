//! Deterministic fixture agent for exercising the real runner without a provider.
use serde_json::{json, Value};
use super::*;
pub fn fake_scenario(brief: &str) -> &str {
    brief.strip_prefix("[[").and_then(|s| s.split_once("]]"))
        .map(|(s,_)| s).filter(|s| !s.is_empty() && !s.contains([']','\r','\n'])).unwrap_or("success")
}
pub fn parse_fake_line(line: &str, stream: &str) -> Vec<Value> {
    let Some(r) = parse_json_record(line) else { return vec![raw_event(line,stream)]; };
    let (kind, required, target, optional): (&str,&str,&str,&[(&str,&str)]) = match r["type"].as_str().unwrap_or("") {
        "message" => ("message","text","text",&[]),
        "command" => ("command","cmd","cmd",&[("exitCode","exitCode"),("output","output")]),
        "edit" => ("file_edit","path","path",&[("added","added"),("removed","removed")]),
        "session" => ("session","id","id",&[]),
        "error" => ("error","text","text",&[]),
        "usage" => ("usage","","",&[("inputTokens","inputTokens"),("outputTokens","outputTokens"),("costUsd","costUsd")]),
        _ => return vec![raw_event(line,stream)],
    };
    if !required.is_empty() && !r[required].is_string() { return vec![raw_event(line,stream)]; }
    let mut event = json!({"kind":kind});
    if !required.is_empty() { event[target] = r[required].clone(); }
    for (src,dst) in optional {
        let valid = if *src == "output" { r[*src].is_string() } else { r[*src].is_number() };
        if valid { event[*dst] = r[*src].clone(); }
    }
    if kind == "error" {
        if let Some(category) = r["category"].as_str().filter(|s| matches!(*s,"quota"|"auth"|"agent"|"system")) { event["category"] = category.into(); }
        else if r["text"].as_str().unwrap_or("").to_ascii_lowercase().contains("rate limit") { event["category"] = "quota".into(); }
    }
    vec![event]
}
pub struct FakeAdapter;
impl AgentAdapter for FakeAdapter {
    fn id(&self) -> &str { "fake" }
    fn headless_supported(&self) -> bool { true }
    fn detect(&self, _: &AgentConfig) -> DetectResult { DetectResult { ok:true,version:None,reason:None } }
    fn headless(&self, i: &HeadlessInput<'_>) -> Result<HeadlessSpec,FleetError> {
        let script = crate::core::find_repo_root_from(env!("CARGO_MANIFEST_DIR"))
            .ok_or_else(|| FleetError::internal("Cannot locate repository root for fake-agent.mjs"))?
            .join("test/fixtures/fake-agent.mjs");
        let mut result = spec(i,vec![script.to_string_lossy().into_owned(),fake_scenario(i.brief).into()]);
        result.stdin = Some(i.brief.into()); Ok(result)
    }
    fn create_parser(&self) -> Box<dyn LineParser> { Box::new(parse_fake_line) }
    fn interactive(&self, i: &InteractiveInput<'_>) -> InteractiveSpec { interactive_spec(i,None) }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fake_protocol_and_scenario() {
        assert_eq!(fake_scenario("[[quota]] test"),"quota"); assert_eq!(fake_scenario("plain"),"success");
        assert_eq!(fake_scenario("[[bad\n]]"),"success");
        assert_eq!(parse_fake_line(r#"{"type":"error","text":"rate limit"}"#,"stdout")[0]["category"],"quota");
        assert_eq!(parse_fake_line(r#"{"type":"usage","inputTokens":0}"#,"stdout")[0],json!({"kind":"usage","inputTokens":0}));
        assert_eq!(parse_fake_line(r#"{"type":"command","cmd":"node -v","output":42,"exitCode":"0"}"#,"stdout")[0],json!({"kind":"command","cmd":"node -v"}));
        let i = HeadlessInput { bin:"node.exe",brief:"[[raw]] xin chào",brief_file:"brief.md",cwd:".",extra_args:&[],session_id:None };
        let spec = FakeAdapter.headless(&i).unwrap();
        assert!(std::path::Path::new(&spec.args[0]).is_file()); assert_eq!(spec.args[1],"raw");
        assert_eq!(spec.stdin.as_deref(),Some(i.brief));
    }
}
