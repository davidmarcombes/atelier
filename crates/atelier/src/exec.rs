//! The only place that spawns processes. Every command that changes
//! something goes through [`Runner::run`] and is recorded (for
//! `.atelier/init.log`); read-only probes go through [`Runner::probe`].
//! Calls into the `ledger` and `issues` libraries are recorded with
//! [`Runner::record_library`] as the CLI command they stand for.
//!
//! Commands are argv vectors, never shell strings. `argv[0]` is the tool's
//! logical name (`jj`, `mise`, `git-bug`); [`resolve`] maps it to the file
//! that is actually run, before spawning (ADR 0038). OS-specific process
//! handling (trees, stopping, detaching) is in [`crate::proc`].

use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use serde::Serialize;

pub use crate::proc::{Ended, Tree, supervise};
use crate::{Error, Result};

/// One recorded command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Record {
    /// The command as a user would type it (logical program name).
    pub command: String,
    /// Exit code; `None` if killed by a signal or for a library call that
    /// failed.
    pub exit: Option<i32>,
    /// `process` or `library`.
    pub via: &'static str,
}

/// What a finished process printed.
#[derive(Debug, Clone)]
pub struct Outcome {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl Outcome {
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }

    /// stdout and stderr together, for checks that read either.
    pub fn text(&self) -> String {
        format!("{}{}", self.stdout, self.stderr)
    }
}

/// The program to look up for a logical tool name: `$ATELIER_<NAME>` (upper
/// case, `-` → `_`) if set, then for git-bug `$ISSUES_GIT_BUG` (the
/// variable the issues library reads), else the name itself.
pub fn program(name: &str) -> OsString {
    let var = format!("ATELIER_{}", name.to_ascii_uppercase().replace('-', "_"));
    let from = |v: &str| std::env::var_os(v).filter(|p| !p.is_empty());
    from(&var)
        .or_else(|| {
            (name == "git-bug")
                .then(|| from("ISSUES_GIT_BUG"))
                .flatten()
        })
        .unwrap_or_else(|| name.into())
}

/// Directories atelier also looks in for tools, after `PATH`: those
/// `atelier setup` recorded (`tool_dirs` in the user config), then mise's
/// shims directory and cargo's bin directory, where the installers put
/// tools. Existing directories only. A shell opened before `setup` changed
/// the user's `PATH` still finds them this way (docs/atelier-spec.md,
/// "setup").
pub fn tool_dirs() -> &'static [PathBuf] {
    static DIRS: OnceLock<Vec<PathBuf>> = OnceLock::new();
    DIRS.get_or_init(|| {
        let recorded: Vec<PathBuf> = crate::config::read().map_or_else(
            |_| Vec::new(),
            |c| c.tool_dirs.iter().map(PathBuf::from).collect(),
        );
        let mut dirs: Vec<PathBuf> = Vec::new();
        for d in [recorded, default_tool_dirs()].concat() {
            if d.is_dir() && !dirs.contains(&d) {
                dirs.push(d);
            }
        }
        dirs
    })
}

/// mise's shims directory and cargo's bin directory, as their tools
/// define them (whether or not they exist).
pub fn default_tool_dirs() -> Vec<PathBuf> {
    let var = |v: &str| {
        std::env::var_os(v)
            .filter(|x| !x.is_empty())
            .map(PathBuf::from)
    };
    let home = crate::profile::home_dir();
    let mise_data = var("MISE_DATA_DIR").or_else(|| {
        if cfg!(windows) {
            var("LOCALAPPDATA").map(|d| d.join("mise"))
        } else {
            var("XDG_DATA_HOME")
                .or_else(|| home.as_ref().map(|h| h.join(".local").join("share")))
                .map(|d| d.join("mise"))
        }
    });
    let cargo_home = var("CARGO_HOME").or_else(|| home.as_ref().map(|h| h.join(".cargo")));
    [
        mise_data.map(|d| d.join("shims")),
        cargo_home.map(|d| d.join("bin")),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// `PATH` for a child process: this process's `PATH` followed by the
/// [`tool_dirs`] it lacks; `None` when it lacks none.
pub fn child_path() -> Option<OsString> {
    let current = std::env::var_os("PATH").unwrap_or_default();
    let mut dirs: Vec<PathBuf> = std::env::split_paths(&current).collect();
    let missing: Vec<PathBuf> = tool_dirs()
        .iter()
        .filter(|d| !dirs.contains(d))
        .cloned()
        .collect();
    if missing.is_empty() {
        return None;
    }
    dirs.extend(missing);
    std::env::join_paths(dirs).ok()
}

/// The file to run for a logical tool name: [`program`], then looked up
/// with `which` (on `PATH` for a bare name, honouring `PATHEXT` on Windows,
/// so `npm` finds `npm.cmd`), then for a bare name in [`tool_dirs`]. Never
/// a bare name passed to the OS.
///
/// # Errors
/// `NotFound`, naming the program and where it was looked for.
pub fn resolve(name: &str) -> io::Result<PathBuf> {
    let wanted = program(name);
    let found = which::which(&wanted).or_else(|e| {
        if wanted != name || tool_dirs().is_empty() {
            return Err(e);
        }
        let cwd = std::env::current_dir().unwrap_or_default();
        which::which_in(&wanted, std::env::join_paths(tool_dirs()).ok(), cwd).map_err(|_| e)
    });
    found.map_err(|e| {
        let var = format!("ATELIER_{}", name.to_ascii_uppercase().replace('-', "_"));
        io::Error::new(
            io::ErrorKind::NotFound,
            if wanted == name {
                format!(
                    "`{name}` not found on PATH ({e}) or in {}; install it (`atelier setup` \
                     installs atelier's tools) or set {var}. Installed it already? Open a \
                     new terminal, or run `atelier setup` from one",
                    shown_dirs()
                )
            } else {
                format!(
                    "`{name}` not found at {} ({e})",
                    Path::new(&wanted).display()
                )
            },
        )
    })
}

fn shown_dirs() -> String {
    let dirs = tool_dirs();
    if dirs.is_empty() {
        return "atelier's tool directories (none exist)".to_owned();
    }
    dirs.iter()
        .map(|d| d.display().to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Whether `path`'s directory is on this process's `PATH` (rather than
/// found through [`tool_dirs`]).
pub fn on_path(path: &Path) -> bool {
    let Some(dir) = path.parent() else {
        return false;
    };
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d == dir))
}

/// [`resolve`]'s file as a program for a library that spawns it itself
/// (git-bug for `issues`), else [`program`] so its own error names it.
pub fn program_path(name: &str) -> OsString {
    resolve(name).map_or_else(|_| program(name), PathBuf::into_os_string)
}

/// A `Command` for `argv`, its program resolved by [`resolve`], with
/// [`child_path`] as its `PATH` so its own children find the tools too.
pub fn command(argv: &[String]) -> io::Result<Command> {
    let Some((name, rest)) = argv.split_first() else {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "empty command"));
    };
    let mut cmd = Command::new(resolve(name)?);
    cmd.args(rest);
    if let Some(path) = child_path() {
        cmd.env("PATH", path);
    }
    Ok(cmd)
}

/// `argv` as one line, quoting arguments that need it.
pub fn display(argv: &[String]) -> String {
    argv.iter()
        .map(|a| {
            if !a.is_empty()
                && a.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_./=:@+,%^".contains(c))
            {
                a.clone()
            } else {
                format!("\"{}\"", a.replace('\\', "\\\\").replace('"', "\\\""))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Convenience: `&["jj", "git", "init"]` → owned argv.
pub fn argv(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| (*s).to_owned()).collect()
}

#[derive(Debug, Default)]
pub struct Runner {
    records: Vec<Record>,
    /// Who needs the programs run (for example the rust stack profile),
    /// for the error when one is missing.
    needed_by: Option<String>,
}

impl Runner {
    pub fn new() -> Runner {
        Runner::default()
    }

    /// Name what the following commands are run for, so a missing program
    /// is reported as needed by it.
    pub fn needed_by(&mut self, who: impl Into<String>) {
        self.needed_by = Some(who.into());
    }

    /// Everything run so far, in order.
    pub fn records(&self) -> &[Record] {
        &self.records
    }

    /// Run a read-only command (a check). Not recorded. A program that
    /// can't be started is an `Err` (usually `NotFound`).
    pub fn probe(&self, dir: &Path, argv: &[String]) -> io::Result<Outcome> {
        spawn(dir, argv, &[])
    }

    /// [`Runner::probe`] with extra environment variables.
    pub fn probe_env(
        &self,
        dir: &Path,
        argv: &[String],
        env: &[(&str, &str)],
    ) -> io::Result<Outcome> {
        spawn(dir, argv, env)
    }

    /// Run a command that changes something. Recorded, then a non-zero exit
    /// becomes [`Error::CommandFailed`].
    pub fn run(&mut self, dir: &Path, argv: &[String]) -> Result<Outcome> {
        let command = display(argv);
        match spawn(dir, argv, &[]) {
            Ok(out) => {
                self.records.push(Record {
                    command: command.clone(),
                    exit: out.code,
                    via: "process",
                });
                if out.success() {
                    Ok(out)
                } else {
                    Err(Error::CommandFailed {
                        command,
                        status: out
                            .code
                            .map_or_else(|| "a signal".to_owned(), |c| format!("exit code {c}")),
                        stderr: if out.stderr.trim().is_empty() {
                            out.stdout
                        } else {
                            out.stderr
                        },
                    })
                }
            }
            Err(e) => {
                self.records.push(Record {
                    command: command.clone(),
                    exit: None,
                    via: "process",
                });
                if e.kind() == io::ErrorKind::NotFound {
                    return Err(Error::MissingProgram {
                        program: argv[0].clone(),
                        needed_by: self.needed_by.clone().unwrap_or_else(|| "atelier".into()),
                        detail: e.to_string(),
                    });
                }
                Err(Error::CommandFailed {
                    command,
                    status: "an error".to_owned(),
                    stderr: format!("could not start {}: {e}", argv[0]),
                })
            }
        }
    }

    /// Record a call into the `ledger` or `issues` library as the CLI
    /// command it stands for.
    pub fn record_library(&mut self, command: &[String], ok: bool) {
        self.records.push(Record {
            command: display(command),
            exit: ok.then_some(0),
            via: "library",
        });
    }
}

fn spawn(dir: &Path, argv: &[String], env: &[(&str, &str)]) -> io::Result<Outcome> {
    let out = command(argv)?
        .current_dir(dir)
        .envs(env.iter().copied())
        .stdin(Stdio::null())
        .output()?;
    Ok(Outcome {
        code: out.status.code(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

// ------------------------------------------------------------ supervised runs

/// A long-running child whose output goes to files: an agent, the gates.
/// It runs as a process tree ([`Tree`]) that can be stopped as a whole.
#[derive(Debug, Clone, Copy)]
pub struct Spawn<'a> {
    pub dir: &'a Path,
    /// `argv[0]` is resolved by [`resolve`].
    pub argv: &'a [String],
    pub env: &'a [(String, String)],
    /// Variables to remove: `NAME`, or `PREFIX*` for every name with that prefix.
    pub env_remove: &'a [String],
    /// Exceptions to `env_remove`, in the same form.
    pub env_keep: &'a [String],
    /// File fed to stdin; `None` is the null device.
    pub stdin: Option<&'a Path>,
    /// Appended to. `stdout` and `stderr` may be the same file.
    pub stdout: &'a Path,
    pub stderr: &'a Path,
    /// Name of the tree's Job Object on Windows, so `cancel` can find it.
    pub tree: Option<&'a str>,
}

fn append(path: &Path) -> io::Result<File> {
    OpenOptions::new().create(true).append(true).open(path)
}

/// Start `s` without waiting. See [`supervise`].
pub fn spawn_supervised(s: &Spawn<'_>) -> io::Result<Tree> {
    let out = append(s.stdout)?;
    let err = if s.stderr == s.stdout {
        out.try_clone()?
    } else {
        append(s.stderr)?
    };
    let stdin = match s.stdin {
        Some(p) => Stdio::from(File::open(p)?),
        None => Stdio::null(),
    };
    let mut cmd = command(s.argv)?;
    cmd.current_dir(s.dir).stdin(stdin).stdout(out).stderr(err);
    for (k, _) in std::env::vars_os() {
        let k = k.to_string_lossy();
        if crate::harness::env_removed(s.env_remove, s.env_keep, &k) {
            cmd.env_remove(k.as_ref());
        }
    }
    cmd.envs(s.env.iter().map(|(k, v)| (k, v)));
    Tree::spawn(&mut cmd, s.tree)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn displays_argv_with_quotes_only_when_needed() {
        assert_eq!(
            display(&argv(&[
                "jj",
                "commit",
                "-m",
                "Initialise workshop (atelier 0.1.0)"
            ])),
            "jj commit -m \"Initialise workshop (atelier 0.1.0)\""
        );
        assert_eq!(
            display(&argv(&["mise", "exec", "--", "uv", "init"])),
            "mise exec -- uv init"
        );
        assert_eq!(display(&argv(&["x", ""])), "x \"\"");
    }

    #[test]
    fn missing_programs_are_typed_errors_naming_who_needed_them() {
        let mut r = Runner::new();
        r.needed_by("stack profile `rust`");
        let dir = std::env::temp_dir();
        let err = r
            .run(&dir, &argv(&["atelier-no-such-program-xyz"]))
            .unwrap_err();
        assert_eq!(err.kind(), "missing-program");
        let msg = err.to_string();
        assert!(msg.contains("atelier-no-such-program-xyz"), "{msg}");
        assert!(msg.contains("stack profile `rust`"), "{msg}");
        assert_eq!(err.exit_code(), 3);
        let io = resolve("atelier-no-such-program-xyz").unwrap_err();
        assert!(
            io.to_string()
                .contains("ATELIER_ATELIER_NO_SUCH_PROGRAM_XYZ")
        );
    }

    #[test]
    fn programs_resolve_to_files() {
        // `cargo` runs this test, so it is on PATH (as cargo.exe on Windows).
        let p = resolve("cargo").unwrap();
        assert!(p.is_file(), "{}", p.display());
    }

    #[test]
    fn failed_commands_are_recorded_then_reported() {
        let mut r = Runner::new();
        let dir = std::env::temp_dir();
        let err = r
            .run(&dir, &argv(&["atelier-no-such-program-xyz"]))
            .err()
            .map(|e| e.kind());
        assert_eq!(err, Some("missing-program"));
        assert_eq!(r.records().len(), 1);
        assert_eq!(r.records()[0].exit, None);
        r.record_library(&argv(&["ledger", "init", "--machine", "m"]), true);
        assert_eq!(r.records()[1].command, "ledger init --machine m");
        assert_eq!(r.records()[1].exit, Some(0));
    }
}
