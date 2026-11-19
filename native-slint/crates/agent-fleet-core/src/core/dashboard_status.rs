//! Dashboard CLI status parsers, local profile enrichment, OpenCode key-pool
//! probing, and headless ConPTY Qoder status/picker walking
//! (`server/dashboard/parsers/*.ts`, `server/key-pools.ts`, `server/terminal-status.ts`).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use reqwest::blocking::Client;
use reqwest::redirect::Policy;
use serde_json::Value;

use crate::core::adapters::opencode::opencode_no_mcp_env;
use crate::core::quota::{
    AGY_AUTH_REQUIRED, CodexQuotaData, CommandProbeResult, codex_quota_data, parse_timestamp,
    run_probe, strip_ansi,
};
use crate::core::usage::{apply_model_catalog, model_key, read_model_catalog};
use crate::core::{CorePaths, FleetConfig};
use crate::protocol::{
    CurrentModel, DashboardAccount, DashboardBalance, DashboardCheck, DashboardDetail,
    DashboardQuota, DashboardQuotaWindow, KeyPool, KeyPoolKey, ModelOffer, PlanInfo,
};
use crate::win_pty::{OwnedPty, PtyConfig};

const PROBE_TIMEOUT: Duration = Duration::from_secs(8);
const PROBE_MAX_OUTPUT: usize = 16_000;
const MAX_LOCAL_PROFILE_BYTES: usize = 256_000;

pub const POOL_STATS_TIMEOUT_MS: u64 = 1_500;
pub const POOL_DOWN_REASON: &str = "pool không chạy";
pub const POOL_INVALID_REASON: &str = "dữ liệu pool không hợp lệ";
pub const POOL_HOST_REASON: &str = "chỉ hỗ trợ host loopback";
const LOOPBACK_HOST: &str = "127.0.0.1";
const MAX_STATS_BYTES: usize = 256 * 1024;

const QODER_TERMINAL_TIMEOUT: Duration = Duration::from_secs(15);
const QODER_PICKER_GROUPS: usize = 3;
const QODER_PICKER_MAX_HOPS: usize = 6;
const QODER_PICKER_MAX_SETTLES: usize = 3;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ParsedCliStatus {
    pub account: Option<DashboardAccount>,
    pub quota: DashboardBalance,
    pub credits: DashboardBalance,
    pub details: Vec<DashboardDetail>,
    pub quotas: Vec<DashboardQuota>,
    pub plan: Option<PlanInfo>,
    pub current_model: Option<CurrentModel>,
    pub models: Option<Vec<ModelOffer>>,
    pub quota_windows: Option<Vec<DashboardQuotaWindow>>,
    pub key_pools: Option<Vec<KeyPool>>,
    pub highlights: Option<Vec<String>>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DashboardEnrichment {
    pub plan: Option<PlanInfo>,
    pub current_model: Option<CurrentModel>,
    pub models: Option<Vec<ModelOffer>>,
    pub quota_windows: Option<Vec<DashboardQuotaWindow>>,
    pub key_pools: Option<Vec<KeyPool>>,
    pub highlights: Option<Vec<String>>,
}

/// Metadata slice of one `key-pool.json` entry (`keys` credentials are never read).
#[derive(Clone, Debug, PartialEq)]
pub struct KeyPoolDefinition {
    pub name: String,
    pub port: u16,
    pub host: String,
    pub output_limit: f64,
    pub request_limit: f64,
    pub window_days: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QoderGroupKind {
    Retry,
    Priced,
    Empty,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QoderGroupSight {
    pub kind: QoderGroupKind,
    pub record: bool,
    pub stop: bool,
}

/// Deterministic controller for walking Qoder's `/model` picker Tab groups.
pub struct QoderPickerWalk {
    groups: usize,
    max_hops: usize,
    seen: HashSet<String>,
    screens: Vec<String>,
    hops: usize,
}

impl Default for QoderPickerWalk {
    fn default() -> Self {
        Self::new()
    }
}

impl QoderPickerWalk {
    pub fn new() -> Self {
        Self::with_limits(QODER_PICKER_GROUPS, QODER_PICKER_MAX_HOPS)
    }

    pub fn with_limits(groups: usize, max_hops: usize) -> Self {
        Self {
            groups: groups.max(1),
            max_hops: max_hops.max(1),
            seen: HashSet::new(),
            screens: Vec::new(),
            hops: 0,
        }
    }

    pub fn screens(&self) -> &[String] {
        &self.screens
    }

    pub fn into_screens(self) -> Vec<String> {
        self.screens
    }

    pub fn groups_visited(&self) -> usize {
        self.seen.len()
    }

    pub fn observe(&mut self, view: &str) -> QoderGroupSight {
        let priced = is_qoder_picker_screen(view);
        let empty = !priced && has_no_models_in_group(view);
        if !priced && !empty {
            return QoderGroupSight {
                kind: QoderGroupKind::Retry,
                record: false,
                stop: false,
            };
        }
        let first = self.seen.insert(view.to_string());
        let record = priced && first;
        if record {
            self.screens.push(view.to_string());
        }
        self.hops += 1;
        let stop = self.seen.len() >= self.groups || self.hops >= self.max_hops;
        QoderGroupSight {
            kind: if priced { QoderGroupKind::Priced } else { QoderGroupKind::Empty },
            record,
            stop,
        }
    }
}

// ---------------------------------------------------------------------------
// Public entry points
// ---------------------------------------------------------------------------

pub fn parse_cli_status(
    agent: &str,
    results: &[CommandProbeResult],
    redact: fn(&str) -> String,
) -> ParsedCliStatus {
    match agent {
        "codex" => parse_codex_status(results, redact),
        "qodercli" => parse_qoder_status(results, redact),
        "agy" => parse_agy_status(results, redact),
        "opencode" => parse_opencode_status(results, redact),
        "dsh" => parse_dsh_status(results, redact),
        _ => ParseContext::new(results, redact).result,
    }
}

pub fn enrich_dashboard_status(
    agent: &str,
    paths: &CorePaths,
    config: &FleetConfig,
    bin: &str,
    check: &DashboardCheck,
    results: &[CommandProbeResult],
    redact: fn(&str) -> String,
) -> DashboardEnrichment {
    match agent {
        "codex" => enrich_codex(),
        "qodercli" => enrich_qoder_with(paths, check, |args, kind| {
            run_dashboard_command(bin, args, kind, &[], None)
        }),
        "agy" => enrich_agy_with(results, redact, |args, kind| {
            run_dashboard_command(bin, args, kind, &[], Some(&paths.agy_status_workspace()))
        }),
        "opencode" => enrich_opencode_with(
            config,
            |args, kind| {
                let env = opencode_no_mcp_env();
                run_dashboard_command(bin, args, kind, &env, None)
            },
            probe_key_pool,
        ),
        "dsh" => enrich_dsh(),
        _ => DashboardEnrichment::default(),
    }
}

// ---------------------------------------------------------------------------
// Common parsing & command helpers
// ---------------------------------------------------------------------------

struct ParseContext {
    result: ParsedCliStatus,
    source: String,
    text: String,
    redact: fn(&str) -> String,
}

impl ParseContext {
    fn new(results: &[CommandProbeResult], redact: fn(&str) -> String) -> Self {
        let source = results
            .iter()
            .find(|row| row.command.contains('→'))
            .or_else(|| results.iter().find(|row| row.kind == "status"))
            .map(|row| row.command.clone())
            .unwrap_or_else(|| "CLI".to_string());
        let result = ParsedCliStatus {
            quota: unknown_balance(&source, "Lệnh trạng thái chưa trả hạn mức còn lại."),
            credits: unknown_balance(&source, "Lệnh trạng thái chưa trả số credit còn lại."),
            ..Default::default()
        };
        let text = results
            .iter()
            .map(|row| format!("{}\n{}", row.stdout, row.stderr))
            .collect::<Vec<_>>()
            .join("\n");
        Self { result, source, text, redact }
    }

    fn add(&mut self, label: &str, value: &str) {
        let masked: String = (self.redact)(value).chars().take(300).collect();
        self.result.details.push(DashboardDetail {
            label: label.to_string(),
            value: masked,
        });
    }
}

fn unknown_balance(source: &str, reason: &str) -> DashboardBalance {
    DashboardBalance {
        remaining: None,
        unit: None,
        reset_at: None,
        source: source.to_string(),
        reason: Some(reason.to_string()),
    }
}

fn amount(value: &str) -> Option<f64> {
    let cleaned = value.replace(',', "");
    if cleaned.is_empty() || !cleaned.bytes().any(|b| b.is_ascii_digit()) {
        return None;
    }
    cleaned.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn plain_decimal(value: &str) -> bool {
    let mut parts = value.split('.');
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    digits(parts.next().unwrap_or("")) && parts.next().is_none_or(digits) && parts.next().is_none()
}

fn format_js_number(value: f64) -> String {
    let v = if value == 0.0 { 0.0 } else { value };
    format!("{v}")
}

fn format_vi_number(value: f64) -> String {
    if !value.is_finite() || value < 0.0 {
        return "—".into();
    }
    let rounded = if (value - value.round()).abs() < 1e-9 {
        format!("{:.0}", value.round())
    } else {
        format_js_number(value)
    };
    let (int_part, frac_part) = rounded.split_once('.').unwrap_or((&rounded, ""));
    let mut grouped = String::with_capacity(int_part.len() + int_part.len() / 3);
    for (idx, ch) in int_part.chars().rev().enumerate() {
        if idx > 0 && idx % 3 == 0 {
            grouped.push('.');
        }
        grouped.push(ch);
    }
    let int_fmt: String = grouped.chars().rev().collect();
    if frac_part.is_empty() {
        int_fmt
    } else {
        format!("{int_fmt},{frac_part}")
    }
}

fn round1(value: f64) -> f64 {
    let r = (value * 10.0).round() / 10.0;
    if r == 0.0 { 0.0 } else { r }
}

fn round2(value: f64) -> f64 {
    let r = (value * 100.0).round() / 100.0;
    if r == 0.0 { 0.0 } else { r }
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn contains_secret_marker(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("eyj") || lower.contains("sk-")
}

fn has_ascii_word_ignore_case(haystack: &str, words: &[&str]) -> bool {
    let lower = haystack.to_ascii_lowercase();
    for word in words {
        let mut from = 0;
        while let Some(pos) = lower[from..].find(word) {
            let start = from + pos;
            let end = start + word.len();
            let before_ok = start == 0 || !is_word_byte(lower.as_bytes()[start - 1]);
            let after_ok = end == lower.len() || !is_word_byte(lower.as_bytes()[end]);
            if before_ok && after_ok {
                return true;
            }
            from = start + 1;
        }
    }
    false
}

fn read_optional_bounded(path: &Path, max_bytes: usize) -> String {
    let Ok(meta) = fs::metadata(path) else {
        return String::new();
    };
    if meta.len() > max_bytes as u64 {
        return String::new();
    }
    match fs::read_to_string(path) {
        Ok(text) if text.len() <= max_bytes => text,
        _ => String::new(),
    }
}

fn run_dashboard_command(
    bin: &str,
    args: &[&str],
    kind: &str,
    env: &[(String, String)],
    cwd: Option<&Path>,
) -> CommandProbeResult {
    let base = Path::new(bin)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| bin.to_string());
    let command = if args.is_empty() {
        base
    } else {
        format!("{base} {}", args.join(" "))
    };
    if bin.trim().is_empty() {
        return CommandProbeResult {
            command,
            kind: kind.into(),
            ok: false,
            exit_code: None,
            stdout: String::new(),
            stderr: "Missing executable".into(),
        };
    }
    let mut cmd = Command::new(bin);
    cmd.args(args).stdin(Stdio::null());
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    for (k, v) in env {
        cmd.env(k, v);
    }
    match run_probe(&mut cmd, PROBE_TIMEOUT, PROBE_MAX_OUTPUT * 4, false) {
        Ok(out) => {
            let stdout: String = out.stdout.chars().take(PROBE_MAX_OUTPUT).collect();
            let stderr = if out.timed_out {
                "Probe timed out.".into()
            } else {
                String::new()
            };
            CommandProbeResult {
                command,
                kind: kind.into(),
                ok: out.ok && !out.timed_out,
                exit_code: out.exit_code,
                stdout,
                stderr,
            }
        }
        Err(err) => CommandProbeResult {
            command,
            kind: kind.into(),
            ok: false,
            exit_code: None,
            stdout: String::new(),
            stderr: err.to_string(),
        },
    }
}

// ---------------------------------------------------------------------------
// Codex parser & local profile enrichment
// ---------------------------------------------------------------------------

fn parse_codex_rpc_payload(stdout: &str) -> Option<CodexQuotaData> {
    if let Ok(data) = serde_json::from_str::<CodexQuotaData>(stdout) {
        return Some(data);
    }
    let val = serde_json::from_str::<Value>(stdout).ok()?;
    let obj = val.as_object()?;
    if obj.contains_key("rateLimits") || obj.contains_key("rateLimitsByLimitId") {
        return Some(codex_quota_data(&val));
    }
    None
}

fn parse_codex_status(results: &[CommandProbeResult], redact: fn(&str) -> String) -> ParsedCliStatus {
    let mut ctx = ParseContext::new(results, redact);
    let text = strip_ansi(&ctx.text);
    ctx.result.quota_windows = Some(Vec::new());

    if let Some(rpc) = results
        .iter()
        .find(|row| row.ok && row.command == "codex app-server account/rateLimits/read")
        && let Some(data) = parse_codex_rpc_payload(&rpc.stdout)
    {
        ctx.result.quota_windows = Some(
            data.windows
                .iter()
                .map(|w| DashboardQuotaWindow {
                    group: w.group.clone(),
                    window: w.window.clone(),
                    remaining_pct: w.remaining_pct,
                    used: None,
                    limit: None,
                    unit: w.unit.clone(),
                    reset_at: Some(w.reset_at.clone()),
                })
                .collect(),
        );
        if let Some(primary) = data
            .windows
            .iter()
            .find(|row| row.group == "Codex" && row.window == "5h")
        {
            ctx.result.quota = DashboardBalance {
                remaining: primary.remaining_pct,
                unit: Some("percent".into()),
                reset_at: primary.reset_at.clone(),
                source: rpc.command.clone(),
                reason: None,
            };
        }
        if let Some(credits_val) = data.credits {
            ctx.result.credits = DashboardBalance {
                remaining: Some(credits_val),
                unit: Some("credits".into()),
                reset_at: None,
                source: rpc.command.clone(),
                reason: None,
            };
        }
    }

    if let Some(identity) = last_codex_field(&text, "Account:", false) {
        ctx.result.account = Some(DashboardAccount {
            state: "authenticated".into(),
            label: Some((ctx.redact)(&identity)),
            source: ctx.source.clone(),
            reason: None,
        });
    }

    for line in text.lines() {
        let Some((window, remaining, reset)) = parse_codex_limit_line(line) else {
            continue;
        };
        let label = if window == "5h" { "Hạn mức 5 giờ" } else { "Hạn mức tuần" };
        if ctx.result.details.iter().any(|d| d.label == label) {
            continue;
        }
        if let Some(windows) = ctx.result.quota_windows.as_mut() {
            windows.push(DashboardQuotaWindow {
                group: "Codex".into(),
                window: window.into(),
                remaining_pct: Some(remaining),
                used: None,
                limit: None,
                unit: "percent".into(),
                reset_at: Some(reset.clone()),
            });
        }
        let val_str = format_js_number(remaining);
        let detail = match &reset {
            Some(r) => format!("{val_str}% còn lại · reset {r}"),
            None => format!("{val_str}% còn lại"),
        };
        ctx.add(label, &detail);
        if window == "5h" || ctx.result.quota.remaining.is_none() {
            ctx.result.quota = DashboardBalance {
                remaining: Some(remaining),
                unit: Some("percent".into()),
                reset_at: reset,
                source: ctx.source.clone(),
                reason: None,
            };
        }
    }

    if let Some(model) = last_codex_field(&text, "Model:", true) {
        ctx.add("Model CLI", &model);
    }

    ctx.result
}

fn last_codex_field(text: &str, prefix: &str, word_boundary: bool) -> Option<String> {
    let mut found = None;
    let mut from = 0;
    while let Some(pos) = text[from..].find(prefix) {
        let start = from + pos;
        let boundary_ok = !word_boundary
            || start == 0
            || !text[..start].chars().next_back().is_some_and(is_word_char);
        if boundary_ok {
            let after = &text[start + prefix.len()..];
            let trimmed_ws = after.trim_start();
            let line_end = trimmed_ws.find(['\r', '\n']).unwrap_or(trimmed_ws.len());
            let val = trimmed_ws[..line_end].trim();
            if !val.is_empty() {
                found = Some(val.to_string());
            }
        }
        from = start + prefix.len();
    }
    found
}

fn parse_codex_limit_line(line: &str) -> Option<(&'static str, f64, Option<String>)> {
    let lower = line.to_ascii_lowercase();
    let (window, after_limit) = [("5h", "5h"), ("weekly", "week")]
        .iter()
        .filter_map(|(needle, window)| {
            let mut from = 0;
            while let Some(pos) = lower[from..].find(needle) {
                let start = from + pos;
                let after = &lower[start + needle.len()..];
                let ws = after.len() - after.trim_start().len();
                let rest_lower = &after[ws..];
                if rest_lower.starts_with("limit:") {
                    let orig_offset = start + needle.len() + ws + "limit:".len();
                    return Some((start, *window, &line[orig_offset..]));
                }
                from = start + needle.len();
            }
            None
        })
        .min_by_key(|(start, _, _)| *start)
        .map(|(_, w, rest)| (w, rest))?;

    let mut search_from = 0;
    while let Some(pct_rel) = after_limit[search_from..].find('%') {
        let pct_idx = search_from + pct_rel;
        let before = &after_limit[..pct_idx];
        let after_pct = after_limit[pct_idx + 1..].trim_start();
        if after_pct.to_ascii_lowercase().starts_with("left") {
            let num_start = before
                .char_indices()
                .rev()
                .find(|(_, c)| !c.is_ascii_digit() && *c != '.')
                .map_or(0, |(i, c)| i + c.len_utf8());
            let num_str = &before[num_start..];
            let has_minus = num_start > 0 && before.as_bytes()[num_start - 1] == b'-';
            if !has_minus
                && plain_decimal(num_str)
                && let Ok(val) = num_str.parse::<f64>()
                && (0.0..=100.0).contains(&val)
            {
                let after_left = after_pct["left".len()..].trim_start();
                let reset = if let Some(inner) = after_left.strip_prefix('(') {
                    let inner_lower = inner.to_ascii_lowercase();
                    if inner_lower.starts_with("resets") {
                        let rest = &inner["resets".len()..];
                        let trimmed_rest = rest.trim_start();
                        trimmed_rest
                            .split(')')
                            .next()
                            .filter(|_| trimmed_rest.contains(')'))
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                    } else {
                        None
                    }
                } else {
                    None
                };
                return Some((window, val, reset));
            }
        }
        search_from = pct_idx + 1;
    }
    None
}

fn decode_base64url(input: &str) -> Option<Vec<u8>> {
    if input.is_empty() || input.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0u8;
    for b in input.bytes() {
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return None,
        };
        buf = (buf << 6) | (val as u32);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }
    Some(out)
}

fn codex_local_plan(auth: &str) -> PlanInfo {
    let source = "auth.json · chatgpt_plan_type (chưa xác minh)".to_string();
    let unknown = PlanInfo {
        name: "Chưa rõ gói".into(),
        tier: "unknown".into(),
        renews_at: None,
        source: source.clone(),
    };
    let Ok(doc) = serde_json::from_str::<Value>(auth) else {
        return unknown;
    };
    let Some(obj) = doc.as_object() else {
        return unknown;
    };
    let token = obj
        .get("tokens")
        .and_then(Value::as_object)
        .and_then(|t| t.get("id_token"))
        .or_else(|| obj.get("id_token"))
        .and_then(Value::as_str);
    let Some(token) = token.filter(|t| t.len() <= 64_000) else {
        return unknown;
    };
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 {
        return unknown;
    }
    let Some(decoded) = decode_base64url(parts[1]) else {
        return unknown;
    };
    let Ok(payload_str) = String::from_utf8(decoded) else {
        return unknown;
    };
    let Ok(payload_val) = serde_json::from_str::<Value>(&payload_str) else {
        return unknown;
    };
    let Some(payload) = payload_val.as_object() else {
        return unknown;
    };
    let claim = payload
        .get("chatgpt_plan_type")
        .or_else(|| {
            payload
                .get("https://api.openai.com/auth")
                .and_then(Value::as_object)
                .and_then(|a| a.get("chatgpt_plan_type"))
        })
        .and_then(Value::as_str);
    let Some(claim) = claim else {
        return unknown;
    };
    let mapped = match claim.to_ascii_lowercase().as_str() {
        "free" => Some(("ChatGPT Free", "free")),
        "trial" => Some(("ChatGPT Trial", "trial")),
        "plus" => Some(("ChatGPT Plus", "plus")),
        "pro" => Some(("ChatGPT Pro", "pro")),
        "team" => Some(("ChatGPT Team", "team")),
        "business" => Some(("ChatGPT Business", "team")),
        "enterprise" => Some(("ChatGPT Enterprise", "team")),
        "edu" => Some(("ChatGPT Edu", "team")),
        "go" => Some(("ChatGPT Go", "unknown")),
        _ => None,
    };
    match mapped {
        Some((name, tier)) => PlanInfo {
            name: name.into(),
            tier: tier.into(),
            renews_at: None,
            source,
        },
        None => unknown,
    }
}

fn parse_toml_root_scalar(raw: &str) -> Option<String> {
    let raw = raw.trim_start_matches([' ', '\t']);
    let value = if raw.starts_with('"') {
        let mut end = None;
        let mut escaped = false;
        for (idx, c) in raw.char_indices().skip(1) {
            if c == '"' && !escaped {
                end = Some(idx + 1);
                break;
            }
            escaped = c == '\\' && !escaped;
        }
        let end = end?;
        let trailing = raw[end..].trim_start_matches([' ', '\t']);
        if !trailing.is_empty() && !trailing.starts_with('#') {
            return None;
        }
        serde_json::from_str::<String>(&raw[..end]).ok()?
    } else if let Some(inner) = raw.strip_prefix('\'') {
        let end = inner.find('\'')?;
        let trailing = inner[end + 1..].trim_start_matches([' ', '\t']);
        if !trailing.is_empty() && !trailing.starts_with('#') {
            return None;
        }
        inner[..end].to_string()
    } else {
        return None;
    };
    if value.encode_utf16().count() > 200
        || value.chars().any(|c| matches!(c, '\r' | '\n' | '\u{0000}'..='\u{001f}'))
        || contains_secret_marker(&value)
    {
        return None;
    }
    Some(value)
}

fn codex_configured_model(toml: &str) -> Option<CurrentModel> {
    let mut model = None;
    let mut effort = None;
    for line in toml.trim_start_matches('\u{feff}').lines() {
        let trimmed_start = line.trim_start_matches([' ', '\t']);
        if trimmed_start.starts_with('[') {
            break;
        }
        let Some((key_raw, rhs)) = trimmed_start.split_once('=') else {
            continue;
        };
        let key = match key_raw.trim_end_matches([' ', '\t']) {
            "model" | "\"model\"" | "'model'" => "model",
            "model_reasoning_effort"
            | "\"model_reasoning_effort\""
            | "'model_reasoning_effort'" => "model_reasoning_effort",
            _ => continue,
        };
        let Some(val) = parse_toml_root_scalar(rhs) else {
            continue;
        };
        match key {
            "model" => model = Some(val),
            "model_reasoning_effort" => effort = Some(val),
            _ => {}
        }
    }
    let model = model?;
    if model.is_empty()
        || !model.as_bytes()[0].is_ascii_alphanumeric()
        || !model
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.:/#-".contains(&b))
    {
        return None;
    }
    let effort = effort
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    Some(CurrentModel {
        id: model.clone(),
        label: model,
        effort: effort.map(Some),
    })
}

fn enrich_codex() -> DashboardEnrichment {
    enrich_codex_from_dir(crate::core::resolve_codex_home().as_deref())
}

fn enrich_codex_from_dir(codex_home: Option<&Path>) -> DashboardEnrichment {
    let (auth, config) = match codex_home {
        Some(dir) => (
            read_optional_bounded(&dir.join("auth.json"), MAX_LOCAL_PROFILE_BYTES),
            read_optional_bounded(&dir.join("config.toml"), MAX_LOCAL_PROFILE_BYTES),
        ),
        None => (String::new(), String::new()),
    };
    enrich_codex_from_texts(&auth, &config)
}

fn enrich_codex_from_texts(auth: &str, config: &str) -> DashboardEnrichment {
    DashboardEnrichment {
        plan: Some(codex_local_plan(auth)),
        current_model: codex_configured_model(config),
        ..Default::default()
    }
}

// ---------------------------------------------------------------------------
// Qoder parser, enrichment, and PTY terminal status
// ---------------------------------------------------------------------------

fn qoder_tier_of(value: &str) -> &'static str {
    let lower = value.to_ascii_lowercase();
    if lower.contains("byok") || has_api_key_phrase(&lower) {
        "byok"
    } else if lower.contains("trial") {
        "trial"
    } else if lower.contains("free") {
        "free"
    } else if lower.contains("plus") {
        "plus"
    } else if lower.contains("team") {
        "team"
    } else if lower.contains("pro") {
        "pro"
    } else {
        "unknown"
    }
}

fn has_api_key_phrase(lower: &str) -> bool {
    let mut from = 0;
    while let Some(pos) = lower[from..].find("api") {
        let tail = &lower[from + pos + 3..];
        let rest = tail.strip_prefix(['-', '_', ' ']).unwrap_or(tail);
        if rest.starts_with("key") {
            return true;
        }
        from += pos + 3;
    }
    false
}

fn qoder_name_of(value: &str) -> String {
    let mut out = Vec::new();
    let lower = value.to_ascii_lowercase();
    for token in lower.split(|c: char| !c.is_ascii_alphanumeric()) {
        if token.is_empty() {
            continue;
        }
        let mapped = match token {
            "personal" | "user" | "plan" => "",
            "pro" | "professional" => "Pro",
            "trial" => "Trial",
            "free" => "Free",
            "plus" => "Plus",
            "team" => "Team",
            "ultimate" => "Ultimate",
            "byok" => "BYOK",
            "enterprise" => "Enterprise",
            other => {
                let mut chars = other.chars();
                if let Some(first) = chars.next() {
                    let mut s = first.to_uppercase().to_string();
                    s.push_str(chars.as_str());
                    out.push(s);
                }
                continue;
            }
        };
        if !mapped.is_empty() {
            out.push(mapped.to_string());
        }
    }
    out.join(" ").trim().to_string()
}

fn qoder_percent(used: f64, limit: f64) -> Option<f64> {
    if !used.is_finite() || !limit.is_finite() || limit <= 0.0 {
        return None;
    }
    Some(round2(((limit - used) / limit * 100.0).max(0.0)))
}

fn qoder_context_tokens(line: &str) -> Option<u64> {
    let mut search = 0;
    while let Some(pos) = line[search..].find('▦') {
        let after = &line[search + pos + '▦'.len_utf8()..];
        let trimmed = after.trim_start();
        let num_end = trimmed
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(trimmed.len());
        let num_str = &trimmed[..num_end];
        if plain_decimal(num_str) {
            let unit_part = trimmed[num_end..].trim_start();
            if let Some(unit) = unit_part.chars().next()
                && matches!(unit, 'k' | 'K' | 'm' | 'M')
            {
                let after_unit = &unit_part[unit.len_utf8()..];
                let boundary_ok = after_unit
                    .chars()
                    .next()
                    .is_none_or(|c| !is_word_char(c));
                if boundary_ok && let Ok(num) = num_str.parse::<f64>() {
                    let scale = if unit.eq_ignore_ascii_case(&'m') {
                        1_000_000.0
                    } else {
                        1_000.0
                    };
                    let total = num * scale;
                    if total.is_finite() && total >= 0.0 && total <= u64::MAX as f64 {
                        return Some(total.round() as u64);
                    }
                }
            }
        }
        search += pos + '▦'.len_utf8();
    }
    None
}

/// Match `(\d+(?:\.\d+)?)x(?:\s+(\d+(?:\.\d+)?)x)?\s*Credit\s*$` and return
/// `(head_before_rate, original_multiplier, current_multiplier)`.
fn split_qoder_rate_row(line: &str) -> Option<(&str, Option<f64>, f64)> {
    let before_credit = line.trim_end().strip_suffix("Credit")?.trim_end();
    let without_x = before_credit.strip_suffix('x')?;
    let last_start = without_x
        .char_indices()
        .rev()
        .find(|(_, c)| !c.is_ascii_digit() && *c != '.')
        .map_or(0, |(i, c)| i + c.len_utf8());
    let last_str = &without_x[last_start..];
    if !plain_decimal(last_str) {
        return None;
    }
    let last_num = last_str.parse::<f64>().ok().filter(|v| v.is_finite())?;
    let before_last = &without_x[..last_start];

    let trimmed_before_last = before_last.trim_end();
    if trimmed_before_last.len() < before_last.len()
        && let Some(without_prev_x) = trimmed_before_last.strip_suffix('x')
    {
        let prev_start = without_prev_x
            .char_indices()
            .rev()
            .find(|(_, c)| !c.is_ascii_digit() && *c != '.')
            .map_or(0, |(i, c)| i + c.len_utf8());
        let prev_str = &without_prev_x[prev_start..];
        if plain_decimal(prev_str)
            && (prev_start == 0 || without_prev_x[..prev_start].ends_with(char::is_whitespace))
            && let Ok(prev_num) = prev_str.parse::<f64>()
            && prev_num.is_finite()
        {
            return Some((&without_prev_x[..prev_start], Some(prev_num), last_num));
        }
    }

    Some((before_last, None, last_num))
}

fn qoder_effort_of(line: &str) -> Option<String> {
    let before_rate = split_qoder_rate_row(line).map(|(h, _, _)| h).unwrap_or(line);
    let head = before_rate.split('▦').next().unwrap_or("");
    let mut last_bars_end = None;
    let mut i = 0;
    let chars: Vec<(usize, char)> = head.char_indices().collect();
    while i < chars.len() {
        let is_bar = |c: char| matches!(c, '■' | '□' | '▩');
        if is_bar(chars[i].1) {
            let mut j = i;
            while j < chars.len() && is_bar(chars[j].1) && (j - i) < 6 {
                j += 1;
            }
            let end_byte = if j < chars.len() { chars[j].0 } else { head.len() };
            last_bars_end = Some(end_byte);
            i = j;
        } else {
            i += 1;
        }
    }
    let end = last_bars_end?;
    let raw_tail = &head[end..];
    let normalized = raw_tail
        .split(|c: char| c.is_whitespace() || c == '→' || c == '←')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let len = normalized.chars().count();
    (len > 0 && len <= 16).then_some(normalized)
}

fn qoder_model_row(line: &str) -> Option<ModelOffer> {
    let (_, original, current) = split_qoder_rate_row(line)?;
    let trimmed = line.trim_start_matches(|c: char| !c.is_ascii_alphanumeric());
    let id: String = trimmed
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
        .collect();
    if id.is_empty() || !id.as_bytes()[0].is_ascii_alphanumeric() {
        return None;
    }
    let promo = original
        .filter(|orig| current < *orig)
        .map(|_| "Đang giảm giá".to_string());
    Some(ModelOffer {
        id: id.clone(),
        label: id,
        provider: None,
        multiplier: Some(current),
        original_multiplier: original,
        promo,
        context_tokens: qoder_context_tokens(line),
        source: "pty".into(),
    })
}

fn parse_qoder_group_counts(line: &str) -> Option<usize> {
    let lower = line.to_ascii_lowercase();
    let def_pos = lower.find("default")?;
    let after_def = lower[def_pos + "default".len()..].trim_start();
    let def_inner = after_def.strip_prefix('(')?;
    let def_digits: String = def_inner.chars().take_while(char::is_ascii_digit).collect();
    if def_digits.is_empty() || !def_inner[def_digits.len()..].starts_with(')') {
        return None;
    }
    let n1 = def_digits.parse::<usize>().ok()?;
    let rest = &def_inner[def_digits.len() + 1..];
    let n2 = rest
        .find("new")
        .and_then(|pos| {
            let after_new = rest[pos + "new".len()..].trim_start();
            let new_inner = after_new.strip_prefix('(')?;
            let new_digits: String = new_inner.chars().take_while(char::is_ascii_digit).collect();
            if new_digits.is_empty() || !new_inner[new_digits.len()..].starts_with(')') {
                return None;
            }
            new_digits.parse::<usize>().ok()
        })
        .unwrap_or(0);
    Some(n1 + n2)
}

fn parse_qoder_credit_ratio(rest: &str) -> Option<(f64, f64, usize)> {
    let after_ws = rest.trim_start();
    let after_colon = after_ws.strip_prefix(':')?.trim_start();
    let num1: String = after_colon
        .chars()
        .take_while(|c| c.is_ascii_digit() || matches!(c, ',' | '.'))
        .collect();
    let val1 = amount(&num1)?;
    let after_num1 = after_colon[num1.len()..].trim_start();
    let after_slash = after_num1.strip_prefix('/')?.trim_start();
    let num2: String = after_slash
        .chars()
        .take_while(|c| c.is_ascii_digit() || matches!(c, ',' | '.'))
        .collect();
    let val2 = amount(&num2)?;
    let consumed = (rest.len() - after_slash.len()) + num2.len();
    Some((val1, val2, consumed))
}

fn match_credits_used_after_prefix(s: &str) -> Option<(f64, f64, usize)> {
    let mut pos = 0;
    let s1 = s.trim_start();
    pos += s.len() - s1.len();
    let s2 = s1.strip_prefix("Credits")?;
    pos += "Credits".len();
    let s3 = s2.trim_start();
    pos += s2.len() - s3.len();
    let s4 = s3.strip_prefix("Used")?;
    pos += "Used".len();
    let (used, limit, c) = parse_qoder_credit_ratio(s4)?;
    Some((used, limit, pos + c))
}

fn parse_qoder_credit_line(line: &str) -> Option<(&'static str, f64, f64)> {
    let stripped = line.trim_start_matches(|c: char| !is_word_char(c));
    let (group, rest) = if let Some(r) = stripped.strip_prefix("Plan") {
        ("Credit gói", r)
    } else if let Some(r) = stripped.strip_prefix("Add-on") {
        ("Credit bổ sung", r)
    } else {
        return None;
    };
    let (used, limit, _) = match_credits_used_after_prefix(rest)?;
    Some((group, used, limit))
}

fn last_qoder_credits_match(text: &str, prefix: &str) -> Option<(f64, f64)> {
    let mut found = None;
    let mut from = 0;
    while let Some(pos) = text[from..].find(prefix) {
        let start = from + pos;
        let rest = &text[start + prefix.len()..];
        if let Some((used, limit, _)) = match_credits_used_after_prefix(rest) {
            found = Some((used, limit));
        }
        from = start + prefix.len();
    }
    found
}

fn parse_qoder_field<'a>(line: &'a str, names: &[&str]) -> Option<&'a str> {
    let stripped = line.trim_start_matches(|c: char| !is_word_char(c));
    for name in names {
        if let Some(after_first) = stripped.strip_prefix(name) {
            let ws1 = after_first.len() - after_first.trim_start().len();
            if ws1 == 0 {
                continue;
            }
            let second = &after_first[ws1..];
            let rest = match *name {
                "Qoder" | "Subscription" => second.strip_prefix("Plan")?,
                "Current" => second.strip_prefix("Model")?,
                "Plan" => {
                    let after_exp = second.strip_prefix("Expires")?;
                    let after_ws2 = after_exp.trim_start();
                    if after_ws2.len() == after_exp.len() {
                        return None;
                    }
                    after_ws2.strip_prefix("At")?
                }
                _ => return None,
            };
            let after_colon = rest.trim_start().strip_prefix(':')?.trim_start();
            if !after_colon.is_empty() {
                return Some(after_colon);
            }
        }
    }
    None
}

fn parse_qoder_model_listing(stdout: &str) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    let stop_words = [
        "model", "models", "list", "available", "name", "id", "usage", "context", "price",
        "credit",
    ];
    for raw in strip_ansi(stdout).lines() {
        let trimmed = raw.trim_start();
        let line = if let Some(after) = trimmed.strip_prefix(['-', '*', '•']) {
            if after.starts_with(char::is_whitespace) {
                after.trim()
            } else {
                trimmed.trim()
            }
        } else {
            let digits_end = trimmed
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(trimmed.len());
            if digits_end > 0
                && trimmed[digits_end..].starts_with(['.', ')'])
                && trimmed[digits_end + 1..].starts_with(char::is_whitespace)
            {
                trimmed[digits_end + 1..].trim()
            } else {
                trimmed.trim()
            }
        };
        if line.is_empty() {
            continue;
        }
        let id = line.split('\t').next().unwrap_or("").trim();
        let mut chars = id.chars();
        let Some(first) = chars.next() else {
            continue;
        };
        if !(first.is_alphabetic() || first.is_numeric()) {
            continue;
        }
        let rest_count = chars.clone().count();
        if rest_count > 40
            || !chars.all(|c| {
                c.is_alphabetic() || c.is_numeric() || matches!(c, '.' | '_' | '+' | '/' | ' ' | '-')
            })
        {
            continue;
        }
        let has_stop = id
            .split_whitespace()
            .any(|w| stop_words.contains(&w.to_ascii_lowercase().as_str()));
        if has_stop {
            continue;
        }
        if !ids.iter().any(|known| model_key(known) == model_key(id)) {
            ids.push(id.to_string());
        }
    }
    ids
}

fn parse_qoder_status(results: &[CommandProbeResult], redact: fn(&str) -> String) -> ParsedCliStatus {
    let mut ctx = ParseContext::new(results, redact);
    let stripped_text = strip_ansi(&ctx.text);

    let mut models: Vec<ModelOffer> = Vec::new();
    let mut rows: HashMap<String, String> = HashMap::new();
    let mut windows: Vec<DashboardQuotaWindow> = Vec::new();
    let mut plan: Option<PlanInfo> = None;
    let mut user_type: Option<String> = None;
    let mut current_label: Option<String> = None;
    let mut declared: Option<usize> = None;
    let mut expiry_seen = false;

    for raw_line in stripped_text.lines() {
        let row = raw_line.trim();
        if row.is_empty() {
            continue;
        }
        if let Some(model) = qoder_model_row(row) {
            let key = model_key(&model.id);
            if !models.iter().any(|known| model_key(&known.id) == key) {
                models.push(model);
                rows.insert(key, row.to_string());
            }
            continue;
        }
        if let Some(counts) = parse_qoder_group_counts(row) {
            declared = Some(counts);
        }
        if let Some((group, used, limit)) = parse_qoder_credit_line(row) {
            let win = DashboardQuotaWindow {
                group: group.into(),
                window: "plan".into(),
                remaining_pct: qoder_percent(used, limit),
                used: Some(Some(used)),
                limit: Some(Some(limit)),
                unit: "credits".into(),
                reset_at: Some(None),
            };
            if let Some(existing) = windows.iter_mut().find(|w| w.group == group) {
                *existing = win;
            } else {
                windows.push(win);
            }
            continue;
        }
        if let Some(plan_val) = parse_qoder_field(row, &["Qoder", "Subscription"]) {
            let name = plan_val.trim().to_string();
            plan = Some(PlanInfo {
                tier: qoder_tier_of(&name).into(),
                name,
                renews_at: Some(None),
                source: ctx.source.clone(),
            });
            continue;
        }
        if let Some(curr_val) = parse_qoder_field(row, &["Current"]) {
            current_label = Some(curr_val.trim().to_string());
            continue;
        }
        if let Some(exp_val) = parse_qoder_field(row, &["Plan"]) {
            if !expiry_seen {
                expiry_seen = true;
                ctx.add("Hết hạn gói", exp_val.trim());
            }
            continue;
        }
    }

    for probe in results {
        let Ok(val) = serde_json::from_str::<Value>(&probe.stdout) else {
            continue;
        };
        let Some(json) = val.as_object() else {
            continue;
        };
        if let Some(logged_in) = json.get("logged_in").and_then(Value::as_bool) {
            let identity = json
                .get("username")
                .filter(|v| !v.is_null())
                .or_else(|| json.get("email").filter(|v| !v.is_null()))
                .map(|v| match v {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                })
                .unwrap_or_else(|| "Đã đăng nhập".into());
            ctx.result.account = Some(DashboardAccount {
                state: if logged_in {
                    "authenticated".into()
                } else {
                    "unauthenticated".into()
                },
                label: Some(if logged_in {
                    (ctx.redact)(&identity)
                } else {
                    "Chưa đăng nhập".into()
                }),
                source: probe.command.clone(),
                reason: None,
            });
            if let Some(ut) = json
                .get("user_type")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                user_type = Some(ut.to_string());
                ctx.add("Gói tài khoản", ut);
            }
        }
    }

    if let Some(ut) = user_type {
        let derived_name = qoder_name_of(&ut);
        let derived = PlanInfo {
            name: if derived_name.is_empty() { ut.clone() } else { derived_name },
            tier: qoder_tier_of(&ut).into(),
            renews_at: Some(None),
            source: ctx.source.clone(),
        };
        plan = Some(match plan {
            Some(mut existing) => {
                if existing.name.is_empty() {
                    existing.name = derived.name;
                }
                if existing.tier == "unknown" && derived.tier != "unknown" {
                    existing.tier = derived.tier;
                }
                existing
            }
            None => derived,
        });
    }

    {
        let mut remaining = 0.0f64;
        let mut found = false;
        for (prefix, label) in [("Plan", "Credit gói"), ("Add-on", "Credit bổ sung")] {
            let Some((used, limit)) = last_qoder_credits_match(&stripped_text, prefix) else {
                continue;
            };
            if used < 0.0 || limit < 0.0 {
                continue;
            }
            let left = (limit - used).max(0.0);
            remaining += left;
            found = true;
            ctx.add(
                label,
                &format!(
                    "{} còn lại · đã dùng {}/{}",
                    format_js_number(left),
                    format_js_number(used),
                    format_js_number(limit)
                ),
            );
            if label == "Credit gói" {
                ctx.result.quota = DashboardBalance {
                    remaining: Some(left),
                    unit: Some("credits".into()),
                    reset_at: None,
                    source: ctx.source.clone(),
                    reason: None,
                };
            }
        }
        if found {
            ctx.result.credits = DashboardBalance {
                remaining: Some(remaining),
                unit: Some("credits".into()),
                reset_at: None,
                source: ctx.source.clone(),
                reason: None,
            };
        }
    }

    let mut highlights = Vec::new();
    let picker_seen = declared.is_some() || !models.is_empty();
    if picker_seen && let Some(decl) = declared && models.len() < decl {
        highlights.push(format!(
            "Màn /model công bố {decl} model nhưng chỉ đọc được {} dòng giá; danh sách có thể chưa đủ.",
            models.len()
        ));
    }
    if !picker_seen {
        highlights.push(
            "Chưa đọc được màn /model, nên chưa có hệ số giá từ CLI; chỉ catalog hoặc --list-models bổ sung được model."
                .into(),
        );
    }

    let current_model = current_label.map(|lbl| {
        let effort = rows
            .get(&model_key(&lbl))
            .and_then(|row| qoder_effort_of(row));
        CurrentModel {
            id: lbl.clone(),
            label: lbl,
            effort: Some(effort),
        }
    });

    ctx.result.plan = plan;
    ctx.result.current_model = current_model;
    ctx.result.models = if models.is_empty() { None } else { Some(models) };
    ctx.result.quota_windows = if windows.is_empty() { None } else { Some(windows) };
    ctx.result.highlights = if highlights.is_empty() { None } else { Some(highlights) };
    ctx.result
}

/// Format `verifiedAt` (`YYYY-MM-DD` or ISO-8601 timestamp) as UTC `dd/mm`.
pub fn format_verified_at(verified_at: Option<&str>) -> Option<String> {
    let raw = verified_at?.trim();
    if raw.is_empty() {
        return None;
    }
    if let Some(ms) = parse_timestamp(raw) {
        let days = (ms / 86_400_000) as i64 + 719_468;
        let era = days.div_euclid(146_097);
        let doe = days - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = doy - (153 * mp + 2) / 5 + 1;
        let month = mp + if mp < 10 { 3 } else { -9 };
        return Some(format!("{day:02}/{month:02}"));
    }
    if raw.len() == 10 && raw.is_ascii() && &raw[4..5] == "-" && &raw[7..8] == "-" {
        let year: i64 = raw[0..4].parse().ok()?;
        let month: u32 = raw[5..7].parse().ok()?;
        let day: u32 = raw[8..10].parse().ok()?;
        if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
            return None;
        }
        let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
        let max_day = match month {
            2 => if leap { 29 } else { 28 },
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        };
        if day > max_day {
            return None;
        }
        return Some(format!("{day:02}/{month:02}"));
    }
    None
}

fn enrich_qoder_with(
    paths: &CorePaths,
    check: &DashboardCheck,
    mut run_cmd: impl FnMut(&[&str], &str) -> CommandProbeResult,
) -> DashboardEnrichment {
    let mut models = check.models.clone().unwrap_or_default();
    let listing = run_cmd(&["--list-models"], "usage");
    if listing.ok {
        for id in parse_qoder_model_listing(&listing.stdout) {
            if models.iter().any(|m| model_key(&m.id) == model_key(&id)) {
                continue;
            }
            models.push(ModelOffer {
                id: id.clone(),
                label: id,
                provider: None,
                multiplier: None,
                original_multiplier: None,
                promo: None,
                context_tokens: None,
                source: "cli".into(),
            });
        }
    }

    let catalog = read_model_catalog(paths);
    let priced = apply_model_catalog(models, &catalog);
    let from_catalog = priced.iter().filter(|m| m.source == "catalog").count();

    let mut notes = check.highlights.clone().unwrap_or_default();
    if let Some(err) = &catalog.error {
        notes.push(format!("Không dùng được model-catalog.json: {err}"));
    } else if from_catalog > 0 {
        let updated = format_verified_at(catalog.verified_at.as_deref())
            .unwrap_or_else(|| "không ghi ngày".into());
        notes.push(format!(
            "Hệ số {from_catalog} model theo catalog, cập nhật {updated}."
        ));
    }
    let unpriced = priced.iter().filter(|m| m.multiplier.is_none()).count();
    if !priced.is_empty() && unpriced == priced.len() {
        notes.push(format!(
            "Chưa có hệ số giá cho {unpriced} model; hiển thị \"chưa có dữ liệu\", không suy diễn."
        ));
    }

    DashboardEnrichment {
        plan: check.plan.clone(),
        current_model: check.current_model.clone(),
        models: if priced.is_empty() { None } else { Some(priced) },
        quota_windows: check.quota_windows.clone(),
        key_pools: None,
        highlights: if notes.is_empty() { None } else { Some(notes) },
    }
}

// ---------------------------------------------------------------------------
// Qoder PTY status & picker walk (`server/terminal-status.ts`)
// ---------------------------------------------------------------------------

fn has_prefix_ws_colon(text: &str, words: &[&str]) -> bool {
    let mut from = 0;
    let first = words[0];
    while let Some(pos) = text[from..].find(first) {
        let mut cursor = &text[from + pos + first.len()..];
        let mut matched = true;
        for word in &words[1..] {
            let trimmed = cursor.trim_start();
            if let Some(next) = trimmed.strip_prefix(word) {
                cursor = next;
            } else {
                matched = false;
                break;
            }
        }
        if matched && cursor.trim_start().starts_with(':') {
            return true;
        }
        from += pos + first.len();
    }
    false
}

/// `/usage` answered: both credit lines are on screen, so the numbers are final.
pub fn is_qoder_usage_screen(text: &str) -> bool {
    has_prefix_ws_colon(text, &["Plan", "Credits", "Used"])
        && has_prefix_ws_colon(text, &["Add-on", "Credits", "Used"])
}

/// The `/model` picker painted at least one priced row (`<n> Nx Credit`).
pub fn is_qoder_picker_screen(text: &str) -> bool {
    let has_default = {
        let mut from = 0;
        let mut ok = false;
        while let Some(pos) = text[from..].find("Default") {
            let after = text[from + pos + "Default".len()..].trim_start();
            if let Some(inner) = after.strip_prefix('(') {
                let digits_len = inner.bytes().take_while(u8::is_ascii_digit).count();
                if digits_len > 0 && inner[digits_len..].starts_with(')') {
                    ok = true;
                    break;
                }
            }
            from += pos + "Default".len();
        }
        ok
    };
    if !has_default {
        return false;
    }
    let mut from = 0;
    while let Some(pos) = text[from..].find("Credit") {
        let before = text[..from + pos].trim_end();
        if let Some(without_x) = before.strip_suffix('x') {
            let start = without_x
                .char_indices()
                .rev()
                .find(|(_, c)| !c.is_ascii_digit() && *c != '.')
                .map_or(0, |(i, c)| i + c.len_utf8());
            if plain_decimal(&without_x[start..]) {
                return true;
            }
        }
        from += pos + "Credit".len();
    }
    false
}

fn has_no_models_in_group(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let mut from = 0;
    while let Some(pos) = lower[from..].find("no") {
        let mut cur = &lower[from + pos + 2..];
        let mut ok = true;
        for word in ["models", "in", "this", "group"] {
            cur = cur.trim_start();
            if let Some(next) = cur.strip_prefix(word) {
                cur = next;
            } else {
                ok = false;
                break;
            }
        }
        if ok {
            return true;
        }
        from += pos + 2;
    }
    false
}

pub fn collect_qoder_picker_screens(
    read: impl FnMut() -> String,
    tab: impl FnMut(),
) -> Vec<String> {
    collect_qoder_picker_screens_with(
        read,
        tab,
        QODER_PICKER_GROUPS,
        QODER_PICKER_MAX_HOPS,
        QODER_PICKER_MAX_SETTLES,
    )
}

pub fn collect_qoder_picker_screens_with(
    mut read: impl FnMut() -> String,
    mut tab: impl FnMut(),
    groups: usize,
    max_hops: usize,
    max_settles: usize,
) -> Vec<String> {
    let mut walk = QoderPickerWalk::with_limits(groups, max_hops);
    let mut settles = 0usize;
    let guard_limit = QODER_PICKER_MAX_HOPS * (max_settles + 1);
    for _ in 0..=guard_limit {
        let view = read();
        let sight = walk.observe(&view);
        if sight.stop {
            break;
        }
        if sight.kind == QoderGroupKind::Retry {
            settles += 1;
            if settles < max_settles {
                continue;
            }
            settles = 0;
        } else {
            settles = 0;
        }
        tab();
    }
    walk.into_screens()
}

fn nz(n: u16) -> NonZeroU16 {
    NonZeroU16::new(n.max(1)).expect("non-zero")
}

fn vt_row_text(screen: &vt100::Screen, row: u16) -> String {
    let (_, cols) = screen.size();
    let mut line = String::new();
    for col in 0..cols.get() {
        if let Some(cell) = screen.cell(row, col) {
            if cell.is_wide_continuation() {
                continue;
            }
            let contents = cell.contents();
            if contents.is_empty() {
                line.push(' ');
            } else {
                line.push_str(contents);
            }
        }
    }
    line.trim_end().to_string()
}

fn snapshot_terminal(parser: &mut vt100::Parser) -> String {
    let prev_scroll = parser.screen().scrollback();
    parser.screen_mut().set_scrollback(usize::MAX);
    let total_scrollback = parser.screen().scrollback();
    let (rows_u16, _) = parser.screen().size();
    let rows = rows_u16.get() as usize;
    let mut lines = Vec::with_capacity(total_scrollback + rows);

    let mut offset = total_scrollback;
    while offset > 0 {
        parser.screen_mut().set_scrollback(offset);
        let screen = parser.screen();
        let take = rows.min(offset);
        for r in 0..take {
            lines.push(vt_row_text(screen, r as u16));
        }
        offset = offset.saturating_sub(take);
    }
    parser.screen_mut().set_scrollback(0);
    let live = parser.screen();
    for r in 0..rows {
        lines.push(vt_row_text(live, r as u16));
    }
    parser.screen_mut().set_scrollback(prev_scroll);
    lines.join("\n").trim().to_string()
}

fn matches_phrase_seq_ci(text: &str, words: &[&str]) -> bool {
    let lower = text.to_ascii_lowercase();
    let first = words[0];
    let mut from = 0;
    while let Some(pos) = lower[from..].find(first) {
        let mut cursor = &lower[from + pos + first.len()..];
        let mut ok = true;
        for word in &words[1..] {
            let trimmed = cursor.trim_start();
            if let Some(next) = trimmed.strip_prefix(word) {
                cursor = next;
            } else {
                ok = false;
                break;
            }
        }
        if ok {
            return true;
        }
        from += pos + first.len();
    }
    false
}

fn matches_qoder_trust_prompt(text: &str) -> bool {
    matches_phrase_seq_ci(text, &["do", "you", "trust"])
        || matches_phrase_seq_ci(text, &["trust", "the", "files"])
        || matches_phrase_seq_ci(text, &["trust", "this", "folder"])
        || matches_phrase_seq_ci(text, &["trust", "this", "directory"])
}

fn matches_qoder_ready_prompt(text: &str) -> bool {
    let first = "Type";
    let mut from = 0;
    while let Some(pos) = text[from..].find(first) {
        let cursor = text[from + pos + first.len()..].trim_start();
        if let Some(after_your) = cursor.strip_prefix("your")
            && after_your.trim_start().starts_with("message")
        {
            return true;
        }
        from += pos + first.len();
    }
    false
}

fn handle_terminal_queries(pty: &OwnedPty, parser: &vt100::Parser, window: &[u8], scan_start: usize) {
    let slice = &window[scan_start..];
    if slice.windows(4).any(|w| w == b"\x1b[6n") {
        let (r, c) = parser.screen().cursor_position();
        let _ = pty.write_all(format!("\x1b[{};{}R", r + 1, c + 1).as_bytes());
    }
    if slice.windows(4).any(|w| w == b"\x1b[5n") {
        let _ = pty.write_all(b"\x1b[0n");
    }
    if slice.windows(3).any(|w| w == b"\x1b[c") || slice.windows(4).any(|w| w == b"\x1b[0c") {
        let _ = pty.write_all(b"\x1b[?1;2c");
    }
}

pub fn qoder_terminal_status(bin: &str, paths: &CorePaths) -> CommandProbeResult {
    qoder_terminal_status_with(bin, &[], paths, QODER_TERMINAL_TIMEOUT)
}

fn qoder_terminal_status_with(
    bin: &str,
    args: &[String],
    paths: &CorePaths,
    timeout: Duration,
) -> CommandProbeResult {
    let base = Path::new(bin)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| bin.to_string());
    let label = format!("{base} → /usage → /model");
    if bin.trim().is_empty() {
        return CommandProbeResult {
            command: label,
            kind: "status".into(),
            ok: false,
            exit_code: None,
            stdout: String::new(),
            stderr: "Missing executable".into(),
        };
    }

    let cwd = paths.data_dir.join("status-workspaces").join("qodercli");
    if let Err(err) = fs::create_dir_all(&cwd) {
        return CommandProbeResult {
            command: label,
            kind: "status".into(),
            ok: false,
            exit_code: None,
            stdout: String::new(),
            stderr: err.to_string(),
        };
    }

    let env = vec![
        ("PWD".into(), cwd.to_string_lossy().into_owned()),
        ("TERM".into(), "xterm-256color".into()),
        ("COLORTERM".into(), "truecolor".into()),
    ];
    let mut pty = match OwnedPty::spawn(PtyConfig {
        cmd: bin,
        args,
        cwd: Some(&cwd),
        cols: 160,
        rows: 60,
        env_overrides: &env,
    }) {
        Ok(pty) => pty,
        Err(err) => {
            return CommandProbeResult {
                command: label,
                kind: "status".into(),
                ok: false,
                exit_code: None,
                stdout: String::new(),
                stderr: err.to_string(),
            };
        }
    };

    let Some(rx) = pty.take_output_rx() else {
        return CommandProbeResult {
            command: label,
            kind: "status".into(),
            ok: false,
            exit_code: None,
            stdout: String::new(),
            stderr: "missing ConPTY output receiver".into(),
        };
    };

    #[derive(Clone, Copy)]
    enum Step {
        Write(&'static [u8]),
        PickGroups(usize),
    }

    let mut parser = vt100::Parser::new(nz(60), nz(160), 300);
    let mut raw = Vec::<u8>::new();
    let mut captured = Vec::<String>::new();
    let mut last_screen = String::new();
    let mut trusted = false;
    let mut sent = false;
    let mut model_sent = false;
    let mut walk = QoderPickerWalk::new();
    let mut schedule: Vec<(Instant, Step)> = Vec::new();

    let deadline = Instant::now() + timeout;
    let mut ok = false;
    let mut stderr = String::new();

    'loop_outer: loop {
        let now = Instant::now();
        if now >= deadline {
            if !captured.is_empty() {
                ok = true;
            } else {
                stderr = "Hết thời gian chờ lệnh trạng thái; chỉ hiển thị dữ liệu đã đọc được.".into();
            }
            break;
        }

        // Run any due scheduled actions in chronological order.
        loop {
            let now = Instant::now();
            let next_due = schedule
                .iter()
                .enumerate()
                .filter(|(_, (at, _))| *at <= now)
                .min_by_key(|(_, (at, _))| *at)
                .map(|(i, _)| i);
            let Some(idx) = next_due else {
                break;
            };
            let (_, step) = schedule.remove(idx);
            match step {
                Step::Write(bytes) => {
                    let _ = pty.write_all(bytes);
                }
                Step::PickGroups(settled) => {
                    let view = snapshot_terminal(&mut parser);
                    let sight = walk.observe(&view);
                    if sight.record {
                        captured.push(view);
                    }
                    if sight.stop {
                        ok = true;
                        break 'loop_outer;
                    }
                    if sight.kind == QoderGroupKind::Retry && settled < QODER_PICKER_MAX_SETTLES {
                        schedule.push((
                            now + Duration::from_millis(700),
                            Step::PickGroups(settled + 1),
                        ));
                    } else {
                        let _ = pty.write_all(b"\t");
                        schedule.push((
                            now + Duration::from_millis(1300),
                            Step::PickGroups(0),
                        ));
                    }
                }
            }
        }

        let next_step_at = schedule.iter().map(|(at, _)| *at).min();
        let wake_at = next_step_at.map_or(deadline, |t| t.min(deadline));
        let slice = wake_at
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(50));

        match rx.recv_timeout(slice) {
            Ok(chunk) => {
                let mut chunks = vec![chunk];
                while chunks.len() < 16 {
                    match rx.try_recv() {
                        Ok(extra) => chunks.push(extra),
                        Err(_) => break,
                    }
                }
                for bytes in chunks {
                    let prev_len = raw.len();
                    raw.extend_from_slice(&bytes);
                    parser.process(&bytes);
                    let scan_start = prev_len.saturating_sub(8);
                    handle_terminal_queries(&pty, &parser, &raw, scan_start);
                    if raw.len() > 250_000 {
                        let drop_n = raw.len() - 250_000;
                        raw.drain(..drop_n);
                    }
                }

                let text = snapshot_terminal(&mut parser);
                last_screen = text.clone();
                let now = Instant::now();
                if !trusted && matches_qoder_trust_prompt(&text) {
                    trusted = true;
                    schedule.push((now + Duration::from_millis(250), Step::Write(b"\r")));
                    continue;
                }
                let tail_start = text
                    .char_indices()
                    .rev()
                    .nth(500)
                    .map_or(0, |(i, _)| i);
                if !sent && matches_qoder_ready_prompt(&text) && !text[tail_start..].contains("Do you trust") {
                    sent = true;
                    let base_at = now + Duration::from_millis(700);
                    schedule.push((base_at, Step::Write(b"/usage")));
                    schedule.push((base_at + Duration::from_millis(250), Step::Write(b"\r")));
                }
                if !sent {
                    continue;
                }
                if !model_sent && is_qoder_usage_screen(&text) {
                    model_sent = true;
                    captured.push(text);
                    let esc_at = now + Duration::from_millis(300);
                    let cmd_at = esc_at + Duration::from_millis(250);
                    let enter_at = cmd_at + Duration::from_millis(250);
                    schedule.push((esc_at, Step::Write(b"\x1b")));
                    schedule.push((cmd_at, Step::Write(b"/model")));
                    schedule.push((enter_at, Step::Write(b"\r")));
                    schedule.push((enter_at + Duration::from_millis(1500), Step::PickGroups(0)));
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                if let Ok(Some(code)) = pty.try_wait() {
                    stderr = format!("CLI kết thúc trước khi trả trạng thái (mã {code}).");
                    break;
                }
            }
            Err(RecvTimeoutError::Disconnected) => {
                let code = pty.try_wait().ok().flatten().unwrap_or(0);
                stderr = format!("CLI kết thúc trước khi trả trạng thái (mã {code}).");
                break;
            }
        }
    }

    drop(pty);
    let tail = if last_screen.is_empty() {
        strip_ansi(&String::from_utf8_lossy(&raw))
    } else {
        last_screen
    };
    captured.push(tail);
    let stdout = captured.join("\n\n");

    CommandProbeResult {
        command: label,
        kind: "status".into(),
        ok,
        exit_code: if ok { Some(0) } else { None },
        stdout,
        stderr,
    }
}

// ---------------------------------------------------------------------------
// AGY parser & enrichment (`server/dashboard/parsers/agy.ts`)
// ---------------------------------------------------------------------------

fn find_emails_with_line_tails(text: &str) -> Vec<(String, String)> {
    let mut matches = Vec::new();
    let bytes = text.as_bytes();
    for (at_idx, ch) in text.char_indices() {
        if ch != '@' {
            continue;
        }
        let mut local_start = at_idx;
        while local_start > 0 {
            let prev = bytes[local_start - 1];
            if prev.is_ascii_alphanumeric() || b"._%+-".contains(&prev) {
                local_start -= 1;
            } else {
                break;
            }
        }
        // `\b` requires the match start to be an ASCII word char preceded by non-word (or start).
        let mut word_start = None;
        for pos in local_start..at_idx {
            if is_word_byte(bytes[pos]) && (pos == 0 || !is_word_byte(bytes[pos - 1])) {
                word_start = Some(pos);
                break;
            }
        }
        let Some(email_start) = word_start else {
            continue;
        };

        let mut domain_end = at_idx + 1;
        while domain_end < bytes.len() {
            let b = bytes[domain_end];
            if b.is_ascii_alphanumeric() || b == b'.' || b == b'-' {
                domain_end += 1;
            } else {
                break;
            }
        }
        let domain = &text[at_idx + 1..domain_end];
        let mut best_end = None;
        for (dot_rel, c) in domain.char_indices() {
            if c == '.' && dot_rel > 0 {
                let after_dot = &domain[dot_rel + 1..];
                let alpha_len = after_dot.bytes().take_while(u8::is_ascii_alphabetic).count();
                if alpha_len >= 2 {
                    best_end = Some(at_idx + 1 + dot_rel + 1 + alpha_len);
                }
            }
        }
        let Some(email_end) = best_end else {
            continue;
        };
        let email = text[email_start..email_end].to_string();
        let rest_of_line_end = text[email_end..]
            .find(['\r', '\n'])
            .map_or(text.len(), |rel| email_end + rel);
        let full = text[email_start..rest_of_line_end].to_string();
        matches.push((email, full));
    }
    matches
}

fn parse_agy_remaining_credits(text: &str) -> Option<f64> {
    let lower = text.to_ascii_lowercase();
    let mut found = None;
    let mut from = 0;
    while let Some(pos) = lower[from..].find("remaining") {
        let start = from + pos;
        let mut cur = &text[start + "remaining".len()..];
        cur = cur.trim_start_matches([' ', '\t']);
        if cur.get(..2).is_some_and(|s| s.eq_ignore_ascii_case("ai")) {
            cur = cur[2..].trim_start_matches([' ', '\t']);
        }
        if cur.get(..7).is_some_and(|s| s.eq_ignore_ascii_case("credits")) {
            let after_credits = &cur["credits".len()..];
            let after_ht = after_credits.trim_start_matches([' ', '\t']);
            let sep_ok = if let Some(after_colon) = after_ht.strip_prefix(':') {
                Some(after_colon.trim_start_matches([' ', '\t']))
            } else if after_credits.starts_with('\t') {
                Some(after_credits.trim_start_matches('\t'))
            } else {
                None
            };
            if let Some(after_sep) = sep_ok {
                let num_str: String = after_sep
                    .chars()
                    .take_while(|c| c.is_ascii_digit() || matches!(c, ',' | '.'))
                    .collect();
                if let Some(val) = amount(&num_str) {
                    found = Some(val);
                }
            }
        }
        from = start + "remaining".len();
    }
    found
}

fn agy_credits_not_enabled(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let mut from = 0;
    while let Some(pos) = lower[from..].find("ai") {
        let mut cur = lower[from + pos + 2..].trim_start();
        let mut ok = true;
        for word in ["credits", "not", "enabled"] {
            if let Some(next) = cur.strip_prefix(word) {
                cur = next.trim_start();
            } else {
                ok = false;
                break;
            }
        }
        if ok {
            return true;
        }
        from += pos + 2;
    }
    false
}

fn last_agy_model_line(text: &str) -> Option<(String, String)> {
    let prefixes = ["Gemini", "Claude", "GPT", "Qwen", "DeepSeek"];
    let efforts = ["low", "medium", "high", "max"];
    let mut found = None;
    for line in text.split(['\r', '\n']) {
        let mut from = 0;
        while let Some((rel, prefix)) = prefixes
            .iter()
            .filter_map(|p| line[from..].find(p).map(|idx| (idx, *p)))
            .min_by_key(|(idx, _)| *idx)
        {
            let start = from + rel;
            let slice = &line[start..];
            if let Some(dot_rel) = slice.find('·') {
                let head = &slice[..dot_rel];
                let head_trimmed_end = head.trim_end();
                if head.chars().count() <= 65 + prefix.len() {
                    let after_dot = slice[dot_rel + '·'.len_utf8()..].trim_start();
                    if let Some(effort) = efforts.iter().find(|e| {
                        after_dot.strip_prefix(*e).is_some_and(|tail| {
                            tail.chars().next().is_none_or(|c| !is_word_char(c))
                        })
                    }) {
                        found = Some((head_trimmed_end.trim().to_string(), (*effort).to_string()));
                    }
                }
            }
            from = start + prefix.len();
        }
    }
    found
}

fn is_agy_group_name(value: &str) -> bool {
    matches!(
        value.to_ascii_uppercase().as_str(),
        "GEMINI MODELS" | "CLAUDE AND GPT MODELS" | "GEMINI 4 ARGON"
    )
}

fn agy_tui_window_label(line: &str) -> Option<&'static str> {
    let norm = line
        .to_ascii_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if norm.contains("five hour limit remaining") {
        Some("5 giờ")
    } else if norm.contains("weekly limit") {
        Some("Tuần")
    } else {
        None
    }
}

fn first_percentage_in(text: &str) -> Option<f64> {
    let mut from = 0;
    while let Some(pct_rel) = text[from..].find('%') {
        let pct_idx = from + pct_rel;
        let before = text[..pct_idx].trim_end();
        let num_start = before
            .char_indices()
            .rev()
            .find(|(_, c)| !c.is_ascii_digit() && *c != '.')
            .map_or(0, |(i, c)| i + c.len_utf8());
        let num_str = &before[num_start..];
        let has_minus = num_start > 0 && before.as_bytes()[num_start - 1] == b'-';
        if !has_minus
            && plain_decimal(num_str)
            && let Ok(val) = num_str.parse::<f64>()
            && (0.0..=100.0).contains(&val)
        {
            return Some(val);
        }
        from = pct_idx + 1;
    }
    None
}

fn agy_refreshes_in(portion: &str) -> Option<String> {
    let lower = portion.to_ascii_lowercase();
    let mut from = 0;
    while let Some(pos) = lower[from..].find("refreshes") {
        let start = from + pos;
        let after = &portion[start + "refreshes".len()..];
        let ws1 = after.len() - after.trim_start().len();
        if ws1 > 0 && after[ws1..].get(..2).is_some_and(|s| s.eq_ignore_ascii_case("in")) {
            let after_in = &after[ws1 + 2..];
            let ws2 = after_in.len() - after_in.trim_start().len();
            if ws2 > 0 {
                let rest = &after_in[ws2..];
                let end = rest.find(['\r', '\n']).unwrap_or(rest.len());
                let val = rest[..end].trim();
                if !val.is_empty() {
                    return Some(format!("Làm mới sau {val}"));
                }
            }
        }
        from = start + "refreshes".len();
    }
    None
}

fn agy_explicit_plan(text: &str, source: &str, redact: fn(&str) -> String) -> PlanInfo {
    let mut header = None;
    for line in text.split(['\r', '\n']) {
        let trimmed = line.trim_start_matches([' ', '\t']);
        let lower = trimmed.to_ascii_lowercase();
        for prefix in ["account plan", "subscription", "plan"] {
            if let Some(after) = lower.strip_prefix(prefix) {
                let after_orig = &trimmed[prefix.len()..];
                let after_ws = after.trim_start_matches([' ', '\t']);
                let ws_len = after.len() - after_ws.len();
                if let Some(after_colon) = after_orig[ws_len..].strip_prefix(':') {
                    let val = after_colon.trim_start_matches([' ', '\t']).trim();
                    if !val.is_empty() {
                        header = Some(val.to_string());
                    }
                }
                break;
            }
        }
    }
    if header.is_none() {
        for (email, full) in find_emails_with_line_tails(text) {
            let tail = &full[email.len()..];
            let trimmed_tail = tail.trim_start_matches([' ', '\t']);
            if trimmed_tail.len() < tail.len()
                && let Some(inner) = trimmed_tail.strip_prefix('(')
                && let Some(close) = inner.find(')')
            {
                let candidate = &inner[..close];
                if !candidate.is_empty() {
                    header = Some(candidate.to_string());
                }
            }
        }
    }
    let name = header
        .as_deref()
        .map(|h| redact(h.trim()).chars().take(100).collect::<String>())
        .unwrap_or_else(|| "Chưa rõ gói".into());
    let tier = match header.as_deref() {
        Some(h) => {
            if has_ascii_word_ignore_case(h, &["trial"]) {
                "trial"
            } else if has_ascii_word_ignore_case(h, &["free"]) {
                "free"
            } else if has_ascii_word_ignore_case(h, &["team", "business", "enterprise"]) {
                "team"
            } else if has_ascii_word_ignore_case(h, &["pro", "ultra"]) {
                "pro"
            } else if has_ascii_word_ignore_case(h, &["plus"]) {
                "plus"
            } else {
                "unknown"
            }
        }
        None => "unknown",
    };
    PlanInfo {
        name,
        tier: tier.into(),
        renews_at: None,
        source: source.to_string(),
    }
}

fn parse_agy_status(results: &[CommandProbeResult], redact: fn(&str) -> String) -> ParsedCliStatus {
    let mut ctx = ParseContext::new(results, redact);
    let text = strip_ansi(&ctx.text);

    if text.contains(AGY_AUTH_REQUIRED) {
        ctx.result.account = Some(DashboardAccount {
            state: "unauthenticated".into(),
            label: None,
            source: ctx.source.clone(),
            reason: Some(AGY_AUTH_REQUIRED.into()),
        });
    }
    if let Some((_, identity)) = find_emails_with_line_tails(&text).pop() {
        let masked: String = (ctx.redact)(&identity).chars().take(150).collect();
        ctx.result.account = Some(DashboardAccount {
            state: "authenticated".into(),
            label: Some(masked),
            source: ctx.source.clone(),
            reason: None,
        });
    }
    if let Some(val) = parse_agy_remaining_credits(&text) {
        ctx.result.credits = DashboardBalance {
            remaining: Some(val),
            unit: Some("credits".into()),
            reset_at: None,
            source: ctx.source.clone(),
            reason: None,
        };
    } else if agy_credits_not_enabled(&text) {
        ctx.result.credits = unknown_balance(&ctx.source, "AI Credits chưa được bật trong tài khoản AGY.");
    }

    let model_line = last_agy_model_line(&text);
    if let Some((ref name, ref effort)) = model_line {
        ctx.add("Model CLI", &format!("{name} · {effort}"));
    }

    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let mut group = String::new();
    for (index, line) in lines.iter().enumerate() {
        let fields: Vec<&str> = line.split('\t').collect();
        if fields.len() >= 3 {
            let print_group = fields[0].to_ascii_uppercase();
            let print_window = match fields[1].to_ascii_lowercase().as_str() {
                "five hour limit remaining" => Some("5 giờ"),
                "weekly limit"
                | "weekly limit remaining"
                | "gemini 4 argon weekly limit"
                | "gemini 4 argon weekly limit remaining" => Some("Tuần"),
                _ => None,
            };
            let pct_num = fields[2]
                .strip_suffix('%')
                .filter(|s| plain_decimal(s))
                .and_then(|s| s.parse::<f64>().ok())
                .filter(|v| *v >= 0.0 && *v <= 100.0);
            if is_agy_group_name(&print_group)
                && let Some(pw) = print_window
                && let Some(remaining) = pct_num
            {
                let reset = fields
                    .get(3)
                    .filter(|s| !s.is_empty() && parse_timestamp(s).is_some())
                    .map(|s| (*s).to_string());
                let row = DashboardQuota {
                    group: print_group,
                    window: pw.into(),
                    remaining,
                    reset,
                };
                if let Some(existing) = ctx
                    .result
                    .quotas
                    .iter_mut()
                    .find(|item| item.group == row.group && item.window == row.window)
                {
                    *existing = row;
                } else {
                    ctx.result.quotas.push(row);
                }
            }
            continue;
        }
        if is_agy_group_name(line) {
            group = (*line).to_string();
        }
        if group.is_empty() {
            continue;
        }
        let Some(window) = agy_tui_window_label(line) else {
            continue;
        };
        let mut end = (index + 5).min(lines.len());
        for next_idx in (index + 1)..end {
            let next_line = lines[next_idx];
            if is_agy_group_name(next_line) || agy_tui_window_label(next_line).is_some() {
                end = next_idx;
                break;
            }
        }
        let portion = lines[index..end].join("\n");
        let Some(remaining) = first_percentage_in(&portion) else {
            continue;
        };
        let reset = agy_refreshes_in(&portion);
        let row = DashboardQuota {
            group: group.clone(),
            window: window.into(),
            remaining,
            reset,
        };
        if let Some(existing) = ctx
            .result
            .quotas
            .iter_mut()
            .find(|item| item.group == row.group && item.window == row.window)
        {
            *existing = row;
        } else {
            ctx.result.quotas.push(row);
        }
    }

    let selected_group = model_line.as_ref().and_then(|(name, _)| {
        let lower = name.to_ascii_lowercase();
        if lower.contains("argon") {
            Some("GEMINI 4 ARGON")
        } else if lower.contains("claude") || lower.contains("gpt") {
            Some("CLAUDE AND GPT MODELS")
        } else if lower.contains("gemini") {
            Some("GEMINI MODELS")
        } else {
            None
        }
    });
    if let Some(sg) = selected_group
        && let Some(primary) = ctx
            .result
            .quotas
            .iter()
            .find(|item| item.group == sg && item.window == "Tuần")
    {
        ctx.result.quota = DashboardBalance {
            remaining: Some(primary.remaining),
            unit: Some("percent".into()),
            reset_at: primary.reset.clone(),
            source: ctx.source.clone(),
            reason: None,
        };
    }

    ctx.result.quota_windows = Some(
        ctx.result
            .quotas
            .iter()
            .map(|row| DashboardQuotaWindow {
                group: row.group.clone(),
                window: if row.window == "5 giờ" { "5h".into() } else { "week".into() },
                remaining_pct: Some(row.remaining),
                used: None,
                limit: None,
                unit: "percent".into(),
                reset_at: Some(row.reset.clone()),
            })
            .collect(),
    );
    ctx.result.plan = Some(agy_explicit_plan(&text, &ctx.source, redact));
    ctx.result
}

fn enrich_agy_with(
    results: &[CommandProbeResult],
    redact: fn(&str) -> String,
    mut run_cmd: impl FnMut(&[&str], &str) -> CommandProbeResult,
) -> DashboardEnrichment {
    if results.iter().any(|row| row.stderr.contains(AGY_AUTH_REQUIRED)) {
        return DashboardEnrichment {
            models: Some(Vec::new()),
            highlights: Some(vec![
                "AGY cần đăng nhập; check đã dừng, không chờ nhập.".into(),
            ]),
            ..Default::default()
        };
    }
    let result = run_cmd(&["models"], "status");
    if !result.ok {
        return DashboardEnrichment {
            models: Some(Vec::new()),
            highlights: Some(vec!["Danh sách model AGY chưa có dữ liệu.".into()]),
            ..Default::default()
        };
    }
    let mut models = Vec::new();
    let mut seen = HashSet::new();
    let cleaned = strip_ansi(&result.stdout);
    for line in cleaned.trim_start_matches('\u{feff}').split(['\r', '\n']) {
        let Some((id, raw_label)) = line.split_once('\t') else {
            continue;
        };
        if id.is_empty()
            || id.len() > 200
            || !id.as_bytes()[0].is_ascii_alphanumeric()
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_./:-".contains(&b))
        {
            continue;
        }
        let label = raw_label.trim();
        if label.is_empty()
            || label.encode_utf16().count() > 200
            || contains_secret_marker(id)
            || contains_secret_marker(label)
        {
            continue;
        }
        if !seen.insert(id.to_string()) {
            continue;
        }
        models.push(ModelOffer {
            id: id.to_string(),
            label: redact(label),
            provider: None,
            multiplier: None,
            original_multiplier: None,
            promo: None,
            context_tokens: None,
            source: "cli".into(),
        });
    }
    let highlights = if models.is_empty() {
        Some(vec!["Danh sách model AGY chưa có dữ liệu.".into()])
    } else {
        None
    };
    DashboardEnrichment {
        models: Some(models),
        highlights,
        ..Default::default()
    }
}

// ---------------------------------------------------------------------------
// OpenCode parser, enrichment, and loopback key pools
// ---------------------------------------------------------------------------

fn parse_opencode_status(
    results: &[CommandProbeResult],
    redact: fn(&str) -> String,
) -> ParsedCliStatus {
    let mut ctx = ParseContext::new(results, redact);
    for probe in results {
        let Ok(val) = serde_json::from_str::<Value>(&probe.stdout) else {
            continue;
        };
        let Some(json) = val.as_object() else {
            continue;
        };
        let has_sessions = json.get("sessions").and_then(Value::as_f64).is_some();
        let tokens_obj = json.get("tokens").and_then(Value::as_object);
        if has_sessions && let Some(tokens) = tokens_obj {
            let count = |v: Option<&Value>| -> String {
                v.and_then(Value::as_f64)
                    .map(format_vi_number)
                    .unwrap_or_else(|| "—".into())
            };
            ctx.add("CLI hôm nay · phiên", &count(json.get("sessions")));
            ctx.add(
                "CLI hôm nay · token vào / ra",
                &format!("{} / {}", count(tokens.get("input")), count(tokens.get("output"))),
            );
            if let Some(cost) = json.get("cost").and_then(Value::as_f64).filter(|c| c.is_finite() && *c >= 0.0) {
                ctx.add("CLI hôm nay · USD", &format_js_number(cost));
            }
            if let Some(models) = json.get("models").and_then(Value::as_array) {
                for row in models {
                    if let Some(id) = row
                        .get("model")
                        .and_then(|m| m.get("id"))
                        .and_then(Value::as_str)
                    {
                        let provider_id = row
                            .get("model")
                            .and_then(|m| m.get("providerID"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        ctx.add("Model đã dùng hôm nay", &format!("{provider_id} / {id}"));
                    }
                }
            }
        }
    }

    if let Some(auth) = results
        .iter()
        .find(|r| r.ok && r.command.ends_with("auth list"))
    {
        let entries: Vec<&str> = auth
            .stdout
            .lines()
            .filter(|line| {
                let trimmed_end = line.trim_end();
                for suffix in ["stored", "environment"] {
                    if let Some(before) = trimmed_end.strip_suffix(suffix)
                        && before.ends_with(char::is_whitespace)
                    {
                        return true;
                    }
                }
                false
            })
            .collect();
        if !entries.is_empty() {
            ctx.result.account = Some(DashboardAccount {
                state: "unknown".into(),
                label: Some(format!("{} kết nối đã cấu hình", entries.len())),
                source: auth.command.clone(),
                reason: Some(
                    "Đã đọc thông tin cấu hình; chưa xác thực hiệu lực của từng credential.".into(),
                ),
            });
            for entry in entries {
                ctx.add("Kết nối CLI", entry.trim());
            }
        }
    }

    ctx.result
}

#[derive(Clone, Debug, Default)]
struct OpencodeModelDetails {
    name: Option<String>,
    context_tokens: Option<u64>,
}

#[derive(Clone, Debug, Default)]
struct OpencodeSettings {
    providers: HashMap<String, HashMap<String, OpencodeModelDetails>>,
    model: Option<String>,
}

fn read_opencode_settings(path: Option<&Path>) -> OpencodeSettings {
    let Some(file) = path.filter(|p| !p.as_os_str().is_empty() && p.is_file()) else {
        return OpencodeSettings::default();
    };
    let Ok(raw) = fs::read_to_string(file) else {
        return OpencodeSettings::default();
    };
    let Ok(Value::Object(root)) = serde_json::from_str::<Value>(&raw) else {
        return OpencodeSettings::default();
    };
    let mut providers = HashMap::new();
    if let Some(Value::Object(provider_map)) = root.get("provider") {
        for (provider_id, entry) in provider_map {
            let Some(models_map) = entry.get("models").and_then(Value::as_object) else {
                continue;
            };
            let mut models = HashMap::new();
            for (model_key, model_entry) in models_map {
                let Some(obj) = model_entry.as_object() else {
                    continue;
                };
                let name = obj
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let context_tokens = obj
                    .get("limit")
                    .and_then(Value::as_object)
                    .and_then(|l| l.get("context"))
                    .and_then(Value::as_f64)
                    .filter(|n| n.is_finite() && *n > 0.0)
                    .map(|n| n as u64);
                models.insert(
                    model_key.clone(),
                    OpencodeModelDetails { name, context_tokens },
                );
            }
            if !models.is_empty() {
                providers.insert(provider_id.clone(), models);
            }
        }
    }
    let model = root
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    OpencodeSettings { providers, model }
}

fn parse_opencode_models(stdout: &str, settings: &OpencodeSettings) -> Vec<ModelOffer> {
    const DISPLAY_PROVIDERS: [&str; 3] = ["opencode", "tokenharbor", "harbor-pool"];
    let mut offers = Vec::new();
    let mut seen = HashSet::new();
    for line in strip_ansi(stdout).lines() {
        let id = line.trim();
        if id.is_empty() || id.chars().any(char::is_whitespace) || !seen.insert(id.to_string()) {
            continue;
        }
        let slash = id.find('/');
        let (provider, model_key) = match slash {
            Some(idx) if idx > 0 => (&id[..idx], &id[idx + 1..]),
            _ => {
                if !id.contains(":free") && !id.ends_with("-free") {
                    continue;
                }
                ("", id)
            }
        };
        if !provider.is_empty() && !DISPLAY_PROVIDERS.contains(&provider) {
            continue;
        }
        let provider_opt = (!provider.is_empty()).then(|| provider.to_string());
        let details = provider_opt
            .as_deref()
            .and_then(|p| settings.providers.get(p))
            .and_then(|m| m.get(model_key));
        offers.push(ModelOffer {
            id: id.to_string(),
            label: details
                .and_then(|d| d.name.clone())
                .unwrap_or_else(|| id.to_string()),
            provider: provider_opt,
            multiplier: None,
            original_multiplier: None,
            promo: None,
            context_tokens: details.and_then(|d| d.context_tokens),
            source: "cli".into(),
        });
    }
    offers
}

fn opencode_configured_model(config: &FleetConfig, settings: &OpencodeSettings) -> Option<String> {
    if let Some(agent_cfg) = config.agents.get("opencode") {
        let args = &agent_cfg.extra_args;
        for i in 0..args.len() {
            if (args[i] == "--model" || args[i] == "-m")
                && let Some(val) = args.get(i + 1)
                && !val.trim().is_empty()
            {
                return Some(val.trim().to_string());
            }
        }
    }
    settings.model.clone()
}

pub fn is_loopback_host(host: &str) -> bool {
    let lower = host.trim().to_ascii_lowercase();
    let unbracketed = lower
        .strip_prefix('[')
        .unwrap_or(&lower);
    let value = unbracketed.strip_suffix(']').unwrap_or(unbracketed);
    if value == "localhost" || value == "::1" {
        return true;
    }
    let octets: Vec<&str> = value.split('.').collect();
    if octets.len() != 4 || octets[0] != "127" {
        return false;
    }
    octets
        .iter()
        .all(|o| !o.is_empty() && o.len() <= 3 && o.bytes().all(|b| b.is_ascii_digit()) && o.parse::<u8>().is_ok())
}

pub fn read_key_pool_definitions(file_path: &Path) -> Vec<KeyPoolDefinition> {
    if file_path.as_os_str().is_empty() || !file_path.is_file() {
        return Vec::new();
    }
    let Ok(raw) = fs::read_to_string(file_path) else {
        return Vec::new();
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    let Some(pools) = val.get("pools").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut defs = Vec::new();
    for entry in pools {
        let Some(pool) = entry.as_object() else {
            continue;
        };
        let name = pool
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let port = pool
            .get("port")
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite() && n.fract() == 0.0 && (1.0..=65_535.0).contains(n))
            .map(|n| n as u16);
        let Some(port) = port.filter(|_| !name.is_empty()) else {
            continue;
        };
        let host = pool
            .get("host")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(LOOPBACK_HOST);
        let non_neg = |key: &str| {
            pool.get(key)
                .and_then(Value::as_f64)
                .filter(|n| n.is_finite() && *n >= 0.0)
                .unwrap_or(0.0)
        };
        let window_days = pool
            .get("windowDays")
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite() && *n > 0.0)
            .unwrap_or(7.0);
        defs.push(KeyPoolDefinition {
            name: name.chars().take(80).collect(),
            port,
            host: host.to_string(),
            output_limit: non_neg("outputLimit"),
            request_limit: non_neg("requestLimit"),
            window_days,
        });
    }
    defs
}

pub fn mask_key_name(name: &str) -> String {
    let value = name.trim();
    if value.is_empty() {
        return "...".into();
    }
    let count = value.chars().count();
    let tail: String = value.chars().skip(count.saturating_sub(4)).collect();
    format!("...{tail}")
}

fn compact_number(value: f64) -> String {
    if value >= 1_000_000.0 {
        format!("{}M", format_js_number(round1(value / 1_000_000.0)))
    } else if value >= 1_000.0 {
        format!("{}K", format_js_number(round1(value / 1_000.0)))
    } else {
        format_js_number(value)
    }
}

fn window_label(days: f64) -> String {
    if days <= 1.0 {
        "ngày".into()
    } else {
        format!("{} ngày", format_js_number(days))
    }
}

pub fn limit_label_for(def: &KeyPoolDefinition) -> String {
    let mut parts = Vec::new();
    if def.output_limit > 0.0 {
        parts.push(format!(
            "Hạn {} output / key / {}",
            compact_number(def.output_limit),
            window_label(def.window_days)
        ));
    }
    if def.request_limit > 0.0 {
        parts.push(format!(
            "{} request / {} / key",
            compact_number(def.request_limit),
            window_label(def.window_days)
        ));
    }
    parts.join(" · ")
}

#[derive(Clone, Debug)]
struct PoolStatsRow {
    name: String,
    output_in_window: Option<f64>,
    requests: Option<f64>,
    status: String,
    percent: Option<f64>,
    output_limit: Option<f64>,
    request_limit: Option<f64>,
    reset_at: Option<(String, u64)>,
}

fn unavailable_pool(def: &KeyPoolDefinition, reason: &str) -> KeyPool {
    let limits = limit_label_for(def);
    KeyPool {
        name: def.name.clone(),
        total: 0,
        ok: 0,
        exhausted: 0,
        remaining_pct: None,
        limit_label: if limits.is_empty() {
            reason.into()
        } else {
            format!("{limits} · {reason}")
        },
        reset_at: Some(None),
        keys: Vec::new(),
    }
}

fn used_fraction(row: &PoolStatsRow) -> Option<f64> {
    let request_limit = row.request_limit.unwrap_or(0.0);
    let output_limit = row.output_limit.unwrap_or(0.0);
    let used = if request_limit > 0.0 && row.requests.is_some() {
        Some(row.requests? / request_limit)
    } else if output_limit > 0.0 && row.output_in_window.is_some() {
        Some(row.output_in_window? / output_limit)
    } else if let Some(p) = row.percent {
        Some(if p > 1.0 { p / 100.0 } else { p })
    } else {
        None
    };
    used.filter(|v| v.is_finite()).map(|v| v.clamp(0.0, 1.0))
}

fn is_row_exhausted(row: &PoolStatsRow) -> bool {
    if row.status.trim().to_ascii_lowercase().starts_with("exhaust") {
        return true;
    }
    used_fraction(row).is_some_and(|u| u >= 1.0)
}

fn remaining_pct_for(row: &PoolStatsRow) -> Option<f64> {
    if is_row_exhausted(row) {
        return Some(0.0);
    }
    used_fraction(row).map(|u| round1(((1.0 - u) * 100.0).clamp(0.0, 100.0)))
}

fn parse_stats_rows(payload: &Value) -> Result<Vec<PoolStatsRow>, &'static str> {
    let Some(arr) = payload.as_array() else {
        return Err(POOL_INVALID_REASON);
    };
    let mut rows = Vec::new();
    let num = |obj: &serde_json::Map<String, Value>, k: &str| {
        obj.get(k).and_then(Value::as_f64).filter(|v| v.is_finite())
    };
    for entry in arr {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if name.is_empty() {
            continue;
        }
        let reset_at = obj
            .get("resetAt")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .and_then(|s| parse_timestamp(s).map(|ms| (s.to_string(), ms)));
        rows.push(PoolStatsRow {
            name: name.to_string(),
            output_in_window: num(obj, "outputInWindow"),
            requests: num(obj, "requests"),
            status: obj
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            percent: num(obj, "percent"),
            output_limit: num(obj, "outputLimit"),
            request_limit: num(obj, "requestLimit"),
            reset_at,
        });
    }
    Ok(rows)
}

fn pool_from_stats(def: &KeyPoolDefinition, rows: &[PoolStatsRow]) -> KeyPool {
    let keys: Vec<KeyPoolKey> = rows
        .iter()
        .map(|row| {
            let remaining_pct = remaining_pct_for(row);
            let out = is_row_exhausted(row) || remaining_pct.is_some_and(|p| p <= 0.0);
            let status = if out {
                "out"
            } else if remaining_pct.is_some_and(|p| p < 50.0) {
                "low"
            } else {
                "ok"
            };
            KeyPoolKey {
                label: mask_key_name(&row.name),
                status: status.into(),
                pct: if out { Some(0.0) } else { remaining_pct },
            }
        })
        .collect();
    let exhausted = keys.iter().filter(|k| k.status == "out").count() as u64;
    let total = keys.len() as u64;
    let known: Vec<f64> = keys
        .iter()
        .filter_map(|k| k.pct.filter(|p| p.is_finite()))
        .collect();
    let remaining_pct = if known.is_empty() {
        None
    } else {
        Some(round1(known.iter().sum::<f64>() / known.len() as f64))
    };

    let exhausted_resets: Vec<&(String, u64)> = rows
        .iter()
        .filter(|r| is_row_exhausted(r))
        .filter_map(|r| r.reset_at.as_ref())
        .collect();
    let reset_at = if !exhausted_resets.is_empty() {
        exhausted_resets
            .into_iter()
            .min_by_key(|(_, ms)| *ms)
            .map(|(s, _)| s.clone())
    } else {
        rows.iter()
            .filter_map(|r| r.reset_at.as_ref())
            .max_by_key(|(_, ms)| *ms)
            .map(|(s, _)| s.clone())
    };

    KeyPool {
        name: def.name.clone(),
        total,
        ok: total - exhausted,
        exhausted,
        remaining_pct,
        limit_label: limit_label_for(def),
        reset_at: Some(reset_at),
        keys,
    }
}

pub fn probe_key_pool(def: &KeyPoolDefinition) -> KeyPool {
    probe_key_pool_with_timeout(def, POOL_STATS_TIMEOUT_MS)
}

pub fn probe_key_pool_with_timeout(def: &KeyPoolDefinition, timeout_ms: u64) -> KeyPool {
    if !is_loopback_host(&def.host) {
        return unavailable_pool(def, POOL_HOST_REASON);
    }
    let timeout = Duration::from_millis(timeout_ms.max(1));
    let deadline = Instant::now() + timeout;
    let Ok(client) = Client::builder()
        .no_proxy()
        .redirect(Policy::none())
        .connect_timeout(timeout)
        .timeout(timeout)
        .build()
    else {
        return unavailable_pool(def, POOL_DOWN_REASON);
    };
    let url = format!("http://{}:{}/stats", LOOPBACK_HOST, def.port);
    let Ok(mut response) = client
        .get(&url)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
    else {
        return unavailable_pool(def, POOL_DOWN_REASON);
    };
    if response.status().as_u16() != 200 {
        return unavailable_pool(def, POOL_DOWN_REASON);
    }
    let mut body = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        if Instant::now() >= deadline {
            return unavailable_pool(def, POOL_DOWN_REASON);
        }
        match response.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if body.len().saturating_add(n) > MAX_STATS_BYTES {
                    return unavailable_pool(def, POOL_INVALID_REASON);
                }
                body.extend_from_slice(&chunk[..n]);
            }
            Err(_) => return unavailable_pool(def, POOL_DOWN_REASON),
        }
    }
    let Ok(payload) = serde_json::from_slice::<Value>(&body) else {
        return unavailable_pool(def, POOL_INVALID_REASON);
    };
    match parse_stats_rows(&payload) {
        Ok(rows) => pool_from_stats(def, &rows),
        Err(reason) => unavailable_pool(def, reason),
    }
}

fn enrich_opencode_with(
    config: &FleetConfig,
    mut run_cmd: impl FnMut(&[&str], &str) -> CommandProbeResult,
    probe_pool: fn(&KeyPoolDefinition) -> KeyPool,
) -> DashboardEnrichment {
    let key_pool_path = config
        .dashboard
        .opencode
        .key_pool_config
        .as_deref()
        .unwrap_or("");
    let opencode_json_path = if key_pool_path.is_empty() {
        None
    } else {
        Path::new(key_pool_path)
            .parent()
            .map(|dir| dir.join("opencode.json"))
    };
    let settings = read_opencode_settings(opencode_json_path.as_deref());

    let defs = if key_pool_path.is_empty() {
        Vec::new()
    } else {
        read_key_pool_definitions(Path::new(key_pool_path))
    };

    let (models, key_pools) = std::thread::scope(|scope| {
        let pool_handle = scope.spawn(|| {
            if defs.is_empty() {
                None
            } else {
                Some(defs.iter().map(probe_pool).collect::<Vec<_>>())
            }
        });
        let res = run_cmd(&["models"], "status");
        let models = res.ok.then(|| parse_opencode_models(&res.stdout, &settings));
        let key_pools = pool_handle.join().ok().flatten();
        (models, key_pools)
    });

    let current_model = opencode_configured_model(config, &settings).map(|m| CurrentModel {
        id: m.clone(),
        label: m,
        effort: Some(None),
    });

    DashboardEnrichment {
        plan: Some(PlanInfo {
            name: "BYOK".into(),
            tier: "byok".into(),
            renews_at: Some(None),
            source: "opencode.json".into(),
        }),
        current_model,
        models,
        quota_windows: None,
        key_pools,
        highlights: None,
    }
}

// ---------------------------------------------------------------------------
// DSH parser & optional headless profile default (`server/dashboard/parsers/dsh.ts`)
// ---------------------------------------------------------------------------

fn parse_dsh_status(results: &[CommandProbeResult], redact: fn(&str) -> String) -> ParsedCliStatus {
    ParseContext::new(results, redact).result
}

fn dsh_profile_model(yaml: &str) -> Option<String> {
    let mut inside = false;
    let mut provider = None;
    let mut model = None;
    for line in yaml.lines() {
        let trimmed = line.trim();
        if !inside {
            if let Some((key, value)) = trimmed
                .strip_prefix('-')
                .map(str::trim)
                .and_then(|s| s.split_once(':'))
            {
                inside = key.trim() == "id"
                    && value
                        .trim_start()
                        .strip_prefix("agent-default-model")
                        .is_some_and(|tail| {
                            tail.chars()
                                .next()
                                .is_none_or(|c| !is_word_char(c))
                        });
            }
            continue;
        }
        if trimmed.is_empty() {
            continue;
        }
        if !line.starts_with(char::is_whitespace) || line.starts_with("- ") {
            break;
        }
        let Some((key, raw)) = trimmed.split_once(':') else {
            continue;
        };
        let value = raw.trim();
        let value = if value.starts_with(['\'', '"']) {
            let quote = value.chars().next()?;
            value[1..].split(quote).next()?.trim()
        } else {
            value.split('#').next()?.trim()
        };
        if value.is_empty() {
            continue;
        }
        match key {
            "provider" if provider.is_none() => provider = Some(value.to_string()),
            "model" if model.is_none() => model = Some(value.to_string()),
            _ => {}
        }
    }
    let model = model?;
    let id = provider.map(|p| format!("{p}/{model}")).unwrap_or(model);
    if id.is_empty()
        || id.len() > 200
        || !id.as_bytes()[0].is_ascii_alphanumeric()
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:/#@+-".contains(&b))
        || contains_secret_marker(&id)
    {
        return None;
    }
    Some(id)
}

fn enrich_dsh() -> DashboardEnrichment {
    enrich_dsh_from_dir(crate::core::resolve_dsh_home().as_deref())
}

fn enrich_dsh_from_dir(dsh_home: Option<&Path>) -> DashboardEnrichment {
    let Some(home) = dsh_home else {
        return DashboardEnrichment::default();
    };
    let patch_path = home.join("profiles").join("headless").join("cordis.patch.yml");
    let yaml = read_optional_bounded(&patch_path, MAX_LOCAL_PROFILE_BYTES);
    let current_model = dsh_profile_model(&yaml).map(|id| CurrentModel {
        id: id.clone(),
        label: id,
        effort: None,
    });
    DashboardEnrichment {
        current_model,
        ..Default::default()
    }
}

// ---------------------------------------------------------------------------
// Comprehensive unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "fleet-dash-{tag}-{}",
                crate::core::random_uuid_v4().unwrap()
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn redact_test(text: &str) -> String {
        // Same contract as `server/dashboard.ts#redactSensitive`.
        let mut s = text.to_string();
        for tok in ["sk-private-credential", "sk-abcdef123456", "sk-secret-value"] {
            s = s.replace(tok, "sk-***");
        }
        s.replace("user@example.invalid", "***@example.invalid")
            .replace("private@example.invalid", "***@example.invalid")
    }

    fn probe(command: &str, stdout: &str) -> CommandProbeResult {
        CommandProbeResult {
            command: command.into(),
            kind: "status".into(),
            ok: true,
            exit_code: Some(0),
            stdout: stdout.into(),
            stderr: String::new(),
        }
    }

    fn empty_check(parsed: ParsedCliStatus) -> DashboardCheck {
        DashboardCheck {
            checked_at: 1,
            status: "ready".into(),
            version: Some("1.0.0".into()),
            account: parsed.account.unwrap_or(DashboardAccount {
                state: "unknown".into(),
                label: None,
                source: "CLI".into(),
                reason: None,
            }),
            quota: parsed.quota,
            credits: parsed.credits,
            details: Some(parsed.details),
            quotas: Some(parsed.quotas),
            plan: parsed.plan,
            current_model: parsed.current_model,
            models: parsed.models,
            quota_windows: parsed.quota_windows,
            key_pools: parsed.key_pools,
            highlights: parsed.highlights,
            probes: vec![],
        }
    }

    fn b64url_encode(data: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut out = String::new();
        for chunk in data.chunks(3) {
            let b0 = chunk[0] as u32;
            let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
            let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
            let val = (b0 << 16) | (b1 << 8) | b2;
            out.push(TABLE[((val >> 18) & 0x3f) as usize] as char);
            out.push(TABLE[((val >> 12) & 0x3f) as usize] as char);
            if chunk.len() > 1 {
                out.push(TABLE[((val >> 6) & 0x3f) as usize] as char);
            }
            if chunk.len() > 2 {
                out.push(TABLE[(val & 0x3f) as usize] as char);
            }
        }
        out
    }

    fn fake_jwt(payload: &str) -> String {
        format!(
            "{}.{}.sig",
            b64url_encode(br#"{"alg":"none"}"#),
            b64url_encode(payload.as_bytes())
        )
    }

    // -- Codex ---------------------------------------------------------------

    #[test]
    fn codex_parses_tui_fixture_and_rpc_without_duplicating_windows() {
        let fixture = include_str!("../../../../../server/adapters/__fixtures__/codex/dashboard-status.txt");
        let parsed = parse_cli_status("codex", &[probe("codex.exe → /status", fixture)], redact_test);
        assert_eq!(parsed.account.as_ref().unwrap().state, "authenticated");
        assert_eq!(
            parsed.account.as_ref().unwrap().label.as_deref(),
            Some("***@example.invalid (Plus)")
        );
        let windows = parsed.quota_windows.as_ref().unwrap();
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].window, "5h");
        assert_eq!(windows[0].remaining_pct, Some(38.0));
        assert_eq!(windows[0].reset_at.as_ref().unwrap().as_deref(), Some("8:30 PM"));
        assert_eq!(windows[1].window, "week");
        assert_eq!(windows[1].remaining_pct, Some(36.0));
        assert_eq!(
            windows[1].reset_at.as_ref().unwrap().as_deref(),
            Some("3:17 PM on 4 Nov")
        );
        assert!(parsed.details.iter().any(|d| d.label == "Model CLI" && d.value == "GPT-6.1-Sol (reasoning high)"));

        let bounds = parse_cli_status(
            "codex",
            &[probe("codex.exe → /usage", "5h limit: 0% left\nWeekly limit: 125% left\nWeekly limit: -2% left")],
            redact_test,
        );
        assert_eq!(bounds.quota_windows.as_ref().unwrap().len(), 1);
        assert_eq!(bounds.quota_windows.as_ref().unwrap()[0].remaining_pct, Some(0.0));

        let rpc_stdout = serde_json::json!({
            "windows": [
                { "group": "Codex", "window": "5h", "remainingPct": 62.0, "unit": "percent", "resetAt": "2026-11-09T14:20:04.000Z" },
                { "group": "Codex", "window": "week", "remainingPct": 100.0, "unit": "percent", "resetAt": null }
            ],
            "credits": 12.5
        })
        .to_string();
        let rpc_parsed = parse_cli_status(
            "codex",
            &[probe("codex app-server account/rateLimits/read", &rpc_stdout)],
            redact_test,
        );
        assert_eq!(rpc_parsed.quota.remaining, Some(62.0));
        assert_eq!(rpc_parsed.credits.remaining, Some(12.5));
        assert_eq!(rpc_parsed.quota_windows.as_ref().unwrap().len(), 2);
    }

    #[test]
    fn codex_jwt_plan_and_toml_reading_never_leak_tokens_or_tables() {
        let token = fake_jwt(
            r#"{"email":"private@example.invalid","https://api.openai.com/auth":{"chatgpt_plan_type":"plus","unrelated":"secret"}}"#,
        );
        let auth = serde_json::json!({
            "tokens": { "id_token": token, "access_token": "sk-private-credential" }
        })
        .to_string();
        let toml = "# settings\nmodel = \"gpt-test#variant\" # comment\nmodel_reasoning_effort = 'high'\n[profiles.other]\nmodel = \"wrong-model\"";
        let enriched = enrich_codex_from_texts(&auth, toml);
        assert_eq!(enriched.plan.as_ref().unwrap().name, "ChatGPT Plus");
        assert_eq!(enriched.plan.as_ref().unwrap().tier, "plus");
        assert_eq!(enriched.plan.as_ref().unwrap().renews_at, None);
        assert_eq!(
            enriched.current_model,
            Some(CurrentModel {
                id: "gpt-test#variant".into(),
                label: "gpt-test#variant".into(),
                effort: Some(Some("high".into())),
            })
        );
        let dump = format!("{enriched:?}");
        for secret in ["eyJ", "sk-", "private@example.invalid", "unrelated"] {
            assert!(!dump.contains(secret), "leaked {secret}");
        }

        for (claim, expected_tier) in [("free", "free"), ("trial", "trial"), ("pro", "pro"), ("team", "team"), ("go", "unknown")] {
            let auth_json = serde_json::json!({
                "tokens": { "id_token": fake_jwt(&format!(r#"{{"chatgpt_plan_type":"{claim}","exp":123}}"#)) }
            })
            .to_string();
            let data = enrich_codex_from_texts(&auth_json, "");
            assert_eq!(data.plan.as_ref().unwrap().tier, expected_tier);
            assert_eq!(data.plan.as_ref().unwrap().renews_at, None);
        }

        for bad in ["{invalid", "{}", r#"{"tokens":{"id_token":"invalid"}}"#] {
            let data = enrich_codex_from_texts(bad, "");
            assert_eq!(data.plan.as_ref().unwrap().tier, "unknown");
            assert_eq!(data.current_model, None);
        }

        let escaped = enrich_codex_from_texts(
            "{}",
            "\"model\" = \"gpt-\\u0074est\"\n'model_reasoning_effort' = 'xhigh'\n[profile]\nmodel_reasoning_effort = \"low\"",
        );
        assert_eq!(
            escaped.current_model,
            Some(CurrentModel {
                id: "gpt-test".into(),
                label: "gpt-test".into(),
                effort: Some(Some("xhigh".into())),
            })
        );

        let secret_model = enrich_codex_from_texts("{}", "model=\"sk-secret-value\"\nmodel_reasoning_effort=\"high\"");
        assert_eq!(secret_model.current_model, None);

        // Also test filesystem reading via TempDir
        let tmp = TempDir::new("codex");
        fs::write(tmp.0.join("auth.json"), &auth).unwrap();
        fs::write(tmp.0.join("config.toml"), toml).unwrap();
        let disk = enrich_codex_from_dir(Some(&tmp.0));
        assert_eq!(disk.plan.as_ref().unwrap().tier, "plus");
        assert_eq!(disk.current_model.as_ref().unwrap().id, "gpt-test#variant");
    }

    // -- Qoder ---------------------------------------------------------------

    #[test]
    fn qoder_parses_picker_fixture_usage_credits_plan_and_squeezed_forms() {
        let picker = include_str!("../../../../../server/adapters/__fixtures__/qodercli/model-picker.txt");
        let parsed = parse_cli_status(
            "qodercli",
            &[
                probe(
                    "qodercli status -o json",
                    r#"{"logged_in":true,"username":"Tester","user_type":"personal_professional_trial"}"#,
                ),
                probe("qodercli.exe → /usage → /model", picker),
            ],
            redact_test,
        );
        let models = parsed.models.as_ref().unwrap();
        assert_eq!(models.len(), 14);
        assert!(models.iter().all(|m| m.source == "pty"));
        let find = |id: &str| models.iter().find(|m| m.id == id).unwrap();
        assert_eq!(find("Sonus").multiplier, Some(8.0));
        assert_eq!(find("Sonus").context_tokens, Some(200_000));
        assert_eq!(find("Qwen3.8-Max").multiplier, Some(0.2));
        assert_eq!(find("Qwen3.8-Max").original_multiplier, Some(0.5));
        assert!(find("Qwen3.8-Max").promo.is_some());
        assert_eq!(find("Qwen3.8-Flash").multiplier, Some(0.0));
        assert_eq!(find("Qwen3.8-Flash").original_multiplier, Some(0.1));
        assert_eq!(find("Qwen3.8-Flash").context_tokens, Some(1_000_000));
        assert_eq!(
            parsed.current_model.as_ref().unwrap(),
            &CurrentModel {
                id: "Qwen3.8-Flash".into(),
                label: "Qwen3.8-Flash".into(),
                effort: Some(Some("Extra High".into())),
            }
        );
        assert_eq!(parsed.plan.as_ref().unwrap().name, "Pro Trial");
        assert_eq!(parsed.plan.as_ref().unwrap().tier, "trial");
        assert_eq!(parsed.plan.as_ref().unwrap().renews_at, Some(None));
        assert_eq!(parsed.credits.remaining, Some(555.0));
        assert_eq!(parsed.quota.remaining, Some(0.0));
        assert_eq!(
            parsed.details.iter().filter(|d| d.label == "Hết hạn gói").count(),
            1
        );
        let windows = parsed.quota_windows.as_ref().unwrap();
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].remaining_pct, Some(0.0));
        assert_eq!(windows[1].remaining_pct, Some(69.38));
        assert!(
            parsed
                .highlights
                .as_ref()
                .unwrap()
                .join(" ")
                .contains("15 model nhưng chỉ đọc được 14")
        );

        let squeezed = "QoderPlan:ProTrialPlanCreditsUsed:300/300Add-onCreditsUsed:245/800OrgResourcePackage:N/A";
        let sq = parse_cli_status(
            "qodercli",
            &[
                probe("qodercli status -o json", r#"{"logged_in":true,"user_type":"pro_trial"}"#),
                probe("qodercli.exe → /usage → /model", squeezed),
            ],
            redact_test,
        );
        assert_eq!(sq.credits.remaining, Some(555.0));
        assert_eq!(sq.plan.as_ref().unwrap().tier, "trial");
        assert!(sq.models.is_none());

        for (user_type, expected_tier) in [
            ("personal_professional_trial", "trial"),
            ("personal_free_user", "free"),
            ("pro_plus", "plus"),
            ("professional", "pro"),
            ("enterprise_unlim", "unknown"),
        ] {
            let p = parse_cli_status(
                "qodercli",
                &[probe("qodercli status -o json", &format!(r#"{{"logged_in":true,"user_type":"{user_type}"}}"#))],
                redact_test,
            );
            assert_eq!(p.plan.as_ref().unwrap().tier, expected_tier);
        }
    }

    #[test]
    fn qoder_catalog_enrichment_merges_list_models_and_formats_verified_at() {
        let picker = include_str!("../../../../../server/adapters/__fixtures__/qodercli/model-picker.txt");
        let tmp = TempDir::new("qoder-cat");
        let paths = CorePaths::from_dir(tmp.0.clone()).unwrap();
        fs::write(
            paths.model_catalog(),
            serde_json::json!({
                "verifiedAt": "2026-11-02",
                "models": [
                    { "id": "Ultimate", "multiplier": 1.1 },
                    { "id": "MiniMax-M3", "multiplier": 0.7 }
                ]
            })
            .to_string(),
        )
        .unwrap();
        let parsed = parse_cli_status("qodercli", &[probe("qodercli.exe → /usage → /model", picker)], redact_test);
        let check = empty_check(parsed);
        let enriched = enrich_qoder_with(&paths, &check, |_, _| {
            probe(
                "qodercli --list-models",
                "Auto\nUltimate\nQwen3.8-Flash\nMiniMax-M3\nAvailable models:\n",
            )
        });
        let models = enriched.models.as_ref().unwrap();
        assert_eq!(models.iter().find(|m| m.id == "Ultimate").unwrap().multiplier, Some(1.1));
        assert_eq!(models.iter().find(|m| m.id == "Ultimate").unwrap().source, "catalog");
        assert_eq!(models.iter().find(|m| m.id == "MiniMax-M3").unwrap().multiplier, Some(0.7));
        assert!(!models.iter().any(|m| m.id == "Available models:"));
        let notes = enriched.highlights.unwrap().join(" ");
        assert!(notes.contains("catalog"));
        assert!(notes.contains("02/11"));
        assert_eq!(format_verified_at(Some("2026-11-02")).as_deref(), Some("02/11"));
        assert_eq!(format_verified_at(Some("2026-11-02T23:00:00-05:00")).as_deref(), Some("03/11"));
        assert_eq!(format_verified_at(Some("bad")), None);
    }

    #[test]
    fn qoder_picker_walk_handles_empty_custom_and_bounds_cycles() {
        let picker = include_str!("../../../../../server/adapters/__fixtures__/qodercli/model-picker.txt");
        let first_model = picker.find(" Model ·").unwrap();
        let second_banner = picker[first_model..].find("██████").unwrap() + first_model;
        let new_group = &picker[first_model..second_banner];
        let last_model = picker.rfind(" Model ·").unwrap();
        let default_group = &picker[last_model..];
        let custom_group = " Model ·  Default (4)   New (11)   Custom (0)\n ❯ [+] Add custom model...\n  No models in this group.\n";

        assert!(is_qoder_usage_screen(picker));
        assert!(is_qoder_picker_screen(picker));
        assert!(!is_qoder_picker_screen("  Plan Credits Used : 300/300\n  Add-on Credits Used : 245/800\n"));
        assert!(!is_qoder_usage_screen(" Model ·  Default (4)\n"));
        assert!(!is_qoder_picker_screen(custom_group));

        let mut walk = QoderPickerWalk::new();
        assert_eq!(
            walk.observe(custom_group),
            QoderGroupSight { kind: QoderGroupKind::Empty, record: false, stop: false }
        );
        assert!(walk.screens().is_empty());

        let drive = |seq: &[&str]| {
            let i = std::cell::Cell::new(0usize);
            collect_qoder_picker_screens(
                || seq[i.get().min(seq.len() - 1)].to_string(),
                || { i.set(i.get() + 1); },
            )
        };
        assert_eq!(drive(&[new_group, custom_group, default_group]), vec![new_group, default_group]);
        assert_eq!(drive(&[custom_group, default_group, new_group]), vec![default_group, new_group]);

        let mut reads = 0usize;
        let never = collect_qoder_picker_screens(
            || { reads += 1; format!("Type your message {reads}\n") },
            || {},
        );
        assert!(never.is_empty());
        assert!(reads <= 6 * 4 + 1);

        let mut cyc = 0usize;
        let cycle = [new_group, custom_group, default_group];
        let deduped = collect_qoder_picker_screens(
            || { let v = cycle[cyc % cycle.len()]; cyc += 1; v.to_string() },
            || {},
        );
        assert_eq!(deduped, vec![new_group, default_group]);
        assert!(cyc <= 6 * 4 + 1);
    }

    #[test]
    fn qoder_terminal_status_walks_conpty_and_cleans_up_on_timeout() {
        let tmp = TempDir::new("qoder-pty");
        let paths = CorePaths::from_dir(tmp.0.clone()).unwrap();

        // Missing binary returns non-ok cleanly.
        let missing = qoder_terminal_status("", &paths);
        assert!(!missing.ok);

        // Real headless ConPTY run using node.exe if available: exercises /usage -> Esc -> /model -> Tab walk!
        if let Some(node) = crate::win_pty::find_node_binary() {
            let script_path = tmp.0.join("fake-qoder.mjs");
            let script = r#"
let buf = '';
const drawNew = () => {
  process.stdout.write('\x1b[2J\x1b[H Model ·  Default (1)   New (1)   Custom (0)\r\n');
  process.stdout.write('  Sonus  ■■■□□ High  ▦ 200K  8.00x Credit\r\n');
};
const drawDefault = () => {
  process.stdout.write('\x1b[2J\x1b[H Model ·  Default (1)   New (1)   Custom (0)\r\n');
  process.stdout.write('  ❯ Auto  ▦ 200K  0.50x Credit\r\n');
};
const drawCustom = () => {
  process.stdout.write('\x1b[2J\x1b[H Model ·  Default (1)   New (1)   Custom (0)\r\n');
  process.stdout.write('  No models in this group.\r\n');
};
let group = 0;
if (process.stdin.isTTY) process.stdin.setRawMode(true);
process.stdout.write('Type your message\r\n');
process.stdin.setEncoding('utf8');
process.stdin.on('data', (d) => {
  buf += d;
  if (buf.includes('/usage\r')) {
    buf = buf.replace('/usage\r', '');
    process.stdout.write('Qoder Plan : Pro Trial\r\nPlan Credits Used : 100/300\r\nAdd-on Credits Used : 50/800\r\n');
  }
  if (buf.includes('/model\r')) {
    buf = buf.replace('/model\r', '');
    group = 0;
    drawNew();
  }
  while (buf.includes('\t')) {
    buf = buf.replace('\t', '');
    group = (group + 1) % 3;
    if (group === 1) drawCustom();
    else if (group === 2) drawDefault();
    else drawNew();
  }
});
setInterval(() => {}, 1000);
"#;
            fs::write(&script_path, script).unwrap();
            let result = qoder_terminal_status_with(
                &node.to_string_lossy(),
                &[script_path.to_string_lossy().into_owned()],
                &paths,
                Duration::from_secs(12),
            );
            assert!(result.ok, "stderr={}", result.stderr);
            assert!(paths.data_dir.join("status-workspaces").join("qodercli").is_dir());
            let raw_stdout = result.stdout.clone();
            let parsed = parse_cli_status("qodercli", &[result], redact_test);
            assert_eq!(parsed.credits.remaining, Some(950.0));
            let models = parsed.models.unwrap();
            assert!(models.iter().any(|m| m.id == "Sonus" && m.multiplier == Some(8.0)), "stdout:\n{raw_stdout}");
            assert!(models.iter().any(|m| m.id == "Auto" && m.multiplier == Some(0.5)), "stdout:\n{raw_stdout}");

            // Verify strict timeout terminates quickly without hanging.
            let hang_path = tmp.0.join("hang.mjs");
            fs::write(&hang_path, "setInterval(() => {}, 1000);").unwrap();
            let started = Instant::now();
            let timed = qoder_terminal_status_with(
                &node.to_string_lossy(),
                &[hang_path.to_string_lossy().into_owned()],
                &paths,
                Duration::from_millis(350),
            );
            assert!(!timed.ok);
            assert!(started.elapsed() < Duration::from_secs(3));
        }
    }

    // -- AGY -----------------------------------------------------------------

    #[test]
    fn agy_parses_tsv_print_tui_zero_credits_and_models() {
        let usage = include_str!("../../../../../server/adapters/__fixtures__/agy/print-usage-1.5.8.txt");
        let credits = include_str!("../../../../../server/adapters/__fixtures__/agy/print-credits-1.5.8.txt");
        let parsed = parse_cli_status(
            "agy",
            &[probe("agy -p /usage", usage), probe("agy -p /credits", credits)],
            redact_test,
        );
        let windows = parsed.quota_windows.as_ref().unwrap();
        assert_eq!(windows.len(), 5);
        assert_eq!(windows[0].group, "GEMINI MODELS");
        assert_eq!(windows[0].window, "week");
        assert_eq!(windows[0].remaining_pct, Some(62.0));
        assert_eq!(windows[4].group, "GEMINI 4 ARGON");
        assert_eq!(windows[4].remaining_pct, Some(7.0));
        assert_eq!(parsed.credits.remaining, Some(0.0));

        let tui = include_str!("../../../../../server/adapters/__fixtures__/agy/dashboard-status.txt");
        let tui_parsed = parse_cli_status("agy", &[probe("agy.exe → /usage", tui)], redact_test);
        assert_eq!(tui_parsed.quota_windows.as_ref().unwrap().len(), 5);
        assert_eq!(tui_parsed.plan.as_ref().unwrap().name, "Google AI Pro");
        assert_eq!(tui_parsed.plan.as_ref().unwrap().tier, "pro");
        assert_eq!(tui_parsed.quota.remaining, Some(6.16));
        assert_eq!(tui_parsed.credits.remaining, None);

        let prose_only = parse_cli_status(
            "agy",
            &[probe("agy.exe → /usage", "GEMINI 4 ARGON\nFor paid Pro plans, Argon quota is separate.\nWeekly Limit Remaining\nUnavailable")],
            redact_test,
        );
        assert_eq!(prose_only.plan.as_ref().unwrap().tier, "unknown");
        assert!(prose_only.quota_windows.as_ref().unwrap().is_empty());

        let models_txt = include_str!("../../../../../server/adapters/__fixtures__/agy/models.txt");
        let enriched = enrich_agy_with(&[], redact_test, |args, _| {
            assert_eq!(args, ["models"]);
            probe("agy models", models_txt)
        });
        assert_eq!(enriched.models.as_ref().unwrap().len(), 13);
        assert_eq!(enriched.models.as_ref().unwrap()[0].id, "gemini-4-argon-medium");
        assert!(enriched.models.as_ref().unwrap().iter().all(|m| m.multiplier.is_none()));

        let auth_fail = enrich_agy_with(
            &[CommandProbeResult {
                command: "agy -p /usage".into(),
                kind: "status".into(),
                ok: false,
                exit_code: None,
                stdout: String::new(),
                stderr: AGY_AUTH_REQUIRED.into(),
            }],
            redact_test,
            |_, _| panic!("must not spawn agy models on auth failure"),
        );
        assert!(auth_fail.models.as_ref().unwrap().is_empty());
        assert!(auth_fail.highlights.as_ref().unwrap()[0].contains("đăng nhập"));
    }

    // -- OpenCode & Key Pools ------------------------------------------------

    fn serve_once(status: &str, body: Vec<u8>, delay: Option<Duration>) -> (u16, Arc<Mutex<Vec<String>>>, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_clone = Arc::clone(&seen);
        let status = status.to_string();
        let handle = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req_buf = [0u8; 2048];
                let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
                let n = stream.read(&mut req_buf).unwrap_or(0);
                let first_line = String::from_utf8_lossy(&req_buf[..n])
                    .lines()
                    .next()
                    .unwrap_or("")
                    .to_string();
                seen_clone.lock().unwrap().push(first_line);
                if let Some(d) = delay {
                    std::thread::sleep(d);
                    return;
                }
                let header = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(&body);
                let _ = stream.flush();
            }
        });
        (port, seen, handle)
    }

    #[test]
    fn opencode_parses_stats_auth_models_and_probes_loopback_key_pools() {
        let parsed = parse_cli_status(
            "opencode",
            &[
                probe("opencode auth list", "anthropic  stored\ntokenharbor  environment\n"),
                probe(
                    "opencode stats --json --days 0",
                    r#"{"sessions":3,"tokens":{"input":1250,"output":450},"cost":0.12,"models":[{"model":{"providerID":"tokenharbor","id":"deepseek-v4.1-flash-1017"}}]}"#,
                ),
            ],
            redact_test,
        );
        assert_eq!(parsed.account.as_ref().unwrap().label.as_deref(), Some("2 kết nối đã cấu hình"));
        assert!(parsed.details.iter().any(|d| d.label == "CLI hôm nay · phiên" && d.value == "3"));
        assert!(parsed.details.iter().any(|d| d.label == "CLI hôm nay · token vào / ra" && d.value == "1.250 / 450"));

        // Loopback checks & key masking
        assert_eq!(mask_key_name("TOKENHARBOR_API_KEY_2"), "...EY_2");
        assert_eq!(mask_key_name("ab"), "...ab");
        for host in ["127.0.0.1", "127.1.2.3", "localhost", "::1", "[::1]"] {
            assert!(is_loopback_host(host), "{host}");
        }
        for host in ["192.168.1.5", "10.0.0.5", "203.0.113.9", "pool.example.com", "127.0.0.1.example.com"] {
            assert!(!is_loopback_host(host), "{host}");
        }

        // Read key-pool.json and opencode.json without leaking credentials
        let tmp = TempDir::new("opencode");
        let kp_path = tmp.0.join("key-pool.json");
        let harbor_fixture = include_bytes!("../../../../../test/fixtures/harbor-stats.json").to_vec();
        let (port, seen, server) = serve_once("200 OK", harbor_fixture, None);

        fs::write(
            &kp_path,
            serde_json::json!({
                "pools": [{
                    "name": "harbor",
                    "port": port,
                    "host": "127.0.0.1",
                    "outputLimit": 385000,
                    "requestLimit": 0,
                    "windowDays": 7,
                    "keys": ["sk-test-DO-NOT-LEAK-1"]
                }]
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            tmp.0.join("opencode.json"),
            serde_json::json!({
                "model": "harbor-pool/deepseek-v4.1-flash:free",
                "provider": {
                    "tokenharbor": {
                        "models": {
                            "deepseek-v4.1-flash-1017": { "name": "DeepSeek V4.1 Flash 1017", "limit": { "context": 1000000 } }
                        }
                    },
                    "9router": {
                        "models": { "ag/gemini-3.8-flash": { "name": "Gemini 3.8 Flash", "limit": { "context": 1000000 } } }
                    }
                }
            })
            .to_string(),
        )
        .unwrap();

        let defs = read_key_pool_definitions(&kp_path);
        assert_eq!(defs.len(), 1);
        assert_eq!(defs[0].port, port);

        let mut cfg = FleetConfig::default();
        cfg.dashboard.opencode.key_pool_config = Some(kp_path.to_string_lossy().into_owned());
        cfg.agents.get_mut("opencode").unwrap().extra_args =
            vec!["--model".into(), "tokenharbor/deepseek-v4.1-flash-1017".into()];

        let listing = "tokenharbor/deepseek-v4.1-flash:free\ntokenharbor/deepseek-v4.1-flash-1017\nharbor-pool/deepseek-v4.1-flash:free\n9router/ag/gemini-3.8-flash\nopencode/deepseek-v4.1-flash-free\n";
        let enriched = enrich_opencode_with(&cfg, |_, _| probe("opencode models", listing), probe_key_pool);
        server.join().unwrap();

        assert_eq!(seen.lock().unwrap()[0], "GET /stats HTTP/1.1");
        assert_eq!(enriched.plan.as_ref().unwrap().tier, "byok");
        assert_eq!(
            enriched.current_model.as_ref().unwrap(),
            &CurrentModel {
                id: "tokenharbor/deepseek-v4.1-flash-1017".into(),
                label: "tokenharbor/deepseek-v4.1-flash-1017".into(),
                effort: Some(None),
            }
        );
        let models = enriched.models.as_ref().unwrap();
        assert_eq!(models.len(), 4);
        assert!(!models.iter().any(|m| m.provider.as_deref() == Some("9router")));
        let flash = models.iter().find(|m| m.id == "tokenharbor/deepseek-v4.1-flash-1017").unwrap();
        assert_eq!(flash.label, "DeepSeek V4.1 Flash 1017");
        assert_eq!(flash.context_tokens, Some(1_000_000));

        let pools = enriched.key_pools.as_ref().unwrap();
        assert_eq!(pools.len(), 1);
        assert_eq!(pools[0].total, 5);
        assert_eq!(pools[0].ok, 4);
        assert_eq!(pools[0].exhausted, 1);
        assert!((pools[0].remaining_pct.unwrap() - 67.2).abs() < 1e-5);
        assert_eq!(pools[0].limit_label, "Hạn 385K output / key / 7 ngày");
        assert_eq!(pools[0].reset_at, Some(Some("2026-11-08T15:51:17.344Z".into())));
        assert_eq!(pools[0].keys[0], KeyPoolKey { label: "...LPHA".into(), status: "ok".into(), pct: Some(88.1) });
        assert_eq!(pools[0].keys[1], KeyPoolKey { label: "...RAVO".into(), status: "out".into(), pct: Some(0.0) });

        let dump = format!("{enriched:?}");
        assert!(!dump.contains("DO-NOT-LEAK"));
        assert!(!dump.contains("HARBOR_STATS_KEY_ALPHA"));

        // Non-loopback host is rejected without network call
        let remote = KeyPoolDefinition {
            name: "remote".into(),
            port,
            host: "203.0.113.9".into(),
            output_limit: 385_000.0,
            request_limit: 0.0,
            window_days: 7.0,
        };
        let blocked = probe_key_pool(&remote);
        assert_eq!(blocked.remaining_pct, None);
        assert!(blocked.limit_label.contains(POOL_HOST_REASON));

        // Invalid JSON -> POOL_INVALID_REASON
        let (bad_port, _, bad_srv) = serve_once("200 OK", b"{\"pools\":".to_vec(), None);
        let bad_pool = probe_key_pool(&KeyPoolDefinition {
            name: "bad".into(),
            port: bad_port,
            host: "127.0.0.1".into(),
            output_limit: 1000.0,
            request_limit: 0.0,
            window_days: 7.0,
        });
        bad_srv.join().unwrap();
        assert_eq!(bad_pool.remaining_pct, None);
        assert!(bad_pool.limit_label.contains(POOL_INVALID_REASON));

        // Oversized payload (> 256 KiB) -> POOL_INVALID_REASON
        let (big_port, _, big_srv) = serve_once("200 OK", vec![b' '; MAX_STATS_BYTES + 64], None);
        let big_pool = probe_key_pool(&KeyPoolDefinition {
            name: "big".into(),
            port: big_port,
            host: "127.0.0.1".into(),
            output_limit: 0.0,
            request_limit: 200.0,
            window_days: 1.0,
        });
        big_srv.join().unwrap();
        assert_eq!(big_pool.remaining_pct, None);
        assert!(big_pool.limit_label.contains(POOL_INVALID_REASON));

        // Silent server -> timeout -> POOL_DOWN_REASON
        let (slow_port, _, slow_srv) = serve_once("200 OK", Vec::new(), Some(Duration::from_millis(400)));
        let slow_pool = probe_key_pool_with_timeout(
            &KeyPoolDefinition {
                name: "slow".into(),
                port: slow_port,
                host: "127.0.0.1".into(),
                output_limit: 0.0,
                request_limit: 200.0,
                window_days: 1.0,
            },
            60,
        );
        slow_srv.join().unwrap();
        assert_eq!(slow_pool.remaining_pct, None);
        assert!(slow_pool.limit_label.contains(POOL_DOWN_REASON));
    }

    // -- DSH -----------------------------------------------------------------

    #[test]
    fn dsh_keeps_version_only_status_and_reads_optional_profile_default() {
        let parsed = parse_cli_status(
            "dsh",
            &[CommandProbeResult {
                command: "dsh -V".into(),
                kind: "version".into(),
                ok: true,
                exit_code: Some(0),
                stdout: "0.2.2-rc.2".into(),
                stderr: String::new(),
            }],
            redact_test,
        );
        assert!(parsed.account.is_none());
        assert_eq!(parsed.quota.remaining, None);
        assert_eq!(parsed.credits.remaining, None);
        assert!(parsed.details.is_empty());

        let tmp = TempDir::new("dsh");
        assert_eq!(enrich_dsh_from_dir(Some(&tmp.0)), DashboardEnrichment::default());

        let headless_dir = tmp.0.join("profiles").join("headless");
        fs::create_dir_all(&headless_dir).unwrap();
        fs::write(
            headless_dir.join("cordis.patch.yml"),
            "- id: agent-default-model\n  provider: tokenharbor\n  model: deepseek-v4.1-flash-1017\n- id: other\n  model: wrong\n",
        )
        .unwrap();
        let enriched = enrich_dsh_from_dir(Some(&tmp.0));
        assert_eq!(
            enriched.current_model,
            Some(CurrentModel {
                id: "tokenharbor/deepseek-v4.1-flash-1017".into(),
                label: "tokenharbor/deepseek-v4.1-flash-1017".into(),
                effort: None,
            })
        );
    }
}
