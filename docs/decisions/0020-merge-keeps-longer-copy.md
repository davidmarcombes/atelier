# 0020. Merge keeps the longer copy of other machines' files

- Status: Accepted
- Date: 2026-12-17

## Context
Spec §7 originally took every other machine's `events/*.jsonl` from the remote. With more than one remote, a remote can hold an *older* copy of another machine's file than we have; taking it silently dropped events. Fast-forwarding to such a remote had the same effect.

## Decision
When merging, for each other machine's file present on both sides keep whichever copy extends the other (event files are append-only, so the newer copy always has the older as a prefix). If neither is a prefix of the other, abort the sync. A fast-forward is done only if it loses nothing; otherwise a merge commit is written.

## Consequences
No event can be lost through merge, with any number of remotes. Divergent copies of another machine's file (which only a bug or hand edit can produce) stop sync loudly instead of being resolved.
