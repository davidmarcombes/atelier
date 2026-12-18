# 0026. Viewer: a separate local web process reading through libraries, with maud

- Status: Accepted
- Date: 2026-12-18

## Context
Reading the ledger and issues from two CLIs is slow for a human. We want one
local web UI over both, and later over the orchestrator. It must not become a
second implementation of either tool's storage, must not crash on a repository
where a tool isn't set up, and must be safe to run on a developer machine: any
web page in the browser can send requests to `localhost`.

## Decision
- A new crate, `crates/viewer`, binary `atelier-view`: a **separate process**
  that communicates with the other tools **through files only**. It reads each
  tool's state through that tool's library crate and never parses ledger files,
  refs or git-bug output itself. Missing read functions are added to the
  libraries (`ledger::query`, `issues::api`), with tests.
- Each tool is a **source** (`viewer::source::Source`): nav entry, home tile,
  routes, health, watched paths. Sources are registered in one function. A
  missing or uninitialised tool renders "not set up" with the fix command.
- Mostly read-only. The only write is creating an issue through `issues::api`.
- Security from the start: loopback bind, Host check, a per-process token that
  sets an HttpOnly SameSite=Strict cookie, CSRF tokens on every non-GET
  request, no CORS, no external assets (`docs/viewer-spec.md`).
- Stack: axum + tokio; htmx and its SSE extension vendored; hand-written CSS;
  no JS build step; `notify` file watching with a polling fallback.
- Templates: **maud** rather than askama. Templates are Rust expressions,
  checked by the compiler, escaped by default, and composed as functions, so
  there are no template files to keep in sync. askama's separate HTML files
  would suit designers better, but nobody here needs them.
- The future orchestrator publishes live state as files under
  `<git-common-dir>/atelier/runtime/` (`docs/runtime-spec.md`); anything
  durable goes to the ledger.

## Consequences
- The tools stay independent: the viewer can be down, and the CLIs and the
  orchestrator don't know it exists. Library APIs grow to serve it, which also
  gives them tests.
- Cross-tool links (issue ↔ `bug:<id>` ledger group) live in the viewer.
- Adds axum, tokio, maud, notify, tokio-stream and getrandom to the workspace,
  used by the viewer only.
- Every page reloads data from the libraries (with a cache cleared on file
  changes). That's fine at artisan scale; a slow source slows only its pages.
- Editing markup means recompiling.
- Vendored htmx must be updated by hand (`crates/viewer/static/VENDORED.md`).
