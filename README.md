# ClankerDiff libraries

This repository contains headless Rust libraries for working with repository diffs, review documents, Git history, filesystem watching, and Markdown. Foxfire hosts the repository block and reusable review views. There is no standalone Diff application or network server.

## Workspace crates

Crates are grouped by domain under `crates/`:

| Domain | Crates | Purpose |
| --- | --- | --- |
| `util/` | `fingerprint`, `fswatch`, `lspd` | General-purpose utilities and language-server integration. |
| `diff/` | `core`, `git`, `watch`, `engine`, `markdown`, `symbols` | Diff/review models, document replication, repository engine, Git integration, watching, Markdown, and symbol support. |

The workspace libraries can be built and tested with Cargo:

```sh
cargo check --workspace --all-targets --all-features
cargo test --workspace --all-features
```

Open a repository with `clankerdiff_engine::RepositoryEngine::open(path, EngineOptions::default()).await?`. The initial comparison covers both staged and unstaged changes. Use `select` to switch targets, or `engine(target)` to create an independent comparison sharing the original engine’s watcher and base. Keep the original engine alive until comparisons finish. `current` reads the latest snapshot and `changed` waits for updates.

`clankerdiff_core::SentDocument` and `DocumentReplica` encode and apply ordered `DocumentUpdate` values. Use one pair per comparison and reset both after losing an update. Hosts own transport, session lifecycle and review completion.

Install [mise](https://mise.jdx.dev/) to use repository tasks (`mise tasks`, then `mise run <task>`). Rust 1.100.0 is required. See [AGENTS.md](AGENTS.md) for development conventions and [migration-plan.md](migration-plan.md) for historical migration context.
