# Rust in atelier

## Toolchain and layout

- Toolchain pinned in `rust-toolchain.toml` (1.100.1), edition 2024, resolver 3.
- Crates live in `crates/<name>/`. Workspace lints come from `Cargo.toml`;
  every crate has `[lints] workspace = true`.
- `unsafe` is forbidden workspace-wide. Don't relax it.

## Style

- `cargo fmt --all` before every gate run. Default rustfmt settings; don't add
  a `rustfmt.toml`.
- Lint policy lives in root `Cargo.toml` `[workspace.lints]`: `clippy::pedantic`
  plus a few extras, four pedantic lints allowed (ADR 0024). Clippy must be
  clean with `-D warnings`. Fix the code; an `#[allow]` needs a comment saying
  why, on the narrowest item. Changing the policy itself needs an ADR.
- `unwrap`/`expect` are allowed only in tests (`#[allow(clippy::unwrap_used)]`
  on the test module). In other code, propagate errors.
- Prefer small, named types (`Oid`, `MachineId`) to bare `String`s at module
  boundaries. Validate in `TryFrom`/`FromStr`.
- Keep pure modules pure: `event` does no I/O.
- Paths: use `Path`/`PathBuf` and `join`, never string concatenation (this
  runs on Windows too).
- Text written by the ledger uses `\n` line endings, never `\r\n`.

## Errors

- **Library code** (`src/lib.rs` and its modules): return
  `crate::Result<T>` with `crate::Error`, a `thiserror` enum. Add a variant per
  distinct failure, with a message that says what was expected. No `anyhow`
  in the library.
- **Binary** (`src/main.rs`): `anyhow` only. Add `.context("…")` at the
  points where the user needs to know which step failed.
- With `--json`, errors are `{"error": "..."}` on stdout. Without it, they go
  to stderr prefixed `ledger:`. Exit code is non-zero either way.
- Never panic on user input or repository content.

## Output

- Human output goes to stdout, diagnostics to stderr.
- `--json` prints exactly one JSON document. Build it from `Serialize` types,
  not ad-hoc `json!`, except in error paths.

## Dependencies

Current workspace deps: `anyhow clap serde serde_json thiserror gix rusqlite
time ulid`. Before adding one:

1. Check whether an existing dep or std already covers it.
2. Add it to `[workspace.dependencies]` in the root `Cargo.toml` with the
   minimal feature set and a comment saying why. Reference it in the crate as
   `dep = { workspace = true }`.
3. State the reason in your final report. If it's significant (new
   capability, C code, network, async runtime), write an ADR (`agents/docs.md`).
4. Run `cargo tree -d` and mention any new duplicate versions.
5. `cargo deny check` (licenses, advisories, sources; policy in `deny.toml`)
   and `cargo machete` (unused deps) must pass. Don't widen the license
   allow-list without stating why; prefer a per-crate `exceptions` entry
   with a comment (ADR 0024).

Rejected so far: `chrono` (use `time`), `blake3` (git blob ids suffice). See ADR 0013.
No async runtime without an ADR. Test-only crates such as `tempfile` go in
`[dev-dependencies]` and still need a stated reason.

## Tests

- Unit tests live next to the code (`mod tests`).
- Every serde type that's persisted needs a round-trip test against a literal
  JSON string.
- Tests that need git repos go in `crates/ledger/tests/` and use the harness
  in `tests/common/mod.rs` (`World::new`, `world.clone`, `clone.ok/err`). Never
  use this repo's `.git`. No temp-dir crate: use `CARGO_TARGET_TMPDIR`.
