# AGENTS.md

Instructions for AI agents working in or using tools from this monorepo.

## Repository Layout

- `projects/<tool>/`: Independent Rust CLI crates. Each crate has its own `Cargo.toml`, `Cargo.lock`, `README.md`, and `SKILL.md`.
- `.github/workflows/`: Per-project CI (`<tool>-ci.yml`) and release (`<tool>-release.yml`) workflows.

## Tools

| Tool | Path | Agent Skill |
|------|------|-------------|
| `git-branch-pruner` | `projects/git-branch-pruner` | [projects/git-branch-pruner/SKILL.md](projects/git-branch-pruner/SKILL.md) |

## Developing in This Repo

Run checks inside the target crate directory (or with `--manifest-path projects/<tool>/Cargo.toml`):

```bash
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --locked
```

## Git Rules

Follow [.github/copilot-instructions.md](.github/copilot-instructions.md):
- Never run `git push` or create/push git tags unless the user explicitly asks.
- Never add agent `Co-authored-by` trailers to commit messages.
