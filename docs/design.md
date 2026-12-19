# Design at a glance

A one-page summary of how atelier is designed and which existing tools it
builds on. Details: `architecture.md`, the specs, and `decisions/` (ADRs).

## Principles

- **Try, remember, keep.** Agents try things in throwaway jj workspaces;
  the ledger remembers facts about what they produced; git keeps only what
  was deliberately promoted [0001].
- **Reuse, don't rebuild.** Every layer sits on a mature tool (below). Our
  code adds only what's missing: provenance, planning on top of issues, a
  view, project setup.
- **Local-first, all in git.** The ledger, issues and code share one git
  object store and sync with ordinary `git fetch`/`push`. There's no server;
  SQLite is only a local cache [0005, 0009].
- **Facts, not decisions.** The ledger is append-only and records what
  happened. It never chooses; conflicts are reported, not resolved [0002, 0012].
- **Thin tools, explicit steps.** Small CLIs with `--json` and a compact,
  tab-separated output for agents [0035], no hooks, sync only when asked
  [0011]. `atelier` delegates scaffolding and wraps no
  everyday command [0029].
- **Files are the interface.** Tools talk through files and library calls,
  not through each other's internals. The viewer reads through libraries
  [0026]; stack profiles are data, not code [0030].
- **Commands are argv, never shell strings.** Every process `atelier`
  starts goes through one module and is logged.
- **The agent decides, deterministic tools act.** An agent only edits files
  in its workspace; `atelier run` creates the workspace, records the
  candidate, runs the gates and cleans up. Agent CLIs are data (harness
  profiles), never names in code [0036].
- **Measure by convention.** Harness, model, tokens and cost are well-known
  meta keys, not schema; `ledger stats` compares them against gates and
  decisions [0033, 0034].
- **Never destroy user work.** Append-only `.gitignore` and pins,
  `<file>.atelier-new` instead of overwriting [0031].

## Tools we reuse

| Tool | Role | How we use it |
|------|------|---------------|
| [jj](https://jj-vcs.github.io/jj/) | trial layer, daily VCS | workspaces per attempt, colocated with git |
| git | code store, transport | object store for everything; `git fetch`/`push` for ledger sync [0016] |
| [git-bug](https://github.com/git-bug/git-bug) | issues in git (`refs/bugs/*`) | CLI subprocess only, wrapped by `issues` [0025] |
| [mise](https://mise.jdx.dev/) | tool versions per project | `mise.toml` pins; stack init runs in `mise exec` |
| rustup | Rust toolchain | pinned by `rust-toolchain.toml` |
| cargo / uv / npm | stack scaffolding and builds | `atelier init` runs their own `init` once [0029] |
| [gitleaks](https://github.com/gitleaks/gitleaks) | secret scanning | the `secrets` gate in every stack |
| difftastic, ripgrep, fd, ast-grep | agent helpers | optional; `atelier doctor` checks them |

## What we build

| Crate | Binary | Adds |
|-------|--------|------|
| `crates/ledger` | `ledger` | candidate provenance: record, attest, promote, sync |
| `crates/issues` | `issues` | relations, ready queue, labels on top of git-bug |
| `crates/viewer` | `atelier-view` | local web UI over ledger and issues |
| `crates/atelier` | `atelier` | project setup, health checks, one-command sync, agent jobs |
| `crates/cliout` | — | output formats shared by the CLIs [0035] |

## Main Rust libraries

| Library | Why |
|---------|-----|
| `gix` | git objects and refs in-process; fetch/push still shell out to git [0016] |
| `rusqlite` (bundled) | the ledger's local cache [0009] |
| `clap`, `serde`, `serde_json`, `thiserror` | CLIs, JSON output, typed errors |
| `time`, `ulid` | UTC timestamps [0013], sortable ids |
| `axum`, `tokio`, `maud`, `notify` + vendored htmx | the viewer [0026] |
| `toml_edit`, `minijinja`, `include_dir` | atelier profiles, templates, comment-preserving merges [0030] |
| `rustix`, `signal-hook` (unix only) | job process groups, signals, catching SIGTERM in detached jobs [0036] |
| `windows-sys` (Windows only, in `crates/winproc`) | Job Objects, Ctrl-Break, process liveness; the workspace's only `unsafe` [0038] |
| `schemars` | the JSON Schema of `.atelier/gates.toml`, generated from its Rust types [0039] |
| `which` | find programs on `PATH` (with `PATHEXT` on Windows) before spawning [0038] |
| `proptest`, cargo-fuzz | property tests and fuzzing [0028] |
| `insta` | snapshot tests of each CLI's compact output [0035] |

## Quality tooling

Pedantic clippy, rustfmt, rustdoc `-D warnings`, `cargo-deny` (licenses,
advisories, sources), `cargo-machete` (unused deps), all run by
`scripts/check.sh`, locally and in CI on Linux and Windows [0024].
