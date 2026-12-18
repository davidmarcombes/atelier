# Working on crates/ledger

Read `docs/ledger-spec.md` first. It is the contract. Code and spec change
together, in the same change.

## Invariants (never break these)

1. **Append-only.** Once an event line is written to `pending.jsonl` or
   `events/*.jsonl`, never edit, delete, reorder or rewrite it. Corrections
   are new events.
2. **Own file only.** A machine appends only to `events/<its-id>.jsonl`. Other
   machines' files are copied verbatim during merge (the copy that extends the
   other, ADR 0020), never modified, never shortened.
3. **Versioned.** Every event carries `"v": 1`. Readers reject unknown versions
   (`Error::UnsupportedVersion`); they never guess. A schema change means a new
   version, an ADR, a spec update and new round-trip tests, and v1 must stay
   readable.
4. **Facts, not lifecycle.** No fields or ops for agents, models, runs, or
   "in progress". Provenance goes in opaque `meta`, grouping in `group`.
   Well-known meta keys (spec §3, ADR 0033) are a convention: warn, never
   reject, and keep `store`, `sync` and `cache` independent of `wellknown`.
5. **Keyed by tree id.** Candidates are identified by git tree id only.
   `change_id` and `commit` are data, never keys.
6. **CAS ref updates.** Every local write to `refs/ledger/*` goes through gix
   with the expected old value. Never `git update-ref` from a shell. The only
   subprocesses are `git fetch` / `git push` for transport (ADR 0016), with
   explicit refspecs and never `--force` or `--prune`.
7. **The cache is disposable.** Everything must still work after deleting
   `cache.db`. No fact may exist only in SQLite. The cache is never synced.
8. **Conflicts are reported, not resolved.** Promote vs delete across machines
   shows up in `status` and `log`. No code may pick a winner. Only an
   explicit `resolves` clears it; follow the effective-decision rule in spec §4.
9. **No hooks, no orchestration.** The ledger never calls jj, never schedules
   anything, and never relies on git hooks.
10. **Blobs are git blobs.** A `meta` file is a git blob id, kept reachable under
    `blobs/<oid[0..2]>/<oid>` in the ledger tree.
11. **Canonical serialization.** The field order and omission rules of §3 in
    the spec are fixed. `event.rs` tests and the spec-example test enforce them.
12. **Pins are deterministic commits.** Never change `Store::pin_commit`'s
    format: every pin id depends on it (ADR 0023). Both SHA-1 and SHA-256 repos
    must keep working (ADR 0022).

## Module map

| Module  | Owns                                                        |
|---------|-------------------------------------------------------------|
| `event` | serde types for schema v1; pure, no I/O                     |
| `store` | git dir discovery, `pending.jsonl`, lock, pin refs, ledger tree |
| `cache` | SQLite cache of synced events; rebuilt when `refs/ledger/main` moves |
| `state` | pure derivation: candidate states, effective decisions, conflicts (§4) |
| `sync`  | fold, fetch, merge, push; `git` subprocesses only for transport |
| `wellknown` | the well-known meta keys: parsers, typed accessors, `validate` |
| `stats` | `ledger stats`: attempts, buckets, aggregates; pure over events |
| `commands` | one handler per verb, returning JSON, human and compact output |
| `cli`   | clap definitions and dispatch; no business logic            |

## Recording candidates (as an agent or orchestrator)

Always pass `--meta base=<commit you started from>`, `harness=agent@ver/config`
and `model=…`; add `tokens_in`, `tokens_out`, `tokens_cached`, `turns`,
`cost_usd`, `duration_s` when known (plain numbers, no units) and
`prompt=@file`. Leave unknown keys out, never `0`. Fix any `record` warning.

## When you change…

- **an event type:** update §3 of the spec and its `jsonl` example, and keep a
  round-trip test per op. `cargo test -p ledger event::` must pass.
- **a CLI verb or flag:** update the §8 tables (with compact fields) and the
  `every_command_*` tests in `cli.rs`; follow `agents/cli.md`.
- **the ref or file layout, or the sync steps:** update §5–§7 and write an ADR.

## Tests

- Pure logic (`event`, `state`, path helpers): unit tests in the module.
- Anything touching git, files or sync: an end-to-end test in
  `tests/ledger_cli.rs` using `common::World` (bare remote + clones, real
  binary, isolated git config). One `World::new("<unique name>")` per test.
- Every new verb, flag, error path or spec rule needs a test in the same change.
- Run only these: `cargo test -p ledger --test ledger_cli` (about 45 s on Windows).
