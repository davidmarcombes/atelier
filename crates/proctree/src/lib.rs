//! Process trees on every OS, behind one interface (ADR 0038): spawn a
//! child with everything it starts as one unit, stop it gracefully, kill
//! it, wait for it with a deadline, detach it. Used by `atelier` (agents,
//! jobs) and `gates` (gate commands).
//!
//! | Operation | Unix (Linux, macOS) | Windows |
//! |---|---|---|
//! | process tree | own process group | Job Object, assigned while the child is suspended |
//! | graceful stop | SIGTERM to the group | Ctrl-Break to the process group |
//! | force kill | SIGKILL to the group | `TerminateJobObject` |
//! | detach | new session (`setsid` in the child), stdin from null | `CREATE_NO_WINDOW \| CREATE_NEW_PROCESS_GROUP` in a named job |
//! | stop request to another process | SIGTERM | `<helper> __ctrl-break <pid>` |
//! | liveness | `kill(pid, 0)` | process handle + exit code |
//!
//! Decisions (grace periods, timeouts, outcomes, names) are the callers'.
//! Building the `Command` (program lookup, environment) is the callers'
//! too. The Windows calls are in the `winproc` crate, the only place with
//! `unsafe`.

use std::io;
use std::path::Path;
use std::process::{Child, Command, ExitStatus};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix as sys;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as sys;

/// A child and everything it starts, stoppable and killable as one.
#[derive(Debug)]
pub struct Tree {
    child: Child,
    sys: sys::Tree,
}

impl Tree {
    /// Spawn `cmd` as the root of a tree. On Windows the tree's Job Object is
    /// named `name` (if given) and kills the tree when this process dies.
    pub fn spawn(cmd: &mut Command, name: Option<&str>) -> io::Result<Tree> {
        let (child, sys) = sys::spawn_tree(cmd, name)?;
        Ok(Tree { child, sys })
    }

    pub fn id(&self) -> u32 {
        self.child.id()
    }

    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        self.child.try_wait()
    }

    /// Ask the tree to stop (SIGTERM / Ctrl-Break). Best effort.
    pub fn stop(&self) {
        let _ = self.sys.stop(self.child.id());
    }

    /// Kill whatever is left of the tree, then reap the root.
    pub fn kill(&mut self) {
        let _ = self.sys.kill(self.child.id());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    /// Stop the tree: graceful first, killed after `grace`.
    pub fn stop_then_kill(&mut self, grace: Duration) {
        self.stop();
        let until = Instant::now() + grace;
        while Instant::now() < until {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        self.kill();
    }
}

/// How a supervised tree ended.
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

/// A process started in the background. On Windows it holds the named Job
/// Object until the child has opened it itself (see [`adopt_detached`]);
/// drop it after that.
#[derive(Debug)]
pub struct Detached {
    pub pid: u32,
    _sys: sys::Detached,
}

/// Start `cmd` detached from this terminal: stdin from null, its own
/// session or console process group, its own Job Object `name` on Windows.
pub fn spawn_detached(cmd: &mut Command, name: &str) -> io::Result<Detached> {
    let (pid, sys) = sys::spawn_detached(cmd, name)?;
    Ok(Detached { pid, _sys: sys })
}

/// Called first thing in a detached process: unix starts a new session;
/// Windows opens (and keeps) the named Job Object, so it can still be
/// found after the parent exits.
pub fn adopt_detached(name: &str) -> io::Result<()> {
    sys::adopt_detached(name)
}

/// Make the graceful stop of this OS (SIGTERM, SIGINT, SIGHUP; Ctrl-C,
/// Ctrl-Break, console close) set `flag` instead of ending the process.
pub fn catch_stop(flag: &Arc<AtomicBool>) {
    sys::catch_stop(flag);
}

/// Ask process `pid` to stop. `detached` says whether it leads its own
/// process group (see [`spawn_detached`]). On Windows only a detached
/// process can be reached, through `helper`: a program that runs
/// [`ctrl_break`] when called as `<helper> __ctrl-break <pid>`. A
/// non-detached process on Windows needs another channel (a file, say).
pub fn request_stop(pid: u32, detached: bool, helper: &Path) -> io::Result<()> {
    sys::request_stop(pid, detached, helper)
}

/// What [`force_kill`] kills.
#[derive(Debug, Clone, Copy)]
pub struct Kill<'a> {
    /// The process itself, and the name of its Job Object (Windows) when
    /// it was started with [`spawn_detached`].
    pub pid: Option<u32>,
    pub tree: &'a str,
    pub detached: bool,
    /// A [`Tree`] it runs: its root pid and Job Object name.
    pub child_pid: Option<u32>,
    pub child_tree: &'a str,
}

/// Kill a process from outside: its own tree (if detached, else the
/// process alone) and the child tree it runs.
pub fn force_kill(k: &Kill<'_>) {
    sys::force_kill(k);
}

/// Whether `pid` is a running process. Pids are reused: prefer a lock file
/// held by the process to decide whether it is still running.
pub fn alive(pid: u32) -> bool {
    sys::alive(pid)
}

/// The body of `<helper> __ctrl-break <pid>` (Windows): join `pid`'s
/// console, ignoring the break ourselves, and send Ctrl-Break to its
/// process group. Unsupported elsewhere.
pub fn ctrl_break(pid: u32) -> io::Result<()> {
    sys::ctrl_break(pid)
}

/// What this machine can do: `(capability, Ok(how) | Err(why not))` for
/// `detach`, `cancel` and `process trees`.
pub fn capabilities() -> Vec<(&'static str, Result<String, String>)> {
    sys::capabilities()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn this_process_is_alive() {
        assert!(alive(std::process::id()));
    }

    #[test]
    fn capabilities_are_named() {
        let names: Vec<_> = capabilities().into_iter().map(|(n, _)| n).collect();
        assert_eq!(names, ["detach", "cancel", "process trees"]);
    }

    /// Not a real test: the child the timeout test runs (this test binary,
    /// filtered to this function), so no shell or OS tool is needed.
    #[test]
    #[ignore = "helper process for a_deadline_kills_the_tree"]
    fn sleeper_helper() {
        std::thread::sleep(Duration::from_secs(30));
    }

    fn sleeper() -> Command {
        let mut c = Command::new(std::env::current_exe().unwrap());
        c.args(["--ignored", "--exact", "tests::sleeper_helper"]);
        c.stdout(std::process::Stdio::null());
        c
    }

    #[test]
    fn a_deadline_kills_the_tree() {
        let mut t = Tree::spawn(&mut sleeper(), None).unwrap();
        let start = Instant::now();
        let ended = supervise(
            &mut t,
            Some(Instant::now() + Duration::from_millis(200)),
            &|| false,
            Duration::from_millis(200),
        )
        .unwrap();
        assert_eq!(ended, Ended::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(20));
        assert!(t.try_wait().unwrap().is_some());
    }
}
