//! OS-specific process handling behind one interface (ADR 0038). Spawning
//! itself stays in `exec`, which builds the `Command` and hands it here.
//!
//! | Operation | Unix (Linux, macOS) | Windows |
//! |---|---|---|
//! | process tree | own process group | Job Object, assigned while the child is suspended |
//! | graceful stop | SIGTERM to the group | Ctrl-Break to the process group |
//! | force kill | SIGKILL to the group | `TerminateJobObject` |
//! | detach | new session (`setsid` in the child), stdin from null | `CREATE_NO_WINDOW \| CREATE_NEW_PROCESS_GROUP` in a named job |
//! | stop request to another process | SIGTERM | `atelier __ctrl-break <pid>` |
//! | liveness | `kill(pid, 0)` | process handle + exit code |
//!
//! Decisions (grace periods, timeouts, outcomes) are the callers'. The
//! Windows calls are in the `winproc` crate, the only place with `unsafe`.

use std::io;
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

/// The name of a job's Job Objects on Windows (`Local\<name>`): the whole
/// detached job, and the agent or gates it is running.
pub fn job_name(job_id: &str) -> String {
    format!("atelier-{job_id}")
}

pub fn child_name(job_id: &str) -> String {
    format!("atelier-{job_id}-child")
}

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

/// A process started in the background. On Windows it holds the job's
/// named Job Object until the child has opened it itself (see
/// [`adopt_detached`]); drop it after that.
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
/// Windows opens (and keeps) the job's named Job Object, so `cancel` can
/// still find it after the parent exits.
pub fn adopt_detached(name: &str) -> io::Result<()> {
    sys::adopt_detached(name)
}

/// Make the graceful stop of this OS (SIGTERM, SIGINT, SIGHUP; Ctrl-C,
/// Ctrl-Break, console close) set `flag` instead of ending the process.
pub fn catch_stop(flag: &Arc<AtomicBool>) {
    sys::catch_stop(flag);
}

/// Ask process `pid` (a job process) to stop. `detached` says whether it
/// leads its own process group (a detached job); a foreground job on
/// Windows can't be reached this way and relies on the job's cancel file.
pub fn request_stop(pid: u32, detached: bool) -> io::Result<()> {
    sys::request_stop(pid, detached)
}

/// Kill a job outright: its own process tree (detached) and the agent or
/// gates it runs. `pid` and `child_pid` come from `job.json`.
pub fn force_kill(job_id: &str, pid: Option<u32>, child_pid: Option<u32>, detached: bool) {
    sys::force_kill(job_id, pid, child_pid, detached);
}

/// Whether `pid` is a running process. Liveness of a *job* is its lock
/// file, not this: pids are reused.
pub fn alive(pid: u32) -> bool {
    sys::alive(pid)
}

/// The body of `atelier __ctrl-break <pid>` (Windows): join `pid`'s console,
/// ignoring the break ourselves, and send Ctrl-Break to its process group.
pub fn ctrl_break(pid: u32) -> io::Result<()> {
    sys::ctrl_break(pid)
}

/// What this machine can do, for `atelier doctor`: `(capability, Ok(how) |
/// Err(why not))`.
pub fn capabilities() -> Vec<(&'static str, Result<String, String>)> {
    sys::capabilities()
}

/// `Error::Unsupported` naming why `command` can't work here, when
/// capability `what` (a name from [`capabilities`]) is unavailable.
pub fn require(what: &str, command: &str) -> crate::Result<()> {
    match capabilities().into_iter().find(|(name, _)| *name == what) {
        Some((_, Err(why))) => Err(crate::Error::Unsupported(format!(
            "`{command}` is unavailable on this machine: {why} \
             (`atelier doctor` shows what works here)"
        ))),
        _ => Ok(()),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn job_object_names_are_short_and_distinct() {
        let id = "20261218-154123-3b24";
        assert_eq!(job_name(id), "atelier-20261218-154123-3b24");
        assert_ne!(job_name(id), child_name(id));
        assert!(child_name(id).len() < 64);
    }

    #[test]
    fn capabilities_available_here_are_required_without_error() {
        for (name, cap) in capabilities() {
            assert_eq!(require(name, "x").is_ok(), cap.is_ok(), "{name}");
        }
        assert!(require("no such capability", "x").is_ok());
    }

    #[test]
    fn this_process_is_alive() {
        assert!(alive(std::process::id()));
    }
}
