# atelier CLI: working on `crates/atelier` and `templates/`

Spec: `docs/atelier-spec.md`. Gates format: `docs/gates-spec.md`. Jobs:
`docs/runtime-spec.md`, `docs/harness-spec.md`. Tool behaviour atelier
relies on: `docs/atelier-spike.md`, `docs/jobs-spike.md`. ADRs 0029–0032,
0036–0037, 0040. Review: `docs/review-spec.md`.

## Rules

- **argv, never shell strings.** Profiles, gates and code pass commands as
  lists of arguments. Nothing goes through a shell.
- **Every process goes through `exec`.** `exec::Runner` is the only place
  that spawns processes: `run` (recorded in `init.log`), `probe` (read-only
  checks); jobs use `spawn_supervised`/`supervise`/`spawn_detached`. Library calls to `ledger`/`issues` are logged with
  `Runner::record_library` as their CLI equivalent.
- **Never overwrite a user's file.** A differing file gets
  `<file>.atelier-new`; `.gitignore` and `mise.toml` are only appended to;
  a pin that differs is kept and reported.
- **Every `init` step is idempotent.** It checks its state and reports
  `already-done` when there's nothing to do. `plan::build` is pure: put
  inspection in `plan::inspect`, execution in `plan::execute`.
- atelier owns version control: a stack's init must not create a repository.
- **Only a human deletes a candidate** (`docs/review-spec.md`, ADR 0040).
  The rule may land (auto mode) or mark; `reject`, `revise` and `review
  prune --yes` are the only code that writes `delete`. Decisions go through
  `review::decide`, never through ad hoc `ledger promote` calls.
- No pushing from `init`. `sync` never tracks bookmarks itself.
- **No agent CLI name in code** outside `templates/harnesses/` and
  `usage.rs` parsers. Job stages never ask the agent to act; they act.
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
     `secrets`, `tests-touched`, `gates-config` and `review-config` gates
     copied from another stack.
   - `review.toml`: copy another stack's and add the stack's manifests and
     lockfiles to `always_human`.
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

## Adding a harness profile

1. Run the agent CLI headless by hand in a scratch jj repo: how it takes the
   prompt (stdin is safest), which env vars leak from a parent session, what
   it prints on success and on error. Note it in `docs/jobs-spike.md`.
2. Add `templates/harnesses/<name>.toml` (format: `docs/harness-spec.md`):
   `agent`, `version_cmd`, `argv`, `stdin`, `env_remove`, `timeout_s`,
   `default_model`, `usage`, `sandbox`, and `private_path_args` with a
   `{private_paths}` argv element (the agent's deny rules for a project's
   private paths). Unknown keys and placeholders are errors;
   `harness::tests` load every built-in.
3. Try it on a scratch repo: `atelier run <issue> --harness <name>`.

## Adding a usage parser

1. Save real output as fixtures under
   `crates/atelier/tests/fixtures/usage/<parser>/` (success and error runs;
   zero session ids).
2. Add a function to `usage.rs`, its id to `PARSERS`, and fixture tests. A
   value the output doesn't give stays `None`: never write 0 for unknown.
3. Document the field mapping in `docs/harness-spec.md`.
