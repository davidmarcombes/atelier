# Ledger specification — DRAFT

Status: **DRAFT**, schema v1. Nothing here is implemented yet except the event
types in `crates/ledger/src/event.rs`. Every line inside a `jsonl` code block of
this file is parsed and re-serialized by a unit test, and the output must match
byte for byte, so keep the examples canonical.

The decisions behind this spec are in `docs/decisions/` (ADR numbers in brackets).

## 1. Model

- A **candidate** is a git tree, identified by its tree id [0004]. Any commit or
  tree argument on the CLI is resolved to `<rev>^{tree}`.
- The ledger stores **facts** about candidates as events. It does not schedule,
  run, or judge anything [0002].
- Provenance is opaque `meta` [0003]. The ledger does not interpret its keys.
- A **group** is an optional free-form string that ties related candidates
  together (for example several attempts at one task).

## 2. Identifiers

| Thing      | Format                                                       |
|------------|--------------------------------------------------------------|
| `tree`, `commit`, `blob` | git object id, lowercase hex, 40 chars (SHA-1) or 64 (SHA-256) |
| `id`       | ULID, 26 chars, Crockford base32, uppercase                  |
| `machine`  | `[a-z0-9-]{1,64}`, not starting or ending with `-`; chosen at `init` [0010] |
| `at`       | RFC 3339, UTC, `Z` suffix; fractional seconds only when non-zero |
| `change_id`| opaque string (a jj change id); never used as a key          |

`at` is informational. Across machines, events are never ordered or resolved
by time.

## 3. Events (schema v1)

There is one JSON object per line, UTF-8, and lines end with `\n` only (never
`\r\n`). The envelope fields come first, in this order:

| Field     | Type    | Notes                                  |
|-----------|---------|----------------------------------------|
| `v`       | integer | always `1`; readers reject other values |
| `id`      | ULID    | unique; used to dedupe                 |
| `at`      | string  | see above                              |
| `machine` | string  | writer's machine id                    |
| `op`      | string  | `init` \| `record` \| `attest` \| `promote` \| `delete` |

Then come the op fields. Optional fields are left out when empty, never written
as `null`. `meta` is an object whose keys sort alphabetically. Each value is
either a string or `{"blob": "<oid>"}`.

### init

A machine starts writing to the ledger. It is the first event in its file.

```jsonl
{"v":1,"id":"01JFG7Q2M3X8K4T9VZ5N6P0RAB","at":"2026-12-17T16:40:00Z","machine":"atelier-laptop","op":"init"}
```

Fields: `meta?`.

### record

A candidate tree exists. `record` also writes the pin ref `refs/ledger/c/<tree>`.

```jsonl
{"v":1,"id":"01JFG7R0C1D2E3F4G5H6J7K8M9","at":"2026-12-17T16:41:12Z","machine":"atelier-laptop","op":"record","tree":"4b825dc642cb6eb9a060e54bf8d69288fbee4904","change_id":"kxqyzmlpvwtrsnou","group":"parser-refactor","meta":{"model":"opus","prompt":{"blob":"e69de29bb2d1d6434b8b29ae775ad8c2e48c5391"}}}
```

Fields: `tree`, `change_id?`, `group?`, `meta?`. Recording the same tree twice
is allowed, and both events are kept.

### attest

A check result about a recorded candidate.

```jsonl
{"v":1,"id":"01JFG7S9C1D2E3F4G5H6J7K8M9","at":"2026-12-17T16:43:05Z","machine":"atelier-laptop","op":"attest","tree":"4b825dc642cb6eb9a060e54bf8d69288fbee4904","check":"cargo-test","outcome":"pass","meta":{"log":{"blob":"e69de29bb2d1d6434b8b29ae775ad8c2e48c5391"}}}
```

Fields: `tree`, `check` (free-form name), `outcome` (`pass` \| `fail`), `meta?`.
Detail beyond pass or fail goes in `meta`.

### promote

The candidate landed in the code store as `commit`. `commit^{tree}` may differ
from `tree`, for example after a rebase onto main.

```jsonl
{"v":1,"id":"01JFG7TAC1D2E3F4G5H6J7K8M9","at":"2026-12-17T16:50:00Z","machine":"atelier-laptop","op":"promote","tree":"4b825dc642cb6eb9a060e54bf8d69288fbee4904","commit":"a1b2c3d4e5f60718293a4b5c6d7e8f9012345678","meta":{"bookmark":"main"}}
```

Fields: `tree`, `commit`, `meta?`.

### delete

A tombstone. The events about the candidate stay forever; `gc` drops the pin ref.

```jsonl
{"v":1,"id":"01JFG7VBC1D2E3F4G5H6J7K8M9","at":"2026-12-17T16:52:30Z","machine":"desktop","op":"delete","tree":"4b825dc642cb6eb9a060e54bf8d69288fbee4904","reason":"superseded"}
```

Fields: `tree`, `reason?`, `meta?`.

### Rules

- `attest`, `promote` and `delete` require a `record` for the same tree, either
  local or already synced.
- Events are never edited, removed or reordered. To correct a fact, write a new
  event.
- Adding an op or a field, or changing the meaning of one, needs a new schema
  version and an ADR. Readers must keep accepting v1.

## 4. Derived state

A candidate's state is computed, never stored:

- `recorded`: at least one `record` event.
- `promoted` / `deleted`: has a `promote` / `delete` event.
- **conflict**: has a `promote` from one machine and a `delete` from another.
  `status` and `log` report it, and `log --conflicts` lists only these
  candidates. It is never resolved automatically [0012]. The user settles it
  by writing a new event; how that event clears the conflict is an open
  question (§9).
- Within a single machine's file, a later decision supersedes an earlier one
  (file order, not `at`).

## 5. Layout

### Local, never synced: `<git-common-dir>/ledger/`

| Path            | Content                                                     |
|-----------------|-------------------------------------------------------------|
| `machine-id`    | the machine id, one line                                    |
| `pending.jsonl` | events written since the last sync, same format as §3       |
| `cache.db`      | SQLite cache [0009]; delete it at any time                  |
| `lock`          | lock file held while appending to `pending.jsonl` or syncing |

### Refs

| Ref                                   | Points to                                         |
|---------------------------------------|---------------------------------------------------|
| `refs/ledger/main`                    | ledger commit (orphan history, never checked out) [0005] |
| `refs/ledger/c/<tree>`                | the candidate **tree object** itself (pin) [0008, 0014] |
| `refs/ledger-remotes/<remote>/main`   | last fetched remote ledger; local only, never pushed [0014] |

### Ledger tree (the tree of `refs/ledger/main`)

```
events/<machine-id>.jsonl     # all synced events written by that machine
blobs/<oid[0..2]>/<oid>       # every blob referenced from meta [0007]
```

## 6. Write path (`record`, `attest`, `promote`, `delete`, `init`)

1. Resolve the git dir in this order: `--git-dir` / `LEDGER_GIT_DIR`, then gix
   discovery from the cwd, then, for a jj secondary workspace that has no
   `.git`, follow `.jj/repo` to `store/git_target`.
2. Take `lock`.
3. For each `--meta k=@path`, write the file as a git blob and use `{"blob": oid}`.
   Until the next sync, the blob is loose and unreferenced, so sync soon
   (git prunes unreachable objects after about 2 weeks).
4. For `record`, create `refs/ledger/c/<tree>`, failing if it already exists
   and points elsewhere.
5. Append one line to `pending.jsonl` with a single write, then release `lock`.

`init --machine <id>` writes `machine-id` and appends an `init` event. It fails
if `machine-id` already exists, or if `events/<id>.jsonl` already exists in the
local or fetched ledger tree. Two clones must never share a machine id.

## 7. Sync (`ledger sync [--remote R] [--offline]`) [0006, 0011]

The orchestrator triggers sync, not hooks. All ref updates are compare-and-swap
(the expected old value is given), and nothing is ever forced.

1. **Fold.** Take `lock`. Read `pending.jsonl`. Starting from the tree of
   `refs/ledger/main` (or an empty tree), append each pending event to
   `events/<me>.jsonl`, skipping ids already present (this makes fold
   idempotent after a crash). Add the referenced blobs under `blobs/`. Write a
   commit whose parent is the old ref value, CAS-update `refs/ledger/main`, then
   truncate `pending.jsonl`. With `--offline`, stop here.
2. **Fetch** `refs/ledger/main` from R into `refs/ledger-remotes/R/main`, and
   fetch `refs/ledger/c/*` into `refs/ledger/c/*` (pins are content-named, so a
   name never changes target).
3. **Merge.**
   - If the remote is missing or is an ancestor of local, there is nothing to merge.
   - If local is an ancestor of the remote, fast-forward.
   - Otherwise, write a merge commit with parents `[local, remote]` and this tree:
     - `events/<me>.jsonl` comes from local. The remote copy must be a prefix of
       it; if not, **abort** (the machine id is used elsewhere).
     - Every other `events/*.jsonl` comes from the remote. If the remote lacks a
       file that local has, keep local's copy.
     - `blobs/` is the union.
   - CAS-update `refs/ledger/main`.
4. **Push** `refs/ledger/main` and `refs/ledger/c/*` to R, without force. If the
   push is rejected, go back to step 2 (at most 3 times), then fail.
5. Rebuild or refresh the cache, and report conflicts.

The order of code pushes and ledger pushes does not matter. The orchestrator
syncs the ledger first.

## 8. CLI

Global flags: `--json` prints exactly one JSON document on stdout; errors become
`{"error": "..."}` with a non-zero exit. `--git-dir <PATH>` / `LEDGER_GIT_DIR`
sets the git dir. A `CANDIDATE` is any revision resolving to a tree.
`--meta` is repeatable and takes `k=v`, `k=@path` (store the file as a blob)
or `k=@@text` (a literal value starting with `@`).

| Command | Arguments / flags | Writes |
|---------|-------------------|--------|
| `init` | `--machine <ID>` | `init` event, `machine-id` |
| `record` | `CANDIDATE [--change-id S] [--group S] [--meta ..]` | `record` event, pin ref |
| `attest` | `CANDIDATE --check NAME --outcome pass\|fail [--meta ..]` | `attest` event |
| `promote` | `CANDIDATE [--commit REV] [--meta ..]` (without `--commit`, CANDIDATE must be a commit) | `promote` event |
| `delete` | `CANDIDATE [--reason S] [--meta ..]` | `delete` event |
| `log` | `[--candidate C] [--group G] [--machine M] [--conflicts] [-n N]` | — |
| `show` | `CANDIDATE` (all events, current state, blob ids) | — |
| `why` | `COMMIT` (promote events with this commit, else candidates with its tree) | — |
| `status` | `[--group G]` (pending count, last sync, conflicts, counts per state) | — |
| `sync` | `[--remote R] [--offline]` | ledger commit, refs |
| `gc` | `[--dry-run]` (drop `refs/ledger/c/<tree>` for deleted candidates, except those in conflict) | refs |

The read commands work from the cache, which is refreshed on open, plus
`pending.jsonl`.

## 9. Open questions

- **Remote pin deletion.** Should `gc` also delete `refs/ledger/c/<tree>` on the
  remote (push with an explicit delete), or should another machine's sync
  quietly re-fetch it?
- **Pins as tree refs.** Some hosts may reject refs that point at trees. If one
  does, fall back to a parentless commit that wraps the tree.
- **Fetch and push transport.** gix's push support may be incomplete. The
  likely approach is to shell out to `git fetch` / `git push` for the transport
  and keep everything else in gix.
- **Clearing a conflict.** Is it a new `promote`/`delete` that names the
  conflicting event ids, or a dedicated op (which would need v2)?
- **Blob retention.** Blobs of deleted candidates stay in `blobs/` forever.
  Is that acceptable at this scale?
