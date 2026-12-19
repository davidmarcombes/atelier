# `issues` specification

> **DRAFT.** Describes `crates/issues` as implemented. Code and spec change
> together. Decision record: ADR 0025. Spike findings it relies on:
> `issues-spike.md`.

## 1. What it is

`issues` is a CLI that adds planning to [git-bug](https://github.com/git-bug/git-bug):
typed relations, a ready queue and validated labels. git-bug stores the issues
(`refs/bugs/*`, `refs/identities/*`) in the project's own git repository, so
nothing lands in code history. git-bug's own `git bug webui` and `git bug termui`
remain the way to read and edit issues by hand.

- `issues` runs the `git-bug` binary as a subprocess and parses its JSON. It
  never links to, vendors or copies git-bug code. git-bug is GPL; `issues` stays
  a separate program.
- Tested git-bug versions: **0.12.0**. `init` refuses other versions unless
  `ISSUES_ALLOW_UNTESTED_GIT_BUG=1` is set.
- **SHA-1 repositories only.** git-bug 0.12 can't open SHA-256 repositories;
  `issues` reports `sha256-repo` there (exit 4).
- `issues` never syncs. `git bug pull` and `git bug push` are the orchestrator's
  job.
- Install git-bug by putting the release binary (`git-bug`, or `git-bug.exe` on
  Windows) on `PATH`, or point `ISSUES_GIT_BUG` at it.

## 2. Label conventions

git-bug has no fields for type, priority, progress or relations. `issues`
stores them as labels on the issue:

| Label                    | Meaning                                         | Rule                                  |
|--------------------------|-------------------------------------------------|---------------------------------------|
| `type:bug` `type:feat` `type:chore` `type:epic` | kind of work             | exactly one per issue                 |
| `p:0` … `p:3`            | priority, `0` = most urgent                     | exactly one per issue                 |
| `state:doing`            | in progress                                     | optional; only on open issues         |
| `state:review`           | a candidate waits for a human decision (`review-spec.md`, ADR 0040) | optional; only on open issues; never with `state:doing` |
| `blocked-by:<id>`        | this issue can't start until `<id>` is closed   | stored on the blocked issue only      |
| `parent:<id>`            | this issue is part of `<id>` (usually an epic)  | stored on the child; at most one      |
| `found-in:<id>`          | discovered while working on `<id>`              | stored on the discovery               |

- `<id>` is always the **full** 64-hex git-bug id, in lowercase. Output shows the
  short id (git-bug's 7-char human id).
- Reverse directions (blocks, children, discoveries) are **computed**, never
  stored.
- Don't use `status:`. It clashes with git-bug's `status:` query keyword.
- Labels with no known prefix (e.g. `needs-triage`, `area:parser`) are allowed;
  `lint` warns about them.
- Each relation must be acyclic, and no issue may point at itself.
- In git-bug queries, quote labels that contain `:` (`label:"p:0"`) or use
  `--label p:0`.

Link to the ledger is a **convention only**: candidates produced for an issue
are recorded with `ledger record … --group bug:<short-id>`. The two crates
don't depend on each other.

## 3. Ids

Every command that takes an id accepts the full id or any unique prefix,
case-insensitive. `issues` resolves ids itself against the full listing, then
passes git-bug only full ids. An unknown id makes git-bug act on the
`select`ed bug instead (see the spike), so this rule is load-bearing.
`unlink` resolves its targets among the issue's own relation labels, so it
can remove a relation to an issue that no longer exists.

## 4. Commands

Global options: `--format human|json|compact` (`docs/cli-conventions.md`;
default human on a terminal, else compact), `--json` (= `--format json`: one
JSON document on stdout), `-C <path>` (run as if started in `<path>`). Every
command's `--help` ends with examples.

| Command | Behaviour |
|---|---|
| `init` | Checks that git-bug runs, that its version is tested, and that an identity is set. If not, the error message gives the exact `git bug user new --non-interactive …` (or `git bug user adopt <id>`) command to run. Changes nothing. |
| `new <title> --type T --prio N [--body TEXT \| -F FILE] [--blocked-by ID]… [--parent ID] [--found-in ID]` | Validates everything first (one-line non-empty title, known type, prio 0–3, existing targets), then creates the issue and adds all labels in one `label new` call. `-F -` reads stdin. Prints the short id. |
| `show <id>` | The issue (body, comments, labels) plus computed relations; each relation target has its status (`open`, `closed`, or `missing`). |
| `ready [--type T] [--limit N]` | See §5. |
| `link <id> [--blocked-by ID]… [--parent ID] [--found-in ID]…` | Adds relation labels. Refuses self-links, cycles (per relation), unknown targets, and a second parent. Already-present labels are skipped. |
| `unlink <id> [--blocked-by ID]… [--parent ID] [--found-in ID]…` | Removes relation labels. |
| `start <id>` / `review <id>` / `stop <id>` | Set `state:doing` / set `state:review` / remove either, replacing the other state label. `start` and `review` refuse a closed issue; `start` refuses an issue in `state:review` (a human decides first). All are idempotent (`changed: false`). |
| `close <id> [--reason TEXT]` | Adds the reason as a comment, removes `state:doing` and `state:review`, closes the issue, and prints the issues that are now unblocked. Closing a closed issue does nothing. |
| `tree <id>` | Three trees: the parent/child hierarchy from the topmost ancestor (the issue is marked `*`), what it waits on (`blocked-by`, transitively), and what waits on it. A node already shown is marked as a repeat and not expanded again. |
| `lint` | Reports errors and warnings (table below). Exit 1 if there are errors. |

`lint` findings:

| Code | Level | When |
|---|---|---|
| `missing-type` / `duplicate-type` | error | not exactly one `type:` |
| `missing-prio` / `duplicate-prio` | error | not exactly one `p:` |
| `invalid-label` | error | known prefix, bad value (`p:7`, `type:story`, `parent:abc`) |
| `multiple-parents` | error | more than one `parent:` |
| `self-relation` | error | a relation points at its own issue |
| `dangling-relation` | error | a relation points at an id that doesn't exist |
| `cycle` | error | a cycle in `blocked-by`, `parent` or `found-in` |
| `doing-closed` / `review-closed` | error | `state:doing` / `state:review` on a closed issue |
| `duplicate-state` | error | both `state:doing` and `state:review` |
| `unknown-label` | warning | no known prefix (with a specific hint for `status:`) |

## 5. Ready semantics

An issue is **ready** when all of the following hold:

1. it is open;
2. it has neither `state:doing` nor `state:review`;
3. it isn't `type:epic`;
4. every `blocked-by` target exists and is closed. A target that doesn't exist
   counts as blocking.

`--type` keeps issues that have that `type:` label. Sort order: `p:`
ascending (issues without `p:` come last), then creation time, then git-bug's
Lamport creation time, then id. `--limit` truncates after sorting.

`close` reports as **unblocked** the open issues that listed the closed issue
as a blocker and have no other open (or missing) blocker.

## 6. Exit codes and errors

| Exit | Class | `error.kind` |
|---|---|---|
| 0 | success | |
| 1 | `lint` found errors | |
| 2 | usage error (bad flag, bad `--type` / `--prio` value) | |
| 3 | git-bug missing, or untested version | `not-installed`, `untested-version` |
| 4 | environment | `not-a-repo`, `sha256-repo`, `no-identity`, `io` |
| 5 | id not found or ambiguous | `not-found`, `ambiguous` |
| 6 | invalid request (title, cycle, second parent, closed issue, bad `-C`) | `invalid` |
| 7 | git-bug failed unexpectedly, or printed something we can't parse | `git-bug-failed`, `bad-output` |
| same as the cause | `new` created the issue, but adding its labels failed | `labels-after-create` |

With `--json`, errors print on stdout as
`{"error": {"kind": "...", "message": "...", "exit": N}}`. In compact they go
to stderr as `error<TAB><kind><TAB><message>`, in human as `issues: <message>`. Usage errors (exit 2) come from clap and are
always plain text on stderr.

## 7. JSON output shapes

Fields are only ever added; renaming or removing one needs an ADR.

**Issue summary**, used wherever an issue appears:

```json
{
  "id": "8ff450a3eccc7372ad7989a8abbddf161dac37169770d540cc38cd6e0384c459",
  "short": "8ff450a",
  "title": "Parser drops trailing field",
  "status": "open",
  "type": "bug",
  "prio": 0,
  "doing": false,
  "review": false,
  "labels": ["p:0", "type:bug"],
  "created": "2026-12-17T18:27:50+01:00",
  "author": "Agent Name"
}
```

`type` is `null` unless exactly one `type:` label is present. `prio` is the
most urgent `p:` label, or `null`. `labels` is every label, sorted.

**Reference** (a relation target, which may not exist):
`{"id", "short", "title", "status"}`, where `status` is `open`, `closed` or
`missing`, and `title` is `null` when the target is missing.

| Command | Document |
|---|---|
| `init` | `{"git_bug": {"program", "version"}, "identity": {"id", "short", "name"}}` |
| `new` | `{"issue": summary}` |
| `show` | `{"issue": summary + {"body", "comments": [{"author", "message"}]}, "relations": {"blocked_by", "blocks", "parent", "children", "found_in", "discoveries"}}`; each relation is a list of references; `comments` excludes the body |
| `ready` | `{"issues": [summary]}` |
| `link` | `{"issue": summary, "added": [label]}` |
| `unlink` | `{"issue": summary, "removed": [label]}` |
| `start`, `review`, `stop` | `{"issue": summary, "changed": bool}` |
| `close` | `{"issue": summary, "changed": bool, "unblocked": [summary]}` |
| `tree` | `{"id", "hierarchy": node, "blocked_by": node, "blocks": node}`; node = reference + `{"repeat": bool, "children": [node]}` |
| `lint` | `{"errors": [finding], "warnings": [finding]}`; finding = `{"code", "id", "short", "message"}` |

### Compact output

Tab-separated, no header (`docs/cli-conventions.md`). `id` is the 7-character
git-bug human id, `prio` a digit or `-`, booleans `0`/`1`.

| Command | Lines |
|---------|-------|
| `init` | `git-bug-version identity-id identity-name` |
| `new` | `id` |
| `show` | `issue id status type prio title`; `label <label>` each; `rel <kind> id status` with kind `blocked-by`, `blocks`, `parent`, `children`, `found-in`, `discoveries`; `body <text>`; `comment <author> <text>` each |
| `ready` | `id prio type title` |
| `link` | `added <label>` or `present <label>` |
| `unlink` | `removed <label>` |
| `start`, `review`, `stop` | `id changed` |
| `close` | `closed id changed`; `unblocked id title` each |
| `tree` | `<hierarchy\|waits-on\|waited-by> depth id status is-target repeat title` |
| `lint` | `<error\|warning> code id\|- message` |

## 8. Implementation notes

- Each command loads the full listing (`git-bug bug --format json`) once:
  about 0.3 s for 100 issues. Each write is another git-bug call (about 0.4 s).
- `new` is two writes (create, then labels). git-bug can't do it in one. If the
  label write fails, the issue exists without labels; `issues` says so and
  `lint` will flag it.
- Changing a label is not atomic either: there is no single add-and-remove
  call.
- Modules: `gitbug` (the only subprocess caller), `model` and `graph` (pure),
  `lint`, `api` (the library entry point: `Issues::open`, `load`, `create`,
  `detail`, `watch_paths`), and `cli`, a thin layer over `api`. `atelier-view`
  uses `api` only (`docs/viewer-spec.md`).

## 9. Planned, not implemented

- `board --html`: a static HTML page of the issues. `atelier-view` covers
  most of this need.
- Sync: `issues` won't run `git bug pull` / `git bug push`. The orchestrator
  will, and it runs `git bug pull` after `jj git fetch` (jj deletes git-bug's
  `refs/remotes/<remote>/bugs/*` tracking refs, see the spike).
- Use of git-bug's GraphQL API.
- SHA-256 repositories, once git-bug supports them.
