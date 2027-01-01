use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};

use chrono::{SecondsFormat, Utc};
use clap::Args;
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::git::{self, Branch, SortField};
use crate::ui;
use crate::{GlobalContext, resolve_branches};

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum OutputFormat {
    Table,
    Json,
    Csv,
}

#[derive(Args, Debug)]
pub struct ListArgs {
    /// Optional remote repository URL (treeless bare clone)
    pub url: Option<String>,

    /// Only show branches older than N days
    #[arg(long, default_value_t = 0, value_parser = clap::value_parser!(i64).range(0..))]
    pub older_than: i64,

    /// Include remote branches
    #[arg(long)]
    pub remote: bool,

    /// Narrow to branches merged into this specific branch only
    #[arg(long)]
    pub target: Option<String>,

    /// Sort order: age (oldest first) or name
    #[arg(long, value_enum, default_value_t = SortField::Age)]
    pub sort: SortField,

    /// Output format
    #[arg(long, value_enum)]
    pub format: Option<OutputFormat>,

    /// Write output to file instead of stdout (auto-detects format from extension: .csv, .json)
    #[arg(long)]
    pub output: Option<PathBuf>,

    /// Fetch the first-commit author for each branch (slower; uses --ancestry-path)
    #[arg(long)]
    pub authors: bool,

    /// Also detect branches merged via squash-merge (slower; uses git commit-tree + cherry)
    #[arg(long)]
    pub detect_squash: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonBranch {
    pub name: String,
    #[serde(rename = "type")]
    pub branch_type: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub merged_into: String,
    #[serde(default)]
    pub age_days: i64,
    #[serde(default)]
    pub relative_age: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub last_commit: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sha: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub author: String,
}

#[derive(Debug, Serialize)]
struct JsonOutput<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    meta: Option<&'a BTreeMap<String, String>>,
    branches: Vec<JsonBranch>,
}

pub fn run(args: &ListArgs, ctx: &GlobalContext) -> Result<()> {
    if let Some(arg) = &args.url
        && !ctx.is_bare_clone
    {
        return Err(Error::Usage(format!(
            "list does not accept positional arguments (got {arg:?}); use --target to specify a branch, or pass a URL to analyse a remote repository"
        )));
    }

    let target = args.target.as_deref().unwrap_or("");
    let sort_field = args.sort;

    let mut format = args.format.unwrap_or(OutputFormat::Table);
    if args.format.is_none()
        && let Some(out_path) = &args.output
        && let Some(ext) = out_path.extension().and_then(|e| e.to_str())
    {
        match ext.to_ascii_lowercase().as_str() {
            "csv" => format = OutputFormat::Csv,
            "json" => format = OutputFormat::Json,
            _ => {}
        }
    }

    let include_remote = args.remote || ctx.is_bare_clone;
    let mut branches =
        resolve_branches(ctx, target, include_remote, args.detect_squash, sort_field)?;
    branches = git::filter_protected(branches, &ctx.protected_branches);
    branches = git::filter_by_age(branches, args.older_than);
    branches = git::filter_by_tier_hierarchy(branches, &ctx.tiers);
    branches = git::filter_by_exclude_merged_into(branches, &ctx.exclude_merged_into)?;

    if args.authors && !branches.is_empty() {
        ui::eprintln_err("Fetching branch authors...");
        git::enrich_authors(
            ctx.repo_path(),
            &mut branches,
            &ctx.remote_name,
            ctx.is_bare_clone,
        );
    }

    let file_mode = args.output.is_some();
    let meta = build_meta(ctx.repo_path(), &ctx.remote_name);

    if branches.is_empty() {
        if let Some(out_path) = &args.output {
            let mut writer = open_output_file(out_path)?;
            match format {
                OutputFormat::Json => write_json(&mut writer, &[], Some(&meta), ctx.is_bare_clone)?,
                OutputFormat::Csv => write_csv(&mut writer, &[], &meta, ctx.is_bare_clone)?,
                OutputFormat::Table => {
                    let mut headers =
                        vec!["BRANCH", "TYPE", "MERGED INTO", "AGE", "LAST COMMIT", "SHA"];
                    if args.authors {
                        headers.push("AUTHOR");
                    }
                    ui::print_table_to(&mut writer, &headers, &[])
                        .map_err(|e| Error::Io(format!("writing output file: {e}")))?;
                }
            }
            writer
                .flush()
                .map_err(|e| Error::Io(format!("closing output file: {e}")))?;
            ui::eprintln_err("No merged branches found.");
        } else {
            match format {
                OutputFormat::Json => {
                    let mut stdout = io::stdout().lock();
                    write_json(&mut stdout, &[], Some(&meta), ctx.is_bare_clone)?;
                    stdout
                        .flush()
                        .map_err(|e| Error::Io(format!("flushing stdout: {e}")))?;
                }
                OutputFormat::Csv => {
                    let mut stdout = io::stdout().lock();
                    write_csv(&mut stdout, &[], &meta, ctx.is_bare_clone)?;
                    stdout
                        .flush()
                        .map_err(|e| Error::Io(format!("flushing stdout: {e}")))?;
                }
                OutputFormat::Table => {
                    let suffix = filter_suffix(
                        target,
                        args.older_than,
                        include_remote,
                        &ctx.exclude_merged_into,
                        ctx.has_tiers,
                    );
                    ui::println_out(&format!("No merged branches found{suffix}."));
                }
            }
        }
        return Ok(());
    }

    match format {
        OutputFormat::Json => {
            if let Some(out_path) = &args.output {
                let mut writer = open_output_file(out_path)?;
                write_json(&mut writer, &branches, Some(&meta), ctx.is_bare_clone)?;
                writer
                    .flush()
                    .map_err(|e| Error::Io(format!("closing output file: {e}")))?;
                ui::eprintln_err(&format!(
                    "Wrote {} branch(es) to {}",
                    branches.len(),
                    out_path.display()
                ));
            } else {
                let mut stdout = io::stdout().lock();
                write_json(&mut stdout, &branches, Some(&meta), ctx.is_bare_clone)?;
                stdout
                    .flush()
                    .map_err(|e| Error::Io(format!("flushing stdout: {e}")))?;
            }
        }
        OutputFormat::Csv => {
            if let Some(out_path) = &args.output {
                let mut writer = open_output_file(out_path)?;
                write_csv(&mut writer, &branches, &meta, ctx.is_bare_clone)?;
                writer
                    .flush()
                    .map_err(|e| Error::Io(format!("closing output file: {e}")))?;
                ui::eprintln_err(&format!(
                    "Wrote {} branch(es) to {}",
                    branches.len(),
                    out_path.display()
                ));
            } else {
                let mut stdout = io::stdout().lock();
                write_csv(&mut stdout, &branches, &meta, ctx.is_bare_clone)?;
                stdout
                    .flush()
                    .map_err(|e| Error::Io(format!("flushing stdout: {e}")))?;
            }
        }
        OutputFormat::Table => {
            let rows = build_rows(&branches, file_mode, ctx.is_bare_clone, args.authors);
            let mut headers = vec!["BRANCH", "TYPE", "MERGED INTO", "AGE", "LAST COMMIT", "SHA"];
            if args.authors {
                headers.push("AUTHOR");
            }
            if let Some(out_path) = &args.output {
                let mut writer = open_output_file(out_path)?;
                ui::print_table_to(&mut writer, &headers, &rows)
                    .map_err(|e| Error::Io(format!("writing output file: {e}")))?;
                writer
                    .flush()
                    .map_err(|e| Error::Io(format!("closing output file: {e}")))?;
                ui::eprintln_err(&format!(
                    "Wrote {} branch(es) to {}",
                    branches.len(),
                    out_path.display()
                ));
            } else {
                ui::print_table(&headers, &rows);
                let suffix = filter_suffix(
                    target,
                    args.older_than,
                    include_remote,
                    &ctx.exclude_merged_into,
                    ctx.has_tiers,
                );
                ui::println_out(&format!("\n{} branch(es) found{suffix}.", branches.len()));
            }
        }
    }

    Ok(())
}

fn open_output_file(path: &Path) -> Result<BufWriter<File>> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
        && parent != Path::new(".")
    {
        fs::create_dir_all(parent)
            .map_err(|e| Error::Io(format!("creating output directory: {e}")))?;
    }
    let f = File::create(path).map_err(|e| Error::Io(format!("opening output file: {e}")))?;
    Ok(BufWriter::new(f))
}

fn build_rows(
    branches: &[Branch],
    file_mode: bool,
    is_bare_clone: bool,
    include_authors: bool,
) -> Vec<Vec<String>> {
    let mut rows = Vec::with_capacity(branches.len());
    for b in branches {
        let b_type = if b.is_remote || is_bare_clone {
            if file_mode {
                "remote".to_string()
            } else {
                ui::yellow("remote")
            }
        } else {
            "local".to_string()
        };

        let (last_commit, rel_age) = if let Some(dt) = b.last_commit {
            (dt.format("%Y-%m-%d").to_string(), b.relative_age.clone())
        } else if file_mode {
            ("unknown".to_string(), "unknown".to_string())
        } else {
            (ui::dim("unknown"), ui::dim("unknown"))
        };

        let merged_into = if !b.merged_into.is_empty() {
            b.merged_into.clone()
        } else if file_mode {
            "(any)".to_string()
        } else {
            ui::dim("(any)")
        };

        let sha = if !b.sha.is_empty() {
            b.sha.chars().take(7).collect()
        } else if file_mode {
            "unknown".to_string()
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
        if include_authors {
            let author = if b.author.is_empty() && !file_mode {
                ui::dim("unknown")
            } else {
                b.author.clone()
            };
            row.push(author);
        }
        rows.push(row);
    }
    rows
}

pub fn write_json<W: Write>(
    w: &mut W,
    branches: &[Branch],
    meta: Option<&BTreeMap<String, String>>,
    is_bare_clone: bool,
) -> Result<()> {
    let records: Vec<JsonBranch> = branches
        .iter()
        .map(|b| {
            let branch_type = if b.is_remote || is_bare_clone {
                "remote".to_string()
            } else {
                "local".to_string()
            };
            let last_commit = b
                .last_commit
                .map(|dt| dt.format("%Y-%m-%d").to_string())
                .unwrap_or_default();
            JsonBranch {
                name: b.name.clone(),
                branch_type,
                merged_into: b.merged_into.clone(),
                age_days: b.age_days,
                relative_age: b.relative_age.clone(),
                last_commit,
                sha: b.sha.clone(),
                author: b.author.clone(),
            }
        })
        .collect();

    let payload = JsonOutput {
        meta,
        branches: records,
    };
    serde_json::to_writer_pretty(&mut *w, &payload)
        .map_err(|e| Error::Io(format!("writing JSON: {e}")))?;
    writeln!(w).map_err(|e| Error::Io(format!("writing JSON newline: {e}")))
}

pub fn write_csv<W: Write>(
    w: &mut W,
    branches: &[Branch],
    meta: &BTreeMap<String, String>,
    is_bare_clone: bool,
) -> Result<()> {
    if let Some(r) = meta.get("remote_url")
        && !r.is_empty()
    {
        let sanitized = r.replace(['\n', '\r'], "");
        writeln!(w, "# remote_url: {sanitized}")
            .map_err(|e| Error::Io(format!("writing CSV: {e}")))?;
    }
    if let Some(g) = meta.get("generated") {
        writeln!(w, "# generated: {g}").map_err(|e| Error::Io(format!("writing CSV: {e}")))?;
    }

    let mut cw = csv::Writer::from_writer(w);
    cw.write_record([
        "name",
        "type",
        "merged_into",
        "age_days",
        "relative_age",
        "last_commit",
        "sha",
        "author",
    ])
    .map_err(|e| Error::Io(format!("writing CSV header: {e}")))?;

    for b in branches {
        let b_type = if b.is_remote || is_bare_clone {
            "remote"
        } else {
            "local"
        };
        let last_commit = b
            .last_commit
            .map(|dt| dt.format("%Y-%m-%d").to_string())
            .unwrap_or_default();
        cw.write_record([
            b.name.as_str(),
            b_type,
            b.merged_into.as_str(),
            &b.age_days.to_string(),
            b.relative_age.as_str(),
            last_commit.as_str(),
            b.sha.as_str(),
            b.author.as_str(),
        ])
        .map_err(|e| Error::Io(format!("writing CSV row: {e}")))?;
    }

    cw.flush()
        .map_err(|e| Error::Io(format!("flushing CSV: {e}")))
}

fn build_meta(repo_path: Option<&Path>, remote_name: &str) -> BTreeMap<String, String> {
    let repo = match repo_path {
        None => std::env::current_dir()
            .map(|p| p.display().to_string())
            .unwrap_or_default(),
        Some(p) => fs::canonicalize(p)
            .unwrap_or_else(|_| p.to_path_buf())
            .display()
            .to_string(),
    };

    let mut meta = BTreeMap::new();
    meta.insert("repo".to_string(), repo);
    meta.insert(
        "generated".to_string(),
        Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
    );
    let remote = git::remote_url(repo_path, remote_name);
    if !remote.is_empty() {
        meta.insert("remote_url".to_string(), remote);
    }
    meta
}

/// Builds a human-readable description of active filters.
pub fn filter_suffix(
    target: &str,
    older_than: i64,
    remote: bool,
    exclude_merged_into: &[String],
    has_tiers: bool,
) -> String {
    let mut parts = Vec::new();
    if !target.is_empty() {
        parts.push(format!("merged into {target}"));
    }
    if older_than > 0 {
        parts.push(format!("older than {older_than} days"));
    }
    if !remote {
        parts.push("local only".to_string());
    }
    for p in exclude_merged_into {
        parts.push(format!("excluding merged-into \"{p}\""));
    }
    if has_tiers {
        parts.push("tier-filtered".to_string());
    }
    if parts.is_empty() {
        return String::new();
    }
    format!(" ({})", parts.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_filter_suffix() {
        assert_eq!(filter_suffix("", 0, true, &[], false), "");
        assert_eq!(
            filter_suffix("main", 0, true, &[], false),
            " (merged into main)"
        );
        assert_eq!(
            filter_suffix("main", 30, false, &[], false),
            " (merged into main, older than 30 days, local only)"
        );
        assert_eq!(filter_suffix("", 0, false, &[], false), " (local only)");
    }
}
