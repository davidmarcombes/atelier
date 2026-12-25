# Review spec

> **DRAFT.** Implemented in `crates/atelier` (`review`, `land`, `reject`,
> `revise`, the jobs' review stage); the viewer page (§8) is planned. How a candidate goes from "gates passed" to
> landed on `main`: who decides (a human or a rule), how a human approves,
> rejects or asks for changes, and how `main` moves. Decisions: ADR 0040; 0048 (working copy after `land`), 0049 (install), 0050 (`review show` facts), 0051 (reviewer pass).
> Builds on the ledger (`ledger-spec.md`), `gates` (`gates-spec.md`, ADR
> 0039) and jobs (`atelier-spec.md`, `runtime-spec.md`).

## 1. Principles

1. **Gates judge quality; review decides who may land.** A candidate is
   eligible for review only when every required gate of its policy passed.
   Review never re-judges quality.
2. **The review policy comes from the base commit**, like the gate policy
   [0039]: `.atelier/review.toml` in the candidate's `base`. A candidate
   can't loosen its own review.
3. **Decisions are ledger facts.** Approving writes `promote`, rejecting
   writes `delete`, both with meta saying who decided and what the rule
   said (§6). No new ledger op. Every tree atelier produces is recorded
   and tagged (§6.1).
4. **Only a human deletes.** Rules and `land` mark candidates for delete
   (§4.1); `review prune` deletes them when a human says so.
5. **Moving `main` is deterministic code** (`atelier land`), never the
   agent [0036].
6. **Autonomy is earned with data.** In `shadow` mode the rule's verdict is
   computed and recorded on every human decision, so agreement can be
   measured before switching to `auto`.

## 2. `.atelier/review.toml`

```toml
v = 1
mode = "shadow"          # human | shadow | auto   (default: human)
push = "human"           # human | auto            (default: human)
close_issue = true       # landing closes the issue (default: true)

[auto]                   # all must hold for the rule to say "auto"
policy = "default"       # the gate policy that must have passed (default: "default")
max_changed_lines = 200  # added + removed lines, text files (default 200)
max_changed_files = 10   # (default 10)
issue_types = ["bug", "chore"]          # empty or absent: any type
always_human = [                        # globs (gates-spec syntax); any change here → human
  ".atelier/**", ".claude/**", "AGENTS.md", "agents/**",
  "Cargo.toml", "**/Cargo.toml", "Cargo.lock",
  ".github/**", "docs/decisions/**",
]

[reviewer]               # optional: the reviewer pass (§3.1)
enabled = false          # default false: it costs an agent run per candidate
harness = "claude-code-default"   # default: the job's harness
model = "haiku"          # default: the job's model (same harness), else the harness's default
```

- Unknown fields are errors. A JSON Schema is generated (`atelier review
  schema`, committed as `docs/review.schema.json`, checked by a test).
- **No file in the base** means `mode = "human"`, `push = "human"`: the safe
  default, not an error. `atelier init` writes the file with
  `mode = "shadow"` and the stack's `always_human` defaults.
- `atelier review check [--file F]` validates a file (default
  `.atelier/review.toml`; exit 0 ok, 1 problems; an unreadable file is an
  `io` error, exit 4). Stack
  templates add it as a gate, so a candidate that edits the file gets it
  checked; the edit itself is under `.atelier/**`, so it always needs a
  human.

### Modes

| `mode` | The rule… | Who decides |
|--------|-----------|-------------|
| `human` | isn't evaluated | always a human |
| `shadow` | is evaluated and shown ("rule would land this") | always a human; the verdict is recorded on the decision |
| `auto` | is evaluated | the rule lands candidates it says `auto` for; the rest wait for a human |

`push = "auto"`: after a successful land, `ledger sync` then
`jj git push --bookmark <bookmark>`. A failed push leaves the land in
place and is reported; the human pushes. `push = "human"`: nothing is
pushed.

## 3. The rule

Inputs are only facts the agent can't set: the base's `review.toml`, the
`gates` attestations, the base → candidate diff, and the issue's type.

The rule says **`auto`** when all hold, else **`human`** with every reason
that failed:

| Condition | Reason when it fails |
|-----------|----------------------|
| every required gate of `[auto].policy`, read from the base, has a `pass` (or `skip`) as its latest attestation for this tree with `base` = this base and `policy_name` = that policy | `gates:<gate>` each (`gates:<policy>` if the base has no such policy) |
| no changed path matches `always_human` | `always-human:<path>` (first 5) |
| changed files ≤ `max_changed_files` | `too-many-files:<n>` |
| added + removed lines ≤ `max_changed_lines`; a binary change fails this | `too-many-lines:<n>` / `binary:<path>` |
| the issue's type is in `issue_types` (empty: any) | `issue-type:<t>` (`-`: no type, or no issue found) |
| the issue has no `review:human` label | `label` |
| `[reviewer] enabled`: the reviewer pass (§3.1) answered, and said `met` for every checklist item | `reviewer:none` (no usable answer, or its job's files are gone), `reviewer:not-met:<n>`, `reviewer:unclear:<n>` |

Issue labels can only make review stricter (`review:human`), never
looser: agents can edit labels.

### 3.1 The reviewer pass

Gates check the build, not the task: rameau shipped a click that opened
the wrong page and a slice that panicked on `é`, both past gates and
review (`trial-rameau.md` items 23, 24). With `[reviewer] enabled` in the
base's policy, a job whose gates passed runs a second agent before the
review stage decides anything [0051]:

- It runs through a harness profile (`[reviewer] harness`, else the job's),
  like the worker: same `argv`, sandbox, timeout and usage parser, in the
  job's workspace. Before it starts, atelier makes a scratch change on top
  of the candidate in that workspace; after it, the workspace goes back to
  the candidate and the scratch change is abandoned, so nothing the
  reviewer writes is kept.
- Its prompt (`.atelier/prompts/review.md`, else the built-in
  `templates/prompts/review.md`) has the issue, its checklist (§4.3;
  without one, the whole issue is one item) numbered, and the base →
  candidate diff (cut at 150 000 characters). It must end with a fenced
  `json` block `{"checklist": [{"item": <n>, "verdict": "met" | "not-met"
  | "unclear", "reason"}]}`. atelier reads the final message (from the
  usage parser; else the whole output), takes the last such block, and
  gives every item it didn't judge, or judged with an unknown word,
  `unclear`. No block at all, or a failed run, is `status: failed`.
- The answer is stored with the job: `jobs/<id>/reviewer.json` and
  `result.json` `reviewer` (`runtime-spec.md`). The rule reads it through
  the candidate's `job` meta (a rebase made by `land` carries it too).
- In the rule, any `not-met` or `unclear`, or no usable answer, means a
  human decides. A reviewer can only make review stricter.
- `review show` lists each item's verdict and reason.
- It never fails the job: problems become warnings and `reviewer:none`.

The reviewer is an agent reading agent-written code; it catches a missed
or misread bullet, it doesn't prove one is met. Off by default for cost.

## 4. Commands

All in `atelier`, with `--format human|json|compact` (`cli-conventions.md`).

| Command | Does |
|---------|------|
| `review [--group G]` | The queue: undecided candidates whose required gates passed, oldest first, with the rule's verdict and reasons. Then the candidates **marked for delete** (§4.1). |
| `review show <cand>` | Diff stat against the base, gate results, meta, verdict and reasons, mark if any; the job's cost, duration, turns, refused tool calls and final message; the issue's checklist (§4.3). |
| `land <cand> [--reason T]` | A human approves: land it (§5). |
| `reject <cand> --reason T` | `ledger delete` with the reason; the reason is added to the issue as a comment, so the next job's prompt includes it. The issue goes back to ready. |
| `revise <cand> --reason T [run options]` | Like `reject`, then starts a revision job (§5.2). |
| `review prune [--mark M] [--yes]` | Lists the marked candidates; with `--yes`, deletes them (`decided_by = human`, reason = the mark). |
| `review stats [--since D]` | Agreement between the rule and humans (§6). |
| `review check [--file F]` / `review schema` | §2. |

A job gets a **review** stage after gating: it runs the reviewer pass if
the policy asks for one (§3.1), computes the verdict and
writes it to `result.json` (`review: {mode, verdict, reasons, landed}`);
in `auto` mode with verdict `auto`, it lands the candidate. New job
outcome: `landed`.

### 4.1 Marked for delete

**Only a human deletes.** The rule and `land` never write `delete`; they
can only mark. Marks are computed on every read, so a mark disappears if
its cause does:

| Mark | When |
|------|------|
| `failed` | its last `gates run` (latest attestations of that policy and base) has a required gate whose latest outcome isn't `pass` or `skip` |
| `conflict` | `land` found it conflicts with the target's tip, and the target hasn't moved since (§5.1). The only mark not derived from the ledger: `land` notes it in `<git-common-dir>/atelier/runtime/review/conflicts.json` |
| `stale-gates` | it was rebased by `land` and the rebased tree has the `failed` mark |

A candidate's gates are those of its most recent `gates run` from its
recorded `base`: the policy of its latest attestation with that `base`
(`policy_name`), and that policy's required gates read from the base. The
queue holds the undecided candidates of `bug:` groups whose gates passed
and that have no mark.

Output: `review` → JSON `{"queue": [item], "marked": [item]}`; an item is
`{"tree", "group", "change_id", "recorded", "base", "rebased_from",
"issue": {"id", "short", "title", "type", "labels"} | null, "gates":
{"state": "not_run" | "passed" | "failed", "policy", "failing"}, "mode",
"policy_problem", "rule": {"verdict", "reasons"} | null, "facts":
{"gates_not_passed", "changed": [{"path", "from", "lines"}], "issue_type",
"issue_labels"}, "marks"}`. Compact: `cand <tree> <issue> <mode> <verdict|->
<reasons|-> <title>` per waiting candidate, then `mark <tree> <issue>
<marks>`. `review show` → `{"candidate": item, "state", "job": {"id", "outcome",
"cost_usd", "duration_s", "turns", "final_message", "permission_denials":
[{"tool", "input"}]} | null, "checklist": [{"text", "checked"}]}`; compact
`cand <tree> <state> <issue> <gates> <mode> <verdict> <reasons>`, then
`file <lines|binary> <path>`, `mark <mark>`, `job <id> <outcome> <cost>
<duration> <turns>`, `denied <tool> <input>`, `check <0|1|-> <text>`,
`reviewer <status> <met> <not_met> <unclear>`, `verdict <verdict> <item>
<reason>` and `message <final message>`. `job.reviewer` is the reviewer's
answer (§3.1) or `null`. `review stats` → `{"decisions",
"agreed", "overruled", "cells": [{"rule", "action", "count"}]}`; compact
`agreement <decisions> <agreed> <overruled>`, then `cell <rule> <action>
<count>`. A candidate argument is a recorded tree id, a unique prefix of
one (4+ characters), or a revision whose tree is recorded.

`review prune` is the one command that acts on marks, and it asks first.

### 4.3 What `review show` reads besides the ledger

So that a candidate can be reviewed from `review show` and the diff alone
[0050]:

- **The job** that recorded the candidate (record meta `job`), from its
  `result.json` (`runtime-spec.md`): outcome, `cost_usd`, `duration_s`,
  `turns`, the agent's `final_message` and `permission_denials` (from the
  harness's usage parser, `harness-spec.md`). Runtime files are
  ephemeral: once `atelier jobs clean` removed the job, only its id is
  shown (`outcome` null).
- **The issue's checklist**, from its body: the task-list items (`- [ ]
  …`, `- [x] …`; markers `-`, `*`, `+`, `1.`, `1)`; nested ones too) when
  there are any, else its list items, else nothing. Lines in fenced code
  blocks don't count. `checked` is `true`/`false` for a task item, `null`
  for a plain one. Write the "done when" of an issue as a task list.

Decisions: `land` → `{"landed": {"candidate", "tree", "commit",
"bookmark", "rebased", "decided_by", "issue_closed", "pushed": true |
false | null, "working_copy": "moved" | "kept" | "untouched", "install":
{"status": "ok" | "failed" | "skipped", "command", "log", "message"} |
null, "warnings"}}`; compact `landed <candidate> <tree> <commit>
<bookmark> <rebased 0|1> <issue_closed 0|1> <pushed 0|1|-> <working_copy>
<install ok|failed|skipped|->`. `reject` and
`review prune --yes` → `{"decided": [{"tree", "action", "reason",
"issue_ready", "warnings"}]}`; compact `<action> <tree> <issue_ready 0|1>
<reason>`. `review prune` without `--yes` → `{"marked": [item], "deleted":
[]}`, compact `mark <tree> <issue> <marks>`. `revise` prints what `run`
prints for the revision job. The four refuse `--dry-run` (exit 4).

A decision that is refused, or a land that doesn't happen, exits 11 with
`error.kind`:

| Kind | When |
|------|------|
| `not-eligible` | gates not run or failed, marked, no recorded `base`, a rebase made by `land` (land its original), or (rule) the mode is not `auto` or the verdict is `human` |
| `decided` | already promoted or deleted |
| `conflict` | the rebase onto the target's tip conflicts (§5.1) |
| `gates-failed-after-rebase` | the rebased tree's required gates failed |
| `rule-after-rebase` | a rule decision, and the rule says `human` on the rebased tree |
| `issue-busy` | (`atelier run`) the issue is `state:doing` or `state:review`, or has a candidate waiting (§4.2) |

### 4.2 One candidate per issue

An issue has at most one candidate waiting for a decision (§10):

- A job that ends with `gates-passed` labels its issue `state:review`
  (new label, `issues-spec.md`). `issues ready` skips `state:review`
  issues, so no agent picks it up while a human hasn't decided.
- `land` closes the issue; `reject` and `revise` remove `state:review`
  (and `revise` immediately starts the follow-up itself).
- `atelier run <issue>` refuses an issue that is `state:doing` or
  `state:review`, or that has an undecided candidate whose required gates
  passed. Bench runs use their own groups (`bench:<run>`), are never
  reviewed, and are not affected.
- A job whose gates fail doesn't label the issue: the issue stays ready,
  and the failed candidate is marked `failed`.

## 5. Landing

### 5.1 `atelier land`

Takes `<git-common-dir>/atelier/runtime/review/land.lock` (one land at a
time per repo).
Let T0 be the candidate's tree, M0 its `base`, M1 the tip of the target
bookmark (the configured `base`, default `main`).

1. **M1 = M0:** the candidate's commit goes on `main` as is.
2. **M1 ≠ M0:** `jj duplicate M0..<cand> --onto M1`. The original is untouched.
   - **Conflict:** abandon the duplicate, decide nothing, report
     `conflict` (the candidate is marked `conflict`). The human rejects it
     and runs the issue again (`atelier run`), so a new job starts from M1.
     `revise` is not suggested: a revision starts from the candidate on M0
     (§5.2), so its result would conflict again [0048].
   - **Clean:** a new tree T1. Record it (same group, `base` = M1, tagged
     `rebased_from` = T0, `job` copied; §6.1), run `gates` on it in a
     temporary workspace (policy from M1, the new base), and evaluate the
     rule again. The temporary workspace is `land-<tree12>`, made like a
     job's (`[jobs] workspace`), and forgotten and removed afterwards.
     Gates fail: decide nothing, report
     `gates-failed-after-rebase` (T0 is marked `stale-gates`).
     A human approval carries over to a clean rebase whose gates pass; a
     rule approval requires the rule to say `auto` again on T1.
3. Move the bookmark to the landed commit.
4. Write `promote` for the landed tree, and for T0 with `--commit <landed>`
   when it was rebased, so the original attempt counts as promoted in
   `ledger stats`.
5. `close_issue`: `issues close <issue> --reason "landed <commit>"`.
6. `push = "auto"`: sync and push (§2).
7. **The working copy follows** [0048]. In the workspace `land` ran in
   (for a rule land, the repository's main workspace): when `@` is an
   empty, undescribed change whose parent is M1 (or `@` is M1 itself),
   `jj new <bookmark>`, so the next change starts from what landed (jj
   drops the empty change). A change with content or a description on M1
   is never moved or discarded: it stays, and a warning gives
   `jj rebase -r @ -d <bookmark>`. `@` anywhere else is left alone.
   Problems here are warnings; the land is done.
8. **Install** [0049]: unless `--no-install`, the project's `[install]`
   command (`atelier-spec.md` §8) runs from the repository root when the
   working copy is now the landed commit, else is skipped with a warning.
   A failure is a warning; it never undoes the land.

### 5.2 Revisions

`revise` starts a job whose workspace begins at the candidate's commit,
but whose recorded `base` stays the original base M0. So the gate policy,
`tests-touched` and the review diff are all still measured from M0, never
from agent-written code. The new candidate carries `revises = <T0>`; the
prompt includes the human's reason. The job's `spec.revise = {"tree",
"commit"}` (`runtime-spec.md`); an agent that leaves T0 as it is ends with
`no-change`.

## 6. What decisions record

`promote` and `delete` written by atelier carry:

| Meta key | Value |
|----------|-------|
| `decided_by` | `human` or `rule` |
| `review_mode` | `human`, `shadow` or `auto` |
| `rule_verdict` | `auto` or `human`; absent in `human` mode |
| `rule_reasons` | space-separated reasons; absent if none |
| `review_policy` | blob: the base's `review.toml`; absent if none |
| `reason` | the human's text, when given |
| `review_action` | `land`, `reject`, `revise` or `prune` |

`review stats` buckets human decisions (`decided_by = human`, on `bug:`
candidates, rebased trees excluded) by `rule_verdict` (`none` in human
mode) × `review_action`. The
number that matters before switching to `auto` is **rule said `auto`, human
rejected or revised**: each one is a candidate `auto` would have landed
wrongly. `ledger stats` buckets record meta, not decision meta, so it
can't compute this yet.

### 6.1 Every tree is recorded, and tagged

Everything atelier produces is a `record`, so `ledger why` can always
explain a commit. Records that aren't a new attempt are tagged with meta,
so stats can tell them apart:

| Meta key | On | Value |
|----------|----|-------|
| `rebased_from` | the tree `land` produced by rebasing | the original candidate's tree |
| `revises` | a revision job's candidate | the tree it revises |

A revision is a real attempt; a rebase isn't. So
`ledger stats` gets a generic filter, `--without KEY` (skip records that
have the key; repeatable), and atelier and the viewer count attempts with
`--without rebased_from`. The ledger stays uninterpreting: it filters on a
key, it doesn't know what the key means. The original attempt still counts
as promoted, because `land` promotes T0 too (§5.1 step 4).

## 7. Enforcement

This is a protocol, not a sandbox. An agent with a shell can run
`jj bookmark set main`, `ledger promote` or `git push` itself. Real
enforcement is outside atelier: a harness sandbox that keeps the agent out
of the main repo's bookmarks and the ledger, and push credentials the agent
doesn't have. `ledger why` shows a promote without `decided_by` as written
by hand.

## 8. Viewer

Planned: a read-only `/review` page with the queue, the diff, gate logs and
the rule's reasons, showing the `atelier land/reject/revise` command to
copy. Buttons would be a second write exception (ADR 0026) and need their
own ADR.

## 9. Changes to other specs (done)

- `issues-spec.md`: the `state:review` label; `ready` skips it; `start`
  refuses it.
- `ledger-spec.md`: `stats --without KEY`; well-known keys `rebased_from`,
  `revises`, and the decision keys of §6.
- `atelier-spec.md` / `runtime-spec.md`: the review stage, the `landed`
  outcome, `run` refusing issues under review, the new commands.

## 10. Out of scope for now

atelier targets small work on a single server first. Set aside until that
works:

- **Several candidates per issue** (parallel attempts, choosing between
  them). §4.2 prevents them; the rule doesn't handle them.
- **Several machines.** The land lock is local to the repo, and nothing
  coordinates two machines landing or pushing at once. The ledger itself
  already syncs between machines.
