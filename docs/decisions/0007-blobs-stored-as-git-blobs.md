# 0007. Blobs are git blobs kept reachable in the ledger tree

- Status: Accepted
- Date: 2026-12-17

## Context
Prompts, diffs and logs are too large for event lines and must sync along with the events.

## Decision
Store them as git blobs. Reference them by blob id in `meta`. Keep them reachable under `blobs/` in the ledger tree (layout `blobs/<oid[0..2]>/<oid>`, see spec).

## Consequences
Free dedup and transport via git. Unsynced blobs are unreachable until the next sync, so git's prune grace period matters. Blobs are never removed.
