# 0011. The orchestrator triggers sync, not git hooks

- Status: Accepted
- Date: 2026-12-17

## Context
jj doesn't run git hooks, so hook-based syncing would silently never happen.

## Decision
The orchestrator runs `ledger sync` explicitly. The order of the code push and the ledger push doesn't matter; the orchestrator syncs the ledger first.

## Consequences
There's no automatic sync. Manual workflows must remember to run `ledger sync`, and `status` shows pending events to make this visible.
