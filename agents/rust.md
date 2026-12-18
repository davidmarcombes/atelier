# Rust in atelier

## Toolchain and layout

- Toolchain pinned in `rust-toolchain.toml` (1.100.1), edition 2024, resolver 3.
- Crates live in `crates/<name>/`. Workspace lints come from `Cargo.toml`;
  every crate has `[lints] workspace = true`.
- `unsafe` is forbidden workspace-wide except in `crates/winproc`, which
  holds only the Windows calls themselves behind a safe interface; every
  unsafe block there has a `SAFETY:` comment (enforced by
  `unsafe_op_in_unsafe_fn` and `clippy::undocumented_unsafe_blocks`). Don't
  relax it anywhere else, and keep decisions (timeouts, statuses) out of
  `winproc`.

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
- Text written by the ledger uses `\n` line endings, never `\r\n`.

## Every OS (ADR 0038)

Windows, Linux and macOS are all first-class. A feature works on all three
or fails with a clear message saying why and what would make it work; it
never silently degrades.

- **OS differences live in adapters**: processes in
  `crates/atelier/src/proc/` (`unix.rs`, `windows.rs`, one interface),
  Windows calls in `crates/winproc`. Elsewhere, `cfg(windows)` is for facts
  about the OS itself (path syntax, a git setting, a doctor check, a retry
  on a Windows error code), never to switch a feature off.
- **Processes**: spawn through `exec` (`Runner`, `spawn_supervised`); kill
  trees through `proc`, never `kill`/`taskkill` commands. Resolve programs
  with `which` first (`exec::resolve`); a missing program is a typed error
  naming it and what needed it.
- **Shared files**: appends under a lock (`std::fs::File::lock`), never
  relying on `O_APPEND`; rewrites through `ledger::files::write_atomic`
  (temp file, rename, retried on Windows); reads through
  `ledger::files::read` (retries once); readers skip a final line without
  `\n` (`complete_lines`). A child process must never inherit a lock's
  handle. New shared files get a concurrent reader/writer test that passes
  on Windows.
- **Paths**: `Path`/`PathBuf` and `join`, never string concatenation. Paths
  stored in JSON or TOML use `/` and are repo-relative where possible
  (`jobs::store::portable`/`native`). Keep generated names short (Windows
  `MAX_PATH`).
- **Line endings**: files we write are LF; templates are LF (a test checks).
- **Tests**: run the same on every OS. Helpers (fake agents, fake gates) are
  Rust examples, not shell scripts. Gate a test by OS only when the feature
  itself is OS-specific, and say so in a comment.
- **Before saying done** on code that touches processes, files or paths:
  run the tests on Windows and on Linux (WSL is fine); CI runs both.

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

Current workspace deps: see `[workspace.dependencies]` in the root
`Cargo.toml` (each has a comment saying why). Before adding one:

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
