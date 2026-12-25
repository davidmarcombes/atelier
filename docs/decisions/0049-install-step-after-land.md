# 0049. An optional install step runs after each land

- Status: Proposed
- Date: 2026-12-25

## Context
After each rameau land the installed app fell behind `main` until someone
ran `scripts/install.ps1` by hand (docs/todo.md item 5). With `drain` and
auto mode landing several changes in a row, nobody is there to run it.
Install commands differ per OS, and some take minutes.

## Decision
- `.atelier/project.toml` may have an `[install]` table: `argv`, optional
  per-OS `windows` / `unix` that replace it, and `timeout_s` (default
  1800). Argv only, run through `exec`.
- `land` runs it after a successful land (human or rule, so also inside
  `run` and `drain`), from the repository root, only when the working copy
  is the landed commit (ADR 0048 moved it there). Otherwise it is skipped
  with a warning: atelier doesn't build from a tree that isn't the tip.
- Output goes to `runtime/review/install.log`. A failure or timeout is a
  warning and `landed.install.status = "failed"`; the land is never undone.
- `--no-install` on `land`, `run`, `revise` and `drain` skips it.
- The command is read from the working copy's `project.toml` at the new
  tip. A candidate can only change it through `.atelier/**`, which every
  built-in review policy keeps for humans.

Proposed by the agent from the todo list.

## Consequences
- Landing takes as long as the install; `drain` waits for it between jobs.
- The install runs code from the landed tree as the user, like the gates
  and the agent already do; it is not sandboxed.
- A project with a non-empty working copy on the old tip gets no install
  until the human moves it and runs the command.
