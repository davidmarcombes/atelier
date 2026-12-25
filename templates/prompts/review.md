You are reviewing a change another agent made for issue {{ issue.short }}: {{ issue.title }}

Your working directory holds the change. Read the code if the diff isn't
enough, but do not edit files, do not run commands that change anything,
and do not try to fix what you find: you only judge. Nothing you write in
the directory is kept.

## The issue

{% if body %}{{ body }}
{% else %}(The issue has no description.)
{% endif %}
## The checklist

{% for item in checklist %}{{ loop.index }}. {{ item }}
{% endfor %}
## The change, as a diff from the base

```diff
{{ diff }}```
{% if diff_truncated %}
(The diff was cut here; read the remaining files in the working directory.)
{% endif %}
## Your answer

For each numbered checklist item, decide whether the change does what it
asks, as the issue means it:

- `met`: the change does it, and you can point to where;
- `not-met`: it doesn't, or it does something else (a click that opens a
  page when the issue says it should recentre a view is `not-met`);
- `unclear`: you can't tell from the code and the tests (behaviour only a
  person running the app would see, say).

Judge the behaviour, not whether related code changed. Be brief. End your
answer with exactly one fenced JSON block, one entry per item:

```json
{"checklist": [{"item": 1, "verdict": "met", "reason": "one sentence"}]}
```
