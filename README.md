# Developer Tools Monorepo

A monorepo of standalone CLI tools written in Rust.

## Projects

| Project | Description | Docs | Agent Skill |
|---------|-------------|------|-------------|
| `git-branch-pruner` | Find and delete merged git branches with age, tier, regex, and squash-merge filtering. | [README](projects/git-branch-pruner/README.md) | [SKILL.md](projects/git-branch-pruner/SKILL.md) |

## Development

Each tool lives in `projects/<name>` as an independent Cargo crate.

```bash
cd projects/git-branch-pruner
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --locked
cargo build --release
```

## Releases

Each project is released independently via prefixed git tags (for example, `git-branch-pruner-v0.1.0`).

## Agent Documentation

See [AGENTS.md](AGENTS.md) for monorepo instructions and links to per-tool agent skills.

## License

[MIT](LICENSE)
