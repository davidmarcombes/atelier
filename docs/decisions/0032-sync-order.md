# 0032. `atelier sync` runs a fixed order and stops at the first failure

- Status: Accepted
- Date: 2026-12-18

## Context
A workshop repository carries three things to a remote: code (jj/git),
issues (git-bug, `refs/bugs/*`) and the ledger (`refs/ledger/*`). Each has
its own command. Run by hand, they are easy to forget or misorder, and a push
made after a failed fetch can publish a stale view.

## Decision
`atelier sync [--remote <r>] [--no-push]` runs, in order, stopping at the
first failure:

1. `jj git fetch`
2. `git-bug pull` (skipped when the remote has no refs at all)
3. `ledger sync`
4. `git-bug push` (not with `--no-push`)
5. `jj git push` (not with `--no-push`)

Everything is fetched before anything is pushed, and the ledger syncs before
code is pushed, as the architecture's flow already does. Untracked bookmarks
are reported with the `jj bookmark track` command, never tracked
automatically.

## Consequences
- One command keeps all three in step; a failure leaves later steps undone
  and says which one failed.
- `--no-push` still lets `ledger sync` push ledger refs, because a ledger
  sync is a fetch-merge-push by design.
- New remotes need a first `jj bookmark track` by hand.
