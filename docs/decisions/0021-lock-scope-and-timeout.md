# 0021. Lock scope and timeout

- Status: Accepted
- Date: 2026-12-17

## Context
Writers took the lock only around the append, after validating, so the spec's "take lock" step was not honored. `sync` held the lock across network calls, so a slow push blocked every agent's `record`. Lock waits were unbounded.

## Decision
Every writer (`init record attest promote delete`) takes the lock first and holds it until its event is appended. `gc` holds it while dropping pins. `sync` holds it only for the own-file check and the fold, never during fetch or push. Waiting for the lock gives up after 30 s (`LEDGER_LOCK_TIMEOUT` seconds overrides) with an error naming the lock file. Readers never take the lock.

## Consequences
Writers see a consistent state while validating. Long syncs don't stall agents. A stuck process surfaces as a clear error instead of a hang. `init` still fetches under the lock (it's rare and must check-then-write atomically).
