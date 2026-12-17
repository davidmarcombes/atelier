# atelier

My personal software workshop: a local-first toolset for running AI coding
agents on artisan-scale projects.

**Status:** scaffold. The `ledger` crate has its CLI surface and event schema
in place. Every command returns "not implemented yet".

## The three layers

1. **Trial layer.** jj workspaces, colocated with git. Agents thrash freely
   there and roll back cheaply.
2. **Factory ledger.** `ledger`, a small Rust CLI that records *facts* about
   candidates (git trees): recorded, attested, promoted, deleted. Events are
   append-only JSONL, one file per machine, kept on the orphan ref
   `refs/ledger/main`. SQLite is only a local cache.
3. **Code store.** git, driven through jj. Only clean, intentionally promoted
   states land here.

An orchestrator (planned) drives jj and calls `ledger`. The ledger itself
orchestrates nothing. Details are in [docs/architecture.md](docs/architecture.md),
[docs/ledger-spec.md](docs/ledger-spec.md) and [docs/decisions/](docs/decisions/).

## Repo map

```
AGENTS.md / CLAUDE.md   instructions for coding agents (CLAUDE.md just imports AGENTS.md)
agents/                 focused sub-instructions loaded on demand
crates/ledger/          the ledger CLI + library
docs/                   architecture, ledger spec (draft), ADRs
```

## Build

You need the toolchain pinned in `rust-toolchain.toml` (rustup installs it
automatically) and a C compiler, because SQLite is bundled (on Windows, the
MSVC build tools).

```sh
cargo build
cargo run -p ledger -- --help
```

Checks, which must pass before a change is done:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Version control uses [jj](https://jj-vcs.github.io/jj/), colocated with git.
See `agents/jj.md`.
