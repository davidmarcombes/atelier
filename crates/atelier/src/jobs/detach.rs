//! Running a job in the background and cancelling one, on every OS
//! (ADR 0038; process details in [`crate::proc`]). A detached job runs in
//! `atelier __job-exec <id>`, which adopts its session or Job Object, takes
//! the job's lock and records its pid in `job.json` itself.
//!
//! Cancelling a job: write `jobs/<id>/cancel` (read by the job between
//! stages and while it waits for the agent or gates, so it works for
//! foreground jobs too), ask the job process to stop (SIGTERM, or Ctrl-Break
//! through `atelier __ctrl-break` on Windows), and after the grace period
//! always force-kill its trees (SIGKILL to the groups, `TerminateJobObject`)
//! and finish it here if it didn't.

use std::process::Command;
use std::time::{Duration, Instant};

use super::spec::{JobResult, Outcome};
use super::stages::{self, GRACE};
use super::store::Runtime;
use crate::proc;
use crate::{Error, IoContext, Result};

/// How long `run --detach` waits for the child to take the job's lock.
const START_TIMEOUT: Duration = Duration::from_secs(15);
/// How long `cancel` waits for the job to finish by itself.
const CANCEL_WAIT: Duration = Duration::from_secs(20);
/// The file that asks a job to cancel.
pub const CANCEL_FILE: &str = "cancel";

/// Start `atelier __job-exec <id>` in the background and wait until it
/// holds the job's lock (or has already finished).
pub fn start(rt: &Runtime, id: &str) -> Result<u32> {
    let exe = std::env::current_exe().ctx(|| "finding the atelier binary".to_owned())?;
    let log = rt.file(id, "exec.log");
    let out = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log)
        .ctx(|| format!("opening {}", log.display()))?;
    let err = out
        .try_clone()
        .ctx(|| format!("opening {}", log.display()))?;
    let mut cmd = Command::new(exe);
    cmd.arg("__job-exec")
        .arg(id)
        .arg("--repo")
        .arg(&rt.root)
        .current_dir(&rt.root)
        .stdout(out)
        .stderr(err);
    // Holds the Windows job handle until the child has opened it itself.
    let detached = proc::spawn_detached(&mut cmd, &proc::job_name(id))
        .ctx(|| "starting the job in the background".to_owned())?;
    let until = Instant::now() + START_TIMEOUT;
    while Instant::now() < until {
        if rt.held(id) || rt.load_result(id)?.is_some() {
            return Ok(detached.pid);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err(Error::Environment(format!(
        "job {id} did not start within {}s; see {}",
        START_TIMEOUT.as_secs(),
        log.display()
    )))
}

/// Cancel a job and return its result.
pub fn cancel(rt: &Runtime, id: &str) -> Result<JobResult> {
    if let Some(r) = rt.load_result(id)? {
        return Ok(r);
    }
    let job = rt.load_job(id)?;
    if rt.held(id) {
        let request = rt.file(id, CANCEL_FILE);
        std::fs::write(&request, b"").ctx(|| format!("writing {}", request.display()))?;
        if let Some(pid) = job.pid {
            // Best effort: the cancel file and the forced kill below don't
            // depend on it.
            let _ = proc::request_stop(pid, job.spec.detach);
        }
        let until = Instant::now() + GRACE + CANCEL_WAIT;
        while Instant::now() < until {
            if let Some(r) = rt.load_result(id)? {
                return Ok(r);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        // Whether or not the stop request arrived: kill.
        let job = rt.load_job(id)?;
        proc::force_kill(id, job.pid, job.agent_pid, job.spec.detach);
        // A foreground job on Windows keeps running once its agent is
        // killed: it sees the cancel file and finishes by itself.
        let until = Instant::now() + CANCEL_WAIT;
        while rt.held(id) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    let Some(_lock) = rt.lock(id)? else {
        let pid = job.pid.map_or_else(|| "?".to_owned(), |p| p.to_string());
        return Err(Error::Environment(format!(
            "job {id} is still running after being killed (pid {pid}); \
             stop that process, then run `atelier jobs clean`"
        )));
    };
    if let Some(r) = rt.load_result(id)? {
        return Ok(r);
    }
    let mut job = rt.load_job(id)?;
    Ok(stages::abandon(
        rt,
        &mut job,
        Outcome::Cancelled,
        "cancelled; the job's process did not finish by itself",
    ))
}
