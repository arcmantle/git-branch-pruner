mod error;
mod git;
mod list;
mod prune;
mod ui;

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::process;
use std::sync::{Mutex, OnceLock};

use clap::{CommandFactory, Parser, Subcommand};
use clap_complete::{Shell, generate};
use tempfile::TempDir;

use crate::error::{Error, Result};
use crate::git::{Branch, SortField};

const PROTECTED_DEFAULT: &[&str] = &["main", "master", "develop"];
const URL_PREFIXES: &[&str] = &["https://", "http://", "git://", "ssh://", "git@", "file://"];

static CLEANUP_DIRS: OnceLock<Mutex<Vec<PathBuf>>> = OnceLock::new();

fn cleanup_dirs() -> &'static Mutex<Vec<PathBuf>> {
    CLEANUP_DIRS.get_or_init(|| Mutex::new(Vec::new()))
}

#[derive(Parser, Debug)]
#[command(
    name = "git-branch-pruner",
    version,
    about = "Find and delete merged git branches",
    long_about = "A CLI tool to identify branches that have been merged and are candidates for deletion, with configurable age filtering."
)]
struct Cli {
    /// Path to the git repository (default: current directory)
    #[arg(
        short = 'C',
        long = "repo",
        global = true,
        help_heading = "Global Options"
    )]
    repo: Option<PathBuf>,

    /// Branches to never delete (replaces the default list; repeat all branches you want protected)
    #[arg(
        long = "protected",
        global = true,
        value_delimiter = ',',
        help_heading = "Global Options"
    )]
    protected: Option<Vec<String>>,

    /// Disable color output
    #[arg(long = "no-color", global = true, help_heading = "Global Options")]
    no_color: bool,

    /// Exclude branches merged into a branch matching this regex (can be repeated)
    #[arg(
        long = "exclude-merged-into",
        global = true,
        help_heading = "Global Options"
    )]
    exclude_merged_into: Vec<String>,

    /// Protection tier (repeatable, first = highest priority); e.g. --tier "main,master" --tier "release/*"
    #[arg(long = "tier", global = true, help_heading = "Global Options")]
    tier: Vec<String>,

    /// Protection hierarchy in one string, levels separated by <-; e.g. --tiers "main,master <- release/* <- hotfix/*,support/*"
    #[arg(long = "tiers", global = true, help_heading = "Global Options")]
    tiers: Option<String>,

    /// Remote name to use for remote operations
    #[arg(
        long = "remote-name",
        global = true,
        default_value = "origin",
        help_heading = "Global Options"
    )]
    remote_name: String,

    /// Run `git fetch --prune` on the configured remote before analysing branches
    #[arg(long = "fetch", global = true, help_heading = "Global Options")]
    fetch: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// List merged branches that are candidates for deletion
    List(list::ListArgs),
    /// Delete merged branches
    Prune(prune::PruneArgs),
    /// Generate shell completion scripts
    Completions {
        /// Shell to generate completions for (bash, zsh, fish, powershell, elvish)
        shell: Shell,
    },
}

pub struct GlobalContext {
    repo_path: Option<PathBuf>,
    pub protected_branches: Vec<String>,
    pub exclude_merged_into: Vec<String>,
    pub tiers: Vec<Vec<String>>,
    pub has_tiers: bool,
    pub remote_name: String,
    pub is_bare_clone: bool,
    _temp_dir: Option<TempDir>,
}

impl GlobalContext {
    pub fn repo_path(&self) -> Option<&Path> {
        self.repo_path.as_deref()
    }
}

pub fn is_url(s: &str) -> bool {
    URL_PREFIXES.iter().any(|p| s.starts_with(p))
}

pub fn parse_tiers(tiers_shorthand: Option<&str>, tier_patterns: &[String]) -> Vec<Vec<String>> {
    let mut raw: Vec<String> = Vec::new();

    if let Some(shorthand) = tiers_shorthand
        && !shorthand.is_empty()
    {
        for segment in shorthand.split("<-") {
            let trimmed = segment.trim();
            if !trimmed.is_empty() {
                raw.push(trimmed.to_string());
            }
        }
    }

    raw.extend(tier_patterns.iter().cloned());

    if raw.is_empty() {
        return Vec::new();
    }

    raw.into_iter()
        .map(|r| {
            r.split(',')
                .map(|p| p.trim().to_string())
                .filter(|p| !p.is_empty())
                .collect()
        })
        .collect()
}

pub fn resolve_branches(
    ctx: &GlobalContext,
    target: &str,
    include_remote: bool,
    detect_squash: bool,
    sort_by: SortField,
) -> Result<Vec<Branch>> {
    if !target.is_empty() {
        git::merged_branches(
            ctx.repo_path(),
            target,
            include_remote,
            &ctx.remote_name,
            ctx.is_bare_clone,
            detect_squash,
            sort_by,
        )
    } else {
        git::merged_branches_anywhere(
            ctx.repo_path(),
            include_remote,
            &ctx.remote_name,
            ctx.is_bare_clone,
            detect_squash,
            sort_by,
        )
    }
}

fn setup_signal_handler() {
    let _ = ctrlc::set_handler(move || {
        // Kill active child git processes first so file locks are released before removing temp dirs.
        git::cancel_all_children();
        if let Ok(dirs) = cleanup_dirs().lock() {
            for dir in dirs.iter() {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
        process::exit(130);
    });
}

fn build_context(cli: &Cli, positional_url: Option<&str>) -> Result<GlobalContext> {
    if cli.no_color {
        ui::set_no_color(true);
    }

    if cli.remote_name.trim().is_empty() || cli.remote_name.starts_with('-') {
        return Err(Error::Usage(format!(
            "invalid --remote-name value {:?}",
            cli.remote_name
        )));
    }

    let protected_branches = match &cli.protected {
        Some(custom) => {
            let set: HashSet<&str> = custom.iter().map(|s| s.trim()).collect();
            let any_default_kept = PROTECTED_DEFAULT.iter().any(|d| set.contains(d));
            if !any_default_kept {
                ui::eprintln_err(&format!(
                    "⚠ Warning: --protected replaces the default list. Default branches ({}) are no longer protected.\n",
                    PROTECTED_DEFAULT.join(", ")
                ));
            }
            custom.clone()
        }
        None => PROTECTED_DEFAULT.iter().map(|s| (*s).to_string()).collect(),
    };

    let has_tiers =
        cli.tiers.as_deref().map(|s| !s.is_empty()).unwrap_or(false) || !cli.tier.is_empty();
    let tiers = parse_tiers(cli.tiers.as_deref(), &cli.tier);

    let mut repo_path = cli.repo.clone();
    let mut remote_name = cli.remote_name.clone();
    let mut is_bare_clone = false;
    let mut temp_dir_guard = None;

    if let Some(arg) = positional_url
        && is_url(arg)
    {
        if remote_name != "origin" {
            ui::eprintln_err(&ui::yellow_err(&format!(
                "⚠ --remote-name {remote_name:?} ignored in URL bare-clone mode (using \"origin\")\n"
            )));
            remote_name = "origin".to_string();
        }
        let tmp = tempfile::Builder::new()
            .prefix("git-branch-pruner-")
            .tempdir()
            .map_err(|e| Error::Io(format!("creating temp dir: {e}")))?;
        let tmp_path = tmp.path().to_path_buf();

        if let Ok(mut dirs) = cleanup_dirs().lock() {
            dirs.push(tmp_path.clone());
        }

        ui::eprintln_err(&format!("Cloning {arg} ..."));
        git::clone_for_analysis(arg, &tmp_path)
            .map_err(|e| Error::Git(format!("cloning repository: {e}")))?;

        repo_path = Some(tmp_path);
        is_bare_clone = true;
        temp_dir_guard = Some(tmp);
    } else {
        git::validate_repo(repo_path.as_deref())?;
        if cli.fetch {
            ui::eprintln_err(&format!("Fetching and pruning {} ...", remote_name));
            git::fetch_prune(repo_path.as_deref(), &remote_name)?;
        }
    }

    Ok(GlobalContext {
        repo_path,
        protected_branches,
        exclude_merged_into: cli.exclude_merged_into.clone(),
        tiers,
        has_tiers,
        remote_name,
        is_bare_clone,
        _temp_dir: temp_dir_guard,
    })
}

fn run() -> Result<()> {
    setup_signal_handler();
    let cli = Cli::parse();

    if let Commands::Completions { shell } = cli.command {
        let mut cmd = Cli::command();
        generate(shell, &mut cmd, "git-branch-pruner", &mut io::stdout());
        return Ok(());
    }

    let positional_url = match &cli.command {
        Commands::List(args) => args.url.as_deref(),
        Commands::Prune(args) => args.url.as_deref(),
        Commands::Completions { .. } => unreachable!(),
    };

    let ctx = build_context(&cli, positional_url)?;

    match &cli.command {
        Commands::List(args) => list::run(args, &ctx),
        Commands::Prune(args) => prune::run(args, &ctx),
        Commands::Completions { .. } => unreachable!(),
    }
}

fn main() {
    if let Err(err) = run() {
        ui::eprintln_err(&err.to_string());
        process::exit(err.exit_code());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_tiers_empty() {
        assert!(parse_tiers(None, &[]).is_empty());
        assert!(parse_tiers(Some(""), &[]).is_empty());
    }

    #[test]
    fn test_parse_tiers_shorthand() {
        let got = parse_tiers(Some("main,master <- release/* <- hotfix/*,support/*"), &[]);
        assert_eq!(
            got,
            vec![
                vec!["main", "master"],
                vec!["release/*"],
                vec!["hotfix/*", "support/*"],
            ]
        );
    }

    #[test]
    fn test_parse_tiers_flags() {
        let got = parse_tiers(None, &["main,master".into(), "release/*".into()]);
        assert_eq!(got, vec![vec!["main", "master"], vec!["release/*"]]);
    }

    #[test]
    fn test_parse_tiers_shorthand_prepended() {
        let got = parse_tiers(Some("main"), &["release/*".into()]);
        assert_eq!(got, vec![vec!["main"], vec!["release/*"]]);
    }

    #[test]
    fn test_is_url() {
        assert!(is_url("https://github.com/org/repo"));
        assert!(is_url("http://github.com/org/repo"));
        assert!(is_url("git://github.com/org/repo.git"));
        assert!(is_url("ssh://git@github.com/org/repo.git"));
        assert!(is_url("git@github.com:org/repo.git"));
        assert!(is_url("file:///tmp/repo.git"));
        assert!(!is_url("/path/to/repo"));
        assert!(!is_url("./relative/path"));
        assert!(!is_url("C:\\Users\\repo"));
        assert!(!is_url(""));
    }
}
