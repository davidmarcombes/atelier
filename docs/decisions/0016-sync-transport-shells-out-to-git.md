# 0016. Sync transport shells out to git

- Status: Accepted
- Date: 2026-12-17

## Context
gix's push support may be incomplete, and users' remotes depend on credential helpers and SSH config that git already handles.

## Decision
`ledger sync` uses `git fetch` / `git push` as subprocesses (`--git-dir`, explicit refspecs, never `--force` or `--prune`) for the network only. All object reading and writing, and all local ref updates (compare-and-swap), use gix.

## Consequences
`git` must be on `PATH` (the tested version is in `agents/jj.md`). Auth works exactly as it does for `git`/`jj git push`. Errors from git must be captured and reported verbatim. Revisit if gix push matures.
