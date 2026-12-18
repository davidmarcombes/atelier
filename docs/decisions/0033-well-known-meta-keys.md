# 0033. Well-known meta keys are a convention, not schema

- Status: Accepted
- Date: 2026-12-18

## Context
We want to compare agent harnesses and models: accuracy (gates, decisions)
against cost (tokens, turns, money, time). The ledger records facts about
trees and keeps provenance in opaque `meta` (invariant 4 of
`agents/ledger.md`). Adding fields for agents or models to the event schema
would need schema v2 and tie the ledger to today's agents.

## Decision
A table of well-known meta keys in `ledger-spec.md` §3: `harness`
(`agent@version/config`), `model`, `base`, `tokens_in`, `tokens_cached`,
`tokens_out`, `turns`, `cost_usd`, `duration_s`, `prompt`, `policy`, each
with a value grammar. `ledger::wellknown` has parsers, typed accessors and
`validate`. `ledger record` warns (stderr; `warnings` in JSON) about a
malformed well-known key and a missing `base`, and records anyway. Storage,
sync and the cache never depend on `wellknown`.

## Consequences
- No schema change; old events stay valid, unknown keys stay allowed.
- Numbers are text in `meta`: readers parse them and must count unparsable
  values as invalid, never as zero.
- The convention only helps if callers follow it; `agents/ledger.md` tells
  agents what to pass and the future orchestrator records them (runtime-spec).
