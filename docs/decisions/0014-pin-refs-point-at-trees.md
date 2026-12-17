# 0014. Pin refs point directly at trees; remote ledger tracked outside refs/ledger

- Status: Superseded by 0023 (pin target only; the refs/ledger-remotes/ namespace still holds)
- Date: 2026-12-17

## Context
ADR 0008 pins candidate trees with `refs/ledger/c/<tree>` but doesn't say what the ref points to. `sync` also needs somewhere to fetch the remote ledger without pushing it back or letting jj import it.

## Decision
`refs/ledger/c/<tree>` points at the tree object itself, with no wrapper commit. The fetched remote ledger goes to `refs/ledger-remotes/<remote>/main`, which is outside `refs/ledger/` (so it isn't pushed) and outside `refs/remotes/` (so jj doesn't import it as a bookmark).

## Consequences
Simple and content-named. Some hosts might reject non-commit refs. This must be tested against the real remote (GitHub) when `sync` is implemented; if it is rejected, a new ADR switches to a parentless commit wrapping the tree.
