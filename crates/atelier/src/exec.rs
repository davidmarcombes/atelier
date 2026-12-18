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
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::proc::Tree;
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

/// The file to run for a logical tool name: [`program`], then looked up
/// with `which` (on `PATH` for a bare name, honouring `PATHEXT` on Windows,
/// so `npm` finds `npm.cmd`). Never a bare name passed to the OS.
///
/// # Errors
/// `NotFound`, naming the program and where it was looked for.
pub fn resolve(name: &str) -> io::Result<PathBuf> {
    let wanted = program(name);
    which::which(&wanted).map_err(|e| {
        let var = format!("ATELIER_{}", name.to_ascii_uppercase().replace('-', "_"));
        io::Error::new(
            io::ErrorKind::NotFound,
            if wanted == name {
                format!("`{name}` not found on PATH ({e}); install it or set {var}")
            } else {
                format!(
                    "`{name}` not found at {} ({e})",
                    Path::new(&wanted).display()
                )
            },
        )
    })
}

/// A `Command` for `argv`, its program resolved by [`resolve`].
pub fn command(argv: &[String]) -> io::Result<Command> {
    let Some((name, rest)) = argv.split_first() else {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "empty command"));
    };
    let mut cmd = Command::new(resolve(name)?);
    cmd.args(rest);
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
        if s.env_remove
            .iter()
            .any(|p| crate::harness::env_matches(p, &k))
        {
            cmd.env_remove(k.as_ref());
        }
    }
    cmd.envs(s.env.iter().map(|(k, v)| (k, v)));
    Tree::spawn(&mut cmd, s.tree)
}

/// How a supervised child ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    /// Exit code; `None` when killed by a signal.
    Exited(Option<i32>),
    TimedOut,
    Cancelled,
}

/// Wait for `tree`, stopping it when `deadline` passes or `cancelled()`
/// says so: graceful stop, then killed after `grace` (same path on every
/// OS). After a normal exit, leftovers in the tree are killed too.
pub fn supervise(
    tree: &mut Tree,
    deadline: Option<Instant>,
    cancelled: &dyn Fn() -> bool,
    grace: Duration,
) -> io::Result<Ended> {
    loop {
        if let Some(status) = tree.try_wait()? {
            tree.kill();
            return Ok(Ended::Exited(status.code()));
        }
        let ended = if cancelled() {
            Some(Ended::Cancelled)
        } else if deadline.is_some_and(|d| Instant::now() >= d) {
            Some(Ended::TimedOut)
        } else {
            None
        };
        if let Some(ended) = ended {
            tree.stop_then_kill(grace);
            return Ok(ended);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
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
