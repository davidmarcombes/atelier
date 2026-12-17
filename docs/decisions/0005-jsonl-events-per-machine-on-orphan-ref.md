# 0005. JSONL events, one file per machine, on an orphan ref

- Status: Accepted
- Date: 2026-12-17

## Context
The ledger must sync between machines using only git, never conflict textually, and be inspectable with plain tools.

## Decision
The source of truth is append-only JSONL events in `events/<machine-id>.jsonl`, stored in the tree of an orphan ref `refs/ledger/main` that is never checked out and is written with git plumbing via `gix`.

## Consequences
Merges are file-level and trivial, because each machine owns one file. No working-tree files and no interference with jj. Querying needs a cache (ADR 0009). History grows forever, which is acceptable at artisan scale.
