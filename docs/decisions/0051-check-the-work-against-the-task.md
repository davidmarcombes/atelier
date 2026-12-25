# 0051. Check the work against the task: a reviewer pass, in-file tests

- Status: Proposed
- Date: 2026-12-25

## Context
Gates and review check the build, not the task. On rameau a fan-chart
click opened the person page when the issue said "recentre the wheel", and
a Markdown change sliced a string inside `é` and panicked; both passed
gates and human review (docs/trial-rameau.md items 23, 24). `tests-touched`
only looked at test paths, so a job that changed four assertions in a
`#[cfg(test)]` module passed it (item 22).

## Decision
- **Reviewer pass**, opt-in per project in `.atelier/review.toml`
  (`[reviewer] enabled`, optional `harness` and `model`; default off for
  cost). After a job's gates pass, a second agent run, through a harness
  profile, gets the issue, its checklist and the diff, and answers met /
  not-met / unclear per item in a fenced JSON block. atelier stores the
  answer with the job (`reviewer.json`, `result.json`), shows it in
  `review show`, and the rule requires a human on any `not-met` or
  `unclear`, or when there is no usable answer (`reviewer:` reasons). The
  reviewer works on a scratch change that is abandoned, so it can't alter
  the candidate.
- **`tests-touched` with `inline = "rust"`**: in `*.rs` files outside the
  test paths, a line removed or changed inside a `#[cfg(test)]` item or a
  `#[test]` / `…::test` function fails the gate like a modified test file;
  test items that gain lines count as added tests. A small lexer finds the
  regions (comments, strings and char literals skipped). The rust stack
  turns it on.
- **Stack guidance**: the rust stack's agent instructions say that code
  slicing `&str` by byte index needs a test with non-ASCII input, and that
  existing in-file tests are fixed points.

`unclear` blocking the rule, and "no answer" counting as `none`, were
chosen by the agent as the conservative reading; the todo list only asked
for `not-met`. Proposed by the agent from docs/todo.md item 1.

## Consequences
- With the reviewer on, every gated candidate costs a second run, and the
  rule lands less: UI behaviour is usually `unclear`. Shadow mode shows how
  often.
- The verdict lives in runtime files: after `jobs clean` the rule sees no
  answer (`reviewer:none`) for old candidates.
- A reviewer is an agent too: it can miss things or be fooled by the code
  it reads. It only adds reasons for a human; it never lands anything.
- Stricter `tests-touched` fails jobs that legitimately update an in-file
  assertion; a human then reworks or relaxes the policy.
