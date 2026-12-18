//! Unix: process groups and signals, through rustix and signal-hook (no
//! `unsafe` in this crate).

use std::io;
use std::os::unix::process::CommandExt as _;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use rustix::process::{Pid, Signal};

#[derive(Debug)]
pub struct Tree;

#[derive(Debug)]
pub struct Detached;

fn pid(raw: u32) -> io::Result<Pid> {
    i32::try_from(raw)
        .ok()
        .and_then(Pid::from_raw)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, format!("bad pid {raw}")))
}

fn group(raw: u32, sig: Signal) -> io::Result<()> {
    rustix::process::kill_process_group(pid(raw)?, sig).map_err(io::Error::from)
}

fn one(raw: u32, sig: Signal) -> io::Result<()> {
    rustix::process::kill_process(pid(raw)?, sig).map_err(io::Error::from)
}

pub fn spawn_tree(cmd: &mut Command, _name: Option<&str>) -> io::Result<(Child, Tree)> {
    cmd.process_group(0);
    Ok((cmd.spawn()?, Tree))
}

// Same interface as Windows, where the tree is a Job Object; here the
// group's id is the root's pid, so `self` carries nothing.
#[allow(clippy::unused_self)]
impl Tree {
    /// SIGTERM to the group (its id is the root's pid).
    pub fn stop(&self, root: u32) -> io::Result<()> {
        group(root, Signal::TERM)
    }

    /// SIGKILL to the group: the root and any leftovers.
    pub fn kill(&self, root: u32) -> io::Result<()> {
        group(root, Signal::KILL)
    }
}

/// No process group here: the child calls `setsid` itself
/// ([`adopt_detached`]), which a group leader may not do.
pub fn spawn_detached(cmd: &mut Command, _name: &str) -> io::Result<(u32, Detached)> {
    let child = cmd.stdin(Stdio::null()).spawn()?;
    Ok((child.id(), Detached))
}

pub fn adopt_detached(_name: &str) -> io::Result<()> {
    rustix::process::setsid()
        .map(|_| ())
        .map_err(io::Error::from)
}

pub fn catch_stop(flag: &Arc<AtomicBool>) {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    for sig in [SIGTERM, SIGINT, SIGHUP] {
        let _ = signal_hook::flag::register(sig, Arc::clone(flag));
    }
}

pub fn request_stop(pid: u32, _detached: bool) -> io::Result<()> {
    one(pid, Signal::TERM)
}

pub fn force_kill(_job_id: &str, pid: Option<u32>, child_pid: Option<u32>, detached: bool) {
    if let Some(c) = child_pid {
        let _ = group(c, Signal::KILL);
    }
    if let Some(p) = pid {
        // A detached job leads its own session and group; a foreground one
        // shares the terminal's group, so only its own process is killed.
        let _ = if detached {
            group(p, Signal::KILL)
        } else {
            one(p, Signal::KILL)
        };
    }
}

pub fn alive(raw: u32) -> bool {
    pid(raw).is_ok_and(|p| rustix::process::test_kill_process(p).is_ok())
}

pub fn ctrl_break(_pid: u32) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "`__ctrl-break` is the Windows stop request; unix uses SIGTERM",
    ))
}

pub fn capabilities() -> Vec<(&'static str, Result<String, String>)> {
    vec![
        (
            "detach",
            Ok("new session (setsid), stdin from /dev/null".to_owned()),
        ),
        (
            "cancel",
            Ok("SIGTERM to the job, SIGKILL to its groups after the grace period".to_owned()),
        ),
        (
            "process trees",
            Ok("process groups; timeouts kill the whole group".to_owned()),
        ),
    ]
}
