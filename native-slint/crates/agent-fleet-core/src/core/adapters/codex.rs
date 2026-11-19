//! OpenAI Codex JSONL, sandbox command construction and quota reset hints.
use serde_json::{json, Value};
use super::*;

pub fn codex_sandbox_args() -> Vec<String> { strings(&["-c","sandbox_workspace_write.network_access=true"]) }
pub fn is_quota_error_text(text: &str) -> bool {
    let normalized = text.replace(['\u{2018}','\u{2019}','\u{02bc}','\u{ff07}'],"'");
    let source = normalized.split(|c: char| c.is_whitespace() || c == '\u{feff}').filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ").to_ascii_lowercase();
    if text_pattern(&source,"usage limit",false,true)
        || text_pattern(&source,"rate limit",true,false)
        || text_pattern(&source,"insufficient quota|balance|funds|credits|credit",true,true)
        || text_pattern(&source,"exceeded your quota",false,true)
        || text_pattern(&source,"exceeded your current quota",false,true)
        || text_pattern(&source,"quota|usage|credit exceeded|exhausted|reached",false,true)
        || text_pattern(&source,"hit your usage|rate|monthly|weekly limit",false,true) { return true; }
    let status = text_pattern(&source,"402|429",false,true) || text_pattern(&source,"payment required",false,false) || text_pattern(&source,"too many requests",false,false);
    status && text_pattern(&source,"quota|balance|credit|billing|usage|limit",false,true)
}

/// The reference's small phrase grammar, implemented without a new regex crate.
fn text_pattern(source: &str, pattern: &str, flexible_separator: bool, end_boundary: bool) -> bool {
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    for (start, _) in source.char_indices() {
        if start > 0 && word(source.as_bytes()[start-1]) { continue; }
        let mut pos = start; let mut matched = true;
        for (index, token) in pattern.split(' ').enumerate() {
            if index > 0 {
                let before = pos;
                while source.as_bytes().get(pos).is_some_and(|c| if flexible_separator { b" _-".contains(c) } else { *c == b' ' }) { pos += 1; }
                if !flexible_separator && pos == before { matched = false; break; }
            }
            let Some(literal) = token.split('|').find(|p| source[pos..].starts_with(p)) else { matched = false; break; };
            pos += literal.len();
        }
        if matched && (!end_boundary || !source.as_bytes().get(pos).is_some_and(|c| word(*c))) { return true; }
    }
    false
}

#[derive(Clone, Debug, PartialEq)]
pub struct QuotaResetHint { pub reset_at: Option<u64>, pub reset_text: Option<String> }

// Windows time conversion preserves JS Date's local-time interpretation and DST rules.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SystemTime { year: u16, month: u16, weekday: u16, day: u16, hour: u16, minute: u16, second: u16, millis: u16 }
#[repr(C)]
#[derive(Default)]
struct FileTime { low: u32, high: u32 }
#[link(name = "kernel32")]
unsafe extern "system" {
    fn FileTimeToSystemTime(ft: *const FileTime, st: *mut SystemTime) -> i32;
    fn SystemTimeToFileTime(st: *const SystemTime, ft: *mut FileTime) -> i32;
    fn SystemTimeToTzSpecificLocalTime(tz: *const std::ffi::c_void, utc: *const SystemTime, local: *mut SystemTime) -> i32;
    fn TzSpecificLocalTimeToSystemTime(tz: *const std::ffi::c_void, local: *const SystemTime, utc: *mut SystemTime) -> i32;
}
fn epoch(st: SystemTime, local: bool) -> Option<u64> {
    let mut utc = st; let mut ft = FileTime::default();
    unsafe {
        if local && TzSpecificLocalTimeToSystemTime(std::ptr::null(), &st, &mut utc) == 0 { return None; }
        if SystemTimeToFileTime(&utc,&mut ft) == 0 { return None; }
    }
    let ticks = ((ft.high as u64) << 32) | ft.low as u64;
    (ticks / 10000).checked_sub(11_644_473_600_000)
}
fn local_time(ms: u64) -> Option<SystemTime> {
    let ticks = ms.checked_add(11_644_473_600_000)?.checked_mul(10000)?;
    let ft = FileTime { low: ticks as u32, high: (ticks >> 32) as u32 };
    let mut utc = SystemTime::default(); let mut local = SystemTime::default();
    unsafe {
        if FileTimeToSystemTime(&ft,&mut utc) == 0 || SystemTimeToTzSpecificLocalTime(std::ptr::null(),&utc,&mut local) == 0 { return None; }
    }
    Some(local)
}
fn number(s: &str, start: usize, end: usize) -> Option<u16> { s.get(start..end)?.parse().ok() }
fn clock_prefix(source: &str) -> bool {
    let normalized = source.split_whitespace().collect::<Vec<_>>().join(" ");
    let prefix = normalized.trim_end();
    let prefixes = [Some(prefix),prefix.strip_suffix("at"),prefix.strip_suffix("on"),prefix.strip_suffix("from")];
    prefixes.into_iter().flatten().any(|p| {
        let p = p.trim_end();
        ["try again","try later","retry","resets","reset","available","again","at"].iter().any(|key| {
            p.strip_suffix(key).is_some_and(|before| before.is_empty() || !before.as_bytes().last().is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_'))
        })
    })
}
fn named_date(tail: &str) -> Option<(u16,u16,usize)> {
    fn ws(s: &str) -> Option<&str> { let rest = s.trim_start(); (rest.len() < s.len()).then_some(rest) }
    let date = ws(ws(tail)?.strip_prefix("on")?)?;
    let first_len = date.bytes().take_while(|c| c.is_ascii_alphabetic()).take(9).count();
    let (day,month,end) = if first_len >= 3 {
        let rest = ws(&date[first_len..])?;
        let len = rest.bytes().take_while(u8::is_ascii_digit).take(2).count();
        (rest[..len].parse::<u16>().ok()?,&date[..first_len],tail.len()-rest.len()+len)
    } else {
        let len = date.bytes().take_while(u8::is_ascii_digit).take(2).count();
        let rest = ws(&date[len..])?;
        let month_len = rest.bytes().take_while(u8::is_ascii_alphabetic).take(9).count();
        if month_len < 3 { return None; }
        (date[..len].parse::<u16>().ok()?,&rest[..month_len],tail.len()-rest.len()+month_len)
    };
    let months = ["jan","feb","mar","apr","may","jun","jul","aug","sep","oct","nov","dec"];
    let month = months.iter().position(|m| month.get(..3) == Some(*m))? as u16+1;
    Some((day,month,end))
}
fn iso_hint(source: &str) -> Option<QuotaResetHint> {
    for (i, _) in source.char_indices().filter(|(_,c)| c.is_ascii_digit()) {
        let s = &source[i..]; let b = s.as_bytes();
        if i > 0 && source.as_bytes()[i-1].is_ascii_alphanumeric() { continue; }
        if b.get(4) != Some(&b'-') || b.get(7) != Some(&b'-') { continue; }
        let mut st = SystemTime { year: number(s,0,4)?, month: number(s,5,7)?, day: number(s,8,10)?, ..Default::default() };
        let mut len = 10; let mut local = false; let mut offset = 0i64;
        if matches!(b.get(10),Some(b'T'|b' ')) && b.get(13) == Some(&b':') {
            st.hour = number(s,11,13)?; st.minute = number(s,14,16)?; len = 16; local = true;
            if b.get(len) == Some(&b':') { st.second = number(s,len+1,len+3)?; len += 3;
                if b.get(len) == Some(&b'.') {
                    len += 1; let start = len;
                    while len < b.len() && b[len].is_ascii_digit() && len-start < 3 { len += 1; }
                    let digits = s.get(start..len)?; st.millis = digits.parse::<u16>().ok()? * 10u16.pow((3-digits.len()) as u32);
                }
            }
            let mut zone = len;
            while b.get(zone).is_some_and(u8::is_ascii_whitespace) { zone += 1; }
            if b.get(zone) == Some(&b'Z') { local = false; len = zone+1; }
            else if matches!(b.get(zone),Some(b'+'|b'-')) {
                let sign = if b[zone] == b'+' { 1 } else { -1 };
                let hours = number(s,zone+1,zone+3)? as i64;
                let minute_start = zone+3+usize::from(b.get(zone+3) == Some(&b':'));
                let minutes = number(s,minute_start,minute_start+2)? as i64;
                if hours > 23 || minutes > 59 { continue; }
                offset = sign * (hours*60+minutes)*60000; local = false; len = minute_start+2;
            }
        }
        if let Some(at) = epoch(st,local).and_then(|at| u64::try_from(at as i64-offset).ok()) {
            return Some(QuotaResetHint { reset_at: Some(at), reset_text: Some(s[..len].trim().into()) });
        }
    }
    None
}

pub fn parse_quota_reset_hint(text: &str, now_ms: Option<u64>) -> Option<QuotaResetHint> {
    let now = now_ms.unwrap_or_else(|| std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64);
    if text.trim().is_empty() { return None; }
    if let Some(hint) = iso_hint(text) { return Some(hint); }
    let source = text.to_ascii_lowercase();
    for (i, _) in source.char_indices() {
        if i > 0 && source.as_bytes()[i-1].is_ascii_alphanumeric() { continue; }
        let s = &source[i..];
        let rest = s.strip_prefix("in ").or_else(|| s.strip_prefix("after "));
        if let Some(rest) = rest {
            let rest = rest.trim_start();
            let len = rest.bytes().take_while(|c| c.is_ascii_digit() || *c == b'.').count();
            if let Ok(amount) = rest[..len].parse::<f64>() {
                let tail = rest[len..].trim_start();
                let unit: String = tail.chars().take_while(char::is_ascii_alphabetic).collect();
                let multiplier = match unit.as_str() {
                    "s"|"sec"|"secs"|"second"|"seconds" => 1000.0,
                    "m"|"min"|"mins"|"minute"|"minutes" => 60000.0,
                    "h"|"hr"|"hrs"|"hour"|"hours" => 3600000.0,
                    "d"|"day"|"days" => 86400000.0, _ => continue,
                };
                let original = &text[i..];
                let unit_start = s.len()-tail.len();
                return Some(QuotaResetHint { reset_at: Some(now.saturating_add((amount*multiplier) as u64)), reset_text: Some(format!("{} {}",&rest[..len],&original[unit_start..unit_start+unit.len()])) });
            }
        }
    }
    for (i, _) in source.char_indices().filter(|(_,c)| c.is_ascii_digit()) {
        if i > 0 && source.as_bytes()[i-1].is_ascii_digit() { continue; }
        let s = &source[i..]; let digits = s.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 || digits > 2 || s.as_bytes().get(digits) != Some(&b':') { continue; }
        if !clock_prefix(&source[..i]) { continue; }
        let (Some(mut hour),Some(minute)) = (number(s,0,digits),number(s,digits+1,digits+3)) else { continue; };
        let mut len = digits+3; let tail = s.get(len..)?.trim_start();
        let whitespace = s.len()-len-tail.len();
        if tail.starts_with(['a','p']) {
            let rest = tail[1..].strip_prefix('.').unwrap_or(&tail[1..]).trim_start();
            if let Some(after_m) = rest.strip_prefix('m') {
                let mut end = tail.len()-after_m.len();
                if after_m.starts_with('.') { end += 1; }
                // A sentence's final dot is not part of an undotted "PM".
                if tail[..end].ends_with('.') && !tail[..end].contains(".m.") { end -= 1; }
                len += whitespace+end;
                if tail.starts_with('p') && hour < 12 { hour += 12; }
                else if tail.starts_with('a') && hour == 12 { hour = 0; }
            }
        }
        if hour > 23 || minute > 59 { continue; }
        let mut st = local_time(now)?; st.hour = hour; st.minute = minute; st.second = 0; st.millis = 0;
        let tail = s.get(len..)?;
        let named = named_date(tail);
        if let Some((day,month,consumed)) = named {
            if day == 0 || day > 31 { return None; }
            st.day = day; st.month = month; len += consumed;
        }
        let mut at = epoch(st,true)?;
        if named.is_some() { if at < now.saturating_sub(86400000) { st.year += 1; at = epoch(st,true)?; } }
        else if at < now.saturating_sub(60000) { at += 86400000; }
        return Some(QuotaResetHint { reset_at: Some(at), reset_text: Some(text[i..i+len].trim().into()) });
    }
    None
}
pub(super) fn error_event(text: &str) -> Value {
    let quota = is_quota_error_text(text);
    let mut event = json!({"kind":"error","category":if quota {"quota"} else {"agent"},"text":text});
    if quota { if let Some(hint) = parse_quota_reset_hint(text,None) {
        if let Some(at) = hint.reset_at { event["resetAt"] = at.into(); }
        if let Some(t) = hint.reset_text { event["resetText"] = t.into(); }
    } }
    event
}
pub fn parse_codex_line(line: &str, stream: &str) -> Vec<Value> {
    let Some(r) = parse_json_record(line) else {
        return vec![if stream == "stderr" && is_quota_error_text(line) { error_event(line) } else { raw_event(line,stream) }];
    };
    let mut events = vec![];
    match r["type"].as_str().unwrap_or("") {
        "error" | "turn.failed" => {
            let text = if r["type"] == "turn.failed" { r["error"]["message"].as_str().or(r["message"].as_str()) }
                else { r["message"].as_str().or(r["error"]["message"].as_str()) }.or(r["error"].as_str());
            if let Some(text) = text { events.push(error_event(text)); }
        }
        "thread.started" => if let Some(id) = r["thread_id"].as_str() { events.push(json!({"kind":"session","id":id})); },
        "item.started" | "item.completed" => {
            let item = &r["item"];
            match item["type"].as_str().unwrap_or("") {
                "agent_message" => if let Some(text) = item["text"].as_str() { events.push(json!({"kind":"message","text":text})); },
                "file_change" => if let Some(path) = item["path"].as_str() { events.push(json!({"kind":"file_edit","path":path})); },
                "command_execution" => {
                    let mut event = json!({"kind":"command","cmd":item["command"].as_str().unwrap_or("")});
                    if r["type"] == "item.completed" {
                        if item["exit_code"].is_number() { event["exitCode"] = item["exit_code"].clone(); }
                        if item["aggregated_output"].is_string() { event["output"] = item["aggregated_output"].clone(); }
                    }
                    events.push(event);
                }
                _ => {},
            }
        }
        "turn.completed" if r["usage"].is_object() => events.push(usage_from(&r["usage"],UsageKeys { input: Some("input_tokens"), cached: Some("cached_input_tokens"), output: Some("output_tokens"), reasoning: Some("reasoning_output_tokens"), ..Default::default() })),
        _ => {},
    }
    events_or_raw(events,line,stream)
}
pub struct CodexAdapter;
impl AgentAdapter for CodexAdapter {
    fn id(&self) -> &str { "codex" }
    fn headless_supported(&self) -> bool { true }
    fn detect(&self, cfg: &AgentConfig) -> DetectResult { detect_cli(cfg.bin.as_deref(),None,None) }
    fn headless(&self, i: &HeadlessInput<'_>) -> Result<HeadlessSpec,FleetError> {
        let cache = std::path::Path::new(i.brief_file).parent().unwrap_or_else(|| std::path::Path::new(".")).join("npm-cache").to_string_lossy().into_owned();
        let mut args = strings(&["exec","--json","-s","workspace-write","-C",i.cwd]);
        args.extend(codex_sandbox_args());
        args.extend(["--add-dir".into(),cache.clone(),"-c".into(),format!("shell_environment_policy.set.NPM_CONFIG_CACHE={}",json!(cache))]);
        args.extend_from_slice(i.extra_args);
        if let Some(id) = i.session_id.filter(|s| !s.is_empty()) { args.extend(strings(&["resume",id])); }
        args.push("-".into());
        Ok(HeadlessSpec { cmd: i.bin.into(), args, env: vec![("NPM_CONFIG_CACHE".into(),cache)], stdin: Some(i.brief.into()) })
    }
    fn create_parser(&self) -> Box<dyn LineParser> { Box::new(parse_codex_line) }
    fn interactive(&self, i: &InteractiveInput<'_>) -> InteractiveSpec { interactive_spec(i,Some("resume")) }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn real_fixture() {
        let events: Vec<_> = include_str!("../../../../../../server/adapters/__fixtures__/codex/success.stdout.txt").lines().flat_map(|l| parse_codex_line(l,"stdout")).collect();
        for kind in ["session","message","command","usage"] { assert!(events.iter().any(|e| e["kind"] == kind)); }
        let usage = events.iter().find(|e| e["kind"] == "usage").unwrap();
        assert_eq!(usage["inputTokens"].as_f64(),Some(37828.0)); assert_eq!(usage["cachedInputTokens"].as_f64(),Some(26880.0));
        assert_eq!(usage["reasoningTokens"].as_f64(),Some(56.0));
    }
    #[test]
    fn quota_context_and_smart_apostrophes() {
        for text in ["You’ve hit your usage limit", "HTTP 429 usage exhausted", "402 insufficient balance", "rate_limit_exceeded", "insufficient_quota", "insufficient credits", "insufficient__funds", "usage\u{feff}limit"] { assert!(is_quota_error_text(text),"{text}"); }
        for text in ["HTTP 429 upstream unavailable", "402", "503 network failure", "no quota problem", "rate card", "usage.limit", "quota_exhausted"] { assert!(!is_quota_error_text(text),"{text}"); }
    }
    #[test]
    fn quota_reset_formats_and_rollovers() {
        let now = epoch(SystemTime { year:2026,month:11,day:4,hour:14,..Default::default() },true).unwrap();
        let relative = parse_quota_reset_hint("try again in 15 minutes",Some(now)).unwrap();
        assert_eq!(relative.reset_at,Some(now+900000)); assert_eq!(relative.reset_text.as_deref(),Some("15 minutes"));
        let iso = parse_quota_reset_hint("resets at 2026-11-14T15:00:00Z",Some(now)).unwrap();
        assert_eq!(iso.reset_at,Some(1794668400000));
        let clock = parse_quota_reset_hint("try again at 1:13 PM.",Some(now)).unwrap();
        assert_eq!(clock.reset_text.as_deref(),Some("1:13 PM")); assert!(clock.reset_at.unwrap() > now);
        for text in ["resets 3:17 PM on 4 Nov", "resets 3:17 PM on Nov 4"] {
            assert!(parse_quota_reset_hint(text,Some(now)).unwrap().reset_at.unwrap() > now);
            let next_year = parse_quota_reset_hint(text,Some(now+3*86400000)).unwrap().reset_at.unwrap();
            assert_eq!(local_time(next_year).unwrap().year,2027);
        }
        assert!(parse_quota_reset_hint("no hint",Some(now)).is_none());
        assert!(parse_quota_reset_hint("chat 1:13",Some(now)).is_none());
        assert!(parse_quota_reset_hint("unavailable 1:13",Some(now)).is_none());
        assert_eq!(parse_quota_reset_hint("try again at 1:13 p.m.",Some(now)).unwrap().reset_text.as_deref(),Some("1:13 p.m."));
        assert_eq!(parse_quota_reset_hint("resets 3:17 PM on Nov 4.",Some(now)).unwrap().reset_text.as_deref(),Some("3:17 PM on Nov 4"));
    }
}
