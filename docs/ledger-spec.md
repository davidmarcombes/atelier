# Ledger specification — DRAFT

Status: **DRAFT**, schema v1. Implemented in `crates/ledger` (all commands).
Every line inside a `jsonl` code block of this file is parsed and
re-serialized by a unit test, and the output must match byte for byte, so keep
the examples canonical.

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

Fields: `tree`, `check` (free-form name), `outcome`, `meta?`. The outcome is one of:

| `outcome` | Meaning |
|-----------|---------|
| `pass`  | the check ran and the candidate passed it |
| `fail`  | the check ran and the candidate failed it |
| `skip`  | the check was deliberately not run (e.g. not applicable) |
| `error` | the check could not run or crashed; says nothing about the candidate |

Anything finer-grained (flaky, scores, durations) goes in `meta`.

### promote

The candidate landed in the code store as `commit`. `commit^{tree}` may differ
from `tree`, for example after a rebase onto main.

```jsonl
{"v":1,"id":"01JFG7TAC1D2E3F4G5H6J7K8M9","at":"2026-12-17T16:50:00Z","machine":"atelier-laptop","op":"promote","tree":"4b825dc642cb6eb9a060e54bf8d69288fbee4904","commit":"a1b2c3d4e5f60718293a4b5c6d7e8f9012345678","meta":{"bookmark":"main"}}
```

Fields: `tree`, `commit`, `resolves?` (see §4), `meta?`.

### delete

A tombstone. The events about the candidate stay forever; `gc` drops the pin ref.

```jsonl
{"v":1,"id":"01JFG7VBC1D2E3F4G5H6J7K8M9","at":"2026-12-17T16:52:30Z","machine":"desktop","op":"delete","tree":"4b825dc642cb6eb9a060e54bf8d69288fbee4904","reason":"superseded"}
```

Fields: `tree`, `reason?`, `resolves?` (see §4), `meta?`.

The same delete, written to settle a conflict with the promote above:

```jsonl
{"v":1,"id":"01JFG7WCC1D2E3F4G5H6J7K8M9","at":"2026-12-17T17:05:00Z","machine":"desktop","op":"delete","tree":"4b825dc642cb6eb9a060e54bf8d69288fbee4904","reason":"bad merge","resolves":["01JFG7TAC1D2E3F4G5H6J7K8M9"]}
```

### Rules

- `attest`, `promote` and `delete` require a `record` for the same tree, either
  local or already synced.
- Events are never edited, removed or reordered. To correct a fact, write a new
  event.
- Adding an op or a field, or changing the meaning of one, needs a new schema
  version and an ADR. Readers must keep accepting v1.
- Exception: until the first real event is written (the ledger isn't
  implemented yet), v1 may still change in place, through an ADR. ADRs 0017
  and 0018 did this.

### Well-known meta keys [0033]

`meta` is free-form. These keys are a convention, not part of the schema: the
ledger stores any key, warns about a malformed well-known one, never rejects
it. `ledger::wellknown` has typed accessors and `validate`; storage and sync
don't use it. Set them on `record`; callers that learn a value later (tokens,
cost) record once the run is over.

| Key | Value | Meaning |
|-----|-------|---------|
| `harness` | `<agent>@<version>/<profile>`, no spaces | the profile's `agent` id, the clean version number extracted from its `version_cmd` output (`2.1.285`, not `2.1.285 (Claude Code)`), and the harness profile name, e.g. `claude-code@2.1.285/claude-code-default` (`harness-spec.md`) |
| `model` | text | model id as reported by the agent |
| `base` | commit id (hex) | commit the candidate was started from |
| `tokens_in` | count (digits) | input tokens, excluding cache reads |
| `tokens_cached` | count | cache-read input tokens |
| `tokens_out` | count | output tokens |
| `turns` | count | agent turns / model calls |
| `cost_usd` | decimal (`digits[.digits]`) | cost in USD, as reported or computed by the caller |
| `duration_s` | decimal | wall-clock seconds to produce the candidate |
| `prompt` | blob (`@path`) | the task prompt |
| `policy` | blob | the gate policy used |
| `rebased_from` | tree id (hex) | the candidate this tree is a rebase of; not a new attempt (`review-spec.md`) |
| `revises` | tree id (hex) | the candidate this one revises after a human asked for changes |

`attest` events written by `gates` carry their own keys (`policy_name`,
`definition`, `gate_outcome`, `duration_s`, `exit_code`, `base`, `policy`,
`log`; `gates-spec.md`, "Attestations"); the ledger stores them like any
other meta. Likewise the `promote` and `delete` events written by
`atelier` carry `decided_by`, `review_mode`, `rule_verdict`,
`rule_reasons`, `review_policy`, `reason` and `review_action` (`review-spec.md` §6).

`record` warns when a well-known key is malformed (`malformed`), is a blob
where text is expected (`is-a-blob`) or the reverse (`not-a-blob`), and when
`base` is missing (`missing-base`: the candidate can't be replayed). The event
is written anyway.

## 4. Derived state

A candidate's state is computed, never stored:

- `recorded`: at least one `record` event and no effective decision.
- To find the **effective decisions** for a tree, take its `promote` and
  `delete` events and then [0017, 0027]:
  1. for each machine, keep only its last decision in that machine's file
     order. A later decision supersedes an earlier one; `at` is not used;
  2. drop every decision kept in step 1 whose id appears in the `resolves` of
     another event for the same tree. That machine then has no effective
     decision: its superseded decisions never come back.
- `promoted` / `deleted`: every effective decision is a `promote` / `delete`.
- **conflict**: the effective decisions include both a `promote` and a
  `delete`, which after step 1 means they come from different machines.
  `status` and `log` report it, and `log --conflicts` lists only these
  candidates. It is never resolved automatically [0012]. Someone settles it by
  writing a `promote` or `delete` with `--resolves <id>` for each opposing
  event. If two machines settle it in opposite ways, it is still a conflict.
- `--resolves` must name `promote`/`delete` events for the same tree; anything
  else is rejected at write time.

## 5. Layout

### Local, never synced: `<git-common-dir>/ledger/`

| Path            | Content                                                     |
|-----------------|-------------------------------------------------------------|
| `machine-id`    | the machine id, one line                                    |
| `pending.jsonl` | events written since the last sync, same format as §3       |
| `cache.db`      | SQLite cache [0009]; delete it at any time                  |
| `lock`          | held by writers, `gc`, and `sync` during check + fold only [0021] |
| `last-sync`     | `{"at", "remote"}` of the last successful online sync     |

These files are shared between processes on every OS [0038]: appends to
`pending.jsonl` happen only under `lock` (never relying on `O_APPEND`
atomicity); `last-sync` is replaced atomically (temporary file, then rename,
retried briefly on Windows while another process has it open). Readers
(`status`, queries, `atelier-view`) don't take `lock`: they read and close at
once, retry once on a transient error, and ignore a final line without `\n`
(an append in progress).

### Refs

| Ref                                   | Points to                                         |
|---------------------------------------|---------------------------------------------------|
| `refs/ledger/main`                    | ledger commit (orphan history, never checked out) [0005] |
| `refs/ledger/c/<tree>`                | deterministic parentless commit wrapping the tree (pin) [0008, 0023] |
| `refs/ledger-remotes/<remote>/main`   | last fetched remote ledger; local only, never pushed [0014] |

### Ledger tree (the tree of `refs/ledger/main`)

```
events/<machine-id>.jsonl     # all synced events written by that machine
blobs/<oid[0..2]>/<oid>       # every blob referenced from meta [0007]
```

## 6. Write path (`record`, `attest`, `promote`, `delete`, `init`)

1. Resolve the git dir: `--git-dir` / `LEDGER_GIT_DIR` if set; otherwise walk up
   from the cwd and use the nearest `.jj/repo` (followed to `store/git_target`,
   also through a secondary workspace's `.jj/repo` file) or `.git`, whichever comes first.
2. Take `lock`, held until step 5. If another `ledger` process holds it, wait
   up to 30 s (`LEDGER_LOCK_TIMEOUT` seconds if set), then fail [0021].
3. For each `--meta k=@path`, write the file as a git blob and use `{"blob": oid}`.
   Until the next sync, the blob is loose and unreferenced, so sync soon
   (git prunes unreachable objects after about 2 weeks).
4. For `record`, create `refs/ledger/c/<tree>` pointing at the tree's pin
   commit, failing if the ref exists and points elsewhere. The pin commit is
   parentless, has the candidate tree, author and committer
   `ledger <pin@ledger.invalid>` at `0 +0000`, and message `ledger: pin <tree>\n`,
   so every machine writes the same commit for the same tree [0023].
5. Append one line to `pending.jsonl` with a single write, then release `lock`.

`init --machine <id>` first fetches `refs/ledger/main` from `--remote` (default
`origin`, skipped if no such remote or with `--offline`). It then writes
`machine-id` and appends an `init` event. It fails
if `machine-id` already exists, or if `events/<id>.jsonl` already exists in the
local or fetched ledger tree [0019]. Two clones must never share a machine id;
`sync` also aborts if the remote copy of our file is not a prefix of ours.

## 7. Sync (`ledger sync [--remote R] [--offline]`) [0006, 0011]

The orchestrator triggers sync, not hooks. All ref updates are compare-and-swap
(the expected old value is given), and nothing is ever forced.

0. **Check.** Online only: fetch `refs/ledger/main` (as in step 2), *then*
   take `lock` and verify that the remote `events/<me>.jsonl` is a prefix of the
   local one. If it isn't, abort *before* folding (machine id in use elsewhere
   [0019]). Offline: just take `lock`.
1. **Fold.** Still under `lock`. Read `pending.jsonl`. Starting from the tree of
   `refs/ledger/main` (or an empty tree), append each pending event to
   `events/<me>.jsonl`, skipping ids already present (this makes fold
   idempotent after a crash). Add the referenced blobs under `blobs/`. Write a
   commit whose parent is the old ref value, CAS-update `refs/ledger/main`, then
   truncate `pending.jsonl` and release `lock`; steps 2–5 never hold it. With
   `--offline`, stop here.
2. **Fetch** `refs/ledger/main` from R into `refs/ledger-remotes/R/main`, and
   fetch `refs/ledger/c/*` into `refs/ledger/c/*` (pins are content-named, so a
   name never changes target). Never prune: that would delete local pins that
   haven't been pushed yet.
3. **Merge.**
   - If the remote is missing or is an ancestor of local, there is nothing to merge.
   - If local is an ancestor of the remote, fast-forward, unless local has a
     longer copy of some other machine's file; then merge as below [0020].
   - Otherwise, write a merge commit with parents `[local, remote]` and this tree:
     - `events/<me>.jsonl` comes from local. The remote copy must be a prefix of
       it; if not, **abort** (the machine id is used elsewhere).
     - Every other `events/*.jsonl`: whichever copy extends the other (the
       remote's if equal, local's if only local has it). If neither is a prefix of
       the other, **abort** [0020].
     - `blobs/` is the union.
   - CAS-update `refs/ledger/main`.
4. **Push** to R, without force, in a single `git push`:
   - `refs/ledger/main`;
   - a pin `refs/ledger/c/<tree>` for every local pin whose candidate is **not**
     `deleted` (so a machine that hasn't run `gc` yet can't re-create a pin
     that was deleted remotely);
   - a deletion `:refs/ledger/c/<tree>` for every remote pin whose candidate is
     `deleted` [0015].
   If the push is rejected, go back to step 2 (at most 3 times), then fail.
5. Record `{"at", "remote"}` in `last-sync`, refresh the cache, and report
   conflicts.

**Transport** [0016]: steps 2 and 4 shell out to `git fetch` / `git push`
(`git --git-dir <dir>`, explicit refspecs, never `--force`, never `--prune`), so
the user's remotes, credential helpers and SSH config apply unchanged. All
object and ref writing outside the transport uses gix. `git` must be on `PATH`.

The order of code pushes and ledger pushes does not matter. The orchestrator
syncs the ledger first.

## 8. CLI

Global flags: `--format human|json|compact` (`docs/cli-conventions.md` [0035];
default human on a terminal, else compact); `--json` is `--format json`: exactly
one JSON document on stdout, errors become `{"error": {"kind", "message"}}`
with a non-zero exit. `--git-dir <PATH>` / `LEDGER_GIT_DIR`
sets the git dir. A `CANDIDATE` is any revision resolving to a tree.
`--meta` is repeatable and takes `k=v`, `k=@path` (store the file as a blob)
or `k=@@text` (a literal value starting with `@`).

| Command | Arguments / flags | Writes |
|---------|-------------------|--------|
| `init` | `--machine <ID> [--remote R] [--offline]` | `init` event, `machine-id` |
| `record` | `CANDIDATE [--change-id S] [--group S] [--meta ..]` | `record` event, pin ref |
| `attest` | `CANDIDATE --check NAME --outcome pass\|fail\|skip\|error [--meta ..]` | `attest` event |
| `promote` | `CANDIDATE [--commit REV] [--resolves ID ..] [--meta ..]` (without `--commit`, CANDIDATE must be a commit) | `promote` event |
| `delete` | `CANDIDATE [--reason S] [--resolves ID ..] [--meta ..]` | `delete` event |
| `log` | `[--candidate C] [--group G] [--machine M] [--conflicts] [-n N]` | — |
| `show` | `CANDIDATE` (all events, current state, blob ids) | — |
| `why` | `COMMIT` (promote events with this commit, else candidates with its tree) | — |
| `status` | `[--group G]` (pending count, last sync, conflicts, counts per state) | — |
| `sync` | `[--remote R] [--offline]` | ledger commit, refs |
| `stats` | `[--group G \| --group-prefix P] [--since T] [--until T] [--by KEY ..] [--require CHECK ..] [--without KEY ..] [--sum\|--mean\|--median\|--p90 EXPR ..]` [0034, 0040] | — |
| `gc` | `[--dry-run]` (drop local `refs/ledger/c/<tree>` for `deleted` candidates; conflicted ones are left alone; the next `sync` deletes them remotely) | refs |

The read commands work from the cache, which is refreshed on open, plus
`pending.jsonl`.

### `stats` [0034]

The unit is the attempt: one `record` event. Its tree supplies the checks and
the decision (§4), so a tree recorded twice counts twice with the same
outcome. Filters: `--group`, `--group-prefix`, `--since` (inclusive) and
`--until` (exclusive) on the record's `at`; dates are `YYYY-MM-DD` (UTC;
`--until` a date means up to the end of that day) or RFC 3339.
`--without KEY` (repeatable) skips records that carry that meta key, e.g.
`--without rebased_from` to count attempts once [0040]; the ledger doesn't
interpret the key.

- `--by KEY` (repeatable) buckets attempts by text meta values, or by the
  pseudo keys `@group`, `@machine`, `@month` (`YYYY-MM`). An attempt without
  the key lands in the `null` bucket. No `--by`: one bucket. Buckets sort by
  key, `null` first.
- Per bucket: `candidates`, `with_gates` (some check attested), `gates_passed`
  (no check failed, at least one passed and every `--require` check passed
  or was skipped: a skipped gate doesn't block, `gates-spec.md`),
  `promoted`, `deleted`, `conflict`. A check's verdict is fail if any of its
  attests is `fail`, else pass if any is `pass`, else skip if any is
  `skip`; `error` alone says nothing. It doesn't depend on event order.
- Aggregates: `--sum`, `--mean`, `--median` (mean of the two middle values),
  `--p90` (nearest rank), each repeatable, over `EXPR` = `key[+key..]`.
  Output order: sums, means, medians, p90s, each in command-line order. Each
  value carries `n` (attempts with a number), `missing` (a key absent) and
  `invalid` (not a number). Missing is never zero; `value` is `null` when
  `n = 0`.

The same computation is `ledger::stats::stats` in the library; the viewer's
efficiency page calls it.

### JSON output

Fields appear in declaration order. Events keep their canonical §3 form; in
`log`, `show` and `why` each event also carries `"pending": true|false`.

| Command | Top-level shape |
|---------|-----------------|
| `init`, `attest`, `promote`, `delete` | `{"event": <event>}` |
| `record` | `{"event": <event>, "warnings": [{"key", "class", "message"}..]}` |
| `log` | `{"events": [..], "conflicts": [..]}` (events newest first) |
| `show` | `{"tree", "state", "recorded", "groups", "commits", "effective", "pinned", "conflict", "events"}` |
| `why` | `{"commit", "via": "promote"\|"tree"\|null, "candidates": [<show>..]}` |
| `status` | `{"machine", "group", "pending", "last_sync": {"at", "remote"}|null, "ledger", "remotes", "candidates": {state: n}, "pins", "conflicts"}` |
| `sync` | `{"machine", "remote", "folded", "before", "after", "merge", "pushed", "pins_fetched", "pins_pushed", "pins_deleted_remotely", "conflicts"}` |
| `gc` | `{"dry_run", "dropped": [tree..]}` |
| `stats` | `{"filter": {"group", "group_prefix", "since", "until", "require", "without"}, "by", "aggregates": [{"fn", "expr"}..], "buckets": [{"key": {k: v\|null}, "candidates", "with_gates", "gates_passed", "promoted", "deleted", "conflict", "values": [{"fn", "expr", "value", "n", "missing", "invalid"}..]}..]}` |
| any, on error | `{"error": {"kind", "message"}}` |

Error kinds are kebab-case and stable: `not-a-repo`, `not-initialized`,
`already-initialized`, `unknown-candidate`, `invalid-meta`, `invalid-stats`,
`lock-timeout`, `push-rejected`, `git-failed`, … (`Error::kind`).

A conflict is `{"tree", "promoted_by": [id..], "deleted_by": [id..]}`.

### Compact output

Tab-separated, one record per line, no header (`docs/cli-conventions.md`).
Trees and commits are cut to 8 hex digits, event ids are full ULIDs, absent
values are `-`, booleans `0`/`1`.

| Command | Lines |
|---------|-------|
| `init` | `machine id` |
| `record` | `id tree group` |
| `attest` | `id tree check outcome` |
| `promote` | `id tree commit` |
| `delete` | `id tree` |
| `log` | `event id at machine op tree detail pending`, then `conflict tree promote-ids delete-ids` |
| `show` | `candidate tree state groups commits pinned`, its `event` lines, its `conflict` line |
| `why` | `via promote\|tree\|-`, then the `show` lines of each candidate |
| `status` | key/value: `machine`, `group`, `pending`, `last_sync`, `last_sync_remote`, `ledger`, `remote.<r>`, `state.<s>`, `pins`; then `conflict` lines |
| `sync` | key/value: `folded`, `remote`, `merge`, `pushed`, `pins_fetched`, `pins_pushed`, `pins_deleted_remotely`, `ledger`; then `conflict` lines |
| `gc` | `tree` per dropped pin |
| `stats` | `by-values.. candidates with_gates gates_passed promoted deleted conflict`, then `value n missing invalid` per aggregate |

`detail` is the group (record), `check=outcome` (attest), the commit
(promote) or the reason (delete). `record` warnings go to stderr as
`warning<TAB>class<TAB>message`; errors as `error<TAB>kind<TAB>message`.

Ledger commits are written as `ledger <machine-id@ledger.invalid>`, not as the
user, and their messages say what they did (`ledger: fold N event(s) from M`,
`ledger: merge R into M`). Event `at` is truncated to whole seconds.

### Library

The crate is also a library. Besides the command functions, `ledger::query`
serves read-only callers such as `atelier-view` (`docs/viewer-spec.md`):
`setup` (is the ledger initialised? never creates anything), `Snapshot`
(all events, per-group summaries, per-candidate reports), `main_base` (the tip
of `main`, else `master`), `diff_trees` (structured unified diffs, blobs over
1 MiB or binary are not diffed), `referenced_blob` and `watch_paths`.
`commands::why_report` and `commands::status_report` return what `why` and
`status` print. Readers never write.

## 9. Open questions

- **Blob retention.** Blobs of deleted candidates stay in `blobs/` forever.
  Is that acceptable at this scale?
- **Un-deleting.** If a `deleted` candidate is later promoted through
  `--resolves`, its pin may already be gone and its tree pruned. For now:
  record it again from a commit that still has the tree.
