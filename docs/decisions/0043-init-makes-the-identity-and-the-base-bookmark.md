# 0043. `init` makes the git-bug identity and points the base bookmark at the setup

- Status: Proposed
- Date: 2026-12-20

## Context
After `atelier init` reported success, the first `atelier run` still
failed. A new project had no `main` bookmark, so `run` failed at prepare.
In an adopted project, `main` was the setup change's parent, so the gate
policy, read from the base [0039], wasn't there and every job would fail
at gating. `issues new` failed for want of a git-bug identity, although git
already knew the user's name and email. ADR 0031 makes atelier own version
control setup; it didn't cover bookmarks or identities.

## Decision
- `init` creates the git-bug identity from git's `user.name` and
  `user.email` when the repository has no identity at all. When it has some
  (a clone), `init` warns and gives the `git-bug user adopt` command rather
  than making a second identity for the same person.
- After its change, `init` points the base bookmark (`[jobs] base`, default
  `main`) at it with `jj bookmark set <base> -r @-`. It creates the bookmark
  only in a repository with no bookmarks at all, and moves it only forward
  from the change's parent. In every other case it warns with the commands
  and leaves the bookmark alone. It never pushes.
- `init` ends with the next steps: fixes for its warnings, a default
  harness if `run` has none, then filing an issue and running a job.

## Consequences
- `init` followed by `issues new` and `atelier run` works with no other
  setup, on a machine set up with `atelier setup`.
- `init` now moves a bookmark the user may care about. It only does so in
  two narrow cases, and the step says what it did, so it's easy to undo
  with `jj undo`.
- The bookmark step runs after the commit, so it isn't recorded in
  `init.log`, which the commit includes.
- A project whose trunk isn't `main` (say `master`) gets a warning until
  `[jobs] base` is set; `init` doesn't detect the trunk yet.
