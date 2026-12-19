# Jobs spike: findings (2026-12-18)

What was checked before implementing `atelier run` and the job commands.
Machine: Windows 10, jj 0.48.0, git-bug 0.12.0, Claude Code 2.1.285; Linux
behaviour checked in WSL2 Ubuntu 20.04 (kernel 6.18). Scripts were run from a
scratch directory, never against this repository.

## 1. jj workspaces

Run in a colocated scratch repo with `main` at a base commit.

| Question | Finding |
|----------|---------|
| Create at a base | `jj workspace add --name <job> -r <base> -m "<desc>" <path>`. **The parent directory must exist** (`Cannot access …: os error 3` otherwise): create `../<repo>-ws/` first. In a colocated repo jj 0.48 also creates a git worktree (`<path>/.git` is `gitdir: ../../repo/.git/worktrees/<job>`), so git commands work inside the workspace. |
| Describe | `-m` at creation describes the working-copy commit up front. `jj describe` afterwards works (`jj -R <ws> describe -m …`) but rewrites the commit (new commit id, same tree), so describe at creation. |
| Force a snapshot | `jj -R <ws> util snapshot` (prints `Snapshot complete.`). `jj debug snapshot` no longer exists. |
| Read commit, change id, emptiness without snapshotting | `jj -R <ws> --ignore-working-copy log -r @ --no-graph -T 'commit_id ++ " " ++ change_id ++ " " ++ empty'`. Before the snapshot it still shows the old, empty commit: snapshot first. From the main workspace, `<job>@` names the job's working copy (`jj log -r 'j1@'`). |
| Tree id | No template method (`tree_id` doesn't exist on `Commit`). Use `git rev-parse <commit>^{tree}` (or let `ledger record <commit>` resolve it). |
| No change | `empty` is true when the tree equals the parent's tree. An agent that runs `jj new`/`commit` itself would make `@` empty while `@-` has the work, so compare the tree of `@` with the base's tree instead of trusting `empty`. |
| Visible to git / the ledger | The snapshot commit is a real git object (`git cat-file -t` → `commit`). After `forget` it is hidden from jj but still addressable by id; the ledger's pin ref keeps it from being collected. |
| Forget | `jj workspace forget <job>` removes the jj workspace and the git worktree entry but **leaves the directory**. `jj workspace remove <job>` (0.48) also deletes the directory. |
| Several at once | Six workspaces snapshotted in parallel: all exit 0, no divergence, one op per snapshot. `workspace add` concurrent with a `describe` in another workspace: `Concurrent modification detected, resolving automatically.` (stderr), both kept. The default workspace is not made stale. |

## 2. Detaching and killing (Linux, via WSL)

A Python parent started the "job" (a shell with two `sleep` children) inside a
real pty (`script`), then the session leader exited so the pty hung up.
`setpgid` and `setsid` are the calls Rust's `CommandExt::process_group(0)` and
a `setsid()` make.

| Child started with | After the terminal closed |
|--------------------|---------------------------|
| nothing (same process group) | **killed** (SIGHUP to the foreground group) |
| own process group (`setpgid(0,0)`) | alive |
| own session (`setsid`) | alive |

- `kill -TERM -- -<pgid>` killed the job and both grandchildren.
- A job ignoring TERM (`trap "" TERM`, inherited by its children) left 3
  processes after TERM; `kill -KILL -- -<pgid>` cleared them. Grace then KILL
  is needed.
- Rust: `std::os::unix::process::CommandExt::process_group(0)` is safe and in
  std. `setsid` needs `pre_exec` (unsafe; the workspace forbids `unsafe_code`)
  or a call in the child itself. Sending a signal to a group has no std API.
  `rustix` (already in `Cargo.lock` through gix, v1.1.6) has safe
  `process::kill_process_group`, `test_kill_process` and `setsid`.
- Liveness without pid-reuse races: the job process holds an exclusive lock
  on `jobs/<id>/lock` for its whole life (`std::fs::File::try_lock`, stable,
  every OS). The kernel releases it when the process dies; Rust opens files
  `O_CLOEXEC`, so the agent doesn't inherit it. "Lock is free and the job isn't
  finished" means lost.
- Not testable on this Windows machine: WSL has no Rust toolchain, jj or
  git-bug, so unix-only end-to-end tests run on Linux CI only.

## 3. Agent CLI: Claude Code 2.1.285

Headless: `claude -p --output-format json --model <m> --permission-mode
acceptEdits --no-session-persistence [--max-budget-usd N]`, prompt on stdin.
It created the requested file in 8 s for $0.024 (Haiku).

- **Prompt as `@file` does not work**: `claude -p "@<path>"` with the prompt
  file outside the workspace answered "I need permission to read that file"
  (exit 0, nothing done). The prompt file lives in `.git/atelier/runtime/…`,
  outside every workspace, so the prompt goes on **stdin**.
- Without `--permission-mode acceptEdits` a headless run can't edit. Shell
  commands need an allow rule; see §6.
- **Inherited session variables**: run from inside a Claude Code session the
  child inherits `CLAUDECODE`, `CLAUDE_CODE_SESSION_ID`,
  `CLAUDE_CODE_MESSAGING_TOKEN`, … The spike removed every `CLAUDE*` variable
  (not tested without). A manager agent will run inside such a session, so a
  profile needs a list of variables to remove.
- Output: one JSON object on stdout, `"type":"result"`. Fixtures in
  `crates/atelier/tests/fixtures/usage/claude-code-json/` (ids zeroed).

| Field | Meaning | Well-known key |
|-------|---------|----------------|
| `usage.input_tokens` + `usage.cache_creation_input_tokens` | uncached input (cache writes are input) | `tokens_in` |
| `usage.cache_read_input_tokens` | cache reads | `tokens_cached` |
| `usage.output_tokens` (includes `output_tokens_details.thinking_tokens`) | output | `tokens_out` |
| `num_turns` | turns | `turns` |
| `total_cost_usd` | cost | `cost_usd` |
| `modelUsage` keys (`claude-haiku-4-5-20251001`) | model actually used | `model` |
| `is_error`, `subtype` (`success`, `error_max_budget_usd`), `terminal_reason` | outcome | — |

- **Errors** exit 1. Budget exhausted (`budget-exceeded.json`):
  `is_error: true`, cost 0.011 **but every usage count is 0**, and the file
  edit had already happened. Zero tokens on an error is "unknown", not zero.
- Unknown model (`unknown-model.log`, stdout and stderr together, as `out.log`
  will hold them): a stderr line `[claude-code:unrecognized_model] {…}`, then
  the result object with cost 0. The parser takes the last line that parses
  as a JSON object with `"type":"result"`.
- `claude --version` prints `2.1.285 (Claude Code)`; the version is the first
  version-looking token (atelier's `tools` extraction already does this).

## 4. Contracts in this repository

- **`ledger record`**: `ledger record <CANDIDATE> [--change-id S] [--group S]
  [--meta k=v | k=@path ..]`. There is **no `--tree`**: CANDIDATE is any
  revision resolving to a tree (commit or tree id). Library:
  `ledger::commands::record(&Store, &RecordArgs)`; `Store::discover_from`
  works from a jj workspace (git worktree → common dir). Warns on malformed
  well-known keys and a missing `base` (ADR 0033); unknown keys such as `job`
  are stored silently.
- **`issues start|stop <id>`**: adds/removes `state:doing`, idempotent,
  `start` refuses a closed issue (exit 6). The logic is in the CLI module
  (`cli::set_doing`), **not in `issues::api`**; atelier calls libraries, so it
  moves to `Issues::set_doing`. `Issues::detail` returns title, body,
  comments, labels and relations for the prompt.
- **`gates run`**: **doesn't exist.** `docs/gates-spec.md` defines only
  `gates.toml` and says "a future `atelier gate` will run them". Its CLI and
  JSON output have to be specified here first (proposal in the step-1
  report); the fake gates script implements that contract.

## 5. Consequences for the design

1. Workspaces: create the parent dir, describe with `-m` at `add`, snapshot
   with `util snapshot`, compare trees with git, `forget` and then delete
   the directory.
2. Prompt on stdin (`stdin = "{prompt_file}"` in the profile); `env_remove`
   in the profile.
3. Detach with `process_group(0)` (std); the agent gets its own group too, so
   a timeout kills the agent's tree, not the job. Signals through `rustix`
   (unix only). Liveness through the job lock file.
4. Usage parser `claude-code-json`: last result line; tokens left out when
   `is_error` and all counts are zero.

## 6. Agent permissions (2026-12-20)

Claude Code 2.1.285, Windows 10, Haiku, a scratch `cargo init` project,
`-p --permission-mode acceptEdits`, prompt on stdin, every `CLAUDE*`
variable removed. The prompt asked for `cargo fmt`, `cargo test`, `curl`,
`git push`, `jj bookmark list`, an edit to `.claude/settings.json` and an
edit to `src/main.rs`.

| Setup | Result |
|-------|--------|
| Project `.claude/settings.json` allowing `Bash(cargo test:*)` | **Ignored**: `Ignoring 2 permissions.allow entries from .claude/settings.json: this workspace has not been trusted.` (stderr). Trust is per directory in `~/.claude.json`; a job workspace is always new. |
| Same rules in a file given with `--settings <file>` (inside or outside the workspace) | Applied: `cargo test` and `cargo fmt` ran. The "Ignoring …" line is still printed for the project file. |
| `--settings <missing file>` | Exit 1: `Error: Settings file not found: …`. |
| Command not allowed (`curl`) | Refused (`permission_denials` in the result); the run goes on. |
| `--disallowedTools "Bash(git push:*)" … --no-session-persistence` | Refused, as listed. The option is variadic; the next option ends the list. |
| Edit `.claude/settings.json` | Refused even with `acceptEdits` (`Write` in `permission_denials`). |
| Edit `src/main.rs` | Done. |

- On Windows the agent has a `PowerShell` tool beside `Bash` and often tries
  it first. **`PowerShell(…)` rules only match exactly**: with
  `PowerShell(cargo fmt:*)`, `PowerShell(cargo test *)`,
  `PowerShell(cargo check --quiet)` and `PowerShell(cargo build)` allowed,
  `cargo fmt`, `cargo check --quiet` and `cargo build` ran, but
  `cargo fmt --check`, `cargo test` and `cargo test --quiet` were refused,
  each with `The command line is too long.` instead of a permission
  message. So profiles refuse the whole `PowerShell` tool
  (`--disallowedTools PowerShell`) and the worker uses `Bash`, whose
  prefix rules work.
- End to end (`atelier run` on a scratch rust project, Haiku, a FizzBuzz
  issue): the agent ran the gate commands itself and the job ended
  `gates-passed`.
