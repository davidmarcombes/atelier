# Working on the viewer (`crates/viewer`, `atelier-view`)

Spec: `docs/viewer-spec.md`. Decision: ADR 0026. Also read `agents/rust.md`.

## Rules

1. **Read through libraries only.** Never parse ledger files, `refs/ledger/*`,
   `refs/bugs/*` or git-bug output in the viewer. If a library lacks a read
   function, add it to that library (`ledger::query`, `issues::api`) with
   tests, in the same change.
2. **Every write goes through a library function**, behind a POST form that
   carries the CSRF token (`input type="hidden" name="csrf" value=(shell.csrf())`).
   GET handlers never write. Today the only write is `Issues::create`.
3. **No external assets.** No CDN, font, image or script from the internet.
   Third-party front-end files are vendored in `crates/viewer/static/` and
   recorded in `VENDORED.md` with version, license and sha256.
4. Don't weaken `src/security.rs` (bind, Host, token cookie, CSRF, headers)
   without an ADR. No CORS headers, no inline `<script>` or `style=` (the CSP
   blocks them).
5. A source must never make a page 500 because its tool is missing. Map the
   error to `Health::NotSetUp { why, fix }` with the exact fix command.
6. Run blocking library calls through `sources::render` (the blocking pool).
7. Cross-tool links go in `src/links.rs`, not in the libraries.

## Add a source

1. Create `src/sources/<id>.rs` with a type implementing `source::Source`
   (copy `orchestrator.rs` as the skeleton, `ledger.rs` for a full example):
   - `health()`: cheap; distinguish "not set up" (with fix) from errors;
   - `tile()`: a few counts for the home page;
   - `routes()`: relative routes (`/`, `/thing/{id}`); they're nested under
     `/<id>` and only run when healthy;
   - `watch_paths()`: what to watch; `invalidate()`: clear your `Cached<T>`.
2. Declare the module in `src/sources/mod.rs` and add it to
   `source::registry` (the order is the nav order).
3. Pages: build them with `layout::page(&shell, &Page { active, title, uri,
   live }, &body)`. `live: &["<id>"]` makes `<main>` refresh on your SSE event.
4. Tests in `tests/`: a "not set up" test in `not_set_up.rs`, and route
   tests with `tower::ServiceExt::oneshot` against a fixture repo
   (`tests/common`). Tests that need an external binary must skip cleanly,
   printing `SKIPPED`, when it's missing.
5. Update the routes and sources tables in `docs/viewer-spec.md`.

## Run it

```sh
cargo run -p viewer --bin atelier-view -- --repo <scratch-repo>
```

Open the printed `http://127.0.0.1:7777/?t=…` URL. Use a scratch repository,
not this one (`AGENTS.md`, rule 2).
