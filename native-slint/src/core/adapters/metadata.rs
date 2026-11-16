//! Model identity and Qoder credit attribution, matching the Node metadata wrapper.
use std::collections::HashSet;
use serde_json::{json, Value};
use crate::core::FleetError;
use super::{LineParser, parse_json_record};

pub fn is_auto_model(model: &str) -> bool { model.trim().eq_ignore_ascii_case("auto") }
pub fn is_reasoning_level(level: &str) -> bool {
    matches!(level, "off" | "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max" | "ultra")
}

pub fn parse_fallback_model_notice(line: &str) -> Option<String> {
    fn space(s: &str) -> Option<&str> {
        let rest = s.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
        (rest.len() < s.len()).then_some(rest)
    }
    fn phrase<'a>(mut s: &'a str, words: &[&str]) -> Option<&'a str> {
        for (i,word) in words.iter().enumerate() {
            if i > 0 { s = space(s)?; }
            if !s.get(..word.len())?.eq_ignore_ascii_case(word) { return None; }
            s = &s[word.len()..];
        }
        Some(s)
    }
    fn candidate(s: &str) -> Option<String> {
        let tail = space(phrase(s,&["model"])?)?;
        if !tail.starts_with(['\'', '"']) { return None; }
        let end = tail[1..].find(['\'', '"'])?+1;
        if end == 1 { return None; }
        let rest = space(phrase(space(&tail[end+1..])?,&["is"])?)?;
        let fallback = if let Some(tail) = phrase(rest,&["not","available"]) {
            let semicolon = tail.find(';')?;
            if tail[..semicolon].contains(['\r','\n']) { return None; }
            space(phrase(tail[semicolon+1..].trim_start(),&["using"])?)?
        } else {
            let tail = phrase(rest,&["not","in","the","listed","models"])?;
            let tail = phrase(tail.strip_prefix(';')?.trim_start(),&["falling","back","to"])?;
            let tail = space(tail)?;
            phrase(tail,&["default","model"]).and_then(space).unwrap_or(tail)
        };
        let fallback = fallback.strip_prefix(['\'', '"']).unwrap_or(fallback);
        let model: String = fallback.chars().take_while(|c| c.is_ascii_alphanumeric() || "._:/-".contains(*c)).collect();
        (!model.is_empty()).then_some(model)
    }
    let lower = line.to_ascii_lowercase();
    lower.match_indices("model").filter(|(i,_)| *i == 0 || !(lower.as_bytes()[i-1].is_ascii_alphanumeric() || lower.as_bytes()[i-1] == b'_'))
        .find_map(|(i,_)| candidate(&line[i..]))
}

struct MetadataParser {
    parser: Box<dyn LineParser>, agent: String, selected: Option<String>,
    model: Option<String>, provider: Option<String>, fell_back: bool, selected_emitted: bool,
    seen: HashSet<String>, credited: HashSet<String>, token_messages: HashSet<String>,
}
pub fn with_metadata(parser: Box<dyn LineParser>, agent: &str, selected_model: Option<&str>) -> Box<dyn LineParser> {
    Box::new(MetadataParser { parser, agent: agent.into(), selected: selected_model.map(str::to_owned),
        model: None, provider: None, fell_back: false, selected_emitted: false, seen: HashSet::new(), credited: HashSet::new(), token_messages: HashSet::new() })
}
impl MetadataParser {
    fn report(&mut self, model: &str, provider: Option<&str>, fallback: bool, events: &mut Vec<Value>) {
        if model.encode_utf16().count() > 200 { return; }
        if fallback { self.fell_back = true; }
        else if is_auto_model(model) && self.model.as_deref().is_some_and(|m| !is_auto_model(m)) { return; }
        self.model = Some(model.into());
        self.provider = if fallback { None } else { provider.map(str::to_owned) };
        let key = format!("{}/{model}", self.provider.as_deref().unwrap_or(""));
        if self.seen.insert(key) {
            let mut event = json!({"kind":"model","model":model,"source":"reported"});
            if let Some(p) = &self.provider { if !p.is_empty() { event["provider"] = p.clone().into(); } }
            events.push(event);
        }
    }
    fn attach(&self, event: &mut Value) {
        if let Some(m) = &self.model {
            event["model"] = m.clone().into();
            if let Some(p) = &self.provider { event["provider"] = p.clone().into(); }
        }
    }
}
impl LineParser for MetadataParser {
    fn parse(&mut self, line: &str, stream: &str) -> Vec<Value> {
        let mut events = vec![];
        if self.agent == "dsh" && !self.selected_emitted {
            if let Some(selected) = self.selected.as_deref().filter(|s| !s.trim().is_empty()) { events.push(json!({"kind":"model","model":selected,"source":"selected"})); }
            self.selected_emitted = true;
        }
        let record = parse_json_record(line);
        if let Some(r) = &record {
            let message = &r["message"];
            let part = &r["part"];
            let object = if r["model"].is_object() { &r["model"] } else { &part["model"] };
            let model = r["model"].as_str().or(message["model"].as_str()).or(part["modelID"].as_str()).or(object["modelID"].as_str());
            let provider = r["providerID"].as_str().or(part["providerID"].as_str()).or(object["providerID"].as_str());
            if let Some(m) = model.filter(|m| !m.is_empty()) {
                let fallback = r["type"] == "system" && r["subtype"] == "init" && is_auto_model(m)
                    && self.selected.as_deref().is_some_and(|s| !s.trim().is_empty() && !is_auto_model(s));
                self.report(m, provider, fallback, &mut events);
            }
            if self.agent == "qodercli" && r["type"] == "assistant" {
                let u = &message["usage"];
                if let Some(id) = message["id"].as_str().filter(|id| !id.is_empty() && u.is_object()) {
                    let credits = u["credits"].as_f64();
                    let billable = u["billable"].as_bool();
                    let nominal = u["original_credits"].as_f64().or(credits);
                    let charged = if billable == Some(false) { Some(0.0) } else { credits };
                    if (credits.is_some_and(|v| v >= 0.0) || nominal.is_some_and(|v| v >= 0.0)) && self.credited.insert(id.into()) {
                        let mut event = json!({"kind":"usage","usageId":id,"usageScope":"delta"});
                        if let Some(v) = charged.filter(|v| *v >= 0.0) { event["credits"] = super::number_value(v); }
                        if let Some(v) = nominal.filter(|v| *v >= 0.0) { event["reportedCredits"] = super::number_value(v); }
                        if let Some(v) = billable { event["billable"] = v.into(); }
                        self.attach(&mut event); events.push(event);
                    }
                    let input = u["input_tokens"].as_f64();
                    let output = u["output_tokens"].as_f64();
                    if (input.unwrap_or(0.0) > 0.0 || output.unwrap_or(0.0) > 0.0) && self.token_messages.insert(id.into()) {
                        let mut event = json!({"kind":"usage","usageId":format!("{id}:tokens"),"usageScope":"delta","attributionOnly":true});
                        if input.is_some() { event["inputTokens"] = u["input_tokens"].clone(); }
                        if output.is_some() { event["outputTokens"] = u["output_tokens"].clone(); }
                        self.attach(&mut event); events.push(event);
                    }
                }
            }
            if r["type"] == "result" {
                if let Some(total) = r["total_credits"].as_f64().or(r["usage"]["credits"].as_f64()).filter(|v| *v >= 0.0) {
                    events.push(json!({"kind":"usage","credits":super::number_value(total),"usageScope":"cumulative","usageId":"result"}));
                }
                if !self.fell_back {
                    if let Some(usage) = r["modelUsage"].as_object() {
                        let concrete = self.model.as_deref().is_some_and(|m| !is_auto_model(m)) || usage.keys().any(|n| !n.is_empty() && !is_auto_model(n));
                        for name in model_usage_names(line) {
                            if name.is_empty() || name.encode_utf16().count() > 200 || (is_auto_model(&name) && concrete) { continue; }
                            if self.seen.insert(format!("/{name}")) { events.push(json!({"kind":"model","model":name,"source":"reported"})); }
                        }
                    }
                }
            }
        } else if let Some(fallback) = parse_fallback_model_notice(line) {
            self.report(&fallback, None, is_auto_model(&fallback), &mut events);
        }
        let aggregate = record.as_ref().is_some_and(|r| r["type"] == "result" || r["event"] == "result");
        for mut event in self.parser.parse(line, stream) {
            if event["kind"] == "usage" && event.get("model").is_none() && !aggregate { self.attach(&mut event); }
            if self.agent == "dsh" {
                if event["kind"] == "usage" {
                    if let Some(selected) = self.selected.as_deref().filter(|s| !s.trim().is_empty()) { event["model"] = selected.into(); }
                }
                // DSH's native parser normalizes model records too; emit the identity once.
                if event["kind"] == "model" && events.iter().any(|e| e["kind"] == "model" && e["model"] == event["model"] && e["source"] == event["source"]) {
                    if let Some(effort) = event.get("reasoningEffort") {
                        if let Some(existing) = events.iter_mut().find(|e| e["kind"] == "model" && e["model"] == event["model"]) { existing["reasoningEffort"] = effort.clone(); }
                    }
                    continue;
                }
            }
            events.push(event);
        }
        events
    }
}

// serde_json::Map sorts keys. Keep the CLI's modelUsage insertion order because
// the first equally concrete model is the reported-model tie breaker.
fn model_usage_names(line: &str) -> Vec<String> {
    use serde::{Deserialize, Deserializer, de::{MapAccess, Visitor, IgnoredAny}};
    #[derive(Default)]
    struct OrderedKeys(Vec<String>);
    impl<'de> Deserialize<'de> for OrderedKeys {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self,D::Error> {
            struct Keys;
            impl<'de> Visitor<'de> for Keys {
                type Value = OrderedKeys;
                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("a model usage object") }
                fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value,A::Error> {
                    let mut keys = vec![];
                    while let Some(key) = map.next_key::<String>()? { map.next_value::<IgnoredAny>()?; if !keys.contains(&key) { keys.push(key); } }
                    // Object.keys puts canonical array-index properties first.
                    let index = |s: &str| s.parse::<u32>().ok().filter(|n| *n != u32::MAX && n.to_string() == s);
                    keys.sort_by_key(|s| index(s).map(|n| (false,n)).unwrap_or((true,0)));
                    Ok(OrderedKeys(keys))
                }
            }
            deserializer.deserialize_map(Keys)
        }
    }
    #[derive(Deserialize)]
    struct Report { #[serde(rename = "modelUsage",default)] usage: OrderedKeys }
    serde_json::from_str::<Report>(line).map(|r| r.usage.0).unwrap_or_default()
}

pub fn reported_concrete_model(events: &[Value], selected: Option<&str>) -> Option<String> {
    let requested = selected.map(str::trim).filter(|s| !s.is_empty() && !is_auto_model(s) && !s.eq_ignore_ascii_case("unknown"));
    if requested.is_some() && events.iter().any(|e| e["kind"] == "raw" && e["text"].as_str().and_then(parse_fallback_model_notice).is_some_and(|m| is_auto_model(&m))) { return Some("auto".into()); }
    let mut names = Vec::new(); let mut auto = false;
    for event in events {
        if event["kind"] != "usage" && !(event["kind"] == "model" && event["source"] == "reported") { continue; }
        if let Some(name) = event["model"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
            if is_auto_model(name) { auto = true; }
            else if !name.eq_ignore_ascii_case("unknown") && !names.contains(&name) { names.push(name); }
        }
    }
    let concrete: Vec<_> = names.iter().copied().filter(|n| {
        let s = n.to_ascii_lowercase();
        !(s == "dfmodel" || (s.starts_with('q') && s.ends_with("model") && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')))
    }).collect();
    let pool = if concrete.is_empty() { &names } else { &concrete };
    selected.and_then(|s| pool.iter().find(|n| n.eq_ignore_ascii_case(s.trim()))).or_else(|| pool.first()).map(|s| (*s).to_owned())
        .or_else(|| (auto && requested.is_some()).then(|| "auto".into()))
}

fn config_assignment<'a>(arg: &'a str, key: &str) -> Option<&'a str> {
    let (name, value) = arg.split_once('=')?;
    (name.trim_end() == key).then(|| value.trim_start())
}
pub fn configured_model(args: &[String]) -> Option<String> {
    let mut model = None; let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if matches!(arg.as_str(), "-m" | "--model") && args.get(i+1).is_some_and(|s| !s.is_empty() && !s.starts_with('-')) { i += 1; model = Some(args[i].clone()); }
        else if let Some(v) = arg.strip_prefix("--model=") { model = (!v.is_empty()).then(|| v.into()); }
        else if matches!(arg.as_str(), "-c" | "--config") {
            if let Some(v) = args.get(i+1).and_then(|v| config_assignment(v, "model")) {
                let v = v.strip_prefix(['\'', '"']).unwrap_or(v);
                let v = v.strip_suffix(['\'', '"']).unwrap_or(v);
                if !v.is_empty() && !v.contains(['\'', '"']) { model = Some(v.trim().into()); i += 1; }
            }
        }
        i += 1;
    }
    model
}
pub fn is_valid_model_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 200 && id.as_bytes()[0].is_ascii_alphanumeric()
        && id.bytes().all(|c| c.is_ascii_alphanumeric() || b"._:/#@+-".contains(&c))
}
pub fn apply_model_arg(args: &[String], model: Option<&str>) -> Result<Vec<String>, FleetError> {
    let Some(model) = model else { return Ok(args.to_vec()); };
    if !is_valid_model_id(model) { return Err(FleetError::bad_request("Invalid model id")); }
    let mut result = vec![]; let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if matches!(arg.as_str(), "-m" | "--model") { if args.get(i+1).is_some_and(|s| !s.is_empty() && !s.starts_with('-')) { i += 1; } }
        else if arg.starts_with("--model=") {}
        else if matches!(arg.as_str(), "-c" | "--config") && args.get(i+1).and_then(|s| config_assignment(s, "model")).is_some() { i += 1; }
        else { result.push(arg.clone()); }
        i += 1;
    }
    result.extend(["--model".into(), model.into()]); Ok(result)
}
pub fn apply_reasoning_arg(agent: &str, args: &[String], effort: Option<&str>, model: Option<&str>) -> Result<Vec<String>, FleetError> {
    let Some(effort) = effort else { return Ok(args.to_vec()); };
    if !is_reasoning_level(effort) { return Err(FleetError::bad_request("Invalid thinking level")); }
    let mut result = vec![]; let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if matches!(arg, "--effort" | "--reasoning-effort") || (agent == "qodercli" && matches!(arg,"--thinking"|"--thinking-budget")) { i += 1; }
        else if arg.starts_with("--effort=") || arg.starts_with("--reasoning-effort=") || (agent == "qodercli" && (arg.starts_with("--thinking=") || arg.starts_with("--thinking-budget="))) {}
        else if matches!(arg,"-c"|"--config") && args.get(i+1).and_then(|v| config_assignment(v,"model_reasoning_effort")).is_some() { i += 1; }
        else { result.push(args[i].clone()); }
        i += 1;
    }
    match agent {
        "codex" => result.extend(["-c".into(), format!("model_reasoning_effort=\"{effort}\"")]),
        "agy" | "dsh" => result.extend(["--effort".into(), effort.into()]),
        "qodercli" => result.extend(if matches!(effort,"off"|"none") { ["--thinking".into(),"disabled".into()] } else { ["--reasoning-effort".into(),effort.into()] }),
        "opencode" => {
            if let Some(selected) = model.map(str::to_owned).or_else(|| configured_model(args)).filter(|s| !s.is_empty()) {
                return apply_model_arg(&result, Some(&format!("{}#{effort}", selected.split('#').next().unwrap_or(""))));
            }
            return Err(FleetError::bad_request("Thinking override is not supported by this agent"));
        }
        _ => return Err(FleetError::bad_request("Thinking override is not supported by this agent")),
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::adapters::{get_adapter, strings};
    #[test]
    fn fallback_notices_and_selected_auto() {
        for notice in ["Model \"Qwen4-Max-Preview\" is not available right now; using \"auto\" instead.", "Model \"Qwen4-Max-Preview\" is not in the listed models; falling back to auto for this session"] {
            assert_eq!(parse_fallback_model_notice(notice).as_deref(), Some("auto"));
        }
        assert_eq!(parse_fallback_model_notice("Model 'a' is not available; using 'Vendor/Big' instead").as_deref(), Some("Vendor/Big"));
        let mut p = with_metadata(get_adapter("qodercli").create_parser(), "qodercli", Some("chosen"));
        p.parse(r#"{"type":"system","subtype":"init","model":"auto"}"#, "stdout");
        let result = p.parse(r#"{"type":"result","modelUsage":{"qmodel_latest":{}}}"#, "stdout");
        assert!(!result.iter().any(|e| e["kind"] == "model"));
    }
    #[test]
    fn credits_tokens_dedupe_and_aggregate_identity() {
        let mut p = with_metadata(get_adapter("qodercli").create_parser(), "qodercli", None);
        let line = r#"{"type":"assistant","message":{"id":"m1","model":"qfmodel","usage":{"credits":2,"original_credits":3,"billable":false,"input_tokens":7,"output_tokens":3}}}"#;
        let events = p.parse(line,"stdout");
        assert!(events.iter().any(|e| e["credits"].as_f64() == Some(0.0) && e["reportedCredits"].as_f64() == Some(3.0)));
        assert!(events.iter().any(|e| e["attributionOnly"] == true && e["model"] == "qfmodel"));
        assert!(!p.parse(line,"stdout").iter().any(|e| e["kind"] == "usage"));
        let events = p.parse(r#"{"type":"result","total_credits":0,"usage":{"input_tokens":5},"modelUsage":{"auto":{},"Display":{}}}"#,"stdout");
        assert!(events.iter().filter(|e| e["kind"] == "usage").all(|e| e.get("model").is_none()));
        assert_eq!(reported_concrete_model(&events, None).as_deref(),Some("Display"));
    }
    #[test]
    fn flags_and_validation() {
        let args = strings(&["--model","one","-c","model=\"two\"","--effort=low","--foo"]);
        assert_eq!(configured_model(&args).as_deref(),Some("two"));
        assert_eq!(apply_model_arg(&args,Some("new")).unwrap(),strings(&["--effort=low","--foo","--model","new"]));
        assert_eq!(apply_model_arg(&args,Some("bad space")).unwrap_err().message,"Invalid model id");
        assert_eq!(apply_reasoning_arg("fake",&[],Some("bad"),None).unwrap_err().message,"Invalid thinking level");
        assert_eq!(apply_reasoning_arg("fake",&[],Some("high"),None).unwrap_err().message,"Thinking override is not supported by this agent");
        assert_eq!(apply_reasoning_arg("qodercli",&strings(&["--thinking-budget","3"]),Some("off"),None).unwrap(),strings(&["--thinking","disabled"]));
        assert_eq!(apply_reasoning_arg("opencode",&[],Some("high"),Some("vendor/model#low")).unwrap(),strings(&["--model","vendor/model#high"]));
        for agent in ["agy","dsh"] { assert_eq!(apply_reasoning_arg(agent,&[],Some("high"),None).unwrap(),strings(&["--effort","high"])); }
    }
    #[test]
    fn model_switch_provider_order_and_empty_metadata() {
        let mut p = with_metadata(get_adapter("qodercli").create_parser(),"qodercli",None);
        assert!(!p.parse(r#"{"type":"assistant","message":{"id":"","model":"","usage":{"credits":1}}}"#,"stdout").iter().any(|e| e["kind"] == "model" || e["kind"] == "usage"));
        p.parse(r#"{"type":"system","subtype":"init","model":"Display"}"#,"stdout");
        let events = p.parse(r#"{"type":"assistant","message":{"id":"m","model":"auto","usage":{"credits":1}}}"#,"stdout");
        assert!(events.iter().any(|e| e["kind"] == "usage" && e["model"] == "Display"));
        let events = p.parse(r#"{"type":"result","modelUsage":{"Zulu":{},"Alpha":{},"auto":{}}}"#,"stdout");
        assert_eq!(events.iter().filter(|e| e["kind"] == "model").map(|e| e["model"].as_str().unwrap()).collect::<Vec<_>>(),vec!["Zulu","Alpha"]);
        let mut p = with_metadata(get_adapter("opencode").create_parser(),"opencode",None);
        p.parse(r#"{"type":"step_start","part":{"model":{"modelID":"small","providerID":"vendor"}}}"#,"stdout");
        let events = p.parse(r#"{"type":"step_finish","part":{"tokens":{"input":1}}}"#,"stdout");
        assert_eq!(events[0]["model"],"small"); assert_eq!(events[0]["provider"],"vendor");
    }
    #[test]
    fn dsh_wrapper_selection_and_model_report_are_not_lost_or_duplicated() {
        let mut p = with_metadata(get_adapter("dsh").create_parser(),"dsh",Some("selected/model"));
        let events = p.parse(r#"{"type":"model","model":"reported/model","effort":"high"}"#,"stdout");
        assert_eq!(events.len(),2); assert_eq!(events[0]["source"],"selected");
        assert_eq!(events[1]["reasoningEffort"],"high");
        let events = p.parse(r#"{"type":"step_end","stepId":"one","model":"reported/model","usage":{"inputTokens":2}}"#,"stdout");
        assert_eq!(events[0]["kind"],"usage"); assert_eq!(events[0]["model"],"selected/model");
    }
}
