# 0034. `ledger stats` aggregates attempts in Rust

- Status: Accepted
- Date: 2026-12-18

## Context
With well-known keys (ADR 0033) we need numbers per harness × model: how
many candidates, how many passed their gates or got promoted, and median or
p90 tokens, cost and duration. The CLI and the viewer must agree. The cache
holds only synced events; pending ones live in `pending.jsonl`, and states
come from the §4 rules in `state`.

## Decision
A generic `ledger stats` (`--group|--group-prefix`, `--since`, `--until`,
`--by KEY..`, `--require CHECK..`, `--sum|--mean|--median|--p90 EXPR..`),
implemented once as `ledger::stats` and used by the CLI and the viewer. The
unit is the attempt (one `record` event); its tree supplies checks and the
decision. It runs in Rust over the same events as the other read commands
(cache plus pending), with the `state` rules, not as SQL on the cache. Every
aggregate carries `n`, `missing` and `invalid`.

Chosen during implementation: pseudo keys `@group`, `@machine`, `@month`; a
check's verdict is fail if any attest failed or errored, else pass if any
passed (order-independent); "gates passed" needs at least one pass and every
`--require`d check; aggregates print sums, means, medians, p90s in that order;
p90 is nearest rank.

## Consequences
- One definition of "promoted" and "gates passed" everywhere, pending events
  included.
- Reading every event is O(events) per query; fine at artisan scale. If it
  ever isn't, cache the attempts, not a second rule set.
- The ledger still interprets no key: `--by` and expressions take any name.
