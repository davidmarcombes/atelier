# 0002. The ledger records facts; it is not the orchestrator

- Status: Accepted
- Date: 2026-12-17

## Context
It's tempting to grow the ledger into a job runner that tracks agent and run lifecycles. That couples it to one workflow and model of agents.

## Decision
`ledger` only records facts. Verbs: `init record attest promote delete log show why status sync gc`. Every command supports `--json`. There is no built-in notion of agent, model or run lifecycle. A separate orchestrator (planned) decides and calls the ledger.

## Consequences
The ledger stays small and stable. Lifecycle views must be derived by the orchestrator from `meta`/`group`. Requests for lifecycle fields should be rejected or handled in `meta`.
