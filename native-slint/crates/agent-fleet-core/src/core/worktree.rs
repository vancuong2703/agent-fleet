//! Git & worktree engine matching `server/worktree.ts` and `server/git.ts` (Worker B).

use anyhow::{Context, Result};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::ThreadId;

use crate::protocol::{DiffFile, MergeResult};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CACHE_DIRS: &[&str] = &[".vite", ".vite-temp", ".vitest", ".cache"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReconcileOutcome {
    pub actual_branch: Option<String>,
    pub reconciled: bool,
    pub commits_ahead: u64,
    pub commit_created: bool,
    pub commit_message: Option<String>,
    pub warning: Option<String>,
}

pub fn strip_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

// ---------------------------------------------------------------------------
// Re-entrant per-repository synchronization
// ---------------------------------------------------------------------------

#[derive(Default)]
struct ReentrantLock {
    state: Mutex<(Option<ThreadId>, usize)>,
    cvar: Condvar,
}

impl ReentrantLock {
    fn lock(&self) -> ReentrantGuard<'_> {
        let current_tid = std::thread::current().id();
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            match guard.0 {
                None => {
                    guard.0 = Some(current_tid);
                    guard.1 = 1;
                    break;
                }
                Some(tid) if tid == current_tid => {
                    guard.1 += 1;
                    break;
                }
                Some(_) => {
                    guard = self.cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
                }
            }
        }
        ReentrantGuard { lock: self }
    }
}

struct ReentrantGuard<'a> {
    lock: &'a ReentrantLock,
}

impl Drop for ReentrantGuard<'_> {
    fn drop(&mut self) {
        let mut guard = self.lock.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.1 -= 1;
        if guard.1 == 0 {
            guard.0 = None;
            self.lock.cvar.notify_one();
        }
    }
}

static GLOBAL_REPO_LOCKS: Mutex<Option<HashMap<String, Arc<ReentrantLock>>>> = Mutex::new(None);

fn normalize_repo_key(p: &Path) -> String {
    let s = p.to_string_lossy().replace('/', "\\");
    let mut trimmed = s.trim_end_matches('\\').to_lowercase();
    if trimmed.is_empty() {
        trimmed = "\\".to_string();
    }
    trimmed
}

/// Execute a closure under a process-wide mutex for the given repository.
pub fn with_repo_lock<T, F: FnOnce() -> Result<T>>(repo_path: &Path, f: F) -> Result<T> {
    let key = normalize_repo_key(repo_path);
    let lock_arc = {
        let mut global = GLOBAL_REPO_LOCKS.lock().unwrap_or_else(|e| e.into_inner());
        let map = global.get_or_insert_with(HashMap::new);
        map.entry(key)
            .or_insert_with(|| Arc::new(ReentrantLock::default()))
            .clone()
    };
    let _guard = lock_arc.lock();
    f()
}

/// Execute a closure under the primary repository lock for a linked worktree or repo.
pub fn with_worktree_lock<T, F: FnOnce() -> Result<T>>(cwd: &Path, f: F) -> Result<T> {
    let repo_dir = match common_git_dir(cwd) {
        Ok(common) => common.parent().map(Path::to_path_buf).unwrap_or(common),
        Err(_) => cwd.to_path_buf(),
    };
    with_repo_lock(&repo_dir, f)
}

// ---------------------------------------------------------------------------
// Git process execution
// ---------------------------------------------------------------------------

struct GitOutput {
    code: i32,
    stdout: String,
    stderr: String,
}

fn run_git(cwd: &Path, args: &[&str], envs: &[(&str, &Path)]) -> Result<GitOutput> {
    let mut cmd = std::process::Command::new("git");
    cmd.current_dir(cwd);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    // Prepend -c core.quotepath=false so Git never octal-escapes Unicode filenames
    cmd.arg("-c");
    cmd.arg("core.quotepath=false");
    cmd.args(args);

    for (k, v) in envs {
        cmd.env(k, v);
    }

    let output = cmd
        .output()
        .with_context(|| format!("Failed to spawn git in {}", cwd.display()))?;
    let code = output.status.code().unwrap_or(-1);
    let stdout = String::from_utf8(output.stdout)
        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
    let stderr = String::from_utf8(output.stderr)
        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());

    Ok(GitOutput {
        code,
        stdout,
        stderr,
    })
}

fn checked_git(cwd: &Path, args: &[&str], envs: &[(&str, &Path)]) -> Result<String> {
    let res = run_git(cwd, args, envs)?;
    if res.code != 0 {
        let msg = if !res.stderr.trim().is_empty() {
            res.stderr.trim().to_string()
        } else {
            format!(
                "git {} failed ({})",
                args.first().copied().unwrap_or(""),
                res.code
            )
        };
        anyhow::bail!("{msg}");
    }
    Ok(res.stdout)
}

fn optional_git(cwd: &Path, args: &[&str]) -> Result<Option<String>> {
    let res = run_git(cwd, args, &[])?;
    if res.code == 0 {
        Ok(Some(res.stdout.trim().to_string()))
    } else {
        Ok(None)
    }
}

pub fn common_git_dir(cwd: &Path) -> Result<PathBuf> {
    let dir = checked_git(
        cwd,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        &[],
    )?;
    let p = PathBuf::from(dir.trim());
    if p.is_absolute() {
        Ok(p)
    } else {
        Ok(cwd.join(p))
    }
}

pub fn current_branch(repo_path: &Path) -> Result<String> {
    let out = checked_git(repo_path, &["branch", "--show-current"], &[])?;
    Ok(out.trim().to_string())
}

// ---------------------------------------------------------------------------
// Reparse points / junctions and excludes
// ---------------------------------------------------------------------------

pub fn is_reparse_point(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if let Ok(meta) = std::fs::symlink_metadata(path) {
            // FILE_ATTRIBUTE_REPARSE_POINT = 0x0000_0400
            return (meta.file_attributes() & 0x400) != 0 || meta.file_type().is_symlink();
        }
    }
    #[cfg(not(windows))]
    {
        if let Ok(meta) = std::fs::symlink_metadata(path) {
            return meta.file_type().is_symlink();
        }
    }
    false
}

fn remove_link(path: &Path) {
    if is_reparse_point(path) {
        let _ = std::fs::remove_dir(path).or_else(|_| std::fs::remove_file(path));
    }
}

/// Recursively unlinks directory junctions / symlinks without deleting their target files.
pub fn remove_links_in(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if is_reparse_point(&path) {
            remove_link(&path);
        } else if path.is_dir() {
            remove_links_in(&path);
        }
    }
}

fn ensure_real_directory(dest: &Path) -> Result<()> {
    if is_reparse_point(dest) {
        remove_link(dest);
    }
    std::fs::create_dir_all(dest)?;
    Ok(())
}

fn ensure_junction(source: &Path, dest: &Path) -> Result<()> {
    if is_reparse_point(dest) {
        remove_link(dest);
    } else if dest.is_dir() {
        return Ok(());
    } else if dest.exists() {
        let _ = std::fs::remove_file(dest);
    }

    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }

    #[cfg(windows)]
    {
        let output = std::process::Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(dest)
            .arg(source)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .with_context(|| format!("Failed to spawn mklink /J for {}", dest.display()))?;
        if !output.status.success() && !dest.exists() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            anyhow::bail!("mklink /J failed: {}", stderr.trim());
        }
    }
    #[cfg(not(windows))]
    {
        let _ = std::os::unix::fs::symlink(source, dest);
    }

    Ok(())
}

pub fn ensure_exclude_entry(common_dir: &Path, entry: &str) -> Result<()> {
    with_repo_lock(common_dir, || {
        let file = common_dir.join("info").join("exclude");
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        let lines: Vec<&str> = text.lines().map(str::trim).collect();
        if lines.contains(&entry.trim()) {
            return Ok(());
        }
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut new_text = text;
        if !new_text.is_empty() && !new_text.ends_with('\n') {
            new_text.push('\n');
        }
        new_text.push_str(entry);
        if !new_text.ends_with('\n') {
            new_text.push('\n');
        }
        std::fs::write(&file, new_text.as_bytes())?;
        Ok(())
    })
}

fn ensure_ignored(wt: &Path, common_dir: &Path, rel_path: &str) -> Result<()> {
    let res = run_git(wt, &["check-ignore", "-q", "--", rel_path], &[])?;
    if res.code == 0 {
        return Ok(());
    }
    ensure_exclude_entry(common_dir, rel_path)
}

// ---------------------------------------------------------------------------
// Workspace & dependencies setup
// ---------------------------------------------------------------------------

fn normalize_rel(value: &str) -> String {
    let s = value.replace('\\', "/");
    let s = s.strip_prefix("./").unwrap_or(&s);
    s.trim_end_matches('/').to_string()
}

fn glob_matches(pattern: &str, text: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == text;
    }
    if !text.starts_with(parts[0]) || !text.ends_with(parts[parts.len() - 1]) {
        return false;
    }
    let mut rest = &text[parts[0].len()..text.len() - parts[parts.len() - 1].len()];
    for part in &parts[1..parts.len() - 1] {
        if let Some(pos) = rest.find(part) {
            rest = &rest[pos + part.len()..];
        } else {
            return false;
        }
    }
    true
}

fn expand_workspace_pattern(repo_path: &Path, pattern: &str) -> Vec<String> {
    let normalized = normalize_rel(pattern);
    if normalized.is_empty() || normalized == "." {
        return vec![".".to_string()];
    }
    let mut candidates = vec!["".to_string()];
    for segment in normalized.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        let mut next = Vec::new();
        for base in &candidates {
            let dir = if base.is_empty() {
                repo_path.to_path_buf()
            } else {
                repo_path.join(base)
            };
            if segment.contains('*') {
                if let Ok(entries) = std::fs::read_dir(&dir) {
                    for entry in entries.flatten() {
                        let Ok(ft) = entry.file_type() else { continue };
                        if !ft.is_dir() {
                            continue;
                        }
                        let name = entry.file_name().to_string_lossy().to_string();
                        if name == "node_modules" || name.starts_with('.') {
                            continue;
                        }
                        if glob_matches(segment, &name) {
                            let child = if base.is_empty() {
                                name
                            } else {
                                format!("{base}/{name}")
                            };
                            next.push(child);
                        }
                    }
                }
            } else {
                let child = if base.is_empty() {
                    segment.to_string()
                } else {
                    format!("{base}/{segment}")
                };
                next.push(child);
            }
        }
        candidates = next;
    }
    candidates
}

fn workspace_dirs(repo_path: &Path) -> Result<Vec<String>> {
    let mut dirs = vec![".".to_string()];
    let pkg_json = repo_path.join("package.json");
    if pkg_json.exists() {
        if let Ok(content) = std::fs::read_to_string(&pkg_json) {
            let clean = strip_bom(&content);
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(clean) {
                let patterns: Vec<String> =
                    if let Some(arr) = val.get("workspaces").and_then(|w| w.as_array()) {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    } else if let Some(arr) = val
                        .get("workspaces")
                        .and_then(|w| w.get("packages"))
                        .and_then(|p| p.as_array())
                    {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    } else {
                        Vec::new()
                    };
                for pat in patterns {
                    if pat.starts_with('!') || pat.is_empty() {
                        continue;
                    }
                    for dir in expand_workspace_pattern(repo_path, &pat) {
                        if !dirs.contains(&dir) {
                            dirs.push(dir);
                        }
                    }
                }
            }
        }
    }
    Ok(dirs)
}

fn workspace_targets(
    worktree_path: &Path,
    dirs: &[String],
) -> Result<HashMap<String, PathBuf>> {
    let mut targets = HashMap::new();
    for dir in dirs {
        let pkg_path = if dir == "." {
            worktree_path.join("package.json")
        } else {
            worktree_path.join(dir).join("package.json")
        };
        if pkg_path.exists() {
            if let Ok(content) = std::fs::read_to_string(&pkg_path) {
                let clean = strip_bom(&content);
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(clean) {
                    if let Some(name) = val.get("name").and_then(|n| n.as_str()) {
                        if !name.is_empty() {
                            let target_dir = if dir == "." {
                                worktree_path.to_path_buf()
                            } else {
                                worktree_path.join(dir)
                            };
                            targets.insert(name.to_string(), target_dir);
                        }
                    }
                }
            }
        }
    }
    Ok(targets)
}

fn copy_bin(source: &Path, dest: &Path) -> Result<()> {
    std::fs::create_dir_all(dest)?;
    let Ok(entries) = std::fs::read_dir(source) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            continue;
        }
        let dest_file = dest.join(entry.file_name());
        let _ = std::fs::copy(&path, &dest_file);
    }
    Ok(())
}

fn copy_node_modules(source: &Path, dest: &Path) -> Result<()> {
    if is_reparse_point(source) {
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let resolved = std::fs::read_link(source).unwrap_or_else(|_| source.to_path_buf());
        ensure_junction(&resolved, dest)?;
        return Ok(());
    }
    if !source.is_dir() {
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let _ = std::fs::copy(source, dest);
        return Ok(());
    }
    if is_reparse_point(dest) {
        remove_link(dest);
    }
    std::fs::create_dir_all(dest)?;
    let Ok(entries) = std::fs::read_dir(source) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if CACHE_DIRS.contains(&name.as_str()) {
            continue;
        }
        let from = entry.path();
        let to = dest.join(&name);
        copy_node_modules(&from, &to)?;
    }
    Ok(())
}

fn link_node_modules(
    source: &Path,
    dest: &Path,
    targets: &HashMap<String, PathBuf>,
) -> Result<()> {
    ensure_real_directory(dest)?;
    let Ok(entries) = std::fs::read_dir(source) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if CACHE_DIRS.contains(&name.as_str()) {
            continue;
        }
        let from = entry.path();
        let to = dest.join(&name);
        if name == ".bin" {
            if from.is_dir() {
                copy_bin(&from, &to)?;
            }
            continue;
        }
        if name.starts_with('@') && from.is_dir() {
            std::fs::create_dir_all(&to)?;
            if let Ok(scoped_entries) = std::fs::read_dir(&from) {
                for child in scoped_entries.flatten() {
                    let child_name = child.file_name().to_string_lossy().to_string();
                    if CACHE_DIRS.contains(&child_name.as_str()) {
                        continue;
                    }
                    let child_from = child.path();
                    let child_to = to.join(&child_name);
                    let pkg_name = format!("{name}/{child_name}");
                    if child_from.is_dir() {
                        let target = targets.get(&pkg_name).map(PathBuf::as_path).unwrap_or(&child_from);
                        ensure_junction(target, &child_to)?;
                    } else if child_from.is_file() {
                        let _ = std::fs::copy(&child_from, &child_to);
                    }
                }
            }
            continue;
        }
        if from.is_dir() {
            let target = targets.get(&name).map(PathBuf::as_path).unwrap_or(&from);
            ensure_junction(target, &to)?;
        } else if from.is_file() {
            let _ = std::fs::copy(&from, &to);
        }
    }
    Ok(())
}

pub fn setup_worktree_deps(
    repo_path: &Path,
    worktree_path: &Path,
    deps_mode: Option<&str>,
) -> Result<Vec<PathBuf>> {
    let mode = deps_mode.unwrap_or("link");
    let fleet_tmp = worktree_path.join(".fleet-tmp");
    for sub in ["tmp", "npm-cache", "vite-cache"] {
        std::fs::create_dir_all(fleet_tmp.join(sub))?;
    }
    let common_dir = common_git_dir(repo_path)?;
    ensure_exclude_entry(&common_dir, "/.fleet-tmp/")?;

    let mut linked_paths = Vec::new();
    if mode == "none" {
        return Ok(linked_paths);
    }

    let dirs = workspace_dirs(repo_path)?;
    let targets = if mode == "link" {
        workspace_targets(worktree_path, &dirs)?
    } else {
        HashMap::new()
    };

    for dir in dirs {
        let rel = if dir == "." { "" } else { dir.as_str() };
        let source = repo_path.join(rel).join("node_modules");
        if !source.is_dir() || is_reparse_point(&source) {
            continue;
        }
        let dest = worktree_path.join(rel).join("node_modules");
        if mode == "link" {
            link_node_modules(&source, &dest, &targets)?;
        } else {
            copy_node_modules(&source, &dest)?;
        }
        linked_paths.push(dest);
        let exclude_rel = if rel.is_empty() {
            "node_modules/".to_string()
        } else {
            format!("{rel}/node_modules/")
        };
        ensure_ignored(worktree_path, &common_dir, &exclude_rel)?;
    }

    Ok(linked_paths)
}

// ---------------------------------------------------------------------------
// Public worktree engine API
// ---------------------------------------------------------------------------

pub fn create_worktree(
    repo_path: &Path,
    base_branch: &str,
    branch: &str,
    worktree_path: &Path,
    deps_mode: Option<&str>,
) -> Result<()> {
    if let Some(parent) = worktree_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    with_worktree_lock(repo_path, || {
        let wt_str = worktree_path.to_string_lossy();
        checked_git(
            repo_path,
            &["worktree", "add", "-b", branch, &wt_str, base_branch],
            &[],
        )?;
        Ok(())
    })?;
    setup_worktree_deps(repo_path, worktree_path, deps_mode)?;
    Ok(())
}

struct TempIndex {
    dir: PathBuf,
    index_path: PathBuf,
}

impl TempIndex {
    fn new(worktree_path: &Path) -> Result<Self> {
        let unique_name = format!(
            "fleet-index-{}-{}",
            std::process::id(),
            crate::core::random_hex(6).unwrap_or_else(|_| "tmp".into())
        );
        let dir = std::env::temp_dir().join(unique_name);
        std::fs::create_dir_all(&dir)?;
        let index_path = dir.join("index");
        if let Ok(rel_str) = checked_git(worktree_path, &["rev-parse", "--git-path", "index"], &[]) {
            let trimmed = rel_str.trim();
            let current = worktree_path.join(trimmed);
            if current.exists() {
                let _ = std::fs::copy(&current, &index_path);
            }
        }
        Ok(Self { dir, index_path })
    }
}

impl Drop for TempIndex {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Compute changed file stats (and optionally full unified patch text) for a worktree against `base_branch`.
fn diff_worktree_inner(
    worktree_path: &Path,
    base_branch: &str,
    include_patch: bool,
) -> Result<(Vec<DiffFile>, String)> {
    with_worktree_lock(worktree_path, || {
        let temp_index = TempIndex::new(worktree_path)?;
        let envs: [(&str, &Path); 1] = [("GIT_INDEX_FILE", &temp_index.index_path)];

        checked_git(worktree_path, &["add", "-A"], &envs)?;

        let base = checked_git(worktree_path, &["merge-base", "HEAD", base_branch], &[])?
            .trim()
            .to_string();

        let numstat = checked_git(
            worktree_path,
            &["diff", "--cached", "--numstat", "-z", &base, "--"],
            &envs,
        )?;

        let records: Vec<&str> = numstat.split('\0').collect();
        let mut files = Vec::new();
        let mut i = 0;
        while i < records.len() && !records[i].is_empty() {
            let record = records[i];
            if let Some(first_tab) = record.find('\t') {
                if let Some(rel_second) = record[first_tab + 1..].find('\t') {
                    let second_tab = first_tab + 1 + rel_second;
                    let added_str = &record[..first_tab];
                    let removed_str = &record[first_tab + 1..second_tab];
                    let mut file_path = &record[second_tab + 1..];
                    if file_path.is_empty() {
                        // A rename has an empty path followed by NUL-separated old and new paths.
                        i += 2;
                        if i < records.len() {
                            file_path = records[i];
                        }
                    }
                    let binary = added_str == "-" || removed_str == "-";
                    let added = if binary {
                        0
                    } else {
                        added_str.parse::<u64>().unwrap_or(0)
                    };
                    let removed = if binary {
                        0
                    } else {
                        removed_str.parse::<u64>().unwrap_or(0)
                    };
                    files.push(DiffFile {
                        path: file_path.to_string(),
                        added,
                        removed,
                        binary: if binary { Some(true) } else { None },
                    });
                }
            }
            i += 1;
        }

        let patch = if include_patch {
            checked_git(
                worktree_path,
                &["diff", "--cached", "--no-ext-diff", &base, "--"],
                &envs,
            )?
        } else {
            String::new()
        };

        Ok((files, patch))
    })
}

pub fn diff_worktree(worktree_path: &Path, base_branch: &str) -> Result<(Vec<DiffFile>, String)> {
    diff_worktree_inner(worktree_path, base_branch, true)
}

/// Compute per-file line/binary counts for `worktree_path` without generating full patch text.
pub fn diff_worktree_counts(worktree_path: &Path, base_branch: &str) -> Result<Vec<DiffFile>> {
    diff_worktree_inner(worktree_path, base_branch, false).map(|(files, _)| files)
}

pub fn commit_all(worktree_path: &Path, message: &str) -> Result<bool> {
    with_worktree_lock(worktree_path, || {
        checked_git(worktree_path, &["add", "-A"], &[])?;
        let diff = run_git(worktree_path, &["diff", "--cached", "--quiet"], &[])?;
        if diff.code == 0 {
            return Ok(false);
        }
        if diff.code != 1 {
            anyhow::bail!("{}", diff.stderr);
        }
        let clean_msg = strip_bom(message);
        checked_git(worktree_path, &["commit", "-m", clean_msg], &[])?;
        Ok(true)
    })
}

pub fn reconcile_worktree_on_finish(
    _repo_path: &Path,
    worktree_path: &Path,
    base_branch: &str,
    expected_branch: &str,
    wip_on_timeout: bool,
    fallback_message: &str,
) -> Result<ReconcileOutcome> {
    let branch_res = run_git(
        worktree_path,
        &["symbolic-ref", "-q", "--short", "HEAD"],
        &[],
    )?;
    let actual_branch = if branch_res.code == 0 && !branch_res.stdout.trim().is_empty() {
        Some(branch_res.stdout.trim().to_string())
    } else {
        None
    };

    let count_ahead = |wt: &Path| -> u64 {
        if let Ok(Some(s)) =
            optional_git(wt, &["rev-list", "--count", &format!("{base_branch}..HEAD")])
        {
            s.trim().parse::<u64>().unwrap_or(0)
        } else {
            0
        }
    };

    let mut commits_ahead = count_ahead(worktree_path);
    let mut reconciled = false;
    let mut warning: Option<String> = None;

    if actual_branch.as_deref() != Some(expected_branch) {
        let expected_rev = optional_git(
            worktree_path,
            &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{expected_branch}")],
        )?;
        let base_rev = optional_git(
            worktree_path,
            &["rev-parse", "--verify", "--quiet", base_branch],
        )?;
        let expected_is_ancestor = expected_rev.is_some()
            && run_git(
                worktree_path,
                &["merge-base", "--is-ancestor", expected_branch, "HEAD"],
                &[],
            )?
            .code
                == 0;
        let expected_at_base = expected_rev.is_some()
            && base_rev.is_some()
            && expected_rev == base_rev
            && run_git(
                worktree_path,
                &["merge-base", "--is-ancestor", base_branch, "HEAD"],
                &[],
            )?
            .code
                == 0;

        if expected_rev.is_none() || expected_is_ancestor || expected_at_base {
            checked_git(worktree_path, &["checkout", "-B", expected_branch, "HEAD"], &[])?;
            reconciled = true;
        } else {
            let branch_str = actual_branch.as_deref().unwrap_or("a detached HEAD");
            warning = Some(format!(
                "HEAD was on {branch_str} with {commits_ahead} commit(s); {expected_branch} has diverged so it was not moved"
            ));
        }
    }

    let mut message = fallback_message.to_string();
    let message_file = worktree_path.join(".fleet").join("commit-message.txt");
    if message_file.exists() {
        if let Ok(raw_msg) = std::fs::read_to_string(&message_file) {
            message = strip_bom(&raw_msg).trim().to_string();
            let _ = std::fs::remove_file(&message_file);
            let fleet_dir = worktree_path.join(".fleet");
            if fleet_dir.exists() {
                if let Ok(mut entries) = std::fs::read_dir(&fleet_dir) {
                    if entries.next().is_none() {
                        let _ = std::fs::remove_dir(&fleet_dir);
                    }
                }
            }
        }
    }

    let mut message = strip_bom(&message).trim().to_string();
    if message.is_empty() {
        message = strip_bom(fallback_message).trim().to_string();
    }
    if wip_on_timeout && !message.starts_with("wip:") {
        message = format!("wip: timeout - {message}");
    }

    let commit_created = commit_all(worktree_path, &message)?;
    let commit_message = if commit_created {
        Some(message)
    } else {
        None
    };

    commits_ahead = count_ahead(worktree_path);
    if commits_ahead > 0 {
        if let Ok(raw) = checked_git(worktree_path, &["log", "-1", "--format=%B"], &[]) {
            if raw.starts_with('\u{feff}') {
                let cleaned = strip_bom(&raw).trim().to_string();
                checked_git(
                    worktree_path,
                    &["commit", "--amend", "--no-edit", "-m", &cleaned],
                    &[],
                )?;
            }
        }
    }

    Ok(ReconcileOutcome {
        actual_branch,
        reconciled,
        commits_ahead,
        commit_created,
        commit_message,
        warning,
    })
}

fn parse_status_z(output: &str) -> Vec<String> {
    let records: Vec<&str> = output.split('\0').collect();
    let mut paths = Vec::new();
    let mut i = 0;
    while i < records.len() {
        let record = records[i];
        if !record.is_empty() {
            let status = &record[..2.min(record.len())];
            let file = if record.len() >= 3 {
                &record[3..]
            } else {
                ""
            };
            if !file.is_empty() {
                paths.push(file.to_string());
            }
            if status.contains('R') || status.contains('C') {
                i += 1;
            }
        }
        i += 1;
    }
    paths
}

pub fn merge_branch(
    repo_path: &Path,
    base_branch: &str,
    branch: &str,
    allow_dirty_unrelated: bool,
) -> Result<MergeResult> {
    with_worktree_lock(repo_path, || {
        let status = checked_git(repo_path, &["status", "--porcelain"], &[])?;
        let status_trimmed = status.trim();

        if !status_trimmed.is_empty() && !allow_dirty_unrelated {
            return Ok(MergeResult {
                ok: false,
                reason: Some("dirty".into()),
                files: Vec::new(),
                message: None,
                overlapping: Vec::new(),
            });
        }

        if !status_trimmed.is_empty() && allow_dirty_unrelated {
            let dirty = parse_status_z(&checked_git(
                repo_path,
                &["status", "--porcelain=v1", "-z", "-uall"],
                &[],
            )?);
            let staged_out =
                checked_git(repo_path, &["diff", "--cached", "--name-only", "-z"], &[])?;
            let staged: Vec<String> = staged_out
                .split('\0')
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
            let merge_base = optional_git(repo_path, &["merge-base", base_branch, branch])?;
            let changed: Vec<String> = match merge_base {
                Some(ref mb) => {
                    let diff_out =
                        checked_git(repo_path, &["diff", "--name-only", "-z", mb, branch], &[])?;
                    diff_out
                        .split('\0')
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect()
                }
                None => Vec::new(),
            };
            let changed_set: HashSet<&str> = changed.iter().map(String::as_str).collect();
            let mut overlapping: Vec<String> = Vec::new();
            for file in dirty {
                if changed_set.contains(file.as_str()) && !overlapping.contains(&file) {
                    overlapping.push(file);
                }
            }

            if !staged.is_empty() || !overlapping.is_empty() {
                let mut files = Vec::new();
                for f in staged.iter().chain(overlapping.iter()) {
                    if !files.contains(f) {
                        files.push(f.clone());
                    }
                }
                let message = if !staged.is_empty() {
                    format!("Staged changes block the merge: {}", files.join(", "))
                } else {
                    format!(
                        "These dirty files are also changed by {branch}: {}",
                        files.join(", ")
                    )
                };
                return Ok(MergeResult {
                    ok: false,
                    reason: Some("dirty".into()),
                    files,
                    message: Some(message),
                    overlapping,
                });
            }
        }

        let current = current_branch(repo_path)?;
        if current != base_branch {
            return Ok(MergeResult {
                ok: false,
                reason: Some("wrong_branch".into()),
                files: Vec::new(),
                message: None,
                overlapping: Vec::new(),
            });
        }

        let merged = run_git(repo_path, &["merge", "--no-ff", "--no-edit", branch], &[])?;
        if merged.code == 0 {
            return Ok(MergeResult {
                ok: true,
                reason: None,
                files: Vec::new(),
                message: None,
                overlapping: Vec::new(),
            });
        }

        let unmerged = checked_git(
            repo_path,
            &["diff", "--name-only", "--diff-filter=U", "-z"],
            &[],
        )?;
        let conflict_files: Vec<String> = unmerged
            .split('\0')
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        if conflict_files.is_empty() {
            return Ok(MergeResult {
                ok: false,
                reason: Some("error".into()),
                files: Vec::new(),
                message: Some(merged.stderr),
                overlapping: Vec::new(),
            });
        }

        checked_git(repo_path, &["merge", "--abort"], &[])?;
        Ok(MergeResult {
            ok: false,
            reason: Some("conflict".into()),
            files: conflict_files,
            message: None,
            overlapping: Vec::new(),
        })
    })
}

pub fn remove_worktree(
    repo_path: &Path,
    worktree_path: &Path,
    branch: &str,
    delete_branch: bool,
) -> Result<()> {
    with_worktree_lock(repo_path, || {
        remove_links_in(worktree_path);
        let wt_str = worktree_path.to_string_lossy();
        if checked_git(repo_path, &["worktree", "remove", "--force", &wt_str], &[]).is_err() {
            let _ = run_git(repo_path, &["worktree", "prune"], &[]);
            let _ = std::fs::remove_dir_all(worktree_path);
            let _ = run_git(repo_path, &["worktree", "prune"], &[]);
        }
        if delete_branch {
            checked_git(repo_path, &["branch", "-D", branch], &[])?;
        }
        Ok(())
    })
}

fn is_windows_absolute_path(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return true;
    }
    if let Some(rest) = s.strip_prefix("\\\\") {
        let mut parts = rest.split(['\\', '/']);
        let server = parts.next().unwrap_or("");
        let share = parts.next().unwrap_or("");
        return !server.is_empty() && !share.is_empty();
    }
    false
}

fn normalize_win_path(s: &str) -> String {
    let replaced = s.replace('/', "\\");
    let has_unc = replaced.starts_with("\\\\");
    let mut parts: Vec<&str> = Vec::new();
    let mut prefix = String::new();
    let mut body = replaced.as_str();
    if has_unc {
        prefix.push_str("\\\\");
        body = &replaced[2..];
    } else if body.len() >= 2 && body.as_bytes()[1] == b':' {
        prefix.push_str(&body[..2]);
        if body.len() >= 3 && body.as_bytes()[2] == b'\\' {
            prefix.push('\\');
            body = &body[3..];
        } else {
            body = &body[2..];
        }
    }
    for seg in body.split('\\') {
        match seg {
            "" | "." => {}
            ".." => {
                if !parts.is_empty() && *parts.last().unwrap() != ".." {
                    parts.pop();
                } else if prefix.is_empty() {
                    parts.push("..");
                }
            }
            other => parts.push(other),
        }
    }
    let joined = parts.join("\\");
    if joined.is_empty() && !prefix.is_empty() {
        prefix
    } else {
        format!("{prefix}{joined}")
    }
}

/// Read-only repository check matching `server/repository-validation.ts#validateRepository`.
pub fn validate_repository(input: &str) -> crate::protocol::RepositoryValidation {
    let invalid = |msg: &str| crate::protocol::RepositoryValidation {
        valid: false,
        repo_path: None,
        branch: None,
        message: msg.to_string(),
    };
    if input
        .chars()
        .any(|c| (c as u32) <= 0x1f || (c as u32) == 0x7f)
    {
        return invalid("Nhập đường dẫn tuyệt đối đến thư mục Git.");
    }
    let mut candidate = input.trim();
    if candidate.starts_with('"') && candidate.ends_with('"') && candidate.len() >= 2 {
        candidate = candidate[1..candidate.len() - 1].trim();
    }
    if !is_windows_absolute_path(candidate) {
        return invalid("Nhập đường dẫn tuyệt đối đến thư mục Git.");
    }
    let directory = normalize_win_path(candidate);
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(3_000);
    let run_repo_git = |args: &[&str]| -> std::result::Result<crate::core::quota::ProbeOutput, bool> {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            return Err(true);
        }
        let mut cmd = std::process::Command::new("git");
        cmd.args(["-C", &directory]).args(args);
        cmd.env("GIT_OPTIONAL_LOCKS", "0");
        cmd.env("GIT_TERMINAL_PROMPT", "0");
        match crate::core::quota::run_probe(&mut cmd, remaining, 64 * 1024, false) {
            Ok(out) => {
                if out.timed_out {
                    Err(true)
                } else {
                    Ok(out)
                }
            }
            Err(_) => Err(false),
        }
    };

    let rev = match run_repo_git(&["rev-parse", "--is-inside-work-tree", "--show-toplevel"]) {
        Ok(out) if out.ok => out.stdout,
        Ok(_) => return invalid("Đường dẫn không phải thư mục làm việc Git hoặc không tồn tại."),
        Err(true) => return invalid("Kiểm tra Git quá thời gian; hãy thử lại."),
        Err(false) => return invalid("Đường dẫn không phải thư mục làm việc Git hoặc không tồn tại."),
    };

    let mut lines = rev.trim().lines();
    let inside = lines.next().unwrap_or("").trim();
    let root = lines.next().unwrap_or("").trim();
    if inside != "true" || root.is_empty() || !is_windows_absolute_path(root) {
        return invalid("Đường dẫn không phải thư mục làm việc Git hoặc không tồn tại.");
    }

    let branch = match run_repo_git(&["symbolic-ref", "--quiet", "--short", "HEAD"]) {
        Ok(out) if out.ok => {
            let trimmed = out.stdout.trim();
            if trimmed.is_empty() { None } else { Some(trimmed.to_string()) }
        }
        Ok(out) if out.exit_code == Some(1) => None,
        Ok(_) => return invalid("Đường dẫn không phải thư mục làm việc Git hoặc không tồn tại."),
        Err(true) => return invalid("Kiểm tra Git quá thời gian; hãy thử lại."),
        Err(false) => return invalid("Đường dẫn không phải thư mục làm việc Git hoặc không tồn tại."),
    };

    crate::protocol::RepositoryValidation {
        valid: true,
        repo_path: Some(normalize_win_path(root)),
        branch,
        message: "Kho Git hợp lệ.".to_string(),
    }
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    struct TestRepoGuard {
        path: PathBuf,
    }

    impl Drop for TestRepoGuard {
        fn drop(&mut self) {
            remove_links_in(&self.path);
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn init_test_repo(name: &str) -> (TestRepoGuard, PathBuf) {
        let unique = format!(
            "fleet-wt-test-{}-{}-{}",
            name,
            std::process::id(),
            crate::core::random_hex(4).unwrap_or_else(|_| "0".into())
        );
        let base_dir = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&base_dir).unwrap();
        let guard = TestRepoGuard {
            path: base_dir.clone(),
        };

        // Path with spaces and Vietnamese characters
        let repo_path = base_dir.join("repo có dấu cách tiếng Việt");
        std::fs::create_dir_all(&repo_path).unwrap();

        let _ = std::process::Command::new("git")
            .args(["init", "-b", "main"])
            .current_dir(&repo_path)
            .output();
        let _ = std::process::Command::new("git")
            .args(["config", "user.name", "Fleet Test"])
            .current_dir(&repo_path)
            .output();
        let _ = std::process::Command::new("git")
            .args(["config", "user.email", "test@fleet.local"])
            .current_dir(&repo_path)
            .output();
        let _ = std::process::Command::new("git")
            .args(["config", "commit.gpgSign", "false"])
            .current_dir(&repo_path)
            .output();
        let _ = std::process::Command::new("git")
            .args(["config", "core.quotepath", "false"])
            .current_dir(&repo_path)
            .output();

        std::fs::write(repo_path.join("README.md"), "# Initial Commit\n").unwrap();
        let _ = std::process::Command::new("git")
            .args(["add", "README.md"])
            .current_dir(&repo_path)
            .output();
        let _ = std::process::Command::new("git")
            .args(["commit", "-m", "initial"])
            .current_dir(&repo_path)
            .output();

        (guard, repo_path)
    }

    #[test]
    fn test_current_branch_create_and_diff_with_binary_and_vietnamese() {
        let (_guard, repo_path) = init_test_repo("diff");

        // 1. current_branch
        let branch = current_branch(&repo_path).unwrap();
        assert_eq!(branch, "main");

        // 2. create_worktree
        let wt_path = repo_path.parent().unwrap().join("worktree có dấu");
        create_worktree(&repo_path, "main", "task-diff", &wt_path, Some("link")).unwrap();
        assert!(wt_path.exists());
        assert!(wt_path.join(".fleet-tmp").join("tmp").exists());

        // 3. diff_worktree with text file `renew.txt` (+1/-0) and binary `ảnh.bin`
        std::fs::write(wt_path.join("renew.txt"), "hello world\n").unwrap();
        let binary_bytes = vec![0x00, 0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0xFF];
        std::fs::write(wt_path.join("ảnh.bin"), &binary_bytes).unwrap();

        let (files, patch) = diff_worktree(&wt_path, "main").unwrap();
        assert_eq!(files.len(), 2);

        let renew_diff = files.iter().find(|f| f.path == "renew.txt").expect("renew.txt");
        assert_eq!(renew_diff.added, 1);
        assert_eq!(renew_diff.removed, 0);
        assert_eq!(renew_diff.binary, None);

        let img_diff = files.iter().find(|f| f.path == "ảnh.bin").expect("ảnh.bin");
        assert_eq!(img_diff.added, 0);
        assert_eq!(img_diff.removed, 0);
        assert_eq!(img_diff.binary, Some(true));

        assert!(patch.contains("renew.txt"));
        assert_eq!(diff_worktree_counts(&wt_path, "main").unwrap(), files);

        // Clean up
        remove_worktree(&repo_path, &wt_path, "task-diff", true).unwrap();
        assert!(!wt_path.exists());
    }

    #[test]
    fn test_commit_all_and_reconcile_scenarios() {
        let (_guard, repo_path) = init_test_repo("reconcile");
        let wt_path = repo_path.parent().unwrap().join("wt-reconcile");
        create_worktree(&repo_path, "main", "task-rec", &wt_path, Some("none")).unwrap();

        // 1. reconcile with .fleet/commit-message.txt and BOM
        let fleet_dir = wt_path.join(".fleet");
        std::fs::create_dir_all(&fleet_dir).unwrap();
        std::fs::write(
            fleet_dir.join("commit-message.txt"),
            "\u{feff}feat: custom message from agent\n",
        )
        .unwrap();
        std::fs::write(wt_path.join("file1.txt"), "content\n").unwrap();

        let outcome = reconcile_worktree_on_finish(
            &repo_path,
            &wt_path,
            "main",
            "task-rec",
            false,
            "fallback",
        )
        .unwrap();

        assert_eq!(outcome.actual_branch.as_deref(), Some("task-rec"));
        assert!(outcome.commit_created);
        assert_eq!(
            outcome.commit_message.as_deref(),
            Some("feat: custom message from agent")
        );
        assert_eq!(outcome.commits_ahead, 1);
        assert_eq!(outcome.warning, None);
        assert!(!wt_path.join(".fleet").exists());

        // 2. wip_on_timeout
        std::fs::write(wt_path.join("file1.txt"), "content changed\n").unwrap();
        let outcome2 = reconcile_worktree_on_finish(
            &repo_path,
            &wt_path,
            "main",
            "task-rec",
            true,
            "timeout fallback",
        )
        .unwrap();
        assert!(outcome2.commit_created);
        assert_eq!(
            outcome2.commit_message.as_deref(),
            Some("wip: timeout - timeout fallback")
        );

        // 3. Switched branch fast-forward vs diverged warning
        // Checkout new branch from wt_path
        checked_git(&wt_path, &["checkout", "-b", "worker-branch"], &[]).unwrap();
        std::fs::write(wt_path.join("file2.txt"), "worker content\n").unwrap();
        commit_all(&wt_path, "worker commit").unwrap();

        // Task expected was task-rec, worker is ahead of task-rec -> fast forwards cleanly
        let outcome3 = reconcile_worktree_on_finish(
            &repo_path,
            &wt_path,
            "main",
            "task-rec",
            false,
            "fallback",
        )
        .unwrap();
        assert!(outcome3.reconciled);
        assert_eq!(outcome3.warning, None);

        // Now diverge: commit on task-rec, then switch to other branch and commit
        std::fs::write(wt_path.join("file3.txt"), "diverge 1\n").unwrap();
        commit_all(&wt_path, "commit on task-rec").unwrap();

        checked_git(&wt_path, &["checkout", "HEAD~1"], &[]).unwrap();
        checked_git(&wt_path, &["checkout", "-b", "diverged-branch"], &[]).unwrap();
        std::fs::write(wt_path.join("file4.txt"), "diverge 2\n").unwrap();
        commit_all(&wt_path, "commit on diverged").unwrap();

        let outcome4 = reconcile_worktree_on_finish(
            &repo_path,
            &wt_path,
            "main",
            "task-rec",
            false,
            "fallback",
        )
        .unwrap();
        assert!(!outcome4.reconciled);
        assert!(outcome4
            .warning
            .as_deref()
            .unwrap_or("")
            .contains("has diverged so it was not moved"));

        remove_worktree(&repo_path, &wt_path, "task-rec", false).unwrap();
    }

    #[test]
    fn test_merge_branch_clean_dirty_unrelated_and_conflict() {
        let (_guard, repo_path) = init_test_repo("merge");

        // 1. Clean merge
        let wt1 = repo_path.parent().unwrap().join("wt1");
        create_worktree(&repo_path, "main", "feature-clean", &wt1, Some("none")).unwrap();
        std::fs::write(wt1.join("clean.txt"), "clean content\n").unwrap();
        commit_all(&wt1, "clean commit").unwrap();

        let res_clean = merge_branch(&repo_path, "main", "feature-clean", false).unwrap();
        assert!(res_clean.ok);
        remove_worktree(&repo_path, &wt1, "feature-clean", true).unwrap();

        // 2. Dirty repo rejected when allow_dirty_unrelated is false
        std::fs::write(repo_path.join("dirty.txt"), "dirty stuff\n").unwrap();
        let wt2 = repo_path.parent().unwrap().join("wt2");
        create_worktree(&repo_path, "main", "feature-dirty", &wt2, Some("none")).unwrap();
        std::fs::write(wt2.join("feat2.txt"), "feat 2\n").unwrap();
        commit_all(&wt2, "feat 2 commit").unwrap();

        let res_dirty = merge_branch(&repo_path, "main", "feature-dirty", false).unwrap();
        assert!(!res_dirty.ok);
        assert_eq!(res_dirty.reason.as_deref(), Some("dirty"));

        // 3. allow_dirty_unrelated succeeds when changes don't overlap
        let res_unrelated = merge_branch(&repo_path, "main", "feature-dirty", true).unwrap();
        assert!(res_unrelated.ok);
        remove_worktree(&repo_path, &wt2, "feature-dirty", true).unwrap();

        // Staged change blocks merge even with allow_dirty_unrelated
        checked_git(&repo_path, &["add", "dirty.txt"], &[]).unwrap();
        let wt3 = repo_path.parent().unwrap().join("wt3");
        create_worktree(&repo_path, "main", "feature-staged", &wt3, Some("none")).unwrap();
        std::fs::write(wt3.join("feat3.txt"), "feat 3\n").unwrap();
        commit_all(&wt3, "feat 3 commit").unwrap();

        let res_staged = merge_branch(&repo_path, "main", "feature-staged", true).unwrap();
        assert!(!res_staged.ok);
        assert_eq!(res_staged.reason.as_deref(), Some("dirty"));
        assert!(res_staged.message.unwrap().contains("Staged changes block"));

        // Clean up dirty.txt in repo_path
        checked_git(&repo_path, &["reset", "--hard", "HEAD"], &[]).unwrap();
        checked_git(&repo_path, &["clean", "-fd"], &[]).unwrap();
        remove_worktree(&repo_path, &wt3, "feature-staged", true).unwrap();

        // 4. Merge conflict is detected and cleanly aborted
        std::fs::write(repo_path.join("shared.txt"), "version 1\n").unwrap();
        checked_git(&repo_path, &["add", "shared.txt"], &[]).unwrap();
        checked_git(&repo_path, &["commit", "-m", "add shared.txt"], &[]).unwrap();

        let wt_conf = repo_path.parent().unwrap().join("wt-conf");
        create_worktree(&repo_path, "main", "feature-conf", &wt_conf, Some("none")).unwrap();

        // Edit shared.txt on main
        std::fs::write(repo_path.join("shared.txt"), "version 1 on main\n").unwrap();
        checked_git(&repo_path, &["commit", "-am", "main edit"], &[]).unwrap();

        // Edit shared.txt on branch
        std::fs::write(wt_conf.join("shared.txt"), "version 1 on branch\n").unwrap();
        commit_all(&wt_conf, "branch edit").unwrap();

        let res_conf = merge_branch(&repo_path, "main", "feature-conf", false).unwrap();
        assert!(!res_conf.ok);
        assert_eq!(res_conf.reason.as_deref(), Some("conflict"));
        assert!(res_conf.files.contains(&"shared.txt".to_string()));

        // Verify repository is not stuck in merge state
        let status = checked_git(&repo_path, &["status", "--porcelain"], &[]).unwrap();
        assert!(status.trim().is_empty());

        remove_worktree(&repo_path, &wt_conf, "feature-conf", true).unwrap();
    }

    #[test]
    fn test_remove_worktree_preserves_junction_targets() {
        let (_guard, repo_path) = init_test_repo("junction-safety");

        // Set up primary node_modules with package target
        let primary_pkg = repo_path.join("node_modules").join("my-package");
        std::fs::create_dir_all(&primary_pkg).unwrap();
        let target_file = primary_pkg.join("index.js");
        std::fs::write(&target_file, "module.exports = 'original target content';\n").unwrap();

        // Add package.json with workspaces
        std::fs::write(
            repo_path.join("package.json"),
            r#"{"name": "root-repo", "workspaces": ["packages/*"]}"#,
        )
        .unwrap();
        checked_git(&repo_path, &["add", "package.json"], &[]).unwrap();
        checked_git(&repo_path, &["commit", "-m", "add package.json"], &[]).unwrap();

        let wt_path = repo_path.parent().unwrap().join("wt-junction");
        create_worktree(&repo_path, "main", "task-junc", &wt_path, Some("link")).unwrap();

        let wt_link = wt_path.join("node_modules").join("my-package");
        assert!(wt_link.exists(), "Junction in worktree should exist");
        assert!(is_reparse_point(&wt_link), "Must be a junction/reparse point");

        // Remove worktree
        remove_worktree(&repo_path, &wt_path, "task-junc", true).unwrap();
        assert!(!wt_path.exists(), "Worktree should be completely removed");

        // CRITICAL CHECK: The original target file in primary repo MUST SURVIVE intact!
        assert!(target_file.exists(), "Primary repo file MUST survive remove_worktree!");
        let content = std::fs::read_to_string(&target_file).unwrap();
        assert_eq!(
            content, "module.exports = 'original target content';\n",
            "Target file content must be untouched"
        );
    }
}
