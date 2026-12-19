# The ledger: facts about candidates

`ledger` records facts about candidate trees: this tree was produced, this
check passed on it, it landed as commit X, it was dropped. It never decides
anything. Tested with ledger {{ tested_versions.ledger }}.

## Record

```sh
commit=$(jj log -r @ --no-graph -T commit_id)
ledger record "$commit" --change-id "$(jj log -r @ --no-graph -T change_id)" \
  --group bug:<short-id> --meta model=<model> --meta prompt=@prompt.md \
  --meta base="$(jj log -r main --no-graph -T commit_id)"
gates run --cand "$commit" --workspace .    # policy from the recorded base
```

`gates run` attests each gate of the policy (`agents/gates.md`); attest
other checks yourself:
`ledger attest "$commit" --check <name> --outcome pass|fail|skip|error --meta log=@out.log`.

- `--meta k=@path` stores a file as a blob; `k=@@text` is a literal starting
  with `@`.
- `--group bug:<short-id>` links candidates to an issue.

## Read

```sh
ledger log --group bug:<short-id>
ledger show <commit-or-tree>
ledger why <commit>          # where did this commit come from?
ledger status                # unsynced events, conflicts
```

## Rules

1. Record a candidate before attesting it.
2. `promote` and `delete` are decisions. Don't make them unless you were asked
   to decide.
3. Never write ledger refs or `<git-common-dir>/ledger/` by hand.
4. Don't run `ledger sync` unless asked (`atelier sync` runs it).
