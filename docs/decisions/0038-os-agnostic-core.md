# 0038. OS-agnostic core, OS differences in small adapters

- Status: Accepted
- Date: 2026-12-18
- Amends: 0036 (`--detach` and `cancel` are no longer unix-only)

## Context
atelier is developed on Windows and used on Linux and macOS. The jobs work
(ADR 0036) let `--detach` and `cancel` refuse on Windows and used `taskkill`
for timeouts. Other code assumed unix behaviour silently: `O_APPEND`
atomicity, renames over open files, bare program names (`npm` is `npm.cmd`
on Windows), backslash paths stored in JSON, CRLF from git's `autocrlf`.

## Decision
Windows, Linux and macOS are all first-class. The core is OS-agnostic; OS
differences live in a few small adapter modules sharing one interface. Every
feature works on every OS or fails with a clear message saying why and what
would make it work; nothing silently degrades.

- **Processes.** Spawning stays in `exec`; OS-specific process handling is in
  the `proctree` crate (moved out of atelier's `proc` module so `gates` can
  share it, ADR 0039). Unix: new session or process group, SIGTERM then
  SIGKILL to the group. Windows: a Job Object assigned at spawn (the child
  starts suspended), `CTRL_BREAK_EVENT` to the group, `TerminateJobObject`.
  Detached jobs get `CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP` (not
  `DETACHED_PROCESS`, which has no console and so can't receive Ctrl-Break);
  `cancel` sends the break through a hidden helper, `atelier __ctrl-break`,
  that joins the job's console and ignores the break itself. After the grace
  period, cancel always falls back to `TerminateJobObject`.
- **`unsafe` lives in one crate.** The Windows calls are in `crates/winproc`,
  a tiny crate with a safe interface and no decisions in it; it is empty on
  other targets. Every unsafe block has a `SAFETY:` comment, enforced by
  `unsafe_op_in_unsafe_fn` and `clippy::undocumented_unsafe_blocks`. The rest
  of the workspace stays `unsafe_code = "forbid"`.
- **Liveness** is the job's lock file, released by the OS when the process
  dies; a reused pid can't fake it. The lock handle is never inherited by
  children.
- **Programs** are resolved with the `which` crate (honours `PATHEXT`) before
  spawning; a missing one is a typed error naming it and who needed it.
- **Shared files.** Appends happen under a lock file (`std::fs::File::lock`,
  stable since Rust 1.89), never relying on `O_APPEND`. Rewrites are a
  temporary file plus a rename, retried with a short bounded backoff on
  Windows. Readers read and close at once, retry once, and ignore a final
  line without `\n`. Helpers: `ledger::files`.
- **Paths** are `Path`/`PathBuf`; paths stored in JSON or TOML use forward
  slashes and are repo-relative when possible; generated names stay short.
- **Line endings.** `atelier init` writes `* text=auto eol=lf` to
  `.gitattributes` and, on Windows, `core.longpaths=true`; templates and
  generated files are LF.
- **Workers elsewhere.** A harness profile may set `sandbox.workspace_root`
  (where workspaces go, as the worker sees it) and, when that isn't a path
  on this machine, `sandbox.host_root` (e.g. `\\wsl$\<distro>\…`). Both
  are validated when the profile is loaded; `host_root`'s reachability when
  a job starts and in `atelier doctor`. Example profiles for bwrap, podman
  and a WSL worker are shipped commented, not loaded.
- **Saying what works.** `atelier doctor` has a "This machine" section: OS,
  detach, cancel, process trees, sandbox per profile, long paths, `which`
  for every tool. A capability that is unavailable makes the command that
  needs it fail with `unsupported` and the reason.
- **CI** runs fmt, clippy and the tests on `windows-latest` and
  `ubuntu-latest` (macOS non-blocking), with jj and git-bug installed so the
  end-to-end tests run instead of skipping.

## Consequences
- Two new dependencies: `which` (all crates that spawn) and `windows-sys`
  (`cfg(windows)`, only in `winproc`).
- `unsafe` exists in the workspace, confined to `winproc` and exercised by
  the Windows CI tests.
- Tests are platform-specific only when the feature is.
