# atelier CLI: specification

> **DRAFT.** Describes `crates/atelier` as built. Decisions: ADR 0029–0032,
> 0036 (jobs), 0042 (setup and the user config), 0043 (init's identity and
> base bookmark), 0044 (setup papercuts: jj settings, tool directories,
> agent environment, the unsandboxed warning), 0045 (job variables, a
> shared build cache), 0046 (private paths), 0048 (`drain`, the working
> copy after `land`), 0049 (`[install]`), 0050 (costs in `status`), 0051
> (the reviewer pass).
> Tool behaviour it relies on was measured in `docs/atelier-spike.md`.

`atelier` is the umbrella CLI for project-level chores: making a machine
ready (`setup`, §9), setting up a workshop project (`init`), checking a machine and a repository (`doctor`),
and moving everything to and from a remote (`sync`). It stays thin. It
**delegates** stack scaffolding to the stack's own tool (`cargo init`,
`uv init`, `npm init`) [0029] and never wraps day-to-day commands: agents
and humans keep calling `cargo test`, `jj`, `ledger` and `issues` directly.
It also runs **agent jobs** (§8): an agent on one issue in a disposable
workspace, its result recorded and gated by deterministic code [0036].

## 1. Commands

```
atelier [--format F] [--dry-run] setup  [--machine-id <id>] [--harness H] [--model M] [--no-install]
atelier [--format F] [--dry-run] init   [--repo <dir>] [--stack <name>] [--name <name>]
                                        [--machine-id <id>] [-- <extra init args>]
atelier [--format F] [--dry-run] doctor [--repo <dir>] [--profiles]
atelier [--format F] [--dry-run] sync   [--repo <dir>] [--remote <name>] [--no-push]
atelier [--format F] run <issue> [--harness H] [--model M] [--base REV] [--prompt-file F]
                                 [--policy P] [--detach] [--keep-workspace] [--no-install]
                                 [--repo <dir>]
atelier [--format F] jobs [--all] [--issue I] [--repo <dir>]
atelier [--format F] jobs clean [--older-than AGE] [--repo <dir>]
atelier [--format F] wait [<job>…] [--any | --all] [--timeout S] [--repo <dir>]
atelier [--format F] logs <job> [--tail N] [-f] [--repo <dir>]
atelier [--format F] cancel <job> [--repo <dir>]
atelier [--format F] status [--since DATE] [--repo <dir>]
atelier [--format F] review [--group G] [--repo <dir>]
atelier [--format F] review show <cand> [--repo <dir>]
atelier [--format F] review stats [--since DATE] [--repo <dir>]
atelier [--format F] review prune [--mark M] [--yes] [--repo <dir>]
atelier [--format F] review check [--file F] [--repo <dir>]
atelier [--format F] review schema
atelier [--format F] land <cand> [--reason T] [--no-install] [--repo <dir>]
atelier [--format F] reject <cand> --reason T [--repo <dir>]
atelier [--format F] revise <cand> --reason T [--harness H] [--model M] [--prompt-file F]
                                    [--policy P] [--detach] [--keep-workspace] [--no-install]
                                    [--repo <dir>]
atelier [--format F] drain [--limit N] [--harness H] [--model M] [--policy P] [--no-install]
                           [--repo <dir>]
```

`land`, `reject`, `revise` and `review prune` decide (`docs/review-spec.md`
§4, §5); their formats are in `docs/review-spec.md` §4.1.

`review`, `review show` and `review stats` are read-only (formats in
`docs/review-spec.md` §4.1). `review check` validates `.atelier/review.toml` (`docs/review-spec.md` §2;
schema `docs/review.schema.json`, printed by `review schema`): exit 0 when
it is valid, 1 when it has problems (`{"file", "ok", "problems": [{"at",
"message"}], "review"}`; compact `problem <at> <message>` or `ok <mode>`).
An unreadable file is an `io` error.

- `--format human|json|compact` (`docs/cli-conventions.md`): default human on
  a terminal, else compact. `--json` is `--format json`. Compact lines are
  tab-separated, `-` for an empty field:

  | Command | Lines |
  |---------|-------|
  | `init` | `step status command\|- detail` per plan step, then `next <command>` per next step |
  | `doctor`, `setup` | `area check level detail fix\|-`, level `ok\|warn\|error` |
  | `sync` | `step status command detail` |
  | `doctor --dry-run` | one command per line (`init` and `sync` dry runs print their usual lines, status `todo`) |
  | `run`, `cancel` | `job outcome stage tree8\|- issue\|- summary` (`run --detach`: the job id) |
  | `drain` | per job `job <run's line>`, then `stop reason jobs landed` (reason `empty`, `limit`, `review`, `job`) |
  | `jobs` | `id issue harness model stage elapsed_s status` |
  | `wait` | as `run`, one line per job (`-` fields while it still runs) |
  | `jobs clean` | `kind name path`, kind `job`, `lost-job` or `workspace` |
  | `status` | ≤ 3 `ready short prio type title`, ≤ 5 `job id issue stage elapsed_s status`, `more-jobs N`, ≤ 3 `result id issue status summary`, ≤ 3 `warn class message`, ≤ 3 `cost issue usd jobs`, `cost-total usd jobs issues` |

  Status is the JSON status name (`todo`, `applied`, `already-done`,
  `skipped`, `warning`, `failed`). In compact, warnings go to stderr as
  `warning<TAB><class><TAB><message>` (classes `init`, `sync`,
  `not-overwritten`) and errors as `error<TAB><kind><TAB><message>; fix: <hint>`.

- `--json`: one JSON document on stdout. On error it carries
  `"error": {"kind", "message", "hint", "exit"}` next to whatever report the
  command produced (a partial `init` plan, the `sync` steps).
- `--dry-run`: print what would run and change nothing. `setup` reports
  what it would install and write; `init` prints its
  plan with each step's command; `doctor` lists the commands its checks run;
  `sync` lists its commands in order. `run`, `cancel`, `jobs clean`,
  `land`, `reject`, `revise`, `drain` and `review prune` refuse
  it (exit 4); the read-only job commands ignore it.
- Human output goes to stdout; errors go to stderr as
  `atelier: <message>` followed by `  fix: <hint>`. Every command's `--help`
  ends with examples.
- `--repo` defaults to the current directory (`init`) or the repository that
  contains it (`doctor`, `sync`; the nearest directory holding `.jj` or
  `.git`, not going up into a `GIT_CEILING_DIRECTORIES` entry).
- `init --machine-id` may come from `ATELIER_MACHINE_ID`, else from the
  user config (§9).

### Exit codes

| Code | Meaning (`error.kind`)                                              |
|------|---------------------------------------------------------------------|
| 0    | success (warnings allowed)                                          |
| 1    | `doctor` found at least one error                                   |
| 2    | usage error (clap)                                                  |
| 3    | `missing-tools`: a required tool is missing or outside its range   |
| 3    | also `missing-program`: a program a step or harness profile needs is not on `PATH` |
| 4    | `not-a-repo`, `environment`, `io`, `unsupported` (not possible on this machine; says why) |
| 5    | `unknown-stack`, `detect`, `invalid-profile`                        |
| 6    | `command-failed`, `tool-failed`: a step's command or library call failed |
| 5    | also `unknown-harness`, `invalid-harness`, `unknown-job`                |
| 7    | job outcome `gates-failed`: a required gate failed                      |
| 8    | job outcome `no-change`: the agent changed nothing                      |
| 9    | job outcome `failed` (agent error or timeout, a stage failed), or a lost job (`wait`) |
| 10   | job outcome `cancelled`                                                 |
| 11   | a review decision refused or not landed: `not-eligible`, `decided`, `conflict`, `gates-failed-after-rebase`, `rule-after-rebase` (`docs/review-spec.md` §4.1); `run` on a busy issue: `issue-busy` |
| 124  | `wait --timeout` expired                                                |

`run` exits with its job's code (`landed` is 0); `drain` with 0 when it
stopped for review, an empty queue or `--limit`, else with its last job's
code; `wait` with the highest code among the jobs
it waited for (0 if all passed gates). `cancel` exits 0 once the job is
finished.

### Finding tools

Every external program is looked up as `ATELIER_<NAME>` (upper case, `-` →
`_`; e.g. `ATELIER_GIT_BUG`), then, for git-bug only, `ISSUES_GIT_BUG`, then
`PATH`, resolved with the `which` crate before anything is spawned (so
`.exe`, `.cmd` and `PATHEXT` work the same as on unix), then in atelier's
**tool directories** [0044]: those `atelier setup` recorded (`tool_dirs` in
the user config, §9), then mise's shims directory (`$MISE_DATA_DIR/shims`,
else `%LOCALAPPDATA%\mise\shims` on Windows, `~/.local/share/mise/shims`
elsewhere) and cargo's bin directory (`$CARGO_HOME/bin`, else
`~/.cargo/bin`), where the installers put tools. Every child gets `PATH`
with the tool directories it lacks appended, so the gates and the agent
find them too. A shell opened before `setup` changed the user's `PATH`
works the same; `doctor`'s `which <tool>` says when a tool was found only
that way. A program that isn't found is `missing-program` (exit 3), naming
the program, what needed it (`atelier init` with a stack profile, a harness
profile) and where it was looked for, and saying to install it or open a
new terminal [0038]. Every
process atelier starts goes through one module (`exec`), and everything
`init` runs is written to `.atelier/init.log`.

## 2. Stack profiles

A stack is a folder `templates/stacks/<name>/`, embedded in the binary
[0030]. A folder with the same name under
`$XDG_CONFIG_HOME/atelier/stacks/<name>/` (default `~/.config`, on every OS)
**replaces** the built-in one wholesale; a new name adds a stack. Built-ins:
`rust`, `python`, `node`, `none`.

```
<name>/
  profile.toml        required
  mise.toml           required: the tool pins
  gates.toml          required: default gates, v1 (docs/gates-spec.md)
  review.toml         optional: review policy (docs/review-spec.md);
                      default: the `none` stack's
  agents/<name>.md    optional: stack instructions for agents
  files/**            optional: files copied to the project root
                      (`*.j2` rendered as templates, suffix dropped)
```

Any other file is an error. `profile.toml` is validated strictly (unknown
keys are errors):

```toml
name = "rust"                               # must equal the folder name
description = "Rust project managed with cargo"
init = ["cargo", "init", "--vcs", "none"]   # argv, never a shell string; [] = none
detect = ["Cargo.toml"]                     # relative paths; any one present = this stack
tools = ["gitleaks"]                        # each must be pinned in mise.toml
gitignore = ["/target"]                     # lines for .gitignore
job_env = { CARGO_TARGET_DIR = "{cache}/cargo-target" }  # optional: job variables (§8)
```

Rules:

- `init` must not create a repository or a `.gitignore`: atelier owns
  version control [0031]. Use the tool's "no VCS" flag.
- `init` runs only for new projects, through `mise exec --`, with
  user-supplied extra arguments appended.
- The profile's hash (`sha256:` over its file paths and contents) is stored
  in `project.toml`, so `doctor` can tell when a profile changed.

Every built-in stack has `files/.claude/settings.json`: the commands an
agent job may run (the stack's build, test and lint commands, read-only
jj and git, `gates show`/`check`, `gitleaks dir`), as Claude Code
`Bash(…)` permission rules. The built-in harness profiles pass it with `--settings`
and fail without it, so a user stack that replaces a built-in one needs its
own (`harness-spec.md`, "Permissions"; [0041]). Every built-in review
policy lists `.claude/**` in `always_human`.

Rust is the exception to "pinned in `mise.toml`": its toolchain is pinned by
`files/rust-toolchain.toml`, which rustup reads. mise's `rust` backend can't
express "use rustup's toolchain" (`docs/atelier-spike.md` §3).

pnpm and bun are not built-in stacks. Add them as user profiles; only
`npm init -y` is tested.

## 3. Project templates

`templates/project/` holds files every project gets: `AGENTS.md` (a routing
table), `CLAUDE.md` (only `@AGENTS.md`), `agents/{jj,issues,ledger,gates}.md`
and `.gitleaks.toml`. They are rendered with minijinja (strict: an undefined
variable is an error) with these variables:

| Variable           | Value                                                    |
|--------------------|----------------------------------------------------------|
| `project`          | `--name`, else the directory name                        |
| `stack`            | the profile name                                         |
| `atelier_version`  | this binary's version                                    |
| `tested_versions`  | tool name → tested range from `templates/tools.toml`     |
| `stack_agents`     | whether the profile has `agents/<stack>.md`              |
| `gates`            | the `default` policy's gates: `name`, `command` (or `builtin`), `required` |
| `policies`         | every policy name in the profile's `gates.toml`         |
| `ignored_dirs`     | the profile's `gitignore` directories, regex-escaped     |

The profile's `agents/<stack>.md` is copied as is, and `AGENTS.md` links it.
The profile's `gates.toml` is copied to `.atelier/gates.toml`, and its
`review.toml` to `.atelier/review.toml`. Profiles are validated with the
`gates` crate's rules (`gates check` without the machine checks) and the
review rules (`review check`, whose `auto.policy` must exist in the
profile's `gates.toml`). Every built-in review policy starts in `shadow`
mode [0040], and every built-in default gate policy has a `review-config`
gate (`atelier review check`), so `atelier` must be on the `PATH` gates
run with.

## 4. `init`

The directory is in one of three modes:

| Mode     | When                                                         |
|----------|--------------------------------------------------------------|
| `new`    | missing or empty (only `.git`/`.jj`), or an interrupted `new` run (below) |
| `adopt`  | has files but no `.atelier/project.toml`                     |
| `reinit` | has `.atelier/project.toml`                                  |

The stack is `--stack`, else `project.toml`'s stack (`reinit`), else
detected (`adopt`: exactly one profile's `detect` file must exist). `new`
requires `--stack`. A `--stack` different from `project.toml`'s is refused.

**Interrupted runs.** If a `new` run fails, the next run continues it as
`new` when `.atelier/init.log` ends with a failed `new` run, and the directory
holds nothing but `.git`, `.jj`, `.atelier/`, `mise.toml` and the profile's
`files/`. Steps already done are skipped as usual.

**Preflight.** Before anything is written, the machine checks of `doctor`
run. A missing or broken required tool stops `init` (exit 3); with
`--dry-run` it is reported as a warning instead. A required tool outside
its tested range is a warning; optional tools are left to `doctor`.

Steps, in order. Each checks its own state first and does nothing if it is
already done, so `init` can always be re-run.

1. **`mise.toml`.** Add the profile's pins that are missing, keeping
   comments and order. A tool already pinned to another version is
   **kept**, and reported as a conflict; atelier never changes a pin.
2. **Profile files** (`files/**`, e.g. `rust-toolchain.toml`).
3. **`mise trust`**, then **`mise install`**: only when `mise.toml` changed,
   is untrusted, or has missing tools.
4. **Stack init**: `mise exec -- <init…> [extra…]`, `new` mode only.
5. **Version control**: `jj git init --colocate` without `.jj`;
   `jj git colocation enable` when `.jj` exists without git; nothing when
   both exist. On Windows only, then `git config core.longpaths true` unless
   it is already true. Then jj's settings, in the repository's jj config
   (`jj config set --repo`), each only when no config level sets it (`jj
   config get`/`list` from the project, or from the temp directory before
   the repository exists, so another repository's settings don't count)
   [0044]: `user.name` and `user.email` from git's, so commits have an
   author (no git value either: a warning with `jj config set --user`), and
   `snapshot.max-new-file-size = "10MiB"`: jj's default, 1MiB, leaves
   larger new files (data sets) untracked. jj keeps a repository's config
   under the user's config directory, not in `.jj/`.
6. **`.gitignore`**: append missing lines under `# added by atelier`; never
   remove or reorder. atelier adds `mise.local.toml` and `.mise.local.toml`,
   then the profile's lines. **`.gitattributes`** likewise gets
   `* text=auto eol=lf`, so every checkout has LF line endings. Every file
   atelier writes has LF endings, on every OS [0038].
7. **Ledger**: `ledger init --machine <id>` (through the library) when the
   ledger isn't set up. The id is `--machine-id`, else
   `ATELIER_MACHINE_ID`, else the user config's `machine_id` (§9). Without
   one the step is a warning that gives the exact command; atelier never
   picks an id.
8. **Issues**: check git-bug and its identity (`issues init`, through the
   library). When there is no identity and the repository has none at
   all, create one from git's `user.name` and `user.email`
   (`git-bug user new --non-interactive -n <name> -e <email>`) [0043]. A
   repository that has identities (a clone) gets a warning to adopt one
   (`git-bug user adopt <id>`); no git user is a warning saying to set it.
9. **Templates** (§3). A file that exists with different content is never
   overwritten: atelier's version goes to `<file>.atelier-new` instead
   (`new`/`adopt`), or the file is left as it is (`reinit`).
10. **`.atelier/project.toml`** (below), then **`.atelier/init.log`**: one
    block per run that did something, with the time, each command and its
    exit code (`[exit 0] mise trust`, `[library ok] ledger init --machine m`)
    and each file written. Both files are committed.
11. **One jj change**: `jj commit -m "Initialise workshop (atelier <version>,
    stack <name>)"`, or `"Update workshop setup (…)"` in `reinit`. In `new`
    mode it holds everything; otherwise only the paths atelier wrote
    (`*.atelier-new` files are never committed). Nothing is pushed.
12. **Base bookmark** [0043]: jobs start from `[jobs] base` (default
    `main`) and read their gate policy from it, so it must hold the setup.
    After the change of step 11 (`@-`): `jj bookmark set <base> -r @-` when
    the bookmark doesn't exist and the repository has no bookmarks at all
    (a new project), or when it is the change's parent (an adopted
    project: it moves forward). Otherwise a warning with the commands
    (rebase the change onto the bookmark, then move it); atelier never moves
    a bookmark sideways. With nothing to commit, the step only checks
    (read-only, `--ignore-working-copy`) that the bookmark exists and has
    `.atelier/project.toml`, and warns if not. This step runs after the
    change, so it isn't in `init.log`.

A run with nothing to do makes no change, writes no log, and exits 0.

**Next steps.** After a run (and with `--dry-run`), `init` lists what to do
next: the fix for each warning among the ledger, issues and bookmark
steps, `atelier setup --harness <name>` when `atelier run` has no default
harness (neither `[jobs] harness` nor the user config's), then filing an
issue and running a job. JSON: `"next": [..]` in the plan; human: a
`next:` block; compact: `next <command>` lines.

### `.atelier/project.toml`

```toml
# Written by `atelier init`. …
version = 1
stack = "rust"
atelier_version = "0.1.0"
initialized = "2026-12-18"
private_paths = ["~/Documents/family-tree"]   # optional, by hand: see below

[profile]
source = "builtin"          # or "user"
hash = "sha256:…"
```

**`private_paths`** [0046] (optional, written by hand) lists files or
directories no agent job may read or edit: each absolute or starting with
`~/` (`HOME`, else `USERPROFILE`). A relative path is an error. The file is
shared, so a path that isn't absolute on this machine (a Windows path on
Linux) is skipped with a warning. `atelier run` refuses (`invalid-harness`)
a harness profile without `private_path_args`; otherwise `prepare` resolves
the paths into `job.json` (`private_paths`) and the agent stage passes them
to the agent as the profile's deny rules, covering each path and
everything under it (`harness-spec.md`, "Private paths"). The rules steer
the agent's own file tools; a command the project allows (`cargo test`)
could still read the path, and only `sandbox.wrap` isolates. A denied
attempt is a permission denial in the agent's output (`out.log`).

## 5. `doctor`

Read-only. Four groups of checks, each `ok`, `warn` or `error`, with a fix
for anything not ok. Exit 1 if any check is an error.

- **machine**: each tool in `templates/tools.toml` is found and its version
  (the first `N.N[.N]` in its version output) is in the tested range.
  Required: jj, git, git-bug, mise, ledger, issues, gates, gitleaks.
  Optional (warn): difftastic, ripgrep, fd, ast-grep.
- **config**: the user config (§9): `machine_id` and `jobs.harness` set
  (warnings otherwise, with the `atelier setup` command), the harness a
  known profile (an error otherwise), and `jobs.model` when set. An
  unreadable or invalid file is an error.
- **repo** (when in a repository): jj colocated with git; ledger initialised;
  a git-bug identity; `mise.toml` trusted and its tools installed;
  `project.toml` readable, its profile still present, from the same source,
  with the same hash; with `private_paths`, `private paths`: each absolute
  and existing here (warnings), and the default harness (`[jobs] harness`,
  else the user config's) passing every one to its agent (an error when
  its profile has no `private_path_args`, so `run` would refuse it; a
  warning when there is no default harness to check).
- **profile**: each init flag of the stack in use still appears in
  `mise exec -- <tool> <subcommand> --help` (`--profiles`: every profile).
  Tools are not auto-installed for this check.
- **system** ("This machine") [0038]: the OS and architecture; whether
  `run --detach`, `cancel` and process trees work here and how (process
  groups and signals, or Job Objects), or why not; per harness profile,
  whether its sandbox is usable (`sandbox <name>`: an empty `wrap`, a
  missing wrapper program or an unreachable `sandbox.host_root` is a
  warning with the reason); long paths (on Windows, git's `core.longpaths`
  and the OS's `LongPathsEnabled`); and where `which` resolves every tool
  (`which <tool>`: an error for a required tool). Capabilities that are
  unavailable are warnings, never silently skipped.

## 6. `sync`

Fixed order, stopping at the first failure [0032]:

1. `jj git fetch --remote <r>`
2. `git-bug pull <r>`, skipped when `git ls-remote <r>` lists nothing (git-bug
   fails on an empty remote)
3. `ledger sync --remote <r>` (through the library)
4. `git-bug push <r>`, unless `--no-push`
5. `jj git push --remote <r>`, unless `--no-push`

`--no-push` skips the two pushes, but `ledger sync` still pushes the ledger
refs: that is what ledger sync is (ledger-spec). Bookmarks that aren't
tracked on the remote aren't pushed by `jj git push`; `sync` lists them as a
warning with the `jj bookmark track <b> --remote <r>` command and never
tracks them itself. Works with any git remote, including a local path.

## 7. Libraries or processes

`ledger` and `issues` are called through their library crates
(`ledger::commands`, `issues::api`): same code as the CLIs, typed errors, no
version skew between binaries. They are still logged as the equivalent CLI
command. jj, git, git-bug and mise are always subprocesses (git-bug only
through its CLI, as `issues` does).

## 8. Jobs

A job runs one agent on one issue. Every step is deterministic code; the
agent only edits files in its workspace [0036]. Runtime files:
`docs/runtime-spec.md`. Harness profiles: `docs/harness-spec.md`.

### Stages

1. **prepare**: `preflight` hook (does nothing yet; the place for budget and
   policy checks), resolve the harness and its version (the `harness` key),
   resolve `--base` to a commit, read the issue (it must be open),
   `jj workspace add --name <job-id> -r <base> -m "atelier job <id>: <title>"`
   at the workspace path, then mark the issue `doing` (`issues start`).
2. **prompt**: render `.atelier/prompts/issue.md`, else the built-in
   `templates/prompts/issue.md` (minijinja; the issue, its comments and
   relations, the job, the base), append `--prompt-file`, write `prompt.md`.
3. **agent**: run the harness invocation in the workspace, output appended to
   `out.log`, killed after the harness's `timeout_s` with its whole process
   tree (a process group on unix, a Job Object on Windows; `proctree` crate,
   ADR 0038), after a 5 s graceful stop (SIGTERM, Ctrl-Break). After a
   normal exit, leftover processes in its tree are killed too. Exit ≠ 0 or timeout: `failed`. Usage is parsed
   from the output by the harness's parser.
4. **snapshot**: `jj util snapshot` in the workspace, re-describe the change if
   the agent changed its description. A tree equal to the base's: `no-change`.
5. **record**: `ledger record` of the candidate (through the library), group
   `bug:<short>`, with meta `harness`, `model`, `base`, the usage keys,
   `duration_s`, `prompt` (the rendered prompt, as a blob) and `job`.
6. **gating**: `gates run --cand <tree> --workspace <path> [--policy P]
   --format json` (`docs/gates-spec.md`, Runner contract); `gates` reads the
   policy from the job's base commit, recorded as `base` [0039]. Exit 0:
   `gates-passed`; 1: `gates-failed`; anything else, or JSON that doesn't match, is a stage
   failure (`failed`). `gates` is found like every tool (`ATELIER_GATES`, then
   `PATH`); if it isn't installed the job fails with a hint.
7. **review**: only when gates passed (`docs/review-spec.md` §4, §4.2). The
   issue goes to `state:review`; when the base's review policy enables it,
   the reviewer pass runs (`docs/review-spec.md` §3.1); the rule's verdict
   on the candidate goes to
   `result.json` (`review`). In `auto` mode with verdict `auto` the rule
   lands it (`atelier land`, decided by `rule`): outcome `landed`, the issue
   closed. A land that doesn't happen (conflict, gates or rule after the
   rebase) leaves the candidate waiting, with `review.not_landed`. Nothing in
   this stage fails the job; problems are warnings.
8. **finish**: always runs. Mark the issue back to not-doing (`issues stop`)
   unless the review stage moved it on,
   forget and delete the workspace unless `--keep-workspace` or the job
   `failed` (kept for inspection), write `result.json`.

The cancel flag is checked between stages and during the agent; a cancelled
job still runs `finish`.

### Commands

- `run` refuses (exit 11, `issue-busy`) an issue that is `state:doing` or
  `state:review`, or that has an undecided candidate whose gates passed
  (one candidate per issue, `docs/review-spec.md` §4.2).
- `run` blocks and prints the result; progress lines (`prepare…`) go to stderr
  in human and compact output. `--detach` prints only the job id and
  leaves a background process (`atelier __job-exec <id>`, internal) to run
  the stages, detached from the terminal: its own session on unix; on
  Windows no console window, its own process group, and the named Job
  Object `atelier-<job-id>`.
- `jobs` lists running and lost jobs (`--all`: finished too).
  `jobs clean` deletes finished job directories older than `--older-than`
  (`30m`, `12h`, `7d`; default 0: all) with their kept workspaces, finishes
  lost jobs as `failed` and removes them likewise, and forgets and deletes
  any other job workspace whose job directory is gone.
- `wait` with no ids waits for every running job. `--any` returns when one
  is done. A lost job counts as done.
- `logs` prints `out.log`; `-f` follows it until the job is done.
- `cancel` writes the job's `cancel` file, which the job checks between
  stages and while the agent or gates run, then asks the job process to
  stop (SIGTERM on unix; Ctrl-Break on Windows, sent by the internal
  `atelier __ctrl-break <pid>` helper, for detached jobs). The job stops the
  agent's tree and finishes as `cancelled`. If it hasn't finished within
  the grace period, `cancel` kills the job's trees (SIGKILL to the groups;
  `TerminateJobObject` on Windows, whether or not the Ctrl-Break arrived)
  and finishes it itself.
- `drain` [0048] runs ready issues one at a time, in `issues ready` order,
  each as a foreground `run` (same stages, same defaults; `--harness`,
  `--model`, `--policy` apply to every job). Each job resolves `[jobs]
  base` when it starts, so it starts from the tip the previous one landed
  on. It goes on while jobs end `landed` (the rule, in `auto` mode), and
  stops when a candidate waits for a human (`gates-passed`: reason
  `review`), when a job ends `gates-failed`, `no-change`, `failed` or
  `cancelled` (reason `job`), after `--limit N` jobs (`limit`), or when no
  ready issue is left that it hasn't run (`empty`; an issue is run at most
  once per drain). An issue `run` refuses as busy is skipped. JSON:
  `{"jobs": [result], "stopped", "skipped": [issue]}`; human: each job's
  result, then a summary line with what to do next.
- `status` is the "what now" view, under ~15 compact lines: ready issues,
  running jobs, recent results, warnings (unsandboxed harness, lost jobs),
  then what the agents cost [0050]: per issue (most expensive first) and
  in total, from `--since DATE` on (default: all). Costs come from the
  ledger's records (`cost_usd` on candidates of `bug:<issue>` groups) and,
  for jobs that recorded nothing (an agent failure, no change), from
  their `result.json` while it is still in the runtime directory; a job
  counts once; a reviewer pass (review-spec §3.1) is one more run of its
  job, counted from `result.json`. A cost the agent didn't report counts
  as nothing. JSON:
  `"costs": {"cost_usd", "jobs", "issues": [{"issue", "cost_usd",
  "jobs"}], "since"}` (`null` when the ledger can't be read: a warning).

An unsandboxed harness (empty `sandbox.wrap`) is allowed but warned about:
on stderr at `run` (and in its JSON `warnings`) the first time it runs in a
project, remembered in the runtime directory (`notices/`, runtime-spec.md);
on every job in `events.jsonl` and `job.json` (`sandboxed`), in `status`
while it runs, and in `doctor`'s `sandbox <name>` check [0044].

### Job environment

The agent runs with atelier's environment minus the harness's `env_remove`
(except `env_keep`), plus the job variables (below) unless the harness is
sandboxed, plus the harness's `env` (harness-spec.md). The built-in Claude
Code profile drops a parent agent session's `CLAUDE*` and `ANTHROPIC*`
variables, so `atelier run` works from inside one [0044].

**Job variables** [0045] come from the stack profile's `job_env`, then the
project's `[jobs] env` (which wins per variable). `{cache}` in a value is
the project's cache directory, `<git-common-dir>/atelier/cache` (shared by
every workspace, never synced, safe to delete). A variable already set in
atelier's environment is left out: the environment wins. They are resolved
when the job is created, stored in `job.json` (`env`), and given to the
gates and, when its harness is not sandboxed, to the agent. A sandboxed
worker doesn't get them, because only its profile knows what the sandbox
can reach; its profile's `env` can set them. The rust stack sets
`CARGO_TARGET_DIR = "{cache}/cargo-target"`, so jobs share one build
directory instead of each starting cold; concurrent jobs then wait on
cargo's lock rather than building twice.

### `[jobs]` in `.atelier/project.toml`

```toml
[jobs]
harness = "claude-code-default"           # default --harness, before the user config's
                                          # (§9); no built-in default
base = "main"                             # default --base
workspaces = "../{repo}-ws/{job_id}"      # workspace path, relative to the repo root;
                                          # a profile's sandbox.workspace_root wins
env = { CARGO_TARGET_DIR = "{cache}/t" }  # job variables, over the stack's job_env
```

All optional. `atelier init` never writes this table.

### `[install]` in `.atelier/project.toml`

The project's own install step [0049]: what rebuilds and installs the
app it ships, so the installed copy never falls behind the base.

```toml
[install]
argv = ["cargo", "install", "--locked", "--path", "app"]  # on every OS without its own
windows = ["pwsh", "-NoProfile", "-File", "scripts/install.ps1"]   # instead of argv on Windows
unix = ["sh", "scripts/install.sh"]                       # instead of argv on Linux, macOS
timeout_s = 1800                                          # default 1800
```

- Optional, written by hand; unknown keys are errors. Commands are argv,
  never a shell string, and run through `exec` like every process.
- It runs after every successful `land` (`docs/review-spec.md` §5.1 step
  8), so also after a land the rule makes in a job (`run`, `drain`): from
  the repository root, once the working copy is the landed commit (an
  empty change on it). When it isn't (a change with content stayed on the
  old tip), the step is `skipped` with a warning saying to run it by hand.
- Output goes to `<git-common-dir>/atelier/runtime/review/install.log`,
  after a `== atelier: install at <commit> (<time>): <command>` line. A
  failure (exit ≠ 0, timeout) is a warning; the land stays.
- `--no-install` on `land`, `run`, `revise` and `drain` skips it (a job
  stores it as `spec.no_install`).
- With no command for this OS, the step is `skipped` with a warning.

### Platforms

Every command works on Linux, macOS and Windows [0038]. The differences are
in `crates/proctree` and `crates/winproc` (runtime-spec.md, "Platforms").
If something can't work on a machine (no Job Objects, say), the command
fails with `unsupported` (exit 4) saying why; `atelier doctor` reports it
under "This machine".

## 9. `setup` and the user config

`atelier setup` makes a machine ready; it needs no project and can be
re-run. The installers run it last:

- `scripts/install.ps1` (Windows PowerShell 5.1 and PowerShell 7): checks
  for cargo and git; installs mise with winget if it is missing and adds
  mise's shims directory to the user `PATH`; installs the five binaries
  with `cargo install --locked`, from the checkout it is in (`--path`) or,
  run on its own (`irm … | iex` style), from the git repository (`--git`);
  then `atelier setup` with `-MachineId`, `-Harness`, `-Model`,
  `-NoInstall` (no winget, no `PATH` change, `setup --no-install`) and
  `-DryRun` passed on.
- `scripts/install.sh` (unix, or Git Bash): the five binaries from a
  checkout, then `atelier setup` with the arguments after `--`. mise is a
  prerequisite.

`setup` itself reports doctor-style checks (`doctor`'s formats), exit 1 if any is an
error, in three areas:

1. **tools**: every required tool of `templates/tools.toml`. One that is
   missing or outside its tested range and has a `mise` spec there (jj,
   git-bug, gitleaks: the repository's `mise.toml` pins) is installed with
   `mise use -g <spec>`, then checked again. Installed but still not
   runnable means mise's shims aren't on `PATH`: a warning saying so. The
   others (git, mise itself, ledger, issues, gates) are reported with
   their install hint. `--no-install` only reports.
2. **config**: applies `--machine-id`, `--harness` and `--model` to the
   user config, records the tool directories (the directory of every tool
   of `templates/tools.toml` that resolves, then mise's shims and cargo's
   bin directories if they exist) as `tool_dirs`, and writes it if
   anything changed; then reports its values
   as `doctor` does. An unknown `--harness` or a `--model` without any
   harness is an error and writes nothing. atelier never picks a machine
   id or a harness: a missing one is a warning with the command (the
   machine id hint suggests the host name).
3. **harness**: the configured harness's `version_cmd` runs (its
   `harness` key, else an error: install and log in to the agent CLI),
   and whether it is sandboxed (`doctor`'s sandbox check).

The **user config** is `$XDG_CONFIG_HOME/atelier/config.toml` (else
`~/.config/atelier/config.toml`; `HOME`, or `USERPROFILE` on Windows),
next to the user's `harnesses/` and `stacks/` [0042]. It holds what
belongs to the machine, not to a project:

```toml
machine_id = "desk"                  # init's --machine-id default
tool_dirs = ["C:/Users/me/AppData/Local/mise/shims"]  # written by setup: searched after PATH
[jobs]
harness = "claude-code-default"      # run's --harness default, after project.toml's
model = "sonnet"                     # run's --model default, with that harness only
```

All optional; unknown keys are errors. `setup` edits it in place, keeping
comments and other lines. Precedence: a flag (or `ATELIER_MACHINE_ID`),
then `.atelier/project.toml` `[jobs]`, then the user config, then the
harness's `default_model`. `jobs.model` applies only when the harness in
use is `jobs.harness`, because model names belong to an agent CLI.

## 10. Out of scope, planned

- **Template upgrades**: re-rendering templates for a newer atelier with a
  three-way merge. Today `reinit` only adds what's missing.
- **Multiple stacks** in one project.
- **pnpm/bun** built-in profiles (user profiles work today).
