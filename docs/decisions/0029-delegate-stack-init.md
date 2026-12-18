# 0029. atelier delegates stack scaffolding and wraps nothing else

- Status: Accepted
- Date: 2026-12-18

## Context
Setting up a project means two kinds of work: the stack's own scaffolding
(`Cargo.toml`, `pyproject.toml`, `package.json`) and the workshop around it
(pins, version control, ledger, issues, agent instructions). Each stack's
tool already scaffolds well and changes over time. Wrapping it, or wrapping
day-to-day commands such as `cargo test`, would mean tracking every tool's
flags and hiding the real commands from agents.

## Decision
- `atelier init` runs the stack's own init command (`cargo init`, `uv init`,
  `npm init`) through `mise exec --`, once, for new projects only, with the
  tool's "no VCS" flag. Extra arguments after `--` go to it unchanged.
- atelier never wraps day-to-day commands. Agents and humans call `cargo`,
  `uv`, `npm`, `jj`, `ledger` and `issues` directly; atelier only does
  project-level chores (`init`, `doctor`, `sync`).
- `atelier doctor` checks that each profile's init flags still exist in the
  tool's `--help`, so a tool upgrade that drops a flag is caught early.

## Consequences
- New stack-tool features arrive without atelier changes, and agents see the
  same commands a human would type.
- atelier can't promise identical scaffolding across tool versions; the
  versions are pinned in `mise.toml` instead.
- Re-running a stack's init isn't idempotent (cargo and uv refuse), so it
  runs in `new` mode only; an interrupted `new` run resumes as `new`.
