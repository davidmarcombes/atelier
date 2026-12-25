# atelier

My personal software workshop: a local-first toolset for running AI coding
agents on small projects, on one machine, without losing track of what
they did.

You file an issue; atelier puts an agent on it in a throwaway jj workspace,
records what it produced, runs the project's gates on it, and then either
waits for you to land, reject or revise it, or lands it itself if the
project's review policy allows. Every step leaves a fact in an append-only
ledger stored in git, so you can always ask why a commit is on `main`,
which agent and model wrote it, what it cost, and which checks it passed.

## What it does

```sh
atelier init --repo shop --stack rust   # once: a project with jj, ledger, issues, gates, main
issues new "Parser drops the last line" --type bug   # plan the work
atelier run 37014a0                     # an agent works on it, in its own workspace
atelier review                          # what waits for a decision, and why
atelier land 6f3e                       # approve: main moves, the issue closes
atelier reject 6f3e --reason "…"        # or send it back, with the reason
atelier revise 6f3e --reason "…"        # or have an agent redo it from there
```

- **Planning.** `issues` adds priorities, types, relations (blocks, parent),
  a ready queue and validated labels on top of
  [git-bug](https://github.com/git-bug/git-bug), so issues live in the repo
  too.
- **Jobs.** `atelier run <issue>` creates a jj workspace from `main`, renders
  a prompt from the issue, runs the agent through a harness profile (Claude
  Code by default; sandboxed variants with bwrap, podman or WSL), snapshots
  the result, records it in the ledger and runs the gates. Jobs can run in
  the background (`--detach`, `wait`, `logs`, `cancel`, `status`), with time
  limits and whole-process-tree cleanup on every OS.
- **Gates.** `gates` runs the project's checks (`.atelier/gates.toml`: tests,
  lints, secret scanning, "tests touched", ...) on a candidate. The policy is
  read from the candidate's base commit, never from what the agent wrote, and
  each result is attested in the ledger.
- **Review and landing.** `.atelier/review.toml` says who decides: `human`,
  `shadow` (the rule computes a verdict, a human still decides, and
  `atelier review stats` shows how often they agree) or `auto` (the rule
  lands small changes to allowed paths). Landing rebases onto a moved `main`
  and runs the gates again. Only a human deletes a candidate. One candidate
  per issue: an issue waiting for review is not picked again.
- **The ledger.** `ledger` records facts about candidates (git trees):
  recorded, attested, promoted, deleted, with metadata such as harness,
  model, tokens, cost and duration. `ledger why`, `ledger stats` (compare
  harnesses and models), and `ledger sync` between machines.
- **Project setup.** `atelier init` sets up a repository with a stack
  profile (rust, python, node or none): jj, the ledger, issues, gates and a
  review policy. `atelier doctor` checks the machine and the repository;
  `atelier sync` syncs code, issues and the ledger.
- **Viewer.** `atelier-view` is a local, read-only web UI over the ledger and
  the issues, with an efficiency page comparing harnesses and models.

Every CLI has `--format human|json|compact` and prints compact,
tab-separated output when piped, so agents can drive it as well as people.

**Status:** everything above is implemented and tested on Linux and
Windows (macOS runs in CI, non-blocking). Specs are still drafts and may change. Not done yet: an
orchestrator that schedules jobs on its own, several candidates per issue,
work spread over several machines, and a review page in the viewer.

## The three layers

1. **Trial layer.** jj workspaces, colocated with git. Agents thrash freely
   there and roll back cheaply.
2. **Factory ledger.** `ledger`, a small Rust CLI that records *facts* about
   candidates. Events are append-only JSONL, one file per machine, kept on
   the orphan ref `refs/ledger/main`. SQLite is only a local cache.
3. **Code store.** git, driven through jj. Only clean, intentionally landed
   states reach `main`.

The ledger orchestrates nothing; `atelier` drives jj and calls the ledger,
`issues` and `gates` through their libraries. The design and the tools it
reuses fit on one page: [docs/design.md](docs/design.md). Details are in
[docs/architecture.md](docs/architecture.md), the specs in [docs/](docs/)
(start with [docs/atelier-spec.md](docs/atelier-spec.md) and
[docs/review-spec.md](docs/review-spec.md)) and the decisions in
[docs/decisions/](docs/decisions/).

## Repo map

```
AGENTS.md / CLAUDE.md   instructions for coding agents (CLAUDE.md just imports AGENTS.md)
agents/                 focused sub-instructions loaded on demand
crates/ledger/          the ledger CLI + library
crates/issues/          the issues CLI (git-bug wrapper) + library
crates/viewer/          atelier-view: local web UI over ledger, issues and jobs
crates/atelier/         the atelier CLI: setup, init, doctor, sync, agent jobs, review and landing
crates/gates/           the gates CLI: runs gate policies, attests results
crates/cliout/          output formats shared by the CLIs (human, json, compact)
crates/proctree/        process trees on every OS (stop, kill, timeouts, detach)
crates/winproc/         Windows process calls (Job Objects, Ctrl-Break); empty elsewhere
templates/              stack profiles (gates, review policy), harness profiles, project templates
mise.toml               jj, git-bug and gitleaks versions CI installs
docs/                   architecture, specs (draft), ADRs
scripts/check.sh        every gate: fmt, clippy, rustdoc, machete, deny, tests
scripts/install.ps1     install on Windows: mise, the binaries, then `atelier setup`
scripts/install.sh      install on Linux/macOS: the binaries, then `atelier setup`
fuzz/                   cargo-fuzz targets (nightly, run on demand)
deny.toml               cargo-deny policy (advisories, licenses, sources)
.github/workflows/      CI: scripts/check.sh on Linux and Windows; macOS non-blocking
```

## Install on a machine

You need [Rust](https://rustup.rs) with a C compiler, because SQLite is
bundled (on Windows, the MSVC build tools), git, and the agent CLI your
harness runs (Claude Code for the built-in one).

On Windows, in PowerShell, without a checkout:

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/davidmarcombes/atelier/main/scripts/install.ps1))) -MachineId desk -Harness claude-code-default
```

or from a checkout, `scripts\install.ps1 -MachineId desk -Harness
claude-code-default` (`Get-Help scripts\install.ps1` for the options,
`-DryRun` to see what it would do). It installs
[mise](https://mise.jdx.dev/) with winget if it is missing and puts mise's
shims on your user `PATH`.

On Linux or macOS, from a checkout, with mise installed and its shims on
`PATH`:

```sh
scripts/install.sh -- --machine-id desk --harness claude-code-default
```

Both install `ledger`, `issues`, `gates`, `atelier` and `atelier-view` with
`cargo install`, then run `atelier setup`: that installs jj, git-bug and
gitleaks with mise at the tested versions, saves the machine id and the
default harness in `~/.config/atelier/config.toml`, and checks the harness
runs. Re-run `atelier setup` any time; `atelier doctor` checks the machine
and a repository. Details: [docs/atelier-spec.md](docs/atelier-spec.md)
§9.

## Build

```sh
cargo build
cargo run -p ledger -- --help
cargo run -p issues -- --help
cargo run -p viewer --bin atelier-view -- --repo <dir>   # then open the printed URL
cargo run -p atelier -- doctor
cargo run -p atelier -- init --repo <new-dir> --stack rust --machine-id <id>
```

`atelier`'s integration tests skip,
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
