//! Pure Rust `fleet` CLI binary (`cli/fleet.ts` + `cli/eval.ts` + `cli/client.ts`).

mod client;
mod format;
mod jobs;
mod ops;
mod review;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::env;

use anyhow::{Result, anyhow, bail};

use crate::client::{ApiError, print_json};
use crate::format::{
    duration, parse_finite_score, parse_measured_at, parse_nonnegative_integer, parse_review_score,
};

const DEFAULT_WAIT_TIMEOUT_MS: u64 = 30 * 60_000;
const DEFAULT_LOG_TAIL: u64 = 50;

// ---------------------------------------------------------------------------
// CLI Argument Parser (Commander-compatible, global --json anywhere)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum FleetCommand {
    Help(Option<String>),
    PlanCreate {
        name: String,
        repo: String,
        base: Option<String>,
        deps: Option<String>,
    },
    PlanList,
    Run {
        plan: String,
        agent: String,
        title: String,
        brief: Option<String>,
        brief_text: Option<String>,
        check: Option<String>,
        model: Option<String>,
        thinking: Option<String>,
        command_policy: Option<String>,
        allow_command: Vec<String>,
        deps: Option<String>,
        timeout: Option<String>,
        allow_read: Vec<String>,
        retry_on_quota: bool,
    },
    Wait {
        ids: Vec<String>,
        timeout_ms: u64,
        any: bool,
    },
    Result {
        id: String,
    },
    Log {
        id: String,
        tail: u64,
        follow: bool,
    },
    Diff {
        id: String,
        stat: bool,
    },
    Retry {
        id: String,
        is_continue: bool,
        agent: Option<String>,
        note: String,
        model: Option<String>,
        thinking: Option<String>,
        command_policy: Option<String>,
        allow_command: Vec<String>,
        no_session: bool,
        timeout: Option<String>,
        allow_read: Vec<String>,
        retry_on_quota: bool,
    },
    Stop {
        id: String,
    },
    Discard {
        id: String,
    },
    Merge {
        id: String,
        force: bool,
        allow_dirty_unrelated: bool,
    },
    List {
        plan: Option<String>,
        status: Option<String>,
    },
    Doctor,
    Connection,
    Connect {
        auto: bool,
        shell: String,
    },
    Review {
        task_id: String,
        verdict: String,
        score: Option<f64>,
        defects: Option<u64>,
        category: Option<String>,
        note: Option<String>,
        run: Option<String>,
    },
    Reviews {
        model: Option<String>,
    },
    BenchAdd {
        model: String,
        benchmark: String,
        score: f64,
        source: String,
        scale: Option<String>,
        url: Option<String>,
        at: Option<u64>,
        evaluator: Option<String>,
        task: Option<String>,
        note: Option<String>,
        agent: Option<String>,
        provider: Option<String>,
    },
    BenchImport {
        file: String,
    },
    BenchList {
        model: Option<String>,
    },
    DbCheck,
    DbBackup,
    DbRepair {
        yes: bool,
    },
    ProfileImport {
        src: String,
        to: Option<String>,
        dry_run: bool,
    },
    ProfileBackup {
        data_dir: Option<String>,
    },
    ProfileVerify {
        dir: Option<String>,
    },
    ProfileRollback {
        manifest: String,
        dry_run: bool,
    },
    Ui,
    ServerRun,
    ServerStop,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ParsedCli {
    pub(crate) json: bool,
    pub(crate) command: FleetCommand,
}

enum OptKind {
    Bool,
    Value,
}

struct OptScan {
    json: bool,
    help: bool,
    positionals: Vec<String>,
    flags: BTreeMap<String, bool>,
    values: BTreeMap<String, Vec<String>>,
}

fn scan_args<F>(tokens: &[String], initial_json: bool, initial_help: bool, spec: F) -> Result<OptScan>
where
    F: Fn(&str) -> Option<OptKind>,
{
    let mut json = initial_json;
    let mut help = initial_help;
    let mut positionals = Vec::new();
    let mut flags = BTreeMap::new();
    let mut values: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut end_of_opts = false;
    let mut i = 0;

    while i < tokens.len() {
        let tok = &tokens[i];
        if end_of_opts {
            positionals.push(tok.clone());
            i += 1;
            continue;
        }
        if tok == "--" {
            end_of_opts = true;
            i += 1;
            continue;
        }
        if tok == "--json" {
            json = true;
            i += 1;
            continue;
        }
        if tok == "--help" || tok == "-h" {
            help = true;
            i += 1;
            continue;
        }
        if tok.starts_with("--") {
            let (name, inline) = match tok.split_once('=') {
                Some((n, v)) => (n, Some(v)),
                None => (tok.as_str(), None),
            };
            match spec(name) {
                Some(OptKind::Bool) => {
                    if inline.is_some() {
                        bail!("Option {name} does not take a value.");
                    }
                    flags.insert(name.to_string(), true);
                    i += 1;
                }
                Some(OptKind::Value) => {
                    let val = if let Some(v) = inline {
                        v.to_string()
                    } else {
                        i += 1;
                        tokens
                            .get(i)
                            .ok_or_else(|| anyhow!("Option {name} argument missing"))?
                            .clone()
                    };
                    values.entry(name.to_string()).or_default().push(val);
                    i += 1;
                }
                None => bail!("Unknown option: {name}"),
            }
            continue;
        }
        if tok.starts_with('-') && tok.len() > 1 {
            bail!("Unknown option: {tok}");
        }
        positionals.push(tok.clone());
        i += 1;
    }

    Ok(OptScan {
        json,
        help,
        positionals,
        flags,
        values,
    })
}

impl OptScan {
    fn flag(&self, name: &str) -> bool {
        self.flags.get(name).copied().unwrap_or(false)
    }

    fn opt(&self, name: &str) -> Option<String> {
        self.values.get(name).and_then(|v| v.last().cloned())
    }

    fn required_opt(&self, name: &str) -> Result<String> {
        self.opt(name)
            .ok_or_else(|| anyhow!("required option '{name}' not specified"))
    }

    fn multi_opt(&self, name: &str) -> Vec<String> {
        self.values.get(name).cloned().unwrap_or_default()
    }
}

fn validate_choice<'a>(opt_name: &str, value: &'a str, allowed: &[&str]) -> Result<&'a str> {
    if allowed.contains(&value) {
        Ok(value)
    } else {
        bail!(
            "option '{opt_name}' argument '{value}' is invalid. Allowed choices are {}.",
            allowed.join(", ")
        )
    }
}

fn require_exact_pos<'a>(pos: &'a [String], count: usize, usage: &str) -> Result<&'a [String]> {
    if pos.len() < count {
        bail!("missing required argument: {usage}");
    }
    if pos.len() > count {
        bail!("too many arguments for {usage}");
    }
    Ok(pos)
}

fn take_global_prefix<'a>(
    tokens: &'a [String],
    json: &mut bool,
    help: &mut bool,
) -> &'a [String] {
    let mut idx = 0;
    while idx < tokens.len() {
        match tokens[idx].as_str() {
            "--json" => {
                *json = true;
                idx += 1;
            }
            "--help" | "-h" => {
                *help = true;
                idx += 1;
            }
            _ => break,
        }
    }
    &tokens[idx..]
}

pub(crate) fn parse_cli(raw_args: &[String]) -> Result<ParsedCli> {
    let mut json = false;
    let mut help = false;
    let mut rest = take_global_prefix(raw_args, &mut json, &mut help);

    if rest.is_empty() {
        if help {
            return Ok(ParsedCli {
                json,
                command: FleetCommand::Help(None),
            });
        }
        bail!("{}", help_text(None));
    }

    let cmd = rest[0].as_str();
    rest = &rest[1..];

    if cmd == "help" {
        return Ok(ParsedCli {
            json,
            command: FleetCommand::Help(rest.first().cloned()),
        });
    }

    // Two-level command groups: plan, bench, db, profile, server
    match cmd {
        "plan" => {
            rest = take_global_prefix(rest, &mut json, &mut help);
            let sub = rest.first().map(String::as_str);
            if sub.is_none() || sub.is_some_and(|s| s.starts_with('-')) {
                if help {
                    return Ok(ParsedCli {
                        json,
                        command: FleetCommand::Help(Some("plan".into())),
                    });
                }
                bail!("{}", help_text(Some("plan")));
            }
            let sub = sub.unwrap();
            rest = &rest[1..];
            match sub {
                "create" => {
                    let scan = scan_args(rest, json, help, |f| match f {
                        "--repo" | "--base" | "--deps" => Some(OptKind::Value),
                        _ => None,
                    })?;
                    if scan.help {
                        return Ok(ParsedCli {
                            json: scan.json,
                            command: FleetCommand::Help(Some("plan create".into())),
                        });
                    }
                    let pos = require_exact_pos(&scan.positionals, 1, "plan create <name>")?;
                    let repo = scan.required_opt("--repo")?;
                    let base = scan.opt("--base");
                    let deps = match scan.opt("--deps") {
                        Some(d) => {
                            validate_choice("--deps", &d, &["link", "copy", "install", "none"])?;
                            Some(d)
                        }
                        None => None,
                    };
                    Ok(ParsedCli {
                        json: scan.json,
                        command: FleetCommand::PlanCreate {
                            name: pos[0].clone(),
                            repo,
                            base,
                            deps,
                        },
                    })
                }
                "list" => {
                    let scan = scan_args(rest, json, help, |_| None)?;
                    if scan.help {
                        return Ok(ParsedCli {
                            json: scan.json,
                            command: FleetCommand::Help(Some("plan list".into())),
                        });
                    }
                    require_exact_pos(&scan.positionals, 0, "plan list")?;
                    Ok(ParsedCli {
                        json: scan.json,
                        command: FleetCommand::PlanList,
                    })
                }
                other => bail!("unknown command 'plan {other}'"),
            }
        }
        "bench" => {
            rest = take_global_prefix(rest, &mut json, &mut help);
            let sub = rest.first().map(String::as_str);
            if sub.is_none() || sub.is_some_and(|s| s.starts_with('-')) {
                if help {
                    return Ok(ParsedCli {
                        json,
                        command: FleetCommand::Help(Some("bench".into())),
                    });
                }
                bail!("{}", help_text(Some("bench")));
            }
            let sub = sub.unwrap();
            rest = &rest[1..];
            match sub {
                "add" => {
                    let scan = scan_args(rest, json, help, |f| match f {
                        "--model" | "--benchmark" | "--score" | "--scale" | "--source"
                        | "--url" | "--at" | "--evaluator" | "--task" | "--note" | "--agent"
                        | "--provider" => Some(OptKind::Value),
                        _ => None,
                    })?;
                    if scan.help {
                        return Ok(ParsedCli {
                            json: scan.json,
                            command: FleetCommand::Help(Some("bench add".into())),
                        });
                    }
                    require_exact_pos(&scan.positionals, 0, "bench add")?;
                    let model = scan.required_opt("--model")?;
                    let benchmark = scan.required_opt("--benchmark")?;
                    let score_raw = scan.required_opt("--score")?;
                    let score = parse_finite_score(&score_raw)?;
                    let source = scan.required_opt("--source")?;
                    validate_choice("--source", &source, &["local", "web"])?;
                    let at = match scan.opt("--at") {
                        Some(raw) => Some(parse_measured_at(&raw)?),
                        None => None,
                    };
                    Ok(ParsedCli {
                        json: scan.json,
                        command: FleetCommand::BenchAdd {
                            model,
                            benchmark,
                            score,
                            source,
                            scale: scan.opt("--scale"),
                            url: scan.opt("--url"),
                            at,
                            evaluator: scan.opt("--evaluator"),
                            task: scan.opt("--task"),
                            note: scan.opt("--note"),
                            agent: scan.opt("--agent"),
                            provider: scan.opt("--provider"),
                        },
                    })
                }
                "import" => {
                    let scan = scan_args(rest, json, help, |_| None)?;
                    if scan.help {
                        return Ok(ParsedCli {
                            json: scan.json,
                            command: FleetCommand::Help(Some("bench import".into())),
                        });
                    }
                    let pos = require_exact_pos(&scan.positionals, 1, "bench import <file>")?;
                    Ok(ParsedCli {
                        json: scan.json,
                        command: FleetCommand::BenchImport {
                            file: pos[0].clone(),
                        },
                    })
                }
                "list" => {
                    let scan = scan_args(rest, json, help, |f| match f {
                        "--model" => Some(OptKind::Value),
                        _ => None,
                    })?;
                    if scan.help {
                        return Ok(ParsedCli {
                            json: scan.json,
                            command: FleetCommand::Help(Some("bench list".into())),
                        });
                    }
                    require_exact_pos(&scan.positionals, 0, "bench list")?;
                    Ok(ParsedCli {
                        json: scan.json,
                        command: FleetCommand::BenchList {
                            model: scan.opt("--model"),
                        },
                    })
                }
                other => bail!("unknown command 'bench {other}'"),
            }
        }
        "db" => {
            rest = take_global_prefix(rest, &mut json, &mut help);
            let sub = rest.first().map(String::as_str);
            if sub.is_none() || sub.is_some_and(|s| s.starts_with('-')) {
                if help {
                    return Ok(ParsedCli {
                        json,
                        command: FleetCommand::Help(Some("db".into())),
                    });
                }
                bail!("{}", help_text(Some("db")));
            }
            let sub = sub.unwrap();
            rest = &rest[1..];
            match sub {
                "check" => {
                    let scan = scan_args(rest, json, help, |_| None)?;
                    if scan.help {
                        return Ok(ParsedCli {
                            json: scan.json,
                            command: FleetCommand::Help(Some("db check".into())),
                        });
                    }
                    require_exact_pos(&scan.positionals, 0, "db check")?;
                    Ok(ParsedCli {
                        json: scan.json,
                        command: FleetCommand::DbCheck,
                    })
                }
                "backup" => {
                    let scan = scan_args(rest, json, help, |_| None)?;
                    if scan.help {
                        return Ok(ParsedCli {
                            json: scan.json,
                            command: FleetCommand::Help(Some("db backup".into())),
                        });
                    }
                    require_exact_pos(&scan.positionals, 0, "db backup")?;
                    Ok(ParsedCli {
                        json: scan.json,
                        command: FleetCommand::DbBackup,
                    })
                }
                "repair" => {
                    let scan = scan_args(rest, json, help, |f| match f {
                        "--yes" => Some(OptKind::Bool),
                        _ => None,
                    })?;
                    if scan.help {
                        return Ok(ParsedCli {
                            json: scan.json,
                            command: FleetCommand::Help(Some("db repair".into())),
                        });
                    }
                    require_exact_pos(&scan.positionals, 0, "db repair")?;
                    Ok(ParsedCli {
                        json: scan.json,
                        command: FleetCommand::DbRepair {
                            yes: scan.flag("--yes"),
                        },
                    })
                }
                other => bail!("unknown command 'db {other}'"),
            }
        }
        "profile" => {
            rest = take_global_prefix(rest, &mut json, &mut help);
            let sub = rest.first().map(String::as_str);
            if sub.is_none() || sub.is_some_and(|s| s.starts_with('-')) {
                if help {
                    return Ok(ParsedCli {
                        json,
                        command: FleetCommand::Help(Some("profile".into())),
                    });
                }
                bail!("{}", help_text(Some("profile")));
            }
            let sub = sub.unwrap();
            rest = &rest[1..];
            match sub {
                "import" => {
                    let scan = scan_args(rest, json, help, |f| match f {
                        "--to" => Some(OptKind::Value),
                        "--dry-run" => Some(OptKind::Bool),
                        _ => None,
                    })?;
                    if scan.help {
                        return Ok(ParsedCli {
                            json: scan.json,
                            command: FleetCommand::Help(Some("profile import".into())),
                        });
                    }
                    let pos = require_exact_pos(&scan.positionals, 1, "profile import <src>")?;
                    Ok(ParsedCli {
                        json: scan.json,
                        command: FleetCommand::ProfileImport {
                            src: pos[0].clone(),
                            to: scan.opt("--to"),
                            dry_run: scan.flag("--dry-run"),
                        },
                    })
                }
                "backup" => {
                    let scan = scan_args(rest, json, help, |f| match f {
                        "--data-dir" => Some(OptKind::Value),
                        _ => None,
                    })?;
                    if scan.help {
                        return Ok(ParsedCli {
                            json: scan.json,
                            command: FleetCommand::Help(Some("profile backup".into())),
                        });
                    }
                    require_exact_pos(&scan.positionals, 0, "profile backup")?;
                    Ok(ParsedCli {
                        json: scan.json,
                        command: FleetCommand::ProfileBackup {
                            data_dir: scan.opt("--data-dir"),
                        },
                    })
                }
                "verify" => {
                    let scan = scan_args(rest, json, help, |_| None)?;
                    if scan.help {
                        return Ok(ParsedCli {
                            json: scan.json,
                            command: FleetCommand::Help(Some("profile verify".into())),
                        });
                    }
                    if scan.positionals.len() > 1 {
                        bail!("too many arguments for profile verify [<dir>]");
                    }
                    Ok(ParsedCli {
                        json: scan.json,
                        command: FleetCommand::ProfileVerify {
                            dir: scan.positionals.first().cloned(),
                        },
                    })
                }
                "rollback" => {
                    let scan = scan_args(rest, json, help, |f| match f {
                        "--manifest" => Some(OptKind::Value),
                        "--dry-run" => Some(OptKind::Bool),
                        _ => None,
                    })?;
                    if scan.help {
                        return Ok(ParsedCli {
                            json: scan.json,
                            command: FleetCommand::Help(Some("profile rollback".into())),
                        });
                    }
                    require_exact_pos(&scan.positionals, 0, "profile rollback --manifest <file>")?;
                    let manifest = scan.required_opt("--manifest")?;
                    Ok(ParsedCli {
                        json: scan.json,
                        command: FleetCommand::ProfileRollback {
                            manifest,
                            dry_run: scan.flag("--dry-run"),
                        },
                    })
                }
                other => bail!("unknown command 'profile {other}'"),
            }
        }
        "server" => {
            rest = take_global_prefix(rest, &mut json, &mut help);
            if rest.first().map(String::as_str) == Some("stop") {
                let scan = scan_args(&rest[1..], json, help, |_| None)?;
                if scan.help {
                    return Ok(ParsedCli {
                        json: scan.json,
                        command: FleetCommand::Help(Some("server stop".into())),
                    });
                }
                require_exact_pos(&scan.positionals, 0, "server stop")?;
                return Ok(ParsedCli {
                    json: scan.json,
                    command: FleetCommand::ServerStop,
                });
            }
            let scan = scan_args(rest, json, help, |_| None)?;
            if scan.help {
                return Ok(ParsedCli {
                    json: scan.json,
                    command: FleetCommand::Help(Some("server".into())),
                });
            }
            require_exact_pos(&scan.positionals, 0, "server")?;
            Ok(ParsedCli {
                json: scan.json,
                command: FleetCommand::ServerRun,
            })
        }
        "run" => {
            let scan = scan_args(rest, json, help, |f| match f {
                "--plan" | "--agent" | "--title" | "--brief" | "--brief-text" | "--check"
                | "--model" | "--thinking" | "--command-policy" | "--allow-command"
                | "--deps" | "--timeout" | "--allow-read" => Some(OptKind::Value),
                "--retry-on-quota" => Some(OptKind::Bool),
                _ => None,
            })?;
            if scan.help {
                return Ok(ParsedCli {
                    json: scan.json,
                    command: FleetCommand::Help(Some("run".into())),
                });
            }
            require_exact_pos(&scan.positionals, 0, "run")?;
            let plan = scan.required_opt("--plan")?;
            let agent = scan.required_opt("--agent")?;
            let title = scan.required_opt("--title")?;
            let brief = scan.opt("--brief");
            let brief_text = scan.opt("--brief-text");
            if brief.is_some() && brief_text.is_some() {
                bail!("error: option '--brief <file>' cannot be used with option '--brief-text <text>'");
            }
            if brief.is_none() && brief_text.is_none() {
                bail!("Provide --brief <file> or --brief-text <text>");
            }
            let command_policy = match scan.opt("--command-policy") {
                Some(p) => {
                    validate_choice("--command-policy", &p, &["ask", "check-only", "auto"])?;
                    Some(p)
                }
                None => None,
            };
            let deps = match scan.opt("--deps") {
                Some(d) => {
                    validate_choice("--deps", &d, &["link", "copy", "install", "none"])?;
                    Some(d)
                }
                None => None,
            };
            Ok(ParsedCli {
                json: scan.json,
                command: FleetCommand::Run {
                    plan,
                    agent,
                    title,
                    brief,
                    brief_text,
                    check: scan.opt("--check"),
                    model: scan.opt("--model"),
                    thinking: scan.opt("--thinking"),
                    command_policy,
                    allow_command: scan.multi_opt("--allow-command"),
                    deps,
                    timeout: scan.opt("--timeout"),
                    allow_read: scan.multi_opt("--allow-read"),
                    retry_on_quota: scan.flag("--retry-on-quota"),
                },
            })
        }
        "wait" => {
            let scan = scan_args(rest, json, help, |f| match f {
                "--timeout" => Some(OptKind::Value),
                "--any" => Some(OptKind::Bool),
                _ => None,
            })?;
            if scan.help {
                return Ok(ParsedCli {
                    json: scan.json,
                    command: FleetCommand::Help(Some("wait".into())),
                });
            }
            if scan.positionals.is_empty() {
                bail!("missing required argument 'ids'");
            }
            let timeout_ms = match scan.opt("--timeout") {
                Some(raw) => duration(&raw)?,
                None => DEFAULT_WAIT_TIMEOUT_MS,
            };
            let any = scan.flag("--any");
            Ok(ParsedCli {
                json: scan.json,
                command: FleetCommand::Wait {
                    ids: scan.positionals,
                    timeout_ms,
                    any,
                },
            })
        }
        "result" => {
            let scan = scan_args(rest, json, help, |_| None)?;
            if scan.help {
                return Ok(ParsedCli {
                    json: scan.json,
                    command: FleetCommand::Help(Some("result".into())),
                });
            }
            let pos = require_exact_pos(&scan.positionals, 1, "result <id>")?;
            Ok(ParsedCli {
                json: scan.json,
                command: FleetCommand::Result { id: pos[0].clone() },
            })
        }
        "log" => {
            let scan = scan_args(rest, json, help, |f| match f {
                "--tail" => Some(OptKind::Value),
                "--follow" => Some(OptKind::Bool),
                _ => None,
            })?;
            if scan.help {
                return Ok(ParsedCli {
                    json: scan.json,
                    command: FleetCommand::Help(Some("log".into())),
                });
            }
            let pos = require_exact_pos(&scan.positionals, 1, "log <id>")?;
            let tail = match scan.opt("--tail") {
                Some(raw) => parse_nonnegative_integer(&raw, "Expected a nonnegative integer.")?,
                None => DEFAULT_LOG_TAIL,
            };
            Ok(ParsedCli {
                json: scan.json,
                command: FleetCommand::Log {
                    id: pos[0].clone(),
                    tail,
                    follow: scan.flag("--follow"),
                },
            })
        }
        "diff" => {
            let scan = scan_args(rest, json, help, |f| match f {
                "--stat" => Some(OptKind::Bool),
                _ => None,
            })?;
            if scan.help {
                return Ok(ParsedCli {
                    json: scan.json,
                    command: FleetCommand::Help(Some("diff".into())),
                });
            }
            let pos = require_exact_pos(&scan.positionals, 1, "diff <id>")?;
            Ok(ParsedCli {
                json: scan.json,
                command: FleetCommand::Diff {
                    id: pos[0].clone(),
                    stat: scan.flag("--stat"),
                },
            })
        }
        "retry" | "continue" => {
            let is_continue = cmd == "continue";
            let scan = scan_args(rest, json, help, |f| match f {
                "--agent" | "--note" | "--model" | "--thinking" | "--command-policy"
                | "--allow-command" | "--timeout" | "--allow-read" => Some(OptKind::Value),
                "--no-session" | "--retry-on-quota" => Some(OptKind::Bool),
                _ => None,
            })?;
            if scan.help {
                return Ok(ParsedCli {
                    json: scan.json,
                    command: FleetCommand::Help(Some(cmd.into())),
                });
            }
            let pos = require_exact_pos(&scan.positionals, 1, &format!("{cmd} <id>"))?;
            let note = scan.required_opt("--note")?;
            let command_policy = match scan.opt("--command-policy") {
                Some(p) => {
                    validate_choice("--command-policy", &p, &["ask", "check-only", "auto"])?;
                    Some(p)
                }
                None => None,
            };
            Ok(ParsedCli {
                json: scan.json,
                command: FleetCommand::Retry {
                    id: pos[0].clone(),
                    is_continue,
                    agent: scan.opt("--agent"),
                    note,
                    model: scan.opt("--model"),
                    thinking: scan.opt("--thinking"),
                    command_policy,
                    allow_command: scan.multi_opt("--allow-command"),
                    no_session: scan.flag("--no-session"),
                    timeout: scan.opt("--timeout"),
                    allow_read: scan.multi_opt("--allow-read"),
                    retry_on_quota: scan.flag("--retry-on-quota"),
                },
            })
        }
        "stop" => {
            let scan = scan_args(rest, json, help, |_| None)?;
            if scan.help {
                return Ok(ParsedCli {
                    json: scan.json,
                    command: FleetCommand::Help(Some("stop".into())),
                });
            }
            let pos = require_exact_pos(&scan.positionals, 1, "stop <id>")?;
            Ok(ParsedCli {
                json: scan.json,
                command: FleetCommand::Stop { id: pos[0].clone() },
            })
        }
        "discard" => {
            let scan = scan_args(rest, json, help, |_| None)?;
            if scan.help {
                return Ok(ParsedCli {
                    json: scan.json,
                    command: FleetCommand::Help(Some("discard".into())),
                });
            }
            let pos = require_exact_pos(&scan.positionals, 1, "discard <id>")?;
            Ok(ParsedCli {
                json: scan.json,
                command: FleetCommand::Discard { id: pos[0].clone() },
            })
        }
        "merge" => {
            let scan = scan_args(rest, json, help, |f| match f {
                "--force" | "--allow-dirty-unrelated" => Some(OptKind::Bool),
                _ => None,
            })?;
            if scan.help {
                return Ok(ParsedCli {
                    json: scan.json,
                    command: FleetCommand::Help(Some("merge".into())),
                });
            }
            let pos = require_exact_pos(&scan.positionals, 1, "merge <id>")?;
            Ok(ParsedCli {
                json: scan.json,
                command: FleetCommand::Merge {
                    id: pos[0].clone(),
                    force: scan.flag("--force"),
                    allow_dirty_unrelated: scan.flag("--allow-dirty-unrelated"),
                },
            })
        }
        "list" => {
            let scan = scan_args(rest, json, help, |f| match f {
                "--plan" | "--status" => Some(OptKind::Value),
                _ => None,
            })?;
            if scan.help {
                return Ok(ParsedCli {
                    json: scan.json,
                    command: FleetCommand::Help(Some("list".into())),
                });
            }
            require_exact_pos(&scan.positionals, 0, "list")?;
            Ok(ParsedCli {
                json: scan.json,
                command: FleetCommand::List {
                    plan: scan.opt("--plan"),
                    status: scan.opt("--status"),
                },
            })
        }
        "doctor" => {
            let scan = scan_args(rest, json, help, |_| None)?;
            if scan.help {
                return Ok(ParsedCli {
                    json: scan.json,
                    command: FleetCommand::Help(Some("doctor".into())),
                });
            }
            require_exact_pos(&scan.positionals, 0, "doctor")?;
            Ok(ParsedCli {
                json: scan.json,
                command: FleetCommand::Doctor,
            })
        }
        "connection" => {
            let scan = scan_args(rest, json, help, |_| None)?;
            if scan.help {
                return Ok(ParsedCli {
                    json: scan.json,
                    command: FleetCommand::Help(Some("connection".into())),
                });
            }
            require_exact_pos(&scan.positionals, 0, "connection")?;
            Ok(ParsedCli {
                json: scan.json,
                command: FleetCommand::Connection,
            })
        }
        "connect" => {
            let scan = scan_args(rest, json, help, |f| match f {
                "--auto" => Some(OptKind::Bool),
                "--shell" => Some(OptKind::Value),
                _ => None,
            })?;
            if scan.help {
                return Ok(ParsedCli {
                    json: scan.json,
                    command: FleetCommand::Help(Some("connect".into())),
                });
            }
            require_exact_pos(&scan.positionals, 0, "connect")?;
            let shell = match scan.opt("--shell") {
                Some(s) => {
                    validate_choice("--shell", &s, &["powershell", "bash", "cmd"])?;
                    s
                }
                None => "powershell".to_string(),
            };
            Ok(ParsedCli {
                json: scan.json,
                command: FleetCommand::Connect {
                    auto: scan.flag("--auto"),
                    shell,
                },
            })
        }
        "review" => {
            let scan = scan_args(rest, json, help, |f| match f {
                "--score" | "--defects" | "--verdict" | "--category" | "--note" | "--run" => {
                    Some(OptKind::Value)
                }
                _ => None,
            })?;
            if scan.help {
                return Ok(ParsedCli {
                    json: scan.json,
                    command: FleetCommand::Help(Some("review".into())),
                });
            }
            let pos = require_exact_pos(&scan.positionals, 1, "review <taskId>")?;
            let verdict = scan.required_opt("--verdict")?;
            validate_choice("--verdict", &verdict, &["pass", "partial", "fail"])?;
            let score = match scan.opt("--score") {
                Some(raw) => Some(parse_review_score(&raw)?),
                None => None,
            };
            let defects = match scan.opt("--defects") {
                Some(raw) => Some(parse_nonnegative_integer(
                    &raw,
                    "Defects must be a nonnegative integer.",
                )?),
                None => None,
            };
            Ok(ParsedCli {
                json: scan.json,
                command: FleetCommand::Review {
                    task_id: pos[0].clone(),
                    verdict,
                    score,
                    defects,
                    category: scan.opt("--category"),
                    note: scan.opt("--note"),
                    run: scan.opt("--run"),
                },
            })
        }
        "reviews" => {
            let scan = scan_args(rest, json, help, |f| match f {
                "--model" => Some(OptKind::Value),
                _ => None,
            })?;
            if scan.help {
                return Ok(ParsedCli {
                    json: scan.json,
                    command: FleetCommand::Help(Some("reviews".into())),
                });
            }
            require_exact_pos(&scan.positionals, 0, "reviews")?;
            Ok(ParsedCli {
                json: scan.json,
                command: FleetCommand::Reviews {
                    model: scan.opt("--model"),
                },
            })
        }
        "ui" => {
            let scan = scan_args(rest, json, help, |_| None)?;
            if scan.help {
                return Ok(ParsedCli {
                    json: scan.json,
                    command: FleetCommand::Help(Some("ui".into())),
                });
            }
            require_exact_pos(&scan.positionals, 0, "ui")?;
            Ok(ParsedCli {
                json: scan.json,
                command: FleetCommand::Ui,
            })
        }
        other => bail!("unknown command '{other}'"),
    }
}

fn help_text(topic: Option<&str>) -> String {
    match topic {
        Some("plan") => "\
Usage: fleet plan [options] [command]

Manage plans

Commands:
  create [options] <name>
  list"
            .to_string(),
        Some("bench") => "\
Usage: fleet bench [options] [command]

Manage local and published model benchmarks

Commands:
  add [options]
  import <file>
  list [options]"
            .to_string(),
        Some("db") => "\
Usage: fleet db [options] [command]

Check, back up or repair the local database (offline)

Commands:
  check
  backup
  repair [options]"
            .to_string(),
        Some("profile") => "\
Usage: fleet profile [options] [command]

Import, back up, verify or roll back a Fleet profile (offline)

Commands:
  import <src> [--to <dst>] [--dry-run]
  backup [--data-dir <dir>]
  verify [<dir>]
  rollback --manifest <file> [--dry-run]"
            .to_string(),
        Some("server") => "\
Usage: fleet server [options] [command]

Run the server in the foreground

Commands:
  stop"
            .to_string(),
        _ => "\
Usage: fleet [options] [command]

Dispatch and manage local coding agents

Options:
  --json                         Print the API JSON
  -h, --help                     display help for command

Commands:
  plan                           Manage plans
  run [options]
  wait [options] <ids...>
  result <id>
  log [options] <id>
  diff [options] <id>
  retry [options] <id>
  continue [options] <id>        Continue a finished task in the same session to preserve context
  stop <id>
  discard <id>
  merge [options] <id>
  list [options]
  doctor
  connection                     Show which Fleet session this CLI is connected to and verify the token
  connect [options]              Connect to a running Fleet server and print environment variables for this terminal
  review [options] <taskId>      Add or replace your review of a task run
  reviews [options]              List leader reviews
  bench                          Manage local and published model benchmarks
  db                             Check, back up or repair the local database (offline)
  profile                        Import, back up, verify or roll back a profile (offline)
  ui
  server                         Run the server in the foreground"
            .to_string(),
    }
}

fn execute(cli: ParsedCli) -> Result<i32> {
    let json_mode = cli.json;
    match cli.command {
        FleetCommand::Help(topic) => {
            println!("{}", help_text(topic.as_deref()));
            Ok(0)
        }
        FleetCommand::PlanCreate {
            name,
            repo,
            base,
            deps,
        } => jobs::plan_create(name, repo, base, deps, json_mode),
        FleetCommand::PlanList => jobs::plan_list(json_mode),
        FleetCommand::Run {
            plan,
            agent,
            title,
            brief,
            brief_text,
            check,
            model,
            thinking,
            command_policy,
            allow_command,
            deps,
            timeout,
            allow_read,
            retry_on_quota,
        } => jobs::run(
            jobs::RunArgs {
                plan,
                agent,
                title,
                brief,
                brief_text,
                check,
                model,
                thinking,
                command_policy,
                allow_command,
                deps,
                timeout,
                allow_read,
                retry_on_quota,
            },
            json_mode,
        ),
        FleetCommand::Wait {
            ids,
            timeout_ms,
            any,
        } => jobs::wait(ids, timeout_ms, any, json_mode),
        FleetCommand::Result { id } => jobs::result(id, json_mode),
        FleetCommand::Log { id, tail, follow } => jobs::log(id, tail, follow, json_mode),
        FleetCommand::Diff { id, stat } => jobs::diff(id, stat, json_mode),
        FleetCommand::Retry {
            id,
            is_continue,
            agent,
            note,
            model,
            thinking,
            command_policy,
            allow_command,
            no_session,
            timeout,
            allow_read,
            retry_on_quota,
        } => jobs::retry(
            jobs::RetryArgs {
                id,
                is_continue,
                agent,
                note,
                model,
                thinking,
                command_policy,
                allow_command,
                no_session,
                timeout,
                allow_read,
                retry_on_quota,
            },
            json_mode,
        ),
        FleetCommand::Stop { id } => jobs::stop(id, json_mode),
        FleetCommand::Discard { id } => jobs::discard(id, json_mode),
        FleetCommand::Merge {
            id,
            force,
            allow_dirty_unrelated,
        } => jobs::merge(id, force, allow_dirty_unrelated, json_mode),
        FleetCommand::List { plan, status } => jobs::list(plan, status, json_mode),
        FleetCommand::Doctor => ops::doctor(json_mode),
        FleetCommand::Connection => ops::connection(json_mode),
        FleetCommand::Connect { auto: _, shell } => ops::connect(shell, json_mode),
        FleetCommand::Review {
            task_id,
            verdict,
            score,
            defects,
            category,
            note,
            run,
        } => review::submit_review(
            review::ReviewArgs {
                task_id,
                verdict,
                score,
                defects,
                category,
                note,
                run,
            },
            json_mode,
        ),
        FleetCommand::Reviews { model } => review::list_reviews(model, json_mode),
        FleetCommand::BenchAdd {
            model,
            benchmark,
            score,
            source,
            scale,
            url,
            at,
            evaluator,
            task,
            note,
            agent,
            provider,
        } => review::bench_add(
            review::BenchAddArgs {
                model,
                benchmark,
                score,
                source,
                scale,
                url,
                at,
                evaluator,
                task,
                note,
                agent,
                provider,
            },
            json_mode,
        ),
        FleetCommand::BenchImport { file } => review::bench_import(file, json_mode),
        FleetCommand::BenchList { model } => review::bench_list(model, json_mode),
        FleetCommand::DbCheck => ops::db_check(json_mode),
        FleetCommand::DbBackup => ops::db_backup(json_mode),
        FleetCommand::DbRepair { yes } => ops::db_repair(yes, json_mode),
        FleetCommand::ProfileImport { src, to, dry_run } => {
            ops::profile_import(src, to, dry_run, json_mode)
        }
        FleetCommand::ProfileBackup { data_dir } => ops::profile_backup(data_dir, json_mode),
        FleetCommand::ProfileVerify { dir } => ops::profile_verify(dir, json_mode),
        FleetCommand::ProfileRollback { manifest, dry_run } => {
            ops::profile_rollback(manifest, dry_run, json_mode)
        }
        FleetCommand::Ui => ops::ui(json_mode),
        FleetCommand::ServerRun => ops::server_run(),
        FleetCommand::ServerStop => ops::server_stop(json_mode),
    }
}

fn main() {
    let raw_args: Vec<String> = env::args().skip(1).collect();
    let parsed = match parse_cli(&raw_args) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("{err}");
            std::process::exit(1);
        }
    };
    let json_mode = parsed.json;
    match execute(parsed) {
        Ok(code) => {
            if code != 0 {
                std::process::exit(code);
            }
        }
        Err(err) => {
            if json_mode && let Some(api_err) = err.downcast_ref::<ApiError>() {
                if print_json(&api_err.body).is_err() {
                    eprintln!("{api_err}");
                }
            } else {
                eprintln!("{err}");
            }
            std::process::exit(1);
        }
    }
}
