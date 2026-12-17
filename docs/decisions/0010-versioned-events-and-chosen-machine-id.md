# 0010. Every event carries v:1; the machine id is chosen at init

- Status: Accepted
- Date: 2026-12-17

## Context
Events live forever and must stay readable. Hostnames change, collide, and leak information.

## Decision
Every event has `"v": 1`. Readers reject versions they don't know. The machine id is chosen explicitly at `ledger init --machine <id>`, not derived from the hostname.

## Consequences
Schema changes need a new version and readers that keep v1 support. Two clones must never share a machine id; `init` and `sync` refuse when they detect it.
