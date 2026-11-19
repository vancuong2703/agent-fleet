//! Leader review and benchmark command handlers (`review`, `reviews`, `bench add|import|list`).

use std::fs;

use anyhow::{Context, Result, bail};
use reqwest::Method;
use serde_json::{Map, Value, json};

use crate::client::{
    DEFAULT_SERVER_START_TIMEOUT_MS, api_request, ensure_server, output_value, resolve_paths,
};
use crate::format::{
    encode_uri_component, format_bench_line, format_review_line, json_number_from_f64,
    resolve_path,
};

pub(crate) struct ReviewArgs {
    pub(crate) task_id: String,
    pub(crate) verdict: String,
    pub(crate) score: Option<f64>,
    pub(crate) defects: Option<u64>,
    pub(crate) category: Option<String>,
    pub(crate) note: Option<String>,
    pub(crate) run: Option<String>,
}

pub(crate) struct BenchAddArgs {
    pub(crate) model: String,
    pub(crate) benchmark: String,
    pub(crate) score: f64,
    pub(crate) source: String,
    pub(crate) scale: Option<String>,
    pub(crate) url: Option<String>,
    pub(crate) at: Option<u64>,
    pub(crate) evaluator: Option<String>,
    pub(crate) task: Option<String>,
    pub(crate) note: Option<String>,
    pub(crate) agent: Option<String>,
    pub(crate) provider: Option<String>,
}

pub(crate) fn submit_review(args: ReviewArgs, json_mode: bool) -> Result<i32> {
    let paths = resolve_paths()?;
    let base_url = ensure_server(&paths, DEFAULT_SERVER_START_TIMEOUT_MS)?;
    let mut body = Map::new();
    if let Some(s) = args.score {
        body.insert("score".into(), Value::Number(json_number_from_f64(s)?));
    }
    if let Some(d) = args.defects {
        body.insert("defects".into(), json!(d));
    }
    body.insert("verdict".into(), json!(args.verdict));
    if let Some(c) = args.category {
        body.insert("category".into(), json!(c));
    }
    if let Some(n) = args.note {
        body.insert("note".into(), json!(n));
    }
    if let Some(r) = args.run {
        body.insert("runId".into(), json!(r));
    }
    let route = format!("/api/tasks/{}/review", encode_uri_component(&args.task_id));
    let val = Value::Object(body);
    let raw = api_request(&paths, &base_url, Method::POST, &route, Some(&val), None)?;
    output_value(json_mode, &raw, || {
        println!("{}", format_review_line(&raw));
        Ok(())
    })?;
    Ok(0)
}

pub(crate) fn list_reviews(model: Option<String>, json_mode: bool) -> Result<i32> {
    let paths = resolve_paths()?;
    let base_url = ensure_server(&paths, DEFAULT_SERVER_START_TIMEOUT_MS)?;
    let route = match model {
        Some(m) => format!("/api/reviews?model={}", encode_uri_component(&m)),
        None => "/api/reviews".to_string(),
    };
    let raw = api_request(&paths, &base_url, Method::GET, &route, None, None)?;
    output_value(json_mode, &raw, || {
        if let Some(items) = raw.as_array() {
            for item in items {
                println!("{}", format_review_line(item));
            }
        }
        Ok(())
    })?;
    Ok(0)
}

pub(crate) fn bench_add(args: BenchAddArgs, json_mode: bool) -> Result<i32> {
    let paths = resolve_paths()?;
    let base_url = ensure_server(&paths, DEFAULT_SERVER_START_TIMEOUT_MS)?;
    let mut body = Map::new();
    body.insert("model".into(), json!(args.model));
    body.insert("benchmark".into(), json!(args.benchmark));
    body.insert("score".into(), Value::Number(json_number_from_f64(args.score)?));
    body.insert("source".into(), json!(args.source));
    if let Some(s) = args.scale {
        body.insert("scale".into(), json!(s));
    }
    if let Some(u) = args.url {
        body.insert("url".into(), json!(u));
    }
    if let Some(ms) = args.at {
        body.insert("measuredAt".into(), json!(ms));
    }
    if let Some(ev) = args.evaluator {
        body.insert("evaluator".into(), json!(ev));
    }
    if let Some(t) = args.task {
        body.insert("taskId".into(), json!(t));
    }
    if let Some(n) = args.note {
        body.insert("note".into(), json!(n));
    }
    if let Some(a) = args.agent {
        body.insert("agent".into(), json!(a));
    }
    if let Some(p) = args.provider {
        body.insert("provider".into(), json!(p));
    }
    let val = Value::Object(body);
    let raw = api_request(&paths, &base_url, Method::POST, "/api/bench-scores", Some(&val), None)?;
    output_value(json_mode, &raw, || {
        println!("{}", format_bench_line(&raw));
        Ok(())
    })?;
    Ok(0)
}

pub(crate) fn bench_import(file: String, json_mode: bool) -> Result<i32> {
    let resolved = resolve_path(&file);
    let content = fs::read_to_string(&resolved)
        .with_context(|| format!("Failed to read benchmark file {}", resolved.display()))?;
    let parsed: Value = serde_json::from_str(&content)
        .with_context(|| format!("Invalid JSON in {}", resolved.display()))?;
    if !parsed.is_array() {
        bail!("Benchmark import must contain a JSON array.");
    }
    let paths = resolve_paths()?;
    let base_url = ensure_server(&paths, DEFAULT_SERVER_START_TIMEOUT_MS)?;
    let raw = api_request(
        &paths,
        &base_url,
        Method::POST,
        "/api/bench-scores/import",
        Some(&parsed),
        None,
    )?;
    output_value(json_mode, &raw, || {
        if let Some(items) = raw.as_array() {
            println!("Imported {} benchmark scores.", items.len());
            for item in items {
                println!("{}", format_bench_line(item));
            }
        }
        Ok(())
    })?;
    Ok(0)
}

pub(crate) fn bench_list(model: Option<String>, json_mode: bool) -> Result<i32> {
    let paths = resolve_paths()?;
    let base_url = ensure_server(&paths, DEFAULT_SERVER_START_TIMEOUT_MS)?;
    let route = match model {
        Some(m) => format!("/api/bench-scores?model={}", encode_uri_component(&m)),
        None => "/api/bench-scores".to_string(),
    };
    let raw = api_request(&paths, &base_url, Method::GET, &route, None, None)?;
    output_value(json_mode, &raw, || {
        if let Some(items) = raw.as_array() {
            for item in items {
                println!("{}", format_bench_line(item));
            }
        }
        Ok(())
    })?;
    Ok(0)
}
