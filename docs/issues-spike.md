# git-bug spike (for the `issues` crate)

Date: 2026-12-17. Purpose: discover git-bug's real CLI shape before writing the
`issues` wrapper. Everything below was observed, not taken from the docs.
Throwaway repos only; nothing ran against atelier's own `.git`.

## Version

- `git-bug v0.12.0 4ea4534b3a2e go1.27.3 windows amd64`, the latest release
  (published 2026-11-07). Official release binary `git-bug_windows_amd64.exe`,
  sha256 `1b891903…cd967ef7b`, which matches the published `checksums.txt`.
- There is no winget package. Install by downloading the release binary onto
  `PATH`.
- `git bug <cmd>` and `git-bug <cmd>` are the same program, but `git bug --help`
  is intercepted by git, which looks for an HTML man page and fails
  (`fatal: … git-bug.html: documentation file not found`). Use `git-bug … --help`.
- The command tree in 0.12: `bug` (list), `bug new|show|rm|select|deselect`,
  `bug label [new|rm]`, `bug status [open|close]`, `bug comment [new|edit]`,
  `bug title [edit]`, `user [new|adopt|show]`, `label` (all labels in use),
  `pull`, `push`, `termui`, `webui`, `bridge`, `wipe`, `version`.

## Blocker: no SHA-256 repositories

```
$ git init --object-format=sha256 && git bug user new --non-interactive -n A -e a@x
Error: unknown extension: objectformat          (exit 1)
```

Every git-bug command fails in a SHA-256 repository. atelier itself is SHA-256,
and so is its GitHub remote. There is no upstream issue or pre-release for this
yet. The label approach is unaffected; this only limits which repositories
`issues` can work in.

## Identity (non-interactive)

```
git bug user new --non-interactive -n "Name" -e mail@example   # prints the 64-hex id; becomes "my" identity
git bug user adopt <USER_ID>                                    # adopt an existing identity
git bug user --format json                                      # [] when there are none; exit 0
git bug user show                                               # current identity (text)
```

With no identity, reads succeed (`bug --format json` returns `[]`). Writes fail:
`Error: No identity is set.` followed by a hint to run `user new`/`adopt`, with exit 1.

## Create, label, status

```
git bug bug new --non-interactive -t "Title" -m "Body"   # stdout: "<human_id> created"
git bug bug new --non-interactive -F file                # first line = title, unless -t is given
git bug bug label new <ID> l1 l2 …                       # stdout: "label X added" per label
git bug bug label rm  <ID> l1 …                          # stdout: "label X removed"
git bug bug status close <ID>                            # silent; closing twice is exit 0
git bug bug status open  <ID>
git bug bug comment new <ID> --non-interactive -m "…"
```

- `new` prints only the 7-char human id. Get the full id with
  `bug show <human_id> --field id`.
- An empty title is rejected (`Error: title is empty`), but a **title with a
  newline is accepted**. The wrapper must reject it.
- An empty comment message exits **0**, prints `No message given… Aborting.` on
  stderr, and adds nothing.
- `status close` has no reason argument. A reason has to be added as a comment.
- Labels come back sorted. Adding a label that's already present, or removing
  one that's absent, prints `label X was already set` / `doesn't exist on this bug`,
  then `Error: no label added or removed` with **exit 1**, but only if *no* label
  in the call changed. These operations aren't idempotent, so the wrapper
  computes the diff and only passes real changes.
- There's no single call that both adds and removes labels, so changing `p:1` to
  `p:0` takes two calls (not atomic).

## Labels with `:`

They work: `type:bug`, `p:0`, `state:doing`, and
`blocked-by:<64-hex>` were all added, listed and removed. Spaces and commas are
accepted too. The empty label is rejected.

Queries:

| Query                      | Result                               |
|----------------------------|--------------------------------------|
| `label:p:0`                | `Error: unknown qualifier "label:p"`, exit 1 |
| `label:"p:0"` (one argv)   | works                                |
| `--label p:0`              | works (safest; no quoting)           |
| `label:p`                  | matches nothing (exact match only)   |

The wrapper barely needs queries. It loads `bug --format json` once and
filters in Rust.

## JSON shapes

`git bug bug --format json` returns an array of the following (one element shown):

```json
{
  "id": "8ff450a3eccc7372ad7989a8abbddf161dac37169770d540cc38cd6e0384c459",
  "human_id": "8ff450a",
  "create_time": { "timestamp": 1797528470, "time": "2026-12-17T18:27:50+01:00", "lamport": 2 },
  "edit_time":   { "timestamp": 1797528470, "time": "2026-12-17T18:27:50+01:00", "lamport": 2 },
  "status": "open",
  "labels": null,
  "title": "First issue",
  "actors":       [ { "id": "92a1…e415", "human_id": "92a10e0", "name": "Spike Agent", "login": "" } ],
  "participants": [ { "id": "92a1…e415", "human_id": "92a10e0", "name": "Spike Agent", "login": "" } ],
  "author":         { "id": "92a1…e415", "human_id": "92a10e0", "name": "Spike Agent", "login": "" },
  "comments": 1,
  "metadata": {}
}
```

`git bug bug show <ID> --format json` returns:

```json
{
  "id": "8ff450a3…c459",
  "human_id": "8ff450a",
  "create_time": { "timestamp": 1797528470, "time": "2026-12-17T18:27:50+01:00" },
  "edit_time":   { "timestamp": 1797528498, "time": "2026-12-17T18:28:18+01:00" },
  "status": "closed",
  "labels": [ "blocked-by:7fb28dee…d258", "p:0", "state:doing", "type:bug" ],
  "title": "First issue",
  "author": { … }, "actors": [ … ], "participants": [ … ],
  "comments": [
    { "id": "88ff…40cc", "human_id": "88ffff4", "author": { … }, "message": "Body line 1\nline 2" },
    { "id": "85f2…40cc", "human_id": "85f2f84", "author": { … }, "message": "A second comment" }
  ]
}
```

Differences that matter:

- `labels` is **`null`** when empty, not `[]`, so parse it as an optional list.
- In the list, `comments` is a **count**. In `show` it's an **array**, and the first
  element is the issue body.
- `lamport` appears only in the list's times. `metadata` appears only in the list.
- `status` is `"open"` or `"closed"`.
- Ids are 64 hex chars (git-bug's own entity hash, even in SHA-1 repos).
  `human_id` is the first 7. Any unique prefix is accepted as an id.
- `--field id|labels|status|…` prints one bare field per line.
- Timing on Windows: a full listing of 105 issues takes about 0.3 s, and each write
  (new/label/status) takes about 0.38 s. Calling `git-bug` directly instead of
  `git bug` saves about 80 ms per call.

## Errors and exit codes

Every error exits **1** with `Error: …` on stderr. Only the message tells
errors apart:

| Situation          | stderr                                                            |
|--------------------|-------------------------------------------------------------------|
| not a git repo     | `Error: git-bug must be run from within a git Repo`               |
| no identity        | `Error: No identity is set.` + hint                               |
| SHA-256 repo       | `Error: unknown extension: objectformat`                          |
| ambiguous prefix   | `Error: Multiple matching bug found:` + full ids                  |
| unknown id         | `Error: you must provide a bug id or use the "select" command first` |
| unknown identity   | `Error: identity doesn't exist`                                   |
| bad query          | `Error: unknown qualifier "<x>"`                                  |

**Dangerous:** an argument that doesn't resolve to a bug is treated as "no id
given", and git-bug falls back to the *selected* bug (`git bug bug select`).
With a selection active, `bug label new deadbeef p:2` added the labels
`deadbeef` and `p:2` **to the selected bug**, and `bug status close deadbeef`
**closed the selected bug**. Both exited 0. Rule for the wrapper: resolve every
id against the listing first, and only ever pass a full 64-hex id that is
known to exist.

## jj colocation

Test setup: a SHA-1 repo with `jj git init --colocate` (jj 0.48.0), a bare
`origin`, three bugs and one identity, and `git bug push origin`. Then:
`jj git push --bookmark main`, `jj git fetch`, `jj util gc --expire=now`.

- `refs/bugs/*` and `refs/identities/*` were **byte-identical** before and after.
  `git fsck` was clean, and git-bug still listed all 3 bugs with their labels. jj
  never imports these namespaces, and they don't appear in `jj log`.
- The friction is git-bug's *remote-tracking* refs. `git bug push` and `pull` write
  `refs/remotes/origin/bugs/<id>` and `refs/remotes/origin/identities/<id>`. jj
  imports them as untracked remote bookmarks (`bugs/<id>@origin`), and the next
  `jj git fetch` reports them `[deleted]` (they aren't under `refs/heads` on
  the remote) and abandons their commits. The data is safe: the next
  `git bug pull` recreates them. The cost is noise in
  `jj bookmark list --all` and the op log. This belongs to the orchestrator's sync
  step (it runs `git bug pull` after `jj git fetch`), not to `issues`.
- A fresh `git clone` followed by `git bug pull origin` got all bugs and the identity.

## Consequences for the wrapper

1. Call the `git-bug` binary directly (same program, no `--help` interception,
   faster). Allow an override with an env var.
2. Run `init` and every command against a SHA-1 repo. Detect SHA-256 up front
   (`git rev-parse --show-object-format`) and fail with a clear message.
3. Load the full listing once per command. Resolve ids locally; pass only full ids.
4. Diff labels before calling `label new`/`label rm`. Never send a no-op.
5. Reject titles with newlines. Implement `close --reason` as a comment, then close.
6. Parse `labels: null` and the count/array difference in `comments`. Ignore unknown fields.
