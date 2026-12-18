# 0036. Jobs are run by deterministic code, not by agents

- Status: Accepted; amended by 0038 (`--detach` and `cancel` work on every OS)
- Date: 2026-12-18

## Context
An agent run on an issue has a fixed shape: make a workspace from a base,
give the agent a prompt, wait for it, snapshot what it produced, record the
candidate, run the gates, clean up, and keep the issue's state right. Agents
could drive these steps themselves, but they would do it differently every
time, spend tokens on it, and could skip the gates or record the wrong tree.
We also want to swap agent CLIs and models without touching code. The spike
is in `docs/jobs-spike.md`.

## Decision
"The agent decides, deterministic tools act." `atelier run <issue>` runs a
job through fixed stages (prepare, prompt, agent, snapshot, record, gating,
finish) in Rust; the agent only edits files in its jj workspace, and the
prompt tells it not to commit, describe, run `ledger` or `issues`.

- **Harness profiles are data** (`docs/harness-spec.md`): TOML files giving
  the argv, env, stdin, timeout, usage parser and sandbox wrapper of an agent
  CLI. Built-in < project < user. No agent CLI name appears in code outside
  the profiles and the usage parsers. The ledger's `harness` key is
  `<agent>@<clean version>/<profile>`.
- **One process per job**, no daemon. State is files under
  `<git-common-dir>/atelier/runtime/` (`docs/runtime-spec.md`); liveness is a
  lock file held by the job's process, so a dead job shows as `lost`.
- **Gates are an external contract** (`gates run … --format json`, ADR 0037),
  not code inside atelier.
- **Unix first for background jobs**: `--detach` and `cancel` use process
  groups and signals, so they are unix-only in v1; everything else, including
  the timeout kill (`taskkill /T /F`), works on Windows. A Windows Job Object
  is the planned way to lift this. *Superseded by ADR 0038: Job Objects on
  Windows, `--detach` and `cancel` everywhere, no `taskkill`.*
- Two dependencies, unix-only: `rustix` (`process`: signals to a pid or a
  process group, no `unsafe` in our code) and `signal-hook` (the detached
  job process catches SIGTERM and writes `cancelled` before exiting).
- An unsandboxed harness (empty `sandbox.wrap`) is allowed in v1 but warned
  about at every surface.

## Consequences
- Job outcomes are uniform and scriptable: exit codes 0/7/8/9/10, compact
  lines, `result.json`; `atelier wait` composes jobs.
- Adding an agent CLI is a profile plus, if needed, a usage parser
  (`agents/atelier.md`).
- Jobs fail at `gating` until a `gates` binary exists.
- `issues start/stop` moved into the `issues` library (`Issues::set_doing`)
  so atelier doesn't shell out to its sibling.
