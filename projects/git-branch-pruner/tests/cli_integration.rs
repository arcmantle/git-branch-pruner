use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

use tempfile::TempDir;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_git-branch-pruner"))
}

fn git(dir: &Path, args: &[&str]) -> String {
    let mut cmd = Command::new("git");
    let is_bare = !dir.join(".git").exists()
        && dir.join("HEAD").is_file()
        && dir.join("objects").is_dir()
        && dir.join("config").is_file();
    if is_bare {
        cmd.arg("--git-dir").arg(dir);
    } else {
        cmd.current_dir(dir);
    }
    let output = cmd
        .args(args)
        .env("GIT_AUTHOR_NAME", "Test User")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test User")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .output()
        .expect("failed to execute git");
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// Creates a temporary git repository with:
/// - `main` (default branch, checked out)
/// - `feature/merged` (merged into `main` via `--no-ff`)
/// - `feature/unmerged` (unmerged commit)
fn setup_repo() -> TempDir {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();

    git(dir, &["init", "-b", "main"]);
    fs::write(dir.join("README.md"), "init\n").unwrap();
    git(dir, &["add", "README.md"]);
    git(dir, &["commit", "-m", "initial commit"]);

    git(dir, &["checkout", "-b", "feature/merged"]);
    fs::write(dir.join("merged.txt"), "hello\n").unwrap();
    git(dir, &["add", "merged.txt"]);
    git(dir, &["commit", "-m", "add merged file"]);
    git(dir, &["checkout", "main"]);
    git(
        dir,
        &[
            "merge",
            "--no-ff",
            "feature/merged",
            "-m",
            "merge feature/merged",
        ],
    );

    git(dir, &["checkout", "-b", "feature/unmerged"]);
    fs::write(dir.join("wip.txt"), "wip\n").unwrap();
    git(dir, &["add", "wip.txt"]);
    git(dir, &["commit", "-m", "wip commit"]);
    git(dir, &["checkout", "main"]);

    tmp
}

#[test]
fn test_list_json_and_csv_and_authors() {
    let tmp = setup_repo();
    let dir = tmp.path();

    let out = bin()
        .args([
            "-C",
            dir.to_str().unwrap(),
            "list",
            "--format",
            "json",
            "--authors",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let parsed: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let branches = parsed["branches"].as_array().unwrap();
    assert_eq!(branches.len(), 1);
    assert_eq!(branches[0]["name"], "feature/merged");
    assert_eq!(branches[0]["type"], "local");
    assert_eq!(branches[0]["merged_into"], "main");
    assert_eq!(branches[0]["author"], "Test User");

    let csv_path = dir.join("out.csv");
    let out_csv = bin()
        .args([
            "-C",
            dir.to_str().unwrap(),
            "list",
            "--output",
            csv_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(out_csv.status.success());
    let csv_text = fs::read_to_string(&csv_path).unwrap();
    assert!(
        csv_text.contains("name,type,merged_into,age_days,relative_age,last_commit,sha,author")
    );
    assert!(csv_text.contains("feature/merged,local,main,"));
}

#[test]
fn test_prune_dry_run_and_delete() {
    let tmp = setup_repo();
    let dir = tmp.path();

    let dry = bin()
        .args(["-C", dir.to_str().unwrap(), "prune", "--dry-run"])
        .output()
        .unwrap();
    assert!(dry.status.success());
    let dry_stdout = String::from_utf8_lossy(&dry.stdout);
    assert!(dry_stdout.contains("feature/merged"));
    assert!(dry_stdout.contains("Dry run — no branches were deleted."));

    let del = bin()
        .args(["-C", dir.to_str().unwrap(), "prune", "--no-confirm"])
        .output()
        .unwrap();
    assert!(
        del.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&del.stderr)
    );
    let del_stdout = String::from_utf8_lossy(&del.stdout);
    assert!(del_stdout.contains("Deleted feature/merged (local)"));
    assert!(del_stdout.contains("1/1 branch(es) deleted."));

    let remaining = git(dir, &["branch", "--format=%(refname:short)"]);
    assert!(!remaining.contains("feature/merged"));
    assert!(remaining.contains("feature/unmerged"));
    assert!(remaining.contains("main"));
}

#[test]
fn test_list_to_csv_and_prune_from_input() {
    let tmp = setup_repo();
    let dir = tmp.path();

    let csv_path = dir.join("branches.csv");
    let list_out = bin()
        .args([
            "-C",
            dir.to_str().unwrap(),
            "list",
            "--output",
            csv_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(list_out.status.success());

    let prune_out = bin()
        .args([
            "-C",
            dir.to_str().unwrap(),
            "prune",
            "--input",
            csv_path.to_str().unwrap(),
            "--no-confirm",
        ])
        .output()
        .unwrap();
    assert!(
        prune_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&prune_out.stderr)
    );
    assert!(String::from_utf8_lossy(&prune_out.stdout).contains("1/1 branch(es) deleted."));
}

#[test]
fn test_protected_override_warning() {
    let tmp = setup_repo();
    let dir = tmp.path();

    let out = bin()
        .args([
            "-C",
            dir.to_str().unwrap(),
            "--protected",
            "staging",
            "list",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("Warning: --protected replaces the default list"));
}

#[test]
fn test_branch_name_matching_directory_path() {
    let tmp = setup_repo();
    let dir = tmp.path();

    // Create a directory named `docs` AND a merged branch also named `docs`
    fs::create_dir_all(dir.join("docs")).unwrap();
    fs::write(dir.join("docs/guide.md"), "guide\n").unwrap();
    git(dir, &["add", "docs"]);
    git(dir, &["commit", "-m", "add docs dir"]);

    git(dir, &["checkout", "-b", "docs"]);
    fs::write(dir.join("docs/more.md"), "more\n").unwrap();
    git(dir, &["add", "docs/more.md"]);
    git(dir, &["commit", "-m", "add more docs"]);
    git(dir, &["checkout", "main"]);
    git(
        dir,
        &["merge", "--no-ff", "docs", "-m", "merge docs branch"],
    );

    let out = bin()
        .args([
            "-C",
            dir.to_str().unwrap(),
            "list",
            "--format",
            "json",
            "--authors",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    let parsed: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let names: Vec<&str> = parsed["branches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"docs"));
}

#[test]
fn test_checked_out_branch_skipped_and_non_tty_refused() {
    let tmp = setup_repo();
    let dir = tmp.path();

    // Without --no-confirm and with non-TTY stdin, prune must refuse
    let refused = bin()
        .args(["-C", dir.to_str().unwrap(), "prune"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("stdin is not a terminal"),
        "stderr: {}",
        String::from_utf8_lossy(&refused.stderr)
    );

    // Check out the merged branch — prune should skip it and report 0 deletable
    git(dir, &["checkout", "feature/merged"]);
    let skipped = bin()
        .args(["-C", dir.to_str().unwrap(), "prune", "--dry-run"])
        .output()
        .unwrap();
    assert!(skipped.status.success());
    assert!(
        String::from_utf8_lossy(&skipped.stderr)
            .contains("Skipping currently checked-out branch: feature/merged")
    );
    assert!(String::from_utf8_lossy(&skipped.stdout).contains("No merged branches found"));
}

#[test]
fn test_tiers_and_exclude_merged_into_end_to_end() {
    let tmp = setup_repo();
    let dir = tmp.path();

    // Create release/1.0 and merge hotfix/a into release/1.0
    git(dir, &["checkout", "-b", "release/1.0"]);
    fs::write(dir.join("rel.txt"), "1.0\n").unwrap();
    git(dir, &["add", "rel.txt"]);
    git(dir, &["commit", "-m", "release 1.0"]);

    git(dir, &["checkout", "-b", "hotfix/a"]);
    fs::write(dir.join("hf.txt"), "fix\n").unwrap();
    git(dir, &["add", "hf.txt"]);
    git(dir, &["commit", "-m", "hotfix a"]);
    git(dir, &["checkout", "release/1.0"]);
    git(
        dir,
        &["merge", "--no-ff", "hotfix/a", "-m", "merge hotfix/a"],
    );
    git(dir, &["checkout", "main"]);

    // --exclude-merged-into "release/.*" should exclude hotfix/a but keep feature/merged
    let out = bin()
        .args([
            "-C",
            dir.to_str().unwrap(),
            "--exclude-merged-into",
            "release/.*",
            "list",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    let parsed: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let names: Vec<&str> = parsed["branches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"feature/merged"));
    assert!(!names.contains(&"hotfix/a"));

    // --tiers "main <- release/* <- hotfix/*" keeps both feature/merged (into main) and hotfix/a (into release/1.0)
    let out_tiers = bin()
        .args([
            "-C",
            dir.to_str().unwrap(),
            "--tiers",
            "main <- release/* <- hotfix/*",
            "list",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert!(out_tiers.status.success());
    let parsed_tiers: serde_json::Value = serde_json::from_slice(&out_tiers.stdout).unwrap();
    let tier_names: Vec<&str> = parsed_tiers["branches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["name"].as_str().unwrap())
        .collect();
    assert!(tier_names.contains(&"feature/merged"));
    assert!(tier_names.contains(&"hotfix/a"));
}

#[test]
fn test_detect_squash_merge_list_and_prune() {
    let tmp = setup_repo();
    let dir = tmp.path();

    // Create a branch and squash-merge it into main
    git(dir, &["checkout", "-b", "feature/squashed"]);
    fs::write(dir.join("sq1.txt"), "one\n").unwrap();
    git(dir, &["add", "sq1.txt"]);
    git(dir, &["commit", "-m", "sq commit 1"]);
    fs::write(dir.join("sq2.txt"), "two\n").unwrap();
    git(dir, &["add", "sq2.txt"]);
    git(dir, &["commit", "-m", "sq commit 2"]);

    git(dir, &["checkout", "main"]);
    git(dir, &["merge", "--squash", "feature/squashed"]);
    git(dir, &["commit", "-m", "squash merge feature/squashed"]);

    // Without --detect-squash: feature/squashed is NOT listed
    let without = bin()
        .args(["-C", dir.to_str().unwrap(), "list", "--format", "json"])
        .output()
        .unwrap();
    assert!(without.status.success());
    let without_json: serde_json::Value = serde_json::from_slice(&without.stdout).unwrap();
    let names_without: Vec<&str> = without_json["branches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["name"].as_str().unwrap())
        .collect();
    assert!(!names_without.contains(&"feature/squashed"));

    // With --detect-squash: feature/squashed IS listed
    let with_sq = bin()
        .args([
            "-C",
            dir.to_str().unwrap(),
            "list",
            "--detect-squash",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert!(with_sq.status.success());
    let with_json: serde_json::Value = serde_json::from_slice(&with_sq.stdout).unwrap();
    let names_with: Vec<&str> = with_json["branches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["name"].as_str().unwrap())
        .collect();
    assert!(names_with.contains(&"feature/squashed"));

    // Prune with --detect-squash deletes feature/squashed and feature/merged
    let pruned = bin()
        .args([
            "-C",
            dir.to_str().unwrap(),
            "prune",
            "--detect-squash",
            "--no-confirm",
        ])
        .output()
        .unwrap();
    assert!(
        pruned.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&pruned.stderr)
    );
    let remaining = git(dir, &["branch", "--format=%(refname:short)"]);
    assert!(!remaining.contains("feature/squashed"));
    assert!(!remaining.contains("feature/merged"));
    assert!(remaining.contains("feature/unmerged"));
}

#[test]
fn test_remote_branches_custom_remote_fetch_and_bare_clone_prune() {
    let bare_tmp = TempDir::new().unwrap();
    let bare_dir = bare_tmp.path();
    git(bare_dir, &["init", "--bare", "-b", "main"]);

    let work_tmp = setup_repo();
    let work_dir = work_tmp.path();

    // Push all branches to bare repo via custom remote name `upstream`
    git(
        work_dir,
        &["remote", "add", "upstream", bare_dir.to_str().unwrap()],
    );
    git(
        work_dir,
        &[
            "push",
            "upstream",
            "main",
            "feature/merged",
            "feature/unmerged",
        ],
    );

    // List remote branches using --remote-name upstream --fetch
    let list_out = bin()
        .args([
            "-C",
            work_dir.to_str().unwrap(),
            "--remote-name",
            "upstream",
            "--fetch",
            "list",
            "--remote",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert!(
        list_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&list_out.stderr)
    );
    let parsed: serde_json::Value = serde_json::from_slice(&list_out.stdout).unwrap();
    let branches = parsed["branches"].as_array().unwrap();
    assert!(
        branches
            .iter()
            .any(|b| b["name"] == "feature/merged" && b["type"] == "remote"),
        "expected remote feature/merged in {parsed}"
    );

    // Now test bare-clone URL mode (`file://`) for `prune --no-confirm`!
    // Use cross-platform file:// URL formatting (3 slashes + forward slashes on Windows).
    let file_url = to_file_url(bare_dir);
    let bare_prune = bin()
        .args([
            "--remote-name",
            "upstream",
            "prune",
            &file_url,
            "--no-confirm",
        ])
        .output()
        .unwrap();
    assert!(
        bare_prune.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&bare_prune.stdout),
        String::from_utf8_lossy(&bare_prune.stderr)
    );
    assert!(String::from_utf8_lossy(&bare_prune.stderr).contains("ignored in URL bare-clone mode"));
    assert!(
        String::from_utf8_lossy(&bare_prune.stdout).contains("Deleted feature/merged (remote)")
    );

    // Verify feature/merged was deleted on the bare remote while main & feature/unmerged remain
    let bare_branches = git(bare_dir, &["branch", "--format=%(refname:short)"]);
    assert!(!bare_branches.contains("feature/merged"));
    assert!(bare_branches.contains("feature/unmerged"));
    assert!(bare_branches.contains("main"));
}

fn to_file_url(path: &Path) -> String {
    let s = path.to_string_lossy().replace('\\', "/");
    if s.starts_with('/') {
        format!("file://{s}")
    } else {
        format!("file:///{s}")
    }
}

#[test]
fn test_completions_outside_git_repo() {
    let tmp = TempDir::new().unwrap();
    let out = bin()
        .current_dir(tmp.path())
        .args(["completions", "zsh"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let script = String::from_utf8_lossy(&out.stdout);
    assert!(script.contains("#compdef git-branch-pruner"));
}

#[test]
fn test_prune_input_with_detect_squash_and_empty_commit_not_matched() {
    let tmp = setup_repo();
    let dir = tmp.path();

    // Create a squash-merged branch
    git(dir, &["checkout", "-b", "feature/sq-input"]);
    fs::write(dir.join("sq_in.txt"), "data\n").unwrap();
    git(dir, &["add", "sq_in.txt"]);
    git(dir, &["commit", "-m", "sq input commit"]);
    git(dir, &["checkout", "main"]);
    git(dir, &["merge", "--squash", "feature/sq-input"]);
    git(dir, &["commit", "-m", "squash merge feature/sq-input"]);

    // Create an unmerged empty-commit branch (must NOT be flagged by --detect-squash)
    git(dir, &["checkout", "-b", "feature/empty-wip"]);
    git(dir, &["commit", "--allow-empty", "-m", "wip empty commit"]);
    git(dir, &["checkout", "main"]);

    let csv_path = dir.join("sq.csv");
    let list_out = bin()
        .args([
            "-C",
            dir.to_str().unwrap(),
            "list",
            "--detect-squash",
            "--output",
            csv_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(list_out.status.success());
    let csv_text = fs::read_to_string(&csv_path).unwrap();
    assert!(csv_text.contains("feature/sq-input"));
    assert!(!csv_text.contains("feature/empty-wip"));

    // Prune from --input with --detect-squash must delete feature/sq-input using -D
    let prune_out = bin()
        .args([
            "-C",
            dir.to_str().unwrap(),
            "prune",
            "--input",
            csv_path.to_str().unwrap(),
            "--detect-squash",
            "--no-confirm",
        ])
        .output()
        .unwrap();
    assert!(
        prune_out.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&prune_out.stdout),
        String::from_utf8_lossy(&prune_out.stderr)
    );
    let remaining = git(dir, &["branch", "--format=%(refname:short)"]);
    assert!(!remaining.contains("feature/sq-input"));
    assert!(remaining.contains("feature/empty-wip"));
}

#[test]
fn test_negative_older_than_and_missing_repo_path() {
    let tmp = setup_repo();
    let dir = tmp.path();

    let neg = bin()
        .args(["-C", dir.to_str().unwrap(), "list", "--older-than", "-5"])
        .output()
        .unwrap();
    assert!(!neg.status.success());

    let missing = dir.join("does-not-exist-subdir");
    let out = bin()
        .args(["-C", missing.to_str().unwrap(), "list"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("does not exist"),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn test_empty_results_emit_valid_json_and_csv() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();

    git(dir, &["init", "-b", "main"]);
    fs::write(dir.join("README.md"), "init\n").unwrap();
    git(dir, &["add", "README.md"]);
    git(dir, &["commit", "-m", "initial commit"]);

    let list_json = bin()
        .args(["-C", dir.to_str().unwrap(), "list", "--format", "json"])
        .output()
        .unwrap();
    assert!(list_json.status.success());
    let parsed: serde_json::Value = serde_json::from_slice(&list_json.stdout).unwrap();
    assert_eq!(parsed["branches"].as_array().unwrap().len(), 0);

    let list_csv = bin()
        .args(["-C", dir.to_str().unwrap(), "list", "--format", "csv"])
        .output()
        .unwrap();
    assert!(list_csv.status.success());
    let csv_out = String::from_utf8_lossy(&list_csv.stdout);
    assert!(csv_out.contains("name,type,merged_into,age_days,relative_age,last_commit,sha,author"));

    let prune_json = bin()
        .args(["-C", dir.to_str().unwrap(), "prune", "--json"])
        .output()
        .unwrap();
    assert!(prune_json.status.success());
    let parsed_prune: serde_json::Value = serde_json::from_slice(&prune_json.stdout).unwrap();
    assert_eq!(parsed_prune["branches"].as_array().unwrap().len(), 0);
}

#[test]
fn test_bare_repo_works_with_safe_bare_repository_explicit() {
    let bare_tmp = TempDir::new().unwrap();
    let bare_dir = bare_tmp.path();
    git(bare_dir, &["init", "--bare", "-b", "main"]);

    let work_tmp = setup_repo();
    let work_dir = work_tmp.path();
    git(
        work_dir,
        &["remote", "add", "origin", bare_dir.to_str().unwrap()],
    );
    git(
        work_dir,
        &[
            "push",
            "origin",
            "main",
            "feature/merged",
            "feature/unmerged",
        ],
    );

    // URL bare-clone mode with safe.bareRepository=explicit
    let file_url = to_file_url(bare_dir);
    let url_list = bin()
        .args(["list", &file_url, "--format", "json"])
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "safe.bareRepository")
        .env("GIT_CONFIG_VALUE_0", "explicit")
        .output()
        .unwrap();
    assert!(
        url_list.status.success(),
        "URL mode failed under safe.bareRepository=explicit:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&url_list.stdout),
        String::from_utf8_lossy(&url_list.stderr)
    );
    let parsed_url: serde_json::Value = serde_json::from_slice(&url_list.stdout).unwrap();
    let url_branches = parsed_url["branches"].as_array().unwrap();
    assert!(
        url_branches.iter().any(|b| b["name"] == "feature/merged"),
        "expected feature/merged in {parsed_url}"
    );

    // Explicit -C <bare_dir> mode with safe.bareRepository=explicit
    let direct_list = bin()
        .args(["-C", bare_dir.to_str().unwrap(), "list", "--format", "json"])
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "safe.bareRepository")
        .env("GIT_CONFIG_VALUE_0", "explicit")
        .output()
        .unwrap();
    assert!(
        direct_list.status.success(),
        "-C bare repo failed under safe.bareRepository=explicit:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&direct_list.stdout),
        String::from_utf8_lossy(&direct_list.stderr)
    );
    let parsed_direct: serde_json::Value = serde_json::from_slice(&direct_list.stdout).unwrap();
    let direct_branches = parsed_direct["branches"].as_array().unwrap();
    assert!(
        direct_branches
            .iter()
            .any(|b| b["name"] == "feature/merged"),
        "expected feature/merged in {parsed_direct}"
    );
}
