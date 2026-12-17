# Gates: what must pass before a task is "done"

Run these from the repo root, in this order. All must succeed.

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

If `fmt --check` fails, run `cargo fmt --all` and re-run all three.

## Also check

- `jj st` shows only the files you meant to change. No scratch files, no
  `target/`.
- Behavior or decision changed? Then `docs/ledger-spec.md` and/or a new ADR are
  part of the same change (`agents/docs.md`). The spec's `jsonl` examples are
  tested by `event::tests::spec_examples_roundtrip`.
- Added a dependency? The reason is written down (`agents/rust.md`).
- `AGENTS.md` ≤ ~100 lines, each `agents/*.md` ≤ ~80 lines.

## Reporting

In your final message, for each gate say **pass** or **fail**, and paste:

- for failures: the first error and its location, verbatim;
- for `cargo test`: the `test result:` summary line(s).

Never say "done" with a failing gate. If a gate can't run (missing tool,
network), say so explicitly and say what you did instead.
Don't weaken a gate (deleting tests, adding `#[allow]`, `#[ignore]`) to make
it pass without asking.
