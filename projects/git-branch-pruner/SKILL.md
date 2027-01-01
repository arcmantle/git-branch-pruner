---
name: git-branch-pruner
description: Find and safely delete merged git branches (local, remote, or remote URL) using the git-branch-pruner CLI. Use when auditing stale branches, listing merged branches as JSON/CSV, or pruning merged branches with age, tier, regex, or squash-merge filters.
---

# Using `git-branch-pruner`

`git-branch-pruner` finds branches merged into any other branch (or a specific `--target`) and safely deletes them.

## Safety Rules for Agents

1. **Inspect before deleting**: Always run `list --format json` or `prune --dry-run` first and show the candidate list to the user.
2. **Never delete without approval**: Do not pass `--no-confirm` unless the user explicitly approved deleting the shown branches.
3. **Always use machine-readable output for inspection**: Pass `--format json` (and `--no-color` when capturing text) so output is deterministic and parseable.
4. **Never drop default protections by accident**: `--protected` **replaces** the default list (`main,master,develop`). Always include defaults when adding custom entries (e.g. `--protected main,master,develop,release/*`).

## Common Commands

### List merged branches (safe, read-only)

```bash
# Local merged branches as JSON
git-branch-pruner -C /path/to/repo list --format json

# Include remote branches after pruning stale remote-tracking refs
git-branch-pruner -C /path/to/repo --fetch list --remote --format json

# Include squash-merged branches
git-branch-pruner -C /path/to/repo list --detect-squash --format json

# Filter by minimum age (days) and branch hierarchy
git-branch-pruner -C /path/to/repo --tiers "main,master <- release/* <- hotfix/*" \
  list --older-than 30 --format json

# Include first-commit author (slower)
git-branch-pruner -C /path/to/repo list --authors --format json

# Analyse a remote repository URL directly (temporary bare clone)
git-branch-pruner list https://github.com/org/repo.git --format json
```

### Preview and prune (destructive when `--no-confirm` is set)

```bash
# Preview as JSON (never deletes)
git-branch-pruner -C /path/to/repo prune --json

# Preview as table (never deletes)
git-branch-pruner -C /path/to/repo --no-color prune --dry-run

# Delete after explicit user approval (non-TTY stdin requires --no-confirm)
git-branch-pruner -C /path/to/repo prune --no-confirm

# Delete exact branches from a curated CSV/JSON file
git-branch-pruner -C /path/to/repo prune --input branches.json --no-confirm

# Delete squash-merged branches from an input file (must pass --detect-squash)
git-branch-pruner -C /path/to/repo prune --input branches.json --detect-squash --no-confirm
```

## JSON Schema

`list --format json` always writes valid JSON to stdout, even when zero branches match (`"branches": []`):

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

`prune --json` emits the same object without `meta`. Progress messages and warnings always go to stderr, never stdout.

## Exit Codes

- `0`: Success
- `1`: Git error, I/O error, parse error, safety refusal (such as non-TTY stdin without `--no-confirm`), or partial delete failure
- `2`: Invalid CLI arguments or flags
- `130`: Interrupted (`SIGINT` / `SIGTERM`)

## Important Pitfalls

- **Non-TTY stdin**: Agents run without a TTY. `prune` without `--dry-run`, `--json`, or `--no-confirm` exits with code `1`.
- **`--input` ignores filter flags**: `--older-than`, `--target`, `--remote`, `--sort`, `--exclude-merged-into`, `--tier`, and `--tiers` are ignored when `--input` is set. `--protected` and checked-out branch skipping still apply.
- **Squash-merged branches with `--input`**: Always pass `--detect-squash` when pruning squash-merged branches loaded from a file, otherwise merge verification fails.
- **Custom remotes**: Pass `--remote-name <name>` for repositories whose primary remote is not `origin`. In URL bare-clone mode, `--remote-name` is ignored and `origin` is always used.
