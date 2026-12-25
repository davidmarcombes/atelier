# 0045. Job variables, and a build cache shared by a project's jobs

- Status: Proposed
- Date: 2026-12-25

## Context
Every job works in a new jj workspace, so a Rust job started from a cold
`target/`: on rameau (Tauri) clippy and tests took about 4 minutes per job
in the gates alone (`docs/trial-rameau.md` item 3). Sharing
`CARGO_TARGET_DIR` by hand fixed most of it. Which variable to share, and
whether to, depends on the stack, and atelier's code stays stack-neutral
[0030].

## Decision
- A stack profile may set `job_env`, and a project `[jobs] env` in
  `.atelier/project.toml`, which wins per variable. The only placeholder is
  `{cache}`: `<git-common-dir>/atelier/cache`, one per repository, shared
  by every workspace, never synced.
- A variable already set in atelier's environment is left out, as flags
  and the environment win everywhere else.
- `run` resolves them when it creates the job and stores them in
  `job.json` (`env`). The gates get them; the agent gets them unless its
  harness is sandboxed, since atelier doesn't know what a sandbox can
  reach (its profile's `env` can set them).
- The rust stack sets `CARGO_TARGET_DIR = "{cache}/cargo-target"`.

## Consequences
- After the first job, a Rust job's builds are incremental; the agent's own
  `cargo test` and the gates share one directory.
- Concurrent jobs of one project wait on cargo's build lock instead of
  building in parallel.
- The cache grows until someone deletes it; atelier never does, and
  `jobs clean` leaves it.
- Changing the rust profile changes its hash, so `doctor` reports existing
  rust projects' profile as changed. The new `job_env` applies to them at
  once: `run` reads the stack profile when it creates a job.
