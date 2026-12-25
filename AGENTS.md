# AGENTS.md — atelier

atelier is a personal software workshop: a local-first toolset for running AI
coding agents on artisan-scale projects. Agents work in cheap, disposable jj
workspaces (the **trial layer**). A small Rust CLI, `ledger`, records facts
about the candidate trees they produce (the **factory ledger**). Only clean,
intentionally promoted states land in git (the **code store**). See
`docs/architecture.md`.

## Repo map

| Path                  | What                                                  |
|-----------------------|-------------------------------------------------------|
| `crates/ledger/`      | the `ledger` CLI and library                          |
| `crates/issues/`      | the `issues` CLI: planning on top of git-bug          |
| `crates/viewer/`      | `atelier-view`: local web UI over ledger, issues, jobs |
| `crates/atelier/`     | the `atelier` CLI: `setup`, `init`, `doctor`, `sync`, jobs |
| `crates/gates/`       | the `gates` CLI: runs a gate policy, attests results  |
| `crates/cliout/`      | output formats shared by the three CLIs               |
| `crates/proctree/`    | process trees on every OS, shared by atelier and gates |
| `crates/winproc/`     | Windows process calls (Job Objects, Ctrl-Break); the only `unsafe` |
| `templates/`          | atelier's tools list, stack profiles, project templates, harness profiles |
| `mise.toml`           | tools CI installs (jj, git-bug, gitleaks)             |
| `docs/design.md`      | one page: design principles, tools and libraries reused |
| `docs/architecture.md`| the three layers and how the parts interact           |
| `docs/ledger-spec.md` | DRAFT spec: event schema v1, layout, sync, CLI        |
| `docs/issues-spec.md` | DRAFT spec: issue labels, commands, JSON, ready queue |
| `docs/viewer-spec.md` | DRAFT spec: viewer sources, routes, security, live    |
| `docs/runtime-spec.md`| DRAFT spec: job runtime files (`atelier run`)         |
| `docs/harness-spec.md`| DRAFT spec: harness profiles, usage parsers           |
| `docs/atelier-spec.md`| DRAFT spec: atelier commands, stack profiles, init    |
| `docs/cli-conventions.md` | DRAFT: `--format`, compact output, `--help` examples |
| `docs/gates-spec.md`  | spec v1: `gates.toml`, `gates` commands, runner contract (schema: `docs/gates.schema.json`) |
| `docs/review-spec.md` | DRAFT spec: review policy, human/rule decisions, landing (`atelier review`, `land`) |
| `docs/decisions/`     | ADRs, one per decision                                |
| `docs/todo.md`        | atelier's own work list (no `issues` on SHA-256 yet)  |
| `agents/`             | task-specific instructions (see routing below)        |
| `scripts/check.sh`    | runs every gate (`agents/gates.md`); CI runs it too   |
| `scripts/install.ps1`, `install.sh` | install on Windows / unix: binaries, then `atelier setup` |
| `fuzz/`               | cargo-fuzz targets, nightly only (`agents/verification.md`) |
| `deny.toml`           | dependency policy: advisories, licenses, sources      |

## Routing: read before you start

| If you are…                                              | Read first                          |
|----------------------------------------------------------|-------------------------------------|
| doing anything (version control, commits, workspaces)   | `agents/jj.md`                      |
| writing or reviewing Rust                                | `agents/rust.md`                    |
| changing `crates/ledger/` (events, store, sync, cache, CLI) | `agents/ledger.md` + `agents/rust.md` |
| picking, starting, filing or closing issues; changing `crates/issues/` | `agents/issues.md`  |
| changing `crates/viewer/` or adding a viewer source      | `agents/viewer.md` + `agents/rust.md` |
| changing `crates/atelier/` or `templates/`, adding a stack | `agents/atelier.md` + `agents/rust.md` |
| writing a gate or policy, or changing `crates/gates/`    | `docs/gates-spec.md` + `agents/gates.md` (Project gates) |
| changing a spec rule, a parser, or a pure graph/state function | `agents/verification.md`      |
| adding or changing CLI output, flags or `--help`         | `agents/cli.md`                     |
| about to say a task is done                              | `agents/gates.md`                   |
| changing behavior, a decision, the spec, or docs         | `agents/docs.md`                    |
| adding a dependency                                      | `agents/rust.md` (Dependencies)     |

## Universal rules

1. **Use jj, not git**, for version control in this repo. Read-only git
   plumbing for inspection is fine. Exact commands: `agents/jj.md`.
2. **Never write to `refs/ledger/*`, `refs/ledger-remotes/*` or
   `<git-common-dir>/ledger/` by hand.** Only the `ledger` binary writes them.
   Don't run the ledger against this repository's own `.git` while it's under
   development; use a scratch repo.
3. **Run the gates** in `agents/gates.md` before saying a task is done, and
   report their output (pass or fail, with the relevant lines).
4. **No new dependency without stating why.** Prefer the existing
   `[workspace.dependencies]`.
5. **Keep changes small.** When behavior or a decision changes, update
   `docs/ledger-spec.md` and add an ADR in the same change.
6. **Ask before anything irreversible**: abandoning or rewriting changes you
   didn't create, deleting history, force pushes, pushing at all unless asked,
   rewriting or deleting refs, deleting files you didn't create.
7. Put scratch files outside the repo. jj snapshots every file in the working
   copy automatically.
