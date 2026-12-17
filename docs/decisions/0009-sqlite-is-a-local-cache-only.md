# 0009. SQLite is a local cache only

- Status: Accepted
- Date: 2026-12-17

## Context
Queries like `status`, `log --group` and `why` need indexes. A synced database would conflict.

## Decision
Use SQLite (`rusqlite`, bundled) only as a cache at `<git-common-dir>/ledger/cache.db`, rebuilt from the JSONL events. It is never synced and never authoritative.

## Consequences
Deleting the cache is always safe. Bundled SQLite needs a C compiler at build time. The cache records which ledger commit it reflects, to know when to rebuild.
