# 0050. `review show` reads the job and the issue; `status` adds up costs

- Status: Proposed
- Date: 2026-12-25

## Context
Reviewing a rameau candidate meant grepping `atelier logs` for the agent's
final message, `total_cost_usd` and permission denials; a job refused
`python` and nothing showed it (docs/trial-rameau.md items 7, 11). Costs
per issue and per project were added up by hand. The ledger has the cost
of recorded candidates, but not of jobs that recorded nothing, and not the
final message.

## Decision
- Usage parsers may also return the agent's final message and its refused
  tool calls. They are not ledger keys: the job writes them to
  `result.json` (`final_message`, `permission_denials`). `claude-code-json`
  reads `result` and `permission_denials`.
- `review show` finds the candidate's job through its `job` record meta
  and shows, from `result.json`, the outcome, cost, duration, turns,
  refusals and final message; and the issue's checklist, read from the
  issue body (task-list items, else list items). When the job directory is
  gone, only the job id is shown.
- `status [--since DATE]` shows cost per issue and in total: ledger records
  with `cost_usd`, plus finished jobs still in the runtime directory that
  recorded nothing, joined on the job id so none counts twice.

Proposed by the agent from the todo list (docs/todo.md item 3).

## Consequences
- What the agent said is lost with its job directory (`jobs clean`); the
  ledger keeps costs only. Recording the message as a blob is possible
  later.
- Costs of failed jobs are complete only while their runtime files exist.
- Issues should state their "done when" as a task list; ADR 0051's
  reviewer pass reads the same checklist.
