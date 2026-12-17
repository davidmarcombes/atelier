# jj: version control in this repo

This repo is **colocated**: `.jj/` and `.git/` share one object store. Use jj for
every write. Use git only for read-only inspection.

Tested with **jj 0.48.0** and **git 2.56.1.windows.2** (Windows 10). If your
versions differ and a command below fails, report the failure. Don't improvise
around it.

**Requirement:** in a colocated repo, `jj workspace add` creates a git worktree
and needs **git ≥ 2.42** (older git fails with "Git does not recognize required
option: orphan"). Always pass `-r`: without it the new workspace starts from
the root commit, i.e. an empty tree.

## One-time setup per clone (not versioned; check with `jj config list --repo`)

```sh
jj git init --colocate                                  # if .jj/ is missing
jj config set --repo working-copy.eol-conversion input  # CRLF -> LF on snapshot
```

Without the eol setting, a git `core.autocrlf=true` checkout makes jj commit
CRLF line endings.

## Model to keep in mind

- The working copy **is** a commit (`@`). Every jj command snapshots all files
  first, and new files are tracked automatically. Never leave scratch files in
  the repo.
- Every command is undoable: `jj op log` then `jj undo` or
  `jj op restore <op-id>`.
- There is no staging area. One task is one change, with a description.

## Commands to use

```sh
jj st                                  # what changed in @
jj log -r 'trunk()..@'                 # your stack
jj diff --git                          # diff of @ (use --git for agent-readable output)
jj describe -m "Short imperative summary"   # ALWAYS pass -m (no editor)
jj new                                 # start the next change on top of @
jj commit -m "Summary"                 # = describe @ + new
jj squash                              # fold @ into its parent
jj restore <path>                      # discard your edits to <path> in @
jj file untrack <path>                 # after adding <path> to .gitignore
jj workspace add ../atelier-<task> --name <task> -r main   # trial workspace on main
jj workspace list
jj workspace forget <task>             # then delete the directory
jj log -r @ --no-graph -T commit_id    # commit id of @ (for `ledger record`)
jj log -r @ --no-graph -T change_id    # change id of @
```

Read-only git that's fine: `git log`, `git show`, `git cat-file`,
`git rev-parse`, `git ls-tree`, `git for-each-ref`.

## Finishing a task

1. Run the gates (`agents/gates.md`).
2. `jj st`: confirm only intended files changed.
3. `jj describe -m "<summary>"` (or `jj commit -m` if more work follows).
4. **Do not push.** Do not move `main` unless asked.

## Do NOT

- Run `git commit`, `git add`, `git checkout`, `git switch`, `git reset`,
  `git rebase`, `git merge`, `git stash`, `git cherry-pick`, `git branch -f`,
  `git push`, `git update-ref` or `git gc` here. They desync jj or bypass it.
- Use anything that opens an editor or TUI: `jj describe` without `-m`,
  `jj split` / `jj diffedit` / `jj resolve` / `jj arrange` without
  non-interactive flags. If you need one of these, stop and ask.
- `jj abandon`, `jj op restore`, `jj undo`, `jj rebase` or `jj squash --from`
  on changes you didn't create in this task, without asking.
- `jj git push` (any form), `jj bookmark delete`, or moving `main` /
  `*@origin`, unless explicitly asked.
- Touch `.jj/`, or `refs/ledger/*` / `refs/ledger-remotes/*` (see AGENTS.md).
- Resolve a conflicted change by guessing. Report `jj st` and ask.
