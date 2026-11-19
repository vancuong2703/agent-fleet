//! Per-run command/read permissions. Never mutate global agent settings.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Component, Path, PathBuf};
use crate::core::FleetError;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandOptions {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command_policy: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed_commands: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed_read_dirs: Option<Vec<String>>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandArgs { pub args: Vec<String>, pub rules: Vec<String> }

fn invalid(message: &str) -> FleetError { FleetError::bad_request(message) }
fn utf16_len(s: &str) -> usize { s.encode_utf16().count() }
fn single_line(s: &str) -> bool { !s.trim().is_empty() && utf16_len(s) <= 2000 && !s.contains(['\r','\n','\0']) }
fn dedup(values: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut result = Vec::new();
    for value in values { if !result.contains(&value) { result.push(value); } }
    result
}
pub fn validate_command_options<T: Serialize>(options: &T) -> Result<(), FleetError> {
    // Also accept raw JSON so malformed types are rejected before deserialization.
    let options = serde_json::to_value(options).map_err(|_| invalid("Invalid command options"))?;
    if options.get("commandPolicy").is_some_and(|p| !p.as_str().is_some_and(|p| matches!(p,"ask"|"check-only"|"auto"))) { return Err(invalid("Invalid command policy")); }
    if let Some(commands) = options.get("allowedCommands") {
        if !commands.as_array().is_some_and(|v| v.len() <= 64 && v.iter().all(|s| s.as_str().is_some_and(single_line))) {
            return Err(invalid("Allowed commands must be up to 64 nonempty single-line commands"));
        }
    }
    if let Some(dirs) = options.get("allowedReadDirs") { validate_allowed_read_dirs(dirs)?; }
    Ok(())
}
pub fn validate_allowed_read_dirs(dirs: &Value) -> Result<Vec<String>, FleetError> {
    if dirs.is_null() { return Ok(vec![]); }
    let Some(dirs) = dirs.as_array() else { return Err(invalid("Allowed read directories must be a list of paths")); };
    if dirs.len() > 64 { return Err(invalid("Allowed read directories must be up to 64 paths")); }
    let mut allowed = vec![];
    for dir in dirs {
        let Some(s) = dir.as_str().filter(|s| single_line(s) && !s.contains(['(',')','[',']'])) else {
            return Err(invalid("Allowed read directories must be up to 64 nonempty single-line paths"));
        };
        allowed.push(s.trim().to_owned());
    }
    Ok(dedup(allowed))
}
pub fn validate_agent_command_policy(agent: &str, policy: Option<&str>, commands: Option<&[String]>, read_dirs: &[String]) -> Result<(), FleetError> {
    if agent == "agy" { return Ok(()); }
    if !read_dirs.is_empty() { return Err(invalid("Extra read directories are currently supported by AGY only")); }
    let allowlist = commands.is_some_and(|c| !c.is_empty());
    if agent == "dsh" {
        if policy == Some("check-only") || allowlist { return Err(invalid("DSH supports ask and auto command policies without explicit allowlists")); }
    } else if policy.is_some_and(|p| p != "ask") || allowlist {
        return Err(invalid("Command approval policies are supported by AGY and DSH only"));
    }
    Ok(())
}

fn resolve(cwd: &str, value: &str) -> PathBuf {
    let path = Path::new(value);
    let joined = if path.is_absolute() { path.to_owned() } else { Path::new(cwd).join(path) };
    let mut result = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::CurDir => {},
            Component::ParentDir => { result.pop(); },
            c => result.push(c.as_os_str()),
        }
    }
    result
}
pub fn agy_command_args(args: &[String], options: &CommandOptions, check_cmd: Option<&str>, cwd: &str, repo_path: Option<&str>, read_dirs: Option<&[String]>) -> Result<CommandArgs, FleetError> {
    validate_command_options(options)?;
    let dirs = validate_allowed_read_dirs(&json!(read_dirs.or(options.allowed_read_dirs.as_deref()).unwrap_or(&[])))?;
    let mut rules = dedup(repo_path.into_iter().map(str::to_owned).chain(dirs).map(|dir| format!("read_file({})", resolve(cwd,&dir).to_string_lossy().replace('\\',"/"))));
    match options.command_policy.as_deref().unwrap_or("ask") {
        "auto" => rules.push("command(*)".into()),
        "check-only" => rules.extend(dedup(check_cmd.into_iter().map(str::to_owned).chain(options.allowed_commands.clone().unwrap_or_default()).filter(|s| !s.trim().is_empty()).map(|c| format!("command({c})")))),
        _ => {},
    }
    if rules.is_empty() { return Ok(CommandArgs { args: args.to_vec(), rules }); }
    let mut settings = serde_json::Map::new(); let mut remaining = vec![]; let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        let value = if arg == "--settings" {
            i += 1;
            Some(args.get(i).filter(|v| !v.is_empty()).ok_or_else(|| invalid("AGY --settings needs a value"))?.as_str())
        } else { arg.strip_prefix("--settings=") };
        if let Some(value) = value {
            let text = if value.trim_start().starts_with('{') { value.to_owned() } else {
                std::fs::read_to_string(resolve(cwd,value)).map_err(|e| invalid(&e.to_string()))?
            };
            let parsed: Value = serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text)).map_err(|e| invalid(&e.to_string()))?;
            let object = parsed.as_object().ok_or_else(|| invalid("AGY settings must be a JSON object"))?;
            settings.extend(object.clone());
        } else { remaining.push(arg.clone()); }
        i += 1;
    }
    let mut permissions = settings.get("permissions").and_then(Value::as_object).cloned().unwrap_or_default();
    let existing = permissions.get("allow").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned);
    let allow = dedup(existing.chain(rules.iter().cloned()));
    permissions.insert("allow".into(), json!(allow));
    settings.insert("permissions".into(), Value::Object(permissions));
    remaining.extend(["--settings".into(), Value::Object(settings).to_string()]);
    Ok(CommandArgs { args: remaining, rules })
}
pub fn dsh_command_args(args: &[String], options: &CommandOptions) -> CommandArgs {
    let mut result = CommandArgs { args: args.to_vec(), rules: vec![] };
    if options.command_policy.as_deref() == Some("auto") {
        result.args.extend(["--permission".into(),"danger-full-access".into()]);
        result.rules.push("danger-full-access".into());
    }
    result
}
pub fn has_dsh_full_access(args: &[String]) -> bool {
    let mut permission = None; let mut i = 0;
    while i < args.len() {
        if args[i] == "--permission" { if let Some(value) = args.get(i+1) { permission = Some(value.as_str()); i += 1; } }
        else if let Some(value) = args[i].strip_prefix("--permission=") { permission = Some(value); }
        i += 1;
    }
    permission == Some("danger-full-access")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::adapters::strings;
    #[test]
    fn session_settings_merge_and_dedupe() {
        let options = CommandOptions { command_policy: Some("check-only".into()), allowed_commands: Some(strings(&["npm test","node check.cjs"])), ..Default::default() };
        let result = agy_command_args(&strings(&["--settings",r#"{"theme":"dark","permissions":{"allow":["command(npm test)"],"deny":["command(forbidden)"]}}"#]), &options, Some("npm test"), r"C:\wt", Some(r"C:\main repo"), Some(&strings(&["C:/main repo",r"C:\shared docs"]))).unwrap();
        assert_eq!(result.rules, strings(&["read_file(C:/main repo)","read_file(C:/shared docs)","command(npm test)","command(node check.cjs)"]));
        let settings: Value = serde_json::from_str(result.args.last().unwrap()).unwrap();
        assert_eq!(settings["theme"],"dark"); assert_eq!(settings["permissions"]["allow"].as_array().unwrap().len(),4);
        assert_eq!(settings["permissions"]["deny"][0],"command(forbidden)");
    }
    #[test]
    fn validation_exact_errors_and_dsh_policy() {
        assert_eq!(validate_allowed_read_dirs(&json!("path")).unwrap_err().message,"Allowed read directories must be a list of paths");
        for value in [json!([""]),json!([42]),json!(["a(b)"]),json!(["a\nb"])] { assert_eq!(validate_allowed_read_dirs(&value).unwrap_err().message,"Allowed read directories must be up to 64 nonempty single-line paths"); }
        assert_eq!(validate_allowed_read_dirs(&json!([" a ","a","b"])).unwrap(), strings(&["a","b"]));
        assert!(validate_agent_command_policy("dsh",Some("auto"),None,&[]).is_ok());
        assert_eq!(validate_agent_command_policy("dsh",Some("check-only"),None,&[]).unwrap_err().message,"DSH supports ask and auto command policies without explicit allowlists");
        let options = CommandOptions { command_policy: Some("auto".into()), ..Default::default() };
        let args = dsh_command_args(&[],&options).args; assert!(has_dsh_full_access(&args));
        let mut args = args; args.push("--permission=workspace-write".into()); assert!(!has_dsh_full_access(&args));
        assert!(!has_dsh_full_access(&strings(&["--permission"])));
        for options in [json!({"commandPolicy":"invalid"}),json!({"commandPolicy":null})] { assert_eq!(validate_command_options(&options).unwrap_err().message,"Invalid command policy"); }
        for options in [json!({"allowedCommands":["a\nb"]}),json!({"allowedCommands":[42]}),json!({"allowedCommands":null}),json!({"allowedCommands":vec!["node";65]})] {
            assert_eq!(validate_command_options(&options).unwrap_err().message,"Allowed commands must be up to 64 nonempty single-line commands");
        }
        assert_eq!(validate_allowed_read_dirs(&json!(vec!["a";65])).unwrap_err().message,"Allowed read directories must be up to 64 paths");
        assert_eq!(validate_agent_command_policy("codex",Some("auto"),None,&[]).unwrap_err().message,"Command approval policies are supported by AGY and DSH only");
        assert_eq!(validate_agent_command_policy("dsh",None,None,&strings(&["a"])).unwrap_err().message,"Extra read directories are currently supported by AGY only");
    }
    #[test]
    fn contract_v2_command_permission_args() {
        let ask = agy_command_args(&[],&CommandOptions::default(),None,r"C:\worktree",Some(r"C:\main repo"),None).unwrap();
        assert_eq!(ask.args,strings(&["--settings",r#"{"permissions":{"allow":["read_file(C:/main repo)"]}}"#]));
        let check = CommandOptions { command_policy:Some("check-only".into()),allowed_commands:Some(strings(&["npx vitest run","npx tsc --noEmit"])),..Default::default() };
        let result = agy_command_args(&[],&check,Some("npx tsc --noEmit"),r"C:\worktree",None,None).unwrap();
        assert_eq!(result.args,strings(&["--settings",r#"{"permissions":{"allow":["command(npx tsc --noEmit)","command(npx vitest run)"]}}"#]));
        let auto = CommandOptions { command_policy:Some("auto".into()),..Default::default() };
        assert_eq!(agy_command_args(&[],&auto,None,r"C:\worktree",None,None).unwrap().args,strings(&["--settings",r#"{"permissions":{"allow":["command(*)"]}}"#]));
        assert_eq!(agy_command_args(&strings(&["--settings"]),&auto,None,r"C:\worktree",None,None).unwrap_err().message,"AGY --settings needs a value");
        let ask_args = strings(&["--settings","unreadable-file.json"]);
        assert_eq!(agy_command_args(&ask_args,&CommandOptions::default(),None,r"C:\worktree",None,None).unwrap().args,ask_args);
    }
    #[test]
    fn settings_relative_file_with_bom() {
        let cwd = std::env::current_dir().unwrap().join(".fleet-tmp").join(format!("permissions-{}",std::process::id()));
        std::fs::create_dir_all(&cwd).unwrap();
        let file = cwd.join("settings.json");
        std::fs::write(&file,"\u{feff}{\"permissions\":{\"allow\":[\"read_file(*)\"]}}").unwrap();
        let options = CommandOptions { command_policy: Some("auto".into()), ..Default::default() };
        let result = agy_command_args(&strings(&["--settings","settings.json"]),&options,None,&cwd.to_string_lossy(),None,None).unwrap();
        let settings: Value = serde_json::from_str(result.args.last().unwrap()).unwrap();
        assert_eq!(settings["permissions"]["allow"],json!(["read_file(*)","command(*)"]));
        // Only remove the exact fixture this test created.
        std::fs::remove_file(file).unwrap(); std::fs::remove_dir(cwd).unwrap();
    }
}
