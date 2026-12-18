# 0035. CLIs print compact output when piped

- Status: Accepted
- Date: 2026-12-18

## Context
Agents call `ledger`, `issues` and `atelier` many times per task, and every
byte they read costs tokens. Human output is padded and decorated; JSON
repeats field names. Each CLI had its own `--json` and error format.

## Decision
`docs/cli-conventions.md` defines, for all three CLIs: `--format
human|json|compact` with `--json` as an alias; the default is human on a
terminal and compact otherwise. Compact is tab-separated with a fixed,
documented field order, 8-hex short git ids (7-character git-bug ids for
issues), `-` for absent, `0`/`1`, no headers or summaries; warnings and
errors go to stderr as `warning|error<TAB>class<TAB>message`. Every
subcommand's `--help` has 1–3 examples and the top-level help stays near 25
lines. The shared helpers live in a new crate, `cliout` (only clap), since
three crates need them. Compact output is snapshot-tested with `insta`
(dev-dependency). `ledger --json` errors become `{"error":{"kind","message"}}`
with stable kinds, like `issues` and `atelier`.

## Consequences
- Scripts that relied on human output when piped get compact instead; they
  must pass `--format human` (or better, `--json`).
- Compact fields are an interface: append, don't reorder; a snapshot diff is
  an interface change.
- `ledger --json` errors are no longer a bare string. `anyhow` is gone from
  the workspace.
