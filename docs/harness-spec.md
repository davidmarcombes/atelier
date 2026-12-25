# Harness profiles: specification — DRAFT

A **harness profile** says how to run one agent CLI headless: the command,
its environment, its time limit, its sandbox, and how to read what it cost.
Profiles are data, like stack profiles [0030]; no agent CLI is named in
atelier's code outside profiles and usage parsers [0036]. `atelier run` uses
them (`atelier-spec.md`, "Jobs"). Findings behind the defaults:
`jobs-spike.md`.

## Where profiles come from

One TOML file per profile, `<name>.toml`, loaded in this order; a later file
replaces an earlier one of the same name:

1. built-ins, `templates/harnesses/` (embedded in the binary);
2. the project's `.atelier/harnesses/` (committed);
3. the user's `$XDG_CONFIG_HOME/atelier/harnesses/` (else
   `~/.config/atelier/harnesses/`).

The user's own files win, so a cloned repository can't override a profile
someone already trusts. `atelier jobs` and `job.json` show which source a
job's profile came from.

## Format

```toml
name = "claude-code-default"   # = the file name; [a-z0-9][a-z0-9._-]*
agent = "claude-code"          # first part of the `harness` key; same charset
version_cmd = ["claude", "--version"]
argv = ["claude", "-p", "--model", "{model}", "--output-format", "json",
        "--permission-mode", "acceptEdits", "--no-session-persistence"]
stdin = "{prompt_file}"        # optional: file fed to stdin (default /dev/null)
cwd = "{workspace}"            # optional; this is the default
env = { }                      # extra variables; never put secrets here
env_remove = ["CLAUDE*", "ANTHROPIC*"]   # optional; trailing * = prefix
env_keep = ["CLAUDE_CONFIG_DIR"]         # optional: exceptions to env_remove
private_path_args = ["Read(/{posix_path}/**)"]  # optional: per private path, at {private_paths}
timeout_s = 3600               # > 0
default_model = "sonnet"       # used without --model
usage = "claude-code-json"     # a parser id below, or "none"
sandbox = { wrap = [] }        # argv prefix, e.g. ["bwrap", …, "--"]; required
```

- Unknown keys are errors. `version_cmd` and `argv` must name a program.
- The agent's environment is atelier's, minus every inherited variable an
  `env_remove` pattern matches and no `env_keep` pattern does, plus the
  job variables when the worker isn't sandboxed (`atelier-spec.md` §8,
  "Job environment"), plus `env`, which wins. The built-in Claude Code
  profile removes `CLAUDE*`, `ANTHROPIC*` and `MCP_CONNECTION_NONBLOCKING`
  and keeps `CLAUDE_CONFIG_DIR` and `CLAUDE_CODE_GIT_BASH_PATH`, so a job
  started from inside a Claude Code session doesn't join it [0044]. Who
  configures Claude Code through `ANTHROPIC_*` variables (an API key,
  Bedrock, Vertex, a proxy) copies the profile and lists them in
  `env_keep`.
- `sandbox` is required, so "not sandboxed" is always a written choice. An
  empty `wrap` makes `run` print `worker is NOT sandboxed` on stderr
  (`warning<TAB>unsandboxed<TAB>…` in compact) the first time the profile
  runs in a project, and every job record it as an event; `status`
  repeats it while such a job runs, and `doctor` reports it [0044].
- `argv[0]` (and `version_cmd[0]`) may be overridden with
  `ATELIER_<NAME>` like every tool atelier runs.

## Sandbox

`sandbox.wrap` is data: an argv prefix (`bwrap …`, `podman run …`,
`wsl.exe -d <distro> --cd {workspace} --`). Two optional keys let the
worker keep its workspace on its own filesystem [0038]:

```toml
[sandbox]
wrap = ["wsl.exe", "-d", "Ubuntu", "--cd", "{workspace}", "--"]
workspace_root = "/home/me/atelier-ws/{repo}"          # as the worker sees it
host_root = '\\wsl$\Ubuntu\home\me\atelier-ws\{repo}'  # as this machine does
```

- `workspace_root`: the directory job workspaces go in (`<root>/<job id>`);
  it replaces `[jobs] workspaces`. Without it, workspaces go where
  `[jobs] workspaces` says (default `../<repo>-ws/<job id>`) and the worker
  sees the same path as atelier. Relative paths are from the repository
  root.
- `host_root`: how this machine reaches `workspace_root`. Required when
  `workspace_root` is not a path here: rooted but not absolute on Windows
  (`/home/me/…`), a drive path on unix, or starting with `~`. Must be
  absolute here.
- Both take no placeholder but `{repo}` (the repository's directory name).
- Checked when the profile is loaded: a `host_root` without
  `workspace_root`, a missing or relative `host_root`, or a placeholder
  fails with `invalid-harness`. A profile written for another OS fails
  here, on purpose.
- Checked when a job starts, and by `atelier doctor` (`sandbox <name>`):
  `host_root`'s part before `{repo}` must be an existing directory (the WSL
  distro is installed, the volume mounted). If not, `atelier run` fails
  with `invalid-harness` before creating anything.
- `{workspace}` is the worker's path in `argv`, `sandbox.wrap` and `env`,
  and this machine's path in `cwd` and `stdin`, which atelier uses itself.
  `{prompt_file}` is always this machine's path: give it on `stdin`.
  The job records this machine's path; jj and the gates use it.

Example profiles, commented and not loaded, are in
`templates/harnesses/examples/`: Linux bubblewrap, Linux podman, a Windows
host with a WSL worker, macOS podman. Copy one to `.atelier/harnesses/` or
the user directory and adjust the paths marked `CHANGE`.

## Permissions

A worker that can only edit files can't build or test what it wrote. The
built-in Claude Code profiles let it run a fixed set of commands [0041]:

- **Allowed**: the project's `.claude/settings.json` (`permissions.allow`),
  which every built-in stack writes (`atelier-spec.md` §2). The profile
  passes it as `--settings {workspace}/.claude/settings.json`: Claude Code
  ignores a project's own permissions in a directory nobody has trusted
  interactively, and a job workspace is always new (`jobs-spike.md` §6).
  It still prints `Ignoring N permissions.allow entries …` to `out.log`;
  that line is expected. Without the file, the agent fails at start
  (`Settings file not found`).
- **Refused**: `--disallowedTools` in the profile lists what atelier does
  itself (`ledger`, `issues`, `atelier`, `gates run`, git-bug, `git push`,
  `git commit`, `jj git`, `jj bookmark`, `jj workspace`), and the whole
  `PowerShell` tool, so the worker uses `Bash` on Windows too: Claude Code's
  `PowerShell(…)` rules only match a command exactly (`jobs-spike.md` §6).
  A deny wins over every allow, the user's own settings included. The list
  is variadic, so an option must follow it in `argv`.
- Anything else is refused: headless Claude Code has nobody to ask. Claude
  Code also refuses edits to `.claude/settings.json` itself, even with
  `acceptEdits`.

The workspace starts at the base (or, for a revision, the revised
candidate), so the list is the one a human last approved: `.claude/**` is
`always_human` in every built-in review policy.

This steers the agent; it isolates nothing. `cargo test` runs code the
agent wrote, as you. Isolation is `sandbox.wrap`.

## Private paths

A project's `private_paths` (`atelier-spec.md` §4, project.toml) are
denied to the agent in the agent's own terms, so the format stays in the
profile [0046]:

- `private_path_args`: arguments to pass for one private path, with
  `{path}` (absolute, `/`-separated: `C:/Users/me/tree`) and `{posix_path}`
  (`/c/Users/me/tree` on Windows, the same as `{path}` elsewhere), without
  a trailing separator. No other placeholder.
- An `argv` or `sandbox.wrap` element that is exactly `{private_paths}`
  becomes `private_path_args` once per private path, in order, and nothing
  without private paths. Anywhere else `{private_paths}` is an unknown
  placeholder. The two go together: one without the other fails with
  `invalid-harness` when the profile is loaded.
- A profile without them can't run on a project that has private paths:
  `atelier run` fails with `invalid-harness`, and `doctor` reports it.

The built-in Claude Code profiles put `{private_paths}` in their
`--disallowedTools` list, with

```toml
private_path_args = ["Read(/{posix_path})", "Read(/{posix_path}/**)",
                     "Edit(/{posix_path})", "Edit(/{posix_path}/**)"]
```

Claude Code reads a rule path starting with `//` as absolute and matches
Windows paths in POSIX form, so `C:\Users\me\tree` becomes
`Read(//c/Users/me/tree/**)`. `Read` rules also cover Grep and Glob, `Edit`
rules every file-writing tool. A refused call shows up in the result's
`permission_denials` in `out.log`. Like every rule list, this steers; it
doesn't isolate (see "Permissions").

## The reviewer pass

The reviewer pass (`review-spec.md` §3.1) runs a profile the same way as
the worker: `sandbox.wrap` + `argv`, its `env`, `env_remove`, `timeout_s`
and `usage` parser, in the job's workspace, with `{prompt_file}` its own
prompt and `{job_id}` the job's id. Its final message must hold the
verdict block, so the profile's usage parser should return the final
message (`claude-code-json` does); with `none`, atelier searches the
whole output.

## Placeholders

`{prompt_file}` (absolute path of the job's `prompt.md`), `{workspace}`
(absolute workspace path; see "Sandbox" for which side's), `{model}`,
`{job_id}`. Allowed in `argv`,
`sandbox.wrap`, `stdin`, `cwd` and `env` values; not in `version_cmd`.
`{{` and `}}` are literal braces; any other `{…}` is an error when the
profile is loaded.

Substitution is per argument: a value with spaces or quotes stays one
argument, and nothing goes through a shell. The command run is
`sandbox.wrap` followed by `argv`.

The prompt goes on stdin, not as `@{prompt_file}`: the prompt file lives in
`.git/atelier/runtime/`, outside the workspace, and Claude Code refuses to
read it from there (`jobs-spike.md` §3).

## The `harness` key

`atelier run` records the ledger meta key `harness` as
`<agent>@<version>/<name>` (`ledger-spec.md` §3), e.g.
`claude-code@2.1.285/claude-code-default`. `<version>` is clean: atelier
runs `version_cmd` in the repository root and takes the first run of digits
and dots that contains a dot, from stdout, else stderr (`2.1.285 (Claude
Code)` → `2.1.285`; the same rule as `doctor`'s tool versions). If
`version_cmd` fails or prints no version, the job fails in `prepare`.

Changing what a profile does means a new `name`, so two configurations never
share a key in `ledger stats`.

## Usage parsers

A parser reads the agent's output (`out.log`, stdout and stderr together)
and returns the well-known keys it can find: `tokens_in`, `tokens_cached`,
`tokens_out`, `turns`, `cost_usd`, and the `model` actually used. It may
also return the agent's final message and the tool calls its permissions
refused; those aren't ledger keys, the job keeps them in `result.json`
(`final_message`, `permission_denials`) for `review show` [0050]. A value
the output doesn't give, or gives unreliably, stays missing; it is never
recorded as zero. Parsers live in `crates/atelier/src/usage.rs`, one
function per id, tested against captured output in
`crates/atelier/tests/fixtures/usage/<id>/`.

| Id | Reads |
|----|-------|
| `none` | nothing |
| `claude-code-json` | the last line that is a JSON object with `"type": "result"` (Claude Code `--output-format json`) |

`claude-code-json`:

| Key | From |
|-----|------|
| `tokens_in` | `usage.input_tokens + usage.cache_creation_input_tokens` (cache writes are input) |
| `tokens_cached` | `usage.cache_read_input_tokens` |
| `tokens_out` | `usage.output_tokens` (includes thinking) |
| `turns` | `num_turns` |
| `cost_usd` | `total_cost_usd`, recorded with at most 6 decimals |
| `model` | the only key of `modelUsage` |
| final message | `result`, when it is a non-empty string |
| permission denials | `permission_denials`: per entry `tool_name`, and `tool_input.command` (first line), else `tool_input.file_path`, else `tool_input` as JSON; cut to 200 characters |

When `is_error` is true and every token count is 0 (budget exhausted,
unknown model), the token counts are left out; cost and turns are kept.
