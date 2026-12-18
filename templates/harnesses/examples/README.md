# Example harness profiles

Not loaded: atelier reads only the files directly in `templates/harnesses/`.
Copy one to `.atelier/harnesses/` (project) or
`$XDG_CONFIG_HOME/atelier/harnesses/` (user), rename it to match its `name`,
and adjust the paths marked `CHANGE`. `atelier doctor` then shows, under
"This machine", whether its sandbox is usable here and why not.

| File                           | Host    | Worker runs in            |
|--------------------------------|---------|---------------------------|
| `claude-code-bwrap.toml`       | Linux   | bubblewrap on the host    |
| `claude-code-podman.toml`      | Linux   | a rootless podman container |
| `claude-code-wsl.toml`         | Windows | a WSL distro              |
| `claude-code-podman-macos.toml`| macOS   | podman machine            |

`{workspace}` in `argv`, `sandbox.wrap` and `env` is the workspace as the
worker sees it; in `cwd` and `stdin` it is the path on this machine
(docs/harness-spec.md, "Sandbox").
