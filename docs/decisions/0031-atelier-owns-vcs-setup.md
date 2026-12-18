# 0031. atelier owns version-control setup

- Status: Accepted
- Date: 2026-12-18

## Context
`cargo init` and `uv init` create a git repository and a `.gitignore` by
default; `npm init` doesn't. A workshop project needs jj colocated with git,
the ledger and git-bug on that same repository, and one recorded change for
the setup. Letting each stack tool make its own repository gives a different
result per stack.

## Decision
- Stack init commands run with their "no VCS" flag. atelier creates the
  repository (`jj git init --colocate`), colocates an existing one, or
  leaves a colocated one alone.
- atelier appends to `.gitignore` and never removes or reorders lines.
- atelier never overwrites a file that differs: its version goes to
  `<file>.atelier-new`, which isn't committed.
- The setup ends in one jj change, "Initialise workshop (atelier <version>,
  stack <name>)", holding only what atelier wrote (everything, for a new
  project). atelier never pushes from `init`.
- `.atelier/project.toml` and `.atelier/init.log` record how the project was
  set up and every command that ran; both are committed.

## Consequences
- Every stack ends up with the same repository layout, and the setup is
  visible as one change in history.
- In an adopted project the user's own pending files stay in the working
  copy, outside atelier's change.
