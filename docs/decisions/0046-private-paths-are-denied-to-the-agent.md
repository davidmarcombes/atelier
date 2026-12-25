# 0046. Private paths are denied to the agent

- Status: Proposed
- Date: 2026-12-25

## Context
rameau must never read the real family tree on the developer's disk; the
rule lived only in its `AGENTS.md`, and nothing stopped an agent from
reading the folder (`docs/todo.md` item 4). The paths are the user's, not
the stack's, and the way to deny them is the agent CLI's own (Claude Code
permission rules). ADR 0036 keeps agent CLI names and formats out of
atelier's code; ADR 0041 already refuses commands through the profile's
`--disallowedTools`.

## Decision
- `.atelier/project.toml` gets `private_paths`: absolute or `~/` paths.
  A relative one is an error; one that isn't absolute on this machine is
  skipped with a warning (the file is shared across OSes).
- Harness profiles say how to deny one path: `private_path_args` with
  `{path}` and `{posix_path}`, inserted where an argv (or `sandbox.wrap`)
  element is exactly `{private_paths}`. The built-in Claude Code profiles
  add `Read(…)` and `Edit(…)` rules for the path and everything under it
  to `--disallowedTools`.
- `atelier run` refuses a profile without them on a project with private
  paths (fail closed), and records the resolved paths in `job.json`.
- `atelier doctor` checks every path is absolute and present here, and
  that the default harness denies each one.
- The built-in profile keeps its name: without private paths its argv is
  unchanged.

## Consequences
- An agent's attempt to read a private path is refused and appears in the
  result's `permission_denials` in `out.log`. Surfacing denials in
  `atelier review show` is `docs/todo.md` item 3.
- It steers the agent's file tools only: an allowed command (`cargo test`,
  a script the agent wrote) runs as the user and can still read the path.
  Isolation stays `sandbox.wrap`; a sandbox profile can also use
  `{private_paths}` in its wrap (to mask the path).
- Custom profiles that copied a built-in one must add the two keys before
  they can run on such a project.
- The rule syntax (`//` roots, POSIX-form Windows paths) follows Claude
  Code's documentation; it has not been checked against a live agent run.
