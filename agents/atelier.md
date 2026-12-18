# atelier CLI: working on `crates/atelier` and `templates/`

Spec: `docs/atelier-spec.md`. Gates format: `docs/gates-spec.md`. Tool
behaviour atelier relies on: `docs/atelier-spike.md`. ADRs 0029–0032.

## Rules

- **argv, never shell strings.** Profiles, gates and code pass commands as
  lists of arguments. Nothing goes through a shell.
- **Every process goes through `exec`.** `exec::Runner` is the only place
  that spawns processes: `run` (recorded in `init.log`), `probe` (read-only
  checks). Library calls to `ledger`/`issues` are logged with
  `Runner::record_library` as their CLI equivalent.
- **Never overwrite a user's file.** A differing file gets
  `<file>.atelier-new`; `.gitignore` and `mise.toml` are only appended to;
  a pin that differs is kept and reported.
- **Every `init` step is idempotent.** It checks its state and reports
  `already-done` when there's nothing to do. `plan::build` is pure: put
  inspection in `plan::inspect`, execution in `plan::execute`.
- atelier owns version control: a stack's init must not create a repository.
- No pushing from `init`. `sync` never tracks bookmarks itself.
- Tests that run tools must skip with `SKIPPED <test>: …` when a tool is
  missing, and set `GIT_CEILING_DIRECTORIES` so nothing reaches this
  repository. They work in the system temp dir, not `target/`: `cargo init`
  inside this checkout adds the project to our workspace members
  (`crates/atelier/tests/atelier_cli.rs`).

## Adding a built-in stack

1. Check the tool by hand first, in a scratch dir: its "no VCS" init flag,
   that it creates no repo and no `.gitignore`, what re-running does.
   Record findings in `docs/atelier-spike.md`.
2. Create `templates/stacks/<name>/`:
   - `profile.toml`: `name`, `description`, `init` (argv), `detect`,
     `tools`, `gitignore`. Unknown keys are errors.
   - `mise.toml`: pin every tool in `tools`, exact versions, plus
     `gitleaks`.
   - `gates.toml`: the stack's lint/format/types/test gates, then the
     `secrets` gate copied from another stack.
   - optional `agents/<name>.md` (linked from `AGENTS.md`) and `files/**`
     (`*.j2` rendered with the template variables).
3. Add the stack to the tables in `docs/atelier-spec.md` §2 and
   `docs/gates-spec.md`.
4. Add an `init_new_<name>` test next to the others.
5. `cargo run -p atelier -- doctor --profiles` must report the init flags ok.

## Changing a tool's tested range

Edit `templates/tools.toml` (`min`, `below`). The ranges also appear in
rendered `agents/*.md` through `tested_versions`.

## Templates

`templates/project/` is rendered with minijinja, strict undefined: a typo in
a variable name fails `init` and the template unit tests. The variables are
listed in `docs/atelier-spec.md` §3; add new ones to `templates::Vars`.
