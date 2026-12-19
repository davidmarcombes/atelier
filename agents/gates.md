# Gates: what must pass before a task is "done"

Run from the repo root (Git Bash on Windows). It must end with
`all gates passed`:

```sh
scripts/check.sh            # everything (~1-2 min)
scripts/check.sh --fast     # while iterating: skips integration tests
```

It runs, in order, stopping at the first failure:

| Gate | Command | Catches |
|------|---------|---------|
| fmt | `cargo fmt --all --check` | formatting (fix: `cargo fmt --all`) |
| clippy | `cargo clippy --workspace --all-targets --locked -- -D warnings` | lint policy in root `Cargo.toml` |
| doc | `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps` | broken doc links |
| machete | `cargo machete` | unused dependencies |
| deny | `cargo deny check` | advisories, licenses, duplicate crates, sources (`deny.toml`) |
| test | `cargo test --workspace --locked` | unit, integration and property tests (`agents/verification.md`) |

The final run before "done" must be the full one, not `--fast`. CI
(`.github/workflows/ci.yml`) runs the same script on Linux and Windows.
Missing `cargo-deny`/`cargo-machete`: `cargo install --locked cargo-deny cargo-machete`.
The `issues` integration tests need git-bug 0.12.0 (on `PATH` or via
`ISSUES_GIT_BUG`). Without it they print `SKIPPED …` and pass; if that
happens, say so in your report.

## Also check

- `jj st` shows only the files you meant to change. No scratch files, no
  `target/`.
- Behavior or decision changed? Then the spec (`docs/ledger-spec.md` or
  `docs/issues-spec.md`) and/or a new ADR are
  part of the same change (`agents/docs.md`). The spec's `jsonl` examples are
  tested by `event::tests::spec_examples_roundtrip`.
- Added a dependency? The reason is written down (`agents/rust.md`).
- Changed a parser? Run its fuzz target for a minute (`agents/verification.md`).
- `AGENTS.md` ≤ ~100 lines, each `agents/*.md` ≤ ~80 lines.

## Project gates (`gates` v1)

Projects define their gates in `.atelier/gates.toml` (`docs/gates-spec.md`;
templates in `templates/stacks/*/gates.toml`, rendered into each project's
`agents/gates.md`). When you write or change one:

- `gates run` reads the policy from the **base commit**, never the
  candidate (ADR 0039): a change to it judges later work, not its own.
- Plain `argv`, no shell and no wrapper (`mise exec --`); scripts live in
  `.atelier/gates/` and are named in `argv`.
- Run `gates check` (`cargo run -p gates -- check --file …`) before
  proposing a policy change, and keep `docs/gates.schema.json` current
  (`gates schema`; a test checks it).

## Reporting

In your final message, for each gate say **pass** or **fail**, and paste:

- for failures: the first error and its location, verbatim;
- for `cargo test`: the `test result:` summary line(s);
- any `cargo deny` warnings (e.g. new duplicate versions) even when it passes.

Never say "done" with a failing gate. If a gate can't run (missing tool,
network), say so explicitly and say what you did instead.
Don't weaken a gate (deleting tests, adding `#[allow]`, `#[ignore]`) to make
it pass without asking.
