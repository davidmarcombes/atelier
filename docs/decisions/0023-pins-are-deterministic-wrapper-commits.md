# 0023. Pins point at deterministic wrapper commits

- Status: Accepted
- Date: 2026-12-17

## Context
ADR 0014 pointed `refs/ledger/c/<tree>` directly at the tree, pending a test against the real remote. GitHub rejects such refs on push (`remote rejected … fatal error in commit_refs_rules`). It accepts the same ref name pointing at a parentless commit that wraps the tree, and a fresh clone can fetch it and get the tree. Tested on 2026-12-17 against the atelier repo (SHA-256) with test refs that were deleted afterwards.

## Decision
A pin ref points at a parentless commit whose tree is the candidate tree, with author and committer `ledger <pin@ledger.invalid>`, timestamp `0 +0000` and message `ledger: pin <tree>`. The commit is fully determined by the tree, so every machine writes the identical commit and pin refs never conflict across machines (the non-force fetch and push of `refs/ledger/c/*` relies on this). This supersedes ADR 0014 for pin targets; the `refs/ledger-remotes/` part of 0014 still holds.

## Consequences
Pins work on GitHub. Each pin costs one tiny extra commit object. Changing the wrapper format (identity, message) would change every pin id, so it is frozen like the event schema.
