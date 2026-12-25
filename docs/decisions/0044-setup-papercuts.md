# 0044. Setup papercuts: jj settings from init, tool directories, the agent's environment, one unsandboxed warning

- Status: Proposed
- Date: 2026-12-25

## Context
The rameau trial (`docs/trial-rameau.md` items 6, 9, 10, 14) hit four
setup problems. `init` made a git-bug identity from git's but left jj
without one, so commits had no author, and jj's 1MiB limit on new files
silently left a 6 MB data file untracked. `atelier run` from inside a
Claude Code session needed a wrapper to drop the session's `CLAUDE*` and
`ANTHROPIC*` variables. A shell opened before the installer changed the
user's `PATH` found neither mise nor the tools it installs. And every job
printed "NOT sandboxed", a known, accepted gap, until it was noise.

## Decision
- `init` sets `user.name` and `user.email` from git's, and
  `snapshot.max-new-file-size = "10MiB"`, in the repository's jj config,
  each only when no jj config level (environment included) sets it. Read
  from the temp directory before the repository exists, so another
  repository's settings don't count. Idempotent, like every init step.
- Tools are looked up on `PATH`, then in atelier's tool directories:
  `tool_dirs` in the user config, which `atelier setup` records (the
  directory of every tool it resolves, mise's shims and cargo's bin
  directories), then mise's shims and cargo's bin directories as those
  tools define them. Children get `PATH` with the missing tool directories
  appended (never prepended: the user's order wins). A tool still not
  found is an error saying to install it or open a new terminal.
- Harness profiles get `env_keep`, exceptions to `env_remove`. The
  built-in Claude Code profile removes `CLAUDE*`, `ANTHROPIC*` and
  `MCP_CONNECTION_NONBLOCKING`, and keeps `CLAUDE_CONFIG_DIR` and
  `CLAUDE_CODE_GIT_BASH_PATH`. It keeps its name: outside an agent session
  these variables aren't set, so what the agent does doesn't change.
- `run` prints the unsandboxed warning the first time a harness runs in a
  project (a marker in `runtime/notices/`). Every job still records it as
  an event, `status` and `doctor` still show it.

## Consequences
- `init` then `atelier run` works in a fresh shell, and from inside an
  agent session, with no wrapper.
- `init` writes jj config outside the repository: jj keeps a repository's
  config under the user's config directory (`APPDATA` on Windows). Tests
  point that directory into their temp dir.
- Someone who configures Claude Code through `ANTHROPIC_*` variables (API
  key, Bedrock, Vertex, a proxy) must copy the profile and list them in
  `env_keep`, or the agent fails to authenticate (visible in `out.log`).
- The warning is easier to miss after the first time; `doctor` is where
  to look. Deleting the runtime directory shows it again.
- A tool directory recorded by `setup` that later disappears is skipped.
