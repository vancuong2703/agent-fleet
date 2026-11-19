//! Connection registry, agent stats, leader guide, and system/run observability.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::core::adapters;
use crate::core::store::Store;
use crate::core::{now_ms, CoreBus, CorePaths};
use crate::protocol::{
    AgentStats, BusMsg, ConnectedClient, ConnectionHistoryEntry, GpuSample, LeaderGuideResponse,
    ModelIdentity, ObsModelUsageRow, ObservabilityAppInfo, ObservabilitySnapshot, Plan,
    ProcessResourceSample, ResourceSample, Run, RunObservation, RunResourceSummary, StoredEvent,
    Task, ToolUsageRow, UsageCoverage, UsageResourceSummary, UsageSummary,
};

const MAX_CONNECTIONS: usize = 50;
const MAX_HISTORY: usize = 200;
const SAMPLE_INTERVAL_MS: u64 = 5_000;
const HISTORY_LIMIT: usize = 120;
const SUMMARY_LIMIT: usize = 5_000;
const MAX_TELEMETRY_BYTES: u64 = 2_000_000;
const MAX_PERSIST_BYTES: u64 = 10_000_000;
const MAX_RUN_CACHE_BYTES: u64 = 20_000_000;
const PERSIST_INTERVAL_MS: u64 = 30_000;
const EPSILON: f64 = 1e-9;

const KNOWN_TOOLS: &[(&str, &str)] = &[
    ("agy", "Antigravity CLI"),
    ("codex", "Codex CLI"),
    ("qodercli", "Qoder CLI"),
    ("opencode", "OpenCode"),
    ("dsh", "DeepSeek Harness"),
    ("claude", "Claude Code"),
    ("powershell", "PowerShell / Terminal"),
    ("unknown", "Fleet CLI"),
];

// --- ConnectionRegistry (`server/connections.ts`) ---

fn header_value<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Decodes `%XX` UTF-8 escapes (`decodeURIComponent` semantics, leaving `+` unchanged).
fn safe_decode_uri_component(raw: &str) -> String {
    let bytes = raw.as_bytes();
    if !bytes.contains(&b'%') {
        return raw.to_string();
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return raw.to_string();
            }
            let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2])) else {
                return raw.to_string();
            };
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| raw.to_string())
}

fn normalize_tool_id(raw: Option<&str>) -> String {
    let Some(raw) = raw else {
        return "unknown".to_string();
    };
    let lower = raw.trim().to_ascii_lowercase();
    if KNOWN_TOOLS.iter().any(|(id, _)| *id == lower) {
        lower
    } else {
        "unknown".to_string()
    }
}

fn default_tool_name(tool_id: &str) -> &'static str {
    KNOWN_TOOLS
        .iter()
        .find(|(id, _)| *id == tool_id)
        .map(|(_, name)| *name)
        .unwrap_or("Fleet CLI")
}

fn normalize_cwd_key(raw: Option<&str>) -> String {
    match raw {
        Some(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                "global".to_string()
            } else {
                trimmed.replace('\\', "/").trim_end_matches('/').to_ascii_lowercase()
            }
        }
        None => "global".to_string(),
    }
}

pub fn resolve_project_name(cwd: Option<&str>, plans: &[Plan]) -> Option<String> {
    let clean = cwd?.trim();
    if clean.is_empty() {
        return None;
    }

    let norm_cwd = clean.replace('\\', "/");
    let norm_cwd_trimmed = norm_cwd.trim_end_matches('/');
    let norm_cwd_lower = norm_cwd_trimmed.to_ascii_lowercase();

    for plan in plans {
        let norm_plan_repo = plan.repo_path.trim().replace('\\', "/");
        let norm_plan_clean = norm_plan_repo.trim_end_matches('/');
        if !norm_plan_clean.is_empty() {
            let plan_lower = norm_plan_clean.to_ascii_lowercase();
            if norm_cwd_lower == plan_lower || norm_cwd_lower.starts_with(&format!("{plan_lower}/")) {
                let name = Path::new(&plan.repo_path)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.is_empty());
                if let Some(n) = name {
                    return Some(n.to_string());
                } else {
                    return Some(plan.repo_path.clone());
                }
            }
        }
    }

    let segments: Vec<&str> = norm_cwd_trimmed.split('/').collect();
    if let Some(pos) = segments.iter().position(|&s| s.eq_ignore_ascii_case("worktrees")) {
        if let Some(&repo_segment) = segments.get(pos + 1) {
            if !repo_segment.is_empty() {
                for plan in plans {
                    let plan_repo_name = Path::new(&plan.repo_path)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("");
                    if !plan_repo_name.is_empty() && plan_repo_name.eq_ignore_ascii_case(repo_segment) {
                        return Some(plan_repo_name.to_string());
                    }
                }
                return Some(repo_segment.to_string());
            }
        }
    }

    let clean_no_trailing = clean.trim_end_matches(|c| c == '/' || c == '\\');
    if let Some(fname) = Path::new(clean_no_trailing)
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
    {
        Some(fname.to_string())
    } else {
        Some(clean.to_string())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionHistoryFile {
    pub version: u32,
    pub entries: Vec<ConnectionHistoryEntry>,
}

fn persist_history(path: &Path, history: &[ConnectionHistoryEntry]) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let file_data = ConnectionHistoryFile {
        version: 1,
        entries: history.to_vec(),
    };
    if let Ok(json_str) = serde_json::to_string_pretty(&file_data) {
        let tmp = path.with_extension(format!(
            "tmp.{}.{}",
            std::process::id(),
            crate::core::now_ms()
        ));
        if fs::write(&tmp, json_str.as_bytes()).is_ok() {
            if fs::rename(&tmp, path).is_err() {
                let _ = fs::remove_file(path);
                let _ = fs::rename(&tmp, path);
            }
        }
        let _ = fs::remove_file(&tmp);
    }
}

pub struct ConnectionRegistry {
    instance_id: String,
    history_path: Option<PathBuf>,
    clients: Mutex<HashMap<String, ConnectedClient>>,
    history: Mutex<Vec<ConnectionHistoryEntry>>,
    sessions: Mutex<HashMap<String, String>>,
    history_seq: AtomicU64,
}

impl Default for ConnectionRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ConnectionRegistry {
    pub fn new() -> Self {
        Self {
            instance_id: "default".to_string(),
            history_path: None,
            clients: Mutex::new(HashMap::new()),
            history: Mutex::new(Vec::new()),
            sessions: Mutex::new(HashMap::new()),
            history_seq: AtomicU64::new(1),
        }
    }

    pub fn with_history(history_path: PathBuf, instance_id: impl Into<String>) -> Self {
        let instance_id = instance_id.into();
        let mut entries = Vec::new();
        if history_path.exists() {
            if let Ok(content) = fs::read_to_string(&history_path) {
                if let Ok(file) = serde_json::from_str::<ConnectionHistoryFile>(&content) {
                    entries = file.entries;
                    entries.sort_by(|a, b| {
                        b.last_seen_at
                            .cmp(&a.last_seen_at)
                            .then_with(|| b.connected_at.cmp(&a.connected_at))
                            .then_with(|| b.id.cmp(&a.id))
                    });
                    entries.truncate(MAX_HISTORY);
                }
            }
        }
        Self {
            instance_id,
            history_path: Some(history_path),
            clients: Mutex::new(HashMap::new()),
            history: Mutex::new(entries),
            sessions: Mutex::new(HashMap::new()),
            history_seq: AtomicU64::new(1),
        }
    }

    pub fn record(
        &self,
        headers: &[(String, String)],
        pathname: &str,
        method: &str,
    ) -> Option<ConnectedClient> {
        self.record_with_plans(headers, pathname, method, &[])
    }

    pub fn record_with_plans(
        &self,
        headers: &[(String, String)],
        pathname: &str,
        method: &str,
        plans: &[Plan],
    ) -> Option<ConnectedClient> {
        let raw_tool = header_value(headers, "x-fleet-client-tool").filter(|s| !s.is_empty());
        let raw_cmd = header_value(headers, "x-fleet-client-cmd").filter(|s| !s.is_empty());
        if raw_tool.is_none() && raw_cmd.is_none() {
            return None;
        }

        let tool_id = normalize_tool_id(raw_tool);
        let tool_name = header_value(headers, "x-fleet-client-name")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| default_tool_name(&tool_id).to_string());

        let pid = header_value(headers, "x-fleet-client-pid")
            .map(str::trim)
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|&n| n > 0);

        let cwd = header_value(headers, "x-fleet-client-cwd")
            .filter(|s| !s.is_empty())
            .map(safe_decode_uri_component);

        let last_command = raw_cmd
            .map(safe_decode_uri_component)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("{method} {pathname}"));

        let project_name = resolve_project_name(cwd.as_deref(), plans);
        let session_hdr = header_value(headers, "x-fleet-client-session")
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let id = format!("{tool_id}:{}", cwd.as_deref().unwrap_or("global"));
        let now = now_ms();

        // 1. Live clients map
        let mut clients = self.clients.lock().unwrap_or_else(|e| e.into_inner());
        let existing = clients.get(&id);
        let client = ConnectedClient {
            id: id.clone(),
            tool_id: tool_id.clone(),
            tool_name: tool_name.clone(),
            pid: pid.or_else(|| existing.and_then(|c| c.pid)),
            project_name: project_name.clone(),
            cwd: cwd.clone(),
            last_command: last_command.clone(),
            connected_at: existing.map(|c| c.connected_at).unwrap_or(now),
            last_seen_at: now,
            request_count: existing.map(|c| c.request_count + 1).unwrap_or(1),
        };
        clients.insert(id, client.clone());

        if clients.len() > MAX_CONNECTIONS {
            let mut entries: Vec<(String, u64)> = clients
                .iter()
                .map(|(k, v)| (k.clone(), v.last_seen_at))
                .collect();
            entries.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
            let excess = entries.len().saturating_sub(MAX_CONNECTIONS);
            for (old_id, _) in entries.into_iter().take(excess) {
                clients.remove(&old_id);
            }
        }
        drop(clients);

        // 2. History
        let norm_cwd_key = normalize_cwd_key(cwd.as_deref());
        let mut history = self.history.lock().unwrap_or_else(|e| e.into_inner());
        let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());

        let candidate_idx = history.iter().position(|e| {
            if e.tool_id != tool_id {
                return false;
            }
            if normalize_cwd_key(e.cwd.as_deref()) != norm_cwd_key {
                return false;
            }
            if let Some(sess) = session_hdr {
                sessions.get(&e.id).map(String::as_str) == Some(sess)
            } else {
                !sessions.contains_key(&e.id)
            }
        });

        let mut reused = false;
        if let Some(idx) = candidate_idx {
            let entry = &history[idx];
            let match_instance = entry.instance_id.as_deref() == Some(self.instance_id.as_str());
            let not_idle = now.saturating_sub(entry.last_seen_at) <= 30 * 60 * 1000;
            let mut pid_ok = true;
            if let (Some(new_p), Some(old_p)) = (pid, entry.pid) {
                if new_p != old_p && crate::core::process::is_alive(old_p as u32) {
                    pid_ok = false;
                }
            }

            if match_instance && not_idle && pid_ok {
                let entry_mut = &mut history[idx];
                entry_mut.pid = pid.or(entry_mut.pid);
                entry_mut.project_name = project_name.clone().or_else(|| entry_mut.project_name.clone());
                entry_mut.last_command = last_command.clone();
                entry_mut.last_seen_at = now;
                entry_mut.request_count += 1;
                reused = true;
            }
        }

        if !reused {
            let seq = self.history_seq.fetch_add(1, Ordering::SeqCst);
            let entry_id = format!("ch-{now}-{seq}");
            if let Some(sess) = session_hdr {
                sessions.insert(entry_id.clone(), sess.to_string());
            }
            let new_entry = ConnectionHistoryEntry {
                id: entry_id,
                tool_id,
                tool_name,
                pid,
                project_name,
                cwd,
                last_command,
                connected_at: now,
                last_seen_at: now,
                request_count: 1,
                instance_id: Some(self.instance_id.clone()),
            };
            history.push(new_entry);
        }

        history.sort_by(|a, b| {
            b.last_seen_at
                .cmp(&a.last_seen_at)
                .then_with(|| b.connected_at.cmp(&a.connected_at))
                .then_with(|| b.id.cmp(&a.id))
        });
        history.truncate(MAX_HISTORY);

        let valid_ids: HashSet<&str> = history.iter().map(|e| e.id.as_str()).collect();
        sessions.retain(|k, _| valid_ids.contains(k.as_str()));
        drop(sessions);

        if let Some(ref path) = self.history_path {
            persist_history(path, &history);
        }

        Some(client)
    }

    pub fn list(&self) -> Vec<ConnectedClient> {
        let clients = self.clients.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<ConnectedClient> = clients.values().cloned().collect();
        out.sort_by(|a, b| {
            b.last_seen_at
                .cmp(&a.last_seen_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        out
    }

    pub fn clear(&self) {
        let mut clients = self.clients.lock().unwrap_or_else(|e| e.into_inner());
        clients.clear();
    }

    pub fn history(&self, limit: Option<usize>) -> Vec<ConnectionHistoryEntry> {
        let history = self.history.lock().unwrap_or_else(|e| e.into_inner());
        match limit {
            Some(n) => history.iter().take(n).cloned().collect(),
            None => history.clone(),
        }
    }

    pub fn clear_history(&self) {
        let mut history = self.history.lock().unwrap_or_else(|e| e.into_inner());
        history.clear();
        self.sessions.lock().unwrap_or_else(|e| e.into_inner()).clear();
        if let Some(ref path) = self.history_path {
            persist_history(path, &[]);
        }
    }
}

// --- Agent stats (`server/stats.ts`) ---

pub fn compute_stats(
    tasks: &[Task],
    runs: &[Run],
    plans: &[Plan],
    repo_path: Option<&str>,
    since_ms: Option<u64>,
) -> Vec<AgentStats> {
    let scoped_tasks: Vec<&Task> = tasks
        .iter()
        .filter(|task| {
            let plan_ok = match repo_path {
                None => true,
                Some(rp) => plans
                    .iter()
                    .any(|p| p.id == task.plan_id && p.repo_path == rp),
            };
            let since_ok = since_ms.is_none_or(|s| task.created_at >= s);
            plan_ok && since_ok
        })
        .collect();

    let scoped_task_ids: HashSet<&str> = scoped_tasks.iter().map(|t| t.id.as_str()).collect();
    let scoped_runs: Vec<&Run> = runs
        .iter()
        .filter(|run| scoped_task_ids.contains(run.task_id.as_str()))
        .collect();

    let mut runs_by_task: HashMap<&str, Vec<&Run>> = HashMap::new();
    for &run in &scoped_runs {
        runs_by_task
            .entry(run.task_id.as_str())
            .or_default()
            .push(run);
    }

    let mut first_agent_by_task: HashMap<&str, &str> = HashMap::new();
    for task in &scoped_tasks {
        let Some(task_runs) = runs_by_task.get(task.id.as_str()) else {
            continue;
        };
        if let Some(first) = task_runs.iter().min_by_key(|r| r.attempt) {
            first_agent_by_task.insert(task.id.as_str(), first.agent.as_str());
        }
    }

    let mut agents: BTreeSet<&str> = BTreeSet::new();
    for run in &scoped_runs {
        agents.insert(run.agent.as_str());
    }
    for agent in first_agent_by_task.values() {
        agents.insert(agent);
    }

    agents
        .into_iter()
        .map(|agent| {
            let counted: Vec<&Run> = scoped_runs
                .iter()
                .copied()
                .filter(|run| {
                    run.agent == agent
                        && matches!(run.status.as_str(), "done" | "failed" | "timeout")
                        && !matches!(run.error_category.as_deref(), Some("quota" | "auth"))
                })
                .collect();

            let runs_count = counted.len() as u64;
            let success_count = counted
                .iter()
                .filter(|run| run.status == "done" && run.check_passed != Some(false))
                .count() as u64;

            let durations: Vec<f64> = counted
                .iter()
                .filter_map(|run| run.duration_ms.map(|d| d as f64))
                .collect();
            let costs: Vec<f64> = counted
                .iter()
                .filter_map(|run| run.cost_usd.filter(|v| v.is_finite()))
                .collect();

            let attributed: Vec<&Task> = scoped_tasks
                .iter()
                .copied()
                .filter(|task| first_agent_by_task.get(task.id.as_str()).copied() == Some(agent))
                .collect();
            let retried = attributed
                .iter()
                .filter(|task| {
                    runs_by_task
                        .get(task.id.as_str())
                        .is_some_and(|list| list.len() > 1)
                })
                .count() as u64;

            let merge_denom: Vec<&Task> = attributed
                .iter()
                .copied()
                .filter(|task| matches!(task.status.as_str(), "merged" | "discarded"))
                .collect();
            let merged = merge_denom
                .iter()
                .filter(|task| task.status == "merged")
                .count() as u64;

            AgentStats {
                agent: agent.to_string(),
                runs: runs_count,
                success_rate: if runs_count > 0 {
                    Some(success_count as f64 / runs_count as f64)
                } else {
                    None
                },
                avg_duration_ms: if !durations.is_empty() {
                    Some(durations.iter().sum::<f64>() / durations.len() as f64)
                } else {
                    None
                },
                retry_rate: if !attributed.is_empty() {
                    Some(retried as f64 / attributed.len() as f64)
                } else {
                    None
                },
                merge_rate: if !merge_denom.is_empty() {
                    Some(merged as f64 / merge_denom.len() as f64)
                } else {
                    None
                },
                cost_usd: if !costs.is_empty() {
                    Some(costs.iter().sum::<f64>())
                } else {
                    None
                },
            }
        })
        .collect()
}

// --- Leader guide (`server/leader-guide.ts`) ---

pub fn ps_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn default_search_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let mut push_ancestors = |start: &Path| {
        for anc in start.ancestors().take(6) {
            if !roots.iter().any(|r| r == anc) {
                roots.push(anc.to_path_buf());
            }
        }
    };
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            push_ancestors(dir);
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        push_ancestors(&cwd);
    }
    if let Some(manifest_dir) = option_env!("CARGO_MANIFEST_DIR") {
        if let Some(repo_root) = crate::core::find_repo_root_from(manifest_dir) {
            push_ancestors(&repo_root);
        }
        push_ancestors(Path::new(manifest_dir));
    }
    roots
}

fn read_doc_from_roots(roots: &[PathBuf], rel: &str, fallback: &str) -> String {
    for root in roots {
        for candidate in [root.join(rel), root.join("app").join(rel)] {
            if candidate.is_file() {
                if let Ok(text) = fs::read_to_string(&candidate) {
                    return text;
                }
            }
        }
    }
    fallback.to_string()
}

fn leader_guide_with(
    paths: &CorePaths,
    port: u16,
    instance_id: &str,
    fleet_exe_candidate: Option<&Path>,
    doc_roots: &[PathBuf],
) -> LeaderGuideResponse {
    let data_dir = paths.data_dir.to_string_lossy().into_owned();
    let base_url = format!("http://127.0.0.1:{port}");
    let fleet_target = fleet_exe_candidate
        .filter(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| "fleet.exe".to_string());

    let mut connect_lines = vec![
        format!("# Kết nối Agent Fleet đang mở · {base_url}"),
        format!("$env:FLEET_DATA_DIR = {}", ps_literal(&data_dir)),
        format!("$env:FLEET_SERVER_URL = {}", ps_literal(&base_url)),
    ];
    if !instance_id.trim().is_empty() {
        connect_lines.push(format!(
            "$env:FLEET_SERVER_INSTANCE = {}",
            ps_literal(instance_id)
        ));
    }
    connect_lines.push(format!("function fleet {{ & {} @args }}", ps_literal(&fleet_target)));
    connect_lines.push("fleet connection".to_string());
    connect_lines.push("fleet plan list --json".to_string());
    connect_lines.push("fleet list --json".to_string());
    let connect = connect_lines.join("\n");

    let guide = read_doc_from_roots(
        doc_roots,
        "docs/leader-guide.md",
        "Không tìm thấy tệp `docs/leader-guide.md` tại thư mục chạy hiện tại. Dùng `fleet plan list --json`, `fleet list --json` và `fleet --help` để xem các lệnh điều phối.",
    );
    let agent_guide = read_doc_from_roots(
        doc_roots,
        "docs/agent-cli-guide.md",
        "Không tìm thấy tệp `docs/agent-cli-guide.md` tại thư mục chạy hiện tại. Chạy `fleet check` hoặc `fleet models` để kiểm tra agent CLI khả dụng.",
    );

    let content = [
        "# Bàn giao cho leader — Agent Fleet".to_string(),
        "App đang chạy trên máy này. Dùng kết nối dưới đây trong PowerShell để giao việc và theo dõi ngay trong app. Chạy lệnh kết nối trong mỗi cửa sổ PowerShell mới; không dùng fleet global vì có thể trỏ sang bản cũ.".to_string(),
        "## Kết nối phiên hiện tại".to_string(),
        format!("```powershell\n{connect}\n```"),
        "CLI tự đọc xác thực từ hồ sơ cục bộ. Không cần sao chép token vào hội thoại. Mở lại app có thể đổi cổng; sao chép hướng dẫn mới từ app để nhận thông tin hiện tại.".to_string(),
        format!("## Quy trình leader\n\n{guide}"),
        format!("## Cách gọi và cấu hình các agent\n\n{agent_guide}"),
    ]
    .join("\n\n");

    LeaderGuideResponse {
        base_url,
        data_dir,
        connect,
        content,
    }
}

pub fn leader_guide(paths: &CorePaths, port: u16, instance_id: &str) -> LeaderGuideResponse {
    let exe_sibling = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("fleet.exe")));
    let roots = default_search_roots();
    leader_guide_with(paths, port, instance_id, exe_sibling.as_deref(), &roots)
}

// --- Model usage ledger (`server/model-usage.ts`) ---

type Counters = [Option<f64>; 5];
const IDX_INPUT: usize = 0;
const IDX_OUTPUT: usize = 1;
const IDX_COST: usize = 2;
const IDX_CREDITS: usize = 3;
const IDX_REPORTED_CREDITS: usize = 4;

fn empty_counters() -> Counters {
    [None; 5]
}

fn opt_f64_valid(v: Option<f64>) -> Option<f64> {
    v.filter(|x| x.is_finite() && *x >= 0.0)
}

fn json_nonneg_f64(val: &Value, key: &str) -> Option<f64> {
    val.get(key)
        .and_then(Value::as_f64)
        .filter(|x| x.is_finite() && *x >= 0.0)
}

fn sum_opt_f64<I: IntoIterator<Item = Option<f64>>>(iter: I) -> Option<f64> {
    let mut any = false;
    let mut total = 0.0;
    for v in iter.into_iter().flatten() {
        any = true;
        total += v;
    }
    any.then_some(total)
}

fn sum_opt_u64<I: IntoIterator<Item = Option<u64>>>(iter: I) -> Option<u64> {
    let mut any = false;
    let mut total = 0_u64;
    for v in iter.into_iter().flatten() {
        any = true;
        total = total.saturating_add(v);
    }
    any.then_some(total)
}

fn to_u64_tokens(v: Option<f64>) -> Option<u64> {
    v.filter(|x| x.is_finite() && *x >= 0.0)
        .map(|x| x.round() as u64)
}

fn model_key(name: Option<&str>, provider: Option<&str>) -> String {
    serde_json::to_string(&(provider, name)).unwrap_or_default()
}

pub fn is_generic_model(name: &str) -> bool {
    name.eq_ignore_ascii_case("qfmodel")
}

fn apply_counters(target: &mut Counters, event: &Value) {
    let cumulative = event
        .get("usageScope")
        .and_then(Value::as_str)
        == Some("cumulative");
    let billable = event.get("billable").and_then(Value::as_bool);
    let raw_credits = json_nonneg_f64(event, "credits");

    for idx in 0..5 {
        let mut value = match idx {
            IDX_INPUT => json_nonneg_f64(event, "inputTokens"),
            IDX_OUTPUT => json_nonneg_f64(event, "outputTokens"),
            IDX_COST => json_nonneg_f64(event, "costUsd"),
            IDX_CREDITS => {
                if billable == Some(false) && raw_credits.is_some() {
                    Some(0.0)
                } else {
                    raw_credits
                }
            }
            IDX_REPORTED_CREDITS => {
                let explicit = json_nonneg_f64(event, "reportedCredits");
                if explicit.is_some() {
                    explicit
                } else if let Some(rc) = raw_credits {
                    if cumulative && target[IDX_REPORTED_CREDITS].is_some() {
                        continue;
                    }
                    Some(rc)
                } else {
                    None
                }
            }
            _ => None,
        };
        let Some(v) = opt_f64_valid(value.take()) else {
            continue;
        };
        target[idx] = if cumulative {
            Some(v)
        } else {
            Some(target[idx].unwrap_or(0.0) + v)
        };
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Allocation {
    model: Option<String>,
    provider: Option<String>,
    counters: Counters,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModelUsageLedger {
    #[serde(default)]
    identity_order: Vec<String>,
    #[serde(default)]
    identities: HashMap<String, ModelIdentity>,
    #[serde(default)]
    allocation_order: Vec<String>,
    #[serde(default)]
    allocations: HashMap<String, Allocation>,
    #[serde(default)]
    aggregate: Counters,
    #[serde(skip)]
    seen: HashSet<String>,
}

impl ModelUsageLedger {
    fn add_model(&mut self, name: &str, source: &str, provider: Option<&str>) {
        if name.is_empty() || name.encode_utf16().count() > 200 {
            return;
        }
        let key = model_key(Some(name), provider);
        if let Some(prev) = self.identities.get(&key) {
            if prev.source == "reported" && source == "configured" {
                return;
            }
        }
        self.identity_order.retain(|k| k != &key);
        self.identity_order.push(key.clone());
        self.identities.insert(
            key,
            ModelIdentity {
                name: name.to_string(),
                provider: provider.map(str::to_string),
                source: source.to_string(),
                generic: is_generic_model(name),
            },
        );
    }

    fn models(&self) -> Vec<ModelIdentity> {
        self.identity_order
            .iter()
            .filter_map(|k| self.identities.get(k).cloned())
            .collect()
    }

    fn primary(&self) -> Option<ModelIdentity> {
        let models = self.models();
        models
            .iter()
            .rev()
            .find(|m| !m.generic)
            .cloned()
            .or_else(|| models.into_iter().next_back())
    }

    fn add_usage(&mut self, event: &Value) {
        let usage_scope = event.get("usageScope").and_then(Value::as_str);
        if let Some(usage_id) = event.get("usageId").and_then(Value::as_str) {
            if !usage_id.is_empty() && usage_scope != Some("cumulative") {
                let dedupe_key = serde_json::to_string(&(
                    event.get("attributionOnly").and_then(Value::as_bool).unwrap_or(false),
                    event.get("provider").and_then(Value::as_str),
                    event.get("model").and_then(Value::as_str),
                    usage_scope.unwrap_or("delta"),
                    usage_id,
                ))
                .unwrap_or_default();
                if !self.seen.insert(dedupe_key) {
                    return;
                }
            }
        }

        let model = event
            .get("model")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        let provider = event.get("provider").and_then(Value::as_str);
        if let Some(m) = model {
            self.add_model(m, "reported", provider);
        }

        let attribution_only = event
            .get("attributionOnly")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !attribution_only {
            apply_counters(&mut self.aggregate, event);
        }

        if model.is_some() || attribution_only {
            let key = model_key(model, provider);
            if !self.allocations.contains_key(&key) {
                self.allocation_order.push(key.clone());
                self.allocations.insert(
                    key.clone(),
                    Allocation {
                        model: model.map(str::to_string),
                        provider: provider.map(str::to_string),
                        counters: empty_counters(),
                    },
                );
            }
            if let Some(alloc) = self.allocations.get_mut(&key) {
                apply_counters(&mut alloc.counters, event);
            }
        }
    }

    fn totals(&self, persisted: Counters) -> Counters {
        let mut out = empty_counters();
        for idx in 0..5 {
            out[idx] = opt_f64_valid(persisted[idx]).or(self.aggregate[idx]);
        }
        out
    }

    fn rows(&self, agent: &str, totals: Counters) -> Vec<ObsModelUsageRow> {
        let mut row_order: Vec<String> = Vec::new();
        let mut row_map: HashMap<String, (Option<String>, Option<String>, String, Counters)> =
            HashMap::new();

        for key in &self.identity_order {
            if let Some(id) = self.identities.get(key) {
                row_order.push(key.clone());
                row_map.insert(
                    key.clone(),
                    (
                        Some(id.name.clone()),
                        id.provider.clone(),
                        id.source.clone(),
                        empty_counters(),
                    ),
                );
            }
        }

        for key in &self.allocation_order {
            if let Some(alloc) = self.allocations.get(key) {
                let Some(ref model_name) = alloc.model else {
                    continue;
                };
                if let Some(entry) = row_map.get_mut(key) {
                    entry.3 = alloc.counters;
                } else {
                    row_order.push(key.clone());
                    row_map.insert(
                        key.clone(),
                        (
                            Some(model_name.clone()),
                            alloc.provider.clone(),
                            "reported".to_string(),
                            alloc.counters,
                        ),
                    );
                }
            }
        }

        let mut unknown_counters = empty_counters();
        let mut residual_needed = false;

        for idx in 0..5 {
            let Some(total) = totals[idx] else {
                for entry in row_map.values_mut() {
                    entry.3[idx] = None;
                }
                continue;
            };
            let attributed = sum_opt_f64(row_order.iter().map(|k| row_map[k].3[idx]));
            if let Some(attr) = attributed {
                if attr > total + EPSILON {
                    for entry in row_map.values_mut() {
                        entry.3[idx] = None;
                    }
                    unknown_counters[idx] = Some(total);
                    residual_needed = true;
                    continue;
                }
            }
            let residual = total - attributed.unwrap_or(0.0);
            if residual > EPSILON {
                unknown_counters[idx] = Some(residual);
                residual_needed = true;
            }
        }

        let identities = self.models();
        let sole_configured_key = if identities.len() == 1
            && identities[0].source == "configured"
            && self.allocations.is_empty()
        {
            Some(model_key(
                Some(&identities[0].name),
                identities[0].provider.as_deref(),
            ))
        } else {
            None
        };

        if residual_needed {
            if let Some(ref sole_key) = sole_configured_key {
                if let Some(entry) = row_map.get_mut(sole_key) {
                    for idx in 0..5 {
                        if let Some(u) = unknown_counters[idx] {
                            entry.3[idx] = Some(u);
                        }
                    }
                }
            } else {
                let unknown_key = model_key(None, None);
                row_order.push(unknown_key.clone());
                row_map.insert(
                    unknown_key,
                    (None, None, "unattributed".to_string(), unknown_counters),
                );
            }
        }

        row_order
            .into_iter()
            .filter_map(|k| {
                let (model, provider, attribution, c) = row_map.remove(&k)?;
                let input_tokens = to_u64_tokens(c[IDX_INPUT]);
                let output_tokens = to_u64_tokens(c[IDX_OUTPUT]);
                let cost_usd = c[IDX_COST];
                let credits = c[IDX_CREDITS];
                let reported_credits = c[IDX_REPORTED_CREDITS];
                Some(ObsModelUsageRow {
                    agent: agent.to_string(),
                    model,
                    provider,
                    attribution,
                    run_count: 1,
                    input_tokens,
                    output_tokens,
                    cost_usd,
                    credits,
                    reported_credits,
                    coverage: UsageCoverage {
                        token_runs: u64::from(input_tokens.is_some() || output_tokens.is_some()),
                        cost_runs: u64::from(cost_usd.is_some()),
                        credit_runs: u64::from(credits.is_some()),
                        total_runs: 1,
                    },
                })
            })
            .collect()
    }
}

fn coverage_from_model_rows(rows: &[&ObsModelUsageRow]) -> UsageCoverage {
    UsageCoverage {
        token_runs: rows
            .iter()
            .filter(|r| r.input_tokens.is_some() || r.output_tokens.is_some())
            .count() as u64,
        cost_runs: rows.iter().filter(|r| r.cost_usd.is_some()).count() as u64,
        credit_runs: rows.iter().filter(|r| r.credits.is_some()).count() as u64,
        total_runs: rows.len() as u64,
    }
}

fn coverage_from_runs(runs: &[&RunObservation]) -> UsageCoverage {
    UsageCoverage {
        token_runs: runs
            .iter()
            .filter(|r| r.input_tokens.is_some() || r.output_tokens.is_some())
            .count() as u64,
        cost_runs: runs.iter().filter(|r| r.cost_usd.is_some()).count() as u64,
        credit_runs: runs.iter().filter(|r| r.credits.is_some()).count() as u64,
        total_runs: runs.len() as u64,
    }
}

pub fn usage_by_model(runs: &[RunObservation]) -> Vec<ObsModelUsageRow> {
    let mut group_order: Vec<String> = Vec::new();
    let mut groups: HashMap<String, Vec<&ObsModelUsageRow>> = HashMap::new();
    for run in runs {
        for row in &run.usage_by_model {
            let key = serde_json::to_string(&(&row.agent, &row.provider, &row.model))
                .unwrap_or_default();
            if !groups.contains_key(&key) {
                group_order.push(key.clone());
            }
            groups.entry(key).or_default().push(row);
        }
    }
    let mut out: Vec<ObsModelUsageRow> = group_order
        .into_iter()
        .filter_map(|k| {
            let rows = groups.remove(&k)?;
            let first = *rows.first()?;
            let attribution = if rows.iter().any(|r| r.attribution == "reported") {
                "reported".to_string()
            } else {
                first.attribution.clone()
            };
            Some(ObsModelUsageRow {
                agent: first.agent.clone(),
                model: first.model.clone(),
                provider: first.provider.clone(),
                attribution,
                run_count: rows.len() as u64,
                input_tokens: sum_opt_u64(rows.iter().map(|r| r.input_tokens)),
                output_tokens: sum_opt_u64(rows.iter().map(|r| r.output_tokens)),
                cost_usd: sum_opt_f64(rows.iter().map(|r| r.cost_usd)),
                credits: sum_opt_f64(rows.iter().map(|r| r.credits)),
                reported_credits: sum_opt_f64(rows.iter().map(|r| r.reported_credits)),
                coverage: coverage_from_model_rows(&rows),
            })
        })
        .collect();
    out.sort_by(|a, b| {
        a.agent.cmp(&b.agent).then_with(|| {
            let ma = a.model.as_deref().unwrap_or("\u{ffff}");
            let mb = b.model.as_deref().unwrap_or("\u{ffff}");
            ma.cmp(mb)
        })
    });
    out
}

pub fn usage_by_tool(runs: &[RunObservation]) -> Vec<ToolUsageRow> {
    let agents: BTreeSet<&str> = runs.iter().map(|r| r.agent.as_str()).collect();
    agents
        .into_iter()
        .map(|agent| {
            let selected: Vec<&RunObservation> =
                runs.iter().filter(|r| r.agent == agent).collect();
            let mut model_order: Vec<String> = Vec::new();
            let mut model_map: HashMap<String, ModelIdentity> = HashMap::new();
            for run in &selected {
                for model in &run.models {
                    let key = model_key(Some(&model.name), model.provider.as_deref());
                    if !model_map.contains_key(&key) {
                        model_order.push(key.clone());
                    }
                    model_map.insert(key, model.clone());
                }
            }
            let models: Vec<ModelIdentity> = model_order
                .into_iter()
                .filter_map(|k| model_map.remove(&k))
                .collect();
            ToolUsageRow {
                agent: agent.to_string(),
                models,
                run_count: selected.len() as u64,
                input_tokens: sum_opt_u64(selected.iter().map(|r| r.input_tokens)),
                output_tokens: sum_opt_u64(selected.iter().map(|r| r.output_tokens)),
                cost_usd: sum_opt_f64(selected.iter().map(|r| r.cost_usd)),
                credits: sum_opt_f64(selected.iter().map(|r| r.credits)),
                reported_credits: sum_opt_f64(selected.iter().map(|r| r.reported_credits)),
                coverage: coverage_from_runs(&selected),
            }
        })
        .collect()
}

// --- Resource validation & attribution (`server/observability.ts`) ---

#[derive(Clone, Debug)]
pub struct NativeResourceSample {
    pub sampled_at: u64,
    pub scope: String,
    pub cpu_percent: Option<f64>,
    pub memory_bytes: u64,
    pub private_memory_bytes: Option<u64>,
    pub app_memory_bytes: Option<u64>,
    pub agent_memory_bytes: Option<u64>,
    pub peak_memory_bytes: u64,
    pub cpu_time_ms: f64,
    pub process_count: u64,
    pub gpu: Option<GpuSample>,
    pub processes: Vec<ProcessResourceSample>,
}

fn json_u64_nonneg(val: &Value) -> Option<u64> {
    if let Some(u) = val.as_u64() {
        return Some(u);
    }
    let f = val.as_f64()?;
    if f.is_finite() && f >= 0.0 && f.fract() == 0.0 && f <= (u64::MAX as f64) {
        Some(f as u64)
    } else {
        None
    }
}

fn json_f64_nonneg(val: &Value) -> Option<f64> {
    val.as_f64().filter(|x| x.is_finite() && *x >= 0.0)
}

fn json_opt_percent(val: Option<&Value>) -> Option<Option<f64>> {
    match val {
        Some(Value::Null) => Some(None),
        Some(v) => json_f64_nonneg(v).filter(|p| *p <= 100.0).map(Some),
        None => None,
    }
}

pub fn parse_native_sample(value: &Value, now: u64) -> Option<NativeResourceSample> {
    let source = value.as_object()?;
    if source.get("scope").and_then(Value::as_str) != Some("desktop-process-tree") {
        return None;
    }
    let sampled_at = source.get("sampledAt").and_then(json_u64_nonneg)?;
    if sampled_at < now.saturating_sub(15_000) || sampled_at > now.saturating_add(5_000) {
        return None;
    }
    let cpu_percent = json_opt_percent(source.get("cpuPercent"))?;
    let memory_bytes = source.get("memoryBytes").and_then(json_u64_nonneg)?;
    let peak_memory_bytes = source.get("peakMemoryBytes").and_then(json_u64_nonneg)?;
    let cpu_time_ms = source.get("cpuTimeMs").and_then(json_f64_nonneg)?;
    let process_count = source
        .get("processCount")
        .and_then(json_u64_nonneg)
        .filter(|&c| c <= 10_000)?;

    let private_memory_bytes = match source.get("privateMemoryBytes") {
        None => None,
        Some(v) => Some(json_u64_nonneg(v)?),
    };
    let app_memory_bytes = match source.get("appMemoryBytes") {
        None => None,
        Some(v) => Some(json_u64_nonneg(v)?),
    };
    let agent_memory_bytes = match source.get("agentMemoryBytes") {
        None => None,
        Some(v) => Some(json_u64_nonneg(v)?),
    };

    let raw_procs = source.get("processes").and_then(Value::as_array)?;
    if raw_procs.len() > 10_000 {
        return None;
    }

    let mut processes = Vec::with_capacity(raw_procs.len());
    let mut pids = HashSet::new();
    for item in raw_procs {
        let entry = item.as_object()?;
        let pid = entry
            .get("pid")
            .and_then(json_u64_nonneg)
            .filter(|&p| p > 0)?;
        if !pids.insert(pid) {
            return None;
        }
        let parent_pid = entry.get("parentPid").and_then(json_u64_nonneg)?;
        let name = entry
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| s.len() <= 256)?
            .to_string();
        let p_cpu_ms = entry.get("cpuTimeMs").and_then(json_f64_nonneg)?;
        let p_cpu_pct = json_opt_percent(entry.get("cpuPercent"))?;
        let p_mem = entry.get("memoryBytes").and_then(json_u64_nonneg)?;
        let p_priv = match entry.get("privateMemoryBytes") {
            None => None,
            Some(v) => Some(json_u64_nonneg(v)?),
        };
        let started_at = match entry.get("startedAt") {
            None => None,
            Some(v) => Some(json_u64_nonneg(v)?),
        };
        processes.push(ProcessResourceSample {
            pid,
            parent_pid,
            name,
            cpu_time_ms: p_cpu_ms,
            cpu_percent: p_cpu_pct,
            memory_bytes: p_mem,
            private_memory_bytes: p_priv,
            started_at,
        });
    }

    let gpu = match source.get("gpu") {
        None | Some(Value::Null) => None,
        Some(raw) => {
            let g = raw.as_object()?;
            let g_name = g
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| s.len() <= 256)?
                .to_string();
            let g_util = json_opt_percent(g.get("utilizationPercent"))?;
            let g_mem = match g.get("memoryBytes") {
                Some(Value::Null) => None,
                Some(v) => Some(json_u64_nonneg(v)?),
                None => return None,
            };
            let g_scope = match g.get("scope") {
                None => None,
                Some(v) => match v.as_str()? {
                    s @ ("system" | "desktop-process-tree") => Some(s.to_string()),
                    _ => return None,
                },
            };
            Some(GpuSample {
                name: g_name,
                utilization_percent: g_util,
                memory_bytes: g_mem,
                scope: g_scope,
            })
        }
    };

    Some(NativeResourceSample {
        sampled_at,
        scope: "desktop-process-tree".to_string(),
        cpu_percent,
        memory_bytes,
        private_memory_bytes,
        app_memory_bytes,
        agent_memory_bytes,
        peak_memory_bytes,
        cpu_time_ms,
        process_count,
        gpu,
        processes,
    })
}

pub fn attribute_processes(
    processes: &[ProcessResourceSample],
    runs: &[(String, Option<u64>)],
) -> HashMap<String, Vec<ProcessResourceSample>> {
    let parents: HashMap<u64, u64> = processes.iter().map(|p| (p.pid, p.parent_pid)).collect();
    let owners: HashMap<u64, &str> = runs
        .iter()
        .filter_map(|(id, pid)| pid.map(|p| (p, id.as_str())))
        .collect();
    let mut groups: HashMap<String, Vec<ProcessResourceSample>> = HashMap::new();
    for proc_sample in processes {
        let mut pid = Some(proc_sample.pid);
        let mut visited = HashSet::new();
        while let Some(curr) = pid {
            if curr == 0 || !visited.insert(curr) {
                break;
            }
            if let Some(&owner) = owners.get(&curr) {
                groups
                    .entry(owner.to_string())
                    .or_default()
                    .push(proc_sample.clone());
                break;
            }
            pid = parents.get(&curr).copied();
        }
    }
    groups
}

pub fn summarize_usage(
    plan_id: Option<&str>,
    tasks: &[Task],
    observations: &[RunObservation],
) -> UsageSummary {
    let measured: Vec<&RunResourceSummary> = observations
        .iter()
        .filter_map(|r| r.resources.as_ref())
        .collect();
    UsageSummary {
        plan_id: plan_id.map(str::to_string),
        task_count: tasks.len() as u64,
        run_count: observations.len() as u64,
        completed_runs: observations
            .iter()
            .filter(|r| !matches!(r.status.as_str(), "queued" | "running" | "taken_over"))
            .count() as u64,
        input_tokens: sum_opt_u64(observations.iter().map(|r| r.input_tokens)),
        output_tokens: sum_opt_u64(observations.iter().map(|r| r.output_tokens)),
        cost_usd: sum_opt_f64(observations.iter().map(|r| r.cost_usd)),
        credits: sum_opt_f64(observations.iter().map(|r| r.credits)),
        reported_credits: sum_opt_f64(observations.iter().map(|r| r.reported_credits)),
        coverage: UsageCoverage {
            token_runs: observations
                .iter()
                .filter(|r| r.input_tokens.is_some() || r.output_tokens.is_some())
                .count() as u64,
            cost_runs: observations.iter().filter(|r| r.cost_usd.is_some()).count() as u64,
            credit_runs: observations.iter().filter(|r| r.credits.is_some()).count() as u64,
            total_runs: observations.len() as u64,
        },
        resources: UsageResourceSummary {
            measured_runs: measured.len() as u64,
            peak_memory_bytes: measured.iter().map(|r| r.peak_memory_bytes).max(),
            observed_cpu_time_ms: if !measured.is_empty() {
                Some(measured.iter().map(|r| r.observed_cpu_time_ms).sum())
            } else {
                None
            },
        },
    }
}

// --- Win32 FFI host & process-tree sampler ---

#[cfg(windows)]
mod win_sampler {
    use std::collections::{HashMap, HashSet};
    use std::ffi::c_void;
    use std::mem::{size_of, zeroed};

    use crate::protocol::{ProcessResourceSample, SystemInfo};

    type Handle = *mut c_void;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const TH32CS_SNAPPROCESS: u32 = 0x2;
    const EPOCH_DIFF_TICKS: u64 = 116_444_736_000_000_000;

    #[repr(C)]
    #[derive(Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    #[repr(C)]
    struct MemoryStatusEx {
        dw_length: u32,
        dw_memory_load: u32,
        ull_total_phys: u64,
        ull_avail_phys: u64,
        ull_total_page_file: u64,
        ull_avail_page_file: u64,
        ull_total_virtual: u64,
        ull_avail_virtual: u64,
        ull_avail_extended_virtual: u64,
    }

    #[repr(C)]
    #[derive(Default)]
    struct SystemInfoWin32 {
        w_processor_architecture: u16,
        w_reserved: u16,
        dw_page_size: u32,
        lp_minimum_application_address: usize,
        lp_maximum_application_address: usize,
        dw_active_processor_mask: usize,
        dw_number_of_processors: u32,
        dw_processor_type: u32,
        dw_allocation_granularity: u32,
        w_processor_level: u16,
        w_processor_revision: u16,
    }

    #[repr(C)]
    struct ProcessEntryW {
        dw_size: u32,
        cnt_usage: u32,
        th32_process_id: u32,
        th32_default_heap_id: usize,
        th32_module_id: u32,
        cnt_threads: u32,
        th32_parent_process_id: u32,
        pc_pri_class_base: i32,
        dw_flags: u32,
        sz_exe_file: [u16; 260],
    }

    #[repr(C)]
    #[derive(Default)]
    struct ProcessMemoryCountersEx {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
        private_usage: usize,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalMemoryStatusEx(buffer: *mut MemoryStatusEx) -> i32;
        fn GetSystemInfo(info: *mut SystemInfoWin32);
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> Handle;
        fn Process32FirstW(snapshot: Handle, entry: *mut ProcessEntryW) -> i32;
        fn Process32NextW(snapshot: Handle, entry: *mut ProcessEntryW) -> i32;
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
        fn CloseHandle(handle: Handle) -> i32;
        fn GetModuleHandleA(module_name: *const u8) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, proc_name: *const std::ffi::c_char) -> *mut c_void;
        fn GetProcessTimes(
            process: Handle,
            creation: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
    }

    struct OwnedHandle(Handle);
    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    fn ft_to_u64(ft: &FileTime) -> u64 {
        ((ft.high as u64) << 32) | (ft.low as u64)
    }

    fn exe_name_from_wide(buf: &[u16; 260]) -> String {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let raw = String::from_utf16_lossy(&buf[..len]);
        let trimmed = raw
            .strip_suffix(".exe")
            .or_else(|| raw.strip_suffix(".EXE"))
            .unwrap_or(&raw);
        if trimmed.len() > 256 {
            trimmed[..256].to_string()
        } else {
            trimmed.to_string()
        }
    }

    pub fn system_info() -> SystemInfo {
        let mut ms = MemoryStatusEx {
            dw_length: size_of::<MemoryStatusEx>() as u32,
            dw_memory_load: 0,
            ull_total_phys: 0,
            ull_avail_phys: 0,
            ull_total_page_file: 0,
            ull_avail_page_file: 0,
            ull_total_virtual: 0,
            ull_avail_virtual: 0,
            ull_avail_extended_virtual: 0,
        };
        let mut total = 0_u64;
        let mut used = 0_u64;
        unsafe {
            if GlobalMemoryStatusEx(&mut ms) != 0 {
                total = ms.ull_total_phys;
                used = ms.ull_total_phys.saturating_sub(ms.ull_avail_phys);
            }
        }
        let mut si = SystemInfoWin32::default();
        unsafe {
            GetSystemInfo(&mut si);
        }
        SystemInfo {
            total_memory_bytes: total,
            used_memory_bytes: used,
            logical_cpu_count: (si.dw_number_of_processors.max(1)) as u64,
        }
    }

    struct RawProcStats {
        cpu_time_ms: f64,
        working_set_bytes: u64,
        private_bytes: u64,
        started_at: Option<u64>,
    }

    fn query_process(pid: u32) -> Option<RawProcStats> {
        let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if raw.is_null() {
            return None;
        }
        let handle = OwnedHandle(raw);

        let mut pmc = ProcessMemoryCountersEx {
            cb: size_of::<ProcessMemoryCountersEx>() as u32,
            ..Default::default()
        };
        let mem_ok = unsafe {
            let k32 = GetModuleHandleA(b"kernel32.dll\0".as_ptr());
            let proc_addr = if k32.is_null() {
                core::ptr::null_mut()
            } else {
                GetProcAddress(k32, c"K32GetProcessMemoryInfo".as_ptr())
            };
            if proc_addr.is_null() {
                0
            } else {
                let func: unsafe extern "system" fn(
                    Handle,
                    *mut ProcessMemoryCountersEx,
                    u32,
                ) -> i32 = core::mem::transmute(proc_addr);
                func(handle.0, &mut pmc, pmc.cb)
            }
        };
        if mem_ok == 0 {
            return None;
        }

        let (mut creation, mut exit, mut kernel, mut user) = (
            FileTime::default(),
            FileTime::default(),
            FileTime::default(),
            FileTime::default(),
        );
        let (cpu_time_ms, started_at) =
            if unsafe { GetProcessTimes(handle.0, &mut creation, &mut exit, &mut kernel, &mut user) }
                != 0
            {
                let cpu = (ft_to_u64(&kernel).saturating_add(ft_to_u64(&user)) as f64) / 10_000.0;
                let started = ft_to_u64(&creation)
                    .saturating_sub(EPOCH_DIFF_TICKS)
                    / 10_000;
                (cpu, Some(started))
            } else {
                (0.0, None)
            };

        Some(RawProcStats {
            cpu_time_ms,
            working_set_bytes: pmc.working_set_size as u64,
            private_bytes: pmc.private_usage as u64,
            started_at,
        })
    }

    pub struct TreeSample {
        pub processes: Vec<ProcessResourceSample>,
        pub delta_cpu_ms: f64,
        pub total_memory_bytes: u64,
        pub total_private_bytes: u64,
        pub app_memory_bytes: u64,
        pub agent_memory_bytes: u64,
        pub logical_cpus: u64,
    }

    pub fn sample_process_tree(
        current_pid: u32,
        owned_run_pids: &HashSet<u32>,
        elapsed_ms: f64,
        prev_cpu: &mut HashMap<(u64, u64), f64>,
    ) -> TreeSample {
        let sys = system_info();
        let logical_cpus = sys.logical_cpu_count.max(1);

        let mut parents: HashMap<u32, (u32, String)> = HashMap::new();
        let snap_raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snap_raw != -1isize as Handle {
            let snap = OwnedHandle(snap_raw);
            let mut entry: ProcessEntryW = unsafe { zeroed() };
            entry.dw_size = size_of::<ProcessEntryW>() as u32;
            if unsafe { Process32FirstW(snap.0, &mut entry) } != 0 {
                loop {
                    parents.insert(
                        entry.th32_process_id,
                        (entry.th32_parent_process_id, exe_name_from_wide(&entry.sz_exe_file)),
                    );
                    if unsafe { Process32NextW(snap.0, &mut entry) } == 0 {
                        break;
                    }
                }
            }
        }

        let mut included: HashSet<u32> = HashSet::new();
        included.insert(current_pid);
        for &pid in owned_run_pids {
            if pid > 0 {
                included.insert(pid);
            }
        }
        loop {
            let mut added = false;
            for (&pid, (parent, _)) in &parents {
                if included.contains(parent) && included.insert(pid) {
                    added = true;
                }
            }
            if !added {
                break;
            }
        }

        let mut processes = Vec::new();
        let mut identities: HashMap<u32, (String, u64)> = HashMap::new();
        let mut current_keys = HashSet::new();
        let mut delta_cpu_ms = 0.0;
        let mut total_memory_bytes = 0_u64;
        let mut total_private_bytes = 0_u64;

        let mut sorted_pids: Vec<u32> = included.into_iter().collect();
        sorted_pids.sort_unstable();

        for pid in sorted_pids {
            let Some(stats) = query_process(pid) else {
                continue;
            };
            let (parent_pid, name) = parents
                .get(&pid)
                .cloned()
                .unwrap_or_else(|| (0, "agent".to_string()));
            let key = (pid as u64, stats.started_at.unwrap_or(0));
            current_keys.insert(key);
            let last_cpu = prev_cpu.get(&key).copied().unwrap_or(0.0);
            let delta = (stats.cpu_time_ms - last_cpu).max(0.0);
            prev_cpu.insert(key, stats.cpu_time_ms);
            delta_cpu_ms += delta;

            total_memory_bytes = total_memory_bytes.saturating_add(stats.working_set_bytes);
            total_private_bytes = total_private_bytes.saturating_add(stats.private_bytes);
            identities.insert(pid, (name.to_ascii_lowercase(), stats.private_bytes));

            let cpu_percent = if elapsed_ms > 0.0 {
                Some((delta / elapsed_ms / (logical_cpus as f64) * 100.0).clamp(0.0, 100.0))
            } else {
                None
            };

            processes.push(ProcessResourceSample {
                pid: pid as u64,
                parent_pid: parent_pid as u64,
                name,
                cpu_time_ms: stats.cpu_time_ms,
                cpu_percent,
                memory_bytes: stats.working_set_bytes,
                private_memory_bytes: Some(stats.private_bytes),
                started_at: stats.started_at,
            });
        }

        prev_cpu.retain(|k, _| current_keys.contains(k));

        // Attribute direct app UI / console helper processes (`msedgewebview2`, `conhost`)
        // to app memory while keeping active agent run PIDs and their descendants in agent memory.
        let mut app_processes: HashSet<u32> = HashSet::new();
        if !owned_run_pids.contains(&current_pid) {
            app_processes.insert(current_pid);
        }
        loop {
            let mut added = false;
            for (&pid, (lower_name, _)) in &identities {
                if owned_run_pids.contains(&pid) {
                    continue;
                }
                let parent = parents.get(&pid).map(|(p, _)| *p).unwrap_or(0);
                if !app_processes.contains(&parent) {
                    continue;
                }
                if matches!(lower_name.as_str(), "msedgewebview2" | "conhost")
                    && app_processes.insert(pid)
                {
                    added = true;
                }
            }
            if !added {
                break;
            }
        }

        let app_memory_bytes: u64 = identities
            .iter()
            .filter(|(pid, _)| app_processes.contains(pid))
            .map(|(_, (_, priv_bytes))| *priv_bytes)
            .fold(0_u64, u64::saturating_add);
        let agent_memory_bytes = total_private_bytes.saturating_sub(app_memory_bytes);

        TreeSample {
            processes,
            delta_cpu_ms,
            total_memory_bytes,
            total_private_bytes,
            app_memory_bytes,
            agent_memory_bytes,
            logical_cpus,
        }
    }
}

#[cfg(not(windows))]
mod win_sampler {
    use std::collections::{HashMap, HashSet};
    use crate::protocol::{ProcessResourceSample, SystemInfo};

    pub struct TreeSample {
        pub processes: Vec<ProcessResourceSample>,
        pub delta_cpu_ms: f64,
        pub total_memory_bytes: u64,
        pub total_private_bytes: u64,
        pub app_memory_bytes: u64,
        pub agent_memory_bytes: u64,
        pub logical_cpus: u64,
    }

    pub fn system_info() -> SystemInfo {
        SystemInfo {
            total_memory_bytes: 0,
            used_memory_bytes: 0,
            logical_cpu_count: std::thread::available_parallelism().map(|n| n.get() as u64).unwrap_or(1),
        }
    }

    pub fn sample_process_tree(
        current_pid: u32,
        _owned_run_pids: &HashSet<u32>,
        _elapsed_ms: f64,
        _prev_cpu: &mut HashMap<(u64, u64), f64>,
    ) -> TreeSample {
        TreeSample {
            processes: vec![ProcessResourceSample {
                pid: current_pid as u64,
                parent_pid: 0,
                name: "fleet".into(),
                cpu_time_ms: 0.0,
                cpu_percent: None,
                memory_bytes: 0,
                private_memory_bytes: Some(0),
                started_at: None,
            }],
            delta_cpu_ms: 0.0,
            total_memory_bytes: 0,
            total_private_bytes: 0,
            app_memory_bytes: 0,
            agent_memory_bytes: 0,
            logical_cpus: system_info().logical_cpu_count,
        }
    }
}

// --- Observability state, persistence, and snapshots ---

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedRun {
    run_id: String,
    samples: u64,
    first_sampled_at: u64,
    last_sampled_at: u64,
    peak_memory_bytes: u64,
    peak_cpu_percent: Option<f64>,
    observed_cpu_time_ms: f64,
    process_cpu: BTreeMap<String, f64>,
}

impl PersistedRun {
    fn to_summary(&self) -> RunResourceSummary {
        RunResourceSummary {
            run_id: self.run_id.clone(),
            samples: self.samples,
            first_sampled_at: self.first_sampled_at,
            last_sampled_at: self.last_sampled_at,
            peak_memory_bytes: self.peak_memory_bytes,
            peak_cpu_percent: self.peak_cpu_percent,
            observed_cpu_time_ms: self.observed_cpu_time_ms,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistenceFile {
    version: u32,
    history: Vec<ResourceSample>,
    runs: Vec<PersistedRun>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LogFingerprint {
    file_exists: bool,
    file_len: u64,
    modified_secs: u64,
    modified_nanos: u32,
}

fn log_fingerprint(log_path: &Path) -> LogFingerprint {
    let Ok(meta) = fs::metadata(log_path) else {
        return LogFingerprint::default();
    };
    let (modified_secs, modified_nanos) = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| (d.as_secs(), d.subsec_nanos()))
        .unwrap_or((0, 0));
    LogFingerprint {
        file_exists: true,
        file_len: meta.len(),
        modified_secs,
        modified_nanos,
    }
}

fn is_terminal_status(status: &str) -> bool {
    !matches!(status, "running" | "queued" | "taken_over")
}

fn is_valid_counters(counters: &Counters) -> bool {
    counters
        .iter()
        .all(|slot| slot.is_none_or(|v| v.is_finite() && v >= 0.0))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CachedRunInfo {
    fingerprint: LogFingerprint,
    last_seq: u64,
    activity: String,
    last_event_at: Option<u64>,
    has_model: bool,
    has_usage: bool,
    ledger: ModelUsageLedger,
}

impl CachedRunInfo {
    fn from_run_info(fingerprint: LogFingerprint, info: &RunInfo) -> Self {
        Self {
            fingerprint,
            last_seq: info.last_seq,
            activity: info.activity.clone(),
            last_event_at: info.last_event_at,
            has_model: info.has_model,
            has_usage: info.has_usage,
            ledger: info.ledger.clone(),
        }
    }

    fn to_run_info(&self) -> RunInfo {
        RunInfo {
            last_seq: self.last_seq,
            activity: self.activity.clone(),
            last_event_at: self.last_event_at,
            ledger: self.ledger.clone(),
            raw_seeded: true,
            has_model: self.has_model,
            has_usage: self.has_usage,
        }
    }

    fn is_valid(&self) -> bool {
        let l = &self.ledger;
        is_valid_counters(&l.aggregate)
            && l.identity_order.len() <= 1_000
            && l.allocation_order.len() <= 1_000
            && l.identity_order.iter().all(|k| l.identities.contains_key(k))
            && l.identities.values().all(|m| !m.name.is_empty())
            && l.allocation_order.iter().all(|k| l.allocations.contains_key(k))
            && l.allocations.values().all(|a| is_valid_counters(&a.counters))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RunCacheEntry {
    run_id: String,
    #[serde(flatten)]
    info: CachedRunInfo,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RunCacheFile {
    version: u32,
    runs: Vec<RunCacheEntry>,
}

struct RunInfo {
    last_seq: u64,
    activity: String,
    last_event_at: Option<u64>,
    ledger: ModelUsageLedger,
    raw_seeded: bool,
    has_model: bool,
    has_usage: bool,
}

impl Default for RunInfo {
    fn default() -> Self {
        Self {
            last_seq: 0,
            activity: "Chờ agent".to_string(),
            last_event_at: None,
            ledger: ModelUsageLedger::default(),
            raw_seeded: false,
            has_model: false,
            has_usage: false,
        }
    }
}

fn truncate_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

fn track_model(info: &mut RunInfo, event: &Value) {
    let Some(model) = event.get("model").and_then(Value::as_str) else {
        return;
    };
    let source = if event.get("source").and_then(Value::as_str) == Some("configured") {
        "configured"
    } else {
        "reported"
    };
    let provider = event.get("provider").and_then(Value::as_str);
    info.ledger.add_model(model, source, provider);
}

fn apply_event(info: &mut RunInfo, stored: &StoredEvent) {
    if stored.seq <= info.last_seq {
        return;
    }
    info.last_seq = stored.seq;
    info.last_event_at = Some(stored.ts);
    let ev = &stored.event;
    let kind = ev.get("kind").and_then(Value::as_str).unwrap_or("");
    match kind {
        "model" => {
            info.has_model = true;
            track_model(info, ev);
        }
        "usage" => {
            info.has_usage = true;
            info.ledger.add_usage(ev);
        }
        "message" | "error" => {
            let text = ev.get("text").and_then(Value::as_str).unwrap_or("");
            info.activity = truncate_chars(text, 300);
        }
        "command" => {
            let cmd = ev.get("cmd").and_then(Value::as_str).unwrap_or("");
            let prefix = if ev.get("exitCode").is_some_and(|v| !v.is_null()) {
                "Đã chạy"
            } else {
                "Chạy"
            };
            info.activity = truncate_chars(&format!("{prefix}: {cmd}"), 300);
        }
        "file_edit" => {
            let path = ev.get("path").and_then(Value::as_str).unwrap_or("");
            info.activity = truncate_chars(&format!("Sửa tệp: {path}"), 300);
        }
        "tool" => {
            let name = ev.get("name").and_then(Value::as_str).unwrap_or("");
            let detail = ev.get("detail").and_then(Value::as_str).unwrap_or("");
            let joined = format!("{name} {detail}");
            info.activity = truncate_chars(joined.trim(), 300);
        }
        "check" => {
            let passed = ev.get("passed").and_then(Value::as_bool).unwrap_or(false);
            let cmd = ev.get("cmd").and_then(Value::as_str).unwrap_or("");
            let tag = if passed { "PASS" } else { "FAIL" };
            info.activity = truncate_chars(&format!("Kiểm tra {tag}: {cmd}"), 300);
        }
        _ => {}
    }
}

struct ObsState {
    summaries: HashMap<String, PersistedRun>,
    summary_order: VecDeque<String>,
    info: HashMap<String, RunInfo>,
    run_cache: HashMap<String, CachedRunInfo>,
    run_cache_order: VecDeque<String>,
    run_cache_dirty: bool,
    history: Vec<ResourceSample>,
    latest: Option<ResourceSample>,
    last_persist_at: u64,
    peak_memory_bytes: u64,
    total_cpu_ms: f64,
    prev_process_cpu: HashMap<(u64, u64), f64>,
    prev_sample_instant: Option<Instant>,
    configured_models: HashMap<String, String>,
}

impl Default for ObsState {
    fn default() -> Self {
        Self {
            summaries: HashMap::new(),
            summary_order: VecDeque::new(),
            info: HashMap::new(),
            run_cache: HashMap::new(),
            run_cache_order: VecDeque::new(),
            run_cache_dirty: false,
            history: Vec::new(),
            latest: None,
            last_persist_at: 0,
            peak_memory_bytes: 0,
            total_cpu_ms: 0.0,
            prev_process_cpu: HashMap::new(),
            prev_sample_instant: None,
            configured_models: HashMap::new(),
        }
    }
}

fn read_app_version() -> String {
    for root in default_search_roots() {
        let pkg = root.join("package.json");
        if pkg.is_file() {
            if let Ok(raw) = fs::read_to_string(&pkg) {
                if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                    if let Some(ver) = val.get("version").and_then(Value::as_str) {
                        if !ver.trim().is_empty() {
                            return ver.to_string();
                        }
                    }
                }
            }
        }
    }
    "2.7.45".to_string()
}

pub struct Observability {
    store: Arc<Store>,
    bus: CoreBus,
    paths: CorePaths,
    state: Arc<Mutex<ObsState>>,
    rx: Arc<Mutex<Option<(u64, Receiver<BusMsg>)>>>,
    stop: Arc<(Mutex<bool>, Condvar)>,
    worker: Mutex<Option<JoinHandle<()>>>,
    started_at: Instant,
    version: String,
}

impl Observability {
    pub fn new(store: Arc<Store>, bus: CoreBus, paths: CorePaths) -> Self {
        let mut state = ObsState::default();
        Self::restore_into(&paths.data_dir, &mut state);
        Self::restore_run_cache_into(&paths.data_dir, &mut state);
        Self {
            store,
            bus,
            paths,
            state: Arc::new(Mutex::new(state)),
            rx: Arc::new(Mutex::new(None)),
            stop: Arc::new((Mutex::new(false), Condvar::new())),
            worker: Mutex::new(None),
            started_at: Instant::now(),
            version: read_app_version(),
        }
    }

    pub fn start(&self) {
        let mut worker = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        if worker.is_some() {
            return;
        }
        {
            let mut stopped = self.stop.0.lock().unwrap_or_else(|e| e.into_inner());
            *stopped = false;
        }
        let sub = self.bus.subscribe();
        {
            let mut rx_guard = self.rx.lock().unwrap_or_else(|e| e.into_inner());
            *rx_guard = Some(sub);
        }
        self.sample_at(now_ms());

        let store = Arc::clone(&self.store);
        let paths = self.paths.clone();
        let state = Arc::clone(&self.state);
        let rx_slot = Arc::clone(&self.rx);
        let stop = Arc::clone(&self.stop);

        let handle = thread::Builder::new()
            .name("fleet-observability".into())
            .spawn(move || {
                let mut last_sample = Instant::now();
                loop {
                    {
                        let guard = stop.0.lock().unwrap_or_else(|e| e.into_inner());
                        if *guard {
                            break;
                        }
                        let (guard, _) = stop
                            .1
                            .wait_timeout(guard, Duration::from_millis(250))
                            .unwrap_or_else(|e| e.into_inner());
                        if *guard {
                            break;
                        }
                    }
                    Self::drain_bus(&store, &rx_slot, &state);
                    if last_sample.elapsed() >= Duration::from_millis(SAMPLE_INTERVAL_MS) {
                        Self::sample_with(&store, &paths.data_dir, &state, now_ms());
                        last_sample = Instant::now();
                    }
                }
            })
            .ok();
        *worker = handle;
    }

    pub fn close(&self) {
        {
            let mut stopped = self.stop.0.lock().unwrap_or_else(|e| e.into_inner());
            *stopped = true;
            self.stop.1.notify_all();
        }
        let handle = {
            let mut worker = self.worker.lock().unwrap_or_else(|e| e.into_inner());
            worker.take()
        };
        if let Some(handle) = handle {
            let _ = handle.join();
        }
        Self::drain_bus(&self.store, &self.rx, &self.state);
        let sub_id = {
            let mut rx_guard = self.rx.lock().unwrap_or_else(|e| e.into_inner());
            rx_guard.take().map(|(id, _)| id)
        };
        if let Some(id) = sub_id {
            self.bus.unsubscribe(id);
        }
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Self::persist_state(&self.paths.data_dir, &mut st);
    }

    pub fn snapshot(&self, plan_id: Option<&str>) -> Result<ObservabilitySnapshot> {
        self.snapshot_at(plan_id, now_ms())
    }

    fn snapshot_at(&self, plan_id: Option<&str>, now: u64) -> Result<ObservabilitySnapshot> {
        Self::drain_bus(&self.store, &self.rx, &self.state);

        let need_sample = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            match st.latest.as_ref() {
                None => true,
                Some(latest) => now.saturating_sub(latest.sampled_at) >= SAMPLE_INTERVAL_MS,
            }
        };
        if need_sample {
            self.sample_at(now);
        }

        let all_tasks = self.store.list_tasks(None, None)?;
        let all_runs = self.store.list_runs(None, None)?;
        let all_plans = self.store.list_plans()?;

        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Self::refresh_configured_models(&self.paths.config(), &mut st);

        let all_observations: Vec<RunObservation> = all_runs
            .iter()
            .map(|run| Self::observe_run(&self.store, &mut st, run, now))
            .collect();
        Self::cap_run_cache(&mut st, &all_runs);
        if st.run_cache_dirty {
            Self::persist_run_cache(&self.paths.data_dir, &mut st);
        }

        let filtered_tasks: Vec<Task> = match plan_id {
            None => all_tasks.clone(),
            Some(pid) => all_tasks
                .iter()
                .filter(|t| t.plan_id == pid)
                .cloned()
                .collect(),
        };
        let filtered_task_ids: HashSet<&str> =
            filtered_tasks.iter().map(|t| t.id.as_str()).collect();
        let runs: Vec<RunObservation> = all_observations
            .iter()
            .filter(|r| filtered_task_ids.contains(r.task_id.as_str()))
            .cloned()
            .collect();

        let plans: Vec<UsageSummary> = all_plans
            .iter()
            .map(|plan| {
                let p_tasks: Vec<Task> = all_tasks
                    .iter()
                    .filter(|t| t.plan_id == plan.id)
                    .cloned()
                    .collect();
                let p_ids: HashSet<&str> = p_tasks.iter().map(|t| t.id.as_str()).collect();
                let p_obs: Vec<RunObservation> = all_observations
                    .iter()
                    .filter(|r| p_ids.contains(r.task_id.as_str()))
                    .cloned()
                    .collect();
                summarize_usage(Some(&plan.id), &p_tasks, &p_obs)
            })
            .collect();

        let resource = st
            .latest
            .clone()
            .unwrap_or_else(|| ResourceSample {
                sampled_at: now,
                scope: "desktop-process-tree".into(),
                cpu_percent: None,
                memory_bytes: 0,
                private_memory_bytes: None,
                app_memory_bytes: None,
                agent_memory_bytes: None,
                top_processes: Some(Vec::new()),
                peak_memory_bytes: 0,
                cpu_time_ms: 0.0,
                process_count: 0,
                gpu: None,
            });
        let history = st.history.clone();
        drop(st);

        let active_jobs: Vec<RunObservation> = runs
            .iter()
            .filter(|r| matches!(r.status.as_str(), "running" | "queued" | "taken_over"))
            .cloned()
            .collect();
        let usage = summarize_usage(plan_id, &filtered_tasks, &runs);
        let usage_by_tool = usage_by_tool(&runs);
        let usage_by_model = usage_by_model(&runs);
        let system = win_sampler::system_info();

        let mut notes = vec![
            if resource.scope == "desktop-process-tree" {
                "CPU/RAM bao gồm cửa sổ desktop, server và các tiến trình con đang đo."
                    .to_string()
            } else {
                "CPU/RAM hiện chỉ đo tiến trình lõi; mở app desktop để đo cả cây tiến trình."
                    .to_string()
            },
            "Token, USD và credit chỉ cộng số liệu agent báo; thiếu dữ liệu được giữ là chưa rõ. Không quy đổi credit thuê bao từ USD/token.".to_string(),
            "Tài nguyên theo run được lấy mẫu mỗi 5 giây; tiến trình tồn tại ngắn giữa hai mẫu có thể không được ghi nhận. RAM là working set, không phải tổng RAM tiêu thụ theo thời gian.".to_string(),
        ];
        match resource.gpu.as_ref() {
            None => notes.push(
                "GPU chưa có nguồn đo khả dụng; không suy diễn mức sử dụng GPU từ CPU hoặc agent."
                    .to_string(),
            ),
            Some(gpu) if gpu.scope.as_deref() == Some("system") => notes.push(
                "GPU là mức sử dụng toàn thiết bị trên máy, bao gồm các ứng dụng khác; không quy cho Fleet hoặc một run cụ thể.".to_string(),
            ),
            Some(gpu) if gpu.scope.as_deref() == Some("desktop-process-tree") => notes.push(
                "GPU desktop lấy từ bộ đếm Windows của các tiến trình Fleet: phần trăm là engine bận nhất, không cộng các engine; bộ nhớ là dedicated GPU memory của các tiến trình được đo.".to_string(),
            ),
            Some(_) => {}
        }

        Ok(ObservabilitySnapshot {
            sampled_at: now,
            app: ObservabilityAppInfo {
                version: self.version.clone(),
                platform: if cfg!(windows) {
                    "win32".into()
                } else {
                    std::env::consts::OS.into()
                },
                node_version: format!("rust-{}", env!("CARGO_PKG_VERSION")),
                uptime_ms: self.started_at.elapsed().as_millis() as u64,
                desktop: resource.scope == "desktop-process-tree",
            },
            resource,
            history,
            system,
            usage,
            plans,
            runs,
            active_jobs,
            usage_by_tool,
            usage_by_model,
            notes,
        })
    }

    fn drain_bus(
        store: &Arc<Store>,
        rx_slot: &Arc<Mutex<Option<(u64, Receiver<BusMsg>)>>>,
        state: &Arc<Mutex<ObsState>>,
    ) {
        let mut events = Vec::new();
        {
            let mut guard = rx_slot.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((_, ref rx)) = *guard {
                loop {
                    match rx.try_recv() {
                        Ok(BusMsg::Event { stored, .. }) => events.push(stored),
                        Ok(_) => continue,
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => {
                            *guard = None;
                            break;
                        }
                    }
                }
            }
        }
        if events.is_empty() {
            return;
        }
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        for stored in events {
            let info = Self::ensure_info(store, &mut st, &stored.run_id);
            apply_event(info, &stored);
        }
    }

    fn apply_parsed_raw_event(info: &mut RunInfo, ev: &Value, had_model: bool, had_usage: bool) {
        match ev.get("kind").and_then(Value::as_str) {
            Some("model") if !had_model => track_model(info, ev),
            Some("usage") if !had_usage => info.ledger.add_usage(ev),
            _ => {}
        }
    }

    fn ensure_info<'a>(
        store: &Arc<Store>,
        st: &'a mut ObsState,
        run_id: &str,
    ) -> &'a mut RunInfo {
        if !st.info.contains_key(run_id) {
            let mut info = RunInfo::default();
            let _ = store.visit_events(run_id, None, |ev| {
                apply_event(&mut info, &ev);
            });
            st.info.insert(run_id.to_string(), info);
        }
        st.info.get_mut(run_id).expect("inserted above")
    }

    fn seed_raw(store: &Arc<Store>, info: &mut RunInfo, run: &Run) {
        if info.raw_seeded {
            return;
        }
        info.raw_seeded = true;
        let had_model = info.has_model;
        let had_usage = info.has_usage;
        if had_model && had_usage {
            return;
        }
        let mut parser =
            adapters::metadata::with_metadata(adapters::get_adapter(&run.agent).create_parser(), &run.agent, None);
        let _ = store.visit_events(&run.id, None, |entry| {
            if entry.event.get("kind").and_then(Value::as_str) != Some("raw") {
                return;
            }
            let text = entry.event.get("text").and_then(Value::as_str).unwrap_or("");
            let stream = entry
                .event
                .get("stream")
                .and_then(Value::as_str)
                .unwrap_or("stdout");
            for ev in parser.parse(text, stream) {
                Self::apply_parsed_raw_event(info, &ev, had_model, had_usage);
            }
        });
    }

    /// Cold-scan a run's JSONL log in a single pass, buffering `raw` lines only until
    /// both normalized `model` and `usage` events are seen.
    fn ensure_info_and_seed<'a>(
        store: &Arc<Store>,
        st: &'a mut ObsState,
        run: &Run,
    ) -> &'a mut RunInfo {
        if !st.info.contains_key(&run.id) {
            let mut info = RunInfo::default();
            let mut raw_lines: Vec<(String, String)> = Vec::new();
            let _ = store.visit_events(&run.id, None, |stored| {
                apply_event(&mut info, &stored);
                if !(info.has_model && info.has_usage) {
                    if stored.event.get("kind").and_then(Value::as_str) == Some("raw") {
                        let text = stored
                            .event
                            .get("text")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let stream = stored
                            .event
                            .get("stream")
                            .and_then(Value::as_str)
                            .unwrap_or("stdout")
                            .to_string();
                        raw_lines.push((text, stream));
                    }
                } else if !raw_lines.is_empty() {
                    raw_lines.clear();
                    raw_lines.shrink_to_fit();
                }
            });
            info.raw_seeded = true;
            let had_model = info.has_model;
            let had_usage = info.has_usage;
            if !(had_model && had_usage) && !raw_lines.is_empty() {
                let mut parser = adapters::metadata::with_metadata(
                    adapters::get_adapter(&run.agent).create_parser(),
                    &run.agent,
                    None,
                );
                for (text, stream) in &raw_lines {
                    for ev in parser.parse(text, stream) {
                        Self::apply_parsed_raw_event(&mut info, &ev, had_model, had_usage);
                    }
                }
            }
            st.info.insert(run.id.clone(), info);
        } else {
            let info = st.info.get_mut(&run.id).expect("checked contains_key");
            if !info.raw_seeded {
                Self::seed_raw(store, info, run);
            }
        }
        st.info.get_mut(&run.id).expect("inserted above")
    }

    fn refresh_configured_models(config_path: &Path, st: &mut ObsState) {
        st.configured_models.clear();
        let Ok(raw) = fs::read_to_string(config_path) else {
            return;
        };
        let Ok(val) = serde_json::from_str::<Value>(&raw) else {
            return;
        };
        let Some(agents) = val.get("agents").and_then(Value::as_object) else {
            return;
        };
        for (agent, entry) in agents {
            let Some(args_val) = entry.get("extraArgs").and_then(Value::as_array) else {
                continue;
            };
            let args: Vec<String> = args_val
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect();
            if let Some(model) = adapters::metadata::configured_model(&args) {
                st.configured_models.insert(agent.clone(), model);
            }
        }
    }

    fn upsert_run_cache(st: &mut ObsState, run_id: &str, entry: CachedRunInfo) {
        if st.run_cache.get(run_id) == Some(&entry) {
            return;
        }
        if !st.run_cache.contains_key(run_id) {
            st.run_cache_order.push_back(run_id.to_string());
        }
        st.run_cache.insert(run_id.to_string(), entry);
        st.run_cache_dirty = true;
    }

    fn cap_run_cache(st: &mut ObsState, all_runs: &[Run]) {
        if st.run_cache.len() <= SUMMARY_LIMIT {
            return;
        }
        let present: HashSet<&str> = all_runs.iter().map(|r| r.id.as_str()).collect();
        let before = st.run_cache.len();
        st.run_cache.retain(|id, _| present.contains(id.as_str()));
        if st.run_cache.len() > SUMMARY_LIMIT {
            let keep: HashSet<&str> = all_runs
                .iter()
                .rev()
                .filter(|r| st.run_cache.contains_key(&r.id))
                .take(SUMMARY_LIMIT)
                .map(|r| r.id.as_str())
                .collect();
            st.run_cache.retain(|id, _| keep.contains(id.as_str()));
        }
        st.run_cache_order.retain(|id| st.run_cache.contains_key(id));
        if st.run_cache.len() != before {
            st.run_cache_dirty = true;
        }
    }

    fn observe_run(store: &Arc<Store>, st: &mut ObsState, run: &Run, now: u64) -> RunObservation {
        let configured_for_agent = st.configured_models.get(&run.agent).cloned();
        let persisted_summary = st.summaries.get(&run.id).map(PersistedRun::to_summary);
        let terminal = is_terminal_status(&run.status);
        let mut computed_fp: Option<LogFingerprint> = None;

        if !st.info.contains_key(&run.id) && terminal {
            let fp = log_fingerprint(&store.paths().log_file_path(&run.id));
            if let Some(cached) = st.run_cache.get(&run.id) {
                if cached.fingerprint == fp {
                    st.info.insert(run.id.clone(), cached.to_run_info());
                }
            }
            computed_fp = Some(fp);
        }

        let _ = Self::ensure_info_and_seed(store, st, run);

        if terminal {
            let info_ref = st.info.get(&run.id).expect("populated above");
            let needs_cache_update = match st.run_cache.get(&run.id) {
                None => true,
                Some(cached) => {
                    cached.last_seq != info_ref.last_seq
                        || computed_fp
                            .as_ref()
                            .is_some_and(|fp| &cached.fingerprint != fp)
                }
            };
            if needs_cache_update {
                let fp = computed_fp
                    .unwrap_or_else(|| log_fingerprint(&store.paths().log_file_path(&run.id)));
                let entry = CachedRunInfo::from_run_info(fp, info_ref);
                Self::upsert_run_cache(st, &run.id, entry);
            }
        } else if st.run_cache.remove(&run.id).is_some() {
            st.run_cache_order.retain(|id| id != &run.id);
            st.run_cache_dirty = true;
        }

        let info = st.info.get(&run.id).expect("populated above");

        let reported_models = info.ledger.models();
        let configured = if reported_models.is_empty()
            && matches!(run.status.as_str(), "queued" | "running")
        {
            configured_for_agent
        } else {
            None
        };

        let mut models = reported_models;
        if let Some(ref cfg_model) = configured {
            models.push(ModelIdentity {
                name: cfg_model.clone(),
                provider: None,
                source: "configured".to_string(),
                generic: is_generic_model(cfg_model),
            });
        }

        let primary = info.ledger.primary();
        let totals = info.ledger.totals([
            run.input_tokens.map(|v| v as f64),
            run.output_tokens.map(|v| v as f64),
            run.cost_usd,
            None,
            None,
        ]);

        let model = primary
            .as_ref()
            .map(|m| m.name.clone())
            .or_else(|| configured.clone());
        let model_source = primary
            .as_ref()
            .map(|m| m.source.clone())
            .unwrap_or_else(|| {
                if configured.is_some() {
                    "configured".to_string()
                } else {
                    "unknown".to_string()
                }
            });

        let silent_for_ms = if run.status == "running" {
            let anchor = info.last_event_at.or(run.started_at).unwrap_or(now);
            Some(now.saturating_sub(anchor))
        } else {
            None
        };

        RunObservation {
            task_id: run.task_id.clone(),
            run_id: run.id.clone(),
            agent: run.agent.clone(),
            status: run.status.clone(),
            model,
            model_source,
            models,
            current_activity: info.activity.clone(),
            last_event_at: info.last_event_at,
            silent_for_ms,
            input_tokens: to_u64_tokens(totals[IDX_INPUT]),
            output_tokens: to_u64_tokens(totals[IDX_OUTPUT]),
            cost_usd: totals[IDX_COST],
            credits: totals[IDX_CREDITS],
            reported_credits: totals[IDX_REPORTED_CREDITS],
            usage_by_model: info.ledger.rows(&run.agent, totals),
            resources: persisted_summary,
        }
    }

    fn sample_at(&self, now: u64) {
        Self::sample_with(&self.store, &self.paths.data_dir, &self.state, now);
    }

    fn sample_with(
        store: &Arc<Store>,
        data_dir: &Path,
        state: &Arc<Mutex<ObsState>>,
        now: u64,
    ) {
        let external = Self::read_external_resources_json(data_dir, now);
        let active_runs: Vec<(String, Option<u64>)> = store
            .list_runs(None, None)
            .unwrap_or_default()
            .into_iter()
            .filter(|r| matches!(r.status.as_str(), "running" | "taken_over") && r.pid.is_some())
            .map(|r| (r.id, r.pid))
            .collect();

        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        let native = if let Some(ext) = external {
            ext
        } else {
            let owned_pids: HashSet<u32> = active_runs
                .iter()
                .filter_map(|(_, pid)| pid.and_then(|p| u32::try_from(p).ok()))
                .collect();
            let elapsed_ms = st
                .prev_sample_instant
                .map(|t| t.elapsed().as_secs_f64() * 1_000.0)
                .unwrap_or(0.0);
            let tree = win_sampler::sample_process_tree(
                std::process::id(),
                &owned_pids,
                elapsed_ms,
                &mut st.prev_process_cpu,
            );
            st.prev_sample_instant = Some(Instant::now());
            st.total_cpu_ms += tree.delta_cpu_ms;
            st.peak_memory_bytes = st.peak_memory_bytes.max(tree.total_memory_bytes);
            let cpu_percent = if elapsed_ms > 0.0 {
                Some(
                    (tree.delta_cpu_ms / elapsed_ms / (tree.logical_cpus.max(1) as f64) * 100.0)
                        .clamp(0.0, 100.0),
                )
            } else {
                None
            };
            NativeResourceSample {
                sampled_at: now,
                scope: "desktop-process-tree".to_string(),
                cpu_percent,
                memory_bytes: tree.total_memory_bytes,
                private_memory_bytes: Some(tree.total_private_bytes),
                app_memory_bytes: Some(tree.app_memory_bytes),
                agent_memory_bytes: Some(tree.agent_memory_bytes),
                peak_memory_bytes: st.peak_memory_bytes,
                cpu_time_ms: st.total_cpu_ms,
                process_count: tree.processes.len() as u64,
                gpu: None,
                processes: tree.processes,
            }
        };

        let mut top = native.processes.clone();
        top.sort_by(|a, b| {
            let ba = b.private_memory_bytes.unwrap_or(b.memory_bytes);
            let aa = a.private_memory_bytes.unwrap_or(a.memory_bytes);
            ba.cmp(&aa).then_with(|| a.pid.cmp(&b.pid))
        });
        top.truncate(3);

        let sample = ResourceSample {
            sampled_at: native.sampled_at,
            scope: native.scope.clone(),
            cpu_percent: native.cpu_percent,
            memory_bytes: native.memory_bytes,
            private_memory_bytes: native.private_memory_bytes,
            app_memory_bytes: native.app_memory_bytes,
            agent_memory_bytes: native.agent_memory_bytes,
            top_processes: Some(top),
            peak_memory_bytes: native.peak_memory_bytes,
            cpu_time_ms: native.cpu_time_ms,
            process_count: native.process_count,
            gpu: native.gpu.clone(),
        };

        let new_sample = st
            .latest
            .as_ref()
            .is_none_or(|prev| prev.scope != sample.scope || prev.sampled_at != sample.sampled_at);
        st.latest = Some(sample.clone());

        if new_sample {
            let cutoff = now.saturating_sub((HISTORY_LIMIT as u64) * SAMPLE_INTERVAL_MS);
            st.history.push(sample);
            st.history.retain(|entry| entry.sampled_at >= cutoff);
            if st.history.len() > HISTORY_LIMIT {
                let excess = st.history.len() - HISTORY_LIMIT;
                st.history.drain(0..excess);
            }
            Self::measure_runs(&mut st, &native, &active_runs);
        }

        if now.saturating_sub(st.last_persist_at) >= PERSIST_INTERVAL_MS {
            Self::persist_state(data_dir, &mut st);
        }
    }

    fn read_external_resources_json(data_dir: &Path, now: u64) -> Option<NativeResourceSample> {
        let file = data_dir.join("resources.json");
        let meta = fs::metadata(&file).ok()?;
        if meta.len() > MAX_TELEMETRY_BYTES {
            return None;
        }
        let raw = fs::read_to_string(&file).ok()?;
        let val: Value = serde_json::from_str(&raw).ok()?;
        parse_native_sample(&val, now)
    }

    fn measure_runs(
        st: &mut ObsState,
        sample: &NativeResourceSample,
        active_runs: &[(String, Option<u64>)],
    ) {
        let active_ids: HashSet<&str> = active_runs.iter().map(|(id, _)| id.as_str()).collect();
        for (run_id, summary) in st.summaries.iter_mut() {
            if !active_ids.contains(run_id.as_str()) {
                summary.process_cpu.clear();
            }
        }

        let groups = attribute_processes(&sample.processes, active_runs);
        for (run_id, processes) in groups {
            if !st.summaries.contains_key(&run_id) {
                st.summary_order.push_back(run_id.clone());
                st.summaries.insert(
                    run_id.clone(),
                    PersistedRun {
                        run_id: run_id.clone(),
                        samples: 0,
                        first_sampled_at: sample.sampled_at,
                        last_sampled_at: 0,
                        peak_memory_bytes: 0,
                        peak_cpu_percent: None,
                        observed_cpu_time_ms: 0.0,
                        process_cpu: BTreeMap::new(),
                    },
                );
            }
            let summary = st.summaries.get_mut(&run_id).expect("inserted above");
            if summary.last_sampled_at >= sample.sampled_at {
                continue;
            }
            summary.samples += 1;
            summary.last_sampled_at = sample.sampled_at;

            let sum_mem: u64 = processes
                .iter()
                .map(|p| p.memory_bytes)
                .fold(0_u64, u64::saturating_add);
            summary.peak_memory_bytes = summary.peak_memory_bytes.max(sum_mem);

            let known_cpu: Vec<f64> = processes.iter().filter_map(|p| p.cpu_percent).collect();
            if !known_cpu.is_empty() {
                let cpu_sum = known_cpu.iter().sum::<f64>().clamp(0.0, 100.0);
                summary.peak_cpu_percent = Some(summary.peak_cpu_percent.unwrap_or(0.0).max(cpu_sum));
            }

            let mut known_proc_count = summary.process_cpu.len();
            for proc_sample in &processes {
                let key = match proc_sample.started_at {
                    Some(ts) => format!("{}:{ts}", proc_sample.pid),
                    None => format!("{}:{}", proc_sample.pid, proc_sample.name),
                };
                if !summary.process_cpu.contains_key(&key) {
                    if known_proc_count >= 2_000 {
                        continue;
                    }
                    known_proc_count += 1;
                }
                let previous = summary.process_cpu.get(&key).copied().unwrap_or(0.0);
                let delta = (proc_sample.cpu_time_ms - previous).max(0.0);
                summary.observed_cpu_time_ms += delta;
                summary
                    .process_cpu
                    .insert(key, previous.max(proc_sample.cpu_time_ms));
            }
        }

        while st.summaries.len() > SUMMARY_LIMIT {
            if let Some(oldest) = st.summary_order.pop_front() {
                st.summaries.remove(&oldest);
            } else {
                break;
            }
        }
    }

    fn restore_into(data_dir: &Path, st: &mut ObsState) {
        let file = data_dir.join("observability.json");
        let Ok(meta) = fs::metadata(&file) else {
            return;
        };
        if meta.len() > MAX_PERSIST_BYTES {
            return;
        }
        let Ok(raw) = fs::read_to_string(&file) else {
            return;
        };
        let Ok(saved) = serde_json::from_str::<PersistenceFile>(&raw) else {
            return;
        };
        if saved.version != 1 {
            return;
        }
        let start = saved.runs.len().saturating_sub(SUMMARY_LIMIT);
        for summary in saved.runs.into_iter().skip(start) {
            if !summary.observed_cpu_time_ms.is_finite() || summary.observed_cpu_time_ms < 0.0 {
                continue;
            }
            if let Some(pct) = summary.peak_cpu_percent {
                if !pct.is_finite() || !(0.0..=100.0).contains(&pct) {
                    continue;
                }
            }
            if summary.process_cpu.len() > 10_000
                || summary
                    .process_cpu
                    .iter()
                    .any(|(k, v)| k.len() > 512 || !v.is_finite() || *v < 0.0)
            {
                continue;
            }
            st.summary_order.push_back(summary.run_id.clone());
            st.summaries.insert(summary.run_id.clone(), summary);
        }
    }

    fn persist_state(data_dir: &Path, st: &mut ObsState) {
        let runs: Vec<PersistedRun> = st
            .summary_order
            .iter()
            .filter_map(|id| st.summaries.get(id).cloned())
            .collect();
        let saved = PersistenceFile {
            version: 1,
            history: Vec::new(),
            runs,
        };
        let file = data_dir.join("observability.json");
        let temp = data_dir.join(format!("observability.json.{}.tmp", std::process::id()));
        if let Ok(json_str) = serde_json::to_string(&saved) {
            if fs::write(&temp, json_str.as_bytes()).is_ok() {
                let _ = fs::rename(&temp, &file);
                st.last_persist_at = now_ms();
            } else {
                let _ = fs::remove_file(&temp);
            }
        }
        Self::persist_run_cache(data_dir, st);
    }

    fn restore_run_cache_into(data_dir: &Path, st: &mut ObsState) {
        let file = data_dir.join("observability-run-cache.json");
        let Ok(meta) = fs::metadata(&file) else {
            return;
        };
        if meta.len() > MAX_RUN_CACHE_BYTES {
            return;
        }
        let Ok(raw) = fs::read_to_string(&file) else {
            return;
        };
        let Ok(saved) = serde_json::from_str::<RunCacheFile>(&raw) else {
            return;
        };
        if saved.version != 1 {
            return;
        }
        let start = saved.runs.len().saturating_sub(SUMMARY_LIMIT);
        for entry in saved.runs.into_iter().skip(start) {
            if entry.run_id.is_empty() || !entry.info.is_valid() {
                continue;
            }
            if !st.run_cache.contains_key(&entry.run_id) {
                st.run_cache_order.push_back(entry.run_id.clone());
            }
            st.run_cache.insert(entry.run_id, entry.info);
        }
    }

    fn persist_run_cache(data_dir: &Path, st: &mut ObsState) {
        if !st.run_cache_dirty {
            return;
        }
        while st.run_cache.len() > SUMMARY_LIMIT {
            if let Some(oldest) = st.run_cache_order.pop_front() {
                st.run_cache.remove(&oldest);
            } else {
                break;
            }
        }
        let runs: Vec<RunCacheEntry> = st
            .run_cache_order
            .iter()
            .filter_map(|id| {
                st.run_cache.get(id).map(|info| RunCacheEntry {
                    run_id: id.clone(),
                    info: info.clone(),
                })
            })
            .collect();
        let saved = RunCacheFile { version: 1, runs };
        let file = data_dir.join("observability-run-cache.json");
        let temp = data_dir.join(format!(
            "observability-run-cache.json.{}.tmp",
            std::process::id()
        ));
        if let Ok(json_str) = serde_json::to_string(&saved) {
            if fs::write(&temp, json_str.as_bytes()).is_ok() {
                if fs::rename(&temp, &file).is_ok()
                    || (fs::remove_file(&file).is_ok() && fs::rename(&temp, &file).is_ok())
                {
                    st.run_cache_dirty = false;
                }
            }
            let _ = fs::remove_file(&temp);
        }
    }
}

impl Drop for Observability {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use crate::core::new_id;
    use crate::core::store::{CreatePlanInput, CreateRunInput, CreateTaskInput, RunPatch, TaskPatch};
    use std::process::{Command, Stdio};

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "fleet-obs-{label}-{}-{}",
            std::process::id(),
            new_id('t')
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn process_sample(pid: u64, parent_pid: u64, cpu_ms: f64) -> ProcessResourceSample {
        ProcessResourceSample {
            pid,
            parent_pid,
            name: "agent.exe".into(),
            cpu_time_ms: cpu_ms,
            cpu_percent: Some(2.0),
            memory_bytes: 1_000,
            private_memory_bytes: None,
            started_at: Some(1_000),
        }
    }

    fn native_json(now: u64, procs: &[Value]) -> Value {
        json!({
            "sampledAt": now,
            "scope": "desktop-process-tree",
            "cpuPercent": 2,
            "memoryBytes": 5_000,
            "peakMemoryBytes": 6_000,
            "cpuTimeMs": 100,
            "processCount": procs.len(),
            "gpu": null,
            "processes": procs,
        })
    }

    fn make_plan(id: &str, repo: &str) -> Plan {
        Plan {
            id: id.into(),
            name: format!("Plan {id}"),
            slug: id.into(),
            repo_path: repo.into(),
            base_branch: "main".into(),
            created_at: 100,
            deps_mode: None,
        }
    }

    fn make_task(id: &str, plan_id: &str, agent: &str, status: &str, created_at: u64) -> Task {
        Task {
            id: id.into(),
            plan_id: plan_id.into(),
            title: format!("Task {id}"),
            agent: agent.into(),
            status: status.into(),
            branch: "main".into(),
            worktree_path: "C:\\wt".into(),
            check_cmd: None,
            created_at,
            finished_at: None,
            files_snapshot: None,
            files_snapshot_at: None,
            deps_mode: None,
            timeout_min: None,
            actual_branch: None,
        }
    }

    fn make_run(
        id: &str,
        task_id: &str,
        attempt: u64,
        agent: &str,
        status: &str,
        duration_ms: Option<u64>,
        cost_usd: Option<f64>,
        check_passed: Option<bool>,
        error_category: Option<&str>,
    ) -> Run {
        Run {
            id: id.into(),
            task_id: task_id.into(),
            attempt,
            agent: agent.into(),
            model: None,
            reasoning_effort: None,
            brief: "do it".into(),
            note: None,
            status: status.into(),
            pid: None,
            exit_code: None,
            started_at: Some(1_000),
            ended_at: Some(2_000),
            duration_ms,
            check_passed,
            input_tokens: None,
            output_tokens: None,
            cost_usd,
            final_message: None,
            error_category: error_category.map(str::to_string),
            session_id: None,
            command_policy: None,
            allowed_commands: None,
            timeout_min: None,
            allowed_read_dirs: None,
            quota_reset_at: None,
            quota_reset_text: None,
            retry_on_quota: None,
            reported_model: None,
            branch_warning: None,
            wip_committed: None,
        }
    }

    fn setup_obs(dir: &Path) -> (Arc<Store>, CoreBus, CorePaths, Observability) {
        let paths = CorePaths::from_dir(dir.to_path_buf()).expect("paths");
        let store = Arc::new(Store::open(paths.clone()).expect("open store"));
        let bus = CoreBus::new();
        let obs = Observability::new(Arc::clone(&store), bus.clone(), paths.clone());
        (store, bus, paths, obs)
    }

    fn seed_task_run(
        store: &Store,
        agent: &str,
        status: &str,
        pid: Option<u64>,
        input_tokens: Option<u64>,
        output_tokens: Option<u64>,
        cost_usd: Option<f64>,
    ) -> (Plan, Task, Run) {
        let plan = store
            .create_plan(CreatePlanInput {
                name: "Obs plan".into(),
                repo_path: "C:\\repo".into(),
                base_branch: "main".into(),
                deps_mode: None,
            })
            .expect("create plan");
        let task = store
            .create_task(CreateTaskInput {
                id: None,
                plan_id: plan.id.clone(),
                agent: agent.into(),
                title: "Work".into(),
                branch: "fleet/work".into(),
                worktree_path: "C:\\wt".into(),
                check_cmd: None,
                deps_mode: None,
                timeout_min: None,
            })
            .expect("create task");
        let run = store
            .create_run(CreateRunInput {
                task_id: task.id.clone(),
                agent: agent.into(),
                brief: "do it".into(),
                note: None,
                command_policy: None,
                allowed_commands: None,
                session_id: None,
                model: None,
                reasoning_effort: None,
                allowed_read_dirs: None,
                timeout_min: None,
                retry_on_quota: None,
            })
            .expect("create run");
        let run = store
            .update_run(
                &run.id,
                RunPatch {
                    status: Some(status.into()),
                    pid: Some(pid),
                    started_at: Some(Some(now_ms().saturating_sub(1_000))),
                    input_tokens: Some(input_tokens),
                    output_tokens: Some(output_tokens),
                    cost_usd: Some(cost_usd),
                    ..Default::default()
                },
            )
            .expect("update run");
        let task = store
            .update_task(
                &task.id,
                TaskPatch {
                    status: Some(status.into()),
                    ..Default::default()
                },
            )
            .expect("update task");
        (plan, task, run)
    }

    #[test]
    fn connection_registry_records_decodes_prunes_and_clears() {
        let reg = ConnectionRegistry::new();
        assert!(reg
            .record(&[("x-other".into(), "1".into())], "/api/plans", "GET")
            .is_none());

        let hdrs = vec![
            ("X-Fleet-Client-Tool".into(), "CODEX".into()),
            ("X-Fleet-Client-PID".into(), "4242".into()),
            ("X-Fleet-Client-CWD".into(), "C%3A%5Crepo%20one+two".into()),
            ("X-Fleet-Client-CMD".into(), "fleet%20plan%20list".into()),
        ];
        let c1 = reg.record(&hdrs, "/api/plans", "GET").expect("recorded");
        assert_eq!(c1.tool_id, "codex");
        assert_eq!(c1.tool_name, "Codex CLI");
        assert_eq!(c1.pid, Some(4242));
        // decodeURIComponent leaves '+' literal.
        assert_eq!(c1.cwd.as_deref(), Some("C:\\repo one+two"));
        assert_eq!(c1.last_command, "fleet plan list");
        assert_eq!(c1.request_count, 1);

        // Second request without pid keeps existing pid and increments count.
        let hdrs2 = vec![
            ("x-fleet-client-tool".into(), "codex".into()),
            ("x-fleet-client-cwd".into(), "C%3A%5Crepo%20one+two".into()),
        ];
        let c2 = reg.record(&hdrs2, "/api/tasks", "POST").expect("updated");
        assert_eq!(c2.id, c1.id);
        assert_eq!(c2.pid, Some(4242));
        assert_eq!(c2.request_count, 2);
        assert_eq!(c2.last_command, "POST /api/tasks");

        // Broken % sequence falls back safely.
        assert_eq!(safe_decode_uri_component("bad%ZZpath"), "bad%ZZpath");

        // Cap at 50 entries.
        for i in 0..60 {
            let h = vec![
                ("x-fleet-client-tool".into(), "custom-tool".into()),
                ("x-fleet-client-cwd".into(), format!("/dir/{i}")),
            ];
            let rec = reg.record(&h, "/api/status", "GET").unwrap();
            assert_eq!(rec.tool_id, "unknown");
        }
        let listed = reg.list();
        assert_eq!(listed.len(), 50);
        assert!(listed.windows(2).all(|w| w[0].last_seen_at >= w[1].last_seen_at));

        reg.clear();
        assert!(reg.list().is_empty());
    }

    #[test]
    fn test_connection_registry_history_and_project_resolution() {
        let temp_dir = std::env::temp_dir().join(format!("cr_test_{}", now_ms()));
        let _ = fs::create_dir_all(&temp_dir);
        let hist_file = temp_dir.join("connection-history.json");

        // 1. resolve_project_name tests
        let plans = vec![
            make_plan("p1", r"C:\code\agent-fleet"),
            make_plan("p2", r"D:\work\my-tool"),
        ];
        assert_eq!(resolve_project_name(None, &plans), None);
        assert_eq!(resolve_project_name(Some(""), &plans), None);
        assert_eq!(resolve_project_name(Some("   "), &plans), None);
        // Direct plan match (case-insensitive & slash normalization)
        assert_eq!(
            resolve_project_name(Some(r"c:\code\agent-fleet"), &plans),
            Some("agent-fleet".into())
        );
        assert_eq!(
            resolve_project_name(Some(r"C:/code/agent-fleet/"), &plans),
            Some("agent-fleet".into())
        );
        // Subfolder inside plan repo_path
        assert_eq!(
            resolve_project_name(Some(r"c:/code/agent-fleet/sub/dir"), &plans),
            Some("agent-fleet".into())
        );
        // Inside worktrees subfolder
        assert_eq!(
            resolve_project_name(Some(r"C:\Users\data\worktrees\agent-fleet\task-1"), &plans),
            Some("agent-fleet".into())
        );
        assert_eq!(
            resolve_project_name(Some(r"/home/user/.fleet/worktrees/untracked-repo/task-2/src"), &plans),
            Some("untracked-repo".into())
        );
        // Standalone path without plan
        assert_eq!(
            resolve_project_name(Some(r"C:\other\standalone-dir"), &plans),
            Some("standalone-dir".into())
        );
        // Drive root fallback
        assert_eq!(
            resolve_project_name(Some(r"C:\"), &plans),
            Some(r"C:\".into())
        );

        // 2. Disk persistence across reload
        {
            let reg = ConnectionRegistry::with_history(hist_file.clone(), "inst-1");
            let hdrs = vec![
                ("x-fleet-client-tool".into(), "codex".into()),
                ("x-fleet-client-pid".into(), "1001".into()),
                ("x-fleet-client-cwd".into(), r"C:\code\agent-fleet".into()),
                ("x-fleet-client-cmd".into(), "fleet status".into()),
            ];
            let client = reg.record_with_plans(&hdrs, "/api/plans", "GET", &plans).unwrap();
            assert_eq!(client.project_name.as_deref(), Some("agent-fleet"));

            let history = reg.history(None);
            assert_eq!(history.len(), 1);
            assert_eq!(history[0].tool_id, "codex");
            assert_eq!(history[0].project_name.as_deref(), Some("agent-fleet"));
            assert_eq!(history[0].instance_id.as_deref(), Some("inst-1"));
        }

        // Verify history reloaded cleanly from disk
        {
            let reg2 = ConnectionRegistry::with_history(hist_file.clone(), "inst-1");
            let reloaded = reg2.history(None);
            assert_eq!(reloaded.len(), 1);
            assert_eq!(reloaded[0].tool_id, "codex");
            assert_eq!(reloaded[0].project_name.as_deref(), Some("agent-fleet"));

            // Sequential CLI reuse: dead PID is reused with new PID and requestCount incremented
            let dead_pid = 999_999_999u64; // Dead PID
            // Mutate entry to have dead PID
            {
                let mut hist = reg2.history.lock().unwrap();
                hist[0].pid = Some(dead_pid);
            }
            let hdrs_seq = vec![
                ("x-fleet-client-tool".into(), "codex".into()),
                ("x-fleet-client-pid".into(), "8888".into()),
                ("x-fleet-client-cwd".into(), r"C:\code\agent-fleet".into()),
                ("x-fleet-client-cmd".into(), "fleet run".into()),
            ];
            reg2.record_with_plans(&hdrs_seq, "/api/tasks", "POST", &plans).unwrap();
            let hist_after = reg2.history(None);
            assert_eq!(hist_after.len(), 1, "Dead PID sequential CLI should reuse entry");
            assert_eq!(hist_after[0].pid, Some(8888));
            assert_eq!(hist_after[0].request_count, 2);
            assert_eq!(hist_after[0].last_command, "fleet run");
        }

        // 3. Live concurrent PID split: when old PID is alive, new PID creates a new entry
        {
            let reg = ConnectionRegistry::with_history(hist_file.clone(), "inst-1");
            let my_pid = std::process::id() as u64; // Alive PID!
            {
                let mut hist = reg.history.lock().unwrap();
                hist[0].pid = Some(my_pid);
            }
            let hdrs_concurrent = vec![
                ("x-fleet-client-tool".into(), "codex".into()),
                ("x-fleet-client-pid".into(), "7777".into()),
                ("x-fleet-client-cwd".into(), r"C:\code\agent-fleet".into()),
                ("x-fleet-client-cmd".into(), "fleet diff".into()),
            ];
            reg.record_with_plans(&hdrs_concurrent, "/api/tasks", "POST", &plans).unwrap();
            let hist = reg.history(None);
            assert_eq!(hist.len(), 2, "Live concurrent PID must split into a new entry");
        }

        // 4. 30-min idle session split
        {
            let reg = ConnectionRegistry::with_history(hist_file.clone(), "inst-1");
            let now = now_ms();
            {
                let mut hist = reg.history.lock().unwrap();
                // Set last_seen_at to 31 minutes ago
                hist[0].last_seen_at = now - (31 * 60 * 1000);
            }
            let hdrs_idle = vec![
                ("x-fleet-client-tool".into(), "codex".into()),
                ("x-fleet-client-cwd".into(), r"C:\code\agent-fleet".into()),
                ("x-fleet-client-cmd".into(), "fleet info".into()),
            ];
            reg.record_with_plans(&hdrs_idle, "/api/tasks", "POST", &plans).unwrap();
            let hist = reg.history(None);
            assert_eq!(hist.len(), 3, "Idle > 30 min must start a new session");
        }

        // 5. Instance restart split
        {
            // Same cwd and tool, but instance_id is different ("inst-2" vs "inst-1")
            let reg = ConnectionRegistry::with_history(hist_file.clone(), "inst-2");
            let hdrs_restart = vec![
                ("x-fleet-client-tool".into(), "codex".into()),
                ("x-fleet-client-cwd".into(), r"C:\code\agent-fleet".into()),
                ("x-fleet-client-cmd".into(), "fleet start".into()),
            ];
            reg.record_with_plans(&hdrs_restart, "/api/tasks", "POST", &plans).unwrap();
            let hist = reg.history(None);
            assert_eq!(hist.len(), 4, "Different instance_id must not reuse old instance session");
        }

        // 6. Limit and clear_history
        {
            let reg = ConnectionRegistry::with_history(hist_file.clone(), "inst-2");
            let limited = reg.history(Some(1));
            assert_eq!(limited.len(), 1);
            let limited2 = reg.history(Some(2));
            assert_eq!(limited2.len(), 2);

            reg.clear_history();
            assert!(reg.history(None).is_empty());

            // Reload from disk to verify file is also empty
            let reg_reloaded = ConnectionRegistry::with_history(hist_file.clone(), "inst-2");
            assert!(reg_reloaded.history(None).is_empty());
        }

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn compute_stats_attributes_first_run_excludes_quota_auth_and_scopes_filters() {
        let plans = vec![make_plan("p1", "C:\\r1"), make_plan("p2", "C:\\r2")];
        let tasks = vec![
            make_task("t1", "p1", "qodercli", "merged", 1_000),
            make_task("t2", "p1", "codex", "discarded", 2_000),
            make_task("t3", "p2", "codex", "merged", 5_000),
        ];
        let runs = vec![
            // t1 started by codex (failed non-quota), retried by qodercli (done check passed).
            make_run("r1", "t1", 1, "codex", "failed", Some(1_000), Some(0.5), None, None),
            make_run("r2", "t1", 2, "qodercli", "done", Some(2_000), Some(1.0), Some(true), None),
            // t2 codex quota excluded from run stats, counted for merge/retry.
            make_run("r3", "t2", 1, "codex", "failed", Some(9_000), Some(9.0), None, Some("quota")),
            // t2 second attempt done check FAILED -> counts as failed successRate.
            make_run("r4", "t2", 2, "codex", "done", Some(3_000), Some(1.5), Some(false), None),
            // t3 on other repo.
            make_run("r5", "t3", 1, "agy", "done", Some(500), Some(0.2), Some(true), None),
        ];

        let scoped = compute_stats(&tasks, &runs, &plans, Some("C:\\r1"), Some(1_000));
        assert_eq!(scoped.len(), 2);
        let codex = scoped.iter().find(|s| s.agent == "codex").unwrap();
        assert_eq!(codex.runs, 2);
        assert_eq!(codex.success_rate, Some(0.0));
        assert_eq!(codex.avg_duration_ms, Some(2_000.0));
        assert_eq!(codex.retry_rate, Some(1.0)); // t1 and t2 both attributed to codex and both retried
        assert_eq!(codex.merge_rate, Some(0.5)); // t1 merged, t2 discarded
        assert_eq!(codex.cost_usd, Some(2.0)); // r1 + r4, excluding r3 (quota)

        let qoder = scoped.iter().find(|s| s.agent == "qodercli").unwrap();
        assert_eq!(qoder.runs, 1);
        assert_eq!(qoder.success_rate, Some(1.0));
        assert_eq!(qoder.retry_rate, None);
        assert_eq!(qoder.merge_rate, None);

        let filtered_time = compute_stats(&tasks, &runs, &plans, None, Some(4_000));
        assert_eq!(filtered_time.len(), 1);
        assert_eq!(filtered_time[0].agent, "agy");
    }

    #[test]
    fn leader_guide_escapes_powershell_reads_docs_and_falls_back_when_absent() {
        let dir = temp_dir("guide");
        let data_sub = dir.join("o'neil profile");
        let paths = CorePaths::from_dir(data_sub).expect("paths");
        let fake_exe = dir.join("fleet.exe");
        fs::write(&fake_exe, b"stub").unwrap();

        let res = leader_guide_with(&paths, 4312, "inst'1", Some(&fake_exe), &default_search_roots());
        assert_eq!(res.base_url, "http://127.0.0.1:4312");
        assert!(res.connect.contains("$env:FLEET_DATA_DIR = '"));
        assert!(res.connect.contains("o''neil profile"));
        assert!(res.connect.contains("$env:FLEET_SERVER_URL = 'http://127.0.0.1:4312'"));
        assert!(res.connect.contains("$env:FLEET_SERVER_INSTANCE = 'inst''1'"));
        assert!(res.connect.contains("function fleet { & '"));
        assert!(res.connect.contains("fleet.exe' @args }"));
        // Real repo docs present:
        assert!(res.content.contains("Quy trình leader"));
        assert!(res.content.contains("Cách gọi và cấu hình các agent"));

        let empty_doc_root = dir.join("no-docs");
        fs::create_dir_all(&empty_doc_root).unwrap();
        let fallback = leader_guide_with(&paths, 4312, "", None, &[empty_doc_root]);
        assert!(!fallback.connect.contains("FLEET_SERVER_INSTANCE"));
        assert!(fallback.connect.contains("function fleet { & 'fleet.exe' @args }"));
        assert!(fallback.content.contains("Không tìm thấy tệp `docs/leader-guide.md`"));
        assert!(fallback.content.contains("Không tìm thấy tệp `docs/agent-cli-guide.md`"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_native_resources_and_attributes_process_trees() {
        let p = json!({
            "pid": 11, "parentPid": 1, "name": "agent.exe",
            "cpuTimeMs": 100, "cpuPercent": 2, "memoryBytes": 1_000,
            "privateMemoryBytes": 300, "startedAt": 1_000
        });
        let sample = json!({
            "sampledAt": 10_000,
            "scope": "desktop-process-tree",
            "cpuPercent": 2,
            "memoryBytes": 5_000,
            "privateMemoryBytes": 3_000,
            "appMemoryBytes": 2_000,
            "agentMemoryBytes": 1_000,
            "peakMemoryBytes": 6_000,
            "cpuTimeMs": 100,
            "processCount": 1,
            "gpu": { "name": "NVIDIA GPU", "utilizationPercent": 34, "memoryBytes": 1024, "scope": "desktop-process-tree" },
            "processes": [p],
        });
        let parsed = parse_native_sample(&sample, 10_001).expect("valid native sample");
        assert_eq!(parsed.app_memory_bytes, Some(2_000));
        assert_eq!(parsed.agent_memory_bytes, Some(1_000));
        assert_eq!(parsed.processes[0].started_at, Some(1_000));
        assert_eq!(parsed.gpu.as_ref().unwrap().scope.as_deref(), Some("desktop-process-tree"));

        // Stale / invalid / duplicate rejections
        let stale = native_json(1, &[p.clone()]);
        assert!(parse_native_sample(&stale, 20_001).is_none());
        let dup = native_json(10_000, &[p.clone(), p]);
        assert!(parse_native_sample(&dup, 10_001).is_none());
        let mut null_priv = sample.clone();
        null_priv["privateMemoryBytes"] = Value::Null;
        assert!(parse_native_sample(&null_priv, 10_001).is_none());

        // Process tree attribution with cycles and nested runs
        let grouped = attribute_processes(
            &[
                process_sample(11, 1, 100.0),
                process_sample(12, 11, 10.0),
                process_sample(13, 12, 10.0),
                process_sample(14, 13, 10.0),
                process_sample(15, 99, 10.0),
                process_sample(90, 91, 10.0),
                process_sample(91, 90, 10.0),
            ],
            &[("outer".into(), Some(11)), ("inner".into(), Some(13))],
        );
        let outer_pids: Vec<u64> = grouped["outer"].iter().map(|e| e.pid).collect();
        let inner_pids: Vec<u64> = grouped["inner"].iter().map(|e| e.pid).collect();
        assert_eq!(outer_pids, vec![11, 12]);
        assert_eq!(inner_pids, vec![13, 14]);
    }

    #[test]
    fn observability_handles_model_ledger_events_seed_raw_top_processes_and_persistence() {
        let dir = temp_dir("ledger-persist");
        let (store, bus, paths, obs) = setup_obs(&dir);
        let (_plan, task, run) = seed_task_run(&store, "qodercli", "running", Some(11), None, None, None);

        // Append normalized + raw fallback test events into two runs, and test live bus events.
        let init = json!({ "type": "system", "subtype": "init", "model": "DeepSeek-Flash", "session_id": "s1" }).to_string();
        let assistant = json!({ "type": "assistant", "message": { "id": "m1", "model": "qfmodel", "usage": { "credits": 0.25, "billable": true }, "content": [] } }).to_string();
        store
            .append_event(
                &run.id,
                json!({ "kind": "raw", "stream": "stdout", "text": init }),
            )
            .unwrap();
        store
            .append_event(
                &run.id,
                json!({ "kind": "raw", "stream": "stdout", "text": assistant }),
            )
            .unwrap();

        let snap0 = obs.snapshot(None).unwrap();
        let r0 = snap0.runs.iter().find(|r| r.run_id == run.id).unwrap();
        assert_eq!(r0.model.as_deref(), Some("DeepSeek-Flash"));
        assert!((r0.credits.unwrap() - 0.25).abs() < 1e-6);

        // Create second run with live bus usage + dedup + conflicting attributionOnly.
        let run2 = store
            .create_run(CreateRunInput {
                task_id: task.id.clone(),
                agent: "codex".into(),
                brief: "run2".into(),
                note: None,
                command_policy: None,
                allowed_commands: None,
                session_id: None,
                model: None,
                reasoning_effort: None,
                allowed_read_dirs: None,
                timeout_min: None,
                retry_on_quota: None,
            })
            .unwrap();
        store
            .update_run(
                &run2.id,
                RunPatch {
                    status: Some("running".into()),
                    pid: Some(Some(11)),
                    ..Default::default()
                },
            )
            .unwrap();
        obs.start();
        let now = now_ms();
        bus.emit(BusMsg::Event {
            task_id: task.id.clone(),
            stored: StoredEvent {
                run_id: run2.id.clone(),
                seq: 1,
                ts: now,
                event: json!({ "kind": "usage", "model": "alpha", "inputTokens": 10, "usageId": "d1" }),
            },
        });
        bus.emit(BusMsg::Event {
            task_id: task.id.clone(),
            stored: StoredEvent {
                run_id: run2.id.clone(),
                seq: 2,
                ts: now,
                event: json!({ "kind": "usage", "model": "alpha", "inputTokens": 10, "usageId": "d1" }),
            },
        });
        bus.emit(BusMsg::Event {
            task_id: task.id.clone(),
            stored: StoredEvent {
                run_id: run2.id.clone(),
                seq: 3,
                ts: now,
                event: json!({ "kind": "usage", "model": "beta", "inputTokens": 300, "attributionOnly": true }),
            },
        });
        bus.emit(BusMsg::Event {
            task_id: task.id.clone(),
            stored: StoredEvent {
                run_id: run2.id.clone(),
                seq: 4,
                ts: now,
                event: json!({ "kind": "usage", "inputTokens": 24, "usageScope": "cumulative", "usageId": "final" }),
            },
        });
        bus.emit(BusMsg::Event {
            task_id: task.id.clone(),
            stored: StoredEvent {
                run_id: run2.id.clone(),
                seq: 5,
                ts: now,
                event: json!({ "kind": "command", "cmd": "cargo test" }),
            },
        });

        // Fresh resources.json with 4 processes -> top 3 by private RAM, and run resource attribution!
        let procs: Vec<Value> = [100_u64, 400, 200, 300]
            .iter()
            .enumerate()
            .map(|(i, bytes)| {
                json!({
                    "pid": 10 + i, "parentPid": 1, "name": "agent.exe",
                    "cpuTimeMs": 100, "cpuPercent": 2, "memoryBytes": 1_000,
                    "privateMemoryBytes": bytes, "startedAt": 1_000
                })
            })
            .collect();
        fs::write(
            paths.data_dir.join("resources.json"),
            serde_json::to_vec(&json!({
                "sampledAt": now + 4_000,
                "scope": "desktop-process-tree",
                "cpuPercent": 2,
                "memoryBytes": 5_000,
                "privateMemoryBytes": 1_000,
                "appMemoryBytes": 700,
                "agentMemoryBytes": 300,
                "peakMemoryBytes": 6_000,
                "cpuTimeMs": 100,
                "processCount": procs.len(),
                "gpu": null,
                "processes": procs
            }))
            .unwrap(),
        )
        .unwrap();
        // Force sample at timestamp matching fresh file
        obs.sample_at(now + 4_000);
        let snap1 = obs.snapshot_at(None, now + 4_100).unwrap();
        let top_pids: Vec<u64> = snap1
            .resource
            .top_processes
            .as_ref()
            .unwrap()
            .iter()
            .map(|p| p.pid)
            .collect();
        assert_eq!(top_pids, vec![11, 13, 12]);
        assert_eq!(snap1.resource.app_memory_bytes, Some(700));
        assert_eq!(snap1.resource.agent_memory_bytes, Some(300));

        let r2 = snap1.runs.iter().find(|r| r.run_id == run2.id).unwrap();
        assert_eq!(r2.input_tokens, Some(24));
        assert_eq!(r2.current_activity, "Chạy: cargo test");
        assert!(r2
            .usage_by_model
            .iter()
            .filter(|m| m.model.is_some())
            .all(|m| m.input_tokens.is_none()));
        assert_eq!(
            r2.usage_by_model
                .iter()
                .find(|m| m.model.is_none())
                .unwrap()
                .input_tokens,
            Some(24)
        );
        assert_eq!(r2.resources.as_ref().unwrap().samples, 1);
        assert!((r2.resources.as_ref().unwrap().observed_cpu_time_ms - 100.0).abs() < 1e-6);

        obs.close();
        let saved: PersistenceFile = serde_json::from_str(
            &fs::read_to_string(paths.data_dir.join("observability.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(saved.version, 1);
        assert!(!saved.runs.is_empty());

        // Restart observability and verify restored CPU baseline avoids double counting.
        let obs2 = Observability::new(Arc::clone(&store), bus.clone(), paths.clone());
        let now2 = now + 10_000;
        let procs2 = [json!({
            "pid": 11, "parentPid": 1, "name": "agent.exe",
            "cpuTimeMs": 150, "cpuPercent": 2, "memoryBytes": 1_000,
            "privateMemoryBytes": 400, "startedAt": 1_000
        })];
        fs::write(
            paths.data_dir.join("resources.json"),
            serde_json::to_vec(&native_json(now2, &procs2)).unwrap(),
        )
        .unwrap();
        let snap2 = obs2.snapshot_at(None, now2).unwrap();
        let r2_after = snap2.runs.iter().find(|r| r.run_id == run2.id).unwrap();
        let res2 = r2_after.resources.as_ref().unwrap();
        assert_eq!(res2.samples, 2);
        assert!((res2.observed_cpu_time_ms - 150.0).abs() < 1e-6);

        drop(obs2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn win32_live_sampler_falls_back_on_stale_resources_and_splits_child_agent_ram() {
        let dir = temp_dir("win32-live");
        let (store, _bus, paths, obs) = setup_obs(&dir);

        // Write a stale resources.json (> 15s old) so Win32 FFI sampler must run instead.
        let stale = native_json(1, &[]);
        fs::write(
            paths.data_dir.join("resources.json"),
            serde_json::to_vec(&stale).unwrap(),
        )
        .unwrap();

        // Spawn a tiny quiet child process and attach its PID to an active running job.
        #[cfg(windows)]
        let mut child = Command::new("ping.exe")
            .args(["-n", "15", "127.0.0.1"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn child process");
        #[cfg(not(windows))]
        let mut child = Command::new("sleep")
            .arg("5")
            .spawn()
            .expect("spawn child process");

        let child_pid = child.id() as u64;
        let (_plan, _task, run) = seed_task_run(
            &store,
            "codex",
            "running",
            Some(child_pid),
            None,
            None,
            None,
        );

        let snap = obs.snapshot(None).unwrap();
        assert_eq!(snap.resource.scope, "desktop-process-tree");
        assert!(snap.app.desktop);
        assert!(snap.system.total_memory_bytes > 0);
        assert!(snap.system.logical_cpu_count >= 1);
        assert!(snap.resource.memory_bytes > 0);
        assert!(snap.resource.app_memory_bytes.unwrap_or(0) > 0);
        assert!(
            snap.resource.agent_memory_bytes.unwrap_or(0) > 0,
            "active child PID should be accounted under agentMemoryBytes"
        );
        let run_obs = snap.runs.iter().find(|r| r.run_id == run.id).unwrap();
        let res = run_obs.resources.as_ref().expect("run resources measured");
        assert!(res.samples >= 1);
        assert!(res.peak_memory_bytes > 0);

        let _ = child.kill();
        let _ = child.wait();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn history_is_bounded_to_120_and_configured_model_applies_only_to_active_runs() {
        let dir = temp_dir("history-cap");
        let (store, _bus, paths, obs) = setup_obs(&dir);
        fs::write(
            paths.config(),
            serde_json::to_vec(&json!({
                "agents": { "codex": { "extraArgs": ["--model=small-model"] } }
            }))
            .unwrap(),
        )
        .unwrap();
        let (_plan, _task, active_run) =
            seed_task_run(&store, "codex", "running", None, None, None, None);
        let (_plan2, _task2, done_run) =
            seed_task_run(&store, "codex", "done", None, None, None, None);

        let base = now_ms();
        for i in 0..135_u64 {
            obs.sample_at(base + i * 1_000);
        }
        let snap = obs.snapshot_at(None, base + 135 * 1_000).unwrap();
        assert!(snap.history.len() <= 120);
        assert_eq!(snap.history.len(), 120);

        let active_obs = snap.runs.iter().find(|r| r.run_id == active_run.id).unwrap();
        assert_eq!(active_obs.model.as_deref(), Some("small-model"));
        assert_eq!(active_obs.model_source, "configured");

        let done_obs = snap.runs.iter().find(|r| r.run_id == done_run.id).unwrap();
        assert_eq!(done_obs.model, None);
        assert_eq!(done_obs.model_source, "unknown");

        obs.close();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ensure_info_and_seed_single_pass_matches_normalized_and_raw_only_runs() {
        let dir = temp_dir("single-pass-seed");
        let (store, _bus, _paths, _obs) = setup_obs(&dir);

        let (_p1, _t1, norm_run) =
            seed_task_run(&store, "codex", "done", None, None, None, None);
        store
            .append_event(
                &norm_run.id,
                json!({"kind": "raw", "stream": "stdout", "text": r#"{"model":"gpt-5.1-codex"}"#}),
            )
            .unwrap();
        store
            .append_event(
                &norm_run.id,
                json!({"kind": "model", "model": "gpt-5.3-codex", "provider": "openai", "source": "reported"}),
            )
            .unwrap();
        store
            .append_event(
                &norm_run.id,
                json!({"kind": "usage", "model": "gpt-5.3-codex", "provider": "openai", "inputTokens": 120, "outputTokens": 45, "costUsd": 0.15}),
            )
            .unwrap();
        store
            .append_event(
                &norm_run.id,
                json!({"kind": "raw", "stream": "stdout", "text": r#"{"type":"turn.completed","usage":{"input_tokens":999,"output_tokens":999}}"#}),
            )
            .unwrap();
        store
            .append_event(
                &norm_run.id,
                json!({"kind": "command", "cmd": "cargo check"}),
            )
            .unwrap();

        let (_p2, _t2, raw_run) =
            seed_task_run(&store, "codex", "done", None, None, None, None);
        store
            .append_event(
                &raw_run.id,
                json!({"kind": "raw", "stream": "stdout", "text": r#"{"type":"system","model":"gpt-5.2-codex"}"#}),
            )
            .unwrap();
        store
            .append_event(
                &raw_run.id,
                json!({"kind": "raw", "stream": "stdout", "text": r#"{"type":"turn.completed","usage":{"input_tokens":310,"output_tokens":75}}"#}),
            )
            .unwrap();
        store
            .append_event(
                &raw_run.id,
                json!({"kind": "message", "text": "Hoàn thành"}),
            )
            .unwrap();

        let now = now_ms();
        for run in [&norm_run, &raw_run] {
            let mut single_pass_state = ObsState::default();
            let single_obs =
                Observability::observe_run(&store, &mut single_pass_state, run, now);

            let mut two_pass_state = ObsState::default();
            {
                let info = Observability::ensure_info(&store, &mut two_pass_state, &run.id);
                Observability::seed_raw(&store, info, run);
            }
            let two_pass_obs =
                Observability::observe_run(&store, &mut two_pass_state, run, now);

            assert_eq!(single_obs.models, two_pass_obs.models);
            assert_eq!(single_obs.model, two_pass_obs.model);
            assert_eq!(single_obs.input_tokens, two_pass_obs.input_tokens);
            assert_eq!(single_obs.output_tokens, two_pass_obs.output_tokens);
            assert_eq!(single_obs.cost_usd, two_pass_obs.cost_usd);
            assert_eq!(single_obs.current_activity, two_pass_obs.current_activity);
            assert_eq!(single_obs.usage_by_model, two_pass_obs.usage_by_model);
        }

        let mut check_state = ObsState::default();
        let norm_obs = Observability::observe_run(&store, &mut check_state, &norm_run, now);
        assert_eq!(norm_obs.model.as_deref(), Some("gpt-5.3-codex"));
        assert_eq!(norm_obs.input_tokens, Some(120));
        assert_eq!(norm_obs.output_tokens, Some(45));
        assert!((norm_obs.cost_usd.unwrap_or(0.0) - 0.15).abs() < 1e-9);
        assert_eq!(norm_obs.current_activity, "Chạy: cargo check");

        let raw_obs = Observability::observe_run(&store, &mut check_state, &raw_run, now);
        assert_eq!(raw_obs.model.as_deref(), Some("gpt-5.2-codex"));
        assert_eq!(raw_obs.input_tokens, Some(310));
        assert_eq!(raw_obs.output_tokens, Some(75));
        assert_eq!(raw_obs.current_activity, "Hoàn thành");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn terminal_run_cache_persists_across_restart_invalidates_on_change_and_skips_active_runs() {
        let dir = temp_dir("run-cache");
        let (store, bus, paths, obs1) = setup_obs(&dir);

        let (_p1, _t1, done_run) =
            seed_task_run(&store, "codex", "done", None, None, None, None);
        store
            .append_event(
                &done_run.id,
                json!({"kind": "model", "model": "gpt-5.3-codex", "provider": "openai", "source": "reported"}),
            )
            .unwrap();
        store
            .append_event(
                &done_run.id,
                json!({"kind": "usage", "model": "gpt-5.3-codex", "provider": "openai", "inputTokens": 100, "outputTokens": 25, "costUsd": 0.05}),
            )
            .unwrap();
        store
            .append_event(&done_run.id, json!({"kind": "message", "text": "Xong"}))
            .unwrap();

        let (_p2, _t2, running_run) =
            seed_task_run(&store, "codex", "running", None, None, None, None);
        let (_p3, _t3, queued_run) =
            seed_task_run(&store, "codex", "queued", None, None, None, None);
        let (_p4, _t4, taken_over_run) =
            seed_task_run(&store, "codex", "taken_over", None, None, None, None);
        store
            .append_event(
                &running_run.id,
                json!({"kind": "usage", "inputTokens": 50, "outputTokens": 10}),
            )
            .unwrap();

        let now = now_ms();
        let snap1 = obs1.snapshot_at(None, now).unwrap();
        let done_obs1 = snap1
            .runs
            .iter()
            .find(|r| r.run_id == done_run.id)
            .unwrap()
            .clone();
        assert_eq!(done_obs1.input_tokens, Some(100));
        assert_eq!(done_obs1.output_tokens, Some(25));
        assert_eq!(done_obs1.current_activity, "Xong");

        obs1.close();

        // observability.json remains version 1 PersistenceFile.
        let persisted: PersistenceFile = serde_json::from_str(
            &fs::read_to_string(paths.data_dir.join("observability.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(persisted.version, 1);

        // Sidecar cache contains only terminal runs, never active runs.
        let cache_path = paths.data_dir.join("observability-run-cache.json");
        let cache_file: RunCacheFile =
            serde_json::from_str(&fs::read_to_string(&cache_path).unwrap()).unwrap();
        assert_eq!(cache_file.version, 1);
        assert!(cache_file.runs.iter().any(|r| r.run_id == done_run.id));
        for active_id in [&running_run.id, &queued_run.id, &taken_over_run.id] {
            assert!(
                !cache_file.runs.iter().any(|r| &r.run_id == active_id),
                "active run {active_id} must not be cached"
            );
        }

        // Same-length modification with preserved mtime proves obs2 hydrates from cache without reading .jsonl.
        let log_path = paths.log_file_path(&done_run.id);
        let orig_mtime = fs::metadata(&log_path).unwrap().modified().unwrap();
        let orig_text = fs::read_to_string(&log_path).unwrap();
        let same_len_text = orig_text.replacen("\"inputTokens\":100", "\"inputTokens\":999", 1);
        assert_eq!(orig_text.len(), same_len_text.len());
        {
            let mut f = fs::OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(&log_path)
                .unwrap();
            std::io::Write::write_all(&mut f, same_len_text.as_bytes()).unwrap();
            let _ = f.set_modified(orig_mtime);
        }
        let preserved_mtime = fs::metadata(&log_path)
            .unwrap()
            .modified()
            .ok()
            .is_some_and(|m| m == orig_mtime);

        let obs2 = Observability::new(Arc::clone(&store), bus.clone(), paths.clone());
        let snap2 = obs2.snapshot_at(None, now + 1_000).unwrap();
        let done_obs2 = snap2.runs.iter().find(|r| r.run_id == done_run.id).unwrap();
        if preserved_mtime {
            assert_eq!(done_obs2.input_tokens, Some(100));
            assert_eq!(done_obs2.models, done_obs1.models);
            assert_eq!(done_obs2.usage_by_model, done_obs1.usage_by_model);
        }
        obs2.close();

        // Appending a new event changes file length and invalidates the cache on next restart.
        store
            .append_event(
                &done_run.id,
                json!({"kind": "usage", "model": "gpt-5.3-codex", "provider": "openai", "inputTokens": 50, "outputTokens": 10}),
            )
            .unwrap();
        let obs3 = Observability::new(Arc::clone(&store), bus.clone(), paths.clone());
        let snap3 = obs3.snapshot_at(None, now + 2_000).unwrap();
        let done_obs3 = snap3.runs.iter().find(|r| r.run_id == done_run.id).unwrap();
        assert_eq!(done_obs3.input_tokens, Some(1049));
        assert_eq!(done_obs3.output_tokens, Some(35));
        obs3.close();

        // Corrupt or mismatched-version sidecar cache is safely ignored on startup.
        fs::write(&cache_path, "{not valid json").unwrap();
        let obs4 = Observability::new(Arc::clone(&store), bus.clone(), paths.clone());
        let snap4 = obs4.snapshot_at(None, now + 3_000).unwrap();
        assert_eq!(
            snap4
                .runs
                .iter()
                .find(|r| r.run_id == done_run.id)
                .unwrap()
                .input_tokens,
            Some(1049)
        );
        obs4.close();

        let _ = fs::remove_dir_all(&dir);
    }
}
