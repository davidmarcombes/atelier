# Orchestrator runtime files: specification

> **DRAFT.** Nothing implements this yet. It is the file contract between the
> future orchestrator (writer) and `atelier-view` (reader), in the same spirit
> as the ledger: separate processes communicating through files [ADR 0026].

## Layout

```
<git-common-dir>/atelier/runtime/
  state.json            current snapshot; replaced atomically
  events.jsonl          append-only event stream; rotated
  events.1.jsonl        previous file after rotation (one kept)
  jobs/<job-id>/out.log raw agent and check output, append-only
```

`<git-common-dir>` is `git rev-parse --git-common-dir`, so all jj workspaces of
a repository share one runtime directory.

## Rules

1. **Everything under `runtime/` is ephemeral.** It may be deleted at any time
   when the orchestrator is stopped; nothing is lost but live status. It is
   never synced or pushed.
2. **Anything durable goes to the ledger**: candidates (`ledger record`), gate
   results (`ledger attest`, logs as blobs), decisions. Issue state goes
   through `issues`.
3. **Only the orchestrator writes** these files. Readers never lock or modify
   them.
4. `state.json` is written to a temporary file in the same directory, fsynced,
   then renamed over the old one. Readers never see a partial file.
5. `events.jsonl` gets whole lines only, each ending with `\n`. A reader
   ignores a final line without `\n` (a write in progress). When the file
   exceeds 10 MiB, the orchestrator renames it to `events.1.jsonl` (replacing
   the old one) and starts a new file.
6. Every JSON object has `"v": 1`. Readers reject a `v` they don't know, and
   ignore unknown fields. Adding an optional field doesn't bump `v`; changing or
   removing one does.
7. Times are RFC 3339 UTC strings, like the ledger.
8. `<job-id>` matches `[a-z0-9-]{1,64}`.

## `state.json` (v1)

```json
{
  "v": 1,
  "orchestrator": {
    "pid": 4242,
    "status": "running",
    "started": "2026-12-18T09:00:00Z",
    "heartbeat": "2026-12-18T09:41:12Z"
  },
  "agents": { "running": 2, "max": 4 },
  "jobs": [
    {
      "id": "j-20261218-0007",
      "issue": "a1b2c3d",
      "workspace": "../atelier-try-17",
      "agent": "claude-code",
      "model": "claude-opus-5-5",
      "step": "checks",
      "started": "2026-12-18T09:30:02Z",
      "tokens": { "input": 182311, "output": 9120, "cached": 640000 },
      "turns": 41,
      "cost_usd": 1.92,
      "candidates": 2
    }
  ],
  "queue": [
    { "issue": "d4e5f6a", "reason": "ready, p1" }
  ]
}
```

| Field | Meaning |
|-------|---------|
| `orchestrator.status` | `running`, `paused` or `stopping` |
| `orchestrator.heartbeat` | updated at least every 10 s. A reader treats a heartbeat older than 30 s, or a missing file, as "orchestrator not running" |
| `agents.running`, `agents.max` | agent slots in use and allowed |
| `jobs[].issue` | issue short id, or `null` for a job without an issue |
| `jobs[].workspace` | jj workspace path |
| `jobs[].agent`, `jobs[].model` | opaque strings, as in ledger meta |
| `jobs[].step` | `starting`, `agent`, `checks`, `deciding` or `cleanup` |
| `jobs[].tokens` | counts so far (`cached` = cache-read input, not in `input`); `null` when the agent doesn't report them |
| `jobs[].turns` | agent turns so far; `null` when unknown |
| `jobs[].cost_usd` | cost so far in USD, as reported by the agent or computed from a price table; `null` when unknown |
| `jobs[].candidates` | candidates recorded in the ledger by this job so far |
| `queue[]` | issues waiting for a slot, in the order they'll start |

These counters are live and vanish with the job. When an agent run ends, the
orchestrator records its candidate with the final values as well-known ledger
meta (`ledger-spec.md` §3, ADR 0033): `harness` (the harness profile id),
`model`, `base`, `tokens_in`, `tokens_out`, `tokens_cached`, `turns`,
`cost_usd`, `duration_s` and `prompt`. Anything it doesn't know is left out,
never written as 0. `ledger stats` and the viewer's efficiency page read them
from there.

## `events.jsonl` (v1)

One JSON object per line. Common fields: `v`, `at` (time), `type`, and `job`
where it applies.

```jsonl
{"v":1,"at":"2026-12-18T09:30:02Z","type":"job-started","job":"j-20261218-0007","issue":"a1b2c3d","workspace":"../atelier-try-17","agent":"claude-code","model":"claude-opus-5-5"}
{"v":1,"at":"2026-12-18T09:35:40Z","type":"job-step","job":"j-20261218-0007","step":"checks"}
{"v":1,"at":"2026-12-18T09:36:10Z","type":"candidate-recorded","job":"j-20261218-0007","tree":"9f2c…","group":"bug:a1b2c3d"}
{"v":1,"at":"2026-12-18T09:41:00Z","type":"job-finished","job":"j-20261218-0007","outcome":"promoted","tree":"9f2c…"}
{"v":1,"at":"2026-12-18T09:41:05Z","type":"orchestrator","status":"paused","message":"paused by user"}
```

| `type` | Extra fields |
|--------|--------------|
| `job-started` | `issue`, `workspace`, `agent`, `model` |
| `job-step` | `step` |
| `candidate-recorded` | `tree`, `group` (the ledger has the full facts) |
| `job-finished` | `outcome`: `promoted`, `rejected`, `failed` or `cancelled`; `tree` (optional); `message` (optional) |
| `orchestrator` | `status`, `message` (optional) |

## `jobs/<job-id>/out.log`

Raw, append-only text output of the job's agent and checks, for tailing. It is
deleted with the job's directory once the job is finished and its durable
results are in the ledger. Check logs that matter are attached to the ledger
as blobs with `ledger attest --log`.

## In the viewer

Until this is implemented, the `orchestrator` source reports
"not available yet". The implementation will watch `runtime/`, show
`state.json` on the home tile and a jobs page, and tail `out.log` over SSE.
