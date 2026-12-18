# 0030. Stacks are data-driven profiles embedded in the binary

- Status: Accepted
- Date: 2026-12-18

## Context
Each stack needs an init command, detection files, tool pins, `.gitignore`
lines, default gates and agent instructions. Coding each stack in Rust would
make adding one a code change and would keep users from adjusting a stack
for their own machine.

## Decision
- A stack is a folder `templates/stacks/<name>/` with `profile.toml`,
  `mise.toml`, `gates.toml`, optional `agents/<name>.md` and `files/**`.
  Built-ins are embedded with `include_dir`, so the binary is self-contained.
- A user folder `$XDG_CONFIG_HOME/atelier/stacks/<name>/` (default
  `~/.config`, on every OS) replaces the built-in of the same name wholesale.
- Profiles are validated strictly: unknown keys and unknown files are
  errors, every tool must be pinned, `init` is an argv.
- Templates are rendered with `minijinja` (strict undefined). `mise.toml` is
  merged with `toml_edit`, which keeps the user's comments and order.
- Rust is pinned by `rust-toolchain.toml` (a profile file), not `mise.toml`:
  mise's rust backend calls rustup and can't defer to its pin file.

## Consequences
- Adding or tuning a stack is a folder of text files; `atelier doctor
  --profiles` checks them.
- Wholesale replacement is simple to reason about, but a user profile
  doesn't pick up later fixes to the built-in one.
- Adds `toml_edit`, `minijinja` and `include_dir` to the workspace (and uses
  the existing `sha2` for profile hashes).
