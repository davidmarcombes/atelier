# Issues (`issues`, on top of git-bug)

Use `issues` for planning. Tested with git-bug {{ tested_versions["git-bug"] }}.

## Pick work

1. `issues ready --json`: ready issues, most urgent first. Take the first one
   unless told otherwise.
2. `issues show <id> --json`: body, comments, relations. Read it all.
3. `issues start <id>` before you begin.

## While working

- Found an unrelated bug or task? **Don't fix it in passing.** Record it:
  `issues new "<one-line title>" --type bug --prio <0-3> --found-in <current-id> --body "<what, where, how to reproduce>"`
- Your work depends on another issue? `issues link <current-id> --blocked-by <other-id>`,
  then `issues stop <current-id>` and pick something else.
- Record candidates for an issue in the ledger with `--group bug:<short-id>`
  (`agents/ledger.md`).

## Finish

- Done: `issues close <id> --reason "<what changed; candidate or commit>"`.
- Giving up or handing over: `issues stop <id>`, and say why in a comment
  (`git bug bug comment new <full-id> --non-interactive -m "<why>"`).

## Rules

1. Never add or remove `type:`, `p:`, `state:`, `blocked-by:`, `parent:` or
   `found-in:` labels with `git bug` directly. Use `issues new`, `link`,
   `unlink`, `start`, `stop` and `close`.
2. After any manual edit through git-bug, run `issues lint` and fix what it
   reports.
3. Pass ids that `issues` printed. Don't push issues yourself
   (`atelier sync` does it, when asked).
4. `state:review` means a candidate waits for a human decision. Don't set,
   clear or work around it (`issues start` refuses such an issue); atelier
   and the human reviewer manage it.
