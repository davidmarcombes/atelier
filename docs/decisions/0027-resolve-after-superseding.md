# 0027. Resolving applies after superseding

- Status: Accepted
- Date: 2026-12-18

## Context
ADR 0017 computed effective decisions by first dropping resolved events, then
keeping each machine's last remaining decision. A property test found that
this order can't settle some conflicts. Machine B deletes a tree twice (`d1`,
then `d2`) while machine A promotes it. The conflict report lists `d2`, the
only effective delete. A settles with `promote --resolves d2`, as the spec
says. Rule 1 drops `d2`, rule 2 then picks B's older `d1`, and the conflict
is back. Nothing stops a machine from writing two decisions on a tree.

## Decision
Swap the two steps: first keep each machine's last decision for the tree,
then drop the kept decisions named in any `resolves`. A machine whose current
decision is resolved has no effective decision. Its superseded decisions
never come back. Everything else in ADR 0017 stands: the `resolves` field,
the write-time validation, and "two machines settling in opposite ways is
still a conflict".

## Consequences
- Settling a conflict by resolving every id the conflict report lists always
  clears it, unless someone writes a new opposing decision afterwards. The
  property test `settling_a_conflict_clears_it` checks this.
- A machine that changes its mind after being resolved writes a new decision,
  which counts again.
- Only `state::effective_decisions` changes. The event format and the stored
  data are untouched, so existing ledgers are re-derived under the new rule
  on the next read.
