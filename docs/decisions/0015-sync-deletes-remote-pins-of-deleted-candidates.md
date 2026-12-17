# 0015. Sync deletes remote pins of deleted candidates

- Status: Accepted
- Date: 2026-12-17

## Context
ADR 0008 drops pins with `delete` + `gc`, but pins are pushed under `refs/ledger/c/*`. If only local pins were dropped, remotes would keep every candidate tree forever, and other machines would re-fetch them.

## Decision
`gc` drops local pins of candidates whose state is `deleted` (never conflicted ones). `sync` pushes an explicit deletion for every remote pin whose candidate is `deleted`, and never pushes a pin for a `deleted` candidate. Fetch never prunes `refs/ledger/c/*`, because pruning would delete local pins that haven't been pushed yet.

## Consequences
Remote storage is reclaimed without any machine coordinating directly; the synced `delete` event is the signal. Un-deleting through `--resolves` cannot bring back a pruned tree (open question in the spec).
