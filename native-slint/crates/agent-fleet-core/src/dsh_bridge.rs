//! DSH bridge: build the read-only probes and the headless run command for
//! DeepSeek Harness, and decode the JSONL lines the bridge prints.
//!
//! The reference implementation is the shipped JavaScript runtime, not this
//! file: the argv/env contract lives in `server/adapters/dsh.ts` (headless
//! argv), `server/dsh-chat.ts` and `plugins/dsh-chat/src/core.mjs` (entry
//! lookup), `plugins/dsh-chat/src/cli-options.mjs` (the option table) and
//! `plugins/dsh-chat/bin/dsh-chat.mjs` (what the bridge prints). Whenever a
//! comment here cites a line number it is a citation into that runtime.
//!
//! Dependencies are deliberately limited to `std` + `serde_json` (a subset of
//! the `serde`/`serde_json` pair already declared in `native-slint/Cargo.toml`
//! and already used by `protocol.rs`), so the module can move into the Rust core
//! without dragging the Slint preview along.
//!
//! Two argv traps are pinned by tests below because both are silent and
//! expensive:
//!
//! * the bridge reads its operation keyword from `argv[0]`
//!   (`cli-options.mjs:19`), so `--install <dir> models --json` is *not* a
//!   listing — it becomes a chat turn whose prompt is the word `models`, i.e. a
//!   paid model request;
//! * `-V` is a *native runtime* flag forwarded by `bin/dsh.mjs:7`, it is not a
//!   `dsh-chat.mjs` option and `parseArgs` rejects it
//!   (`cli-options.mjs:35` → `Unknown option: -V`).
#![allow(dead_code)] // Wired into `main.rs` by the leader; usable from tests first.

use serde_json::{Map, Value};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Fleet always asks for the workspace-write sandbox (`server/adapters/dsh.ts:231`).
pub const DSH_PERMISSION: &str = "workspace-write";

/// Non-interactive approval policy passed to `dsh run` (`server/adapters/dsh.ts:232`).
pub const DSH_APPROVAL_POLICY: &str = "never";

/// Permission flag appended when `command_policy == Some("auto")`
/// (`server/command-permissions.ts:81–84`).
pub const DSH_FULL_ACCESS_PERMISSION: &str = "danger-full-access";

/// Runtime versions the shipped bridge accepts (`dsh-chat.mjs:72`).
pub const VERIFIED_DSH_RUNTIMES: [&str; 2] = ["0.2.2-rc.1", "0.2.2-rc.2"];

/// The bridge's own runtime handshake budget (`dsh-chat.mjs:97`).
pub const BRIDGE_STARTUP_MS: u64 = 45_000;

/// The bridge's shutdown grace before it kills the runtime (`dsh-chat.mjs:95`).
pub const BRIDGE_SHUTDOWN_MS: u64 = 12_000;

/// Job timeout the bridge applies when `--timeout` is absent (`dsh-chat.mjs:130`).
pub const BRIDGE_DEFAULT_RUN_MS: u64 = 3_600_000;

/// Label used when the headless profile does not name its model
/// (`server/adapters/dsh.ts:16`).
pub const DSH_UNKNOWN_MODEL: &str = "dsh-profile";

/// Fleet's reasoning levels (`shared/reasoning.ts:1`); a subset of these is what
/// DSH adapters advertise, but never more.
pub const REASONING_LEVELS: [&str; 9] = [
    "off", "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
];

/// `CREATE_NO_WINDOW`, the `windowsHide: true` the Node bridge passes everywhere.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Where the desktop installation and the JS frontend live on this machine.
///
/// `electron_exe` is the installed `DeepSeek Harness.exe`; `dsh_chat_entry` is
/// `plugins/dsh-chat/bin/dsh-chat.mjs`. The bridge is started as
/// `<electron_exe>` with `ELECTRON_RUN_AS_NODE=1`, so Rust Core never needs a
/// system `node.exe`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DshInstallSpec {
    pub electron_exe: PathBuf,
    pub dsh_chat_entry: PathBuf,
}

impl DshInstallSpec {
    pub fn new(electron_exe: impl Into<PathBuf>, dsh_chat_entry: impl Into<PathBuf>) -> Self {
        Self { electron_exe: electron_exe.into(), dsh_chat_entry: dsh_chat_entry.into() }
    }

    /// `path.win32.dirname(bin)`, i.e. the value `dsh-chat.mjs --install` expects.
    ///
    /// `None` only for an executable path without a directory component; callers
    /// should treat that as an unresolved spec (`resolve_default_dsh_spec` never
    /// returns one).
    pub fn install_dir(&self) -> Option<&Path> {
        self.electron_exe.parent().filter(|parent| !parent.as_os_str().is_empty())
    }

    /// Native runtime CLI entry inside the installation
    /// (`resources/app.asar/dsh/node_modules/@deepseek-ai/dsh-desktop-host/lib/cli.js`,
    /// `core.mjs:24–25`, `server/adapters/dsh.ts:46–52`).
    pub fn runtime_cli_entry(&self) -> Option<PathBuf> {
        self.install_dir().map(|dir| {
            dir.join("resources")
                .join("app.asar")
                .join("dsh")
                .join("node_modules")
                .join("@deepseek-ai")
                .join("dsh-desktop-host")
                .join("lib")
                .join("cli.js")
        })
    }
}

/// One headless run. Mirrors `dshAdapter.headless` plus the timeout the Rust
/// runner enforces on its side.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DshRunOptions {
    pub cwd: PathBuf,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub resume_session: Option<String>,
    pub command_policy: Option<String>,
    pub brief: String,
    /// Enforced by the caller (kill the process tree); never passed as
    /// `--timeout`, matching `server/adapters/dsh.ts:223–241`.
    pub timeout_ms: u64,
}

impl Default for DshRunOptions {
    fn default() -> Self {
        Self {
            cwd: PathBuf::from("."),
            model: None,
            effort: None,
            resume_session: None,
            command_policy: None,
            brief: String::new(),
            timeout_ms: BRIDGE_DEFAULT_RUN_MS,
        }
    }
}

/// Resolves a writable temp root strictly outside `cwd` (`externalTempDir` in
/// `server/adapters/dsh.ts:26–40`): DSH's Windows sandbox denies spawning shell
/// commands when `TMP`/`TEMP` point inside the workspace (e.g. `.fleet-tmp/tmp`).
pub fn resolve_external_temp_dir(cwd: &Path) -> PathBuf {
    resolve_external_temp_dir_in(
        cwd,
        std::env::var_os("TEMP").as_deref(),
        std::env::var_os("TMP").as_deref(),
        std::env::var_os("TMPDIR").as_deref(),
        Some(std::env::temp_dir()),
        std::env::var_os("LOCALAPPDATA").as_deref(),
    )
}

fn resolve_external_temp_dir_in(
    cwd: &Path,
    env_temp: Option<&OsStr>,
    env_tmp: Option<&OsStr>,
    env_tmpdir: Option<&OsStr>,
    os_temp: Option<PathBuf>,
    local_app_data: Option<&OsStr>,
) -> PathBuf {
    let resolved_cwd = resolve_lexical_path(cwd);
    let mut candidates: Vec<PathBuf> = Vec::new();
    for raw in [env_temp, env_tmp, env_tmpdir].into_iter().flatten() {
        if let Some(trimmed) = trimmed_nonempty_path(raw) {
            candidates.push(trimmed);
        }
    }
    if let Some(temp_dir) = os_temp {
        if !temp_dir.as_os_str().is_empty() {
            candidates.push(temp_dir);
        }
    }
    if let Some(local) = local_app_data.and_then(trimmed_nonempty_path) {
        candidates.push(local.join("Temp"));
    }
    if let Some(parent) = resolved_cwd.parent() {
        candidates.push(parent.join("fleet-dsh-tmp"));
    }

    for candidate in candidates {
        let resolved = resolve_lexical_path(&candidate);
        if !is_inside_or_same(&resolved, &resolved_cwd) {
            return resolved;
        }
    }
    resolve_lexical_path(&std::env::temp_dir())
}

fn trimmed_nonempty_path(raw: &OsStr) -> Option<PathBuf> {
    match raw.to_str() {
        Some(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() { None } else { Some(PathBuf::from(trimmed)) }
        }
        None => (!raw.is_empty()).then(|| PathBuf::from(raw)),
    }
}

fn resolve_lexical_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        normalize_components(path)
    } else {
        let base = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        normalize_components(&base.join(path))
    }
}

fn normalize_components(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut stack: Vec<Component<'_>> = Vec::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(stack.last(), Some(Component::Normal(_))) {
                    stack.pop();
                } else if !stack
                    .iter()
                    .any(|item| matches!(item, Component::RootDir | Component::Prefix(_)))
                {
                    stack.push(component);
                }
            }
            other => stack.push(other),
        }
    }
    if stack.is_empty() { PathBuf::from(".") } else { stack.iter().collect() }
}

fn is_inside_or_same(target: &Path, root: &Path) -> bool {
    let target_parts = normalized_parts(target);
    let root_parts = normalized_parts(root);
    if target_parts.len() < root_parts.len() {
        return false;
    }
    target_parts[..root_parts.len()] == root_parts[..]
}

fn normalized_parts(path: &Path) -> Vec<String> {
    use std::path::{Component, Prefix};
    path.components()
        .map(|component| {
            let raw = match component {
                Component::Prefix(prefix) => match prefix.kind() {
                    Prefix::VerbatimDisk(drive) => format!("{}:", drive as char),
                    Prefix::VerbatimUNC(server, share) => {
                        format!(r"\\{}\{}", server.to_string_lossy(), share.to_string_lossy())
                    }
                    _ => component.as_os_str().to_string_lossy().into_owned(),
                },
                _ => component.as_os_str().to_string_lossy().into_owned(),
            };
            if cfg!(windows) { raw.to_lowercase() } else { raw }
        })
        .collect()
}

/// Resolve the install + frontend pair from environment defaults.
///
/// Install roots follow `resolveLaunch` (`plugins/dsh-chat/src/core.mjs:18–30`):
/// `DSH_CHAT_INSTALL`, then `%USERPROFILE%\AppData\Local\Programs\DeepSeek Harness`,
/// then `%LOCALAPPDATA%\Programs\DeepSeek Harness`; a root counts only when it
/// contains `DeepSeek Harness.exe`.
///
/// The frontend is looked up under `repo_or_app_root` for a source checkout
/// (`plugins/dsh-chat/bin/dsh-chat.mjs`) and for the portable bundle
/// (`resources/plugins/dsh-chat/bin/dsh-chat.mjs`), matching the two candidates in
/// `server/dsh-chat.ts:6–12`.
pub fn resolve_default_dsh_spec(repo_or_app_root: &Path) -> Option<DshInstallSpec> {
    default_install_roots()
        .into_iter()
        .find_map(|root| resolve_spec_in(&root, repo_or_app_root))
}

/// Path-only core of [`resolve_default_dsh_spec`], kept injectable for tests.
fn resolve_spec_in(install_root: &Path, app_root: &Path) -> Option<DshInstallSpec> {
    let electron_exe = install_root.join("DeepSeek Harness.exe");
    if !electron_exe.is_file() {
        return None;
    }
    let entry = [
        app_root.join("plugins").join("dsh-chat").join("bin").join("dsh-chat.mjs"),
        app_root.join("resources").join("plugins").join("dsh-chat").join("bin").join("dsh-chat.mjs"),
    ]
    .into_iter()
    .find(|candidate| candidate.is_file())?;
    Some(DshInstallSpec::new(electron_exe, entry))
}

fn default_install_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(root) = std::env::var_os("DSH_CHAT_INSTALL") {
        roots.push(PathBuf::from(root));
    }
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        roots.push(
            PathBuf::from(profile)
                .join("AppData")
                .join("Local")
                .join("Programs")
                .join("DeepSeek Harness"),
        );
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        roots.push(PathBuf::from(local).join("Programs").join("DeepSeek Harness"));
    }
    roots
}

impl DshInstallSpec {
    /// Electron as Node: the one carrier proven for this installation.
    fn node_command(&self) -> Command {
        let mut command = Command::new(&self.electron_exe);
        command.env("ELECTRON_RUN_AS_NODE", "1");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        command
    }

    fn install_arg(&self) -> &Path {
        self.install_dir().unwrap_or_else(|| Path::new(""))
    }
}

/// Version probe: the native runtime's own `-V`, which is what `dsh -V`
/// forwards (`bin/dsh.mjs:7–14`) and what `dshAdapter.detect` already runs
/// (`server/adapters/dsh.ts:174–176`).
///
/// The argv is `[--expose-internals, <install>\resources\app.asar\...\cli.js, -V]`
/// behind `ELECTRON_RUN_AS_NODE=1`. It does **not** go through `dsh-chat.mjs`:
/// that frontend has no `-V` option and rejects it before doing anything
/// (`cli-options.mjs:35`), so the brief's literal `[entry, --install, dir, -V]`
/// can only ever fail. See `docs/renew/p1-dsh-spike.md` §3.
pub fn build_version_command(spec: &DshInstallSpec) -> Command {
    let mut command = spec.node_command();
    command.arg("--expose-internals");
    if let Some(entry) = spec.runtime_cli_entry() {
        command.arg(entry);
    } else {
        command.arg(OsStr::new(""));
    }
    command.arg("-V");
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    command
}

/// Bridge-level self check: frontend version, runtime version and install path
/// in one read-only call (`dsh-chat.mjs:71`). Safe: `--check` exits before any
/// prompt is resolved or any model is selected.
pub fn build_check_command(spec: &DshInstallSpec) -> Command {
    let mut command = spec.node_command();
    command.arg(&spec.dsh_chat_entry).arg("--install").arg(spec.install_arg());
    command.arg("--check");
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    command
}

/// Model catalog: one JSON object, not JSONL (`plugins/dsh-chat/src/plugin.mjs:61–68`
/// prints `{ items, warning }`).
///
/// The operation keyword must be the first bridge argument: `cli-options.mjs:19`
/// only recognises `models` at `argv[0]`, and anywhere else it becomes a chat
/// prompt. `server/model-list.ts:79` builds the same order.
pub fn build_models_command(spec: &DshInstallSpec) -> Command {
    let mut command = spec.node_command();
    command.arg(&spec.dsh_chat_entry).arg("models").arg("--install").arg(spec.install_arg());
    command.arg("--json");
    // Skip the user's own picker preferences (`core.mjs:129`): a listing must not
    // read or write anything the user owns.
    command.env("DSH_CHAT_FLEET", "1");
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    command
}

/// Headless run, argv-identical to `server/adapters/dsh.ts:228–237`:
///
/// ```text
/// <entry> run --install <dir> --json --permission workspace-write --approval-policy never \
///         --cwd <cwd> [--model <m>] [--effort <e>] [--permission danger-full-access] [--session <id>] -
/// ```
///
/// The brief travels on stdin (the trailing `-`, `cli-options.mjs:26`), so the
/// caller must write it and then **close** stdin: the bridge awaits EOF before
/// running (`resolvePrompt`, `cli-options.mjs:66–77`).
///
/// `--session` is used for resume rather than `--resume`: both map to the same
/// `resume` option, and `--session` is what the shipped adapter sends.
pub fn build_headless_command(
    spec: &DshInstallSpec,
    opts: &DshRunOptions,
) -> Result<Command, String> {
    if opts.cwd.as_os_str().is_empty() {
        return Err("DSH working directory is empty".to_string());
    }
    if opts.brief.trim().is_empty() {
        return Err("DSH brief is empty: the bridge needs a prompt on stdin".to_string());
    }
    if opts.brief.contains('\0') {
        return Err("DSH brief contains a NUL byte".to_string());
    }
    if let Some(model) = opts.model.as_deref() {
        check_model(model)?;
    }
    if let Some(effort) = opts.effort.as_deref() {
        check_effort(effort)?;
    }
    if let Some(policy) = opts.command_policy.as_deref() {
        check_command_policy(policy)?;
    }
    if let Some(session) = opts.resume_session.as_deref() {
        check_session(session)?;
    }

    let temp_dir = resolve_external_temp_dir(&opts.cwd);
    let mut command = spec.node_command();
    command
        .arg(&spec.dsh_chat_entry)
        .arg("run")
        .arg("--install")
        .arg(spec.install_arg())
        .arg("--json")
        .arg("--permission")
        .arg(DSH_PERMISSION)
        .arg("--approval-policy")
        .arg(DSH_APPROVAL_POLICY)
        .arg("--cwd")
        .arg(&opts.cwd);
    if let Some(model) = opts.model.as_deref() {
        command.arg("--model").arg(model);
    }
    if let Some(effort) = opts.effort.as_deref() {
        command.arg("--effort").arg(effort);
    }
    if opts.command_policy.as_deref() == Some("auto") {
        command.arg("--permission").arg(DSH_FULL_ACCESS_PERMISSION);
    }
    if let Some(session) = opts.resume_session.as_deref() {
        command.arg("--session").arg(session);
    }
    command.arg("-");
    command.env("DSH_CHAT_FLEET", "1");
    command.env("TMP", &temp_dir);
    command.env("TEMP", &temp_dir);
    command.env("TMPDIR", &temp_dir);
    command.current_dir(&opts.cwd);
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    Ok(command)
}

/// Reject anything that could be read as a flag or break the option scanner.
///
/// Error strings name the field only; they never echo the value, so a model id or
/// session id used by mistake as a key carrier cannot leak into logs.
fn check_flag_value(field: &str, value: &str) -> Result<(), String> {
    if value.trim().is_empty() {
        return Err(format!("DSH {field} is empty"));
    }
    if value.chars().any(char::is_control) {
        return Err(format!("DSH {field} contains control characters"));
    }
    if value.starts_with('-') {
        return Err(format!("DSH {field} must not start with '-'"));
    }
    if value.chars().any(char::is_whitespace) {
        return Err(format!("DSH {field} must not contain whitespace"));
    }
    Ok(())
}

fn check_model(model: &str) -> Result<(), String> {
    check_flag_value("model", model)?;
    let Some((provider, name)) = model.split_once('/') else {
        return Err("DSH model must use provider/model".to_string());
    };
    if provider.is_empty() || name.is_empty() {
        return Err("DSH model must use provider/model".to_string());
    }
    if model.len() > 200 {
        return Err("DSH model id is longer than 200 bytes".to_string());
    }
    if !model.chars().all(|c| c.is_ascii_alphanumeric() || "._:/#@+-".contains(c)) {
        return Err("DSH model id contains unsupported characters".to_string());
    }
    if !model.chars().next().is_some_and(|c| c.is_ascii_alphanumeric()) {
        return Err("DSH model id must start with a letter or digit".to_string());
    }
    Ok(())
}

fn check_effort(effort: &str) -> Result<(), String> {
    check_flag_value("effort", effort)?;
    if !REASONING_LEVELS.contains(&effort) {
        return Err("DSH effort is not a reasoning level Fleet supports".to_string());
    }
    Ok(())
}

fn check_session(session: &str) -> Result<(), String> {
    check_flag_value("session", session)?;
    if session.len() > 200
        || !session.chars().all(|c| c.is_ascii_alphanumeric() || "._:-".contains(c))
    {
        return Err("DSH session id contains unsupported characters".to_string());
    }
    Ok(())
}

fn check_command_policy(policy: &str) -> Result<(), String> {
    match policy {
        "ask" | "auto" => Ok(()),
        _ => Err("DSH command policy must be 'ask' or 'auto'".to_string()),
    }
}

/// One decoded JSONL line from `dsh-chat run --json`.
#[derive(Clone, Debug, PartialEq)]
pub enum DshEvent {
    Session(String),
    Model { model: String, effort: Option<String> },
    Thinking(String),
    Message(String),
    ToolUse { name: String, input: Value },
    ToolResult { output: String, is_error: bool },
    Usage { input_tokens: u64, cached_tokens: u64, output_tokens: u64, cost_usd: Option<f64> },
    Error { category: String, text: String },
    Unknown(Value),
}

/// Decode one stdout line of `dsh-chat run --json`.
///
/// * `Ok(None)` — blank/whitespace-only line, skip it.
/// * `Ok(Some(_))` — a decoded event; anything the core does not model yet is
///   `DshEvent::Unknown`, never an error (`docs/renew/p0-architecture-contract.md`
///   §2.3: unknown frames must not crash the parser).
/// * `Err(_)` — the line is not a JSON object (truncated line, crash text, console
///   noise). The message carries only a byte count, never the content, because a
///   raw line can quote file contents that contain credentials.
///
/// Stateful rules the caller still owns, kept out of this pure function:
/// * a `final` line repeats the last `text` event, so `Message` must be deduped
///   against the previous message (`server/adapters/dsh.ts:74`, `:156`);
/// * `sessionId` also appears on non-`session` lines; use [`event_session_id`];
/// * usage is reported per step (`step_end`/`status`) and must be summed.
pub fn parse_dsh_event_line(line: &str) -> Result<Option<DshEvent>, String> {
    let trimmed = line.trim_matches(|c: char| c.is_whitespace());
    if trimmed.is_empty() {
        return Ok(None);
    }
    let value: Value = serde_json::from_str(trimmed)
        .map_err(|error| format!("DSH line is not JSON ({} bytes): {error}", trimmed.len()))?;
    let Some(record) = value.as_object() else {
        return Err(format!("DSH line is not a JSON object ({} bytes)", trimmed.len()));
    };
    let kind = record.get("type").and_then(Value::as_str);
    // Each arm answers "does this line mean something to the core yet?"; anything
    // else falls through to `Unknown` with the original JSON intact.
    let parsed = match kind {
        // `{type:'session', sessionId}` — `dsh-chat.mjs:118–120`.
        Some("session") => text_of(record, &["sessionId"]).map(DshEvent::Session),
        // `{type:'model', model, effort?}` — `dsh-chat.mjs:121–126` (Q7 contract).
        Some("model") => text_of(record, &["model"])
            .filter(|model| !model.trim().is_empty())
            .map(|model| DshEvent::Model {
                model,
                effort: text_of(record, &["effort"]).filter(|effort| !effort.trim().is_empty()),
            }),
        // `{type:'text', text}` — `core.mjs:401`. `text_delta` is a partial of the
        // same block and stays `Unknown` so a consumer cannot count it twice.
        Some("text") => text_of(record, &["text"]).map(DshEvent::Message),
        // Reasoning stream — `core.mjs:143`.
        Some("thinking") | Some("thinking_delta") => {
            text_of(record, &["text"]).map(DshEvent::Thinking)
        }
        // `{type:'tool_call', tool, callId, arguments}` — `core.mjs:410`.
        Some("tool_call") => text_of(record, &["tool"])
            .map(|name| DshEvent::ToolUse { name, input: tool_input(record) }),
        // `{type:'tool_result', callId, text, isError}` — `core.mjs:411`.
        Some("tool_result") => Some(DshEvent::ToolResult {
            output: text_of(record, &["text", "output"]).unwrap_or_default(),
            is_error: record.get("isError").and_then(Value::as_bool) == Some(true),
        }),
        // `{type:'step_end', stepId, model, usage}` — `core.mjs:403–406`.
        // Streaming `{type:'usage'}` duplicates `step_end.usage` and stays
        // `Unknown` (`server/adapters/dsh.ts:174–207`, `docs/agent-cli-guide.md:176`).
        Some("step_end") => usage_record(record).map(usage_event),
        // `{type:'status', phase:'step_end', usage}` — `server/adapters/dsh.ts:115–127`.
        Some("status") => {
            if record.get("phase").and_then(Value::as_str) == Some("step_end") {
                usage_record(record).map(usage_event)
            } else {
                None
            }
        }
        // `core.mjs:445`, `core.mjs:452`; wording kept identical to
        // `server/adapters/dsh.ts:141`.
        Some("interaction_required") => Some(DshEvent::Error {
            category: "agent".to_string(),
            text: format!(
                "DSH requires an interactive {}. Open this task in the DSH terminal.",
                text_of(record, &["kind"]).unwrap_or_else(|| "answer".to_string())
            ),
        }),
        // `{type:'final', sessionId, ...result}` — `dsh-chat.mjs:146`, plus the
        // synthetic failure line at `dsh-chat.mjs:160–163`.
        Some("final") => final_event(record),
        _ => None,
    };
    Ok(Some(parsed.unwrap_or(DshEvent::Unknown(value))))
}

fn final_event(record: &Map<String, Value>) -> Option<DshEvent> {
    let finish = record.get("finishReason").and_then(Value::as_str);
    let code = text_of(record, &["errorCode"]);
    if let Some(finish) = finish.filter(|finish| *finish != "completed") {
        let text = text_of(record, &["error"])
            .unwrap_or_else(|| format!("DeepSeek Harness ended: {finish}"));
        return Some(DshEvent::Error { category: error_category(code.as_deref(), &text), text });
    }
    if let Some(reason) = record.get("reason").and_then(Value::as_object) {
        if reason.get("kind").and_then(Value::as_str) == Some("error") {
            let error = reason.get("error").and_then(Value::as_object);
            let error_code = error
                .and_then(|error| error.get("code"))
                .and_then(Value::as_str)
                .map(str::to_string)
                .or(code);
            let text = error
                .and_then(|error| error.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("DeepSeek Harness error")
                .to_string();
            return Some(DshEvent::Error {
                category: error_category(error_code.as_deref(), &text),
                text,
            });
        }
    }
    text_of(record, &["text"]).map(DshEvent::Message)
}

/// `sessionId` of any bridge line, including `final` (needed to resume a run).
pub fn event_session_id(line: &str) -> Option<String> {
    let value: Value = serde_json::from_str(line.trim()).ok()?;
    value
        .get("sessionId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
}

/// Usage always arrives nested under `usage` (`core.mjs:403–406`, `:144`,
/// `server/adapters/dsh.ts:117`); a line without a usage object reports no
/// tokens at all rather than a fake zero row.
fn usage_record(record: &Map<String, Value>) -> Option<&Map<String, Value>> {
    record.get("usage").and_then(Value::as_object)
}

fn usage_event(usage: &Map<String, Value>) -> DshEvent {
    DshEvent::Usage {
        input_tokens: token_count(usage, &["inputTokens", "input_tokens", "input"]),
        cached_tokens: token_count(
            usage,
            &["cacheReadTokens", "cache_read_tokens", "cachedTokens", "cached_input_tokens"],
        ),
        output_tokens: token_count(usage, &["outputTokens", "output_tokens", "output"]),
        cost_usd: money(usage, &["costUsd", "cost_usd", "cost", "totalCostUsd"]),
    }
}

/// Token counts are integers in DSH 0.2.2; a missing or `null` count is reported
/// as `0` (Fleet never displayed `null` for DSH), while `cost_usd` keeps `None`
/// distinct from `Some(0.0)`.
fn token_count(record: &Map<String, Value>, keys: &[&str]) -> u64 {
    for key in keys {
        if let Some(value) = record.get(*key) {
            if let Some(number) = value.as_f64().filter(|number| number.is_finite()) {
                return number.max(0.0).round() as u64;
            }
        }
    }
    0
}

fn money(record: &Map<String, Value>, keys: &[&str]) -> Option<f64> {
    for key in keys {
        match record.get(*key) {
            Some(Value::Null) => return None,
            Some(value) => {
                if let Some(number) = value.as_f64().filter(|number| number.is_finite()) {
                    return Some(number);
                }
            }
            None => {}
        }
    }
    None
}

/// Tool input: an object as-is, or a JSON string parsed into one. Anything else
/// is preserved verbatim so no information is dropped.
fn tool_input(record: &Map<String, Value>) -> Value {
    for key in ["input", "arguments"] {
        match record.get(key) {
            Some(Value::Object(_)) => return record[key].clone(),
            Some(Value::String(text)) => {
                return serde_json::from_str::<Value>(text)
                    .unwrap_or_else(|_| Value::String(text.clone()));
            }
            _ => {}
        }
    }
    Value::Null
}

fn text_of(record: &Map<String, Value>, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|key| record.get(*key).and_then(Value::as_str))
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

/// `errorEvent` + `errorCategory` from `server/adapters/dsh.ts:82–105`:
/// quota/balance exhaustion takes priority (`quota`), then provider/network
/// trouble (`system`), and everything else is an agent fault (`agent`).
fn error_category(code: Option<&str>, text: &str) -> String {
    if is_quota_error_text(text) {
        return "quota".to_string();
    }
    let provider = code == Some("SERVER")
        || contains_number_word(text, "503")
        || contains_number_word(text, "429")
        || contains_ignore_case(
            text,
            &["network", "socket hang up", "econnreset", "etimedout", "fetch failed"],
        );
    (if provider { "system" } else { "agent" }).to_string()
}

fn normalize_quota_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_space = true;
    for ch in text.chars() {
        let mapped = match ch {
            '\u{2018}' | '\u{2019}' | '\u{02BC}' | '\u{FF07}' => '\'',
            c if c.is_whitespace() => ' ',
            c => c,
        };
        if mapped == ' ' {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            for lower in mapped.to_lowercase() {
                out.push(lower);
            }
            prev_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn is_quota_error_text(text: &str) -> bool {
    let normalized = normalize_quota_text(text);
    if normalized.is_empty() {
        return false;
    }
    if contains_number_word(&normalized, "402") {
        return true;
    }
    const QUOTA_PHRASES: &[&str] = &[
        "no active plan",
        "insufficient_quota",
        "insufficient quota",
        "insufficient-quota",
        "quota exceeded",
        "quota exhausted",
        "quota reached",
        "exceeded your quota",
        "exceeded your current quota",
        "key_pool_exhausted",
        "out of credits",
        "credit balance",
        "insufficient balance",
        "insufficient_balance",
        "insufficient-balance",
        "insufficient funds",
        "insufficient_funds",
        "insufficient-funds",
        "insufficient credit",
        "insufficient_credit",
        "insufficient-credit",
        "usage limit",
        "usage exceeded",
        "usage exhausted",
        "usage reached",
        "credit exceeded",
        "credit exhausted",
        "credit reached",
        "rate limit",
        "rate_limit",
        "rate-limit",
        "ratelimit",
        "hit your monthly limit",
        "hit your weekly limit",
    ];
    if QUOTA_PHRASES.iter().any(|phrase| normalized.contains(phrase)) {
        return true;
    }
    let http_quota_status = contains_number_word(&normalized, "429")
        || normalized.contains("payment required")
        || normalized.contains("too many requests");
    let http_quota_context = ["quota", "balance", "credit", "credits", "billing", "usage", "limit"]
        .iter()
        .any(|word| contains_number_word(&normalized, word));
    http_quota_status && http_quota_context
}

fn contains_number_word(text: &str, needle: &str) -> bool {
    let bytes = text.as_bytes();
    let needle_bytes = needle.as_bytes();
    if needle_bytes.is_empty() || bytes.len() < needle_bytes.len() {
        return false;
    }
    (0..=bytes.len() - needle_bytes.len()).any(|start| {
        if &bytes[start..start + needle_bytes.len()] != needle_bytes {
            return false;
        }
        let before = start.checked_sub(1).map(|index| bytes[index] as char);
        let after = bytes.get(start + needle_bytes.len()).map(|byte| *byte as char);
        !before.is_some_and(is_word_char) && !after.is_some_and(is_word_char)
    })
}

fn contains_ignore_case(text: &str, needles: &[&str]) -> bool {
    let lowered = text.to_ascii_lowercase();
    needles.iter().any(|needle| lowered.contains(needle))
}

fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// One entry of `dsh-chat models --json` (`{ items: [...] }`).
///
/// Field names are camelCase on the wire — `reasoningLevels`, `reasoningDefault`
/// (`plugins/dsh-chat/src/core.mjs:221–222`) — not the snake_case the spike brief
/// assumed; `reasoning_levels`/`reasoning_default` are still accepted so a
/// hand-written fixture keeps working.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DshModelInfo {
    pub id: String,
    pub name: String,
    pub reasoning_levels: Vec<String>,
    pub reasoning_default: Option<String>,
    pub free: bool,
}

/// A parsed catalog: `warning` is non-empty when some provider failed, in which
/// case the list is incomplete and must not be treated as authoritative
/// (`server/model-list.ts:103–107`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DshModelList {
    pub items: Vec<DshModelInfo>,
    pub warning: Option<String>,
}

/// Parse the `models --json` payload, keeping only the items.
pub fn parse_models_json(raw: &str) -> Result<Vec<DshModelInfo>, String> {
    parse_models_response(raw).map(|list| list.items)
}

/// Parse the `models --json` payload together with its partial-failure warning.
pub fn parse_models_response(raw: &str) -> Result<DshModelList, String> {
    let trimmed = raw.trim_start_matches('\u{feff}').trim();
    if trimmed.is_empty() {
        return Err("DSH model catalog is empty".to_string());
    }
    let value: Value = serde_json::from_str(trimmed)
        .map_err(|error| format!("DSH model catalog is not JSON ({} bytes): {error}", trimmed.len()))?;
    let (entries, warning) = match &value {
        Value::Array(entries) => (entries, None),
        Value::Object(record) => {
            let entries = record
                .get("items")
                .and_then(Value::as_array)
                .ok_or_else(|| "DSH model catalog has no items array".to_string())?;
            let warning = record
                .get("warning")
                .and_then(Value::as_str)
                .filter(|warning| !warning.trim().is_empty())
                .map(str::to_string);
            (entries, warning)
        }
        _ => return Err("DSH model catalog is neither an object nor an array".to_string()),
    };
    let mut items = Vec::with_capacity(entries.len());
    for (index, entry) in entries.iter().enumerate() {
        let record = entry
            .as_object()
            .ok_or_else(|| format!("DSH model entry {index} is not an object"))?;
        let id = text_of(record, &["id"]).or_else(|| {
            let provider = text_of(record, &["provider"])?;
            let model = text_of(record, &["model"])?;
            Some(format!("{provider}/{model}"))
        });
        let Some(id) = id else {
            return Err(format!("DSH model entry {index} has no id"));
        };
        if !is_valid_model_id(&id) {
            return Err(format!("DSH model entry {index} has an invalid id"));
        }
        let name = text_of(record, &["label", "name"]).unwrap_or_else(|| id.clone());
        let reasoning_levels = levels_of(record);
        let reasoning_default = text_of(record, &["reasoningDefault", "reasoning_default"])
            .filter(|default| reasoning_levels.contains(default));
        let free = record
            .get("free")
            .and_then(Value::as_bool)
            .unwrap_or_else(|| id.rsplit('/').next().is_some_and(|model| model.ends_with(":free")));
        items.push(DshModelInfo { id, name, reasoning_levels, reasoning_default, free });
    }
    Ok(DshModelList { items, warning })
}

fn levels_of(record: &Map<String, Value>) -> Vec<String> {
    ["reasoningLevels", "reasoning_levels"]
        .iter()
        .find_map(|key| record.get(*key).and_then(Value::as_array))
        .map(|levels| {
            levels
                .iter()
                .filter_map(Value::as_str)
                .filter(|level| REASONING_LEVELS.contains(level))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// `isValidModelId` from `server/adapters/metadata.ts:133–135`.
fn is_valid_model_id(id: &str) -> bool {
    let mut chars = id.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    id.len() <= 200
        && first.is_ascii_alphanumeric()
        && !id.chars().any(char::is_whitespace)
        && id.chars().all(|c| c.is_ascii_alphanumeric() || "._:/#@+-".contains(c))
}

/// Runtime versions the shipped frontend accepts (`dsh-chat.mjs:72`). Anything
/// else is a configuration error, not an agent error: the bridge throws before
/// it spawns, so the run has no `final` line at all.
pub fn is_verified_runtime(version: &str) -> bool {
    VERIFIED_DSH_RUNTIMES.contains(&version.trim())
}

/// First non-empty line of a probe's stdout (`detectCli`, `server/adapters/util.ts:60–66`).
pub fn first_line(text: &str) -> Option<String> {
    text.lines().map(str::trim).find(|line| !line.is_empty()).map(str::to_string)
}

/// Redact the credential shapes the bridge itself redacts before printing stderr
/// (`dsh-chat.mjs:164`): `sk-…` (≥10 chars) and base64url `eyJ…` (≥15 chars).
///
/// Use this on every captured stream before it reaches a log, a task event or an
/// error dialog.
pub fn redact_secrets(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < chars.len() {
        match secret_at(&chars, index) {
            Some(length) => {
                out.push_str("[redacted]");
                index += length;
            }
            None => {
                out.push(chars[index]);
                index += 1;
            }
        }
    }
    out
}

fn secret_at(chars: &[char], start: usize) -> Option<usize> {
    if start > 0 && is_word_char(chars[start - 1]) {
        return None;
    }
    // `sk-` + `[A-Za-z0-9_-]{10,}`
    if starts_with(chars, start, &['s', 'k', '-']) {
        let run = run_length(chars, start + 3, |c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
        if run >= 10 {
            return Some(3 + run);
        }
    }
    // `eyJ` + `[A-Za-z0-9_.-]{15,}`
    if starts_with(chars, start, &['e', 'y', 'J']) {
        let run = run_length(chars, start + 3, |c| {
            c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.'
        });
        if run >= 15 {
            return Some(3 + run);
        }
    }
    None
}

fn starts_with(chars: &[char], start: usize, prefix: &[char]) -> bool {
    chars.len() >= start + prefix.len() && &chars[start..start + prefix.len()] == prefix
}

fn run_length(chars: &[char], start: usize, accept: impl Fn(char) -> bool) -> usize {
    chars[start.min(chars.len())..].iter().take_while(|c| accept(**c)).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> DshInstallSpec {
        DshInstallSpec::new(
            r"C:\Users\tester\AppData\Local\Programs\DeepSeek Harness\DeepSeek Harness.exe",
            r"C:\TOOL\agent-fleet-upgrade\plugins\dsh-chat\bin\dsh-chat.mjs",
        )
    }

    fn args(command: &Command) -> Vec<String> {
        command.get_args().map(|arg| arg.to_string_lossy().into_owned()).collect()
    }

    fn env(command: &Command) -> Vec<(String, Option<String>)> {
        command
            .get_envs()
            .map(|(key, value)| {
                (
                    key.to_string_lossy().into_owned(),
                    value.map(|value| value.to_string_lossy().into_owned()),
                )
            })
            .collect()
    }

    fn env_value<'a>(command: &'a Command, name: &str) -> Option<&'a OsStr> {
        command
            .get_envs()
            .find(|(key, _)| *key == OsStr::new(name))
            .and_then(|(_, value)| value)
    }

    fn options() -> DshRunOptions {
        DshRunOptions {
            cwd: PathBuf::from(r"C:\TOOL\agent-fleet-upgrade"),
            model: Some("tokenharbor/deepseek-v4.1-flash:free".to_string()),
            effort: Some("high".to_string()),
            command_policy: None,
            resume_session: Some("session-0123456789abcdef".to_string()),
            brief: "Kiểm tra repo và báo cáo.".to_string(),
            timeout_ms: 600_000,
        }
    }

    #[test]
    fn install_dir_matches_win32_dirname_of_the_binary() {
        let spec = spec();
        assert_eq!(
            spec.install_dir(),
            Some(Path::new(r"C:\Users\tester\AppData\Local\Programs\DeepSeek Harness"))
        );
        assert_eq!(
            spec.runtime_cli_entry().unwrap(),
            PathBuf::from(
                r"C:\Users\tester\AppData\Local\Programs\DeepSeek Harness\resources\app.asar\dsh\node_modules\@deepseek-ai\dsh-desktop-host\lib\cli.js"
            )
        );
        // An exe path with no directory component is an unresolved spec.
        let bare = DshInstallSpec::new("DeepSeek Harness.exe", "dsh-chat.mjs");
        assert_eq!(bare.install_dir(), None);
    }

    #[test]
    fn every_command_runs_electron_as_node_without_clearing_the_environment() {
        let spec = spec();
        let opts = options();
        for command in [
            build_version_command(&spec),
            build_check_command(&spec),
            build_models_command(&spec),
        ] {
            assert_eq!(command.get_program(), spec.electron_exe.as_os_str());
            assert_eq!(
                env_value(&command, "ELECTRON_RUN_AS_NODE"),
                Some(OsStr::new("1")),
                "the carrier must be Electron-as-Node, never a system node.exe"
            );
            // Only overridden keys are listed; everything else is inherited.
            assert!(env(&command).len() <= 2, "unexpected env overrides: {:?}", env(&command));
        }

        let headless = build_headless_command(&spec, &opts).unwrap();
        assert_eq!(headless.get_program(), spec.electron_exe.as_os_str());
        assert_eq!(env_value(&headless, "ELECTRON_RUN_AS_NODE"), Some(OsStr::new("1")));
        assert_eq!(env_value(&headless, "DSH_CHAT_FLEET"), Some(OsStr::new("1")));
        let expected_tmp = resolve_external_temp_dir(&opts.cwd);
        assert!(!is_inside_or_same(&expected_tmp, &opts.cwd));
        for key in ["TMP", "TEMP", "TMPDIR"] {
            assert_eq!(env_value(&headless, key), Some(expected_tmp.as_os_str()));
        }
        assert_eq!(env(&headless).len(), 5, "unexpected env overrides: {:?}", env(&headless));
    }

    #[test]
    fn version_probe_is_the_native_runtime_dash_v() {
        let command = build_version_command(&spec());
        let args = args(&command);
        assert_eq!(args.len(), 3);
        assert_eq!(args[0], "--expose-internals");
        assert!(args[1].ends_with(r"resources\app.asar\dsh\node_modules\@deepseek-ai\dsh-desktop-host\lib\cli.js"));
        assert_eq!(args[2], "-V");
        // The bridge frontend is not involved: `-V` is not one of its options.
        assert!(!args.contains(&spec().dsh_chat_entry.to_string_lossy().into_owned()));
    }

    #[test]
    fn check_probe_asks_the_bridge_for_version_and_install_without_a_prompt() {
        let command = build_check_command(&spec());
        let args = args(&command);
        assert_eq!(args[1], "--install");
        assert_eq!(args[2], r"C:\Users\tester\AppData\Local\Programs\DeepSeek Harness");
        assert_eq!(args[3], "--check");
        assert!(env_value(&command, "DSH_CHAT_FLEET").is_none());
    }

    #[test]
    fn models_probe_keeps_the_operation_keyword_first() {
        let command = build_models_command(&spec());
        let args = args(&command);
        assert_eq!(
            args,
            vec![
                r"C:\TOOL\agent-fleet-upgrade\plugins\dsh-chat\bin\dsh-chat.mjs".to_string(),
                "models".to_string(),
                "--install".to_string(),
                r"C:\Users\tester\AppData\Local\Programs\DeepSeek Harness".to_string(),
                "--json".to_string(),
            ]
        );
        // `cli-options.mjs:19` only recognises the operation at argv[0]; anywhere
        // else it becomes a chat prompt and would spend model quota.
        assert_eq!(args[1], "models");
        assert_eq!(env_value(&command, "DSH_CHAT_FLEET"), Some(OsStr::new("1")));
    }

    #[test]
    fn headless_argv_matches_the_node_adapter_byte_for_byte() {
        let opts = options();
        let command = build_headless_command(&spec(), &opts).unwrap();
        assert_eq!(
            args(&command),
            vec![
                r"C:\TOOL\agent-fleet-upgrade\plugins\dsh-chat\bin\dsh-chat.mjs".to_string(),
                "run".to_string(),
                "--install".to_string(),
                r"C:\Users\tester\AppData\Local\Programs\DeepSeek Harness".to_string(),
                "--json".to_string(),
                "--permission".to_string(),
                "workspace-write".to_string(),
                "--approval-policy".to_string(),
                "never".to_string(),
                "--cwd".to_string(),
                r"C:\TOOL\agent-fleet-upgrade".to_string(),
                "--model".to_string(),
                "tokenharbor/deepseek-v4.1-flash:free".to_string(),
                "--effort".to_string(),
                "high".to_string(),
                "--session".to_string(),
                "session-0123456789abcdef".to_string(),
                "-".to_string(),
            ]
        );
        // The brief goes through stdin, never argv.
        assert!(!args(&command).contains(&"Kiểm tra repo và báo cáo.".to_string()));
        assert_eq!(env_value(&command, "DSH_CHAT_FLEET"), Some(OsStr::new("1")));
        let expected_tmp = resolve_external_temp_dir(&opts.cwd);
        assert!(!is_inside_or_same(&expected_tmp, &opts.cwd));
        for key in ["TMP", "TEMP", "TMPDIR"] {
            assert_eq!(env_value(&command, key), Some(expected_tmp.as_os_str()));
        }
        // Fleet's runner owns the timeout; the adapter never passes `--timeout`.
        assert!(!args(&command).contains(&"--timeout".to_string()));
    }

    #[test]
    fn headless_without_optionals_is_a_fresh_session() {
        let options = DshRunOptions { brief: "hello".to_string(), ..DshRunOptions::default() };
        let command = build_headless_command(&spec(), &options).unwrap();
        let args = args(&command);
        assert!(!args.iter().any(|arg| arg == "--model" || arg == "--effort"));
        assert!(!args.contains(&"--session".to_string()));
        assert!(!args.contains(&"danger-full-access".to_string()));
        assert!(args.windows(2).any(|w| w == ["--approval-policy", "never"]));
        assert_eq!(args.last().map(String::as_str), Some("-"));
        assert_eq!(command.get_current_dir(), Some(Path::new(".")));
        let expected_tmp = resolve_external_temp_dir(&options.cwd);
        assert!(!is_inside_or_same(&expected_tmp, &resolve_lexical_path(&options.cwd)));
        for key in ["TMP", "TEMP", "TMPDIR"] {
            assert_eq!(env_value(&command, key), Some(expected_tmp.as_os_str()));
        }
    }

    #[test]
    fn utf8_and_spaced_working_directory_round_trips_without_quoting() {
        let cwd = r"C:\TOOL\agent-fleet-upgrade\.tmp\kiểm chứng workspace";
        let options = DshRunOptions { cwd: PathBuf::from(cwd), brief: "x".to_string(), ..DshRunOptions::default() };
        let command = build_headless_command(&spec(), &options).unwrap();
        let args = args(&command);
        let position = args.iter().position(|arg| arg == "--cwd").unwrap();
        assert_eq!(args[position + 1], cwd);
        assert_eq!(command.get_current_dir(), Some(Path::new(cwd)));
    }

    #[test]
    fn rejects_unsafe_or_ambiguous_model_ids_before_building_a_command() {
        for model in ["", "   ", "-rf", "a\nb", "no-provider", "/model", "provider/", "pro vider/model", ".starts-with-dot/model"] {
            let options = DshRunOptions { model: Some(model.to_string()), ..options() };
            assert!(build_headless_command(&spec(), &options).is_err(), "model {model:?} must be rejected");
        }
        // Accepted: the routes Fleet actually ships.
        for model in ["tokenharbor/deepseek-v4.1-flash:free", "deepseek/v4.1", "a/b#high"] {
            let options = DshRunOptions { model: Some(model.to_string()), ..options() };
            assert!(build_headless_command(&spec(), &options).is_ok(), "model {model:?} must be accepted");
        }
    }

    #[test]
    fn rejects_unsafe_efforts_and_sessions() {
        for effort in ["", "-x", "high\n", "turbo", " high"] {
            let options = DshRunOptions { effort: Some(effort.to_string()), ..options() };
            assert!(build_headless_command(&spec(), &options).is_err(), "effort {effort:?} must be rejected");
        }
        for effort in ["off", "low", "medium", "high", "max"] {
            let options = DshRunOptions { effort: Some(effort.to_string()), ..options() };
            assert!(build_headless_command(&spec(), &options).is_ok(), "effort {effort:?} must be accepted");
        }
        for session in ["", "-1", "session id", "session\n", "sess$(id)"] {
            let options = DshRunOptions { resume_session: Some(session.to_string()), ..options() };
            assert!(build_headless_command(&spec(), &options).is_err(), "session {session:?} must be rejected");
        }
    }

    #[test]
    fn rejects_an_empty_brief_instead_of_starting_a_dsh_chat_shell() {
        let options = DshRunOptions { brief: "   \n".to_string(), ..options() };
        let error = build_headless_command(&spec(), &options).unwrap_err();
        assert!(error.contains("brief"), "unexpected error: {error}");
    }

    #[test]
    fn validation_errors_never_echo_the_rejected_value() {
        // Built from characters so no credential-shaped literal lives in the repo.
        let secret_like = format!("{}{}", ['s', 'k', '-'].iter().collect::<String>(), "9f8e7d6c5b4a");
        let bad_model = DshRunOptions { model: Some(secret_like.clone()), ..options() };
        let error = build_headless_command(&spec(), &bad_model).unwrap_err();
        assert!(!error.contains("9f8e7d6c5b4a"), "error leaked the value: {error}");
        let bad_effort = DshRunOptions { effort: Some(secret_like.clone()), ..options() };
        let error = build_headless_command(&spec(), &bad_effort).unwrap_err();
        assert!(!error.contains("9f8e7d6c5b4a"), "error leaked the value: {error}");
    }

    #[test]
    fn parse_models_preserves_levels_default_and_free_flag() {
        let raw = r#"{"items":[
            {"id":"tokenharbor/deepseek-v4.1-flash:free","label":"DeepSeek V4.1 Flash","description":"free route","group":"DeepSeek","provider":"tokenharbor","model":"deepseek-v4.1-flash:free","reasoningLevels":["off","low","high","max","bogus"],"reasoningDefault":"high","favorite":false},
            {"id":"deepseek/v4.1","label":"deepseek/v4.1","reasoningLevels":[],"reasoningDefault":"max"},
            {"id":"other/plain"}
        ],"warning":null}"#;
        let list = parse_models_response(raw).unwrap();
        assert_eq!(list.warning, None);
        let items = list.items;
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].id, "tokenharbor/deepseek-v4.1-flash:free");
        assert_eq!(items[0].name, "DeepSeek V4.1 Flash");
        assert_eq!(items[0].reasoning_levels, vec!["off", "low", "high", "max"]);
        assert_eq!(items[0].reasoning_default.as_deref(), Some("high"));
        assert!(items[0].free);
        // A default that is not one of the supported levels is dropped, like
        // `server/model-list.ts:101`.
        assert!(items[1].reasoning_levels.is_empty());
        assert_eq!(items[1].reasoning_default, None);
        assert!(!items[1].free);
        assert_eq!(items[2].name, "other/plain");
        assert!(items[2].reasoning_levels.is_empty());
        assert_eq!(parse_models_json(raw).unwrap().len(), 3);
    }

    #[test]
    fn parse_models_accepts_a_bare_array_and_snake_case_fixtures() {
        let raw = r#"[{"id":"a/b","name":"B","reasoning_levels":["low"],"reasoning_default":"low","free":true}]"#;
        let items = parse_models_json(raw).unwrap();
        assert_eq!(items[0].name, "B");
        assert_eq!(items[0].reasoning_default.as_deref(), Some("low"));
        assert!(items[0].free);
    }

    #[test]
    fn parse_models_surfaces_partial_provider_failures() {
        let raw = r#"{"items":[{"id":"a/b"}],"warning":"provider-b: catalog timed out"}"#;
        let list = parse_models_response(raw).unwrap();
        assert_eq!(list.items.len(), 1);
        assert_eq!(list.warning.as_deref(), Some("provider-b: catalog timed out"));
    }

    #[test]
    fn parse_models_rejects_junk_without_echoing_it() {
        assert!(parse_models_json("").is_err());
        assert!(parse_models_json("not json at all").is_err());
        assert!(parse_models_json(r#"{"items":3}"#).is_err());
        assert!(parse_models_json(r#"{"items":[{"label":"no id"}]}"#).is_err());
        // Built from characters so no credential-shaped literal lives in the repo.
        let secret_like = format!("{}{}", ['s', 'k', '-'].iter().collect::<String>(), "9f8e7d6c5b4a");
        let payload = format!(r#"{{"note":"{secret_like}"#);
        let error = parse_models_json(&payload).unwrap_err();
        assert!(!error.contains("9f8e7d6c5b4a"), "error leaked the payload: {error}");
    }

    fn event(line: &str) -> DshEvent {
        parse_dsh_event_line(line).unwrap().unwrap()
    }

    #[test]
    fn decodes_session_message_and_final_message_events() {
        assert_eq!(event(r#"{"type":"session","sessionId":"session-abc"}"#), DshEvent::Session("session-abc".to_string()));
        assert_eq!(event(r#"{"type":"text","text":"Xong."}"#), DshEvent::Message("Xong.".to_string()));
        assert_eq!(
            event(r#"{"type":"final","sessionId":"session-abc","finishReason":"completed","text":"Xong."}"#),
            DshEvent::Message("Xong.".to_string())
        );
        assert_eq!(
            event(r#"{"type":"final","sessionId":"session-abc","finishReason":"completed","text":""}"#),
            DshEvent::Unknown(serde_json::from_str(r#"{"type":"final","sessionId":"session-abc","finishReason":"completed","text":""}"#).unwrap())
        );
        assert_eq!(event(r#"{"type":"text_delta","text":"partial"}"#), DshEvent::Unknown(serde_json::from_str(r#"{"type":"text_delta","text":"partial"}"#).unwrap()));
        assert_eq!(event(r#"{"type":"thinking_delta","text":"so..."}"#), DshEvent::Thinking("so...".to_string()));
    }

    #[test]
    fn decodes_tool_call_and_tool_result() {
        assert_eq!(
            event(r#"{"type":"tool_call","tool":"shell","callId":"c1","arguments":"{\"command\":\"git status\"}"}"#),
            DshEvent::ToolUse {
                name: "shell".to_string(),
                input: serde_json::json!({ "command": "git status" })
            }
        );
        // Non-JSON arguments are preserved verbatim rather than dropped.
        assert_eq!(
            event(r#"{"type":"tool_call","tool":"write","arguments":"not json"}"#),
            DshEvent::ToolUse { name: "write".to_string(), input: Value::String("not json".to_string()) }
        );
        assert_eq!(
            event(r#"{"type":"tool_result","callId":"c1","text":"ok","isError":false}"#),
            DshEvent::ToolResult { output: "ok".to_string(), is_error: false }
        );
        assert_eq!(
            event(r#"{"type":"tool_result","callId":"c1","text":"boom","isError":true}"#),
            DshEvent::ToolResult { output: "boom".to_string(), is_error: true }
        );
    }

    #[test]
    fn decodes_usage_and_keeps_null_distinct_from_zero_for_cost() {
        assert_eq!(
            event(r#"{"type":"step_end","stepId":"s1","model":"tokenharbor/deepseek-v4.1-flash:free","usage":{"inputTokens":65537,"cacheReadTokens":0,"outputTokens":4,"reasoningTokens":2}}"#),
            DshEvent::Usage { input_tokens: 65537, cached_tokens: 0, output_tokens: 4, cost_usd: None }
        );
        // `costUsd: 0` is a measured zero; `costUsd: null` is "not reported".
        assert_eq!(
            event(r#"{"type":"step_end","stepId":"s2","usage":{"inputTokens":1,"outputTokens":2,"costUsd":0}}"#),
            DshEvent::Usage { input_tokens: 1, cached_tokens: 0, output_tokens: 2, cost_usd: Some(0.0) }
        );
        assert_eq!(
            event(r#"{"type":"step_end","stepId":"s3","usage":{"inputTokens":7,"outputTokens":8,"costUsd":null}}"#),
            DshEvent::Usage { input_tokens: 7, cached_tokens: 0, output_tokens: 8, cost_usd: None }
        );
        // Streaming `type:"usage"` repeats `step_end.usage` and must stay Unknown.
        assert!(matches!(
            event(r#"{"type":"usage","usage":{"inputTokens":7,"outputTokens":8,"costUsd":null}}"#),
            DshEvent::Unknown(_)
        ));
        // A missing token key is 0 for tokens; a status line only counts at step_end.
        assert_eq!(
            event(r#"{"type":"status","phase":"step_end","turn":1,"step":2,"usage":{"inputTokens":12,"cacheReadTokens":34,"outputTokens":5}}"#),
            DshEvent::Usage { input_tokens: 12, cached_tokens: 34, output_tokens: 5, cost_usd: None }
        );
        assert!(matches!(
            event(r#"{"type":"status","phase":"step_start","usage":{"inputTokens":1}}"#),
            DshEvent::Unknown(_)
        ));
    }

    #[test]
    fn decodes_failures_into_agent_and_system_categories() {
        assert_eq!(
            event(r#"{"type":"final","sessionId":"session-abc","finishReason":"error","error":"fetch failed","errorCode":"SERVER"}"#),
            DshEvent::Error { category: "system".to_string(), text: "fetch failed".to_string() }
        );
        assert_eq!(
            event(r#"{"type":"final","finishReason":"error","error":"HTTP 503 from provider"}"#),
            DshEvent::Error { category: "system".to_string(), text: "HTTP 503 from provider".to_string() }
        );
        assert_eq!(
            event(r#"{"type":"final","reason":{"kind":"error","error":{"code":"TOOL","message":"write denied"}}}"#),
            DshEvent::Error { category: "agent".to_string(), text: "write denied".to_string() }
        );
        // The bridge synthesises this line when the runtime dies without a final.
        assert_eq!(
            event(r#"{"type":"final","sessionId":"session-abc","finishReason":"error","error":"Runtime ended before returning a complete result."}"#),
            DshEvent::Error {
                category: "agent".to_string(),
                text: "Runtime ended before returning a complete result.".to_string()
            }
        );
        assert_eq!(
            event(r#"{"type":"final","finishReason":"timeout"}"#),
            DshEvent::Error { category: "agent".to_string(), text: "DeepSeek Harness ended: timeout".to_string() }
        );
        assert_eq!(
            event(r#"{"type":"interaction_required","kind":"approval"}"#),
            DshEvent::Error {
                category: "agent".to_string(),
                text: "DSH requires an interactive approval. Open this task in the DSH terminal.".to_string()
            }
        );
    }

    #[test]
    fn unknown_and_malformed_lines_never_crash_the_parser() {
        assert!(matches!(event(r#"{"type":"never-seen-before","x":1}"#), DshEvent::Unknown(_)));
        let empty_model = r#"{"type":"model","model":"   "}"#;
        assert_eq!(event(empty_model), DshEvent::Unknown(serde_json::from_str(empty_model).unwrap()));
        assert_eq!(parse_dsh_event_line("   \r\n").unwrap(), None);
        let error = parse_dsh_event_line(r#"{"type":"text","te"#).unwrap_err();
        assert!(error.contains("JSON"), "unexpected error: {error}");
        assert!(!error.contains("type"), "error leaked the line: {error}");
        // Non-object JSON is rejected as "not an object", not as an event.
        assert!(parse_dsh_event_line(r#"["not","an","object"]"#).is_err());
        assert!(parse_dsh_event_line("garbage").is_err());
    }

    #[test]
    fn session_id_is_readable_from_any_line() {
        assert_eq!(event_session_id(r#"{"type":"final","sessionId":"session-abc","finishReason":"completed"}"#).as_deref(), Some("session-abc"));
        assert_eq!(event_session_id(r#"{"type":"text","text":"hi"}"#), None);
        assert_eq!(event_session_id("garbage"), None);
    }

    #[test]
    fn runtime_gate_and_first_line_helpers() {
        assert!(is_verified_runtime("0.2.2-rc.2\n"));
        assert!(is_verified_runtime("0.2.2-rc.1"));
        assert!(!is_verified_runtime("0.2.3"));
        assert_eq!(first_line("\r\n  \r\n0.2.2-rc.2\r\n").as_deref(), Some("0.2.2-rc.2"));
        assert_eq!(first_line(""), None);
    }

    #[test]
    fn redaction_masks_tokens_and_leaves_prose_alone() {
        // Built character by character so this test file never contains a
        // credential-shaped literal.
        let sk = ['s', 'k', '-'].iter().collect::<String>();
        let jwt = ['e', 'y', 'J'].iter().collect::<String>();
        let sk_payload = "a1B2c3D4e5F6";
        let jwt_payload = "Z".repeat(24);
        let text = format!("run failed: {sk}{sk_payload} then {jwt}{jwt_payload} payload");
        let redacted = redact_secrets(&text);
        assert!(redacted.contains("[redacted]"));
        assert!(!redacted.contains(sk_payload));
        assert!(!redacted.contains(&jwt_payload));
        assert!(redacted.starts_with("run failed: "));
        assert!(redacted.ends_with(" payload"));
        // Provider prose and short look-alikes are preserved.
        let prose = "DSH requires an interactive approval. 503 from provider.";
        assert_eq!(redact_secrets(prose), prose);
        let short = format!("{sk}short");
        assert_eq!(redact_secrets(&short), short);
    }

    #[test]
    fn resolves_source_and_portable_layouts() {
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                std::fs::remove_dir_all(&self.0).ok();
            }
        }

        let name = format!("dsh-bridge-spec-{}", std::process::id());
        let mut candidates = vec![std::env::temp_dir().join(&name)];
        if let Some(repo_tmp) = option_env!("CARGO_MANIFEST_DIR")
            .and_then(crate::core::find_repo_root_from)
            .map(|repo| repo.join(".tmp"))
        {
            candidates.push(repo_tmp.join(&name));
        }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                candidates.push(dir.join(&name));
            }
        }
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            candidates.push(
                PathBuf::from(profile).join("AppData").join("LocalLow").join("AgentFleetTemp").join(&name),
            );
        }
        let mut last_err = None;
        let mut chosen = None;
        for candidate in candidates {
            match std::fs::create_dir_all(&candidate) {
                Ok(()) => {
                    chosen = Some(candidate);
                    break;
                }
                Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                    last_err = Some((candidate, err));
                }
                Err(err) => panic!("failed to create test temp root {candidate:?}: {err}"),
            }
        }
        let root = chosen.unwrap_or_else(|| {
            panic!("all temp root candidates denied: {:?}", last_err);
        });
        let _cleanup = Cleanup(root.clone());

        let install = root.join("install");
        let repo = root.join("repo");
        let portable = root.join("portable");
        for directory in [
            install.clone(),
            repo.join("plugins").join("dsh-chat").join("bin"),
            portable.join("resources").join("plugins").join("dsh-chat").join("bin"),
        ] {
            std::fs::create_dir_all(&directory).unwrap();
        }
        let exe = install.join("DeepSeek Harness.exe");
        std::fs::write(&exe, b"").unwrap();

        // No frontend yet: the spec stays unresolved.
        assert_eq!(resolve_spec_in(&install, &repo), None);

        let source_entry = repo.join("plugins").join("dsh-chat").join("bin").join("dsh-chat.mjs");
        std::fs::write(&source_entry, b"").unwrap();
        let resolved = resolve_spec_in(&install, &repo).unwrap();
        assert_eq!(resolved.electron_exe, exe);
        assert_eq!(resolved.dsh_chat_entry, source_entry);
        assert_eq!(resolved.install_dir(), Some(install.as_path()));

        let portable_entry = portable
            .join("resources")
            .join("plugins")
            .join("dsh-chat")
            .join("bin")
            .join("dsh-chat.mjs");
        std::fs::write(&portable_entry, b"").unwrap();
        assert_eq!(resolve_spec_in(&install, &portable).unwrap().dsh_chat_entry, portable_entry);

        // An install root without the exe is never accepted.
        assert_eq!(resolve_spec_in(&repo, &repo), None);

        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn headless_command_policy_ask_and_auto() {
        let mut ask_opts = options();
        ask_opts.command_policy = Some("ask".to_string());
        let ask_cmd = build_headless_command(&spec(), &ask_opts).unwrap();
        let ask_args = args(&ask_cmd);
        assert!(!ask_args.contains(&"danger-full-access".to_string()));
        assert!(ask_args.windows(2).any(|w| w == ["--permission", "workspace-write"]));
        assert!(ask_args.windows(2).any(|w| w == ["--approval-policy", "never"]));

        let mut auto_opts = options();
        auto_opts.command_policy = Some("auto".to_string());
        let auto_cmd = build_headless_command(&spec(), &auto_opts).unwrap();
        assert_eq!(
            args(&auto_cmd),
            vec![
                r"C:\TOOL\agent-fleet-upgrade\plugins\dsh-chat\bin\dsh-chat.mjs".to_string(),
                "run".to_string(),
                "--install".to_string(),
                r"C:\Users\tester\AppData\Local\Programs\DeepSeek Harness".to_string(),
                "--json".to_string(),
                "--permission".to_string(),
                "workspace-write".to_string(),
                "--approval-policy".to_string(),
                "never".to_string(),
                "--cwd".to_string(),
                r"C:\TOOL\agent-fleet-upgrade".to_string(),
                "--model".to_string(),
                "tokenharbor/deepseek-v4.1-flash:free".to_string(),
                "--effort".to_string(),
                "high".to_string(),
                "--permission".to_string(),
                "danger-full-access".to_string(),
                "--session".to_string(),
                "session-0123456789abcdef".to_string(),
                "-".to_string(),
            ]
        );
    }

    #[test]
    fn rejects_invalid_command_policy_without_echoing_value() {
        for invalid in ["check-only", "", "invalid", "Ask", "arbitrary-marker-policy"] {
            let mut opts = options();
            opts.command_policy = Some(invalid.to_string());
            let err = build_headless_command(&spec(), &opts).unwrap_err();
            assert!(!err.is_empty());
            if !invalid.is_empty() {
                assert!(!err.contains(invalid), "error must not echo rejected value: {err}");
            }
        }
    }

    #[test]
    fn resolve_external_temp_dir_stays_outside_cwd() {
        // Skips TEMP inside cwd and picks TMP outside cwd.
        let picked = resolve_external_temp_dir_in(
            Path::new(r"C:\work\repo"),
            Some(OsStr::new(r"C:\work\repo\.fleet-tmp\tmp")),
            Some(OsStr::new(r"C:\shared-tmp")),
            None,
            Some(PathBuf::from(r"C:\fallback-tmp")),
            None,
        );
        assert_eq!(picked, PathBuf::from(r"C:\shared-tmp"));

        // Falls back to `<parent>/fleet-dsh-tmp` when env/os temp all sit inside/equal to cwd.
        let cwd_is_temp = Path::new(r"C:\Users\tester\AppData\Local\Temp");
        let fallback = resolve_external_temp_dir_in(
            cwd_is_temp,
            Some(OsStr::new(r"C:\Users\tester\AppData\Local\Temp\inner")),
            Some(OsStr::new("   ")),
            Some(OsStr::new(r"C:\Users\tester\AppData\Local\Temp")),
            Some(cwd_is_temp.to_path_buf()),
            Some(OsStr::new(r"C:\Users\tester\AppData\Local")),
        );
        assert_eq!(fallback, PathBuf::from(r"C:\Users\tester\AppData\Local\fleet-dsh-tmp"));
        assert!(!is_inside_or_same(&fallback, &resolve_lexical_path(cwd_is_temp)));

        // Sibling prefix `repo2` is outside `repo`, whereas case-variant `c:\work\repo\sub` is inside.
        let sibling = resolve_external_temp_dir_in(
            Path::new(r"C:\Work\Repo"),
            Some(OsStr::new(r"c:\work\repo\sub")),
            Some(OsStr::new(r"C:\Work\Repo2\tmp")),
            None,
            None,
            None,
        );
        assert_eq!(sibling, PathBuf::from(r"C:\Work\Repo2\tmp"));

        for cwd in [PathBuf::from(r"C:\TOOL\agent-fleet-upgrade"), std::env::temp_dir()] {
            let resolved = resolve_external_temp_dir(&cwd);
            assert!(
                !is_inside_or_same(&resolved, &resolve_lexical_path(&cwd)),
                "{resolved:?} must be outside {cwd:?}"
            );
        }
    }

    #[test]
    fn decodes_model_events_and_skips_empty_model() {
        assert_eq!(
            event(r#"{"type":"model","model":"tokenharbor/deepseek-v4.1-flash:free","effort":"high"}"#),
            DshEvent::Model {
                model: "tokenharbor/deepseek-v4.1-flash:free".to_string(),
                effort: Some("high".to_string()),
            }
        );
        assert_eq!(
            event(r#"{"type":"model","model":"deepseek-chat"}"#),
            DshEvent::Model { model: "deepseek-chat".to_string(), effort: None }
        );
        for raw in [
            r#"{"type":"model","model":""}"#,
            r#"{"type":"model","model":"   ","effort":"low"}"#,
            r#"{"type":"model","effort":"high"}"#,
        ] {
            assert_eq!(event(raw), DshEvent::Unknown(serde_json::from_str(raw).unwrap()));
        }
    }

    #[test]
    fn decodes_quota_errors_before_system_and_agent() {
        let quota_phrases = [
            "HTTP 402 payment required",
            "402",
            "no active plan for this account",
            "insufficient_quota on billing account",
            "Quota Exceeded for today",
            "key_pool_exhausted in upstream pool",
            "You are out of credits",
            "Your credit balance is too low",
            "429: rate limit reached for this workspace",
            "You\u{2019}ve hit your usage limit",
        ];
        for phrase in quota_phrases {
            let line = serde_json::json!({
                "type": "final",
                "sessionId": "session-abc",
                "finishReason": "error",
                "error": phrase,
                "errorCode": "SERVER"
            })
            .to_string();
            assert_eq!(
                event(&line),
                DshEvent::Error { category: "quota".to_string(), text: phrase.to_string() },
                "quota must outrank system/agent for: {phrase}"
            );

            let reason_line = serde_json::json!({
                "type": "final",
                "reason": {
                    "kind": "error",
                    "error": {
                        "code": "TOOL",
                        "message": phrase
                    }
                }
            })
            .to_string();
            assert_eq!(
                event(&reason_line),
                DshEvent::Error { category: "quota".to_string(), text: phrase.to_string() },
                "final reason error must classify quota before agent for: {phrase}"
            );
        }

        // Transient 503 / bare 429 provider issues stay `system`, not `quota`.
        assert_eq!(
            event(r#"{"type":"final","finishReason":"error","error":"503: key-pool[th]: all keys exhausted or cooling"}"#),
            DshEvent::Error {
                category: "system".to_string(),
                text: "503: key-pool[th]: all keys exhausted or cooling".to_string(),
            }
        );
        assert_eq!(
            event(r#"{"type":"final","finishReason":"error","error":"HTTP 429 from provider"}"#),
            DshEvent::Error {
                category: "system".to_string(),
                text: "HTTP 429 from provider".to_string(),
            }
        );
    }

    #[test]
    fn parses_real_dsh_smoke_jsonl_without_double_counting_usage() {
        let raw = include_str!("../../../../test/fixtures/renew/dsh-real-smoke.jsonl");
        let events: Vec<DshEvent> =
            raw.lines().filter_map(|line| parse_dsh_event_line(line).unwrap()).collect();
        assert_eq!(events.len(), 8);

        let mut sessions = Vec::new();
        let mut models = Vec::new();
        let mut deduped_messages = Vec::new();
        let mut last_message: Option<String> = None;
        let mut usage_count = 0usize;
        let mut total_input = 0u64;
        let mut total_cached = 0u64;
        let mut total_output = 0u64;
        let mut unknown_count = 0usize;

        for ev in events {
            match ev {
                DshEvent::Session(id) => sessions.push(id),
                DshEvent::Model { model, effort } => models.push((model, effort)),
                DshEvent::Message(text) => {
                    if last_message.as_deref() != Some(text.as_str()) {
                        last_message = Some(text.clone());
                        deduped_messages.push(text);
                    }
                }
                DshEvent::Usage { input_tokens, cached_tokens, output_tokens, cost_usd } => {
                    assert_eq!(cost_usd, None);
                    usage_count += 1;
                    total_input += input_tokens;
                    total_cached += cached_tokens;
                    total_output += output_tokens;
                }
                DshEvent::Unknown(_) => unknown_count += 1,
                other => panic!("unexpected event in dsh-real-smoke.jsonl: {other:?}"),
            }
        }

        assert_eq!(sessions, vec!["session-p1-smoke-1"]);
        assert_eq!(models, vec![("local-test/fast".to_string(), None)]);
        assert_eq!(deduped_messages, vec!["LOCAL fast: P1_SPIKE_LOCAL"]);
        assert_eq!(usage_count, 1);
        assert_eq!(total_input, 64);
        assert_eq!(total_cached, 0);
        assert_eq!(total_output, 12);
        assert_eq!(unknown_count, 3);
    }
}