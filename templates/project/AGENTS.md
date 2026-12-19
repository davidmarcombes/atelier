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

## In an atelier job

If your prompt says you are working on an issue in a fresh workspace, you
are in a job (`atelier run`), and the prompt's rules win over the ones
above: edit files only; don't commit, describe or touch bookmarks, and
don't run `ledger`, `issues`, `atelier` or `gates run`. atelier records
your work and runs the gates when you stop.

- Run the gate commands (`agents/gates.md`) yourself before you stop, and
  fix what fails. Run them plainly (`cargo test`, not `mise exec --
  cargo test`): your environment already has the project's tools.
- Only the project's build, test, lint and read-only commands are allowed
  (for Claude Code, the list is `.claude/settings.json`); anything else is
  refused. If you need another one, say so when you stop: don't work
  around a refusal.

Setup record: `.atelier/project.toml` and `.atelier/init.log`.
