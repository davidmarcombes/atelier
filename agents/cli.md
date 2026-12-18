# Building CLI output (`ledger`, `issues`, `atelier`)

Rules: `docs/cli-conventions.md`. Decision: ADR 0035. Shared code: `crates/cliout`.

## Using the tools as an agent

- Don't pass `--format` when you pipe or capture output: you get `compact`,
  the cheapest format to read. Ask for `--json` only when you need a nested
  field compact doesn't carry.
- Compact lines are TAB-separated and never have a header. Split on TAB, not
  on spaces. `-` means absent.
- On failure stdout is empty and stderr has `error<TAB><class><TAB><message>`;
  branch on the class, not the message.
- `<tool> <command> --help` ends with examples; read them before guessing flags.

## Adding or changing a command

1. Build all three renderings in one place (`Output { human, json, compact }`
   or equivalent); never derive compact by post-processing human text.
2. Write compact lines with `cliout::push` / `cliout::line`; they escape
   fields. Use `short`, `opt`, `flag`, `list`, `nonempty` for ids, absent
   values, booleans, lists and empty strings.
3. Add the fields to the command's table in its spec (`docs/ledger-spec.md`
   §8, `docs/issues-spec.md`, `docs/atelier-spec.md`). Append fields, don't
   reorder.
4. Add 1–3 `Examples:` to the subcommand's `after_help`. Keep the top-level
   `--help` near 25 lines (`cargo run -p <crate> -- --help | wc -l`).
5. Extend the crate's compact snapshot test. Accept new snapshots with
   `INSTA_UPDATE=always cargo test -p <crate>`, then read the `.snap` diff;
   a later run must pass with no update.
6. Errors: give each error a stable kebab-case class. Warnings that don't stop
   the command go to stderr (`cliout::warning_line`) and, in JSON, into a
   `warnings` array.

## Don't

- Don't print progress or banners to stdout in compact mode.
- Don't put a header line on compact output, even for tables.
- Don't put `cliout` code in a crate that only one tool needs; keep
  tool-specific formatting in the tool.
