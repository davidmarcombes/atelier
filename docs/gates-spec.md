# gates: specification (v1)

A **gate** is a check a candidate must pass before it can be promoted. A
**policy** is an ordered list of gates. `gates` (crate `crates/gates`, lib +
bin) runs a policy against a candidate and attests each result to the
ledger. Policies are read from the candidate's **base commit**, never from
the candidate [0039].

Each stack profile ships default gates (`templates/stacks/<name>/gates.toml`);
`atelier init` copies them to `.atelier/gates.toml`, where the project owns
them, and renders the default policy into the project's `agents/gates.md`.

## Format: `.atelier/gates.toml`

```toml
v = 1                       # required; must be 1
log_max_bytes = 5000000     # optional: largest log kept per gate (≥ 1024)

[gate.test]                 # the name is the ledger check name
argv = ["cargo", "test"]    # a command, never a shell string…
timeout_s = 600             # default 600; ≥ 1
required = true             # default true; false = advisory
env = { RUST_BACKTRACE = "1" }  # extra variables (command gates only)

[gate.tests-touched]
builtin = "tests-touched"   # …or a built-in gate (exactly one of the two)
params = { paths = ["tests/**"] }

[policy.default]            # a policy named `default` must exist
gates = ["test", "tests-touched"]
```

The Rust types in `gates::format` are the format: unknown fields are errors.
Its JSON Schema is generated from them: `gates schema`, committed as
[`gates.schema.json`](gates.schema.json) (a test fails if it is out of date).
Rules the schema can't express, checked by `gates check` and before every
`run`:

- names (gates and policies) use `[A-Za-z0-9._-]`, starting with a letter or
  digit; TOML itself rejects a repeated table;
- exactly one of `argv` (non-empty, first element non-empty) and `builtin`;
- `params` only on built-ins, with the keys each built-in takes; `env` only
  on commands, with real variable names;
- every name a policy lists is a gate, listed once; `default` exists;
- an `argv` element starting with `.atelier/gates/` is a **script**: a plain
  path with `/`, no `..`.

`gates check` also checks this machine: each command's program resolves
(`which`, honouring `PATHEXT`), and each script exists.

### Scripts

Scripts live in `.atelier/gates/` and are named in `argv`, usually after an
interpreter: `["uv", "run", ".atelier/gates/check.py"]`. At run time the
whole `.atelier/gates/` comes from the base commit, and script arguments are
replaced by the absolute path of that copy; the command still runs in the
workspace.

### Commands are plain

The runner wraps nothing (no `mise exec --`, no shell). Run `gates` with the
project's tools on `PATH` (an activated mise shell, or `mise exec -- gates
…`); the gate's environment keeps that `PATH`.

## Commands

All take `--format human|json|compact` (`docs/cli-conventions.md`) and
`--git-dir` / `LEDGER_GIT_DIR` for the ledger's repository.

```
gates run --cand <tree> --workspace <path> [--policy p] [--base <commit>]
gates check [--file <path>]            # default .atelier/gates.toml
gates show [--policy p] [--base <commit> | --cand <tree>]
gates schema
```

| Command | Exit |
|---------|------|
| `run` | 0 every required gate passed; 1 one failed, timed out or errored; 2 gates error |
| `check` | 0 no problem; 1 problems found; 2 the file can't be read |
| `show` | 0; 2 gates error |
| `schema` | 0 |

`show` resolves the policy exactly as `run` would (base commit: `--base`,
else the recorded base of `--cand`, else `main`) and prints each gate with
its command, the program it would start and its definition hash.

Compact output:

| Command | Lines |
|---------|-------|
| `run` | `gate name outcome required duration_s exit_code log`, then `result candidate policy passed` |
| `check` | `problem at message` per problem, or `ok gates policies` |
| `show` | `policy name base`, then `gate name required timeout_s definition program command` |

## Running (`gates run`)

1. **Ledger.** Opened from `--git-dir`, else from the workspace (jj
   secondary workspaces lead to their repository). The ledger must be
   initialised and the candidate recorded (`not-recorded` otherwise).
2. **Tree check.** `jj -R <workspace> log -r @` (which snapshots the working
   copy; jj is `$GATES_JJ` or `jj` on `PATH`); the tree of that commit must
   equal `--cand`. Otherwise a gates error (`tree-mismatch`): nothing runs,
   nothing is attested.
3. **Policy from the base** [0039]. Base: `--base`, else the `base` meta key
   of the candidate's most recent `record` event; neither → `no-base`.
   `.atelier/gates.toml` and `.atelier/gates/` are extracted from the base
   tree into a temporary directory. A base without the file, an invalid
   file or an unknown `--policy` → `config`. The candidate's own copy is
   never read, except by the `gates-config` built-in.
4. **Gates run one at a time**, in policy order. A failing gate doesn't stop
   the others.
   - working directory: the workspace; stdin: the null device;
   - environment: cleared, then the allowlist below from `gates`' own
     environment, then the gate's `env`;
   - stdout and stderr go to one log;
   - at `timeout_s`, the gate's whole process tree gets a graceful stop
     (SIGTERM / Ctrl-Break), then is killed 5 s later (`proctree`; process
     group on unix, Job Object on Windows). Outcome `timeout`, `exit_code`
     null, a marker line ends the log;
   - a program that can't be found or started: outcome `error`, the reason
     as its log.
5. **Logs** are capped at `log_max_bytes` (default 5 MB): the head and the
   tail, around `[… gates: N bytes truncated …]`. The capped log is stored
   as a ledger blob (empty output: no blob).
6. **Attest** each gate as soon as it ends (below). A failed attest is a
   gates error and stops the run.
7. SIGTERM / Ctrl-Break to `gates` stops the running gate's tree and exits 2
   (`cancelled`).

### Environment allowlist

| OS | Variables |
|----|-----------|
| every OS | `PATH HOME USER LANG LC_ALL TZ TMPDIR TEMP TMP CARGO_HOME RUSTUP_HOME MISE_DATA_DIR MISE_CONFIG_DIR MISE_CACHE_DIR` |
| Windows, also | `SystemRoot SystemDrive windir ComSpec PATHEXT USERPROFILE USERNAME APPDATA LOCALAPPDATA ProgramData ProgramFiles ProgramFiles(x86) NUMBER_OF_PROCESSORS PROCESSOR_ARCHITECTURE` (names case-insensitive) |

Anything else (API keys, tokens, `LEDGER_GIT_DIR`) reaches a gate only
through its `env`.

### Attestations

`ledger attest <tree> --check <gate> --outcome <o>` with:

| Meta key | Value |
|----------|-------|
| `policy_name` | the policy run |
| `definition` | the gate's definition hash (below) |
| `gate_outcome` | `passed`, `failed`, `timeout`, `skipped` or `error` |
| `duration_s` | decimal seconds |
| `exit_code` | the exit code; absent if none |
| `base` | the commit the policy was read from |
| `policy` | blob: that commit's `.atelier/gates.toml` |
| `log` | blob: the capped log; absent if empty |

Outcomes map to the ledger as `passed`→`pass`, `failed`/`timeout`→`fail`,
`skipped`→`skip`, `error`→`error`.

### Definition hash

`sha256:<hex>` of a canonical JSON object (keys sorted at every level, no
whitespace): `v` = 1 (this recipe); `argv` or `builtin`; `params`, `env`
(when not empty); `timeout_s`; `scripts`, for each script in `argv` order
`{"path", "sha256"}` of its contents; and for a built-in `gates`, the
runner's version. Not included: the gate's name and `required`. Two results
with the same hash came from the same check.

## Built-in gates

| Id | Params | Does |
|----|--------|------|
| `tests-touched` | `paths`: globs of test files; optional `inline = "rust"` | fails if the diff base → candidate **modifies or deletes** a file matching `paths` (a rename is a delete); adding tests is fine. The log lists the files. With `inline = "rust"`, tests inside other `*.rs` files count too [0051]: a line removed or changed inside a `#[cfg(test)]` item or a `#[test]` (or `…::test`) function of the base version fails like a modified test file, a deleted file that had such tests fails like a deleted one, and test items that gain lines (or new files' test items) are counted as added in the log |
| `gates-config` | none | `skipped` unless the candidate changes `.atelier/gates.toml` or anything in `.atelier/gates/`; then runs `check` (with this machine) on the candidate's version, and fails on any problem or if the file is removed |

Globs: `*` within a path segment, `?` one character, `**` any number of
segments; a pattern without `/` matches the file name in any directory.

Every stack's default policy ends with `tests-touched`, `gates-config` and
`review-config` (`atelier review check`: `.atelier/review.toml` stays valid;
`review-spec.md`).

## Default gates

| Stack  | `default` policy |
|--------|------------------|
| rust   | fmt (`cargo fmt --check`), clippy (`-D warnings`), test, secrets, tests-touched (`inline = "rust"`), gates-config, review-config |
| python | lint (`ruff check`), format (`ruff format --check`), types (`uv run --with mypy mypy .`), test (`uv run --with pytest pytest`), secrets, tests-touched, gates-config, review-config |
| node   | lint (`npm run lint --if-present`), test (`npm test`), secrets, tests-touched, gates-config, review-config; policy `typescript` adds types (`npx --no-install tsc --noEmit`) |
| none   | secrets, tests-touched, gates-config, review-config |

**secrets**: `gitleaks dir . --redact --no-banner --exit-code 3`. `dir` mode
doesn't read `.gitignore`, so `init` writes a `.gitleaks.toml` that extends
the default rules and allowlists the stack's ignored directories
(`docs/atelier-spike.md` §7).

Notes: `npm init -y` writes a `test` script that always fails, and pytest
exits 5 when it collects no tests: both test gates fail until the project
has a test.

## Runner contract (what `atelier run` relies on) [0037]

`atelier run` calls `gates` (found as `ATELIER_GATES`, then on `PATH`) in
its gating stage:

```
gates run --cand <tree> --workspace <path> [--policy <name>] --format json
```

stdout holds only the JSON document; progress (`gates: <gate>: <outcome>`)
goes to stderr, which atelier appends to the job's `out.log`.

```json
{
  "v": 1,
  "candidate": "bf2f05b96b24d9950e5744e0817253ea45051396",
  "policy": "default",
  "passed": false,
  "gates": [
    { "name": "test", "outcome": "failed", "required": true,
      "duration_s": 41.2, "exit_code": 101, "log": "2296ea5192cbf1e31ca60be817a36b173dbc25fb" },
    { "name": "lint", "outcome": "passed", "required": false,
      "duration_s": 3.1, "exit_code": 0, "log": "42e4d537fdc12ce394420f6b91a6086215fa37fc" }
  ]
}
```

| Field | Meaning |
|-------|---------|
| `v` | 1; a consumer rejects other values |
| `passed` | no required gate `failed`, `timeout` or `error` (`skipped` doesn't block) |
| `gates[].outcome` | `passed`, `failed`, `timeout`, `skipped` or `error` (could not start) |
| `gates[].exit_code` | the exit code; `null` for timeouts, built-ins and gates that didn't start |
| `gates[].log` | ledger blob id of the captured output; `null` if none |

On a gates error (exit 2) with `--format json`, stdout is
`{"error": {"kind", "message"}}`; kinds: `config`, `tree-mismatch`,
`no-base`, `not-recorded`, `git`, `ledger`, `missing-program`, `io`,
`cancelled`. atelier treats exit 0 and 1 with a JSON document whose `v` is
1 and whose `passed` agrees with the exit code as a gate result; anything
else fails the job's gating stage.

## Planned

- Path-conditional gates (run only when certain paths change).
- Running independent gates in parallel.
- Caching results by definition hash and tree.
- Redacting secrets in logs.
- Allowing test changes through an issue label (for `tests-touched`).
