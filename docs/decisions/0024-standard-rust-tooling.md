# 0024. Standard Rust tooling: strict lints, cargo-deny, cargo-machete

- Status: Accepted
- Date: 2026-12-17

## Context
The gates were fmt, clippy (default lints) and tests. Nothing checked dependency licenses, advisories or sources, unused dependencies, or broken doc links, and the gate commands lived only in prose, so humans, agents and CI could drift apart.

## Decision
- Lints live in the root `Cargo.toml` `[workspace.lints]`: `clippy::pedantic` as the baseline, plus `unwrap_used`, `dbg_macro`, `todo`, `unimplemented`, `str_to_string`, `semicolon_if_nothing_returned`, and some rustc lints (`unsafe_code` forbidden). Allowed: `missing_errors_doc`, `must_use_candidate`, `module_name_repetitions` (noise for a CLI crate) and `assert_is_empty` (its rewrite reads worse).
- `cargo deny` with `deny.toml`: RustSEC advisories, crates.io only, no wildcards, permissive licenses only, plus per-crate exceptions that each give a reason (first one: `uluru`, MPL-2.0, pulled in by gix). Duplicate versions warn and don't fail. The allow-list is a policy, not an inventory, so allowed licenses no dependency uses are not reported.
- `cargo machete` for unused dependencies.
- rustdoc with `-D warnings`.
- `scripts/check.sh` is the single entry point (`--fast` runs unit tests only). CI (GitHub Actions, Linux and Windows) runs the same script.

Not adopted for now: nextest, coverage, typos, miri, cargo-udeps (nightly only).

## Consequences
New code must pass pedantic clippy. A new dependency with an unlisted license or a known advisory fails the gates until someone writes down a reason. Contributors need `cargo-deny` and `cargo-machete` installed; the script names the install command when they are missing.
