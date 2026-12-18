# 0037. The gates runner is a separate binary with a JSON contract

- Status: Accepted
- Date: 2026-12-18

## Context
`atelier run` must gate each candidate it records. The gate runner itself
(reading `gates.toml`, running commands through mise, capturing logs,
attesting to the ledger) is a separate piece of work, useful outside jobs
too. atelier needs a stable way to call it before it exists.

## Decision
atelier calls an external `gates run --cand <tree> --workspace <path>
[--policy p] --format json` and depends only on its contract
(`docs/gates-spec.md`, Runner contract):

- the JSON has `"v": 1`; each gate has `name`, `required`, `outcome`
  (`passed | failed | timeout | skipped | error`), `exit_code`, `duration_s`
  and `log` (the ledger blob id of its output);
- a timeout on a required gate counts as failed; a failed optional gate is
  listed but doesn't change `passed` or the exit code;
- exit 0 = passed, 1 = a required gate failed, ≥ 2 = gates error, including a
  workspace tree that isn't `--cand` (checked before running anything) and a
  failure to attest to the ledger;
- with `--format json`, stdout holds only the JSON.

`gates` attests results itself; atelier only reads the summary. Tests use a
fake `gates` (`crates/atelier/examples/fake_gates.rs`).

## Consequences
- The runner can be written later, in any crate, without changing atelier.
- atelier fails a job's gating stage on anything outside the contract rather
  than guessing.
