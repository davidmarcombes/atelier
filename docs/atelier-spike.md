# atelier CLI spike (2026-12-18)

What `atelier init`, `doctor` and `sync` can rely on, checked on Windows 10
in temporary directories. Tool versions: cargo 1.100.1, uv 0.12.17,
npm 10.9.2 (node 22.14.0), jj 0.48.0, git 2.56.1.windows.2, git-bug 0.12.0,
and `ledger` and `issues` built from this repository.

mise 2026.12.11, gitleaks 8.30.1, difftastic 0.72.0, ripgrep 16.0.0,
fd 10.5.2 and ast-grep 0.51.4 were downloaded from their GitHub releases
(checksums match the release digests) and run only for their versions.
mise's behaviour is in §3, gitleaks in §7.

## 1. Stack init without VCS

| Tool | Command | Creates | Repo / `.gitignore`? |
|------|---------|---------|----------------------|
| cargo | `cargo init --vcs none` | `Cargo.toml`, `src/main.rs` | neither |
| uv | `uv init --vcs none` | `pyproject.toml`, `.python-version`, `README.md`, `src/<name>/__init__.py` | neither |
| npm | `npm init -y` | `package.json` only | npm never creates a repo or `.gitignore` |

- `--vcs` values: cargo `git, hg, pijul, fossil, none`; uv `git, none`.
  npm has no VCS option and needs none.
- Defaults without the flag, in an empty directory: cargo and uv both create
  `.git` and `.gitignore`. Inside an existing git repository, neither creates
  `.git` or `.gitignore`. So `--vcs none` is what makes the result the same in
  every case.
- `cargo init --vcs none` in a directory with other files works and leaves
  them alone.
- Re-running: cargo fails (`cannot be run on existing Cargo packages`), uv
  fails (`Project is already initialized`), npm succeeds and changes nothing.
  So atelier must not re-run the stack init. It runs only in new mode, and
  only once.
- `npm init -y` writes `"test": "echo \"Error: no test specified\" && exit 1"`,
  so a `npm test` gate fails on a fresh project.
- `cargo init --vcs none` writes no `.gitignore`, so the rust profile must
  add `/target`.
- Help output, for the doctor's flag check: `cargo init --help` and
  `uv init --help` list `--vcs <VCS>`; `npm init --help` lists `[-y|--yes]`.
  Matching each flag as a whole token, bounded by characters other than
  `[A-Za-z0-9-]`, works for all three.

## 2. `jj git init --colocate` (jj 0.48.0)

| Start state | Result |
|-------------|--------|
| empty directory | exit 0; creates `.git` and `.jj` |
| directory with files | exit 0; files untouched (they're snapshotted into `@`) |
| existing git repository with history | exit 0; "Done importing changes from the underlying Git repo"; history and bookmarks (`master`) kept |
| already colocated | **exit 1**: `Error: The target repo already exists` |
| non-colocated jj repository (`--no-colocate`) | **exit 1**, same error |

- In jj 0.48, colocation is the default; `--colocate` only overrides a
  `git.colocate = false` config.
- `jj git colocation status` says whether the workspace is colocated, in
  prose. Exit 0 in a jj repo; exit 1 with "There is no jj repo" otherwise,
  plus a hint to run `jj git init` when it's a plain git repo.
- `jj git colocation enable` converts a non-colocated workspace (exit 0,
  creates `.git`).
- jj writes `.jj/.gitignore` containing `/*`, so `git status` stays clean.
  Nothing needs to go into `.gitignore` for jj.
- So atelier checks the state first: no `.jj` → `jj git init --colocate`;
  `.jj` without `.git` → `jj git colocation enable`; both → skip. It decides
  from the files (`.jj/`, `.git`), as `ledger::store` already does, and
  never parses jj's prose.

## 3. mise (2026.12.11)

Run with `MISE_DATA_DIR`, `MISE_CONFIG_DIR`, `MISE_CACHE_DIR` and
`MISE_STATE_DIR` pointing at scratch directories, and stdin closed. Nothing
prompted.

- **Trust.**
  - `mise trust` exits 0. Run again, it warns `No untrusted config or
    environment files found` and still exits 0, so it is idempotent.
  - `mise trust --show` prints `<dir>: trusted` or `<dir>: untrusted`.
  - A `mise.toml` with only `[tools]` works even when untrusted
    (`paranoid = false` is the default), so trust matters only for configs
    with env, tasks or hooks. atelier still runs `mise trust`, because the
    request asks for it and it costs nothing. `doctor` checks
    `trust --show`.
- **Installed or not.** `mise ls --current --json` gives, per tool, `version`,
  `requested_version`, `installed` (bool), `active` and `source.path`. Use
  that. `mise ls --missing` exits 0 whether or not anything is missing, so it
  can't serve as a check.
- **`mise install`** installs everything pinned: exit 0; progress output only
  on a terminal.
- **`mise exec -- <argv>`** runs with the pinned versions
  (`mise exec -- uv --version` → `uv 0.12.17`). A pinned tool that isn't
  installed **is installed on the fly**. Untrusted `[tools]`-only configs
  work.
- **`mise use` can't be used for merging.**
  - It replaces an existing pin silently: `mise use --dry-run uv@0.11.0` on a
    `uv = "0.12.17"` pin reports `would update … (add: uv@0.11.0)`.
  - It installs as a side effect.
  - It keeps comments and sorts the `[tools]` table.

  So atelier edits `mise.toml` itself: add the missing pins, never change an
  existing one, and report differing pins as conflicts. Then it runs
  `mise install`.
- **Backends:** `rust` → `core:rust` (installs through rustup into the user's
  own rustup and cargo homes, so it is **not run here**); `python` →
  `core:python`; `node` → `core:node`; `uv`, `ruff` and `gitleaks` → aqua or
  GitHub release binaries, each 13–18 MB.
- **Rust pinning, open.** A `rust` pin in `mise.toml` needs rustup and makes
  mise call it. rustup's own pin file, `rust-toolchain.toml`, is what cargo
  and rust-analyzer read without mise. Options: pin in both, or pin in
  `rust-toolchain.toml` and list rust in `mise.toml` as `rust = "system"`.
  **Settled: `rust-toolchain.toml` only.** The first real `init` showed that
  `rust = "system"` breaks `mise exec`: the `core:rust` backend passes
  `system` to rustup as a toolchain name ("invalid toolchain name"). With no
  rust entry, `mise exec -- cargo` runs rustup's cargo from `PATH`, which
  honours `rust-toolchain.toml`.

## 4. ledger and issues, as built in this repository

- `ledger init --machine <MACHINE> [--remote origin] [--offline]`.
  `--machine` is **required**. The ledger never chooses an id and never
  prompts. A second `init` fails with `AlreadyInitialized`. It fetches the
  remote's ledger first, when the remote exists, to refuse an id already in
  use.
  - Read-only check without creating anything: `ledger::query::setup`
    (library).
  - The ledger configures **no fetch refspec**: `ledger sync` passes explicit
    refspecs on each call (ADR 0016). The doctor check "fetch refspec
    present" from the request has nothing to check.
- `issues init [-C PATH] [--json]` only checks: git-bug installed at a
  tested version, the repository is SHA-1, an identity exists. It creates
  nothing. Library: `issues::api::Issues::check`.
- git-bug identity: `git-bug user new --non-interactive -n <name> -e <email>`
  (also `-a` for an avatar URL); `git-bug user adopt <id>` adopts an existing
  identity.
- git-bug repositories must be SHA-1. `jj git init` creates SHA-1 by default.

## 5. Sync against a bare repository on disk

Remote: `git init --bare remote.git`, added with `jj git remote add origin <path>`.

| Step | Result |
|------|--------|
| `jj git fetch --remote origin` | exit 0, "Nothing changed." on an empty remote |
| `git-bug pull origin` on an **empty** remote | **exit 1**: `remote repository is empty` |
| `git-bug pull origin`, remote has refs but no bugs | exit 0 |
| `ledger sync` | exit 0; pushes `refs/ledger/main` |
| `git-bug push origin`, nothing to push | exit 0 (`already up-to-date`) |
| `jj git push --remote origin`, `main` not tracked | **exit 0**, but pushes nothing: `Warning: Refusing to create new remote bookmark main@origin` |
| after `jj bookmark track main --remote origin` | pushes `main` |

- With `git-bug.git-transport=git` (git-bug's hint for remotes go-git can't
  reach), the failures swap: pull on an empty remote succeeds, and push with
  nothing to push fails (`No refs in common and none specified`).
- So `sync` checks `git ls-remote <remote>` first: an empty remote means
  "nothing to pull" for git-bug. No git-bug error text is parsed.
- A first `jj git push` silently pushes nothing until the bookmark is
  tracked. `sync` must say so (warning plus the exact `jj bookmark track`
  command) rather than report success.
- `jj git fetch` doesn't fetch `refs/bugs/*` or `refs/ledger/*`. Those come
  from steps 2 and 3, in that order (see `docs/issues-spike.md` on jj
  deleting git-bug's remote tracking refs).

## 6. Version output (for `templates/tools.toml`)

| Tool | Command | Output (first line) |
|------|---------|---------------------|
| jj | `jj --version` | `jj 0.48.0-7c41378fabc3603d72c4b77fc3ab77cc0aab1412` |
| git | `git --version` | `git version 2.56.1.windows.2` |
| git-bug | `git-bug version` (`--version` is an error) | `git-bug v0.12.0 4ea4534b3a2e go1.27.3 windows amd64` |
| ledger | `ledger --version` | `ledger 0.1.0` |
| issues | `issues --version` | `issues 0.1.0` |
| mise | `mise --version` | `2026.12.11 windows-x64 (2026-12-17)` |
| gitleaks | `gitleaks version` | `8.30.1` |
| difftastic | `difft --version` | `Difftastic 0.72.0` |
| ripgrep | `rg --version` | `ripgrep 16.0.0 (rev 669cb4c755)` |
| fd | `fd --version` | `fd 10.5.2` |
| ast-grep | `ast-grep --version` | `ast-grep 0.51.4` |

Rule that fits all eleven outputs: the version is the first run of digits
and dots containing at least one dot (`0.48.0`, `2.56.1`, `0.12.0`). A
leading `v` and anything after the number are ignored.

## 7. gitleaks (8.30.1)

- Subcommands: `dir` (files), `git` (history, via git log), `stdin`.
  `detect`/`protect` are gone.
- `gitleaks dir <path> --redact --no-banner`: exit 0 when clean, **1 when
  leaks are found, and also 1 on errors** (for example a missing path).
  With `--exit-code 3`, leaks give 3 and errors still give 1, so the gate
  should use `--exit-code 3` to tell them apart.
- `dir` mode **does not honour `.gitignore`**. A secret under an ignored
  `target/` is reported. A project `.gitleaks.toml` with
  `[extend] useDefault = true` and `[[allowlists]] paths = ['''(^|/)target/''']`
  fixes that. It's loaded from the scanned directory, and secrets elsewhere
  are still caught.
- `git` mode needs a `.git`. jj workspaces other than the default one have
  none, so it can't scan a candidate there.
- Proposed default gate: run from the project root,
  `gitleaks dir . --redact --no-banner --exit-code 3`. atelier writes a
  `.gitleaks.toml` that allowlists the profile's ignored build and dependency
  directories.
