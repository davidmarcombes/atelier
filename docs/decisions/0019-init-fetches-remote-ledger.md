# 0019. init fetches the remote ledger to detect machine id reuse

- Status: Accepted
- Date: 2026-12-17

## Context
ADR 0010 requires unique machine ids, and `init` checked only ledgers already present locally. On a fresh clone nothing has been fetched, so `init --machine <id-in-use>` succeeded. `sync` then aborted, after folding an event into a file it doesn't own.

## Decision
`init` first fetches `refs/ledger/main` from `--remote` (default `origin`) into `refs/ledger-remotes/<remote>/main`, when that remote is configured. `--offline` skips the fetch. `sync` keeps its prefix check as a second line of defense.

## Consequences
`init` needs network access by default. An offline init can still collide. Online `sync` therefore fetches and checks *before* folding, so the local ledger stays untouched; recovery is for the user to delete `machine-id` and `pending.jsonl` under `<git-common-dir>/ledger/` and re-run `init` with another id.
