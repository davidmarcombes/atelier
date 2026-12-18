//! Running a job in the background and stopping it (unix only;
//! docs/jobs-spike.md §2). The job runs in `atelier __job-exec <id>`, a
//! child in its own process group with stdin from `/dev/null`, which takes
//! the job's lock and records its pid in `job.json` itself.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use super::spec::{JobResult, Outcome};
use super::stages::{self, GRACE};
use super::store::Runtime;
use crate::exec::{self, Signal};
use crate::{Error, IoContext, Result};

/// How long `run --detach` waits for the child to take the job's lock.
const START_TIMEOUT: Duration = Duration::from_secs(15);

/// Why detaching or cancelling isn't available on this platform.
pub const UNSUPPORTED: &str = "detached jobs and `cancel` need Linux or macOS; on Windows, run \
     jobs in the foreground (a later version may use a Job Object)";

/// Make TERM, INT and HUP set `flag` instead of killing the process, so the
/// running stage can stop its children and `finish` records `cancelled`.
pub fn catch_signals(flag: &Arc<AtomicBool>) {
    #[cfg(unix)]
    {
        use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
        for sig in [SIGTERM, SIGINT, SIGHUP] {
            let _ = signal_hook::flag::register(sig, Arc::clone(flag));
        }
    }
    #[cfg(not(unix))]
    let _ = flag;
}

/// Start `atelier __job-exec <id>` in the background and wait until it
/// holds the job's lock (or has already finished).
pub fn start(rt: &Runtime, id: &str) -> Result<u32> {
    if !cfg!(unix) {
        return Err(Error::Unsupported(UNSUPPORTED.into()));
    }
    let exe = std::env::current_exe().ctx(|| "finding the atelier binary".to_owned())?;
    let argv = vec![
        exe.display().to_string(),
        "__job-exec".to_owned(),
        id.to_owned(),
        "--repo".to_owned(),
        rt.root.display().to_string(),
    ];
    let log = rt.file(id, "exec.log");
    let pid = exec::spawn_detached(&rt.root, &argv, &[], &log)
        .ctx(|| "starting the job in the background".to_owned())?;
    let until = Instant::now() + START_TIMEOUT;
    while Instant::now() < until {
        if rt.held(id) || rt.load_result(id)?.is_some() {
            return Ok(pid);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err(Error::Environment(format!(
        "job {id} did not start within {}s; see {}",
        START_TIMEOUT.as_secs(),
        log.display()
    )))
}

/// Cancel a job: TERM to its process, which kills the agent or gates, runs
/// `finish` and records `cancelled`. If it hasn't finished after the grace
/// period, KILL its process groups and finish it here.
pub fn cancel(rt: &Runtime, id: &str) -> Result<JobResult> {
    if !cfg!(unix) {
        return Err(Error::Unsupported(UNSUPPORTED.into()));
    }
    if let Some(r) = rt.load_result(id)? {
        return Ok(r);
    }
    let job = rt.load_job(id)?;
    if rt.held(id) {
        if let Some(pid) = job.pid {
            let _ = exec::signal(pid, Signal::Term);
        }
        let until = Instant::now() + GRACE + Duration::from_secs(20);
        while Instant::now() < until {
            if let Some(r) = rt.load_result(id)? {
                return Ok(r);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let job = rt.load_job(id)?;
        if let Some(agent) = job.agent_pid {
            let _ = exec::signal_group(agent, Signal::Kill);
        }
        if let Some(pid) = job.pid {
            if job.spec.detach {
                let _ = exec::signal_group(pid, Signal::Kill);
            } else {
                let _ = exec::signal(pid, Signal::Kill);
            }
        }
        let until = Instant::now() + Duration::from_secs(5);
        while rt.held(id) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    let Some(_lock) = rt.lock(id)? else {
        return Err(Error::Environment(format!(
            "job {id} is still running after SIGKILL; check its pid in job.json"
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
