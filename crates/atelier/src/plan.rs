//! `atelier init` as an ordered list of steps (docs/atelier-spec.md, "init").
//!
//! [`prepare`] inspects the directory (read-only) and builds the plan;
//! `--dry-run` prints it. [`execute`] then carries out the steps that are
//! still to do, in order, and stops at the first failure. Each step checks
//! the current state first, so a second `init` reports "already done" and
//! changes nothing.
//!
//! The pure part, [`build`], turns an inspected [`State`] into steps and is
//! unit-tested without touching the disk.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::doctor::{self, Check, Level};
use crate::exec::{self, Runner};
use crate::profile::{Profile, Profiles};
use crate::project::{self, ProfileRef, ProjectToml};
use crate::templates::{self, Vars};
use crate::tools::Tool;
use crate::{Error, IoContext, Result, VERSION, merge};

/// What the user asked for.
#[derive(Debug, Clone, Default)]
pub struct Inputs {
    pub dir: PathBuf,
    pub stack: Option<String>,
    pub name: Option<String>,
    pub machine_id: Option<String>,
    /// Extra arguments for the stack's init command.
    pub extra: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    /// Empty or missing directory: the stack's init command runs.
    New,
    /// Existing files, never set up with atelier: everything but the stack init.
    Adopt,
    /// `.atelier/project.toml` exists: only what's missing is done.
    Reinit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    /// Will be done (the plan, or `--dry-run`).
    Todo,
    /// Done by this run.
    Applied,
    /// Nothing to do: already in place.
    AlreadyDone,
    Skipped,
    /// Not done, or done with a problem; see `detail`.
    Warning,
    Failed,
}

#[derive(Debug, Clone)]
pub enum Action {
    Write {
        path: String,
        content: String,
    },
    Run(Vec<String>),
    LedgerInit {
        machine: String,
    },
    /// Check git-bug and its identity; with `create`, make the identity
    /// (name, email) when the repository has none at all.
    IssuesCheck {
        create: Option<(String, String)>,
    },
    Log,
    Commit {
        message: String,
        /// `None`: everything in the working copy (new projects).
        paths: Option<Vec<String>>,
    },
    /// Point bookmark `name` at the setup change: create it in a new
    /// repository, move it forward when it is the change's parent.
    Bookmark {
        name: String,
    },
}

#[derive(Debug, Clone, Serialize)]
pub struct Step {
    pub id: String,
    pub status: Status,
    pub detail: String,
    /// The command this step runs, as a user would type it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(skip)]
    pub action: Option<Action>,
}

impl Step {
    fn new(id: impl Into<String>, status: Status, detail: impl Into<String>) -> Step {
        Step {
            id: id.into(),
            status,
            detail: detail.into(),
            command: None,
            action: None,
        }
    }

    fn todo(id: impl Into<String>, detail: impl Into<String>, action: Action) -> Step {
        let command = match &action {
            Action::Run(argv) => Some(exec::display(argv)),
            Action::LedgerInit { machine } => Some(format!("ledger init --machine {machine}")),
            Action::IssuesCheck { create: None } => Some("issues init".to_owned()),
            Action::IssuesCheck {
                create: Some((name, email)),
            } => Some(exec::display(&exec::argv(&[
                "git-bug",
                "user",
                "new",
                "--non-interactive",
                "-n",
                name,
                "-e",
                email,
            ]))),
            Action::Bookmark { name } => Some(exec::display(&exec::argv(&[
                "jj", "bookmark", "set", name, "-r", "@-",
            ]))),
            Action::Commit { message, paths } => {
                let mut argv = exec::argv(&["jj", "commit", "-m"]);
                argv.push(message.clone());
                argv.extend(paths.iter().flatten().cloned());
                Some(exec::display(&argv))
            }
            Action::Write { .. } | Action::Log => None,
        };
        Step {
            id: id.into(),
            status: Status::Todo,
            detail: detail.into(),
            command,
            action: Some(action),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Plan {
    pub dir: String,
    pub mode: Mode,
    pub stack: String,
    pub project: String,
    pub steps: Vec<Step>,
    pub warnings: Vec<String>,
    /// `<file>.atelier-new` files written next to files atelier won't overwrite.
    pub sidecars: Vec<String>,
    /// What to do next, as commands (filled in by [`next_steps`]).
    pub next: Vec<String>,
}

/// Ledger state as seen before the plan runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LedgerState {
    NotInitialized,
    Ready(String),
    Unreadable(String),
}

/// git-bug's state in an existing repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IssuesState {
    /// The current identity, as `name (short id)`.
    Ready(String),
    /// No current identity; `others`: the repository has identities (a
    /// clone), so one should be adopted rather than created.
    NoIdentity { others: bool },
    /// Anything else, as (message, fix).
    Problem(String, String),
}

/// jj's size limit for new files that `init` sets when none is: jj's own
/// default, 1MiB, leaves data files (a 6 MB gazetteer) untracked.
pub const MAX_NEW_FILE_SIZE: &str = "10MiB";

/// jj settings `init` sets in the repository's config when jj has none
/// (any config level counts). `None` means unset.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JjConfig {
    pub name: Option<String>,
    pub email: Option<String>,
    pub max_new_file_size: Option<String>,
}

/// Whether the base bookmark holds the setup (`.atelier/project.toml`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BaseState {
    Missing,
    WithoutSetup,
    WithSetup,
}

/// Everything [`build`] needs to know about the directory.
#[derive(Debug, Clone, Default)]
pub struct State {
    pub has_jj: bool,
    pub has_git: bool,
    /// Current content of the files the plan may write (absent = missing).
    pub files: BTreeMap<String, String>,
    pub mise_trusted: Option<bool>,
    /// Every pinned tool installed (`None`: unknown).
    pub mise_installed: Option<bool>,
    /// `core.longpaths` in the repository's config (`None`: no repository
    /// yet, or unset).
    pub longpaths: Option<bool>,
    /// `None`: no repository yet.
    pub ledger: Option<LedgerState>,
    /// `None`: not checked yet (no repository).
    pub issues: Option<IssuesState>,
    /// `None`: no jj repository yet.
    pub base: Option<BaseState>,
    /// jj's identity and snapshot limit, as jj sees them from the project
    /// (the user's settings when there is no jj repository yet).
    pub jj: JjConfig,
}

/// The fixed inputs of [`build`].
#[derive(Debug, Clone)]
pub struct Ctx<'a> {
    pub mode: Mode,
    pub profile: &'a Profile,
    pub project: String,
    /// Template outputs, as (path, content).
    pub outputs: Vec<(String, String)>,
    pub machine_id: Option<String>,
    pub extra: Vec<String>,
    pub today: String,
    /// Plan the Windows-only steps (`core.longpaths`).
    pub windows: bool,
    /// git's `user.name` and `user.email`, for a new git-bug identity.
    pub git_identity: Option<(String, String)>,
    /// The bookmark jobs start from (`[jobs] base`, default `main`).
    pub base: String,
}

fn sidecar(path: &str) -> String {
    format!("{path}.atelier-new")
}

/// Turn the inspected state into steps (pure).
#[allow(clippy::too_many_lines)] // one block per spec step, in spec order
pub fn build(state: &State, ctx: &Ctx<'_>) -> Result<(Vec<Step>, Vec<String>, Vec<String>)> {
    let profile = ctx.profile;
    let stack = &profile.meta.name;
    let mut steps = Vec::new();
    let mut warnings = Vec::new();
    let mut sidecars = Vec::new();
    let mut written: Vec<String> = Vec::new();

    // Write `content` to `path`, never overwriting a different file.
    let mut write =
        |id: &str, path: &str, content: &str, steps: &mut Vec<Step>, written: &mut Vec<String>| {
            match state.files.get(path) {
                None => {
                    written.push(path.to_owned());
                    steps.push(Step::todo(
                        id,
                        format!("write {path}"),
                        Action::Write {
                            path: path.to_owned(),
                            content: content.to_owned(),
                        },
                    ));
                }
                Some(c) if c == content => steps.push(Step::new(
                    id,
                    Status::AlreadyDone,
                    format!("{path} is up to date"),
                )),
                Some(_) if ctx.mode == Mode::Reinit => {
                    steps.push(Step::new(
                        id,
                        Status::AlreadyDone,
                        format!("{path} exists; left as it is"),
                    ));
                }
                Some(_) => {
                    let side = sidecar(path);
                    if state.files.get(&side).is_some_and(|c| c == content) {
                        steps.push(Step::new(
                            id,
                            Status::AlreadyDone,
                            format!("{path} exists; atelier's version is already in {side}"),
                        ));
                    } else {
                        sidecars.push(side.clone());
                        steps.push(Step::todo(
                            id,
                            format!(
                                "{path} exists and is different: write atelier's version to {side}"
                            ),
                            Action::Write {
                                path: side,
                                content: content.to_owned(),
                            },
                        ));
                    }
                }
            }
        };

    // 2. Pins: mise.toml, the profile's own files (e.g. rust-toolchain.toml),
    //    mise trust, mise install.
    let mise = merge::mise_toml(
        state.files.get("mise.toml").map(String::as_str),
        &profile.mise_toml,
    )?;
    for c in &mise.conflicts {
        warnings.push(format!(
            "mise.toml pins {} = \"{}\" but the {stack} profile wants \"{}\"; kept \"{}\"",
            c.tool, c.existing, c.profile, c.existing
        ));
    }
    let mise_changes = mise.content.is_some();
    match &mise.content {
        Some(content) => {
            written.push("mise.toml".into());
            let added: Vec<String> = mise.added.iter().map(|(t, v)| format!("{t} {v}")).collect();
            steps.push(Step::todo(
                "mise.toml",
                format!("pin {}", added.join(", ")),
                Action::Write {
                    path: "mise.toml".into(),
                    content: content.clone(),
                },
            ));
        }
        None => steps.push(Step::new(
            "mise.toml",
            Status::AlreadyDone,
            "every profile pin is present",
        )),
    }
    let early: Vec<String> = profile
        .files
        .iter()
        .map(|(p, _)| p.strip_suffix(".j2").unwrap_or(p).to_owned())
        .collect();
    for (path, content) in ctx.outputs.iter().filter(|(p, _)| early.contains(p)) {
        write(path, path, content, &mut steps, &mut written);
    }
    if mise_changes || state.mise_trusted != Some(true) {
        steps.push(Step::todo(
            "mise trust",
            "trust mise.toml",
            Action::Run(exec::argv(&["mise", "trust"])),
        ));
    } else {
        steps.push(Step::new(
            "mise trust",
            Status::AlreadyDone,
            "mise.toml is trusted",
        ));
    }
    if mise_changes || state.mise_installed != Some(true) {
        steps.push(Step::todo(
            "mise install",
            "install the pinned tools",
            Action::Run(exec::argv(&["mise", "install"])),
        ));
    } else {
        steps.push(Step::new(
            "mise install",
            Status::AlreadyDone,
            "every pinned tool is installed",
        ));
    }

    // 3. The stack's own init, new projects only.
    let runs_init = ctx.mode == Mode::New && !profile.meta.init.is_empty();
    if runs_init {
        let mut argv = exec::argv(&["mise", "exec", "--"]);
        argv.extend(profile.meta.init.iter().cloned());
        argv.extend(ctx.extra.iter().cloned());
        steps.push(Step::todo(
            "stack init",
            format!("{stack} scaffolding"),
            Action::Run(argv),
        ));
    } else {
        let why = match ctx.mode {
            Mode::New => "the profile has no init command",
            Mode::Adopt => "adopting an existing project: its files are kept",
            Mode::Reinit => "already initialised",
        };
        steps.push(Step::new("stack init", Status::Skipped, why));
    }
    if !ctx.extra.is_empty() && !runs_init {
        warnings.push(format!(
            "extra arguments ignored (the stack init doesn't run): {}",
            exec::display(&ctx.extra)
        ));
    }

    // 4. Version control.
    match (state.has_jj, state.has_git) {
        (false, _) => steps.push(Step::todo(
            "version control",
            if state.has_git {
                "colocate jj with the existing git repository"
            } else {
                "create a colocated jj/git repository"
            },
            Action::Run(exec::argv(&["jj", "git", "init", "--colocate"])),
        )),
        (true, false) => steps.push(Step::todo(
            "version control",
            "colocate the jj repository with git",
            Action::Run(exec::argv(&["jj", "git", "colocation", "enable"])),
        )),
        (true, true) => steps.push(Step::new(
            "version control",
            Status::AlreadyDone,
            "jj is colocated with git",
        )),
    }
    // Windows: paths over 260 characters (deep node_modules, job
    // workspaces) need git's long-path support (ADR 0038).
    if ctx.windows {
        if state.longpaths == Some(true) {
            steps.push(Step::new(
                "core.longpaths",
                Status::AlreadyDone,
                "git long paths are enabled",
            ));
        } else {
            steps.push(Step::todo(
                "core.longpaths",
                "enable long paths in this repository's git config (Windows)",
                Action::Run(exec::argv(&["git", "config", "core.longpaths", "true"])),
            ));
        }
    }

    // 4b. jj's identity, from git's, and its size limit for new files, in
    //     the repository's jj config, unless jj already has them.
    let git = ctx.git_identity.as_ref();
    for (key, have, from_git) in [
        ("user.name", &state.jj.name, git.map(|g| &g.0)),
        ("user.email", &state.jj.email, git.map(|g| &g.1)),
    ] {
        let id = format!("jj {key}");
        match (have, from_git) {
            (Some(v), _) => steps.push(Step::new(id, Status::AlreadyDone, format!("`{v}`"))),
            (None, Some(g)) => steps.push(Step::todo(
                id,
                format!("`{g}` (from git config), in this repository's jj config"),
                Action::Run(exec::argv(&["jj", "config", "set", "--repo", key, g])),
            )),
            (None, None) => {
                let msg = format!(
                    "jj has no {key} and git has none to copy, so commits have no author; \
                     fix: jj config set --user {key} <value>"
                );
                warnings.push(format!("{id}: {msg}"));
                steps.push(Step::new(id, Status::Warning, msg));
            }
        }
    }
    match &state.jj.max_new_file_size {
        Some(v) => steps.push(Step::new(
            "jj snapshot.max-new-file-size",
            Status::AlreadyDone,
            format!("`{v}`"),
        )),
        None => steps.push(Step::todo(
            "jj snapshot.max-new-file-size",
            format!(
                "`{MAX_NEW_FILE_SIZE}` in this repository's jj config (jj's default, 1MiB, \
                 leaves larger new files untracked)"
            ),
            Action::Run(exec::argv(&[
                "jj",
                "config",
                "set",
                "--repo",
                "snapshot.max-new-file-size",
                MAX_NEW_FILE_SIZE,
            ])),
        )),
    }

    // 5. .gitignore.
    let wanted: Vec<String> = templates::ATELIER_GITIGNORE
        .iter()
        .map(|s| (*s).to_owned())
        .chain(profile.meta.gitignore.iter().cloned())
        .collect();
    match merge::gitignore(state.files.get(".gitignore").map(String::as_str), &wanted) {
        Some(content) => {
            written.push(".gitignore".into());
            steps.push(Step::todo(
                ".gitignore",
                "append missing lines",
                Action::Write {
                    path: ".gitignore".into(),
                    content,
                },
            ));
        }
        None => steps.push(Step::new(
            ".gitignore",
            Status::AlreadyDone,
            "every line is present",
        )),
    }

    // 5b. .gitattributes: LF in the repository and in working copies.
    match merge::gitattributes(state.files.get(".gitattributes").map(String::as_str)) {
        Some(content) => {
            written.push(".gitattributes".into());
            steps.push(Step::todo(
                ".gitattributes",
                "append `* text=auto eol=lf`",
                Action::Write {
                    path: ".gitattributes".into(),
                    content,
                },
            ));
        }
        None => steps.push(Step::new(
            ".gitattributes",
            Status::AlreadyDone,
            "line endings are set",
        )),
    }

    // 6. Ledger.
    match (&state.ledger, &ctx.machine_id) {
        (Some(LedgerState::Ready(m)), _) => {
            steps.push(Step::new(
                "ledger",
                Status::AlreadyDone,
                format!("initialised as machine `{m}`"),
            ));
        }
        (Some(LedgerState::Unreadable(e)), _) => {
            warnings.push(format!("ledger: {e}"));
            steps.push(Step::new("ledger", Status::Warning, e.clone()));
        }
        (_, Some(m)) => steps.push(Step::todo(
            "ledger",
            format!("machine `{m}`"),
            Action::LedgerInit { machine: m.clone() },
        )),
        (_, None) => {
            let msg = "skipped: no machine id. Run `ledger init --machine <machine-id>`, or re-run \
                       `atelier init --machine-id <machine-id>` (or set ATELIER_MACHINE_ID)";
            warnings.push(format!("ledger {msg}"));
            steps.push(Step::new("ledger", Status::Warning, msg));
        }
    }

    // 7. Issues: git-bug and an identity, created from git's user.name
    //    and user.email when the repository has none.
    let problem = |msg: &str, fix: &str, steps: &mut Vec<Step>, warnings: &mut Vec<String>| {
        warnings.push(format!("issues: {msg}; fix: {fix}"));
        steps.push(Step::new(
            "issues",
            Status::Warning,
            format!("{msg}; fix: {fix}"),
        ));
    };
    match (&state.issues, &ctx.git_identity) {
        (Some(IssuesState::Ready(identity)), _) => steps.push(Step::new(
            "issues",
            Status::AlreadyDone,
            format!("git-bug identity: {identity}"),
        )),
        (Some(IssuesState::Problem(msg, fix)), _) => problem(msg, fix, &mut steps, &mut warnings),
        (Some(IssuesState::NoIdentity { others: true }), _) => problem(
            "no git-bug identity is set, and the repository has some",
            "adopt yours: git-bug user adopt <id> (`git-bug user` lists them)",
            &mut steps,
            &mut warnings,
        ),
        (Some(IssuesState::NoIdentity { others: false }) | None, Some((name, email))) => {
            steps.push(Step::todo(
                "issues",
                format!("git-bug identity `{name} <{email}>` (from git config) unless one is set"),
                Action::IssuesCheck {
                    create: Some((name.clone(), email.clone())),
                },
            ));
        }
        (Some(IssuesState::NoIdentity { others: false }), None) => problem(
            "no git-bug identity is set, and git has no user.name and user.email to make one",
            "git config --global user.name \"Your Name\"; git config --global user.email you@example.com; then atelier init again",
            &mut steps,
            &mut warnings,
        ),
        (None, None) => steps.push(Step::todo(
            "issues",
            "check git-bug and its identity",
            Action::IssuesCheck { create: None },
        )),
    }

    // 8. Agent instructions and other templates.
    for (path, content) in ctx.outputs.iter().filter(|(p, _)| !early.contains(p)) {
        write(path, path, content, &mut steps, &mut written);
    }

    // 9. .atelier/project.toml, then init.log and the change.
    if ctx.mode == Mode::Reinit {
        steps.push(Step::new(project::PROJECT, Status::AlreadyDone, "present"));
    } else {
        let p = ProjectToml {
            version: 1,
            stack: stack.clone(),
            atelier_version: VERSION.to_owned(),
            initialized: ctx.today.clone(),
            profile: ProfileRef {
                source: profile.source.label().to_owned(),
                hash: profile.hash.clone(),
            },
            private_paths: Vec::new(),
            jobs: None,
            install: None,
        };
        write(
            project::PROJECT,
            project::PROJECT,
            &p.to_toml(),
            &mut steps,
            &mut written,
        );
    }

    // 10. One jj change.
    if steps.iter().any(|s| s.status == Status::Todo) {
        steps.push(Step::todo(
            project::LOG,
            "append the commands of this run",
            Action::Log,
        ));
        written.push(project::LOG.into());
        let message = match ctx.mode {
            Mode::Reinit => format!("Update workshop setup (atelier {VERSION}, stack {stack})"),
            _ => format!("Initialise workshop (atelier {VERSION}, stack {stack})"),
        };
        let paths = (ctx.mode != Mode::New).then(|| {
            let mut p = written.clone();
            p.sort();
            p.dedup();
            p
        });
        steps.push(Step::todo(
            "jj change",
            "one change with this setup",
            Action::Commit { message, paths },
        ));
        // 11. The base bookmark, so jobs start from (and read their gate
        //     policy from) the setup.
        steps.push(Step::todo(
            "bookmark",
            format!("`{}` at the setup change", ctx.base),
            Action::Bookmark {
                name: ctx.base.clone(),
            },
        ));
    } else {
        steps.push(Step::new(
            "jj change",
            Status::AlreadyDone,
            "nothing changed",
        ));
        let b = &ctx.base;
        match state.base {
            Some(BaseState::WithSetup) => steps.push(Step::new(
                "bookmark",
                Status::AlreadyDone,
                format!("`{b}` has the setup"),
            )),
            Some(other) => {
                let msg = format!(
                    "`{b}` {}: jobs start from it; point it at the change with .atelier/: \
                     jj bookmark set {b} -r <change>",
                    if other == BaseState::Missing {
                        "doesn't exist"
                    } else {
                        "doesn't have the setup"
                    }
                );
                warnings.push(format!("bookmark: {msg}"));
                steps.push(Step::new("bookmark", Status::Warning, msg));
            }
            None => {}
        }
    }
    Ok((steps, warnings, sidecars))
}

/// [`inspect`] if `dir` exists, and jj's settings either way.
fn look(dir: &Path, exists: bool, paths: &[String], base: &str, runner: &Runner) -> State {
    let mut state = if exists {
        inspect(dir, paths, base, runner)
    } else {
        State::default()
    };
    // Outside a jj repository, ask from the temp directory: the current
    // one may be inside another repository, whose settings don't carry
    // over to the new one.
    let jj_dir = if state.has_jj {
        dir.to_path_buf()
    } else {
        std::env::temp_dir()
    };
    state.jj = jj_config(&jj_dir, runner);
    state
}

/// Read-only look at the directory and the tools' view of it.
fn inspect(dir: &Path, paths: &[String], base: &str, runner: &Runner) -> State {
    let mut state = State {
        has_jj: dir.join(".jj").is_dir(),
        has_git: dir.join(".git").exists(),
        ..State::default()
    };
    for p in paths {
        if let Ok(c) = fs::read_to_string(dir.join(p)) {
            state.files.insert(p.clone(), c);
        }
    }
    if let Some(mise_toml) = state.files.get("mise.toml") {
        let (trusted, missing) = doctor::mise_state(runner, dir, mise_toml);
        state.mise_trusted = trusted;
        state.mise_installed = missing.ok().map(|m| m.is_empty());
    }
    if state.has_git {
        state.ledger = Some(match doctor::ledger_setup(dir) {
            Ok(ledger::query::Setup::Ready { machine }) => LedgerState::Ready(machine.to_string()),
            Ok(ledger::query::Setup::NotInitialized) => LedgerState::NotInitialized,
            Err(e) => LedgerState::Unreadable(e),
        });
        state.issues = Some(issues_state(dir));
        state.longpaths = runner
            .probe(
                dir,
                &exec::argv(&["git", "config", "--get", "core.longpaths"]),
            )
            .ok()
            .filter(exec::Outcome::success)
            .map(|o| o.stdout.trim() == "true");
    }
    if state.has_jj {
        state.base = Some(base_state(dir, base, runner));
    }
    state
}

/// Read-only (`--ignore-working-copy`): does bookmark `name` exist, and
/// does its tree have `.atelier/project.toml`?
fn base_state(dir: &Path, name: &str, runner: &Runner) -> BaseState {
    let jj = |args: &[&str]| {
        let mut argv = exec::argv(&["jj", "--ignore-working-copy"]);
        argv.extend(args.iter().map(|a| (*a).to_owned()));
        runner
            .probe(dir, &argv)
            .ok()
            .filter(exec::Outcome::success)
            .map_or_else(String::new, |o| o.stdout.trim().to_owned())
    };
    let rev = format!("bookmarks(exact:{name:?})");
    let commit = jj(&["log", "--no-graph", "-r", &rev, "-T", "commit_id"]);
    if commit.is_empty() {
        return BaseState::Missing;
    }
    if jj(&["file", "list", "-r", &commit, project::PROJECT]).is_empty() {
        BaseState::WithoutSetup
    } else {
        BaseState::WithSetup
    }
}

fn issue_check(dir: &Path) -> std::result::Result<String, issues::Error> {
    doctor::issues_api(dir)
        .check()
        .map(|r| format!("{} ({})", r.identity.name, r.identity.short))
}

fn issues_state(dir: &Path) -> IssuesState {
    match issue_check(dir) {
        Ok(identity) => IssuesState::Ready(identity),
        Err(e) if e.kind() == "no-identity" => IssuesState::NoIdentity {
            others: has_identities(dir),
        },
        Err(e) => IssuesState::Problem(doctor::first_line(&e), doctor::issues_fix(&e)),
    }
}

/// Does the repository hold git-bug identities (a clone)?
fn has_identities(dir: &Path) -> bool {
    issues::gitbug::GitBug::with_program(dir, Some(exec::program_path("git-bug")))
        .identities()
        .is_ok_and(|ids| !ids.is_empty())
}

/// The bookmark jobs start from: `[jobs] base`, else `main`.
fn base_bookmark(dir: &Path) -> String {
    ProjectToml::read(dir)
        .ok()
        .flatten()
        .and_then(|p| p.jobs)
        .and_then(|j| j.base)
        .unwrap_or_else(|| crate::jobs::DEFAULT_BASE.to_owned())
}

/// jj's identity and new-file size limit as jj sees them from `dir` (all
/// config levels, the environment included). `snapshot.max-new-file-size`
/// counts only when some config sets it: `jj config get` would report
/// jj's default.
fn jj_config(dir: &Path, runner: &Runner) -> JjConfig {
    let jj = |args: &[&str]| {
        let mut argv = exec::argv(&["jj", "--ignore-working-copy", "config"]);
        argv.extend(args.iter().map(|a| (*a).to_owned()));
        runner
            .probe(dir, &argv)
            .ok()
            .filter(exec::Outcome::success)
            .map(|o| o.stdout.trim().to_owned())
            .filter(|v| !v.is_empty())
    };
    JjConfig {
        name: jj(&["get", "user.name"]),
        email: jj(&["get", "user.email"]),
        // `snapshot.max-new-file-size = "10MiB"`
        max_new_file_size: jj(&["list", "snapshot.max-new-file-size"]).map(|line| {
            line.split_once('=')
                .map_or(line.as_str(), |(_, v)| v)
                .trim()
                .trim_matches('"')
                .to_owned()
        }),
    }
}

/// git's `user.name` and `user.email`, as seen from `dir`.
fn git_identity(dir: &Path, runner: &Runner) -> Option<(String, String)> {
    let get = |key: &str| {
        runner
            .probe(dir, &exec::argv(&["git", "config", "--get", key]))
            .ok()
            .filter(exec::Outcome::success)
            .map(|o| o.stdout.trim().to_owned())
            .filter(|v| !v.is_empty())
    };
    Some((get("user.name")?, get("user.email")?))
}

/// The run's mode and stack, from the directory's contents, its
/// `project.toml`, an interrupted run's `init.log`, and `--stack`.
fn mode_and_stack(inputs: &Inputs, profiles: &Profiles, exists: bool) -> Result<(Mode, String)> {
    let dir = &inputs.dir;
    if exists && !dir.is_dir() {
        return Err(Error::Environment(format!(
            "{} is not a directory",
            dir.display()
        )));
    }
    let entries: Vec<String> = if exists {
        fs::read_dir(dir)
            .ctx(|| format!("reading {}", dir.display()))?
            .filter_map(std::result::Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n != ".git" && n != ".jj")
            .collect()
    } else {
        Vec::new()
    };
    let existing = if exists {
        ProjectToml::read(dir)?
    } else {
        None
    };
    // A new-mode run that failed part-way left only atelier's own early files
    // behind; the re-run resumes it as new rather than adopting.
    let resumed = if existing.is_none() {
        fs::read_to_string(dir.join(project::LOG))
            .ok()
            .and_then(|log| interrupted_new(&log))
            .filter(|s| inputs.stack.as_ref().is_none_or(|x| x == s))
            .filter(|s| {
                profiles
                    .get(s)
                    .is_ok_and(|p| entries.iter().all(|e| early_entry(p, e)))
            })
    } else {
        None
    };
    let mode = match (&existing, entries.is_empty() || resumed.is_some()) {
        (Some(_), _) => Mode::Reinit,
        (None, true) => Mode::New,
        (None, false) => Mode::Adopt,
    };
    let stack = match (inputs.stack.as_ref().or(resumed.as_ref()), &existing) {
        (Some(s), Some(p)) if *s != p.stack => {
            return Err(Error::Environment(format!(
                "this project was set up with stack `{}`; atelier doesn't change stacks (asked: `{s}`)",
                p.stack
            )));
        }
        (Some(s), _) => s.clone(),
        (None, Some(p)) => p.stack.clone(),
        (None, None) if mode == Mode::New => {
            return Err(Error::Detect(format!(
                "a new project needs --stack <name> (available: {})",
                profiles.names().join(", ")
            )));
        }
        (None, None) => profiles.detect(dir)?.meta.name.clone(),
    };
    Ok((mode, stack))
}

/// Inspect `inputs.dir` and build the plan. Refuses (unless `dry_run`) when
/// a required tool is missing.
pub fn prepare(
    inputs: &Inputs,
    profiles: &Profiles,
    tools: &[Tool],
    runner: &Runner,
    dry_run: bool,
) -> Result<Plan> {
    let dir = &inputs.dir;
    let exists = dir.exists();
    let (mode, stack) = mode_and_stack(inputs, profiles, exists)?;
    let profile = profiles.get(&stack)?;
    let project = inputs.name.clone().unwrap_or_else(|| {
        dir.file_name().map_or_else(
            || "project".to_owned(),
            |n| n.to_string_lossy().into_owned(),
        )
    });

    let checks = doctor::machine(tools, runner, if exists { dir } else { Path::new(".") });
    let errors: Vec<&Check> = checks.iter().filter(|c| c.level == Level::Error).collect();
    if !errors.is_empty() && !dry_run {
        return Err(Error::MissingTools(
            errors
                .iter()
                .map(|c| format!("{} ({})", c.name, c.detail))
                .collect(),
        ));
    }

    let vars = Vars {
        project: project.clone(),
        stack: stack.clone(),
        atelier_version: VERSION.to_owned(),
        tested_versions: tools
            .iter()
            .map(|t| (t.name.clone(), t.tested_range()))
            .collect(),
        stack_agents: profile.agents.is_some(),
        gates: templates::gate_views(&profile.gates).0,
        policies: templates::gate_views(&profile.gates).1,
        ignored_dirs: templates::ignored_dirs(&profile.meta.gitignore),
    };
    let outputs = templates::outputs(profile, &vars)?;
    let mut paths: Vec<String> = vec![
        "mise.toml".into(),
        ".gitignore".into(),
        ".gitattributes".into(),
        project::PROJECT.into(),
    ];
    for (p, _) in &outputs {
        paths.push(p.clone());
        paths.push(sidecar(p));
    }
    let base = base_bookmark(dir);
    let state = look(dir, exists, &paths, &base, runner);
    let ctx = Ctx {
        mode,
        profile,
        project: project.clone(),
        outputs,
        machine_id: inputs.machine_id.clone(),
        extra: inputs.extra.clone(),
        today: project::today(),
        windows: cfg!(windows),
        git_identity: git_identity(if exists { dir } else { Path::new(".") }, runner),
        base,
    };
    let (mut steps, mut warnings, sidecars) = build(&state, &ctx)?;
    let preflight = if errors.is_empty() {
        // Optional tools are `doctor`'s business, not every init's.
        let required = |name: &str| tools.iter().any(|t| t.name == name && t.required);
        let warns: Vec<String> = checks
            .iter()
            .filter(|c| c.level == Level::Warn && required(&c.name))
            .map(|c| format!("{}: {}", c.name, c.detail))
            .collect();
        warnings.extend(warns.iter().map(|w| format!("preflight: {w}")));
        Step::new(
            "preflight",
            Status::AlreadyDone,
            "every required tool is present",
        )
    } else {
        let names: Vec<String> = errors.iter().map(|c| c.name.clone()).collect();
        warnings.push(format!(
            "preflight: missing or broken: {}; `init` will refuse to run",
            names.join(", ")
        ));
        Step::new(
            "preflight",
            Status::Warning,
            format!("missing or broken: {}", names.join(", ")),
        )
    };
    steps.insert(0, preflight);
    Ok(Plan {
        dir: dir.display().to_string(),
        mode,
        stack,
        project,
        steps,
        warnings,
        sidecars,
        next: Vec::new(),
    })
}

/// The stack of the last run in `init.log` if it was a new-mode run that
/// failed, so a re-run can resume it.
fn interrupted_new(log: &str) -> Option<String> {
    let lines: Vec<&str> = log.lines().collect();
    let start = lines
        .iter()
        .rposition(|l| l.starts_with("# ") && l.contains(" init (stack "))?;
    let (header, rest) = (lines[start], &lines[start + 1..]);
    let stack = header
        .split(" init (stack ")
        .nth(1)?
        .strip_suffix(", mode new)")?;
    rest.iter()
        .any(|l| l.starts_with("# FAILED"))
        .then(|| stack.to_owned())
}

/// A top-level entry that a new-mode run writes before the stack init.
fn early_entry(profile: &Profile, entry: &str) -> bool {
    entry == ".atelier"
        || entry == "mise.toml"
        || profile.files.iter().any(|(p, _)| {
            let top = p.split('/').next().unwrap_or(p);
            top.strip_suffix(".j2").unwrap_or(top) == entry
        })
}

/// Carry out the plan's `Todo` steps in order. On failure the failed step is
/// marked, the rest stay `Todo`, `init.log` records what ran, and the error
/// is returned.
pub fn execute(plan: &mut Plan, inputs: &Inputs, runner: &mut Runner) -> Result<()> {
    let dir = inputs.dir.clone();
    fs::create_dir_all(&dir).ctx(|| format!("creating {}", dir.display()))?;
    runner.needed_by(format!(
        "`atelier init` with the {} stack profile",
        plan.stack
    ));
    let mut log: Vec<String> = vec![format!(
        "# {} atelier {VERSION} init (stack {}, mode {})",
        project::now(),
        plan.stack,
        match plan.mode {
            Mode::New => "new",
            Mode::Adopt => "adopt",
            Mode::Reinit => "re-run",
        }
    )];
    let last = last_record;

    for i in 0..plan.steps.len() {
        if plan.steps[i].status != Status::Todo {
            continue;
        }
        let Some(action) = plan.steps[i].action.clone() else {
            continue;
        };
        let result: Result<Option<String>> = match action {
            Action::Write { path, content } => {
                let target = dir.join(&path);
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent).ctx(|| format!("creating {}", parent.display()))?;
                }
                log.push(format!("# wrote {path}"));
                // LF on every OS (ADR 0038), whatever the template's checkout.
                fs::write(&target, content.replace("\r\n", "\n"))
                    .ctx(|| format!("writing {}", target.display()))
                    .map(|()| None)
            }
            Action::Run(argv) => {
                let r = runner.run(&dir, &argv).map(|_| None);
                log.push(last(runner));
                r
            }
            Action::LedgerInit { machine } => {
                let r = ledger_init(&dir, &machine, runner);
                log.push(last(runner));
                r.map(|()| None)
            }
            Action::IssuesCheck { create } => {
                let r = identity(&dir, create.as_ref(), runner, &mut log);
                log.push(last(runner));
                if let Ok(Ok(d)) = &r
                    && !d.starts_with("created")
                {
                    // An identity was there: nothing was created.
                    plan.steps[i].command = Some("issues init".into());
                }
                match r {
                    Ok(Ok(detail)) => Ok(Some(detail)),
                    Ok(Err(msg)) => {
                        warn_step(plan, i, "issues", msg);
                        continue;
                    }
                    Err(e) => Err(e),
                }
            }
            Action::Bookmark { name } => match bookmark(&dir, &name, runner) {
                Ok(Ok(detail)) => Ok(Some(detail)),
                Ok(Err(msg)) => {
                    warn_step(plan, i, "bookmark", msg);
                    continue;
                }
                Err(e) => Err(e),
            },
            Action::Log => write_log(&dir, &log).map(|()| None),
            Action::Commit { message, paths } => {
                let mut argv = exec::argv(&["jj", "commit", "-m"]);
                argv.push(message);
                argv.extend(paths.into_iter().flatten());
                runner.run(&dir, &argv).map(|_| None)
            }
        };
        match result {
            Ok(detail) => {
                plan.steps[i].status = Status::Applied;
                if let Some(d) = detail {
                    plan.steps[i].detail = d;
                }
            }
            Err(e) => return fail_step(plan, i, &dir, &mut log, e),
        }
    }
    Ok(())
}

/// Step `i` ended with a problem the user fixes: a warning, not a failure.
fn warn_step(plan: &mut Plan, i: usize, what: &str, msg: String) {
    plan.warnings.push(format!("{what}: {msg}"));
    plan.steps[i].status = Status::Warning;
    plan.steps[i].detail = msg;
    plan.steps[i].command = None;
}

/// `issues init`, creating the git-bug identity `create` first when the
/// repository has none at all. `Ok(Err(..))`: a warning with its fix.
fn identity(
    dir: &Path,
    create: Option<&(String, String)>,
    runner: &mut Runner,
    log: &mut Vec<String>,
) -> Result<std::result::Result<String, String>> {
    let mut r = issue_check(dir);
    let mut created = false;
    if let (Err(e), Some((name, email))) = (&r, create)
        && e.kind() == "no-identity"
        && !has_identities(dir)
    {
        let argv = exec::argv(&[
            "git-bug",
            "user",
            "new",
            "--non-interactive",
            "-n",
            name,
            "-e",
            email,
        ]);
        let made = runner.run(dir, &argv);
        log.push(last_record(runner));
        made?;
        created = true;
        r = issue_check(dir);
    }
    runner.record_library(&exec::argv(&["issues", "init"]), r.is_ok());
    Ok(match r {
        Ok(identity) if created => Ok(format!("created git-bug identity: {identity}")),
        Ok(identity) => Ok(format!("git-bug identity: {identity}")),
        Err(e) => Err(format!(
            "{}; fix: {}",
            doctor::first_line(&e),
            doctor::issues_fix(&e)
        )),
    })
}

/// The last command run, as an `init.log` line.
fn last_record(runner: &Runner) -> String {
    runner
        .records()
        .last()
        .map_or_else(String::new, |r| match (r.via, r.exit) {
            ("library", Some(_)) => format!("[library ok] {}", r.command),
            ("library", None) => format!("[library failed] {}", r.command),
            (_, Some(c)) => format!("[exit {c}] {}", r.command),
            (_, None) => format!("[not started] {}", r.command),
        })
}

/// Mark step `i` failed, record the failure in `init.log` unless the log
/// was already written (and committed), and return the error.
fn fail_step(plan: &mut Plan, i: usize, dir: &Path, log: &mut Vec<String>, e: Error) -> Result<()> {
    plan.steps[i].status = Status::Failed;
    if !plan
        .steps
        .iter()
        .any(|s| s.id == project::LOG && s.status == Status::Applied)
    {
        log.push(format!("# FAILED: {e}"));
        let _ = write_log(dir, log);
    }
    Err(e)
}

/// Point bookmark `name` at the setup change `@-`, just committed: create
/// it when the repository has no bookmarks at all (a new project), move it
/// forward when it is the change's parent (an adopted project). Anything
/// else is left to the user: `Ok(Err(message))`.
fn bookmark(
    dir: &Path,
    name: &str,
    runner: &mut Runner,
) -> Result<std::result::Result<String, String>> {
    let read = |runner: &Runner, args: &[&str]| -> Result<String> {
        let mut argv = exec::argv(&["jj"]);
        argv.extend(args.iter().map(|a| (*a).to_owned()));
        let out = runner.probe(dir, &argv).ctx(|| exec::display(&argv))?;
        if !out.success() {
            return Err(Error::CommandFailed {
                command: exec::display(&argv),
                status: format!("exit code {:?}", out.code),
                stderr: out.stderr,
            });
        }
        Ok(out.stdout.trim().to_owned())
    };
    let ids = |text: String| -> Vec<String> { text.lines().map(str::to_owned).collect() };
    let setup = read(
        runner,
        &["log", "--no-graph", "-r", "@-", "-T", "commit_id"],
    )?;
    let short = cliout::short(&setup).to_owned();
    let rev = format!("bookmarks(exact:{name:?})");
    let current = read(
        runner,
        &["log", "--no-graph", "-r", &rev, "-T", "commit_id"],
    )?;
    let parents = ids(read(
        runner,
        &[
            "log",
            "--no-graph",
            "-r",
            "parents(@-)",
            "-T",
            "commit_id ++ \"\\n\"",
        ],
    )?);
    let any = read(
        runner,
        &["log", "--no-graph", "-r", "bookmarks()", "-T", "commit_id"],
    )?;
    let set = exec::argv(&["jj", "bookmark", "set", name, "-r", "@-"]);
    let how = if current == setup {
        return Ok(Ok(format!("`{name}` is at the setup change {short}")));
    } else if current.is_empty() && any.is_empty() {
        format!("created `{name}` at the setup change {short}")
    } else if parents.contains(&current) {
        format!("moved `{name}` forward to the setup change {short}")
    } else if current.is_empty() {
        return Ok(Err(format!(
            "no bookmark `{name}`, and the repository has others: jobs start from `{name}`; \
             create it at the setup change ({short}) or set [jobs] base in .atelier/project.toml: \
             jj bookmark set {name} -r {short}"
        )));
    } else {
        return Ok(Err(format!(
            "`{name}` isn't the setup change's parent, so atelier leaves it: \
             jj rebase -r {short} -d {name}, then jj bookmark set {name} -r {short}"
        )));
    };
    runner.run(dir, &set)?;
    Ok(Ok(how))
}

/// What to do after `init`: fixes for its warnings, then the first issue
/// and job. `harness`: whether `atelier run` has a default harness.
pub fn next_steps(plan: &Plan, harness: bool) -> Vec<String> {
    let warned = |id: &str| {
        plan.steps
            .iter()
            .any(|s| s.id == id && s.status == Status::Warning)
    };
    let mut next = Vec::new();
    if warned("ledger") {
        next.push("atelier setup --machine-id <id>, then atelier init again".to_owned());
    }
    if warned("issues") {
        next.push(
            "give git-bug an identity (see the issues warning), then atelier init again".to_owned(),
        );
    }
    if warned("bookmark") {
        next.push(
            "point the base bookmark at the setup change (see the bookmark warning)".to_owned(),
        );
    }
    if !harness {
        next.push("atelier setup --harness <name> (a default harness for atelier run)".to_owned());
    }
    next.push("issues new \"<title>\" --type feat --prio 2 -F <description.md>".to_owned());
    next.push("atelier run <issue id>".to_owned());
    next
}

fn write_log(dir: &Path, lines: &[String]) -> Result<()> {
    let path = dir.join(project::LOG);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).ctx(|| format!("creating {}", parent.display()))?;
    }
    let mut text = fs::read_to_string(&path).unwrap_or_default();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    if !text.is_empty() {
        text.push('\n');
    }
    for l in lines {
        text.push_str(l);
        text.push('\n');
    }
    fs::write(&path, text).ctx(|| format!("writing {}", path.display()))
}

/// `ledger init --machine <machine>` through the ledger library.
fn ledger_init(dir: &Path, machine: &str, runner: &mut Runner) -> Result<()> {
    let shown = exec::argv(&["ledger", "init", "--machine", machine]);
    let fail = |message: String| Error::ToolFailed {
        command: exec::display(&shown),
        message,
    };
    let result = (|| {
        let store = ledger::store::Store::discover_from(dir).map_err(|e| fail(e.to_string()))?;
        let args = ledger::cli::InitArgs {
            machine: machine
                .parse()
                .map_err(|e: ledger::Error| fail(e.to_string()))?,
            remote: "origin".to_owned(),
            offline: false,
        };
        ledger::commands::init(&store, &args).map_err(|e| fail(e.to_string()))
    })();
    runner.record_library(&shown, result.is_ok());
    result.map(|_| ())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn outputs(p: &Profile) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = p
            .files
            .iter()
            .map(|(path, c)| (path.clone(), c.clone()))
            .collect();
        out.push(("AGENTS.md".into(), "agents\n".into()));
        out.push((project::GATES.into(), p.gates_toml.clone()));
        out.push((project::REVIEW.into(), p.review_toml.clone()));
        out
    }

    fn ctx(mode: Mode, p: &Profile) -> Ctx<'_> {
        Ctx {
            mode,
            profile: p,
            project: "demo".into(),
            outputs: outputs(p),
            machine_id: Some("m1".into()),
            extra: Vec::new(),
            today: "2026-12-18".into(),
            windows: false,
            git_identity: Some(("Me".into(), "me@example.invalid".into())),
            base: "main".into(),
        }
    }

    fn ids(steps: &[Step], status: Status) -> Vec<String> {
        steps
            .iter()
            .filter(|s| s.status == status)
            .map(|s| s.id.clone())
            .collect()
    }

    fn command(steps: &[Step], id: &str) -> Option<String> {
        steps
            .iter()
            .find(|s| s.id == id)
            .and_then(|s| s.command.clone())
    }

    #[test]
    fn new_project_does_everything_in_order() {
        let profiles = Profiles::load(None).unwrap();
        let rust = profiles.get("rust").unwrap();
        let mut c = ctx(Mode::New, rust);
        c.extra = vec!["--lib".into()];
        let (steps, warnings, sidecars) = build(&State::default(), &c).unwrap();
        let order: Vec<&str> = steps.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(
            order,
            [
                "mise.toml",
                ".claude/settings.json",
                "rust-toolchain.toml",
                "mise trust",
                "mise install",
                "stack init",
                "version control",
                "jj user.name",
                "jj user.email",
                "jj snapshot.max-new-file-size",
                ".gitignore",
                ".gitattributes",
                "ledger",
                "issues",
                "AGENTS.md",
                ".atelier/gates.toml",
                ".atelier/review.toml",
                ".atelier/project.toml",
                ".atelier/init.log",
                "jj change",
                "bookmark",
            ]
        );
        assert!(steps.iter().all(|s| s.status == Status::Todo));
        assert_eq!(
            command(&steps, "issues").as_deref(),
            Some("git-bug user new --non-interactive -n Me -e me@example.invalid")
        );
        assert_eq!(
            command(&steps, "bookmark").as_deref(),
            Some("jj bookmark set main -r @-")
        );
        assert_eq!(
            command(&steps, "stack init").as_deref(),
            Some("mise exec -- cargo init --vcs none --lib")
        );
        assert_eq!(
            command(&steps, "version control").as_deref(),
            Some("jj git init --colocate")
        );
        assert_eq!(
            command(&steps, "ledger").as_deref(),
            Some("ledger init --machine m1")
        );
        assert_eq!(
            command(&steps, "jj change").as_deref(),
            Some("jj commit -m \"Initialise workshop (atelier 0.1.0, stack rust)\"")
        );
        assert!(warnings.is_empty() && sidecars.is_empty());
    }

    #[test]
    fn adopt_skips_stack_init_and_never_overwrites() {
        let profiles = Profiles::load(None).unwrap();
        let py = profiles.get("python").unwrap();
        let mut state = State {
            has_git: true,
            ledger: Some(LedgerState::NotInitialized),
            issues: Some(IssuesState::NoIdentity { others: true }),
            ..State::default()
        };
        state.files.insert("AGENTS.md".into(), "my own\n".into());
        state
            .files
            .insert("mise.toml".into(), "[tools]\npython = \"3.12.1\"\n".into());
        state.files.insert(".gitignore".into(), ".venv/\n".into());
        let mut c = ctx(Mode::Adopt, py);
        c.machine_id = None;
        c.extra = vec!["--lib".into()];
        let (steps, warnings, sidecars) = build(&state, &c).unwrap();
        assert_eq!(
            steps.iter().find(|s| s.id == "stack init").unwrap().status,
            Status::Skipped
        );
        assert_eq!(
            command(&steps, "version control").as_deref(),
            Some("jj git init --colocate")
        );
        assert_eq!(sidecars, ["AGENTS.md.atelier-new"]);
        assert_eq!(ids(&steps, Status::Warning), ["ledger", "issues"]);
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("python = \"3.12.1\"") && w.contains("kept"))
        );
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("extra arguments ignored"))
        );
        let commit = command(&steps, "jj change").unwrap();
        assert!(
            commit.contains("mise.toml")
                && commit.contains(".gitignore")
                && commit.contains(".atelier/init.log")
        );
        assert!(!commit.contains("atelier-new"), "{commit}");
        assert!(!commit.contains(" AGENTS.md"), "{commit}");
    }

    #[test]
    fn initialised_project_is_a_no_op() {
        let profiles = Profiles::load(None).unwrap();
        let none = profiles.get("none").unwrap();
        let c = ctx(Mode::Reinit, none);
        let mut state = State {
            has_jj: true,
            has_git: true,
            mise_trusted: Some(true),
            mise_installed: Some(true),
            ledger: Some(LedgerState::Ready("m1".into())),
            issues: Some(IssuesState::Ready("Me (abc1234)".into())),
            base: Some(BaseState::WithSetup),
            jj: JjConfig {
                name: Some("Me".into()),
                email: Some("me@example.invalid".into()),
                max_new_file_size: Some("1MiB".into()),
            },
            ..State::default()
        };
        for (p, content) in &c.outputs {
            state.files.insert(p.clone(), content.clone());
        }
        state
            .files
            .insert("AGENTS.md".into(), "edited by the user\n".into());
        state
            .files
            .insert("mise.toml".into(), none.mise_toml.clone());
        state.files.insert(
            ".gitignore".into(),
            "mise.local.toml\n.mise.local.toml\n".into(),
        );
        state.files.insert(
            ".gitattributes".into(),
            "*.png binary\n* text=auto eol=lf\n".into(),
        );
        let (steps, warnings, sidecars) = build(&state, &c).unwrap();
        assert_eq!(ids(&steps, Status::Todo), Vec::<String>::new());
        let change = steps.iter().find(|s| s.id == "jj change").unwrap();
        assert_eq!(change.detail, "nothing changed");
        assert_eq!(steps.last().unwrap().detail, "`main` has the setup");
        assert!(warnings.is_empty() && sidecars.is_empty());

        // A base bookmark without the setup is reported, not moved: atelier
        // doesn't know which change it should point at.
        let mut no_base = state.clone();
        no_base.base = Some(BaseState::Missing);
        let (steps, warnings, _) = build(&no_base, &c).unwrap();
        assert_eq!(ids(&steps, Status::Todo), Vec::<String>::new());
        assert_eq!(ids(&steps, Status::Warning), ["bookmark"]);
        assert!(
            warnings[0].contains("jj bookmark set main -r <change>"),
            "{warnings:?}"
        );

        // Windows: long paths are a step of their own, done once.
        let mut win = c.clone();
        win.windows = true;
        let (steps, _, _) = build(&state, &win).unwrap();
        assert_eq!(ids(&steps, Status::Todo)[0], "core.longpaths");
        state.longpaths = Some(true);
        let (steps, _, _) = build(&state, &win).unwrap();
        assert_eq!(ids(&steps, Status::Todo), Vec::<String>::new());
        assert!(ids(&steps, Status::AlreadyDone).contains(&"core.longpaths".to_owned()));

        // Something missing (no machine id last time): only that, plus the log.
        state.ledger = Some(LedgerState::NotInitialized);
        let (steps, _, _) = build(&state, &c).unwrap();
        assert_eq!(
            ids(&steps, Status::Todo),
            ["ledger", ".atelier/init.log", "jj change", "bookmark"]
        );
        assert_eq!(
            command(&steps, "jj change").as_deref(),
            Some(
                "jj commit -m \"Update workshop setup (atelier 0.1.0, stack none)\" .atelier/init.log"
            )
        );
    }
    #[test]
    fn a_missing_identity_is_created_from_git_config_unless_others_exist() {
        let profiles = Profiles::load(None).unwrap();
        let none = profiles.get("none").unwrap();
        let mut state = State {
            has_git: true,
            ledger: Some(LedgerState::Ready("m1".into())),
            issues: Some(IssuesState::NoIdentity { others: false }),
            ..State::default()
        };
        let mut c = ctx(Mode::Adopt, none);
        let issues = |state: &State, c: &Ctx<'_>| {
            let (steps, _, _) = build(state, c).unwrap();
            steps.into_iter().find(|s| s.id == "issues").unwrap()
        };
        let s = issues(&state, &c);
        assert_eq!(s.status, Status::Todo);
        assert!(
            s.detail.contains("`Me <me@example.invalid>`"),
            "{}",
            s.detail
        );
        // A clone with identities: adopt one, don't make a second.
        state.issues = Some(IssuesState::NoIdentity { others: true });
        let s = issues(&state, &c);
        assert_eq!(s.status, Status::Warning);
        assert!(s.detail.contains("git-bug user adopt"), "{}", s.detail);
        // Nothing to make one from.
        state.issues = Some(IssuesState::NoIdentity { others: false });
        c.git_identity = None;
        let s = issues(&state, &c);
        assert_eq!(s.status, Status::Warning);
        assert!(
            s.detail.contains("git config --global user.name"),
            "{}",
            s.detail
        );
    }

    #[test]
    fn jj_gets_git_identity_and_a_file_size_limit_unless_set() {
        let profiles = Profiles::load(None).unwrap();
        let none = profiles.get("none").unwrap();
        let mut c = ctx(Mode::Adopt, none);
        let state = State {
            has_jj: true,
            has_git: true,
            ..State::default()
        };
        let (steps, warnings, _) = build(&state, &c).unwrap();
        assert_eq!(
            command(&steps, "jj user.name").as_deref(),
            Some("jj config set --repo user.name Me")
        );
        assert_eq!(
            command(&steps, "jj user.email").as_deref(),
            Some("jj config set --repo user.email me@example.invalid")
        );
        assert_eq!(
            command(&steps, "jj snapshot.max-new-file-size").as_deref(),
            Some("jj config set --repo snapshot.max-new-file-size 10MiB")
        );
        assert!(warnings.is_empty(), "{warnings:?}");

        // Set anywhere (the user's config, the environment): left alone.
        let set = State {
            jj: JjConfig {
                name: Some("Other".into()),
                email: Some("o@example.invalid".into()),
                max_new_file_size: Some("2MiB".into()),
            },
            ..state.clone()
        };
        let (steps, _, _) = build(&set, &c).unwrap();
        let done = ids(&steps, Status::AlreadyDone);
        for id in [
            "jj user.name",
            "jj user.email",
            "jj snapshot.max-new-file-size",
        ] {
            assert!(done.contains(&id.to_owned()), "{id}: {done:?}");
        }

        // Nothing to copy: a warning with the fix.
        c.git_identity = None;
        let (steps, warnings, _) = build(&state, &c).unwrap();
        assert_eq!(
            ids(&steps, Status::Warning)
                .into_iter()
                .filter(|i| i.starts_with("jj "))
                .collect::<Vec<_>>(),
            ["jj user.name", "jj user.email"]
        );
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("jj config set --user user.email")),
            "{warnings:?}"
        );
    }

    #[test]
    fn a_failed_new_run_is_resumed() {
        let failed = "# 2026-12-18T10:33:54Z atelier 0.1.0 init (stack rust, mode new)\n\
                      [exit 0] mise trust\n[exit 1] mise exec -- cargo init --vcs none\n# FAILED: boom\n";
        assert_eq!(interrupted_new(failed).as_deref(), Some("rust"));
        let then_ok = format!(
            "{failed}# 2026-12-18T11:00:00Z atelier 0.1.0 init (stack rust, mode new)\n[exit 0] jj commit\n"
        );
        assert_eq!(interrupted_new(&then_ok), None);
        let adopt =
            "# 2026-12-18T10:33:54Z atelier 0.1.0 init (stack rust, mode adopt)\n# FAILED: boom\n";
        assert_eq!(interrupted_new(adopt), None);
        let profiles = Profiles::load(None).unwrap();
        let rust = profiles.get("rust").unwrap();
        assert!(early_entry(rust, "rust-toolchain.toml") && early_entry(rust, ".atelier"));
        assert!(!early_entry(rust, "src"));
    }
}
