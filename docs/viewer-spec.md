# atelier-view: specification

> **DRAFT.** The local web UI over atelier's tools. Crate `crates/viewer`,
> binary `atelier-view`. Decisions: ADR 0026.

## Running

```sh
atelier-view [--repo <dir>] [--port 7777] [--poll <secs>]
```

- `--repo`: any directory inside the repository; default: the current directory.
- `--port`: default 7777. The viewer listens on `127.0.0.1:<port>` only.
- `--poll`: poll file metadata every `<secs>` seconds instead of watching files.
- The issues source uses `ISSUES_GIT_BUG`, or `git-bug` on `PATH`.

At startup it prints `http://127.0.0.1:<port>/?t=<token>`. Open that URL.

## Principles

1. **Separate process, file-based.** The viewer reads each tool's state through
   that tool's library crate (`ledger::query`, `ledger::commands`,
   `issues::api`). It never parses ledger files, refs or git-bug output itself.
   A missing read function is added to the library, with tests. Files it
   does read itself (`.atelier/gates.toml`) go through `ledger::files::read`,
   which retries once while another process replaces the file [0038].
2. **Read-only, with one exception.** The only write is creating an issue,
   through `issues::api::Issues::create`.
3. **One repository** per process. Nothing in the source interface assumes a
   single repository: a source is built from a `RepoCtx`.
4. **Cross-tool links live in the viewer** (`src/links.rs`): issue `<short>`
   ↔ ledger group `bug:<short>`. The libraries don't know about each other.
5. **No external assets.** htmx and its SSE extension are vendored
   (`crates/viewer/static/VENDORED.md`) and embedded in the binary. No JS build
   step.

## Sources

A source is one tool. It is a Rust type implementing `viewer::source::Source`:

| Method | Returns |
|--------|---------|
| `id()` | URL prefix, nav key and SSE event name, e.g. `ledger` |
| `title()` | nav and tile title |
| `health()` | `Ok`, `NotSetUp { why, fix }`, `Unavailable { why }` or `Error { message }` |
| `tile()` | the home-page tile body (only called when healthy) |
| `routes(shell)` | an axum `Router`, nested under `/<id>` |
| `watch_paths()` | files and directories whose changes mean "reload" |
| `invalidate()` | drop cached state after a change |

All sources are listed in one place, `viewer::source::registry`, in nav order.

**Health.** `health()` must not panic or block for long. Unhealthy results are
cached for 5 s, healthy ones until the next change. Every request under
`/<id>` first checks health. If the source isn't healthy, the viewer renders a
page with the reason and, for `NotSetUp`, the command that fixes it (HTTP 200,
never a 500). The home page shows the same box in place of the tile.

| Source | Not set up when | Fix shown |
|--------|-----------------|-----------|
| ledger | not a git repository | `jj git init --colocate   # or: git init` |
| ledger | ledger not initialised | `ledger init --machine <machine-id>` |
| issues | git-bug missing, untested version, no identity, not a repository | the install or `git bug user new …` command |
| issues | SHA-256 repository | `Unavailable`: git-bug 0.12 cannot open it |
| orchestrator | always | `Unavailable`: not implemented; see `docs/runtime-spec.md` |

## Routes

| Route | Content |
|-------|---------|
| `/` | one tile per source |
| `/ledger` | groups with candidate counts and last activity, text filter; ungrouped candidates |
| `/ledger/group/<g>` | comparison table (one row per recorded attempt: harness, model, gates, decision, tokens in/out/cached, turns, cost, duration); timeline of events; gate chips (pass/fail/…); decisions with reasons; for `bug:<id>`, a link to the issue |
| `/ledger/cand/<tree>` | meta (blob values viewable), attestations with logs, decisions, resulting commit, diff against the base |
| `/ledger/blob/<oid>` | a blob, only if a ledger event references it |
| `/ledger/why?commit=<rev>` | commit → decision → candidate → gates → meta |
| `/ledger/status` | unsynced event count, conflicts |
| `/ledger/efficiency` | `ledger::stats` buckets (see Efficiency); `/efficiency` redirects here with its query string |
| `/issues` | list; filters `status`, `type`, `prio`, `state`, `q` (text) |
| `/issues/ready` | the ready queue |
| `/issues/<id>` | body, comments, labels, relations with statuses, ledger group link |
| `/issues/<id>/tree` | trees: hierarchy (parent → children), what it waits on, what waits on it |
| `/issues/lint` | lint findings |
| `/issues/new` | GET: form. POST: create, then 303 to `/issues/<short>`; on a validation error, 422 with the form re-rendered |
| `/issues/pick`, `/pick/chip`, `/pick/none` | htmx fragments for the form's title-search pickers |
| `/events` | Server-Sent Events (see Live updates) |
| `/static/<file>` | embedded htmx, SSE extension, CSS |

**Efficiency.** `/ledger/efficiency?by=K&by=K&from=D&to=D&prefix=P` buckets
attempts with `ledger::stats` (ADR 0034) by up to three keys (default
`harness`, `model`; `by=` empty means one bucket), recorded from `from` to
`to` inclusive (default: the last 30 days) in groups starting with `prefix`.
Columns: candidates, gates passed, promoted, median and p90 of
`tokens_in+tokens_out`, median `cost_usd`, median `duration_s`. Each value
shows how many candidates had it, e.g. `(12/30)`, and its tooltip says
"cost known for 12/30 (1 not a number)". "Gates passed" also requires every
required gate of the `default` policy in `.atelier/gates.toml`. The home
ledger tile adds the median `cost_usd` of promoted candidates among those
recorded in the last 30 days, with how many had a cost. Everywhere,
records tagged `rebased_from` (a rebase made when landing, not an attempt;
`review-spec.md` §6.1) are left out.

**Diff base.** A candidate's diff is against the tip of the branch `main`, or
`master` if there is no `main` (`ledger::query::main_base`). Diffs are unified,
coloured on the server, and limited to 200 files and 1 MiB per blob; binary and
oversized files are listed without content.

## Security model

The threat is another web page in the user's browser, or another user on the
machine, reaching the viewer.

1. **Loopback only.** The listener binds `127.0.0.1:<port>`, never a wildcard.
2. **Host check.** A request whose `Host` isn't exactly `127.0.0.1:<port>` or
   `localhost:<port>` gets 403. This defeats DNS rebinding.
3. **Startup token.** 32 random bytes, hex-encoded, new for each process. A
   request carrying `?t=<token>` (compared in constant time) gets a 303 to the
   same URL without `t`, setting the cookie `atelier-view-<port>=<token>;
   HttpOnly; SameSite=Strict; Path=/`. A wrong token gets 403. Any other
   request without that cookie gets 403.
4. **CSRF.** Every request other than GET and HEAD must carry the CSRF token,
   either as form field `csrf` or header `x-csrf-token`, or it gets 403. The
   token is random per process and is rendered into every form. Bodies are
   limited to 1 MiB. GET handlers never write.
5. **Headers on every response:** a strict `Content-Security-Policy`
   (`'self'` only, no inline script, `frame-ancestors 'none'`),
   `X-Frame-Options: DENY`, `Referrer-Policy: no-referrer`,
   `X-Content-Type-Options: nosniff`, `Cache-Control: no-store`. No CORS headers
   are ever sent.
6. htmx is configured with `allowEval: false` and `allowScriptTags: false`.
   All dynamic text goes through maud, which escapes it.

## Live updates

- A background thread watches every source's `watch_paths()` with `notify`.
  Missing paths are retried every 2 s. Events are debounced for 250 ms. If
  watching fails, or with `--poll`, it polls a metadata fingerprint (path,
  length, mtime) instead, by default every 3 s.
- On a change, the source's `invalidate()` runs, and `/events` sends an SSE
  event named after the source id, with data `changed`.
- Pages subscribe with the htmx SSE extension. `<main>` re-fetches its own URL
  on `sse:<id>` and swaps itself; home tiles re-fetch `/` and swap
  `#tile-<id>`. No JSON API is involved.

Watched paths: the ledger watches `<git-common-dir>/ledger/`, `refs/ledger`,
`refs/ledger-remotes` and `packed-refs`; the
issues source watches `refs/bugs`, `refs/identities` and `packed-refs` in
the git common dir. Not `git-bug/`: git-bug rewrites its cache there on
every read, so watching it makes every page that shows issues reload itself
in a loop (and resets forms on it).

## Open questions

- Multi-repository: a repository switcher, one `RepoCtx` per repository.
- Orchestrator source: implement against `docs/runtime-spec.md`.
