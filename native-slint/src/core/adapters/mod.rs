//! Agent CLI adapter traits and registry (Wave 0 contract stub — Worker 1A implements).
#![allow(dead_code)]

use serde_json::Value;

use crate::core::{AgentConfig, FleetError};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeadlessSpec {
    pub cmd: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub stdin: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InteractiveSpec {
    pub cmd: String,
    pub args: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetectResult {
    pub ok: bool,
    pub version: Option<String>,
    pub reason: Option<String>,
}

#[derive(Clone, Debug)]
pub struct HeadlessInput<'a> {
    pub bin: &'a str,
    pub brief: &'a str,
    pub brief_file: &'a str,
    pub cwd: &'a str,
    pub extra_args: &'a [String],
    pub session_id: Option<&'a str>,
}

#[derive(Clone, Debug)]
pub struct InteractiveInput<'a> {
    pub bin: &'a str,
    pub cwd: &'a str,
    pub session_id: Option<&'a str>,
    pub model: Option<&'a str>,
}

pub trait LineParser: Send {
    fn parse(&mut self, line: &str, stream: &str) -> Vec<Value>;
}

pub trait AgentAdapter: Send + Sync {
    fn id(&self) -> &str;
    fn headless_supported(&self) -> bool;
    fn detect(&self, cfg: &AgentConfig) -> DetectResult;
    fn headless(&self, input: &HeadlessInput<'_>) -> Result<HeadlessSpec, FleetError>;
    fn create_parser(&self) -> Box<dyn LineParser>;
    fn final_message(&self, events: &[Value]) -> Option<String> {
        default_final_message(events)
    }
    fn interactive(&self, input: &InteractiveInput<'_>) -> InteractiveSpec;
}

pub fn default_final_message(events: &[Value]) -> Option<String> {
    events
        .iter()
        .rev()
        .find(|ev| ev["kind"].as_str() == Some("message"))
        .and_then(|ev| ev["text"].as_str())
        .map(str::to_owned)
}

pub fn raw_event(line: &str, stream: &str) -> Value {
    serde_json::json!({
        "kind": "raw",
        "stream": stream,
        "text": line,
    })
}
