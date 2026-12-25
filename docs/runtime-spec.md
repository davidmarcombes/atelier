# Job runtime files: specification

> **DRAFT.** Implemented by `atelier run` and the job commands
> (`atelier-spec.md` §8, ADR 0036). It is the file contract between job
> processes (writers) and readers such as `atelier jobs`, `atelier status` and
> later `atelier-view`: separate processes communicating through files
> [ADR 0026]. There is no long-running orchestrator; each job is its own
> process.

## Layout

```
<git-common-dir>/atelier/cache/      build caches shared by jobs (`{cache}`); never synced
<git-common-dir>/atelier/runtime/
  state.json              derived snapshot of all jobs; replaced atomically
  state.lock              lock serialising state.json and events.jsonl writes
  events.jsonl            append-only event stream; rotated
  events.1.jsonl          previous file after rotation (one kept)
  notices/<key>           empty: notice <key> was shown (`unsandboxed-<harness>`)
  jobs/<job-id>/
    lock                  held by the job's process while it runs
    job.json              the job: spec, resolved inputs, stages; replaced atomically
    prompt.md             the rendered prompt given to the agent
    out.log               agent and gates output, append-only, for tailing
    gates.json            stdout of `gates run --format json`
    review-prompt.md      the reviewer pass's prompt (review-spec.md §3.1)
    reviewer.log          the reviewer's output
    reviewer.json         the reviewer's answer; replaced atomically
    exec.log              stdout/stderr of a detached job process
    cancel                present once `atelier cancel` asked the job to stop
    result.json           final result; present once the job is finished
```

`<git-common-dir>` is `git rev-parse --git-common-dir`, so all jj workspaces of
a repository share one runtime directory and one cache directory. The
cache holds what the job variables point at (`atelier-spec.md` §8, "Job
environment"), such as the rust stack's shared `CARGO_TARGET_DIR`; atelier
never deletes it, and deleting it only costs a rebuild. `notices/` remembers
the warnings `run` shows once per project; deleting it shows them again.

## Rules

1. **Everything under `runtime/` is ephemeral.** It is never synced or pushed.
   Deleting it loses live status and logs, nothing durable.
2. **Anything durable goes to the ledger**: candidates (`ledger record`), gate
   results (`ledger attest`, logs as blobs), decisions. Issue state goes
   through the `issues` library.
3. **Writers.** A job's directory is written by the job's own process while it
   holds `jobs/<id>/lock`. The only other writers are `atelier cancel` and
   `atelier jobs clean`: `cancel` creates the empty `cancel` file of a
   running job, and both finish a job whose lock is free (its process is
   gone) as `cancelled` or `failed`. The lock's handle is never inherited
   by the agent or the gates, so a job whose process died is lost even if
   its agent lives on. `state.json` and
   `events.jsonl` are written by any of these, always under `state.lock`.
   Readers never lock or modify anything.
4. `state.json`, `job.json` and `result.json` are written to a temporary file in
   the same directory, fsynced, then renamed over the old one
   (`ledger::files::write_atomic`; on Windows the rename is retried with
   bounded backoff while a reader holds the file open). Readers never see a
   partial file, and retry a failed read once [0038].
5. `events.jsonl` gets whole lines only, each ending with `\n`. A reader
   ignores a final line without `\n`. When the file exceeds 10 MiB, the writer
   renames it to `events.1.jsonl` (replacing the old one) and starts a new file.
6. Every JSON object has `"v": 1`. Readers reject a `v` they don't know, and
   ignore unknown fields. Adding an optional field doesn't bump `v`; changing or
   removing one does.
7. Times are RFC 3339 UTC strings, like the ledger.
8. `<job-id>` is `YYYYMMDD-HHMMSS-xxxx` (UTC creation time, 4 hex digits).
   Commands accept the full id, a unique prefix or a unique suffix.
9. Paths in the JSON files (`workspace`, `spec.prompt_file`) use `/` and are
   relative to the repository root, so a runtime directory reads the same on
   every OS. A path on another drive (Windows) stays absolute, still with
   `/`.

## Liveness: running, lost, finished

Liveness comes from the lock file, not from pids (pids are reused, and the
lock works the same on every platform). A job is:

- **finished** when `job.json` has `"status": "finished"` (then `result.json`
  exists);
- **running** when its status is `running` and its `lock` is held;
- **lost** when its status is `running`, its lock is free, and it is not still
  starting (a job with no `pid` yet, created less than 10 s ago, is starting).

A lost job's process died without finishing: killed, crashed, machine
rebooted. `atelier jobs clean` finishes it as `failed` (reason `lost: …`),
stops its issue, and removes its directory and workspace.
`atelier wait` treats a lost job as done, with exit 9.

## `job.json` (v1)

```json
{
  "v": 1,
  "id": "20261218-154123-3b24",
  "spec": { "issue": "37014a0", "harness": "claude-code-default", "model": null,
            "base": "main", "prompt_file": null, "policy": null,
            "keep_workspace": false, "detach": true },
  "issue": { "id": "37014a08e2d6…", "short": "37014a0", "title": "Parser drops the last line" },
  "harness": { "name": "claude-code-default", "source": "builtin",
               "key": "claude-code@2.1.285/claude-code-default", "sandboxed": false },
  "model": "sonnet",
  "base": "8f17b404c909a9e1b86fd85b9cb4baf457fdcae0",
  "workspace": "../shop-ws/20261218-154123-3b24",
  "env": { "CARGO_TARGET_DIR": "/home/me/src/shop/.git/atelier/cache/cargo-target" },
  "private_paths": ["/home/me/Documents/family-tree"],
  "pid": 39756,
  "agent_pid": 39770,
  "created": "2026-12-18T15:41:23.650Z",
  "updated": "2026-12-18T15:41:25.890Z",
  "status": "running",
  "stage": "agent",
  "stages": [
    { "stage": "prepare", "started": "…", "ended": "…", "ok": true, "message": null }
  ],
  "outcome": null
}
```

`spec` is the request as given; the other fields are what it resolved to.
`spec.no_install` (present only when `true`): `--no-install`, so a land
the rule makes skips the install step (`atelier-spec.md` §8, `[install]`).
A revision job (`atelier revise`, `review-spec.md` §5.2) also has
`spec.revise = {"tree", "commit"}`: the workspace starts at that commit
instead of `base`, the record carries `revises = <tree>`, and leaving the
tree unchanged is `no-change`.
`env` holds the job variables, resolved when the job is created; absent
when there are none. `private_paths` holds the project's private paths as
`prepare` resolved them (absolute, `/`-separated), which the agent is
denied; absent when there are none. `workspace` is computed when the job is created; `issue`, `harness.key` and
`base` are `null` until `prepare` has resolved them. `agent_pid` is set only while the agent runs (on unix it is also its
process group; on Windows its tree is the Job Object
`atelier-<job-id>-child`). `stage` is one of `prepare`, `prompt`, `agent`, `snapshot`,
`record`, `gating`, `review`, `finish`.

## `result.json` (v1)

Written once, at the end of `finish`. `atelier run --format json` prints it as
`{"result": …}`; `atelier wait --format json` includes it per job.

```json
{
  "v": 1,
  "job": "20261218-154123-3b24",
  "outcome": "gates-passed",
  "stage": "review",
  "reason": null,
  "issue": "37014a0",
  "candidate": { "tree": "bf2f05b9…", "commit": "70047fcf…", "change_id": "onzspnpy…" },
  "base": "8f17b404…",
  "harness": "claude-code@2.1.285/claude-code-default",
  "model": "claude-sonnet-5-5",
  "usage": { "tokens_in": 8855, "tokens_cached": 44285, "tokens_out": 299,
             "turns": 2, "cost_usd": 0.0236 },
  "duration_s": 61.2,
  "gates": { "passed": true, "exit": 0, "failed": [] },
  "review": { "mode": "shadow", "verdict": "auto", "reasons": [], "landed": false },
  "workspace": { "path": "/home/me/src/shop-ws/20261218-154123-3b24", "kept": false },
  "summary": "gates passed on bf2f05b9",
  "warnings": [],
  "finished": "2026-12-18T15:42:28Z"
}
```

| Field | Meaning |
|-------|---------|
| `outcome` | `gates-passed`, `landed` (gates passed and the rule landed it), `gates-failed`, `no-change`, `failed` or `cancelled` |
| `stage` | the stage the job stopped in |
| `reason` | why it failed or was cancelled; `null` otherwise |
| `candidate` | the recorded candidate; `null` if none |
| `model` | the model the agent reported, else the requested one |
| `usage` | from the harness's usage parser (`harness-spec.md`, Usage parsers); fields it doesn't know are absent (`{}` when nothing was parsed) |
| `final_message` | the agent's last message, from the same parser; absent when it doesn't give one |
| `permission_denials` | tool calls the agent was refused, `[{"tool", "input"}]` (`input`: the command's first line, a file path, or the input as JSON, ≤ 200 characters); `[]` when the output says there were none, absent when the parser can't tell |
| `duration_s` | wall time of the agent stage |
| `gates` | `null` if gating didn't run; `failed` lists the gates that failed, timed out or errored, optional ones included |
| `review` | absent unless gates passed. `mode` of the review policy, the rule's `verdict` (`auto`, `human`; `null` in `human` mode) and `reasons`, `landed`; when the rule landed it `commit`, when it tried and couldn't `not_landed` (`<kind>: <message>`, the kinds of `review-spec.md` §4.1) |
| `reviewer` | absent unless the reviewer pass ran (`review-spec.md` §3.1): the content of `reviewer.json`, `{"v", "status": "ok" \| "failed", "message", "harness", "model", "items": [{"item", "verdict", "reason"}], "cost_usd", "duration_s"}` |
| `workspace.kept` | the workspace was left in place (`--keep-workspace`, or the job failed) |

## `state.json` (v1)

A cache rebuilt from the job directories after every job change (under
`state.lock`), so that readers need one file read. It can always be rebuilt;
`atelier jobs` and `atelier status` read the job directories directly.

```json
{
  "v": 1,
  "updated": "2026-12-18T15:41:28Z",
  "running": 1,
  "jobs": [
    { "id": "20261218-154123-3b24", "issue": "37014a0", "title": "Parser drops the last line",
      "harness": "claude-code@2.1.285/claude-code-default", "model": "sonnet",
      "stage": "agent", "status": "running", "outcome": null, "sandboxed": false,
      "created": "2026-12-18T15:41:23Z", "elapsed_s": 41,
      "workspace": "/home/me/src/shop-ws/20261218-154123-3b24", "pid": 39756 }
  ],
  "recent": []
}
```

`jobs` holds running and lost jobs; `recent` the 10 most recently created
finished ones.
`status` is `running`, `lost`, or the outcome. Lost is as seen by the writer;
a reader that cares re-checks the lock.

## `events.jsonl` (v1)

One JSON object per line. Common fields: `v`, `at`, `type`, `job`.

```jsonl
{"v":1,"at":"2026-12-18T15:41:23Z","type":"job-stage","job":"20261218-154123-3b24","stage":"prepare"}
{"v":1,"at":"2026-12-18T15:41:24Z","type":"job-started","job":"20261218-154123-3b24","issue":"37014a0","workspace":"/home/me/src/shop-ws/20261218-154123-3b24","harness":"claude-code@2.1.285/claude-code-default","model":"sonnet"}
{"v":1,"at":"2026-12-18T15:41:25Z","type":"warning","job":"20261218-154123-3b24","class":"unsandboxed","message":"worker is NOT sandboxed: harness `claude-code-default` has an empty sandbox.wrap"}
{"v":1,"at":"2026-12-18T15:41:26Z","type":"candidate-recorded","job":"20261218-154123-3b24","tree":"bf2f05b9…","group":"bug:37014a0"}
{"v":1,"at":"2026-12-18T15:41:28Z","type":"job-finished","job":"20261218-154123-3b24","outcome":"gates-passed","stage":"review","tree":"bf2f05b9…","message":null}
```

| `type` | Extra fields |
|--------|--------------|
| `job-stage` | `stage` |
| `job-started` | `issue`, `workspace`, `harness`, `model` (after `prepare` resolved them) |
| `candidate-recorded` | `tree`, `group` (the ledger has the full facts) |
| `warning` | `class` (e.g. `unsandboxed`), `message` |
| `job-finished` | `outcome`, `stage`, `tree` (or `null`), `message` (the reason, or `null`) |

## `out.log`

Raw, append-only output of the agent and of `gates`, for `atelier logs -f`.
atelier adds a marker line starting with `== atelier: ` before each command
it runs (`agent: …`, `gates: …`). Gate
logs that matter are in the ledger as blobs (`gates-spec.md`, Runner
contract); `out.log` is deleted with the job directory by `atelier jobs
clean`.

## Usage in the ledger

Live counters are not kept here. When the agent stage ends, the candidate is
recorded with the final values as well-known ledger meta (`ledger-spec.md` §3,
ADR 0033): `harness`, `model`, `base`, `tokens_in`, `tokens_out`,
`tokens_cached`, `turns`, `cost_usd`, `duration_s`, `prompt` (blob) and `job`.
Anything unknown is left out, never written as 0. `ledger stats` and the
viewer's efficiency page read them from there.

## Platforms

Every command works on Linux, macOS and Windows [0038]. The OS differences
live in `crates/proctree` (one interface, a unix and a Windows
module, shared with `gates`) and, for the Windows calls themselves, `crates/winproc`:

| | unix | Windows |
|---|---|---|
| detach | own session (`setsid`, called by the child) | no console window, own process group, named Job Object `atelier-<job-id>` |
| agent / gates tree | own process group | Job Object `atelier-<job-id>-child`, killed when the job process exits |
| graceful stop | SIGTERM (caught with `signal-hook`) | Ctrl-Break (console control handler); `atelier __ctrl-break <pid>` sends it to a detached job |
| force kill | SIGKILL to the groups | `TerminateJobObject` (exit code 137) |
| liveness | the `lock` file | the `lock` file |

Timeouts and `cancel` take the same path on every OS: graceful stop, 5 s,
then force kill. A foreground job on Windows has no console of its own, so
`cancel` reaches it through the `cancel` file only.

## In the viewer

The viewer's `jobs` source (`viewer-spec.md`, Jobs) reads the job
directories through `atelier::jobs::store::Runtime`, without locking: an
unfinished job's status (`running` or `lost`) is the one in `state.json`
(`Runtime::stored_statuses`); the agent's final message comes from the end
of `out.log` (`Runtime::final_message`). It doesn't tail `out.log` live yet.
