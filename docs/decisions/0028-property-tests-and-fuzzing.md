# 0028. Property tests in the gates, fuzzing on demand

- Status: Accepted
- Date: 2026-12-18

## Context
The gates (ADR 0024) run example-based tests only. The riskiest code is a few
pure functions: the ledger's derived state, which must agree across machines
whatever order their files arrive in; the issue graph (ready queue, cycle
checks, unblocking); and the viewer's request parsing in front of the
security checks. Examples cover the cases someone thought of. The first
property run found a case nobody had: a conflict that couldn't be settled
(ADR 0027).

## Decision
- **proptest** (dev-dependency only) checks the invariants listed in
  `agents/verification.md`, in `crates/*/tests/properties.rs` and the
  viewer's `security` unit tests. They run in `cargo test`, so in every gate
  and in CI. Failure seeds (`*.proptest-regressions`) are committed and
  re-run first.
- **cargo-fuzz** targets live in `fuzz/`, a separate crate outside the
  workspace, with seed inputs in `fuzz/seeds/`. They need nightly, so they
  aren't a gate. Run them after changing a parser, and in a CI job that runs
  each target for a bounded time on Linux.
- **Kani** (bounded model checking) is not adopted for now. Its harnesses
  need a Linux toolchain with a C compiler, which the main dev machine
  doesn't have. It stays the next step for the security helpers.
- Full proof tools (Verus, Creusot, Prusti) are not adopted. They need code
  written for them, which doesn't pay at this scale.

## Consequences
- `cargo test` gets about 3 s slower. Property tests are deterministic per
  seed but explore new cases each run; a new failure is a real bug or a wrong
  property, never something to skip.
- Changing a rule in the ledger or issues specs means updating the matching
  property in the same change.
- The fuzz crate has its own `Cargo.lock` and isn't checked by cargo-deny or
  clippy in the gates. It only exists to drive the libraries.
