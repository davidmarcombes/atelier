# 0022. Support SHA-256 repositories

- Status: Accepted
- Date: 2026-12-17

## Context
The atelier repository itself uses SHA-256 object ids (`extensions.objectFormat = sha256`), and so does its GitHub remote. gix compiles SHA-256 support out by default, so `ledger` could not open the very repo it was built for. All earlier tests used SHA-1 repos.

## Decision
Enable gix's `sha256` feature in the workspace dependency. `Oid` already accepts 40- and 64-char ids. The integration suite runs a full multi-machine scenario on a SHA-256 world (`World::sha256`).

## Consequences
Both object formats are supported, and SHA-256 is tested on every run. It pulls in `sha2` and its small dependency tree through gix. A ledger lives in one repo, so formats never mix.
