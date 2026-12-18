# 0017. Conflicts are settled with an explicit `resolves` field

- Status: Superseded by 0027
- Date: 2026-12-17

## Context
ADR 0012 reports promote-vs-delete conflicts but didn't say how they get cleared. Any implicit rule (newest wins) would bring back last-writer-wins.

## Decision
`promote` and `delete` get an optional `resolves: [<event id>]` (CLI `--resolves ID`, repeatable), naming the opposing decision events they override. To compute the effective decisions: drop events named in any `resolves`, then keep the last remaining decision per machine (file order: later supersedes earlier on the same machine). A conflict means the effective decisions include both promote and delete. The field is added to v1 in place, since no event has been written yet.

## Consequences
Settling a conflict is an explicit, auditable fact. Two machines settling in opposite ways is still a conflict. Writers must check that `resolves` ids are decisions about the same tree.
