# Property tests and fuzzing

Decision: ADR 0028. Property tests run in `cargo test`, so they're a gate.
Fuzzing needs nightly and is run on demand.

## Invariants checked

| Where | Invariant |
|-------|-----------|
| `crates/ledger/tests/properties.rs` | derived state doesn't depend on how machines' files are interleaved |
| same | state, effective decisions, commits and conflicts follow spec §4 exactly |
| same | resolving every id a conflict lists settles it (ADR 0027) |
| same | every event round-trips through JSONL; corrupt input never panics |
| same | `stats` buckets partition the attempts; aggregates never count a missing or invalid value; stats don't depend on interleaving |
| same | well-known parsers never panic and read back any count; `validate` flags `missing-base` exactly when `base` is absent |
| `crates/issues/tests/properties.rs` | `ready` is exactly spec §5, sorted by prio, age, id |
| same | `unblocked_by_closing(x)` is exactly what closing `x` unblocks |
| same | `would_cycle` matches reachability; `cycles` finds every cyclic graph, and only real cycles |
| same | trees terminate and show each reachable issue once |
| same | labels written by `issues` decode back; any string decodes |
| `crates/viewer/src/security.rs` (tests) | `parse_form` inverts browser encoding; never panics |
| same | `split_token` removes exactly the token; `constant_time_eq` is equality |

## Rules

1. When you change a rule in a spec, change its property in the same change.
   Don't weaken a property to make it pass: a failure is a bug in the code or
   in the property. Say which in your report.
2. Commit `*.proptest-regressions` files that a real failure produced. They
   are re-run first. Delete ones produced by experiments (e.g. deliberately
   broken code).
3. A new pure function with a rule ("always", "never", "exactly") gets a
   property, not only examples. Generate small inputs (a few machines, trees
   or issues) so cases collide often.
4. Check that a new property can fail: break the code on purpose once, see it
   fail, restore it.

## Fuzzing

Targets in `fuzz/fuzz_targets/`, seeds in `fuzz/seeds/<target>/`:

| Target | Input |
|--------|-------|
| `ledger_jsonl` | an events file: parse, re-encode, derive state |
| `issues_listing` | `git-bug bug --format json` output: parse, every graph query |
| `viewer_request` | form body, query string, Host header |

```sh
rustup toolchain install nightly --profile minimal   # once
cargo install --locked cargo-fuzz                    # once
mkdir -p fuzz/corpus/ledger_jsonl                    # from the repo root
cargo +nightly fuzz run ledger_jsonl fuzz/corpus/ledger_jsonl fuzz/seeds/ledger_jsonl -- -max_total_time=60
```

The first directory receives new inputs, so it must be `fuzz/corpus/<target>`,
never `fuzz/seeds/`. On Windows, put the MSVC AddressSanitizer runtime on
`PATH` first (the directory holding `clang_rt.asan_dynamic-x86_64.dll`, under
`VC/Tools/MSVC/<version>/bin/Hostx64/x64`), or the target exits with
`STATUS_DLL_NOT_FOUND`.

Run the target for a parser after changing it. A crash leaves an input in
`fuzz/artifacts/<target>/`. Turn it into a regular test, fix, and keep the
test. `fuzz/corpus/` and `fuzz/artifacts/` are git-ignored.
