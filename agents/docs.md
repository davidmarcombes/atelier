# Docs, ADRs and the spec

## Write an ADR when

- you change or reverse a decision recorded in `docs/decisions/`;
- you change the event schema, the ref or file layout, the sync algorithm, or
  what a CLI verb means;
- you add a significant dependency (see `agents/rust.md`);
- you add a component (crate, service) or change a boundary in
  `docs/architecture.md`.

Don't write an ADR for refactors, bug fixes that restore specified behavior,
or wording.

## How

1. Next number: `ls docs/decisions` and take the highest number + 1, zero-padded
   to 4 digits.
2. File: `docs/decisions/NNNN-kebab-case-title.md`, using this template
   (short MADR):

```markdown
# NNNN. Title in sentence case

- Status: Proposed | Accepted | Superseded by NNNN
- Date: YYYY-MM-DD

## Context
What forces are at play (3–6 lines).

## Decision
What we do, stated plainly.

## Consequences
What gets easier, what gets harder, what to watch.
```

3. If you made the decision on the user's behalf, use `Proposed` and say so in
   your report. Use `Accepted` only for decisions the user stated.
4. Never rewrite an accepted ADR. To change one, write a new ADR and edit only
   the old one's `Status:` line to `Superseded by NNNN`.
5. Cite ADRs as `[NNNN]` in the spec and `ADR NNNN` in prose.

## Keep the spec in sync

- `docs/ledger-spec.md` describes behavior; the code implements it. Change both
  in the same jj change.
- Every line in a `jsonl` block of the spec must be a canonical v1 event. A
  unit test parses and re-serializes them. Generate examples by serializing a
  real `Event`, not by hand.
- When something is implemented, remove it from "Open questions" or mark it
  resolved, with an ADR if a choice was made.
- Keep the spec's DRAFT banner until the user says otherwise.

## Other docs

- `README.md`: update the repo map when you add top-level dirs or crates.
- `docs/architecture.md`: update the components table when something planned
  becomes real.
- `AGENTS.md`: routing table only, no details. Put details in `agents/*.md`.
