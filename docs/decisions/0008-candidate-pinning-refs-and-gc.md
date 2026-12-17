# 0008. Candidate trees pinned by refs; delete + gc drops the pin

- Status: Accepted
- Date: 2026-12-17

## Context
Abandoned jj changes become unreachable and git gc would drop their trees, which would break `ledger show` and later promotion.

## Decision
`record` pins each candidate tree with `refs/ledger/c/<tree>`. `delete` writes a tombstone event; `gc` drops the pin ref of deleted candidates. Events are never removed.

## Consequences
Recorded trees survive jj abandon and git gc. Storage is reclaimed only through delete + gc. How exactly the ref points at the tree is in ADR 0014.
