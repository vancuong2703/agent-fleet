//! Plan and task job lifecycle command handlers (`plan`, `run`, `wait`, `result`, `log`, `diff`, `retry`, `continue`, `stop`, `discard`, `merge`, `list`).

use std::fs;
use std::io::{self, Write};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use reqwest::Method;
use serde_json::{Map, Value, json};

use agent_fleet_core::protocol::{DiffFile, MergeResult, Plan, Run, Task, TaskResult};

use crate::client::{
    DEFAULT_SERVER_START_TIMEOUT_MS, api_request, ensure_server, output_value, print_json,
    resolve_paths,
};
use crate::format::{
    encode_uri_component, format_result, json_number_from_f64, parse_duration_minutes,
    print_events, print_files, resolve_path, successful_result, task_line,
};

pub(crate) struct RunArgs {
    pub(crate) plan: String,
    pub(crate) agent: String,
    pub(crate) title: String,
    pub(crate) brief: Option<String>,
    pub(crate) brief_text: Option<String>,
    pub(crate) check: Option<String>,
    pub(crate) model: Option<String>,
    pub(crate) thinking: Option<String>,
    pub(crate) command_policy: Option<String>,
    pub(crate) allow_command: Vec<String>,
    pub(crate) deps: Option<String>,
    pub(crate) timeout: Option<String>,
    pub(crate) allow_read: Vec<String>,
    pub(crate) retry_on_quota: bool,
}

pub(crate) struct RetryArgs {
    pub(crate) id: String,
    pub(crate) is_continue: bool,
    pub(crate) agent: Option<String>,
    pub(crate) note: String,
    pub(crate) model: Option<String>,
    pub(crate) thinking: Option<String>,
    pub(crate) command_policy: Option<String>,
    pub(crate) allow_command: Vec<String>,
    pub(crate) no_session: bool,
    pub(crate) timeout: Option<String>,
    pub(crate) allow_read: Vec<String>,
    pub(crate) retry_on_quota: bool,
}

fn parse_optional_timeout_min(timeout: Option<&str>) -> std::result::Result<Option<f64>, i32> {
    let Some(raw_timeout) = timeout else {
        return Ok(None);
    };
    match parse_duration_minutes(raw_timeout) {
        Some(m) if m > 0.0 => Ok(Some(m)),
        _ => {
            eprintln!(
                "Invalid duration: {raw_timeout}. Use a duration such as 30m, 90s, 2h, or minutes."
            );
            Err(1)
        }
    }
}

fn insert_thinking(body: &mut Map<String, Value>, thinking: Option<String>) {
    if let Some(thinking) = thinking {
        if thinking == "default" {
            body.insert("reasoningEffort".into(), Value::Null);
        } else {
            body.insert("reasoningEffort".into(), json!(thinking));
        }
    }
}

pub(crate) fn plan_create(
    name: String,
    repo: String,
    base: Option<String>,
    deps: Option<String>,
    json_mode: bool,
) -> Result<i32> {
    let paths = resolve_paths()?;
    let base_url = ensure_server(&paths, DEFAULT_SERVER_START_TIMEOUT_MS)?;
    let mut body = Map::new();
    body.insert("name".into(), json!(name));
    body.insert(
        "repoPath".into(),
        json!(resolve_path(&repo).to_string_lossy().into_owned()),
    );
    if let Some(base) = base {
        body.insert("baseBranch".into(), json!(base));
    }
    if let Some(deps) = deps {
        body.insert("depsMode".into(), json!(deps));
    }
    let val = Value::Object(body);
    let created = api_request(&paths, &base_url, Method::POST, "/api/plans", Some(&val), None)?;
    let plan: Plan = serde_json::from_value(created.clone())?;
    output_value(json_mode, &created, || {
        println!("{}", plan.id);
        Ok(())
    })?;
    Ok(0)
}

pub(crate) fn plan_list(json_mode: bool) -> Result<i32> {
    let paths = resolve_paths()?;
    let base_url = ensure_server(&paths, DEFAULT_SERVER_START_TIMEOUT_MS)?;
    let raw = api_request(&paths, &base_url, Method::GET, "/api/plans", None, None)?;
    let plans: Vec<Plan> = serde_json::from_value(raw.clone())?;
    output_value(json_mode, &raw, || {
        for p in &plans {
            println!("{}  {}  {}  {}", p.id, p.name, p.repo_path, p.base_branch);
        }
        Ok(())
    })?;
    Ok(0)
}

pub(crate) fn run(args: RunArgs, json_mode: bool) -> Result<i32> {
    let brief_content = match (args.brief, args.brief_text) {
        (None, Some(text)) => text,
        (Some(file), None) => {
            let resolved = resolve_path(&file);
            fs::read_to_string(&resolved)
                .with_context(|| format!("Failed to read brief file {}", resolved.display()))?
        }
        _ => bail!("Provide --brief <file> or --brief-text <text>"),
    };
    let timeout_min = match parse_optional_timeout_min(args.timeout.as_deref()) {
        Ok(val) => val,
        Err(code) => return Ok(code),
    };

    let paths = resolve_paths()?;
    let base_url = ensure_server(&paths, DEFAULT_SERVER_START_TIMEOUT_MS)?;
    let mut body = Map::new();
    body.insert("planId".into(), json!(args.plan));
    body.insert("agent".into(), json!(args.agent));
    body.insert("title".into(), json!(args.title));
    body.insert("brief".into(), json!(brief_content));
    if let Some(check) = args.check {
        body.insert("checkCmd".into(), json!(check));
    }
    if let Some(model) = args.model {
        body.insert("model".into(), json!(model));
    }
    insert_thinking(&mut body, args.thinking);
    if let Some(cp) = args.command_policy {
        body.insert("commandPolicy".into(), json!(cp));
    }
    if !args.allow_command.is_empty() {
        body.insert("allowedCommands".into(), json!(args.allow_command));
    }
    if let Some(deps) = args.deps {
        body.insert("depsMode".into(), json!(deps));
    }
    if let Some(tm) = timeout_min {
        body.insert("timeoutMin".into(), Value::Number(json_number_from_f64(tm)?));
    }
    if !args.allow_read.is_empty() {
        body.insert("allowedReadDirs".into(), json!(args.allow_read));
    }
    if args.retry_on_quota {
        body.insert("retryOnQuota".into(), json!(true));
    }
    let val = Value::Object(body);
    let raw = api_request(&paths, &base_url, Method::POST, "/api/tasks", Some(&val), None)?;
    let task: Task = serde_json::from_value(raw.clone())?;
    output_value(json_mode, &raw, || {
        println!("{}", task.id);
        Ok(())
    })?;
    Ok(0)
}

pub(crate) fn wait(
    ids: Vec<String>,
    timeout_ms: u64,
    any: bool,
    json_mode: bool,
) -> Result<i32> {
    let paths = resolve_paths()?;
    let base_url = ensure_server(&paths, DEFAULT_SERVER_START_TIMEOUT_MS)?;
    let mut body = Map::new();
    body.insert("ids".into(), json!(ids));
    body.insert("timeoutMs".into(), json!(timeout_ms));
    if any {
        body.insert("any".into(), json!(true));
    }
    let val = Value::Object(body);
    // Wait can legitimately run for hours: no HTTP timeout.
    let raw = api_request(&paths, &base_url, Method::POST, "/api/wait", Some(&val), None)?;
    let results: Vec<TaskResult> = serde_json::from_value(raw.clone())?;
    output_value(json_mode, &raw, || {
        for r in &results {
            println!("{}", format_result(r));
        }
        Ok(())
    })?;
    if results.iter().any(|r| !successful_result(r)) {
        Ok(1)
    } else {
        Ok(0)
    }
}

pub(crate) fn result(id: String, json_mode: bool) -> Result<i32> {
    let paths = resolve_paths()?;
    let base_url = ensure_server(&paths, DEFAULT_SERVER_START_TIMEOUT_MS)?;
    let route = format!("/api/tasks/{}", encode_uri_component(&id));
    let raw = api_request(&paths, &base_url, Method::GET, &route, None, None)?;
    let task_res: TaskResult = serde_json::from_value(raw.clone())?;
    output_value(json_mode, &raw, || {
        println!("{}", format_result(&task_res));
        Ok(())
    })?;
    Ok(0)
}

pub(crate) fn log(id: String, tail: u64, follow: bool, json_mode: bool) -> Result<i32> {
    let paths = resolve_paths()?;
    let base_url = ensure_server(&paths, DEFAULT_SERVER_START_TIMEOUT_MS)?;
    let runs_route = format!("/api/tasks/{}/runs", encode_uri_component(&id));
    let runs_val = api_request(&paths, &base_url, Method::GET, &runs_route, None, None)?;
    let runs: Vec<Run> = serde_json::from_value(runs_val)?;
    let Some(mut run) = runs.into_iter().last() else {
        output_value(json_mode, &json!([]), || Ok(()))?;
        return Ok(0);
    };
    let run_id = run.id.clone();
    let route = format!("/api/runs/{}/events", encode_uri_component(&run_id));
    // tail=0 must still establish the cursor so follow never replays older events.
    let initial_val = api_request(
        &paths,
        &base_url,
        Method::GET,
        &format!("{route}?tail={}", tail.max(1)),
        None,
        None,
    )?;
    let initial = initial_val
        .as_array()
        .ok_or_else(|| anyhow!("Invalid events response"))?;
    let mut after_seq = initial
        .last()
        .and_then(|item| item["seq"].as_u64())
        .unwrap_or(0);
    let events_slice: Vec<Value> = if tail == 0 {
        Vec::new()
    } else {
        let keep = tail as usize;
        let start = initial.len().saturating_sub(keep);
        initial[start..].to_vec()
    };
    let slice_val = Value::Array(events_slice.clone());
    output_value(json_mode, &slice_val, || {
        print_events(&events_slice);
        Ok(())
    })?;

    while follow && (run.status == "queued" || run.status == "running") {
        std::thread::sleep(Duration::from_millis(200));
        let runs_val = api_request(&paths, &base_url, Method::GET, &runs_route, None, None)?;
        let runs: Vec<Run> = serde_json::from_value(runs_val)?;
        let Some(updated) = runs.into_iter().find(|r| r.id == run_id) else {
            break;
        };
        run = updated;
        let next_val = api_request(
            &paths,
            &base_url,
            Method::GET,
            &format!("{route}?afterSeq={after_seq}"),
            None,
            None,
        )?;
        let next = next_val
            .as_array()
            .ok_or_else(|| anyhow!("Invalid events response"))?;
        if !next.is_empty() {
            after_seq = next
                .last()
                .and_then(|item| item["seq"].as_u64())
                .unwrap_or(after_seq);
            output_value(json_mode, &next_val, || {
                print_events(next);
                Ok(())
            })?;
        }
    }
    Ok(0)
}

pub(crate) fn diff(id: String, stat: bool, json_mode: bool) -> Result<i32> {
    let paths = resolve_paths()?;
    let base_url = ensure_server(&paths, DEFAULT_SERVER_START_TIMEOUT_MS)?;
    let route = format!("/api/tasks/{}/diff", encode_uri_component(&id));
    let raw = api_request(&paths, &base_url, Method::GET, &route, None, None)?;
    output_value(json_mode, &raw, || {
        if stat {
            let files: Vec<DiffFile> = serde_json::from_value(raw["files"].clone())?;
            print_files(&files);
        } else {
            let patch = raw["patch"].as_str().unwrap_or("");
            io::stdout().write_all(patch.as_bytes())?;
            let _ = io::stdout().flush();
        }
        Ok(())
    })?;
    Ok(0)
}

pub(crate) fn retry(args: RetryArgs, json_mode: bool) -> Result<i32> {
    let timeout_min = match parse_optional_timeout_min(args.timeout.as_deref()) {
        Ok(val) => val,
        Err(code) => return Ok(code),
    };

    let paths = resolve_paths()?;
    let base_url = ensure_server(&paths, DEFAULT_SERVER_START_TIMEOUT_MS)?;
    let mut body = Map::new();
    if let Some(agent) = args.agent {
        body.insert("agent".into(), json!(agent));
    }
    if let Some(model) = args.model {
        body.insert("model".into(), json!(model));
    }
    insert_thinking(&mut body, args.thinking);
    body.insert("note".into(), json!(args.note));
    if let Some(cp) = args.command_policy {
        body.insert("commandPolicy".into(), json!(cp));
    }
    if !args.allow_command.is_empty() {
        body.insert("allowedCommands".into(), json!(args.allow_command));
    }
    if args.is_continue {
        body.insert("resumeSession".into(), json!(!args.no_session));
    } else if args.no_session {
        body.insert("resumeSession".into(), json!(false));
    }
    if let Some(tm) = timeout_min {
        body.insert("timeoutMin".into(), Value::Number(json_number_from_f64(tm)?));
    }
    if !args.allow_read.is_empty() {
        body.insert("allowedReadDirs".into(), json!(args.allow_read));
    }
    if args.retry_on_quota {
        body.insert("retryOnQuota".into(), json!(true));
    }
    let action = if args.is_continue { "continue" } else { "retry" };
    let route = format!("/api/tasks/{}/{action}", encode_uri_component(&args.id));
    let val = Value::Object(body);
    let raw = api_request(&paths, &base_url, Method::POST, &route, Some(&val), None)?;
    let run: Run = serde_json::from_value(raw.clone())?;
    output_value(json_mode, &raw, || {
        println!(
            "{}  {}  {}  attempt {}  {}",
            args.id, run.status, run.agent, run.attempt, run.id
        );
        Ok(())
    })?;
    Ok(0)
}

pub(crate) fn stop(id: String, json_mode: bool) -> Result<i32> {
    let paths = resolve_paths()?;
    let base_url = ensure_server(&paths, DEFAULT_SERVER_START_TIMEOUT_MS)?;
    let route = format!("/api/tasks/{}/stop", encode_uri_component(&id));
    let empty = json!({});
    let raw = api_request(&paths, &base_url, Method::POST, &route, Some(&empty), None)?;
    output_value(json_mode, &raw, || {
        println!("{id}  interrupted");
        Ok(())
    })?;
    Ok(0)
}

pub(crate) fn discard(id: String, json_mode: bool) -> Result<i32> {
    let paths = resolve_paths()?;
    let base_url = ensure_server(&paths, DEFAULT_SERVER_START_TIMEOUT_MS)?;
    let route = format!("/api/tasks/{}/discard", encode_uri_component(&id));
    let empty = json!({});
    let raw = api_request(&paths, &base_url, Method::POST, &route, Some(&empty), None)?;
    output_value(json_mode, &raw, || {
        println!("{id}  discarded");
        Ok(())
    })?;
    Ok(0)
}

pub(crate) fn merge(
    id: String,
    force: bool,
    allow_dirty_unrelated: bool,
    json_mode: bool,
) -> Result<i32> {
    let paths = resolve_paths()?;
    let base_url = ensure_server(&paths, DEFAULT_SERVER_START_TIMEOUT_MS)?;
    let route = format!("/api/tasks/{}/merge", encode_uri_component(&id));
    let mut body = Map::new();
    if force {
        body.insert("force".into(), json!(true));
    }
    if allow_dirty_unrelated {
        body.insert("allowDirtyUnrelated".into(), json!(true));
    }
    let val = Value::Object(body);
    let raw = api_request(&paths, &base_url, Method::POST, &route, Some(&val), None)?;
    let result: MergeResult = serde_json::from_value(raw.clone())?;
    output_value(json_mode, &raw, || {
        if result.ok {
            println!("{id}  merged");
        } else {
            let reason = result.reason.as_deref().unwrap_or("");
            let mut details = Vec::new();
            if reason == "dirty" {
                if !result.overlapping.is_empty() {
                    details.push(format!("overlapping: {}", result.overlapping.join(", ")));
                }
                if !result.files.is_empty() {
                    details.push(format!("files: {}", result.files.join(", ")));
                }
            } else if !result.files.is_empty() {
                details.push(result.files.join(", "));
            }
            if details.is_empty() {
                println!("{id}  merge refused: {reason}");
            } else {
                println!("{id}  merge refused: {reason}  {}", details.join("  "));
            }
        }
        Ok(())
    })?;
    Ok(if result.ok { 0 } else { 1 })
}

pub(crate) fn list(plan: Option<String>, status: Option<String>, json_mode: bool) -> Result<i32> {
    let paths = resolve_paths()?;
    let base_url = ensure_server(&paths, DEFAULT_SERVER_START_TIMEOUT_MS)?;
    let mut params = Vec::new();
    if let Some(p) = plan {
        params.push(format!("planId={}", encode_uri_component(&p)));
    }
    if let Some(s) = status {
        params.push(format!("status={}", encode_uri_component(&s)));
    }
    let route = if params.is_empty() {
        "/api/tasks".to_string()
    } else {
        format!("/api/tasks?{}", params.join("&"))
    };
    let raw = api_request(&paths, &base_url, Method::GET, &route, None, None)?;
    if json_mode {
        print_json(&raw)?;
        return Ok(0);
    }
    let tasks: Vec<Task> = serde_json::from_value(raw)?;
    let runs_list: Result<Vec<Option<Run>>> = std::thread::scope(|scope| {
        let handles: Vec<_> = tasks
            .iter()
            .map(|t| {
                let task_id = t.id.clone();
                let paths_ref = &paths;
                let base_ref = &base_url;
                scope.spawn(move || -> Result<Option<Run>> {
                    let route = format!("/api/tasks/{}/runs", encode_uri_component(&task_id));
                    let val = api_request(paths_ref, base_ref, Method::GET, &route, None, None)?;
                    let mut runs: Vec<Run> = serde_json::from_value(val)?;
                    Ok(runs.pop())
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| {
                h.join()
                    .map_err(|_| anyhow!("Worker thread panicked while fetching task runs"))?
            })
            .collect()
    });
    for (task, run) in tasks.iter().zip(runs_list?.iter()) {
        println!("{}", task_line(task, run.as_ref()));
    }
    Ok(0)
}
