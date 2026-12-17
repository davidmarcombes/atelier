# 0003. Provenance is opaque meta; optional group

- Status: Accepted
- Date: 2026-12-17

## Context
What's worth recording (model, prompt, cost, tool versions) will change constantly.

## Decision
Provenance is `--meta key=value`, repeatable, uninterpreted by the ledger. `key=@file` stores the file as a blob and records its id. An optional `--group <string>` ties related candidates together.

## Consequences
No schema change is needed for new provenance. Consumers must agree on key names by convention, outside the ledger. Large inputs (prompts, diffs, logs) cost a blob each.
