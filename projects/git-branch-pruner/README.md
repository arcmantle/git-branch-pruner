# git-branch-pruner

A fast Rust CLI tool to find and delete merged git branches that are candidates for cleanup.

By default, `git-branch-pruner` finds branches merged into **any** other existing branch (excluding trivial first-parent ancestry). This handles repositories with multiple long-lived branches (`main`, `release/*`, `hotfix/*`, `support/*`) without losing unmerged work.

## Requirements

- `git`
- Rust 1.88 or later (only required when building from source)

## Installation

### From crates.io (recommended)

```bash
cargo install git-branch-pruner
```

### Pre-built binaries

Download the latest archive for Linux, macOS, or Windows from [GitHub Releases](https://github.com/arcmantle/git-branch-pruner/releases) and place `git-branch-pruner` in your `PATH`.

### From source

```bash
cargo install --git https://github.com/arcmantle/git-branch-pruner git-branch-pruner
```

Or from a local checkout:

```bash
cd projects/git-branch-pruner
cargo build --release
cargo install --path .
```

## Usage

### List merged branches

```bash
# List all merged local branches (sorted oldest first)
git-branch-pruner list

# Only branches older than 30 days
git-branch-pruner list --older-than 30

# Include remote branches (fetching and pruning stale remote refs first)
git-branch-pruner list --remote --fetch

# Use a custom remote name instead of origin
git-branch-pruner list --remote --remote-name upstream

# Also detect squash-merged branches
git-branch-pruner list --detect-squash

# Narrow to branches merged into a specific target branch
git-branch-pruner list --target main

# Output as JSON or CSV (or auto-detect from --output extension)
git-branch-pruner list --format json
git-branch-pruner list --output branches.csv

# Include the first-commit author per branch (slower)
git-branch-pruner list --authors

# Analyse a remote repository directly via a temporary treeless bare clone
git-branch-pruner list https://github.com/org/repo.git
```

#### `list` flags

| Flag | Default | Description |
|------|---------|-------------|
| `[URL]` | | Optional remote repository URL (treeless bare clone, cleaned up on exit) |
| `--older-than N` | `0` | Only show branches at least `N` days old (must be `>= 0`) |
| `--remote` | `false` | Include remote branches from `--remote-name` |
| `--target BRANCH` | | Narrow to branches merged into this specific branch only |
| `--sort age\|name` | `age` | Sort order: `age` (oldest first, deterministic tie-breaking) or `name` |
| `--format table\|json\|csv` | `table` | Output format (valid empty JSON/CSV is emitted when zero branches match) |
| `--output FILE` | stdout | Write output to a file (auto-detects `.json` / `.csv` if `--format` is omitted) |
| `--authors` | `false` | Fetch first-commit author per branch (slower; uses `--ancestry-path`) |
| `--detect-squash` | `false` | Also detect squash-merged branches via `git commit-tree` + `git cherry` |

### Delete merged branches

```bash
# Preview what would be deleted (dry run)
git-branch-pruner prune --dry-run

# Output candidates as JSON without deleting anything
git-branch-pruner prune --json

# Delete with confirmation prompt
git-branch-pruner prune

# Delete without confirmation (required when stdin is not a terminal)
git-branch-pruner prune --no-confirm

# Only delete branches older than 90 days, including remote branches
git-branch-pruner prune --older-than 90 --remote --fetch

# Delete squash-merged branches
git-branch-pruner prune --detect-squash

# Delete exact branches from a CSV or JSON file created by `list --output`
git-branch-pruner prune --input branches.csv

# Delete merged branches on a remote URL (treeless bare clone)
git-branch-pruner prune https://github.com/org/repo.git --dry-run
```

#### `prune` flags

| Flag | Default | Description |
|------|---------|-------------|
| `[URL]` | | Optional remote repository URL (treeless bare clone; deletes on remote via `git push`) |
| `--older-than N` | `0` | Only delete branches at least `N` days old (must be `>= 0`) |
| `--remote` | `false` | Include remote branches from `--remote-name` |
| `--dry-run` | `false` | Show what would be deleted without deleting |
| `--no-confirm` | `false` | Skip confirmation prompt (required in non-interactive scripts) |
| `--target BRANCH` | | Narrow to branches merged into this specific branch only |
| `--sort age\|name` | `age` | Sort order for preview output |
| `--json` | `false` | Output candidate list as JSON without deleting anything |
| `--input FILE` | | CSV or JSON file from `list --output`; delete only these branches |
| `--detect-squash` | `false` | Also detect and verify squash-merged branches (uses `git branch -D` only after squash verification succeeds) |

### Shell completions

```bash
git-branch-pruner completions zsh > _git-branch-pruner
git-branch-pruner completions bash > git-branch-pruner.bash
git-branch-pruner completions fish > git-branch-pruner.fish
git-branch-pruner completions powershell > git-branch-pruner.ps1
```

### Global flags

| Flag | Default | Description |
|------|---------|-------------|
| `-C, --repo PATH` | current dir | Path to the git repository |
| `--protected BRANCHES` | `main,master,develop` | Comma-separated branches or globs (e.g. `release/*`) to never delete |
| `--no-color` | `false` | Disable color output (also honors `NO_COLOR` env var) |
| `--exclude-merged-into PATTERN` | | Exclude branches merged into a branch matching this regex (repeatable, auto-anchored) |
| `--tier PATTERNS` | | Protection tier (repeatable, first = highest priority); e.g. `--tier "main,master"` |
| `--tiers HIERARCHY` | | Protection hierarchy in one string, levels separated by `<-` |
| `--remote-name NAME` | `origin` | Remote name used for remote operations (ignored in URL bare-clone mode) |
| `--fetch` | `false` | Run `git fetch --prune` on `--remote-name` before analysing branches |

## Safety Behavior

- **`--protected` replaces the default list**: Always include the default branches you still want protected (for example, `--protected main,master,develop,staging`). The tool prints a warning on stderr if none of the defaults remain.
- **Pre-deletion verification**: Before deleting any branch, `prune` re-verifies that the branch is still merged. Regular local merges are deleted with safe `git branch -d`; squash-merged local branches use `git branch -D` only after squash verification passes.
- **Checked-out branch protection**: The currently checked-out local branch is always skipped.
- **Non-interactive guard**: If stdin is not a terminal, `prune` refuses to delete unless `--dry-run`, `--json`, or `--no-confirm` is set.
- **`--input` filtering**: When `--input` is used, filter flags (`--older-than`, `--target`, `--remote`, `--sort`, `--exclude-merged-into`, `--tier`, `--tiers`) are ignored and warned on stderr. `--protected` and checked-out branch skipping still apply. Pass `--detect-squash` alongside `--input` if the file contains squash-merged branches.

## Output Formats

### JSON

`list --format json` outputs:

```json
{
  "meta": {
    "generated": "2027-01-01T09:55:18Z",
    "remote_url": "https://github.com/org/repo.git",
    "repo": "/path/to/repo"
  },
  "branches": [
    {
      "name": "feature/example",
      "type": "local",
      "merged_into": "main",
      "age_days": 42,
      "relative_age": "1 month ago",
      "last_commit": "2026-11-20",
      "sha": "0123456789abcdef0123456789abcdef01234567",
      "author": "Jane Doe"
    }
  ]
}
```

`prune --json` emits the same structure without `meta`. When zero branches match, both emit `"branches": []`.

### CSV

`list --format csv` writes `#` metadata comment lines followed by the header row:

```csv
# remote_url: https://github.com/org/repo.git
# generated: 2027-01-01T09:55:18Z
name,type,merged_into,age_days,relative_age,last_commit,sha,author
```

## Workflows & Examples

```bash
# 1. Review-and-delete workflow
git-branch-pruner list --older-than 30 --output branches.csv
# Edit branches.csv to remove any branches you want to keep
git-branch-pruner prune --input branches.csv --dry-run
git-branch-pruner prune --input branches.csv

# 2. Protect a release branch hierarchy
git-branch-pruner list --tiers "main,master <- release/* <- hotfix/*,support/*"

# 3. Script with jq
git-branch-pruner list --format json | jq -r '.branches[].name'
```

## Exit Codes

| Code | Meaning |
|------|---------|
| `0` | Success |
| `1` | Git error, I/O error, parse error, safety refusal, or partial delete failure |
| `2` | Invalid CLI usage or arguments |
| `130` | Interrupted (`SIGINT` / `SIGTERM`) |

## GitHub Actions (CI)

Use the composite action in [action.yml](action.yml) to run `git-branch-pruner` on a schedule or manual trigger. It downloads the verified pre-built binary for Linux, macOS, or Windows without installing Rust.

```yaml
name: Prune Merged Branches

on:
  schedule:
    - cron: "0 3 * * 1" # Every Monday at 03:00 UTC
  workflow_dispatch:
    inputs:
      dry_run:
        description: "Preview without deleting"
        type: boolean
        default: true

permissions:
  contents: write

jobs:
  prune:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
        with:
          fetch-depth: 0

      - uses: arcmantle/git-branch-pruner/projects/git-branch-pruner@main
        with:
          older-than: 30
          remote: true
          fetch: true
          detect-squash: true
          dry-run: ${{ inputs.dry_run != false }}
```

> **Note:** `fetch-depth: 0` is required so `git` has full commit history to verify merges. `permissions: contents: write` is required when `dry-run: false` so the action can delete remote branches.

### Requiring manual approval before deletion

To pause for human review before deleting branches, create a GitHub Environment (for example `branch-pruning`) under **Settings → Environments** with **Required reviewers**, then split the workflow into `preview` and `prune` jobs:

```yaml
jobs:
  preview:
    runs-on: ubuntu-latest
    outputs:
      count: ${{ steps.check.outputs.count }}
    steps:
      - uses: actions/checkout@v4
        with:
          fetch-depth: 0
      - id: check
        uses: arcmantle/git-branch-pruner/projects/git-branch-pruner@main
        with:
          older-than: 30
          detect-squash: true
          dry-run: true

  prune:
    needs: preview
    if: needs.preview.outputs.count != '0'
    runs-on: ubuntu-latest
    environment: branch-pruning
    permissions:
      contents: write
    steps:
      - uses: actions/checkout@v4
        with:
          fetch-depth: 0
      - uses: arcmantle/git-branch-pruner/projects/git-branch-pruner@main
        with:
          older-than: 30
          detect-squash: true
          dry-run: false
```

When zero branches match, the `prune` job is skipped so reviewers are not notified unnecessarily.

## Agent Usage

For AI agents and automation workflows, see [SKILL.md](SKILL.md).

## License

MIT
