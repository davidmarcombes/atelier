//! Process control for jobs, on top of the `proctree` crate (ADR 0038),
//! which holds the OS-specific code. Here: atelier's names for a job's
//! process trees, and atelier's errors.

use std::path::PathBuf;

pub use proctree::{
    Detached, Ended, Tree, adopt_detached, alive, capabilities, catch_stop, ctrl_break,
    spawn_detached, supervise,
};

/// The name of a job's Job Objects on Windows (`Local\<name>`): the whole
/// detached job, and the agent or gates it is running.
pub fn job_name(job_id: &str) -> String {
    format!("atelier-{job_id}")
}

pub fn child_name(job_id: &str) -> String {
    format!("atelier-{job_id}-child")
}

/// The `__ctrl-break` helper on Windows: this binary.
fn helper() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("atelier"))
}

/// Ask job process `pid` to stop. `detached` says whether it leads its own
/// process group (a detached job); a foreground job on Windows can't be
/// reached this way and relies on the job's cancel file.
pub fn request_stop(pid: u32, detached: bool) -> std::io::Result<()> {
    proctree::request_stop(pid, detached, &helper())
}

/// Kill a job outright: its own process tree (detached) and the agent or
/// gates it runs. `pid` and `child_pid` come from `job.json`.
pub fn force_kill(job_id: &str, pid: Option<u32>, child_pid: Option<u32>, detached: bool) {
    proctree::force_kill(&proctree::Kill {
        pid,
        tree: &job_name(job_id),
        detached,
        child_pid,
        child_tree: &child_name(job_id),
    });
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
}
