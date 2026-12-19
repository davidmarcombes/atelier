# 0041. Agent jobs run the commands the project allows

- Status: Proposed
- Date: 2026-12-20

## Context
The built-in harness ran Claude Code with `acceptEdits` and no allowed
commands, so a job's agent could edit but never build or test, and the
gates found its mistakes only afterwards. The commands worth allowing depend
on the stack, not on the agent CLI. Claude Code ignores a project's
`.claude/settings.json` permissions in a directory nobody has trusted, and a
job workspace is always new (`jobs-spike.md` §6). On this Windows machine
there is no container runtime; the user chose to run agents natively with an
allowlist rather than in WSL.

## Decision
- Every built-in stack writes `.claude/settings.json` with allow rules for
  its build, test and lint commands, read-only jj and git, `gates show` and
  `gates check`, and `gitleaks dir`, as `Bash(…)` rules. The same file
  serves the user's interactive sessions.
- The built-in Claude Code profiles pass it with
  `--settings {workspace}/.claude/settings.json`, and refuse with
  `--disallowedTools` what atelier does itself (`ledger`, `issues`,
  `atelier`, `gates run`, git-bug, `git push`/`commit`, `jj git`,
  `jj bookmark`, `jj workspace`) and the whole `PowerShell` tool, whose
  rules only match exactly, so the worker uses `Bash` on Windows too.
  Everything else is refused.
- `.claude/**` is `always_human` in every built-in review policy.
- `claude-code-default` keeps its name: no candidate has been recorded with
  it yet, so no stats mix two configurations.

## Consequences
- Agents can check their own work, so more jobs should end `gates-passed`.
- The list steers; it doesn't isolate. Allowed commands such as `cargo test`
  run agent-written code as the user. Isolation stays `sandbox.wrap`, and
  the unsandboxed warning stays.
- A project without `.claude/settings.json` (older projects, user stacks
  that replace a built-in one) fails at the agent stage with `Settings file
  not found`; `atelier init` on the project adds the file.
- Passing the project's file with `--settings` bypasses Claude Code's trust
  prompt for that repository: running `atelier run` on it is the trust.
