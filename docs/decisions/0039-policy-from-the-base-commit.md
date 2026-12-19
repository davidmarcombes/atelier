# 0039. The gate policy is read from the base commit

- Status: Accepted
- Date: 2026-12-19

## Context
Agents produce candidates, and `gates` judges them. If the policy came from
the candidate, an agent could weaken the gates that judge its own work (drop
a gate, mark it advisory, edit a gate script), on purpose or not. Policy
changes are legitimate work too, so they can't simply be forbidden.

## Decision
`gates run` reads `.atelier/gates.toml` and `.atelier/gates/` from the base
commit (`--base`, else the candidate's recorded `base` meta key; neither is
an error), extracts them to a temporary directory, and runs scripts from
that copy, with the workspace as working directory. The candidate's own copy
is never run. A candidate that changes the policy is checked by the
`gates-config` built-in (`gates check` on its version), and the change takes
effect only for candidates based on a commit that contains it, i.e. after a
human promotes it.

Alongside: each attestation carries a definition hash (the normalized gate
definition plus its scripts' contents) and the base's `gates.toml` as a
blob, so a result says exactly which check produced it. The process-tree
code moves from atelier into a shared `proctree` crate so `gates` kills
timed-out gates the same way on every OS.

## Consequences
- A candidate can't change how it is judged; reviewers see policy changes as
  ordinary diffs, flagged by `gates-config`.
- A policy change needs two steps (promote it, then work on top of it).
- The base must contain `.atelier/gates.toml`; a repository without one gets
  a clear `config` error rather than an empty policy.
- `tests-touched` uses the same base → candidate diff, so protecting tests
  doesn't depend on the candidate either.
