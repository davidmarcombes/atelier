# gates.toml: specification

> **DRAFT.** Only the format is settled. No runner exists yet: today agents
> read the gates from `agents/gates.md`, which `atelier init` renders from
> this file. A future `atelier gate` will run them (atelier-spec §8).

A **gate** is a command that must pass before a candidate can be promoted.
Each stack profile ships default gates (`templates/stacks/<name>/gates.toml`);
`atelier init` copies them to `.atelier/gates.toml`, where the project owns
them and may edit them.

## Format

```toml
version = 1                 # must be 1
policy = "rust-default"     # free-form name of this gate set

[[gate]]
name = "test"               # unique; used as the ledger check name
argv = ["cargo", "test"]  # argv, never a shell string
timeout_secs = 1800         # > 0
required_for_promote = true # false = advisory
ok_exit_codes = [0, 5]      # optional: exit codes that also pass (0 always does)
if_exists = "tsconfig.json" # optional: run only if this repo-relative path exists
```

Unknown keys are errors. Gate names are unique and `argv` is non-empty.

## Semantics (for the runner)

- Gates run in file order, from the repository root, through `mise exec --`
  so the pinned tools are used.
- A gate passes when it exits 0 or with a code in `ok_exit_codes`; it fails
  on any other code, on a timeout, or if it can't start. A gate whose
  `if_exists` path is missing is skipped, not passed.
- A candidate may be promoted when every `required_for_promote` gate passed
  on its tree. Results are recorded as
  `ledger attest <commit> --check <name> --outcome pass|fail`.

## Default gates

| Stack  | Gates                                                            |
|--------|------------------------------------------------------------------|
| rust   | fmt (`cargo fmt --check`), clippy (`-D warnings`), test, secrets |
| python | lint (`ruff check`), format (`ruff format --check`), types (`uv run --with mypy mypy .`), test (`uv run --with pytest pytest`, exit 5 = no tests is ok), secrets |
| node   | lint (`npm run lint --if-present`), types (`npx --no-install tsc --noEmit`, only with `tsconfig.json`), test (`npm test`), secrets |
| none   | secrets                                                          |

**secrets**, in every stack:
`gitleaks dir . --redact --no-banner --exit-code 3`. `--exit-code 3`
separates "leaks found" (3) from gitleaks' own errors (1). `dir` mode doesn't
read `.gitignore`, so `init` writes a `.gitleaks.toml` that extends the
default rules and allowlists the stack's ignored directories (`target/`,
`node_modules/`, `.venv/`, …) (`docs/atelier-spike.md` §7).

Note: `npm init -y` writes a `test` script that always fails; the node
`test` gate fails until the project has real tests.
