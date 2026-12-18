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
use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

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
    let Some((program_name, rest)) = argv.split_first() else {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "empty command"));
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

// ------------------------------------------------------------ supervised runs

/// A long-running child whose output goes to files: an agent, the gates.
/// On unix it gets its own process group, so the whole tree can be killed.
#[derive(Debug, Clone, Copy)]
pub struct Spawn<'a> {
    pub dir: &'a Path,
    /// `argv[0]` is mapped through [`program`].
    pub argv: &'a [String],
    pub env: &'a [(String, String)],
    /// Variables to remove: `NAME`, or `PREFIX*` for every name with that prefix.
    pub env_remove: &'a [String],
    /// File fed to stdin; `None` is `/dev/null`.
    pub stdin: Option<&'a Path>,
    /// Appended to. `stdout` and `stderr` may be the same file.
    pub stdout: &'a Path,
    pub stderr: &'a Path,
}

fn append(path: &Path) -> io::Result<File> {
    OpenOptions::new().create(true).append(true).open(path)
}

/// Start `s` without waiting. See [`supervise`].
pub fn spawn_supervised(s: &Spawn<'_>) -> io::Result<Child> {
    let Some((name, rest)) = s.argv.split_first() else {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "empty command"));
    };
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
    let mut cmd = Command::new(program(name));
    cmd.args(rest)
        .current_dir(s.dir)
        .stdin(stdin)
        .stdout(out)
        .stderr(err);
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
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        cmd.process_group(0);
    }
    cmd.spawn()
}

/// How a supervised child ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    /// Exit code; `None` when killed by a signal.
    Exited(Option<i32>),
    TimedOut,
    Cancelled,
}

/// Wait for `child`, killing its whole tree when `deadline` passes or
/// `cancel` becomes true: on unix TERM to its process group, then KILL
/// after `grace`; on Windows `taskkill /T /F`.
pub fn supervise(
    child: &mut Child,
    deadline: Option<Instant>,
    cancel: &AtomicBool,
    grace: Duration,
) -> io::Result<Ended> {
    loop {
        if let Some(status) = child.try_wait()? {
            // Leftovers the agent started in its group go with it.
            #[cfg(unix)]
            let _ = signal_group(child.id(), Signal::Kill);
            return Ok(Ended::Exited(status.code()));
        }
        let ended = if cancel.load(Ordering::SeqCst) {
            Some(Ended::Cancelled)
        } else if deadline.is_some_and(|d| Instant::now() >= d) {
            Some(Ended::TimedOut)
        } else {
            None
        };
        if let Some(ended) = ended {
            kill_tree(child, grace);
            return Ok(ended);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Kill `child` and everything it started, then reap it.
pub fn kill_tree(child: &mut Child, grace: Duration) {
    #[cfg(unix)]
    {
        let _ = signal_group(child.id(), Signal::Term);
        let until = Instant::now() + grace;
        while Instant::now() < until {
            if matches!(child.try_wait(), Ok(Some(_))) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = signal_group(child.id(), Signal::Kill);
    }
    #[cfg(windows)]
    {
        let _ = grace;
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &child.id().to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Signals atelier sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    Term,
    Kill,
}

#[cfg(unix)]
fn rustix_pid(pid: u32) -> io::Result<rustix::process::Pid> {
    i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, format!("bad pid {pid}")))
}

#[cfg(unix)]
fn rustix_signal(sig: Signal) -> rustix::process::Signal {
    match sig {
        Signal::Term => rustix::process::Signal::TERM,
        Signal::Kill => rustix::process::Signal::KILL,
    }
}

/// Send `sig` to process `pid`.
pub fn signal(pid: u32, sig: Signal) -> io::Result<()> {
    #[cfg(unix)]
    {
        rustix::process::kill_process(rustix_pid(pid)?, rustix_signal(sig)).map_err(io::Error::from)
    }
    #[cfg(not(unix))]
    {
        let _ = (pid, sig);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "signals need unix",
        ))
    }
}

/// Send `sig` to the process group `pgid`.
pub fn signal_group(pgid: u32, sig: Signal) -> io::Result<()> {
    #[cfg(unix)]
    {
        rustix::process::kill_process_group(rustix_pid(pgid)?, rustix_signal(sig))
            .map_err(io::Error::from)
    }
    #[cfg(not(unix))]
    {
        let _ = (pgid, sig);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "signals need unix",
        ))
    }
}

/// Start `argv` (its `argv[0]` used as is, not through [`program`]) in its
/// own process group, stdin from `/dev/null`, output appended to `log`, and
/// don't wait for it. Unix only: it survives the terminal closing
/// (docs/jobs-spike.md §2).
pub fn spawn_detached(
    dir: &Path,
    argv: &[String],
    env: &[(String, String)],
    log: &Path,
) -> io::Result<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        let Some((name, rest)) = argv.split_first() else {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "empty command"));
        };
        let out = append(log)?;
        let child = Command::new(name)
            .args(rest)
            .current_dir(dir)
            .envs(env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::null())
            .stdout(out.try_clone()?)
            .stderr(out)
            .process_group(0)
            .spawn()?;
        Ok(child.id())
    }
    #[cfg(not(unix))]
    {
        let _ = (dir, argv, env, log);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "detaching needs unix",
        ))
    }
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
