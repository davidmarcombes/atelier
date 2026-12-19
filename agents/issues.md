# Working with issues (`issues`, on top of git-bug)

Spec: `docs/issues-spec.md`. Use `issues` for planning. Use `git bug webui`
or `git bug termui` only to read or edit text (title, body, comments).

## Pick work

1. `issues ready --json` lists ready issues, most urgent first. Take the first
   one unless you were told otherwise.
2. `issues show <id> --json` gives the body, comments and relations. Read it all.
3. `issues start <id>` before you begin. This takes it out of the ready queue.

## While working

- If you find an unrelated bug or task, **don't fix it in passing**. Record it:
  ```
  issues new "<one-line title>" --type bug --prio <0-3> --found-in <current-id> --body "<what, where, how to reproduce>"
  ```
- If your work turns out to depend on another issue:
  `issues link <current-id> --blocked-by <other-id>`. Then `issues stop
  <current-id>` and pick something else.
- Record candidates for an issue in the ledger with
  `ledger record … --group bug:<short-id>`.

## Finish

- Done: `issues close <id> --reason "<what changed; candidate/commit>"`. It prints
  the issues this unblocks.
- Giving up or handing over: `issues stop <id>`, and add a comment with
  `git bug bug comment new <full-id> --non-interactive -m "<why>"`.

## Rules

1. **Never add or remove `type:`, `p:`, `state:`, `blocked-by:`, `parent:` or
   `found-in:` labels with `git bug` directly.** Use `issues new`, `link`,
   `unlink`, `start`, `stop` and `close`. They validate ids and refuse cycles.
2. Never use `status:` labels.
3. After any manual edit through git-bug (UI or CLI), run `issues lint` and fix
   what it reports.
4. Pass ids that `issues` printed. If you call `git bug` directly, always pass
   the **full** id. An unknown id makes git-bug act on the `select`ed bug.
5. Don't run `git bug pull`, `git bug push` or `git bug bug select`. Syncing
   belongs to the orchestrator.
6. `state:review` means a candidate waits for a human decision
   (`docs/review-spec.md`). Don't set, clear or work around it; atelier and
   the reviewer manage it.

## Exit codes

- 0: OK
- 1: lint errors
- 2: usage
- 3: git-bug missing or an untested version
- 4: repository, identity or SHA-256 problem (run `issues init`)
- 5: unknown or ambiguous id
- 6: refused (cycle, bad title, second parent, closed issue)
- 7: git-bug failed

## Changing `crates/issues`

Read `agents/rust.md` too. Only `src/gitbug.rs` may run a subprocess. `model`
and `graph` stay pure. Change `docs/issues-spec.md` in the same change. To
support a new git-bug version, run the integration tests with it, then add it
to `TESTED_VERSIONS`.
