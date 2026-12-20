# 0042. `atelier setup` and a user config for what belongs to the machine

- Status: Proposed
- Date: 2026-12-20

## Context
Making a machine ready took a dozen manual steps (install mise, pin jj,
git-bug and gitleaks, `cargo install` five crates, check the agent CLI), and
`doctor` only listed what was missing. Some settings belong to the machine,
not to a project: the ledger machine id, which harness runs agents here
(its sandbox paths are machine-specific), the model. They could only be
given per command (`--machine-id`, `ATELIER_MACHINE_ID`, `--harness`) or
committed in a project's `.atelier/project.toml`. The user asked to separate
setting up a machine from starting a project.

## Decision
- A user config file, `$XDG_CONFIG_HOME/atelier/config.toml` (next to the
  user's `harnesses/` and `stacks/`), holds `machine_id` and `[jobs]`
  `harness` and `model`. Precedence: flag or environment, then the project's
  `[jobs]`, then the user config, then the harness's `default_model`.
  `jobs.model` applies only with `jobs.harness`.
- `atelier setup` writes it (in place, keeping comments), installs the
  required tools that mise can install with `mise use -g` at the tested
  versions (a `mise` key per tool in `templates/tools.toml`, matching the
  repository's `mise.toml`), and checks the configured harness runs.
- atelier still never picks a machine id or a harness: unset is a warning
  with the command to run.
- Installers install the five binaries with cargo and then run `atelier
  setup`: `scripts/install.ps1` on Windows (it also installs mise with
  winget and puts mise's shims on the user `PATH`, and works without a
  checkout, from the git repository), `scripts/install.sh` on unix.
- `gates` becomes a required tool for `doctor`, `setup` and `init`'s
  preflight.

## Consequences
- A machine is set up once; `init` and `run` need no flags for these.
- Behaviour now depends on a file outside the repository. `doctor` shows
  its values, and tests set `XDG_CONFIG_HOME` so a developer's config never
  leaks in.
- `setup` changes the user's global mise config. Tools installed that way
  are only found when mise's shims are on `PATH`; `setup` warns when they
  aren't.
- Changing `machine_id` later doesn't change repositories already
  initialised; their ledger keeps its id.
