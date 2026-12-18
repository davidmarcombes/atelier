# gates.toml: specification

> **DRAFT.** The format and the runner's contract are settled; the runner
> (`gates`) isn't built yet. Today agents read the gates from
> `agents/gates.md`, which `atelier init` renders from this file, and
> `atelier run` calls `gates run` as specified below (atelier-spec §8,
> ADR 0037).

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

## Runner contract: `gates run`

`atelier run` calls an external `gates` binary (found as `ATELIER_GATES`,
then on `PATH`) in its gating stage [0037]:

```
gates run --cand <tree> --workspace <path> [--policy <name>] --format json
```

1. **Tree check first.** Before running anything, `gates` checks that the
   workspace's current tree (after a jj snapshot) equals `--cand`. If not, it
   is a gates error: nothing runs, nothing is attested.
2. It runs the gates of `.atelier/gates.toml` (or the named `--policy`) in the
   workspace, as described above, and attests each result to the ledger:
   `ledger attest <tree> --check <name> --outcome pass|fail|skip|error` with
   the gate's captured output as a `log` blob.
3. **stdout holds only the JSON document**; progress and diagnostics go to
   stderr (atelier appends them to the job's `out.log`).

```json
{
  "v": 1,
  "candidate": "bf2f05b96b24d9950e5744e0817253ea45051396",
  "policy": "rust-default",
  "passed": false,
  "gates": [
    { "name": "test", "required": true, "outcome": "failed", "exit_code": 101,
      "duration_s": 41.2, "log": "2296ea5192cbf1e31ca60be817a36b173dbc25fb" },
    { "name": "lint", "required": false, "outcome": "passed", "exit_code": 0,
      "duration_s": 3.1, "log": "42e4d537fdc12ce394420f6b91a6086215fa37fc" }
  ]
}
```

| Field | Meaning |
|-------|---------|
| `v` | 1; a consumer rejects other values |
| `passed` | every required gate passed |
| `gates[].outcome` | `passed`, `failed`, `timeout`, `skipped` or `error` (could not start) |
| `gates[].exit_code` | the gate's exit code; `null` if it timed out, was skipped or didn't start |
| `gates[].log` | ledger blob id of the captured output; `null` if none |

Outcomes map to the ledger as `passed`→`pass`, `failed`/`timeout`→`fail`,
`skipped`→`skip`, `error`→`error`. A **timeout on a required gate counts as
failed**. A failed optional gate doesn't change the result (`passed` stays
true, exit 0) but is listed.

| Exit | Meaning |
|------|---------|
| 0 | every required gate passed (`"passed": true`) |
| 1 | at least one required gate failed, timed out or errored (`"passed": false`) |
| ≥ 2 | gates error: bad arguments or config, tree mismatch, attesting to the ledger failed. The JSON may be missing |

atelier treats exit 0 and 1 with a JSON document whose `v` is 1 and whose
`passed` agrees with the exit code as a gate result; anything else fails the
job's gating stage.
