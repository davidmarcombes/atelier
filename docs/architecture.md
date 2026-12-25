# Architecture

atelier separates *trying* from *remembering* from *keeping*.

```
               ┌─────────────────────────────────── atelier run (jobs) · orchestrator (planned) ──┐
               │ creates workspaces, runs agents and checks, decides, promotes, triggers sync     │
               └───────┬───────────────────────────────┬───────────────────────────────┬──────────┘
                       │ jj                            │ ledger CLI                    │ jj git push
                       ▼                               ▼                               ▼
  1. TRIAL LAYER                       2. FACTORY LEDGER                      3. CODE STORE
  jj workspaces (colocated)            refs/ledger/main  (JSONL events)       git: main + bookmarks
  agents thrash, jj undo/abandon       refs/ledger/c/<tree>  (pins)           only promoted states
                                       .git/ledger/pending.jsonl, cache.db
                       └──────────────── all in the same git object store ────────────────┘
```

## Layers

**1. Trial layer: jj.** Each agent attempt runs in its own jj workspace
(`jj workspace add`). jj snapshots everything automatically, `jj op log` /
`jj undo` make rollback cheap, and abandoned attempts cost nothing. The repo is
colocated, so every jj commit is also a git commit in the shared object store.

**2. Factory ledger: `ledger`.** This records facts about **candidates**, which
are identified by git tree id: "this tree was produced (with this opaque
provenance)", "this check passed on it", "it landed as commit X", "it was
dropped". The ledger is append-only and per-machine, and syncs as git objects
on `refs/ledger/*`. It never decides anything. It has no concept of agents,
models or runs; those are opaque `--meta`. Spec: `ledger-spec.md`.

**3. Code store: git.** `main` and the other bookmarks, pushed with
`jj git push`. A state gets here only when someone, human or orchestrator,
deliberately promotes it.

## Typical flow

Steps 1–3 are what `atelier run <issue>` does today, one job per issue
[ADR 0036]; deciding and promoting (4–5) are `atelier land` / `reject` /
`revise`, or the rule in `auto` mode (`review-spec.md`, ADR 0040).

1. The orchestrator runs `jj workspace add ../atelier-try-17 -r main` and starts an agent there.
2. When the agent stops, the orchestrator reads the commit with
   `jj log -r @ --no-graph -T commit_id` and calls
   `ledger record <commit> --change-id <id> --group <task> --meta model=… --meta prompt=@prompt.md`.
   The ledger resolves `<commit>^{tree}`, pins it, and appends an event to
   `pending.jsonl`.
3. The orchestrator runs the checks and calls `ledger attest <commit> --check cargo-test --outcome pass`.
4. Once a candidate is chosen, the orchestrator rebases it onto `main` with jj,
   moves the bookmark, and calls `ledger promote <candidate> --commit <landed>`.
   It runs `ledger delete` on the losing candidates.
5. The orchestrator runs `ledger sync`, then `jj git push`. Order doesn't
   matter, but it syncs the ledger first.
6. Periodically: `ledger gc` drops the pins of deleted candidates, and
   `jj workspace forget` cleans up workspaces.

Later, `ledger why <commit>` answers "where did this come from?": the record
events (with group and meta), the attestations, and who promoted it.

## Boundaries

- **ledger ↔ jj:** the ledger reads git objects and refs only. It never calls
  jj. The jj change id comes in as an argument.
- **ledger ↔ git:** it uses `gix` for objects and refs. Fetch and push shell
  out to `git fetch` / `git push`, so existing credentials apply [ADR 0016].
- **No hooks:** jj doesn't run git hooks, so nothing relies on them. Sync is
  explicit [ADR 0011].
- **Multi-machine:** each machine writes only its own `events/<machine>.jsonl`,
  so merges are trivial. Contradictory decisions are surfaced, not resolved,
  until someone writes an explicit `--resolves` [ADR 0012, 0017].

## Components

| Component | Status |
|-----------|--------|
| `crates/ledger` | implemented: all commands, sync over git; unit and end-to-end tests |
| `crates/issues` | implemented: planning on top of git-bug (relations, ready queue, validated labels), `issues-spec.md`, ADR 0025; SHA-1 repositories only |
| git-bug (external) | stores issues in `refs/bugs/*`; `issues` calls its CLI as a subprocess only |
| `crates/viewer` | implemented: `atelier-view`, a local web UI over ledger, issues and jobs; reads through their libraries only; `viewer-spec.md`, ADR 0026 |
| `crates/cliout` | implemented: output formats shared by the three CLIs (`--format human\|json\|compact`); `cli-conventions.md`, ADR 0035 |
| `crates/atelier` | implemented: the `atelier` CLI for machine and project chores (`setup` and a user config, ADR 0042; `init`, `doctor`, `sync`) with data-driven stack profiles in `templates/`; `atelier-spec.md`, ADRs 0029–0032. Agent jobs (`run`, `jobs`, `wait`, `logs`, `cancel`, `status`) with data-driven harness profiles; `harness-spec.md`, `runtime-spec.md`, ADR 0036. Review and landing (`review`, `land`, `reject`, `revise`, `review prune`; a policy in `.atelier/review.toml`, human, shadow or auto mode); `review-spec.md`, ADR 0040. Works the same on Windows, Linux and macOS: OS differences in `crates/proctree` and `crates/winproc`, ADR 0038 |
| `crates/proctree` | implemented: process trees on every OS (spawn, stop, kill, deadline, detach), shared by `atelier` and `gates`; ADR 0038 |
| `crates/winproc` | implemented: the Windows process calls (Job Objects, Ctrl-Break, liveness) behind a small safe interface; empty on other targets; ADR 0038 |
| `crates/gates` | implemented: the `gates` CLI (`run`, `check`, `show`, `schema`); runs a policy of `.atelier/gates.toml`, read from the candidate's base commit, in the candidate's workspace and attests each result through the ledger library; `atelier run` calls it (`gates-spec.md`, ADRs 0037, 0039) |
| orchestrator | **planned**: schedules jobs, decides between candidates, triggers sync. Deciding and landing one candidate per issue are done (`atelier land`, `review-spec.md`, ADR 0040) |

Nothing else is planned yet. New components get an ADR and an entry here.

**Measuring agents** is a convention too: callers set well-known meta keys on
`record` (`harness`, `model`, `base`, tokens, `cost_usd`, `duration_s`;
`ledger-spec.md` §3, ADR 0033), and `ledger stats` buckets candidates by any
of them against gates and decisions [ADR 0034]. The ledger warns about a
malformed key but never interprets one; the viewer's `/ledger/efficiency`
page shows the same numbers.

**Issues ↔ ledger** is a convention, not a dependency: candidates for an
issue are recorded with `ledger record --group bug:<short-id>` [ADR 0025].

**atelier ↔ everything.** `atelier` sets a project up and moves it to and
from a remote; it never wraps day-to-day commands [ADR 0029]. It calls
`ledger` and `issues` through their libraries and jj, git, git-bug and mise as
subprocesses, all logged in `.atelier/init.log`. It owns version-control
setup [ADR 0031], and `atelier sync` runs fetch, `git bug pull`,
`ledger sync`, `git bug push` and `jj git push` in that order [ADR 0032].

**Viewer ↔ everything** goes through files [ADR 0026]. `atelier-view` is a
separate process that reads each tool's state through that tool's library
crate and never parses their files itself. Its only write is creating an issue
through `issues::api`. The tools don't know it exists. Job processes publish
live status as ephemeral files under `<git-common-dir>/atelier/runtime/`
(`runtime-spec.md`); anything durable they produce goes to the ledger.
The viewer reads them through `atelier::jobs::store`, without locking.

## Planned: orchestrator

Not built; recorded here so the data recorded today fits it.

- **Harness profiles** (built, `harness-spec.md`). A harness is data, like a
  stack profile: a TOML file giving the agent CLI's argv, env, stdin,
  timeout, usage parser and sandbox wrapper. Its key
  (`claude-code@2.1.285/claude-code-default`: agent, clean version, profile
  name) is recorded as the `harness` meta key. Changing a profile's content
  should mean a new profile name, so stats never mix two configurations.
- **Bench mode.** Replay closed issues to compare harnesses and models: for
  each issue, start a workspace at the `base` recorded on its promoted
  candidate, run each harness × model in the matrix, record the candidates in
  the group `bench:<run-name>` (not `bug:<id>`, so they never compete with
  real work), run the gates, then delete them all. Compare with
  `ledger stats --group-prefix bench:<run-name> --by harness --by model …` or
  `/ledger/efficiency?prefix=bench:<run-name>`. Candidates without a `base`
  can't be replayed, which is why `ledger record` warns about it.
