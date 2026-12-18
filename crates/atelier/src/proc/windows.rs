//! Windows: Job Objects and console control events, through `winproc`.

use std::io;
use std::os::windows::process::CommandExt as _;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use winproc::{CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, CREATE_SUSPENDED, Job};

/// Exit code given to processes killed through their job.
const KILLED: u32 = 137;

#[derive(Debug)]
pub struct Tree {
    job: Job,
}

#[derive(Debug)]
pub struct Detached {
    _job: Job,
}

/// Spawn suspended, put the child in a fresh job, then let it run: it
/// can't start anything outside the job.
fn spawn_in_job(
    cmd: &mut Command,
    flags: u32,
    name: Option<&str>,
    kill_on_close: bool,
) -> io::Result<(Child, Job)> {
    let mut child = cmd.creation_flags(flags | CREATE_SUSPENDED).spawn()?;
    let job = match Job::create(name, kill_on_close)
        .and_then(|job| job.assign(&child).map(|()| job))
        .and_then(|job| winproc::resume_process(child.id()).map(|()| job))
    {
        Ok(job) => job,
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
    };
    Ok((child, job))
}

pub fn spawn_tree(cmd: &mut Command, name: Option<&str>) -> io::Result<(Child, Tree)> {
    // Its own console process group, so Ctrl-Break reaches it alone; its
    // job dies with this process (kill on close).
    let (child, job) = spawn_in_job(cmd, CREATE_NEW_PROCESS_GROUP, name, true)?;
    Ok((child, Tree { job }))
}

impl Tree {
    #[allow(clippy::unused_self)] // same interface as unix, where the tree is the group
    pub fn stop(&self, root: u32) -> io::Result<()> {
        winproc::send_ctrl_break(root)
    }

    pub fn kill(&self, _root: u32) -> io::Result<()> {
        self.job.terminate(KILLED)
    }
}

/// A hidden console of its own (`CREATE_NO_WINDOW`; `DETACHED_PROCESS` would
/// have none, and no console means no Ctrl-Break), its own process group,
/// and a named job that outlives this process.
pub fn spawn_detached(cmd: &mut Command, name: &str) -> io::Result<(u32, Detached)> {
    // Otherwise the child keeps our stdout pipe open (see winproc).
    winproc::disinherit_std_handles()?;
    cmd.stdin(Stdio::null());
    let (child, job) = spawn_in_job(
        cmd,
        CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP,
        Some(name),
        false,
    )?;
    Ok((child.id(), Detached { _job: job }))
}

pub fn adopt_detached(name: &str) -> io::Result<()> {
    // Keep a handle for the life of the process, so the name stays
    // resolvable for `cancel`.
    let job = Job::open(name)?;
    std::mem::forget(job);
    Ok(())
}

pub fn catch_stop(flag: &Arc<AtomicBool>) {
    // The handler needs a flag that lives as long as the process.
    let flag: &'static Arc<AtomicBool> = Box::leak(Box::new(Arc::clone(flag)));
    let _ = winproc::on_ctrl(flag);
}

/// A detached job leads its own process group on its own hidden console:
/// a helper process joins that console and sends Ctrl-Break. A foreground
/// job shares the user's console without leading a group; it gets the
/// cancel file only.
pub fn request_stop(pid: u32, detached: bool) -> io::Result<()> {
    if !detached {
        return Ok(());
    }
    let exe = std::env::current_exe()?;
    let status = Command::new(exe)
        .args(["__ctrl-break", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "could not send Ctrl-Break to job process {pid} ({status})"
        )))
    }
}

pub fn force_kill(job_id: &str, _pid: Option<u32>, _child_pid: Option<u32>, detached: bool) {
    if detached && let Ok(job) = Job::open(&super::job_name(job_id)) {
        let _ = job.terminate(KILLED);
    }
    if let Ok(job) = Job::open(&super::child_name(job_id)) {
        let _ = job.terminate(KILLED);
    }
}

pub fn alive(pid: u32) -> bool {
    winproc::alive(pid)
}

pub fn ctrl_break(pid: u32) -> io::Result<()> {
    // Joining the job's console makes us a target of its events too: ignore
    // the break before sending it.
    static IGNORED: AtomicBool = AtomicBool::new(false);
    winproc::on_ctrl(&IGNORED)?;
    winproc::attach_console(pid)?;
    winproc::send_ctrl_break(pid)
}

pub fn capabilities() -> Vec<(&'static str, Result<String, String>)> {
    let jobs = Job::create(None, true).map(drop);
    let job_objects = |what: &str| match &jobs {
        Ok(()) => Ok(what.to_owned()),
        Err(e) => Err(format!(
            "Job Objects are unavailable ({e}); they need Windows 8 or later"
        )),
    };
    vec![
        (
            "detach",
            job_objects("hidden console, own process group, named Job Object"),
        ),
        (
            "cancel",
            job_objects("Ctrl-Break to the job, TerminateJobObject after the grace period"),
        ),
        (
            "process trees",
            job_objects("Job Objects; timeouts terminate the whole job"),
        ),
    ]
}
