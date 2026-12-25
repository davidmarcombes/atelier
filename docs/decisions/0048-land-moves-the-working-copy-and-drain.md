# 0048. `land` moves the working copy; `drain` runs the ready queue

- Status: Proposed
- Date: 2026-12-25

## Context
On rameau every land needed `jj new main` by hand; once a human commit made
on the old `@` moved `main` sideways (docs/trial-rameau.md item 5). After a
conflict, `land` suggested `atelier revise`, but a revision starts from the
candidate on its old base (review-spec §5.2), so it conflicted again (item
1). And a chain of issues meant running, reviewing, landing and starting
the next job by hand.

## Decision
- After moving the bookmark, `land` moves `@` of the workspace it ran in to
  a new change on the landed commit, but only when `@` is an empty,
  undescribed change on the old tip (or the old tip itself). A change with
  content or a description is left where it is, with a warning giving
  `jj rebase -r @ -d <bookmark>`; `land` never rewrites or discards it.
  `landed.working_copy` says `moved`, `kept` or `untouched`.
- The conflict hint says reject, then `atelier run`: a new job starts from
  the current tip. `revise` keeps starting from the candidate with the
  original base as its recorded base (review-spec §5.2), because that is
  what keeps the gate policy, `tests-touched` and the review diff measured
  from a base the agent didn't write. Making `revise` start on the new tip
  would break that, so the hint changes instead.
- `atelier drain [--limit N]` runs ready issues one at a time, each a
  foreground `run` from the base's current tip, going on while the rule
  lands them and stopping at the first candidate that waits for a human,
  the first job that doesn't pass, `--limit`, or an empty queue. Each issue
  runs at most once per drain.

Proposed by the agent from the todo list (docs/todo.md item 2).

## Consequences
- The human's working copy follows `main` after each land, including lands
  the rule makes inside a job (then it is the main workspace's `@`).
- A non-empty change on the old tip still needs a manual rebase; the
  warning says how.
- A conflicting candidate is redone from scratch by a new job, which costs
  a full run; a rebase-and-resolve job is still possible later.
- `drain` is serial and in the foreground; it doesn't parallelise ready
  issues (they often touch the same files, item 4).
