# Trial notes: rameau (2026-12-21)

What broke or got in the way while building a real project with atelier.
The raw material for a todo list. Each entry has what happened, the evidence,
and a first idea for a fix.

The project was rameau (`E:\code\rameau`), a genealogy viewer and editor in
Rust and Tauri with a plain HTML/JS front end. It was set up with
`atelier init --stack rust`. The first day had 12 issues and 13 jobs
(about $5.10); by 2026-12-25 there were 34 closed issues. Every job passed
its gates. The 24 jobs whose logs were still on disk cost $12.07 in total.
One candidate was rejected because of a conflict. The human fixed one bug
by hand; two bugs that passed gates and review were fixed by later jobs
(items 23 and 24).

## Blocking or costly

1. **Conflicts have no working path.** When a candidate conflicts with
   `main`, `land` prints "`atelier revise` it so an agent redoes it on the
   new tip". But `revise` starts from the candidate's commit on the *old*
   base (review-spec §5.2), so its result conflicts again. What worked was
   `reject`, then a fresh `run`, which redid the whole issue (search: $0.23
   again, for a one-line `lib.rs` conflict where two `mod` lines were
   added).
   *Fix:* a rebase-and-resolve job. Rebase the candidate onto the tip and
   start an agent on the conflicted tree, with the conflict in its prompt.
   Also correct the hint.

2. **Gates only see Rust; UI regressions pass.** The image viewer's CSS
   (`#image { display: flex }`) overrode the `hidden` attribute, so the
   hidden image pane squeezed the tree view to nothing. All gates passed,
   and the user found it by hand.
   *Fix:* a UI smoke gate for web and Tauri stacks: load each view
   headlessly and check that it renders with a non-zero size and has no
   console errors. Agents also can't see the app, so the same harness could
   give them screenshots.

3. **Every job builds from a cold `target/`.** For Tauri, clippy and test
   took about 4 minutes per job in gates alone, on top of the agent's own
   builds. Sharing `CARGO_TARGET_DIR` between job workspaces by hand cut
   it a lot.
   *Fix:* the stack profile or the job environment sets a shared target
   (or `build-dir`) per project, outside the workspaces.

4. **Parallel ready issues conflict.** Three issues that each add a `mod`
   line to `lib.rs` were all ready at once; one of them conflicted. App
   issues all edit `app.js` and `main.rs`, so they had to be run one at a
   time, by hand.
   *Fix:* a `touches:` hint on issues (or one learned from past
   candidates), with `issues ready` or a queue runner serializing
   overlapping ones. At least warn.

## Workflow traps

5. **`land` doesn't move the human's working copy.** After a few lands, a
   human commit made on the old `@` went onto the old `main`, and
   `jj bookmark set main` moved `main` sideways, dropping the landed work
   from it. I caught it from jj's warning and fixed it.
   *Fix:* `land` moves an empty `@` onto the new tip (`jj new main`), or
   warns that `@` is behind.

6. **`init` sets no jj identity.** The new repo's commits had an empty
   author ("Name and email not configured"), even though git config had
   both. In the atelier repo the identity is set per repository.
   *Fix:* `init` sets `user.name` and `user.email` in the repo's jj
   config from git config, as it already does for git-bug.

7. **The agent's final message is hard to read.** `atelier review show`
   lists files and gates, but not what the agent said: what it did, what it
   didn't run, how to start the app. Finding that meant digging through the
   JSON stream from `atelier logs`.
   *Fix:* store the final message with the candidate and show it in
   `review show` (and in the viewer).

8. **Agents can't create binary files.** `tauri-build` needs
   `icons/icon.ico`, and the agent can only write text files, so a human
   generated the icons before the job.
   *Fix:* document it in the stack profile. For Tauri, `init` could ship
   default icons. In general, the job can ask for an asset when it stops.

## Environment friction

9. **Running jobs from inside a Claude Code session** needs the `CLAUDE*`
   and `ANTHROPIC*` variables removed, or the nested `claude` misbehaves.
   That meant using a PowerShell `Start-Process` wrapper every time.
   *Fix:* the harness profile lists variables to scrub from the worker's
   environment.

10. **Tools missing in a shell started before setup.** `install.ps1`
    added mise and its shims to the user PATH, but a shell already open
    doesn't see them. `init`'s preflight reported git-bug, mise and
    gitleaks as missing even though all three were installed. Every
    command then needed a hand-built PATH.
    *Fix:* `setup` and the installer say "open a new terminal". The
    preflight could say "installed but not on this shell's PATH".

## Smaller

11. **No totals.** `atelier status` lists recent results, but not cost or
    time per issue or per project; I added them up by hand.
12. **Splitting an issue** means closing it with a comment and making new
    ones; there's no `split` or `supersedes` relation. Closing it before
    creating the new ones left blank ids in the comment.
13. **The review rule sends every candidate to a human** (`Cargo.toml`,
    `Cargo.lock`, `feat`, size). That's right for a skeleton, but for a
    young project it means the rule never decides. Shadow mode shows this,
    but nothing suggests how to relax it.
14. **Every run warns "NOT sandboxed"** with the default Claude Code
    harness on Windows (a known gap, ADR 0041). Noise once accepted, but
    still a real gap.

## Viewer (`atelier-view` on rameau)

15. **Efficiency says "Gates passed 0/12 (0%)"**, although every candidate
    passed its gates. The ledger status agrees with the jobs (13 promoted,
    1 deleted); the gate count on that page is wrong.
16. **Rebased landings count as extra candidates.** `92b7fe5` and
    `10dc3fa` show 2 candidates and 2 promoted each, one of them the
    rebased copy (`rebased_from`). "Promoted 13" doesn't match 12 issues.
    Count a rebase as the same attempt.
17. **The Orchestrator page says "not implemented"**, while `atelier run`
    jobs exist (`atelier jobs`, `.atelier` runtime files). The viewer
    doesn't show jobs, their logs, or the agent's final message.
18. **Ledger groups are named `bug:<id>`** while the issues are `feat`.
    "bug" is git-bug's word for any issue; on screen it reads like the
    wrong type. Show `issue:<id>`, or the title.
19. **The header and page titles say "atelier"**, not the project
    (rameau).
20. **The issue list defaults to `open`.** With every issue closed, the
    first screen is "No matching issues", which looks like data is
    missing. Say "12 closed", or default to `all` when nothing is open.

21. **The Issues page reloaded itself in a loop** (fixed). The viewer
    watched `.git/git-bug/`, which git-bug rewrites on every read. Each
    reload read git-bug, which fired another change, so the page never
    stopped reloading. Every refresh reset the filter form, so you couldn't
    switch to "all", and with every issue closed you saw nothing. Now only
    the refs are watched. Lesson: nothing tested the viewer against a real
    git-bug repository with a browser open.

22. **`tests-touched` misses unit tests.** The Rust profile's paths are
    `tests/**`, `**/tests/**` and `benches/**`, but rameau's tests are
    `#[cfg(test)]` modules in `src/`. A job changed four existing
    assertions (`12` became `13` after adding a fixture person), and the
    gate passed. The change was legitimate, but the gate would have passed
    a weakened assertion just the same.
    *Fix:* for Rust, look at removed lines inside `#[cfg(test)]` modules
    (or `#[test]` functions), not only at paths.

23. **Gates and review passed a crash on French text.** A job added
    bare-URL linking to rameau's Markdown renderer. It sliced strings by
    byte (`rest[1..]`), which panics when a text node starts with `é`.
    Its tests used ASCII only; the gates passed and I approved it. The
    user's app crashed on the first image page with accented text.
    *Fix:* for code that walks strings by index, the review rule or a
    gate should ask for a no-panic test over non-ASCII input (or the
    stack profile should run a short fuzz pass when such code changes).

24. **UI behaviour has no gate.** A job built the fan chart's click as
    "open the person page" when the issue said "recentre the wheel". All
    JS, no test could see it, and I missed it in review; the user found
    it. Same root as item 2.

25. **The auto-mode classifier refused one `atelier land`** with an
    unrelated reason, after dozens of identical lands had gone through.
    The user had to approve it by hand.

## What worked

- `init` on a new Rust project: everything in one run, plus the next
  steps.
- Issues with `--blocked-by`: the ready queue opened up in the right
  order.
- Jobs: every one passed its gates on the first try, with sensible
  dependencies (serde_yaml_ng, pulldown-cmark plus ammonia, Tauri 2) and
  tests for path escapes and sanitization.
- `land` rebasing and re-gating when `main` had moved, when there was no
  conflict.
- Cost: $0.17 to $1.02 per issue with Sonnet, and 1.5 to 6 minutes of
  agent time.
