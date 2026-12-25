# atelier todo

atelier's own work list. atelier can't track itself with `issues` yet: its
repository is SHA-256 and git-bug only supports SHA-1 (ADR 0025). Move these
to `issues` once that works.

**Status (2026-12-25): all seven are implemented** (ADRs 0044–0046,
0048–0051, all Proposed). Keep the list as the record until the next trial.

Each item has a priority (0 most urgent to 3) and what blocks it. Source:
`docs/trial-rameau.md`, whose item numbers are quoted.

| # | Item                                  | Prio | Blocked by |
|---|---------------------------------------|------|------------|
| 1 | Check the work against the task       | 1    |            |
| 2 | `atelier drain`; `land` moves the working copy | 1 |      |
| 3 | A readable review; cost totals        | 2    |            |
| 4 | Private paths in the agent deny list  | 2    |            |
| 5 | Install step after land               | 2    | 2          |
| 6 | Setup papercuts                       | 3    |            |
| 7 | Viewer fixes                          | 3    |            |

If 3 lands before 1, 1's reviewer report goes into the new `review show`.

## 1. Check the work against the task

Gates and review check the build, not the task. Two rameau bugs passed both
(docs/trial-rameau.md items 22-24, 2):
- the fan-chart click opened the person page instead of recentring (24);
- linkify sliced a string inside 'é' and panicked (23).

Do:
- A reviewer pass after gates: a second agent reads the issue's checklist and
  the diff and reports each bullet as met / not met / can't tell. Its report is
  shown in `atelier review show` and recorded with the candidate.
- `tests-touched`: count `#[cfg(test)]` modules in `src/` as tests (22).
- A stack rule (rust profile): code that slices `&str` by byte index needs a
  test with non-ASCII input; at least, put it in the job prompt.

Done when: a candidate missing a checklist bullet is flagged before review,
and a change with only in-file unit tests passes `tests-touched`.

## 2. `atelier drain`; `land` moves the working copy

Running a chain of issues needs the human (or the session agent) to run,
review, land and start the next one by hand (docs/trial-rameau.md items 1, 5).

Do:
- `atelier drain`: run ready issues one at a time, each from the current
  `main`, stopping at each candidate that needs review; `--limit N`.
- `atelier land` moves the working copy to the new `main` (today every land
  needs `jj new main`, or `main` moves sideways) (5).
- Fix or remove the "`atelier revise` it" hint after a conflict: revise starts
  from the old base and conflicts again (1). Suggest `reject` + `run`, or make
  revise rebase first.

Done when: three chained issues run with one command and two reviews, and
the working copy follows `main` after each land.

## 3. A readable review; cost totals

`atelier review show` lists files only. Reviewing a rameau candidate meant
grepping `atelier logs` for the agent's final message, `total_cost_usd` and
permission denials (docs/trial-rameau.md items 7, 11).

Do:
- `review show`: the agent's final message, cost, duration, permission
  denials (a job was refused `python` and nothing showed it), and the issue
  checklist next to the diffstat.
- `atelier status`: cost per issue and per project, totals over a period.

Done when: a candidate can be reviewed from `review show` plus the diff,
without opening the logs.

## 4. Private paths in the agent deny list

rameau's "never read the real family tree" rule lives only in its AGENTS.md.
Nothing stops an agent from reading the folder.

Do:
- `project.toml`: `private_paths = [...]` (absolute or `~` paths).
- `atelier run` writes them as `Read(...)`/`Edit(...)` deny rules in the
  job's Claude settings, and `doctor` checks they are present.
- Document in atelier-spec; ADR.

Done when: a job's attempt to read a private path is denied and shows up as a
permission denial in the review.

## 5. Install step after land

After each rameau land the installed app fell behind `main` until someone ran
`scripts/install.ps1` by hand.

Do:
- `project.toml`: an optional `[install]` command (per OS), run after a
  successful `land` (and by `drain`), output in the land log; failure warns,
  doesn't undo the land.
- `--no-install` to skip.

Done when: landing a rameau change rebuilds and installs the app without a
second command.

## 6. Setup papercuts

Setup papercuts from the rameau trial (docs/trial-rameau.md items 3, 6, 9,
10, 14):
- `init` sets the jj user identity from the git one (6) and a repo
  `snapshot.max-new-file-size` suited to data files (rameau needed 6 MB for a
  gazetteer).
- `atelier run` clears `CLAUDE*` / `ANTHROPIC*` env vars it inherits, so it
  works from inside a Claude Code session (9).
- A shell opened before `atelier setup` can't find mise or the binaries;
  `run` should find them or say what to do (10).
- Jobs share one `CARGO_TARGET_DIR` per project by default, so each job isn't a
  cold build (3).
- The "NOT sandboxed" warning once per project or session, not per job (14).

## 7. Viewer fixes

Viewer issues seen on rameau (docs/trial-rameau.md items 15-20):
- Efficiency page shows "Gates passed 0/12" though every job passed.
- A land that rebased counts as an extra candidate.
- Jobs page says "not implemented"; no jobs, logs or final message (cf.
  `atelier jobs`, runtime files).
- Header says "atelier", not the project name.
- Issues list defaults to "open", so it looks empty when all are closed.
