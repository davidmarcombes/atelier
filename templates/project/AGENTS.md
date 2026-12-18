# AGENTS.md — {{ project }}

{{ project }} is a workshop project, set up with atelier {{ atelier_version }}
(stack: `{{ stack }}`). Agents work in jj workspaces; facts about the
candidate trees they produce go into the ledger; planning lives in issues
(git-bug); only promoted states land in git.

## Routing: read before you start

| If you are…                                          | Read first          |
|------------------------------------------------------|---------------------|
| doing anything (version control, commits, workspaces) | `agents/jj.md`      |
| picking, starting, filing or closing issues          | `agents/issues.md`  |
| recording candidates, checks or decisions            | `agents/ledger.md`  |
| about to say a task is done                          | `agents/gates.md`   |
{%- if stack_agents %}
| writing or reviewing {{ stack }} code                | `agents/{{ stack }}.md` |
{%- endif %}

## Universal rules

1. **Use jj, not git**, for every write. Read-only git is fine.
2. **Never write to `refs/ledger/*`, `refs/ledger-remotes/*`, `refs/bugs/*`
   or `<git-common-dir>/ledger/` by hand.** Only `ledger` and `git-bug`
   write them.
3. **Run the gates** (`agents/gates.md`) before saying a task is done, and
   report their output.
4. **Tool versions come from `mise.toml`.** Run tools through `mise exec --`
   (or an activated mise shell). Don't install other versions.
5. **Ask before anything irreversible**: abandoning or rewriting changes you
   didn't create, deleting history, pushing, rewriting or deleting refs,
   deleting files you didn't create.
6. Put scratch files outside the repo: jj snapshots every file in the working
   copy.

Setup record: `.atelier/project.toml` and `.atelier/init.log`.
