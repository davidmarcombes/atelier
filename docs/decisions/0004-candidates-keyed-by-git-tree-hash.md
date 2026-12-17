# 0004. Candidates are keyed by git tree hash

- Status: Accepted
- Date: 2026-12-17

## Context
Commits change id when rebased or re-described. jj change ids survive rewrites but are jj-specific and don't identify content.

## Decision
A candidate is identified by its git **tree** id. The jj change id is optional metadata (`change_id`). CLI arguments resolve `<rev>^{tree}`. `promote` records the landed commit separately, because its tree may differ after a rebase.

## Consequences
Identical content from two attempts is the same candidate (both `record` events are kept). `why <commit>` goes through `promote.commit`, falling back to the commit's tree.
