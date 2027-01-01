use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};

use chrono::{NaiveDate, TimeZone, Utc};
use clap::Args;
use serde::Deserialize;

use crate::error::{Error, Result};
use crate::git::{self, Branch, FirstParentCache, SortField};
use crate::list::{self, JsonBranch};
use crate::ui;
use crate::{GlobalContext, resolve_branches};

#[derive(Args, Debug)]
pub struct PruneArgs {
    /// Optional remote repository URL (treeless bare clone)
    pub url: Option<String>,

    /// Only delete branches older than N days
    #[arg(long, value_parser = clap::value_parser!(i64).range(0..))]
    pub older_than: Option<i64>,

    /// Include remote branches
    #[arg(long)]
    pub remote: bool,

    /// Show what would be deleted without deleting
    #[arg(long)]
    pub dry_run: bool,

    /// Skip confirmation prompt (required when stdin is not a terminal)
    #[arg(long)]
    pub no_confirm: bool,

    /// Narrow to branches merged into this specific branch only
    #[arg(long)]
    pub target: Option<String>,

    /// Sort order: age (oldest first) or name
    #[arg(long, value_enum)]
    pub sort: Option<SortField>,

    /// Output candidate list as JSON without deleting anything
    #[arg(long)]
    pub json: bool,

    /// CSV or JSON file from 'list --output'; delete exactly these branches
    #[arg(long)]
    pub input: Option<PathBuf>,

    /// Also detect branches merged via squash-merge (slower; uses git commit-tree + cherry)
    #[arg(long)]
    pub detect_squash: bool,
}

pub fn run(args: &PruneArgs, ctx: &GlobalContext) -> Result<()> {
    if let Some(arg) = &args.url
        && !ctx.is_bare_clone
    {
        return Err(Error::Usage(format!(
            "prune does not accept positional arguments (got {arg:?}); use --target to specify a branch, or pass a URL to delete branches on a remote repository"
        )));
    }

    let sort_field = args.sort.unwrap_or(SortField::Age);

    let dry_run = args.dry_run || args.json;
    let older_than = args.older_than.unwrap_or(0);
    let target = args.target.as_deref().unwrap_or("");
    let include_remote = args.remote || ctx.is_bare_clone;
    let current_branch = git::current_branch(ctx.repo_path());

    let mut deletable = Vec::new();

    if let Some(input_path) = &args.input {
        let mut ignored = Vec::new();
        if args.older_than.is_some() {
            ignored.push("--older-than");
        }
        if args.target.is_some() {
            ignored.push("--target");
        }
        if args.remote {
            ignored.push("--remote");
        }
        if args.sort.is_some() {
            ignored.push("--sort");
        }
        if !ctx.exclude_merged_into.is_empty() {
            ignored.push("--exclude-merged-into");
        }
        if ctx.has_tiers {
            ignored.push("--tier/--tiers");
        }
        if !ignored.is_empty() {
            ui::eprintln_err(&format!(
                "{}\n",
                ui::yellow_err(&format!(
                    "⚠ {} ignored when --input is used",
                    ignored.join(", ")
                ))
            ));
        }

        let (mut loaded, meta) = load_branch_file(input_path)?;

        if let Some(file_url) = meta.get("remote_url")
            && !file_url.is_empty()
        {
            let current_url = git::remote_url(ctx.repo_path(), &ctx.remote_name);
            if !current_url.is_empty() && current_url != *file_url {
                ui::eprintln_err(&format!(
                    "{}\n",
                    ui::yellow_err(&format!(
                        "⚠ Input file was generated for {file_url} but current repo remote is {current_url}"
                    ))
                ));
            }
        }

        let before_protect = loaded.len();
        loaded = git::filter_protected(loaded, &ctx.protected_branches);
        let skipped = before_protect - loaded.len();
        if skipped > 0 {
            ui::eprintln_err(&format!(
                "{}\n",
                ui::yellow_err(&format!(
                    "⚠ Skipped {skipped} protected branch(es) from input file"
                ))
            ));
        }

        for b in loaded {
            if !b.is_remote && b.name == current_branch {
                ui::eprintln_err(&format!(
                    "{}\n",
                    ui::yellow_err(&format!(
                        "⚠ Skipping currently checked-out branch: {}",
                        b.name
                    ))
                ));
            } else {
                deletable.push(b);
            }
        }
    } else {
        let mut branches =
            resolve_branches(ctx, target, include_remote, args.detect_squash, sort_field)?;
        branches = git::filter_protected(branches, &ctx.protected_branches);
        branches = git::filter_by_age(branches, older_than);
        branches = git::filter_by_tier_hierarchy(branches, &ctx.tiers);
        branches = git::filter_by_exclude_merged_into(branches, &ctx.exclude_merged_into)?;

        for b in branches {
            if !b.is_remote && b.name == current_branch {
                ui::eprintln_err(&format!(
                    "{}\n",
                    ui::yellow_err(&format!(
                        "⚠ Skipping currently checked-out branch: {}",
                        b.name
                    ))
                ));
            } else {
                deletable.push(b);
            }
        }
    }

    if ctx.is_bare_clone {
        for b in &mut deletable {
            b.is_remote = true;
        }
    }

    if deletable.is_empty() {
        if args.json {
            let mut stdout = io::stdout().lock();
            list::write_json(&mut stdout, &[], None, ctx.is_bare_clone)?;
            return stdout
                .flush()
                .map_err(|e| Error::Io(format!("flushing stdout: {e}")));
        }
        let suffix = if args.input.is_none() {
            list::filter_suffix(
                target,
                older_than,
                include_remote,
                &ctx.exclude_merged_into,
                ctx.has_tiers,
            )
        } else {
            String::new()
        };
        ui::println_out(&format!("No merged branches found{suffix}."));
        return Ok(());
    }

    if args.json {
        let mut stdout = io::stdout().lock();
        list::write_json(&mut stdout, &deletable, None, ctx.is_bare_clone)?;
        return stdout
            .flush()
            .map_err(|e| Error::Io(format!("flushing stdout: {e}")));
    }

    if dry_run {
        ui::println_out(&format!(
            "{}\n",
            ui::yellow(&format!(
                "Dry run — the following {} branch(es) would be deleted:",
                deletable.len()
            ))
        ));
    } else {
        ui::println_out(&format!(
            "{}\n",
            ui::bold(&format!(
                "The following {} branch(es) will be deleted:",
                deletable.len()
            ))
        ));
    }
    print_branch_table(&deletable);
    ui::println_out("");

    if dry_run {
        ui::println_out(&ui::yellow("Dry run — no branches were deleted."));
        return Ok(());
    }

    if !args.no_confirm && !io::stdin().is_terminal() {
        return Err(Error::Safety(
            "stdin is not a terminal; use --dry-run to preview, or --no-confirm to bypass this check in scripts"
                .to_string(),
        ));
    }

    if !args.no_confirm {
        print!("Proceed with deletion? [y/N] ");
        let _ = io::stdout().flush();
        let mut input = String::new();
        let _ = io::stdin().read_line(&mut input);
        let ans = input.trim().to_ascii_lowercase();
        if ans != "y" && ans != "yes" {
            ui::println_out("Aborted.");
            return Ok(());
        }
    }

    let mut errs = Vec::new();
    let mut deleted = 0usize;
    let fpc = FirstParentCache::new();

    let mut local_branches = Vec::new();
    let mut remote_branches = Vec::new();

    for b in &mut deletable {
        match git::verify_merged(
            ctx.repo_path(),
            b,
            &ctx.remote_name,
            ctx.is_bare_clone,
            args.detect_squash,
            &fpc,
        ) {
            Err(Error::Interrupted) => return Err(Error::Interrupted),
            Err(err) => {
                let b_type = if b.is_remote { "remote" } else { "local" };
                errs.push(format!("{} ({b_type}): {err}", b.name));
                ui::eprintln_err(&ui::red_err(&format!(
                    "  ✗ Failed to verify {} ({b_type}): {err}",
                    b.name
                )));
            }
            Ok(()) if b.is_remote => remote_branches.push(b.clone()),
            Ok(()) => local_branches.push(b.clone()),
        }
    }

    for b in &local_branches {
        match git::delete_local_branch(ctx.repo_path(), b) {
            Err(Error::Interrupted) => return Err(Error::Interrupted),
            Err(err) => {
                errs.push(format!("{} (local): {err}", b.name));
                ui::eprintln_err(&ui::red_err(&format!(
                    "  ✗ Failed to delete {} (local): {err}",
                    b.name
                )));
            }
            Ok(()) => {
                ui::println_out(&ui::green(&format!("  ✓ Deleted {} (local)", b.name)));
                deleted += 1;
            }
        }
    }

    if !remote_branches.is_empty() {
        let names: Vec<String> = remote_branches.iter().map(|b| b.name.clone()).collect();
        match git::batch_delete_remote_branches(ctx.repo_path(), &ctx.remote_name, &names) {
            Err(Error::Interrupted) => return Err(Error::Interrupted),
            Err(_) => {
                for b in &remote_branches {
                    match git::batch_delete_remote_branches(
                        ctx.repo_path(),
                        &ctx.remote_name,
                        std::slice::from_ref(&b.name),
                    ) {
                        Err(Error::Interrupted) => return Err(Error::Interrupted),
                        Ok(()) => {
                            ui::println_out(&ui::green(&format!(
                                "  ✓ Deleted {} (remote)",
                                b.name
                            )));
                            deleted += 1;
                        }
                        Err(err2) => {
                            let err_msg = err2.to_string();
                            if err_msg.contains("remote ref does not exist")
                                || err_msg.contains("could not find remote ref")
                            {
                                ui::println_out(&ui::green(&format!(
                                    "  ✓ Deleted {} (remote)",
                                    b.name
                                )));
                                deleted += 1;
                            } else {
                                errs.push(format!("{} (remote): {err_msg}", b.name));
                                ui::eprintln_err(&ui::red_err(&format!(
                                    "  ✗ Failed to delete {} (remote): {err_msg}",
                                    b.name
                                )));
                            }
                        }
                    }
                }
            }
            Ok(()) => {
                for b in remote_branches {
                    ui::println_out(&ui::green(&format!("  ✓ Deleted {} (remote)", b.name)));
                    deleted += 1;
                }
            }
        }
    }

    ui::println_out(&format!(
        "\n{deleted}/{} branch(es) deleted.",
        deletable.len()
    ));
    if !errs.is_empty() {
        return Err(Error::PartialDelete { failed: errs.len() });
    }
    Ok(())
}

pub fn load_branch_file(path: &Path) -> Result<(Vec<Branch>, HashMap<String, String>)> {
    let f = File::open(path).map_err(|e| Error::Io(format!("opening input file: {e}")))?;
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    match ext.as_str() {
        "json" => load_branch_json(f),
        "csv" => load_branch_csv(f),
        _ => Err(Error::Usage(format!(
            "unsupported input file format for {:?}: must be .csv or .json",
            path.display()
        ))),
    }
}

fn strip_bom(s: &str) -> &str {
    s.strip_prefix('\u{feff}').unwrap_or(s)
}

pub fn load_branch_csv<R: Read>(r: R) -> Result<(Vec<Branch>, HashMap<String, String>)> {
    let mut meta = HashMap::new();
    let mut filtered = String::new();
    let reader = BufReader::new(r);

    for (idx, line_res) in reader.lines().enumerate() {
        let raw_line = line_res.map_err(|e| Error::Parse(format!("reading CSV: {e}")))?;
        let line = if idx == 0 {
            strip_bom(&raw_line)
        } else {
            raw_line.as_str()
        };
        if let Some(comment) = line.strip_prefix('#') {
            if let Some((k, v)) = comment.split_once(':') {
                meta.insert(k.trim().to_string(), v.trim().to_string());
            }
            continue;
        }
        filtered.push_str(line);
        filtered.push('\n');
    }

    let mut cr = csv::ReaderBuilder::new()
        .has_headers(true)
        .from_reader(filtered.as_bytes());

    let headers: Vec<String> = cr
        .headers()
        .map_err(|e| Error::Parse(format!("parsing CSV: {e}")))?
        .iter()
        .map(|s| s.to_string())
        .collect();

    if headers.is_empty() {
        return Ok((Vec::new(), meta));
    }

    let mut col_idx = HashMap::with_capacity(headers.len());
    for (i, h) in headers.iter().enumerate() {
        col_idx.insert(h.as_str(), i);
    }

    if !col_idx.contains_key("name") {
        return Err(Error::Parse(format!(
            "CSV header missing required \"name\" column (got: {})",
            headers.join(", ")
        )));
    }

    let col = |record: &csv::StringRecord, name: &str| -> String {
        col_idx
            .get(name)
            .and_then(|&i| record.get(i))
            .unwrap_or("")
            .to_string()
    };

    let mut branches = Vec::new();
    for rec_res in cr.records() {
        let row = rec_res.map_err(|e| Error::Parse(format!("parsing CSV: {e}")))?;
        let name = col(&row, "name");
        if name.is_empty() {
            continue;
        }
        if name.starts_with('-') {
            return Err(Error::Parse(format!(
                "invalid branch name {name:?} in CSV: branch names cannot start with '-'"
            )));
        }
        let merged_into = col(&row, "merged_into");
        if !merged_into.is_empty() && merged_into.starts_with('-') {
            return Err(Error::Parse(format!(
                "invalid merged_into value {merged_into:?} in CSV: must not start with '-'"
            )));
        }

        let age_days = col(&row, "age_days").parse::<i64>().unwrap_or(0);
        let last_commit = parse_date(&col(&row, "last_commit"));

        branches.push(Branch {
            name,
            is_remote: col(&row, "type") == "remote",
            merged_into,
            sha: col(&row, "sha"),
            age_days,
            relative_age: col(&row, "relative_age"),
            last_commit,
            author: col(&row, "author"),
            is_squash_merged: false,
        });
    }

    Ok((branches, meta))
}

#[derive(Deserialize)]
struct JsonWrapper {
    #[serde(default)]
    meta: HashMap<String, String>,
    branches: Vec<JsonBranch>,
}

pub fn load_branch_json<R: Read>(r: R) -> Result<(Vec<Branch>, HashMap<String, String>)> {
    let raw: serde_json::Value =
        serde_json::from_reader(r).map_err(|e| Error::Parse(format!("parsing JSON: {e}")))?;

    let (records, meta): (Vec<JsonBranch>, HashMap<String, String>) = if raw.is_object() {
        let wrapper: JsonWrapper =
            serde_json::from_value(raw).map_err(|e| Error::Parse(format!("parsing JSON: {e}")))?;
        (wrapper.branches, wrapper.meta)
    } else if raw.is_array() {
        let list: Vec<JsonBranch> =
            serde_json::from_value(raw).map_err(|e| Error::Parse(format!("parsing JSON: {e}")))?;
        (list, HashMap::new())
    } else {
        return Err(Error::Parse(
            "parsing JSON: expected an object with \"branches\" or a JSON array".to_string(),
        ));
    };

    let mut branches = Vec::new();
    for jb in records {
        if jb.name.is_empty() {
            continue;
        }
        if jb.name.starts_with('-') {
            return Err(Error::Parse(format!(
                "invalid branch name {:?} in JSON: branch names cannot start with '-'",
                jb.name
            )));
        }
        if !jb.merged_into.is_empty() && jb.merged_into.starts_with('-') {
            return Err(Error::Parse(format!(
                "invalid merged_into value {:?} in JSON: must not start with '-'",
                jb.merged_into
            )));
        }

        branches.push(Branch {
            name: jb.name,
            is_remote: jb.branch_type == "remote",
            merged_into: jb.merged_into,
            sha: jb.sha,
            age_days: jb.age_days,
            relative_age: jb.relative_age,
            last_commit: parse_date(&jb.last_commit),
            author: jb.author,
            is_squash_merged: false,
        });
    }

    Ok((branches, meta))
}

fn parse_date(s: &str) -> Option<chrono::DateTime<Utc>> {
    if s.is_empty() {
        return None;
    }
    let date = NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()?;
    let naive_dt = date.and_hms_opt(0, 0, 0)?;
    Some(Utc.from_utc_datetime(&naive_dt))
}

fn print_branch_table(branches: &[Branch]) {
    let has_author = branches.iter().any(|b| !b.author.is_empty());
    let mut rows = Vec::with_capacity(branches.len());

    for b in branches {
        let b_type = if b.is_remote {
            ui::yellow("remote")
        } else {
            "local".to_string()
        };
        let (last_commit, rel_age) = if let Some(dt) = b.last_commit {
            (dt.format("%Y-%m-%d").to_string(), b.relative_age.clone())
        } else {
            (ui::dim("unknown"), ui::dim("unknown"))
        };
        let merged_into = if !b.merged_into.is_empty() {
            b.merged_into.clone()
        } else {
            ui::dim("(any)")
        };
        let sha = if !b.sha.is_empty() {
            b.sha.chars().take(7).collect()
        } else {
            ui::dim("unknown")
        };

        let mut row = vec![
            b.name.clone(),
            b_type,
            merged_into,
            rel_age,
            last_commit,
            sha,
        ];
        if has_author {
            let author = if b.author.is_empty() {
                ui::dim("unknown")
            } else {
                b.author.clone()
            };
            row.push(author);
        }
        rows.push(row);
    }

    let mut headers = vec!["BRANCH", "TYPE", "MERGED INTO", "AGE", "LAST COMMIT", "SHA"];
    if has_author {
        headers.push("AUTHOR");
    }
    ui::print_table(&headers, &rows);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_load_branch_csv() {
        let input = "\
# remote_url: https://example.com/repo.git
# generated: 2025-01-01T00:00:00Z
name,type,merged_into,age_days,relative_age,last_commit,sha,author
feature/a,local,main,10,10 days ago,2025-01-01,abc1234567890abcdef1234567890abcdef123456,Alice
feature/b,remote,release/1.0,20,20 days ago,2024-12-22,def1234567890abcdef1234567890abcdef123456,Bob
";
        let (branches, meta) = load_branch_csv(input.as_bytes()).unwrap();
        assert_eq!(branches.len(), 2);
        assert_eq!(branches[0].name, "feature/a");
        assert!(!branches[0].is_remote);
        assert_eq!(branches[0].merged_into, "main");
        assert_eq!(branches[0].age_days, 10);
        assert_eq!(branches[0].relative_age, "10 days ago");
        assert_eq!(branches[0].author, "Alice");
        assert_eq!(
            branches[0]
                .last_commit
                .unwrap()
                .format("%Y-%m-%d")
                .to_string(),
            "2025-01-01"
        );
        assert_eq!(branches[1].name, "feature/b");
        assert!(branches[1].is_remote);
        assert_eq!(branches[1].merged_into, "release/1.0");
        assert_eq!(
            meta.get("remote_url").map(String::as_str),
            Some("https://example.com/repo.git")
        );
    }

    #[test]
    fn test_load_branch_csv_empty() {
        let input = "name,type,merged_into,age_days,relative_age,last_commit,sha,author\n";
        let (branches, _) = load_branch_csv(input.as_bytes()).unwrap();
        assert!(branches.is_empty());
    }

    #[test]
    fn test_load_branch_csv_bom() {
        let input = "\u{feff}# remote_url: https://example.com/repo.git\nname,type,merged_into,age_days,relative_age,last_commit,sha,author\nfeature/a,local,main,10,10 days ago,2025-01-01,abc1234567890abcdef1234567890abcdef123456,Alice\n";
        let (branches, meta) = load_branch_csv(input.as_bytes()).unwrap();
        assert_eq!(branches.len(), 1);
        assert_eq!(branches[0].name, "feature/a");
        assert_eq!(
            meta.get("remote_url").map(String::as_str),
            Some("https://example.com/repo.git")
        );

        let input_header_bom = "\u{feff}name,type,merged_into,age_days,relative_age,last_commit,sha,author\nfeature/b,remote,develop,5,5 days ago,2025-06-01,def1234567890abcdef1234567890abcdef123456,Bob\n";
        let (branches2, _) = load_branch_csv(input_header_bom.as_bytes()).unwrap();
        assert_eq!(branches2.len(), 1);
        assert_eq!(branches2[0].name, "feature/b");
    }

    #[test]
    fn test_load_branch_csv_missing_name() {
        let input = "branch,type,merged_into\nfeature/a,local,main\n";
        let err = load_branch_csv(input.as_bytes()).unwrap_err().to_string();
        assert!(err.contains("missing required"));
    }

    #[test]
    fn test_load_branch_json_wrapper_and_fields() {
        let input = r#"{
  "meta": {"repo": "/tmp/test"},
  "branches": [
    {"name": "feature/x", "type": "local", "merged_into": "main", "sha": "abc1234",
     "age_days": 42, "relative_age": "1 month ago", "last_commit": "2025-03-01", "author": "Alice"},
    {"name": "fix/y", "type": "remote", "merged_into": "develop", "sha": "def5678"}
  ]
}"#;
        let (branches, meta) = load_branch_json(input.as_bytes()).unwrap();
        assert_eq!(branches.len(), 2);
        assert_eq!(branches[0].age_days, 42);
        assert_eq!(branches[0].relative_age, "1 month ago");
        assert_eq!(branches[0].author, "Alice");
        assert_eq!(
            branches[0]
                .last_commit
                .unwrap()
                .format("%Y-%m-%d")
                .to_string(),
            "2025-03-01"
        );
        assert!(branches[1].is_remote);
        assert_eq!(meta.get("repo").map(String::as_str), Some("/tmp/test"));
    }

    #[test]
    fn test_load_branch_json_legacy_array_and_empty() {
        let empty = r#"{"branches": []}"#;
        let (b, _) = load_branch_json(empty.as_bytes()).unwrap();
        assert!(b.is_empty());

        let legacy = r#"[{"name": "feature/old", "type": "local", "merged_into": "main"}]"#;
        let (b2, _) = load_branch_json(legacy.as_bytes()).unwrap();
        assert_eq!(b2.len(), 1);
        assert_eq!(b2[0].name, "feature/old");

        // Malformed wrapper object should give a clear object-level error (not "expected sequence")
        let bad_wrapper = r#"{"meta": {}}"#;
        let err = load_branch_json(bad_wrapper.as_bytes())
            .unwrap_err()
            .to_string();
        assert!(err.contains("branches"));
    }

    #[test]
    fn test_rejects_dash_names_and_merged_into() {
        let csv_dash_name = "name,type,merged_into\n--delete,local,main\n";
        assert!(
            load_branch_csv(csv_dash_name.as_bytes())
                .unwrap_err()
                .to_string()
                .contains("cannot start with '-'")
        );

        let csv_dash_merged = "name,type,merged_into\nfeature/x,local,--all\n";
        assert!(
            load_branch_csv(csv_dash_merged.as_bytes())
                .unwrap_err()
                .to_string()
                .contains("must not start with '-'")
        );

        let json_dash_name =
            r#"{"branches": [{"name": "--force", "type": "local", "merged_into": "main"}]}"#;
        assert!(
            load_branch_json(json_dash_name.as_bytes())
                .unwrap_err()
                .to_string()
                .contains("cannot start with '-'")
        );

        let json_dash_merged =
            r#"{"branches": [{"name": "feature/x", "type": "local", "merged_into": "--all"}]}"#;
        assert!(
            load_branch_json(json_dash_merged.as_bytes())
                .unwrap_err()
                .to_string()
                .contains("must not start with '-'")
        );
    }
}
