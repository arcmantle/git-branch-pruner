use std::collections::{HashMap, HashSet};
use std::io::{self, IsTerminal, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;

use chrono::{DateTime, Utc};
use regex::Regex;

use crate::error::{Error, Result};

static CANCELLED: AtomicBool = AtomicBool::new(false);
static ACTIVE_PIDS: OnceLock<Mutex<HashSet<u32>>> = OnceLock::new();

fn active_pids() -> &'static Mutex<HashSet<u32>> {
    ACTIVE_PIDS.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Marks the process as cancelled and terminates all in-flight child `git` processes.
pub fn cancel_all_children() {
    CANCELLED.store(true, Ordering::SeqCst);
    let pids: Vec<u32> = active_pids()
        .lock()
        .map(|set| set.iter().copied().collect())
        .unwrap_or_default();

    for pid in pids {
        kill_pid(pid);
    }
}

#[cfg(unix)]
fn kill_pid(pid: u32) {
    let _ = Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(windows)]
fn kill_pid(pid: u32) {
    let _ = Command::new("taskkill")
        .args(["/F", "/T", "/PID", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(not(any(unix, windows)))]
fn kill_pid(_pid: u32) {}

struct PidGuard(u32);

impl Drop for PidGuard {
    fn drop(&mut self) {
        if let Ok(mut set) = active_pids().lock() {
            set.remove(&self.0);
        }
    }
}

/// Represents a git branch with metadata.
#[derive(Debug, Clone, Default)]
pub struct Branch {
    pub name: String,
    pub is_remote: bool,
    pub last_commit: Option<DateTime<Utc>>,
    pub age_days: i64,
    pub relative_age: String,
    /// The branch this was found merged into; used for deletion verification.
    pub merged_into: String,
    /// Full 40-char tip commit hash.
    pub sha: String,
    /// Author of the first commit unique to this branch (optional, requires --authors).
    pub author: String,
    /// True when detected as merged via squash-merge (`--detect-squash`).
    pub is_squash_merged: bool,
}

/// Controls how branches are sorted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum SortField {
    Age,
    Name,
}

fn is_bare_repo_dir(dir: &Path) -> bool {
    !dir.join(".git").exists()
        && dir.join("HEAD").is_file()
        && dir.join("objects").is_dir()
        && dir.join("config").is_file()
}

fn configure_git_dir(cmd: &mut Command, repo_path: Option<&Path>) {
    if let Some(dir) = repo_path
        && !dir.as_os_str().is_empty()
    {
        if is_bare_repo_dir(dir) {
            // Pass --git-dir explicitly so Git accepts bare repos when safe.bareRepository=explicit.
            cmd.arg("--git-dir").arg(dir);
        } else {
            cmd.current_dir(dir);
        }
    }
}

/// Executes a git command in the given directory and returns trimmed stdout.
/// Tracks the child PID so Ctrl+C can terminate it cleanly.
fn run_git(repo_path: Option<&Path>, args: &[&str]) -> Result<String> {
    if CANCELLED.load(Ordering::SeqCst) {
        return Err(Error::Interrupted);
    }

    let mut cmd = Command::new("git");
    configure_git_dir(&mut cmd, repo_path);
    cmd.args(args).stdout(Stdio::piped()).stderr(Stdio::piped());

    let child = cmd.spawn().map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            return Error::Git("git is not installed or not in PATH".to_string());
        }
        let sub = args.first().copied().unwrap_or("");
        Error::Git(format!("git {sub}: {e}"))
    })?;

    let pid = child.id();
    if let Ok(mut set) = active_pids().lock() {
        set.insert(pid);
    }
    let _guard = PidGuard(pid);

    if CANCELLED.load(Ordering::SeqCst) {
        kill_pid(pid);
        return Err(Error::Interrupted);
    }

    let output = child.wait_with_output().map_err(|e| {
        let sub = args.first().copied().unwrap_or("");
        Error::Git(format!("git {sub}: {e}"))
    })?;

    if CANCELLED.load(Ordering::SeqCst) {
        return Err(Error::Interrupted);
    }

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let msg = if !stderr.is_empty() { stderr } else { stdout };
        if msg.is_empty() {
            let sub = args.first().copied().unwrap_or("");
            return Err(Error::Git(format!(
                "git {sub}: exited with {}",
                output.status
            )));
        }
        return Err(Error::Git(format!("{msg}: exited with {}", output.status)));
    }

    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Checks that `repo_path` (or the cwd if None) is inside a git repository.
pub fn validate_repo(repo_path: Option<&Path>) -> Result<()> {
    if let Some(p) = repo_path
        && !p.as_os_str().is_empty()
        && !p.exists()
    {
        return Err(Error::Io(format!("{} does not exist", p.display())));
    }

    match run_git(repo_path, &["rev-parse", "--git-dir"]) {
        Ok(_) => Ok(()),
        Err(Error::Interrupted) => Err(Error::Interrupted),
        Err(Error::Git(msg)) if msg.contains("git is not installed") => Err(Error::Git(msg)),
        Err(_) => {
            let dir = repo_path
                .and_then(|p| {
                    if p.as_os_str().is_empty() {
                        None
                    } else {
                        Some(p.display().to_string())
                    }
                })
                .unwrap_or_else(|| "current directory".to_string());
            Err(Error::Git(format!("{dir} is not a git repository")))
        }
    }
}

/// Performs a treeless bare clone of `url` into `dest_dir`.
pub fn clone_for_analysis(url: &str, dest_dir: &Path) -> Result<()> {
    if CANCELLED.load(Ordering::SeqCst) {
        return Err(Error::Interrupted);
    }

    let mut child = Command::new("git")
        .args([
            "clone",
            "--bare",
            "--filter=tree:0",
            "--progress",
            "--",
            url,
        ])
        .arg(dest_dir)
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                return Error::Git("git is not installed or not in PATH".to_string());
            }
            Error::Git(format!("running git clone: {e}"))
        })?;

    let pid = child.id();
    if let Ok(mut set) = active_pids().lock() {
        set.insert(pid);
    }
    let _guard = PidGuard(pid);

    if CANCELLED.load(Ordering::SeqCst) {
        kill_pid(pid);
        return Err(Error::Interrupted);
    }

    let status = child
        .wait()
        .map_err(|e| Error::Git(format!("waiting for git clone: {e}")))?;

    if CANCELLED.load(Ordering::SeqCst) {
        return Err(Error::Interrupted);
    }

    if !status.success() {
        return Err(Error::Git(format!("git clone exited with {status}")));
    }
    Ok(())
}

/// Runs `git fetch --prune` on the specified remote to clean up stale remote-tracking refs.
pub fn fetch_prune(repo_path: Option<&Path>, remote_name: &str) -> Result<()> {
    if CANCELLED.load(Ordering::SeqCst) {
        return Err(Error::Interrupted);
    }

    let mut cmd = Command::new("git");
    configure_git_dir(&mut cmd, repo_path);
    cmd.args(["fetch", "--prune", "--", remote_name])
        .stderr(Stdio::inherit());

    let mut child = cmd.spawn().map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            return Error::Git("git is not installed or not in PATH".to_string());
        }
        Error::Git(format!("running git fetch: {e}"))
    })?;

    let pid = child.id();
    if let Ok(mut set) = active_pids().lock() {
        set.insert(pid);
    }
    let _guard = PidGuard(pid);

    if CANCELLED.load(Ordering::SeqCst) {
        kill_pid(pid);
        return Err(Error::Interrupted);
    }

    let status = child
        .wait()
        .map_err(|e| Error::Git(format!("waiting for git fetch: {e}")))?;

    if CANCELLED.load(Ordering::SeqCst) {
        return Err(Error::Interrupted);
    }

    if !status.success() {
        return Err(Error::Git(format!("git fetch exited with {status}")));
    }
    Ok(())
}

/// Returns the fetch URL for `remote_name`, or empty string if not set.
pub fn remote_url(repo_path: Option<&Path>, remote_name: &str) -> String {
    run_git(repo_path, &["remote", "get-url", "--", remote_name]).unwrap_or_default()
}

/// Returns the name of the currently checked-out branch, or empty string if detached/error.
pub fn current_branch(repo_path: Option<&Path>) -> String {
    run_git(repo_path, &["symbolic-ref", "--short", "HEAD"]).unwrap_or_default()
}

/// Builds an unambiguous full git ref for a branch.
/// In bare-clone mode, all branches live under `refs/heads/`.
pub fn full_ref_name(
    branch_name: &str,
    is_remote: bool,
    is_bare_clone: bool,
    remote_name: &str,
) -> String {
    if is_remote && !is_bare_clone {
        format!("refs/remotes/{remote_name}/{branch_name}")
    } else {
        format!("refs/heads/{branch_name}")
    }
}

/// Resolves a container/target branch name to an unambiguous git ref,
/// checking local `refs/heads/` first and then `refs/remotes/<remote_name>/`.
fn resolve_container_ref(
    repo_path: Option<&Path>,
    target: &str,
    remote_name: &str,
    is_bare_clone: bool,
) -> String {
    if target.starts_with("refs/") || target == "HEAD" {
        return target.to_string();
    }
    let local_ref = format!("refs/heads/{target}");
    if run_git(repo_path, &["rev-parse", "--verify", "--quiet", &local_ref]).is_ok() {
        return local_ref;
    }
    if !is_bare_clone {
        let remote_ref = format!("refs/remotes/{remote_name}/{target}");
        if run_git(
            repo_path,
            &["rev-parse", "--verify", "--quiet", &remote_ref],
        )
        .is_ok()
        {
            return remote_ref;
        }
    }
    target.to_string()
}

struct RefRecord {
    name: String,
    tip: String,
    commit_time: Option<DateTime<Utc>>,
    is_remote: bool,
}

fn parse_for_each_ref(out: &str, is_remote: bool, remote_prefix: &str) -> Vec<RefRecord> {
    let mut records = Vec::new();
    for line in split_lines(out) {
        let mut parts = line.split('\t');
        let (Some(raw_name), Some(tip), Some(ts_str)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let name = if is_remote {
            let Some(stripped) = raw_name.strip_prefix(remote_prefix) else {
                continue;
            };
            if stripped.is_empty() || stripped == "HEAD" {
                continue;
            }
            stripped.to_string()
        } else {
            if raw_name.is_empty() {
                continue;
            }
            raw_name.to_string()
        };
        let commit_time = ts_str
            .parse::<i64>()
            .ok()
            .and_then(|ts| DateTime::from_timestamp(ts, 0));
        records.push(RefRecord {
            name,
            tip: tip.to_string(),
            commit_time,
            is_remote,
        });
    }
    records
}

fn record_to_branch(
    r: &RefRecord,
    merged_into: String,
    is_squash_merged: bool,
    now: DateTime<Utc>,
) -> Branch {
    let (age_days, relative_age) = match r.commit_time {
        Some(ct) => ((now - ct).num_seconds() / 86_400, relative_time(ct, now)),
        None => (0, String::new()),
    };
    Branch {
        name: r.name.clone(),
        is_remote: r.is_remote,
        last_commit: r.commit_time,
        age_days,
        relative_age,
        merged_into,
        sha: r.tip.clone(),
        author: String::new(),
        is_squash_merged,
    }
}

/// Returns branches that have been merged into `target_branch`.
/// Uses `git for-each-ref` to gather names, SHAs, and commit timestamps in a single git call per namespace.
pub fn merged_branches(
    repo_path: Option<&Path>,
    target_branch: &str,
    include_remote: bool,
    remote_name: &str,
    is_bare_clone: bool,
    detect_squash: bool,
    sort_by: SortField,
) -> Result<Vec<Branch>> {
    let now = Utc::now();
    let target_ref = resolve_container_ref(repo_path, target_branch, remote_name, is_bare_clone);
    let merged_flag = format!("--merged={target_ref}");
    let fmt = "--format=%(refname:short)%09%(objectname)%09%(committerdate:unix)";
    let remote_prefix = format!("{remote_name}/");

    let mut branches = Vec::new();
    let mut seen: HashSet<(String, bool)> = HashSet::new();

    // Local merged branches
    let local_out = run_git(
        repo_path,
        &["for-each-ref", &merged_flag, fmt, "refs/heads"],
    )
    .map_err(|e| Error::Git(format!("listing local merged branches: {e}")))?;

    for r in parse_for_each_ref(&local_out, false, &remote_prefix) {
        if r.name == target_branch {
            continue;
        }
        seen.insert((r.name.clone(), false));
        branches.push(record_to_branch(&r, target_branch.to_string(), false, now));
    }

    // Remote merged branches (only from the configured remote)
    if include_remote && !is_bare_clone {
        let remote_ns = format!("refs/remotes/{remote_name}");
        let remote_out = run_git(repo_path, &["for-each-ref", &merged_flag, fmt, &remote_ns])
            .map_err(|e| Error::Git(format!("listing remote merged branches: {e}")))?;

        for r in parse_for_each_ref(&remote_out, true, &remote_prefix) {
            if r.name == target_branch {
                continue;
            }
            seen.insert((r.name.clone(), true));
            branches.push(record_to_branch(&r, target_branch.to_string(), false, now));
        }
    }

    // Optional squash-merge detection against target_branch
    if detect_squash {
        let mut all_refs = Vec::new();
        let local_all = run_git(repo_path, &["for-each-ref", fmt, "refs/heads"])?;
        all_refs.extend(parse_for_each_ref(&local_all, false, &remote_prefix));

        if include_remote && !is_bare_clone {
            let remote_ns = format!("refs/remotes/{remote_name}");
            let remote_all = run_git(repo_path, &["for-each-ref", fmt, &remote_ns])?;
            all_refs.extend(parse_for_each_ref(&remote_all, true, &remote_prefix));
        }

        let unmerged: Vec<RefRecord> = all_refs
            .into_iter()
            .filter(|r| r.name != target_branch && !seen.contains(&(r.name.clone(), r.is_remote)))
            .collect();

        let squash_found =
            find_squash_merged_into_target(repo_path, &unmerged, &target_ref, target_branch, now)?;
        branches.extend(squash_found);
    }

    sort_branches(&mut branches, sort_by);
    Ok(branches)
}

fn worker_count() -> usize {
    thread::available_parallelism()
        .map(|n| n.get().min(8))
        .unwrap_or(4)
        .max(1)
}

/// Returns branches whose tip commit is reachable from at least one OTHER existing branch.
pub fn merged_branches_anywhere(
    repo_path: Option<&Path>,
    include_remote: bool,
    remote_name: &str,
    is_bare_clone: bool,
    detect_squash: bool,
    sort_by: SortField,
) -> Result<Vec<Branch>> {
    let now = Utc::now();
    let fmt = "--format=%(refname:short)%09%(objectname)%09%(committerdate:unix)";
    let remote_prefix = format!("{remote_name}/");

    let mut all_refs = Vec::new();

    let local_out = run_git(repo_path, &["for-each-ref", fmt, "refs/heads"])?;
    all_refs.extend(parse_for_each_ref(&local_out, false, &remote_prefix));

    if include_remote && !is_bare_clone {
        let remote_ns = format!("refs/remotes/{remote_name}");
        let remote_out = run_git(repo_path, &["for-each-ref", fmt, &remote_ns])?;
        all_refs.extend(parse_for_each_ref(&remote_out, true, &remote_prefix));
    }

    // Build candidate squash target refs (well-known bases + long-lived branches)
    let squash_targets: Vec<(String, String)> = if detect_squash {
        select_squash_targets(&all_refs, remote_name, is_bare_clone)
    } else {
        Vec::new()
    };

    let total = all_refs.len();
    let fpc = FirstParentCache::new();
    let results: Mutex<Vec<Option<Branch>>> = Mutex::new(vec![None; total]);
    let next_idx = AtomicUsize::new(0);
    let progress = AtomicUsize::new(0);
    let progress_mu = Mutex::new(());
    let is_tty = io::stderr().is_terminal();
    let max_progress_len = format!("Analysing branches... {total}/{total}").len();
    let workers = worker_count().min(total.max(1));

    thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                loop {
                    if CANCELLED.load(Ordering::SeqCst) {
                        break;
                    }
                    let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                    if idx >= total {
                        break;
                    }
                    let r = &all_refs[idx];
                    let mut merged_into =
                        find_container(repo_path, &r.name, &r.tip, false, remote_name, &fpc);
                    if merged_into.is_empty() && include_remote && !is_bare_clone {
                        merged_into =
                            find_container(repo_path, &r.name, &r.tip, true, remote_name, &fpc);
                    }

                    let mut is_squash = false;
                    if merged_into.is_empty() && detect_squash {
                        for (t_name, t_ref) in &squash_targets {
                            if t_name == &r.name {
                                continue;
                            }
                            if is_squash_merged_into(repo_path, &r.tip, t_ref) {
                                merged_into = t_name.clone();
                                is_squash = true;
                                break;
                            }
                        }
                    }

                    if !merged_into.is_empty() {
                        let mut guard = results.lock().unwrap();
                        guard[idx] = Some(record_to_branch(r, merged_into, is_squash, now));
                    }

                    let done = progress.fetch_add(1, Ordering::Relaxed) + 1;
                    if is_tty {
                        let _g = progress_mu.lock().unwrap();
                        let msg = format!("Analysing branches... {done}/{total}");
                        let _ = write!(io::stderr(), "\r{msg:<max_progress_len$}");
                        let _ = io::stderr().flush();
                    }
                }
            });
        }
    });

    if is_tty && total > 0 {
        let _ = writeln!(io::stderr());
    }

    if CANCELLED.load(Ordering::SeqCst) {
        return Err(Error::Interrupted);
    }

    let mut candidates: Vec<Branch> = results
        .into_inner()
        .unwrap()
        .into_iter()
        .flatten()
        .collect();

    sort_branches(&mut candidates, sort_by);
    Ok(candidates)
}

fn select_squash_targets(
    all_refs: &[RefRecord],
    remote_name: &str,
    is_bare_clone: bool,
) -> Vec<(String, String)> {
    let mut targets = Vec::new();
    let mut seen = HashSet::new();

    // 1. Well-known base branches first
    for &base in PREFERRED_BASES {
        if let Some(r) = all_refs.iter().find(|r| r.name == base && !r.is_remote) {
            seen.insert(r.name.clone());
            targets.push((
                r.name.clone(),
                full_ref_name(&r.name, false, is_bare_clone, remote_name),
            ));
        } else if let Some(r) = all_refs.iter().find(|r| r.name == base && r.is_remote) {
            seen.insert(r.name.clone());
            targets.push((
                r.name.clone(),
                full_ref_name(&r.name, true, is_bare_clone, remote_name),
            ));
        }
    }

    // 2. Long-lived release/hotfix/support/maintenance branches
    for r in all_refs {
        if seen.contains(&r.name) {
            continue;
        }
        let lower = r.name.to_lowercase();
        if lower.starts_with("release/")
            || lower.starts_with("hotfix/")
            || lower.starts_with("support/")
            || lower.starts_with("maintenance/")
        {
            seen.insert(r.name.clone());
            targets.push((
                r.name.clone(),
                full_ref_name(&r.name, r.is_remote, is_bare_clone, remote_name),
            ));
        }
    }

    targets
}

fn find_squash_merged_into_target(
    repo_path: Option<&Path>,
    unmerged: &[RefRecord],
    target_ref: &str,
    target_name: &str,
    now: DateTime<Utc>,
) -> Result<Vec<Branch>> {
    if unmerged.is_empty() {
        return Ok(Vec::new());
    }
    let total = unmerged.len();
    let results: Mutex<Vec<Option<Branch>>> = Mutex::new(vec![None; total]);
    let next_idx = AtomicUsize::new(0);
    let workers = worker_count().min(total);

    thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                loop {
                    if CANCELLED.load(Ordering::SeqCst) {
                        break;
                    }
                    let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                    if idx >= total {
                        break;
                    }
                    let r = &unmerged[idx];
                    if is_squash_merged_into(repo_path, &r.tip, target_ref) {
                        let mut guard = results.lock().unwrap();
                        guard[idx] = Some(record_to_branch(r, target_name.to_string(), true, now));
                    }
                }
            });
        }
    });

    if CANCELLED.load(Ordering::SeqCst) {
        return Err(Error::Interrupted);
    }

    Ok(results
        .into_inner()
        .unwrap()
        .into_iter()
        .flatten()
        .collect())
}

/// Checks if `branch_tip` was squash-merged into `target_ref` using a temporary dangling
/// commit-tree + `git cherry` (does not modify the working tree, index, or any refs).
pub fn is_squash_merged_into(repo_path: Option<&Path>, branch_tip: &str, target_ref: &str) -> bool {
    let Ok(merge_base) = run_git(repo_path, &["merge-base", target_ref, branch_tip]) else {
        return false;
    };
    if merge_base.is_empty() || merge_base == branch_tip {
        return false;
    }

    let tree_spec = format!("{branch_tip}^{{tree}}");
    let Ok(tree) = run_git(repo_path, &["rev-parse", &tree_spec]) else {
        return false;
    };
    if tree.is_empty() {
        return false;
    }

    // Reject empty-diff branches (e.g. `--allow-empty` commits) whose tree matches merge_base.
    let mb_tree_spec = format!("{merge_base}^{{tree}}");
    if let Ok(mb_tree) = run_git(repo_path, &["rev-parse", &mb_tree_spec])
        && tree == mb_tree
    {
        return false;
    }

    let Ok(dangling) = run_git(
        repo_path,
        &[
            "-c",
            "user.name=_",
            "-c",
            "user.email=_@_",
            "commit-tree",
            &tree,
            "-p",
            &merge_base,
            "-m",
            "_",
        ],
    ) else {
        return false;
    };
    if dangling.is_empty() {
        return false;
    }

    let Ok(cherry) = run_git(repo_path, &["cherry", target_ref, &dangling]) else {
        return false;
    };
    cherry.starts_with("- ")
}

/// Caches the set of first-parent commit SHAs per container branch.
pub struct FirstParentCache {
    cache: Mutex<HashMap<String, Arc<OnceLock<HashSet<String>>>>>,
}

impl FirstParentCache {
    pub fn new() -> Self {
        Self {
            cache: Mutex::new(HashMap::new()),
        }
    }

    /// Returns true if `tip` is on the first-parent path of `container_ref`.
    fn is_trivial_ancestor(
        &self,
        repo_path: Option<&Path>,
        tip: &str,
        container_ref: &str,
    ) -> bool {
        let entry = {
            let mut map = self.cache.lock().unwrap();
            map.entry(container_ref.to_string())
                .or_insert_with(|| Arc::new(OnceLock::new()))
                .clone()
        };

        let shas = entry.get_or_init(|| {
            let mut set = HashSet::new();
            if let Ok(out) = run_git(repo_path, &["rev-list", "--first-parent", container_ref]) {
                for line in split_lines(&out) {
                    if !line.is_empty() {
                        set.insert(line.to_string());
                    }
                }
            }
            set
        });

        shas.contains(tip)
    }
}

impl Default for FirstParentCache {
    fn default() -> Self {
        Self::new()
    }
}

const PREFERRED_BASES: &[&str] = &["main", "master", "develop", "development", "trunk"];

/// Returns the most meaningful branch (other than `branch_name` itself)
/// that contains `tip` via a real merge (not trivial ancestry).
fn find_container(
    repo_path: Option<&Path>,
    branch_name: &str,
    tip: &str,
    remote: bool,
    remote_name: &str,
    fpc: &FirstParentCache,
) -> String {
    let remote_ns = format!("refs/remotes/{remote_name}");
    let ns = if remote {
        remote_ns.as_str()
    } else {
        "refs/heads"
    };
    let contains_flag = format!("--contains={tip}");
    let Ok(out) = run_git(
        repo_path,
        &[
            "for-each-ref",
            &contains_flag,
            "--format=%(refname:short)",
            ns,
        ],
    ) else {
        return String::new();
    };

    let remote_prefix = format!("{remote_name}/");
    let mut containers = Vec::new();
    for c in split_lines(&out) {
        let short_c = if remote {
            let Some(stripped) = c.strip_prefix(&remote_prefix) else {
                continue;
            };
            if stripped == "HEAD" {
                continue;
            }
            stripped
        } else {
            c
        };
        if short_c.is_empty() || short_c == branch_name {
            continue;
        }
        let ancestor_ref = if remote {
            format!("refs/remotes/{remote_name}/{short_c}")
        } else {
            format!("refs/heads/{short_c}")
        };
        if fpc.is_trivial_ancestor(repo_path, tip, &ancestor_ref) {
            continue;
        }
        containers.push(short_c.to_string());
    }

    if containers.is_empty() {
        return String::new();
    }

    for preferred in PREFERRED_BASES {
        if let Some(found) = containers.iter().find(|c| c.as_str() == *preferred) {
            return found.clone();
        }
    }

    for c in &containers {
        let lower = c.to_lowercase();
        if lower.starts_with("release/")
            || lower.starts_with("hotfix/")
            || lower.starts_with("support/")
            || lower.starts_with("maintenance/")
        {
            return c.clone();
        }
    }

    containers[0].clone()
}

/// Populates the `author` field for each branch in parallel.
pub fn enrich_authors(
    repo_path: Option<&Path>,
    branches: &mut [Branch],
    remote_name: &str,
    is_bare_clone: bool,
) {
    if branches.is_empty() {
        return;
    }
    let workers = worker_count().min(branches.len());
    let chunk_size = branches.len().div_ceil(workers);
    thread::scope(|s| {
        for chunk in branches.chunks_mut(chunk_size) {
            s.spawn(move || {
                for b in chunk {
                    if CANCELLED.load(Ordering::SeqCst) {
                        break;
                    }
                    b.author = first_branch_author(repo_path, b, remote_name, is_bare_clone);
                }
            });
        }
    });
}

fn first_branch_author(
    repo_path: Option<&Path>,
    b: &Branch,
    remote_name: &str,
    is_bare_clone: bool,
) -> String {
    if b.sha.is_empty() {
        return String::new();
    }
    let base_ref = if b.merged_into.is_empty() {
        "HEAD".to_string()
    } else {
        resolve_container_ref(repo_path, &b.merged_into, remote_name, is_bare_clone)
    };

    if let Ok(merge_base) = run_git(repo_path, &["merge-base", &b.sha, &base_ref])
        && !merge_base.is_empty()
        && merge_base != b.sha
    {
        let range = format!("{merge_base}..{}", b.sha);
        if let Ok(out) = run_git(
            repo_path,
            &[
                "log",
                "--ancestry-path",
                "--reverse",
                "--format=%an",
                &range,
                "--",
            ],
        ) && !out.is_empty()
        {
            return out.lines().next().unwrap_or("").to_string();
        }
    }

    run_git(repo_path, &["log", "-1", "--format=%an", &b.sha, "--"]).unwrap_or_default()
}

/// Returns a human-readable relative time string (e.g. "3 months ago").
pub fn relative_time(t: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let secs = (now - t).num_seconds();
    if secs < 60 {
        "just now".to_string()
    } else if secs < 3600 {
        format!("{} ago", plural(secs / 60, "minute"))
    } else if secs < 86_400 {
        format!("{} ago", plural(secs / 3600, "hour"))
    } else if secs < 30 * 86_400 {
        format!("{} ago", plural(secs / 86_400, "day"))
    } else if secs < 365 * 86_400 {
        format!("{} ago", plural(secs / (30 * 86_400), "month"))
    } else {
        format!("{} ago", plural(secs / (365 * 86_400), "year"))
    }
}

fn plural(n: i64, unit: &str) -> String {
    if n == 1 {
        format!("1 {unit}")
    } else {
        format!("{n} {unit}s")
    }
}

fn sort_branches(branches: &mut [Branch], by: SortField) {
    branches.sort_by(|a, b| match by {
        SortField::Name => a.name.cmp(&b.name),
        SortField::Age => b
            .age_days
            .cmp(&a.age_days)
            .then_with(|| a.last_commit.cmp(&b.last_commit))
            .then_with(|| a.name.cmp(&b.name)),
    });
}

/// Returns only branches older than or equal to `older_than_days`.
pub fn filter_by_age(branches: Vec<Branch>, older_than_days: i64) -> Vec<Branch> {
    if older_than_days <= 0 {
        return branches;
    }
    branches
        .into_iter()
        .filter(|b| b.age_days >= older_than_days)
        .collect()
}

/// Removes branches whose `merged_into` matches any of the given regex patterns.
pub fn filter_by_exclude_merged_into(
    branches: Vec<Branch>,
    patterns: &[String],
) -> Result<Vec<Branch>> {
    if patterns.is_empty() {
        return Ok(branches);
    }

    let mut compiled = Vec::with_capacity(patterns.len());
    for p in patterns {
        Regex::new(p).map_err(|e| {
            Error::Usage(format!("invalid --exclude-merged-into pattern {p:?}: {e}"))
        })?;
        let anchored = Regex::new(&format!("^(?:{p})$")).map_err(|e| {
            Error::Usage(format!("invalid --exclude-merged-into pattern {p:?}: {e}"))
        })?;
        compiled.push(anchored);
    }

    Ok(branches
        .into_iter()
        .filter(|b| !compiled.iter().any(|re| re.is_match(&b.merged_into)))
        .collect())
}

/// Removes protected branch names (supporting glob patterns like `release/*`).
pub fn filter_protected(branches: Vec<Branch>, protected: &[String]) -> Vec<Branch> {
    let trimmed: Vec<&str> = protected
        .iter()
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .collect();

    branches
        .into_iter()
        .filter(|b| !trimmed.iter().any(|p| glob_match(p, &b.name)))
        .collect()
}

/// Returns the 0-based tier index of the first tier matching `name`, or None.
pub fn match_tier(name: &str, tiers: &[Vec<String>]) -> Option<usize> {
    for (i, patterns) in tiers.iter().enumerate() {
        for p in patterns {
            if glob_match(p, name) {
                return Some(i);
            }
        }
    }
    None
}

/// Reports whether `name` matches glob pattern `p`.
/// `prefix/*` matches `prefix/` and any nested sub-path beneath it.
pub fn glob_match(p: &str, name: &str) -> bool {
    if let Some(prefix) = p.strip_suffix("/*") {
        return name.starts_with(&format!("{prefix}/"));
    }
    match_glob(p, name)
}

/// Iterative O(n*m) UTF-8 glob matcher supporting `*` (non-`/`) and `?` (single non-`/`).
pub fn match_glob(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let n: Vec<char> = name.chars().collect();

    let (mut pi, mut ni) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ni: usize = 0;

    while ni < n.len() {
        if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            star_ni = ni;
            pi += 1;
        } else if pi < p.len() && ((p[pi] == '?' && n[ni] != '/') || p[pi] == n[ni]) {
            pi += 1;
            ni += 1;
        } else if let Some(sp) = star_pi {
            if n[star_ni] == '/' {
                return false;
            }
            star_ni += 1;
            ni = star_ni;
            pi = sp + 1;
        } else {
            return false;
        }
    }

    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }

    pi == p.len()
}

/// Enforces a branch protection hierarchy.
pub fn filter_by_tier_hierarchy(branches: Vec<Branch>, tiers: &[Vec<String>]) -> Vec<Branch> {
    if tiers.is_empty() {
        return branches;
    }
    branches
        .into_iter()
        .filter(|b| match match_tier(&b.name, tiers) {
            None => match_tier(&b.merged_into, tiers).is_some(),
            Some(0) => false,
            Some(tier) => match match_tier(&b.merged_into, tiers) {
                Some(container_tier) => container_tier < tier,
                None => false,
            },
        })
        .collect()
}

/// Verifies that `b` is still merged before deletion.
/// Updates `b.is_squash_merged` to `true` when verified via squash-merge detection.
pub fn verify_merged(
    repo_path: Option<&Path>,
    b: &mut Branch,
    remote_name: &str,
    is_bare_clone: bool,
    detect_squash: bool,
    fpc: &FirstParentCache,
) -> Result<()> {
    if !b.merged_into.is_empty() {
        let target = b.merged_into.clone();
        assert_merged_into(
            repo_path,
            b,
            &target,
            remote_name,
            is_bare_clone,
            detect_squash,
        )
    } else {
        assert_merged_anywhere_with_cache(
            repo_path,
            b,
            remote_name,
            is_bare_clone,
            detect_squash,
            fpc,
        )
    }
}

/// Deletes a local branch. Uses `-d` (safe delete) for regular merged branches,
/// and `-D` only for branches verified as squash-merged.
pub fn delete_local_branch(repo_path: Option<&Path>, b: &Branch) -> Result<()> {
    let flag = if b.is_squash_merged { "-D" } else { "-d" };
    run_git(repo_path, &["branch", flag, "--", &b.name]).map(|_| ())
}

/// Deletes all named remote branches in a single `git push <remote> --delete` call.
pub fn batch_delete_remote_branches(
    repo_path: Option<&Path>,
    remote_name: &str,
    names: &[String],
) -> Result<()> {
    if names.is_empty() {
        return Ok(());
    }
    let mut args = vec!["push", remote_name, "--delete", "--"];
    for n in names {
        args.push(n.as_str());
    }
    run_git(repo_path, &args).map(|_| ())
}

fn assert_merged_into(
    repo_path: Option<&Path>,
    b: &mut Branch,
    target: &str,
    remote_name: &str,
    is_bare_clone: bool,
    detect_squash: bool,
) -> Result<()> {
    let ref_name = full_ref_name(&b.name, b.is_remote, is_bare_clone, remote_name);
    let target_ref = resolve_container_ref(repo_path, target, remote_name, is_bare_clone);

    if run_git(
        repo_path,
        &["merge-base", "--is-ancestor", "--", &ref_name, &target_ref],
    )
    .is_ok()
    {
        return Ok(());
    }

    if (b.is_squash_merged || detect_squash)
        && let Ok(tip) = run_git(repo_path, &["rev-parse", "--verify", &ref_name])
        && is_squash_merged_into(repo_path, &tip, &target_ref)
    {
        b.is_squash_merged = true;
        return Ok(());
    }

    Err(Error::Git(format!(
        "branch {:?} is not fully merged into {} — refusing to delete",
        b.name, target
    )))
}

fn assert_merged_anywhere_with_cache(
    repo_path: Option<&Path>,
    b: &mut Branch,
    remote_name: &str,
    is_bare_clone: bool,
    detect_squash: bool,
    fpc: &FirstParentCache,
) -> Result<()> {
    let ref_name = full_ref_name(&b.name, b.is_remote, is_bare_clone, remote_name);
    let tip = run_git(repo_path, &["rev-parse", "--verify", &ref_name])
        .map_err(|e| Error::Git(format!("could not resolve {:?}: {e}", b.name)))?;

    if !find_container(repo_path, &b.name, &tip, false, remote_name, fpc).is_empty() {
        return Ok(());
    }
    if !is_bare_clone
        && !find_container(repo_path, &b.name, &tip, true, remote_name, fpc).is_empty()
    {
        return Ok(());
    }

    if b.is_squash_merged || detect_squash {
        let fmt = "--format=%(refname:short)%09%(objectname)%09%(committerdate:unix)";
        let remote_prefix = format!("{remote_name}/");
        let mut all_refs = Vec::new();
        if let Ok(local_out) = run_git(repo_path, &["for-each-ref", fmt, "refs/heads"]) {
            all_refs.extend(parse_for_each_ref(&local_out, false, &remote_prefix));
        }
        if !is_bare_clone {
            let remote_ns = format!("refs/remotes/{remote_name}");
            if let Ok(remote_out) = run_git(repo_path, &["for-each-ref", fmt, &remote_ns]) {
                all_refs.extend(parse_for_each_ref(&remote_out, true, &remote_prefix));
            }
        }
        for (t_name, t_ref) in select_squash_targets(&all_refs, remote_name, is_bare_clone) {
            if t_name != b.name && is_squash_merged_into(repo_path, &tip, &t_ref) {
                b.is_squash_merged = true;
                return Ok(());
            }
        }
    }

    Err(Error::Git(format!(
        "branch {:?} is no longer merged into any other branch — refusing to delete",
        b.name
    )))
}

fn split_lines(s: &str) -> impl Iterator<Item = &str> {
    s.lines().filter(|line| !line.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn make_branch(name: &str, merged_into: &str) -> Branch {
        Branch {
            name: name.to_string(),
            merged_into: merged_into.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn test_glob_match() {
        let cases = [
            ("main", "main", true),
            ("main", "master", false),
            ("release/*", "release/1.0", true),
            ("release/*", "release/1.0/patch", true),
            ("release/*", "release", false),
            ("release/*", "releases/1.0", false),
            ("hotfix/*", "hotfix", false),
            ("hotfix/*", "hotfix/critical", true),
            ("hotfix/*", "feature/x", false),
            ("feature/*", "feature/foo", true),
            ("feat*", "feature", true),
            ("feat*", "feat", true),
            ("feat*", "fe", false),
            ("v1.?", "v1.0", true),
            ("v1.?", "v1.12", false),
            ("v1.?", "v1./", false),
            ("v1.?", "v1.é", true), // multi-byte UTF-8 single char
            ("main", "main2", false),
            ("main2", "main", false),
        ];
        for (pattern, name, want) in cases {
            assert_eq!(
                glob_match(pattern, name),
                want,
                "glob_match({pattern:?}, {name:?})"
            );
        }
    }

    #[test]
    fn test_match_glob_no_catastrophic_backtracking() {
        // Previously exponential with recursive matcher; iterative finishes instantly.
        let pattern = "*a*a*a*a*a*a*a*a*a*a*a*a*b";
        let name = "aaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        assert!(!match_glob(pattern, name));
    }

    #[test]
    fn test_match_glob() {
        let cases = [
            ("main", "main", true),
            ("main", "master", false),
            ("feat*", "feature", true),
            ("feat*", "feat", true),
            ("feat*", "fe", false),
            ("*", "feature/foo", false),
            ("feature/*", "feature/foo", true),
            ("feature/*", "feature/foo/bar", false),
            ("feature/?", "feature/é", true),
        ];
        for (pattern, name, want) in cases {
            assert_eq!(
                match_glob(pattern, name),
                want,
                "match_glob({pattern:?}, {name:?})"
            );
        }
    }

    #[test]
    fn test_match_tier() {
        let tiers = vec![
            vec!["main".into(), "master".into()],
            vec!["release/*".into()],
            vec!["hotfix/*".into(), "support/*".into()],
        ];
        assert_eq!(match_tier("main", &tiers), Some(0));
        assert_eq!(match_tier("master", &tiers), Some(0));
        assert_eq!(match_tier("release/1.0", &tiers), Some(1));
        assert_eq!(match_tier("hotfix/urgent", &tiers), Some(2));
        assert_eq!(match_tier("support/legacy", &tiers), Some(2));
        assert_eq!(match_tier("feature/foo", &tiers), None);
        assert_eq!(match_tier("develop", &tiers), None);
    }

    #[test]
    fn test_filter_by_tier_hierarchy() {
        let tiers = vec![
            vec!["main".into(), "master".into()],
            vec!["release/*".into()],
            vec!["hotfix/*".into()],
        ];

        assert_eq!(
            filter_by_tier_hierarchy(vec![make_branch("feature/x", "main")], &[]).len(),
            1
        );

        let cases = [
            (make_branch("main", "master"), false),
            (make_branch("master", "main"), false),
            (make_branch("release/1.0", "main"), true),
            (make_branch("release/1.0", "release/2.0"), false),
            (make_branch("release/1.0", "feature/x"), false),
            (make_branch("hotfix/urgent", "main"), true),
            (make_branch("hotfix/urgent", "release/1.0"), true),
            (make_branch("hotfix/urgent", "hotfix/other"), false),
            (make_branch("feature/foo", "main"), true),
            (make_branch("feature/foo", "release/1.0"), true),
            (make_branch("feature/foo", "feature/bar"), false),
            (make_branch("feature/foo", "(any)"), false),
        ];

        for (branch, want_kept) in cases {
            let name = branch.name.clone();
            let merged = branch.merged_into.clone();
            let kept = filter_by_tier_hierarchy(vec![branch], &tiers).len() == 1;
            assert_eq!(kept, want_kept, "{name} -> {merged}");
        }
    }

    #[test]
    fn test_filter_protected() {
        let branches = vec![
            make_branch("main", ""),
            make_branch("master", ""),
            make_branch("develop", ""),
            make_branch("feature/foo", "main"),
            make_branch("hotfix/x", "main"),
        ];
        let protected = vec!["main".into(), "master".into(), "develop".into()];
        let got = filter_protected(branches, &protected);
        assert_eq!(got.len(), 2);

        let trimmed = filter_protected(
            vec![make_branch("main", ""), make_branch("feature/x", "")],
            &[" main ".into()],
        );
        assert_eq!(trimmed.len(), 1);
        assert_eq!(trimmed[0].name, "feature/x");

        let globbed = filter_protected(
            vec![
                make_branch("main", ""),
                make_branch("release/1.0", ""),
                make_branch("release/2.0", ""),
                make_branch("feature/foo", ""),
                make_branch("hotfix/urgent", ""),
            ],
            &["main".into(), "release/*".into()],
        );
        assert_eq!(globbed.len(), 2);
    }

    #[test]
    fn test_filter_by_age() {
        let branches = vec![
            Branch {
                name: "old".into(),
                age_days: 100,
                ..Default::default()
            },
            Branch {
                name: "recent".into(),
                age_days: 5,
                ..Default::default()
            },
            Branch {
                name: "borderline".into(),
                age_days: 30,
                ..Default::default()
            },
        ];

        assert_eq!(filter_by_age(branches.clone(), 30).len(), 2);
        assert_eq!(filter_by_age(branches.clone(), 0).len(), 3);
        assert_eq!(filter_by_age(branches, -1).len(), 3);
    }

    #[test]
    fn test_filter_by_exclude_merged_into() {
        let branches = vec![
            make_branch("feature/a", "main"),
            make_branch("feature/b", "release/1.0"),
            make_branch("hotfix/x", "release/2.0"),
            make_branch("task/y", "feature/z"),
        ];

        let got = filter_by_exclude_merged_into(branches.clone(), &["release/.*".into()]).unwrap();
        assert_eq!(got.len(), 2);

        assert!(filter_by_exclude_merged_into(branches.clone(), &["[invalid".into()]).is_err());

        let anchored = filter_by_exclude_merged_into(
            vec![
                make_branch("feature/a", "main"),
                make_branch("feature/b", "domain"),
                make_branch("feature/c", "mainline"),
            ],
            &["main".into()],
        )
        .unwrap();
        assert_eq!(anchored.len(), 2);

        let err = filter_by_exclude_merged_into(branches, &["a)|(b".into()])
            .unwrap_err()
            .to_string();
        assert!(err.contains("invalid --exclude-merged-into pattern"));
    }

    #[test]
    fn test_relative_time() {
        let now = Utc::now();
        assert_eq!(relative_time(now - Duration::seconds(30), now), "just now");
        assert_eq!(
            relative_time(now - Duration::minutes(2), now),
            "2 minutes ago"
        );
        assert_eq!(
            relative_time(now - Duration::minutes(1), now),
            "1 minute ago"
        );
        assert_eq!(relative_time(now - Duration::hours(3), now), "3 hours ago");
        assert_eq!(relative_time(now - Duration::hours(1), now), "1 hour ago");
        assert_eq!(relative_time(now - Duration::days(10), now), "10 days ago");
        assert_eq!(relative_time(now - Duration::days(1), now), "1 day ago");
        assert_eq!(relative_time(now - Duration::days(45), now), "1 month ago");
        assert_eq!(relative_time(now - Duration::days(400), now), "1 year ago");
    }

    #[test]
    fn test_full_ref_name() {
        assert_eq!(
            full_ref_name("feature/a", false, false, "origin"),
            "refs/heads/feature/a"
        );
        assert_eq!(
            full_ref_name("feature/a", true, false, "origin"),
            "refs/remotes/origin/feature/a"
        );
        assert_eq!(
            full_ref_name("feature/a", true, false, "upstream"),
            "refs/remotes/upstream/feature/a"
        );
        // Bare clone always uses refs/heads even when is_remote is true
        assert_eq!(
            full_ref_name("feature/a", true, true, "origin"),
            "refs/heads/feature/a"
        );
    }

    #[test]
    fn test_split_lines_crlf() {
        let lines: Vec<&str> = split_lines("alpha\r\nbeta\r\n\r\ngamma\n").collect();
        assert_eq!(lines, vec!["alpha", "beta", "gamma"]);
    }

    #[test]
    fn test_sort_branches_age_tie_break() {
        let now = Utc::now();
        let mut branches = vec![
            Branch {
                name: "b-newer".into(),
                age_days: 0,
                last_commit: Some(now - Duration::hours(1)),
                ..Default::default()
            },
            Branch {
                name: "a-older".into(),
                age_days: 0,
                last_commit: Some(now - Duration::hours(5)),
                ..Default::default()
            },
            Branch {
                name: "a-same-ts".into(),
                age_days: 0,
                last_commit: Some(now - Duration::hours(1)),
                ..Default::default()
            },
        ];
        sort_branches(&mut branches, SortField::Age);
        let names: Vec<&str> = branches.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(names, vec!["a-older", "a-same-ts", "b-newer"]);
    }
}
