//! CLI argument parsing, eval numeric/bench payload helpers, and smoke subcommands.

use crate::backend::Backend;
use crate::pages::common::current_epoch_ms;
use crate::terminal::{self, TerminalState};
#[cfg(windows)]
use agent_fleet_core::win_pty;
use anyhow::Result;
use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// Returns the value following CLI flag `name`, if present.
pub fn argument(name: &str) -> Option<String> {
    std::env::args().skip_while(|arg| arg != name).nth(1)
}

/// Returns whether CLI flag `name` is present in process arguments.
pub fn has_flag(name: &str) -> bool {
    std::env::args().any(|arg| arg == name)
}

/// Optional demo/screenshot capture flags controlling default expanded or launcher views.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DemoCaptureFlags {
    pub demo_expanded: bool,
    pub demo_launcher: bool,
}

/// Parses `--demo-expanded` and `--demo-launcher` from an argument sequence.
pub fn parse_demo_capture_flags<I, S>(args: I) -> DemoCaptureFlags
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut flags = DemoCaptureFlags::default();
    for arg in args {
        match arg.as_ref() {
            "--demo-expanded" => flags.demo_expanded = true,
            "--demo-launcher" => flags.demo_launcher = true,
            _ => {}
        }
    }
    flags
}

/// Reads `--demo-expanded` and `--demo-launcher` from `std::env::args()`.
pub fn demo_capture_flags() -> DemoCaptureFlags {
    parse_demo_capture_flags(std::env::args())
}

/// Normalizes optional `--detail-agent <id>` flag value.
pub fn normalize_detail_agent(raw: Option<String>) -> Option<String> {
    raw.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// Parses a required non-negative finite `f64` form input with localized errors.
pub fn parse_nonneg_f64(
    raw: &str,
    label_en: &str,
    label_vi: &str,
    english: bool,
) -> std::result::Result<f64, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(if english {
            format!("{label_en} is required.")
        } else {
            format!("Cần nhập {label_vi}.")
        });
    }
    let val = trimmed.parse::<f64>().map_err(|_| {
        if english {
            format!("{label_en} must be a valid number.")
        } else {
            format!("{label_vi} phải là số hợp lệ.")
        }
    })?;
    if !val.is_finite() || val < 0.0 {
        return Err(if english {
            format!("{label_en} must be >= 0.")
        } else {
            format!("{label_vi} phải >= 0.")
        });
    }
    Ok(val)
}

/// Parses an optional non-negative finite `f64` form input (empty -> `Ok(None)`).
pub fn parse_opt_nonneg_f64(
    raw: &str,
    label_en: &str,
    label_vi: &str,
    english: bool,
) -> std::result::Result<Option<f64>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    parse_nonneg_f64(trimmed, label_en, label_vi, english).map(Some)
}

/// Validates and builds the JSON payload for `POST /api/eval/bench`.
pub fn build_bench_payload(
    model: &str,
    benchmark: &str,
    score_raw: &str,
    scale_raw: &str,
    source_raw: &str,
    url_raw: &str,
    english: bool,
) -> std::result::Result<serde_json::Value, String> {
    let model = model.trim();
    let benchmark = benchmark.trim();
    if model.is_empty() || benchmark.is_empty() {
        return Err(if english {
            "Model and benchmark name are required.".into()
        } else {
            "Cần nhập model và tên benchmark.".into()
        });
    }
    let score = parse_nonneg_f64(score_raw, "Score", "Điểm", english)?;
    let source = match source_raw.trim() {
        "web" => "web",
        _ => "local",
    };
    let url = url_raw.trim();
    if source == "web" && !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err(if english {
            "Web benchmark requires a valid http(s) URL.".into()
        } else {
            "Điểm bench từ web bắt buộc có URL http:// hoặc https://.".into()
        });
    }
    let mut obj = serde_json::Map::new();
    obj.insert("model".into(), serde_json::Value::String(model.into()));
    obj.insert("benchmark".into(), serde_json::Value::String(benchmark.into()));
    obj.insert("score".into(), serde_json::json!(score));
    obj.insert("source".into(), serde_json::Value::String(source.into()));
    let scale = scale_raw.trim();
    if !scale.is_empty() {
        obj.insert("scale".into(), serde_json::Value::String(scale.into()));
    }
    if !url.is_empty() {
        obj.insert("url".into(), serde_json::Value::String(url.into()));
    }
    if source == "web" {
        obj.insert("measuredAt".into(), serde_json::json!(current_epoch_ms()));
    }
    Ok(serde_json::Value::Object(obj))
}

/// Maps `--page <name>` to `(active_page, open_settings_modal)`.
pub fn parse_cli_page(page: &str) -> Result<(&'static str, bool)> {
    match page {
        "dashboard" => Ok(("dashboard", false)),
        "agents" => Ok(("agents", false)),
        "terminal" => Ok(("terminal", false)),
        "jobs" => Ok(("jobs", false)),
        "eval" => Ok(("eval", false)),
        "usage" => Ok(("usage", false)),
        "connections" => Ok(("connections", false)),
        "guide" => Ok(("guide", false)),
        "settings" => Ok(("dashboard", true)),
        other => anyhow::bail!(
            "Unsupported --page '{other}'; expected dashboard|agents|terminal|jobs|eval|usage|connections|guide|settings"
        ),
    }
}

/// Runs the `--smoke` backend connectivity check against `directory`.
pub fn run_smoke(directory: &Path) -> Result<()> {
    let client = Backend::from_directory(directory)?;
    let tasks = client.tasks()?;
    let logs = tasks.first().map(|t| client.logs(&t.id)).transpose()?;
    println!(
        "SMOKE OK: {} jobs; selected log {} bytes",
        tasks.len(),
        logs.as_ref().map_or(0, String::len)
    );
    Ok(())
}

/// Runs the `--fixture-terminal-smoke` WebSocket PTY roundtrip check against `directory`.
pub fn run_fixture_terminal_smoke(directory: &Path) -> Result<()> {
    let client = Backend::from_directory(directory)?;
    let state = Arc::new(Mutex::new(TerminalState::new()));
    state.lock().unwrap().active = true;
    let tx = terminal::start(client, "codex".into(), state.clone());
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut sent = false;
    loop {
        let s = state.lock().unwrap();
        let text = s.screen().contents();
        if !s.active {
            anyhow::bail!("Terminal fixture stopped: {}", s.status);
        }
        if text.contains("SLINT_READY") && !sent {
            drop(s);
            tx.send(terminal::Command::Resize(100, 30))?;
            tx.send(terminal::Command::Input("SLINT_INPUT\r".into()))?;
            sent = true;
            std::thread::sleep(Duration::from_millis(30));
            continue;
        } else if sent
            && text.contains("ECHO:SLINT_INPUT")
            && s.screen().size().0.get() == 30
            && s.screen().size().1.get() == 100
        {
            assert!(text.contains("Tiếng Việt"));
            drop(s);
            break;
        }
        if Instant::now() > deadline {
            let contents_tail: String = text
                .chars()
                .rev()
                .take(120)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            let sz = s.screen().size();
            let diag = format!(
                "Terminal fixture timeout (sent={sent}, status={}, size={}x{}, tail={contents_tail:?})",
                s.status,
                sz.1.get(),
                sz.0.get()
            );
            drop(s);
            let _ = tx.send(terminal::Command::Stop);
            anyhow::bail!(diag);
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    tx.send(terminal::Command::Stop)?;
    while state.lock().unwrap().active && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(30));
    }
    anyhow::ensure!(!state.lock().unwrap().active, "Terminal cleanup timeout");
    println!("TERMINAL SMOKE OK: ANSI, UTF-8, input, resize, session cleanup");
    Ok(())
}

/// Runs the `--local-pty-smoke` local ConPTY smoke test (Windows only).
pub fn run_local_pty_smoke() -> Result<()> {
    #[cfg(windows)]
    {
        println!("{}", win_pty::run_local_pty_smoke()?);
        return Ok(());
    }
    #[cfg(not(windows))]
    {
        anyhow::bail!("--local-pty-smoke is only supported on Windows");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_cli_page_maps_all_supported_pages_and_settings_modal() {
        assert_eq!(parse_cli_page("dashboard").unwrap(), ("dashboard", false));
        assert_eq!(parse_cli_page("agents").unwrap(), ("agents", false));
        assert_eq!(parse_cli_page("terminal").unwrap(), ("terminal", false));
        assert_eq!(parse_cli_page("jobs").unwrap(), ("jobs", false));
        assert_eq!(parse_cli_page("eval").unwrap(), ("eval", false));
        assert_eq!(parse_cli_page("usage").unwrap(), ("usage", false));
        assert_eq!(parse_cli_page("connections").unwrap(), ("connections", false));
        assert_eq!(parse_cli_page("guide").unwrap(), ("guide", false));
        assert_eq!(parse_cli_page("settings").unwrap(), ("dashboard", true));
        assert!(parse_cli_page("unknown").is_err());
    }

    #[test]
    fn normalize_detail_agent_trims_and_skips_blank_values() {
        assert_eq!(normalize_detail_agent(None), None);
        assert_eq!(normalize_detail_agent(Some("   ".into())), None);
        assert_eq!(
            normalize_detail_agent(Some("  codex  ".into())),
            Some("codex".into())
        );
    }

    #[test]
    fn parse_nonneg_f64_and_opt_validate_inputs() {
        assert_eq!(parse_nonneg_f64(" 12.5 ", "Score", "Điểm", true).unwrap(), 12.5);
        assert_eq!(parse_nonneg_f64("0", "Score", "Điểm", false).unwrap(), 0.0);
        assert!(parse_nonneg_f64("  ", "Score", "Điểm", true).unwrap_err().contains("required"));
        assert!(parse_nonneg_f64("-1", "Score", "Điểm", true).unwrap_err().contains(">= 0"));
        assert!(parse_nonneg_f64("NaN", "Score", "Điểm", false).unwrap_err().contains(">= 0"));
        assert!(parse_nonneg_f64("abc", "Score", "Điểm", false).unwrap_err().contains("số hợp lệ"));

        assert_eq!(parse_opt_nonneg_f64("  ", "Input", "Giá input", true).unwrap(), None);
        assert_eq!(parse_opt_nonneg_f64("2.5", "Input", "Giá input", true).unwrap(), Some(2.5));
        assert!(parse_opt_nonneg_f64("-0.1", "Input", "Giá input", false).is_err());
    }

    #[test]
    fn build_bench_payload_validates_fields_and_web_urls() {
        let local = build_bench_payload(
            " gpt-5.4 ",
            " Local Suite ",
            "88.5",
            "%",
            "local",
            "",
            true,
        )
        .unwrap();
        assert_eq!(local["model"], "gpt-5.4");
        assert_eq!(local["benchmark"], "Local Suite");
        assert_eq!(local["score"], 88.5);
        assert_eq!(local["source"], "local");
        assert_eq!(local["scale"], "%");
        assert!(local.get("url").is_none());
        assert!(local.get("measuredAt").is_none());

        let web = build_bench_payload(
            "gpt-5.4",
            "SWE-bench",
            "74.2",
            "",
            "web",
            "https://www.swebench.com",
            true,
        )
        .unwrap();
        assert_eq!(web["source"], "web");
        assert_eq!(web["url"], "https://www.swebench.com");
        assert!(web["measuredAt"].as_u64().is_some_and(|ts| ts > 0));
        assert!(web.get("scale").is_none());

        let missing = build_bench_payload("", "SWE-bench", "74.2", "%", "local", "", true);
        assert!(missing.unwrap_err().contains("required"));

        let bad_web_en = build_bench_payload(
            "gpt-5.4",
            "SWE-bench",
            "74.2",
            "%",
            "web",
            "ftp://example.com",
            true,
        );
        assert!(bad_web_en.unwrap_err().contains("http(s) URL"));

        let bad_web_vi = build_bench_payload(
            "gpt-5.4",
            "SWE-bench",
            "74.2",
            "%",
            "web",
            "",
            false,
        );
        assert!(bad_web_vi.unwrap_err().contains("http:// hoặc https://"));
    }

    #[test]
    fn parse_demo_capture_flags_recognizes_exact_flags_only() {
        assert_eq!(
            parse_demo_capture_flags(["agent-fleet-slint", "--demo", "--page", "dashboard"]),
            DemoCaptureFlags {
                demo_expanded: false,
                demo_launcher: false,
            }
        );
        assert_eq!(
            parse_demo_capture_flags(["agent-fleet-slint", "--demo", "--demo-expanded"]),
            DemoCaptureFlags {
                demo_expanded: true,
                demo_launcher: false,
            }
        );
        assert_eq!(
            parse_demo_capture_flags(["agent-fleet-slint", "--demo", "--demo-launcher"]),
            DemoCaptureFlags {
                demo_expanded: false,
                demo_launcher: true,
            }
        );
        assert_eq!(
            parse_demo_capture_flags([
                "agent-fleet-slint",
                "--demo-expanded",
                "--demo-launcher",
                "--demo-expanded=1"
            ]),
            DemoCaptureFlags {
                demo_expanded: true,
                demo_launcher: true,
            }
        );
        assert_eq!(
            parse_demo_capture_flags(["--demo-expanded=1", "--demo-launcher=true"]),
            DemoCaptureFlags::default()
        );
    }
}
