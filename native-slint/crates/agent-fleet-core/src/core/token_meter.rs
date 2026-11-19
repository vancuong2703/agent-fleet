//! Deterministic approximate token counts and Qoder stream attribution.

use std::collections::{HashMap, HashSet};
use serde_json::{Value, json};

/// A bounded Unicode-aware estimate, not an authoritative tokenizer report.
/// ASCII words/numbers use four-character chunks; non-ASCII word runs use
/// roughly 1.5 codepoints/token. Punctuation and whitespace form separate runs.
pub fn count_tokens(text: &str) -> Option<u64> {
    if text.is_empty() { return Some(0); }
    if text.encode_utf16().take(2_000_001).count() > 2_000_000 { return None; }
    let mut total = 0;
    let mut category = 0;
    let mut length: u64 = 0;
    let chunk = |category, length: u64| match category {
        1 | 2 | 4 => length.div_ceil(4),
        3 => (length * 2).div_ceil(3),
        _ => length,
    };
    for c in text.chars() {
        let next = if c.is_whitespace() { 4 } else if c.is_ascii_alphabetic() { 1 }
            else if c.is_ascii_digit() { 2 } else if c.is_alphanumeric() { 3 } else { 5 };
        if next != category { total += chunk(category, length); length = 0; category = next; }
        length += 1;
    }
    Some((total + chunk(category, length)).max(1))
}

fn text_content(value: &Value) -> Option<String> {
    if let Some(text) = value.as_str() { return Some(text.to_string()); }
    value.as_array().map(|parts| parts.iter().filter_map(|p| p["text"].as_str()).collect())
}

fn fresh_text(blocks: &mut HashMap<(String, String), String>, id: &str, key: String, next: &str) -> u64 {
    let previous = blocks.entry((id.to_string(), key)).or_default();
    let fresh = if next == previous { "" } else if !previous.is_empty() {
        next.strip_prefix(previous.as_str()).unwrap_or(next)
    } else { next };
    let count = count_tokens(fresh).unwrap_or(0);
    *previous = next.to_string();
    count
}

pub fn create_qoder_meter(brief: &str) -> Box<dyn FnMut(&str) -> Vec<Value> + Send> {
    let brief = brief.to_string();
    let mut counted_blocks = HashMap::new();
    let mut seen_tool_use = HashSet::new();
    let mut seen_tool_result = HashSet::new();
    let mut brief_counted = false;
    let mut last_model: Option<String> = None;
    Box::new(move |line| {
        let Ok(record) = serde_json::from_str::<Value>(line.trim().trim_start_matches('\u{feff}')) else { return Vec::new(); };
        let mut input = 0;
        let mut output = 0;
        let id;
        match record["type"].as_str() {
            Some("assistant") => {
                let message = &record["message"];
                let Some(message_id) = message["id"].as_str() else { return Vec::new(); };
                id = message_id.to_string();
                if let Some(model) = message["model"].as_str() { last_model = Some(model.to_string()); }
                if let Some(parts) = message["content"].as_array() {
                    for (index, part) in parts.iter().enumerate() {
                        match part["type"].as_str() {
                            Some("text") => output += fresh_text(&mut counted_blocks, &id, format!("{index}:text"), part["text"].as_str().unwrap_or("")),
                            Some("thinking") => output += fresh_text(&mut counted_blocks, &id, format!("{index}:thinking"), part["thinking"].as_str().unwrap_or("")),
                            Some("tool_use") => {
                                if let Some(tool_id) = part["id"].as_str() {
                                    if seen_tool_use.insert(format!("{id}\0{tool_id}")) {
                                        if let Some(value) = part.get("input") { output += count_tokens(&value.to_string()).unwrap_or(0); }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                if !brief_counted { brief_counted = true; input += count_tokens(&brief).unwrap_or(0); }
            }
            Some("user") => {
                let message = &record["message"];
                let mut result_id = None;
                if let Some(parts) = message["content"].as_array() {
                    for part in parts {
                        if part["type"] != "tool_result" { continue; }
                        let tool_id = part["tool_use_id"].as_str();
                        let key = tool_id.map(str::to_string).unwrap_or_else(|| format!("#{}", seen_tool_result.len()));
                        if !seen_tool_result.insert(key) { continue; }
                        let Some(text) = text_content(&part["content"]) else { continue; };
                        input += count_tokens(&text).unwrap_or(0);
                        if result_id.is_none() { result_id = tool_id; }
                    }
                }
                id = message["id"].as_str().or(result_id).unwrap_or("tool_result").to_string();
            }
            _ => return Vec::new(),
        }
        if input == 0 && output == 0 { return Vec::new(); }
        let mut event = json!({"kind":"usage", "tokenSource":"measured", "attributionOnly":true,
            "usageScope":"delta", "usageId":format!("{id}:measured")});
        if let Some(model) = &last_model { event["model"] = model.clone().into(); }
        if input > 0 { event["inputTokens"] = input.into(); }
        if output > 0 { event["outputTokens"] = output.into(); }
        vec![event]
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const FIXTURE: &str = include_str!("../../../../../server/adapters/__fixtures__/qodercli/success.stdout.txt");

    fn total(events: &[Value], field: &str) -> u64 {
        events.iter().filter_map(|v| v[field].as_u64()).sum()
    }

    #[test]
    fn unicode_counts_and_utf16_guard() {
        assert_eq!(count_tokens(""), Some(0));
        for text in ["hello world", "xin chào", "你好", "😀", " "] {
            assert!(count_tokens(text).unwrap() > 0);
            assert_eq!(count_tokens(text), count_tokens(text));
        }
        assert_eq!(count_tokens(&"x".repeat(2_000_001)), None);
        assert_eq!(count_tokens(&"😀".repeat(1_000_001)), None);
        assert!(count_tokens(&"x".repeat(2_000_000)).is_some());
    }

    #[test]
    fn fixture_measured_deltas_dedup_and_brief_once() {
        let brief = "Tạo file hello.txt chứa xin chào.";
        let mut meter = create_qoder_meter(brief);
        let events: Vec<_> = FIXTURE.lines().flat_map(&mut meter).collect();
        assert!(!events.is_empty());
        for event in &events {
            assert_eq!(event["tokenSource"], "measured");
            assert_eq!(event["attributionOnly"], true);
            assert_eq!(event["usageScope"], "delta");
            assert_eq!(event["model"], "qfmodel");
            assert!(event["usageId"].as_str().unwrap().ends_with(":measured"));
        }
        assert!(total(&events, "outputTokens") > 0);
        assert!(total(&events, "inputTokens") > count_tokens(brief).unwrap());
        assert!(FIXTURE.lines().flat_map(&mut meter).collect::<Vec<_>>().is_empty());
        let mut meter = create_qoder_meter(brief);
        let assistant: Vec<_> = FIXTURE.lines().filter(|line| {
            serde_json::from_str::<Value>(line).unwrap()["type"] == "assistant"
        }).flat_map(&mut meter).collect();
        assert_eq!(total(&assistant, "inputTokens"), count_tokens(brief).unwrap());
    }

    #[test]
    fn suffixes_tool_inputs_and_results_are_counted_once() {
        let mut meter = create_qoder_meter("brief");
        let assistant = |text: &str| json!({"type":"assistant","message":{"id":"a","model":"m","content":[
            {"type":"text","text":text},{"type":"thinking","thinking":"think"},
            {"type":"tool_use","id":"t","input":{"a":1}}
        ]}}).to_string();
        assert!(!meter(&assistant("hello")).is_empty());
        assert!(meter(&assistant("hello")).is_empty());
        assert_eq!(meter(&assistant("hello world"))[0]["outputTokens"], count_tokens(" world").unwrap());
        assert_eq!(meter(&assistant("replacement"))[0]["outputTokens"], count_tokens("replacement").unwrap());
        let user = json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t","content":[{"text":"answer"},{"text":"more"}]}]}}).to_string();
        assert_eq!(meter(&user)[0]["inputTokens"], count_tokens("answermore").unwrap());
        assert!(meter(&user).is_empty());
        for line in ["not json", "[]", "null", "{}"] { assert!(meter(line).is_empty()); }
    }
}
