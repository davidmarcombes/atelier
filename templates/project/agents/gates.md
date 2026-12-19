# Gates: what must pass before a task is "done"

The gates are defined in `.atelier/gates.toml` (format: atelier's
`docs/gates-spec.md`). The `default` policy runs, in order:

{% for gate in gates -%}
- **{{ gate.name }}**: {% if gate.command %}`{{ gate.command }}`{% else %}built-in `{{ gate.builtin }}`{% endif %}{% if not gate.required %} (advisory){% endif %}
{% endfor %}
{%- if policies | length > 1 %}
Other policies: {% for p in policies if p != "default" %}`{{ p }}`{% if not loop.last %}, {% endif %}{% endfor %}.
{% endif %}
While you work, run the command gates yourself from the repository root
(`gates show` lists them exactly as they will run). The built-ins check your
change: **tests-touched** fails if you modify or delete existing test files
(adding tests is fine; ask a human to change a test), and **gates-config**
checks any change you make to the gates config.

The verdict comes from `gates run` on the recorded candidate, which attests
each result to the ledger (`atelier run` does this for you after an agent
job).

## The policy comes from the base commit

`gates run` reads `.atelier/gates.toml` and `.atelier/gates/` from the commit
your change started from, never from your change. Editing them can't change
how your own change is judged; it changes the policy for later work, once
promoted.

To propose a policy change:

1. Edit `.atelier/gates.toml` (scripts go in `.atelier/gates/` and are named
   in `argv`, e.g. `["uv", "run", ".atelier/gates/check.py"]`).
2. Run `gates check` and fix every problem it reports.
3. Say so in your report: a human reviews and promotes policy changes.

The same holds for `.atelier/review.toml`, which says when a change may land
without a human (`atelier review check` validates it; the `review-config`
gate runs it). Any change under `.atelier/` always waits for a human.

## Writing a gate

- `argv` is a plain command, never a shell string; run through no wrapper.
  It runs in the workspace with a clean environment (PATH, home, temp,
  locale, toolchain homes) plus the gate's `env`.
- `timeout_s` (default 600) kills the whole process tree; `required = false`
  makes a gate advisory.
- Exit 0 passes; anything else fails.

## Reporting

For each gate, say **pass** or **fail**. For a failure, paste the first error
and its location, verbatim. Never say "done" with a failing gate, and never
weaken a gate (deleting tests, adding ignores) to make it pass.

## Also check

- `jj st` shows only the files you meant to change.
