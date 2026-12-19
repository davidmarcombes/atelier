# 0040. A review policy from the base commit decides who may land a candidate

- Status: Accepted
- Date: 2026-12-19

## Context
`atelier run` produces candidates and gates them, but choosing and promoting
are manual. Some changes could land without a person (small bug fixes with
passing gates), others must never (changes to the gates, agent instructions,
dependencies). Trust in automatic landing should come from measured
agreement with human decisions, not a guess. `main` moves while candidates
wait, so the gates' verdict may be on a stale base.

## Decision
- A separate file, `.atelier/review.toml`, read from the candidate's base
  commit like the gate policy (ADR 0039), sets `mode` (`human`, `shadow`,
  `auto`) and `push` (`human`, `auto`), and the conditions under which a
  rule may land a candidate without a human. A missing file means `human`
  for both; `atelier init` writes `mode = "shadow"`, `push = "human"`.
- In `shadow` mode the rule's verdict is computed and recorded on every
  human decision, so agreement can be measured before switching to `auto`.
- Decisions stay ledger `promote` / `delete` events, with `decided_by`,
  `review_mode`, `rule_verdict` and `rule_reasons` meta. No new ledger op.
- `atelier land` moves `main`. When `main` has moved past the candidate's
  base, it duplicates the candidate onto the new tip, records the new tree,
  re-runs the gates with the new base's policy, and lands only if they pass.
  A conflict decides nothing.
- Humans use `atelier review`, `land`, `reject` and `revise`. A revision job
  starts from the candidate but keeps the original base as its recorded
  `base`.
- Every tree atelier produces is recorded, tagged with meta when it isn't a
  new attempt (`rebased_from`); `ledger stats` gains a generic
  `--without KEY` filter so attempts are counted once.
- Only a human deletes. Failed and conflicting candidates are
  marked for delete (computed from ledger facts, nothing stored);
  `atelier review prune` deletes them on a human's say-so.
- One candidate per issue at a time: a gated candidate puts its issue in
  `state:review`, which `issues ready` skips and `atelier run` refuses.
- Scope: small work on a single server. Several candidates per issue and
  several machines landing are out of scope for now.

Stated by the user: shadow as the default for new projects, push
configurable in the policy, rebase and re-gate on a stale base, a separate
review file, record and tag everything, failed candidates marked but
deleted only by a human, a single-server scope without competing
candidates or several machines. The rule's conditions, the commands, the
meta keys, the `state:review` label and `--without` were proposed and then
accepted with the rest. Spec: `docs/review-spec.md`.

## Consequences
- A candidate can't loosen its own review; editing `review.toml` or
  `gates.toml` always needs a human (`always_human` default).
- Landing can re-run the gates, so it can be slow; one land at a time per
  repo (a lock).
- The rebased tree is a second `record`; readers that count attempts must
  use `--without rebased_from`.
- Undecided candidates accumulate (and keep their pins) until a human
  prunes them; `atelier review` keeps them visible.
- A new issue label, `state:review`, changes `issues ready`.
- This is a protocol, not enforcement: an agent with a shell can still move
  bookmarks or push. The sandbox and push credentials are the real boundary.
