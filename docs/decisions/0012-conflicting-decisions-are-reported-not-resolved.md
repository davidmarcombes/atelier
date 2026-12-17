# 0012. Contradictory decisions are reported, never silently resolved

- Status: Accepted
- Date: 2026-12-17

## Context
Two machines can promote and delete the same candidate independently. Any automatic rule, such as last writer wins, hides a real disagreement.

## Decision
Both events are kept. `status` and `log` report the candidate as conflicted. The ledger never picks a winner, and `gc` leaves conflicted candidates alone.

## Consequences
A human (or the orchestrator, explicitly) must settle the conflict with a new event. How that event clears the conflict is an open question in the spec.
