You are working on issue {{ issue.short }} ({{ issue.type or "untyped" }}{% if issue.prio is not none %}, priority {{ issue.prio }}{% endif %}): {{ issue.title }}

{% if body %}{{ body }}
{% else %}(The issue has no description.)
{% endif %}
{%- if comments %}
## Comments, oldest first
{% for c in comments %}
- {{ c.author }}: {{ c.message }}
{%- endfor %}
{% endif %}
{%- for section in relations %}{% if section.refs %}
## {{ section.name }}
{% for r in section.refs %}
- {{ r.short }} ({{ r.status }}): {{ r.title or "(missing)" }}
{%- endfor %}
{% endif %}{% endfor %}
## How to work

- Your working directory is a fresh workspace at commit {{ job.base[:12] }}. Edit
  files there to resolve the issue; run the project's tests if you can.
- Do not commit, describe or rebase, do not create or move bookmarks, and do
  not run `ledger` or `issues`. When you stop, atelier snapshots this
  directory, runs the gates and records the result.
- Stop when the issue is resolved, or when you are stuck; then say briefly
  what you did and what is left.
