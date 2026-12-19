# atelier

My personal software workshop: a local-first toolset for running AI coding
agents on artisan-scale projects.

**Status:** the `ledger` CLI is implemented (all 12 commands, multi-machine
sync, `stats` over well-known meta keys such as tokens and cost), with unit
and end-to-end tests. `issues`, a planning layer on top of
[git-bug](https://github.com/git-bug/git-bug), adds relations, a ready queue
and validated labels (SHA-1 repositories only, for now). `atelier-view` is a
local web UI over both, with an efficiency page comparing harnesses and
models. Every CLI prints compact, tab-separated output when piped. `atelier`
sets projects up (`init`, with rust, python, node and none stack profiles),
checks a machine and a repository (`doctor`) and syncs code, issues and the
ledger (`sync`), and runs agent jobs: `atelier run <issue>` puts an agent on
an issue in a fresh jj workspace, then records and gates what it produced
(`--detach`, `wait`, `logs`, `cancel` and `status` for background jobs).
`gates` runs a project's gate policy, read from the candidate's base commit,
and attests each result to the ledger. The orchestrator is next.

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
orchestrates nothing. The design and the tools it reuses fit on one page:
[docs/design.md](docs/design.md). Details are in [docs/architecture.md](docs/architecture.md),
[docs/ledger-spec.md](docs/ledger-spec.md) and [docs/decisions/](docs/decisions/).

## Repo map

```
AGENTS.md / CLAUDE.md   instructions for coding agents (CLAUDE.md just imports AGENTS.md)
agents/                 focused sub-instructions loaded on demand
crates/ledger/          the ledger CLI + library
crates/issues/          the issues CLI (git-bug wrapper) + library
crates/viewer/          atelier-view: local web UI over ledger and issues
crates/atelier/         the atelier CLI: init, doctor, sync, agent jobs
crates/gates/           the gates CLI: runs gate policies, attests results
crates/cliout/          output formats shared by the CLIs (human, json, compact)
crates/proctree/        process trees on every OS (stop, kill, timeouts, detach)
crates/winproc/         Windows process calls (Job Objects, Ctrl-Break); empty elsewhere
templates/              stack and harness profiles, project templates, tested tool versions
mise.toml               jj, git-bug and gitleaks versions CI installs
docs/                   architecture, specs (draft), ADRs
scripts/check.sh        every gate: fmt, clippy, rustdoc, machete, deny, tests
fuzz/                   cargo-fuzz targets (nightly, run on demand)
deny.toml               cargo-deny policy (advisories, licenses, sources)
.github/workflows/      CI: scripts/check.sh on Linux and Windows; macOS non-blocking
```

## Build

You need the toolchain pinned in `rust-toolchain.toml` (rustup installs it
automatically) and a C compiler, because SQLite is bundled (on Windows, the
MSVC build tools).

```sh
cargo build
cargo run -p ledger -- --help
cargo run -p issues -- --help
cargo run -p viewer --bin atelier-view -- --repo <dir>   # then open the printed URL
cargo run -p atelier -- doctor
cargo run -p atelier -- init --repo <new-dir> --stack rust --machine-id <id>
```

`atelier` needs jj, git, git-bug, mise, gitleaks, `ledger` and `issues`
(`atelier doctor` lists what's missing and how to install it); see
[docs/atelier-spec.md](docs/atelier-spec.md). Its integration tests skip,
with a message, when a tool is missing; tools can also be given as
`ATELIER_<TOOL>=<path>`.

`atelier-view` listens on `127.0.0.1:7777` only and prints a one-time URL with
a token; see [docs/viewer-spec.md](docs/viewer-spec.md).

`issues` needs [git-bug](https://github.com/git-bug/git-bug/releases) 0.12.0 on
`PATH` (or `ISSUES_GIT_BUG` pointing at it). Its integration tests are
skipped, with a message, when git-bug is missing.

Checks, which must pass before a change is done:

```sh
cargo install --locked cargo-deny cargo-machete   # once
scripts/check.sh          # fmt, clippy, rustdoc, machete, deny, tests
scripts/check.sh --fast   # same, but unit tests only
```

CI (`.github/workflows/ci.yml`) runs the same script on Linux and Windows,
and fmt, clippy and the tests on macOS (non-blocking). atelier works the
same on all three ([ADR 0038](docs/decisions/0038-os-agnostic-core.md));
`atelier doctor` says what works on this machine.
The lint policy is in the root `Cargo.toml`, the dependency policy in
`deny.toml`; the reasons are in
[ADR 0024](docs/decisions/0024-standard-rust-tooling.md).

Version control uses [jj](https://jj-vcs.github.io/jj/), colocated with git.
See `agents/jj.md`.
