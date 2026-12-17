# 0025. Issues: git-bug, label conventions, and a wrapper CLI

- Status: Accepted
- Date: 2026-12-17

## Context
Agents need a work queue: what's ready, what blocks what, what was found while
doing what. It should live in the same git backend as everything else and stay
out of code history, like the ledger. git-bug stores issues as git objects
under `refs/bugs/*` and has a web UI and a terminal UI, but it has no
relations, no priorities and no ready queue. The spike (`docs/issues-spike.md`)
found that git-bug 0.12 accepts any label (`:` included), has stable JSON
output, and can't open SHA-256 repositories.

## Decision
- Issues are stored by git-bug, unmodified. git-bug's UIs stay the way to read
  and edit them.
- Missing fields are structured labels: `type:`, `p:`, `state:doing`, and the
  relations `blocked-by:`, `parent:`, `found-in:` with full ids, stored on one
  side only. Reverse directions are computed.
- A new crate, `crates/issues`, adds planning on top: validated creation,
  `ready`, `link`/`unlink` with cycle checks, `start`/`stop`/`close`, `tree`,
  `lint`. It runs only the `git-bug` CLI as a subprocess. It never links to,
  vendors or copies git-bug code, so it is not affected by git-bug's GPL.
- `issues` resolves ids itself and passes git-bug full ids only.
- SHA-256 repositories are refused with a clear error until git-bug supports
  them. atelier's own repository is SHA-256, so atelier doesn't use `issues` on
  itself yet.
- Syncing issues is the orchestrator's job. The ledger link is a convention
  (`ledger record --group bug:<short-id>`), not a dependency.

Alternatives considered:
- **Beads (Dolt)** has relations and a ready queue built in, but it brings a
  second database engine and its own sync, outside our git backend.
- **br** and **Backlog.md** keep issues as files in the working tree, so issue
  churn lands in code history and in every agent's diff.
- **Forking git-bug** to add fields would mean maintaining a GPL Go fork and
  diverging from its UIs.

## Consequences
- Issues sync with the same remote as the code, and git-bug's UIs work unchanged.
- Labels can be edited by hand behind `issues`' back; `lint` exists to catch
  that. `new` and label changes are not atomic, because git-bug has no
  multi-op call.
- We depend on git-bug's CLI and JSON shape, pinned by a tested-version list
  and integration tests that drive the real binary. Each new git-bug version
  needs those tests run before it goes on the list.
- Every command lists all issues, which costs about 0.3 s per 100 issues.
  That's fine at artisan scale.
- Not usable in SHA-256 repositories, atelier included, until upstream adds
  support.
