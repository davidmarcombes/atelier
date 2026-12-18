# jj: version control in this project

This repo is **colocated**: `.jj/` and `.git/` share one object store. Use jj
for every write; use git only for read-only inspection.

Tested with jj {{ tested_versions.jj }} and git {{ tested_versions.git }}. If
a command below fails with your versions, report the failure; don't improvise
around it.

## Model to keep in mind

- The working copy **is** a commit (`@`). Every jj command snapshots all
  files first, and new files are tracked automatically.
- Every command is undoable: `jj op log`, then `jj undo` or
  `jj op restore <op-id>`.
- There is no staging area. One task is one change, with a description.

## Commands to use

```sh
jj st                                   # what changed in @
jj log -r 'trunk()..@'                  # your stack
jj diff --git                           # diff of @, agent-readable
jj describe -m "Short imperative summary"   # always pass -m (no editor)
jj new                                  # start the next change on top of @
jj commit -m "Summary"                  # describe @, then start a new change
jj restore <path>                       # discard your edits to <path>
jj workspace add ../{{ project }}-<task> --name <task> -r main   # trial workspace
jj workspace forget <task>              # then delete its directory
jj log -r @ --no-graph -T commit_id     # commit id of @ (for `ledger record`)
jj log -r @ --no-graph -T change_id     # change id of @
```

`jj workspace add` always needs `-r`: without it the workspace starts from an
empty tree.

## Do NOT

- Run `git commit`, `git add`, `git checkout`, `git switch`, `git reset`,
  `git rebase`, `git merge`, `git stash`, `git push` or `git update-ref`.
  They desync jj or bypass it.
- Use anything that opens an editor: `jj describe` without `-m`, `jj split`
  or `jj resolve` without non-interactive flags. Stop and ask instead.
- `jj abandon`, `jj undo`, `jj op restore` or `jj rebase` on changes you
  didn't create, without asking.
- Push (`jj git push`, `atelier sync`), delete bookmarks or move `main`
  unless asked.
- Resolve a conflicted change by guessing. Report `jj st` and ask.
