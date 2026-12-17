# 0013. Use `time` for timestamps; no blake3

- Status: Proposed (made by the agent during scaffolding; awaiting confirmation)
- Date: 2026-12-17

## Context
Events need UTC RFC 3339 timestamps. Blobs need content addressing.

## Decision
Use the `time` crate (`serde`, `formatting`, `parsing`, `macros` features) rather than `chrono`: we only need UTC and RFC 3339, `time` has a smaller API and no legacy time-zone surface, and it provides `time::serde::rfc3339` directly. Don't add `blake3`: blobs are addressed by their git blob id, which git already computes and verifies, so a second hash adds nothing.

## Consequences
If we ever need content hashes independent of git (e.g. for non-git storage), revisit blake3. Time-zone display, if ever needed, must use `time`'s offset support.
