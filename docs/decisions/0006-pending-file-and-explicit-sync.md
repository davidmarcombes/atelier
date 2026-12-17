# 0006. Pending file and explicit sync

- Status: Accepted
- Date: 2026-12-17

## Context
Writing a git commit per event is slow and races between concurrent agents. Network access shouldn't be needed to record a fact.

## Decision
New events are appended to `<git-common-dir>/ledger/pending.jsonl`. `ledger sync` folds them into a commit on `refs/ledger/main` (compare-and-swap update-ref), fetches, merges (own file from local, others from remote), and pushes `refs/ledger/*`.

## Consequences
Recording is a local append. Until sync, events are only on this machine. Fold must be idempotent (dedupe by event id) to survive crashes.
