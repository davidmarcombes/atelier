# CLI output conventions — DRAFT

Every atelier CLI (`ledger`, `issues`, `atelier`) follows these rules [0035].
Their per-command field orders are in each tool's spec. The shared code is the
`cliout` crate.

## Formats

`--format human|json|compact`, global (before or after the subcommand).
`--json` is an alias for `--format json`; giving both is an error.

| Format | For | Shape |
|--------|-----|-------|
| `human` | people at a terminal | aligned text, headings, summaries; may change freely |
| `json` | programs that want structure | one JSON document on stdout, fields in declaration order |
| `compact` | agents and shell pipelines | tab-separated lines (below); stable |

Default: `human` when stdout is a terminal, else `compact`. An agent that
pipes output gets compact without asking; a script that wants JSON asks for it.

## Compact

- One record per line, fields separated by one TAB, lines end with `\n`.
- No header, no summary, no blank lines, no colors, no padding.
- Fixed field order per command, documented in the spec. Adding a field at
  the end is compatible; reordering or removing one is a breaking change.
- Inside a field, TAB, LF, CR and backslash are written `\t`, `\n`, `\r`, `\\`.
- An absent value is `-`. A boolean is `0` or `1`. A list is one field,
  comma-separated, `-` when empty. Times are RFC 3339 UTC.
- Ids are short: git objects (trees, commits) cut to 8 hex digits; git-bug
  issues use the 7-character human id; ledger event ids stay full ULIDs.
- When a command prints several kinds of record, the first field names the
  kind (`event`, `conflict`, `label`, …). Single-record outputs of the same
  kind have no tag. Key/value outputs (`ledger status`) print `key<TAB>value`.
- Nothing on stdout on error. Exit codes are unchanged across formats.

## Stderr

Warnings and errors go to stderr, in every format except json (where errors
are the JSON document on stdout, and warnings are a field of it):

- compact: `warning<TAB><class><TAB><message>` and
  `error<TAB><class><TAB><message>`;
- human: `<tool>: warning: <message>` and `<tool>: <message>`.

Classes are stable kebab-case words (`not-a-repo`, `malformed`, …); messages
are for people and may change.

## Help

- Every subcommand has 1–3 examples in `after_help`, under `Examples:`, each a
  complete command line with a one-line comment. A unit test in each crate
  checks that every subcommand has some.
- The top-level `--help` stays around 25 lines: commands, global flags, two
  examples. No `help` subcommand (`--help` works everywhere).
- Flag help is one short line; long explanations go in the spec.

## Tests

Snapshot every command's compact output with `insta` (file snapshots under
`tests/snapshots/` or `src/snapshots/`), with ids, times and hashes replaced
by placeholders. A changed snapshot is a changed interface: review it, and
update the spec in the same change.
