# Gates: what must pass before a task is "done"

The gates are listed in `.atelier/gates.toml` (policy `{{ gates_policy }}`).
Run each gate's `argv` from the repository root, through `mise exec --`, in
order:

{% for gate in gates -%}
- **{{ gate.name }}**: `{{ gate.argv | join(" ") }}`{% if gate.if_exists %} (only if `{{ gate.if_exists }}` exists){% endif %}{% if not gate.required_for_promote %} (advisory){% endif %}
{% endfor %}
A gate passes when it exits with 0{% if any_ok_codes %} or with one of its
`ok_exit_codes`{% endif %}. Stop at the first failure and fix it.

## Reporting

For each gate, say **pass** or **fail**. For a failure, paste the first error
and its location, verbatim. Never say "done" with a failing gate, and never
weaken a gate (deleting tests, adding ignores) to make it pass.

## Also check

- `jj st` shows only the files you meant to change.
- If you produced a candidate, record it and attest each gate
  (`agents/ledger.md`).
