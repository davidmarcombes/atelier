//! The only place that spawns processes. Every command that changes
//! something goes through [`Runner::run`] and is recorded (for
//! `.atelier/init.log`); read-only probes go through [`Runner::probe`].
//! Calls into the `ledger` and `issues` libraries are recorded with
//! [`Runner::record_library`] as the CLI command they stand for.
//!
//! Commands are argv vectors, never shell strings. `argv[0]` is the tool's
//! logical name (`jj`, `mise`, `git-bug`); [`program`] maps it to what is
//! actually run.

use std::ffi::OsString;
use std::path::Path;
use std::process::{Command, Stdio};

use serde::Serialize;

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

/// The program to run for a logical tool name: `$ATELIER_<NAME>` (upper
/// case, `-` → `_`) if set, then for git-bug `$ISSUES_GIT_BUG` (the
/// variable the issues library reads), else the name itself, looked up on
/// `PATH`.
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
}

impl Runner {
    pub fn new() -> Runner {
        Runner::default()
    }

    /// Everything run so far, in order.
    pub fn records(&self) -> &[Record] {
        &self.records
    }

    /// Run a read-only command (a check). Not recorded. A program that
    /// can't be started is an `Err` (usually `NotFound`).
    pub fn probe(&self, dir: &Path, argv: &[String]) -> std::io::Result<Outcome> {
        spawn(dir, argv, &[])
    }

    /// [`Runner::probe`] with extra environment variables.
    pub fn probe_env(
        &self,
        dir: &Path,
        argv: &[String],
        env: &[(&str, &str)],
    ) -> std::io::Result<Outcome> {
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

fn spawn(dir: &Path, argv: &[String], env: &[(&str, &str)]) -> std::io::Result<Outcome> {
    let Some((program_name, rest)) = argv.split_first() else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "empty command",
        ));
    };
    let out = Command::new(program(program_name))
        .args(rest)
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

#[cfg(test)]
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
    fn failed_commands_are_recorded_then_reported() {
        let mut r = Runner::new();
        let dir = std::env::temp_dir();
        let err = r
            .run(&dir, &argv(&["atelier-no-such-program-xyz"]))
            .err()
            .map(|e| e.kind());
        assert_eq!(err, Some("command-failed"));
        assert_eq!(r.records().len(), 1);
        assert_eq!(r.records()[0].exit, None);
        r.record_library(&argv(&["ledger", "init", "--machine", "m"]), true);
        assert_eq!(r.records()[1].command, "ledger init --machine m");
        assert_eq!(r.records()[1].exit, Some(0));
    }
}
