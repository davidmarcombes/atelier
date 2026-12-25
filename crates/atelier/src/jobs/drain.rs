//! `atelier drain` (docs/atelier-spec.md §8, "drain"): run ready issues one
//! at a time, each as an ordinary foreground job (the same path as `atelier
//! run`) from the base's current tip, until a candidate waits for a human,
//! a job doesn't pass its gates, or nothing is ready.

use std::path::Path;

use serde::Serialize;

use super::spec::{JobResult, Outcome};
use super::{Request, create, execute};
use crate::{Error, Result};

/// What `drain` was given.
#[derive(Debug, Clone, Default)]
pub struct DrainRequest {
    /// Most jobs to run; `None`: until something stops it.
    pub limit: Option<usize>,
    pub harness: Option<String>,
    pub model: Option<String>,
    pub policy: Option<String>,
    /// Skip the install step after each land the rule makes.
    pub no_install: bool,
}

/// Why `drain` stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Stop {
    /// No ready issue left that this drain hasn't run.
    Empty,
    /// `--limit` jobs ran.
    Limit,
    /// The last job's candidate waits for a human decision.
    Review,
    /// The last job ended `gates-failed`, `no-change`, `failed` or
    /// `cancelled`.
    Job,
}

impl Stop {
    pub fn as_str(self) -> &'static str {
        match self {
            Stop::Empty => "empty",
            Stop::Limit => "limit",
            Stop::Review => "review",
            Stop::Job => "job",
        }
    }
}

/// What `drain` did.
#[derive(Debug, Clone, Serialize)]
pub struct Drained {
    pub jobs: Vec<JobResult>,
    pub stopped: Stop,
    /// Issues skipped because `run` refused them (`issue-busy`).
    pub skipped: Vec<String>,
}

impl Drained {
    /// 0 when it stopped for review, an empty queue or the limit; else the
    /// last job's exit code.
    pub fn exit_code(&self) -> i32 {
        match (self.stopped, self.jobs.last()) {
            (Stop::Job, Some(r)) => r.outcome.exit_code(),
            _ => 0,
        }
    }
}

/// The next ready issue (by `issues ready` order) not in `done`.
fn next_ready(root: &Path, done: &[String]) -> Result<Option<String>> {
    let api = crate::doctor::issues_api(root);
    let graph = api.load().map_err(|e| Error::ToolFailed {
        command: "issues ready".into(),
        message: e.to_string(),
    })?;
    Ok(graph
        .ready(None)
        .into_iter()
        .map(|i| i.id.clone())
        .find(|id| !done.contains(id)))
}

/// Run ready issues one at a time. `progress` gets `(class, message)` as
/// for a foreground `run`, plus class `drain` before each job.
pub fn drain(root: &Path, req: &DrainRequest, progress: &dyn Fn(&str, &str)) -> Result<Drained> {
    let mut jobs = Vec::new();
    let mut done: Vec<String> = Vec::new();
    let mut skipped = Vec::new();
    let stopped = loop {
        if req.limit.is_some_and(|n| jobs.len() >= n) {
            break Stop::Limit;
        }
        let Some(issue) = next_ready(root, &done)? else {
            break Stop::Empty;
        };
        done.push(issue.clone());
        let request = Request {
            issue: issue.clone(),
            harness: req.harness.clone(),
            model: req.model.clone(),
            policy: req.policy.clone(),
            no_install: req.no_install,
            ..Request::default()
        };
        let (rt, harness, mut job) = match create(root, &request) {
            Ok(x) => x,
            Err(e) if e.kind() == "issue-busy" => {
                progress("drain", &format!("skipping {}: {e}", short(&issue)));
                skipped.push(short(&issue).to_owned());
                continue;
            }
            Err(e) => return Err(e),
        };
        progress(
            "drain",
            &format!("issue {} (job {})", short(&issue), job.id),
        );
        // As `atelier run`: once per project and harness on the terminal;
        // every job logs it, and `atelier doctor` lists it.
        if !harness.sandboxed() && rt.first_notice(&format!("unsandboxed-{}", harness.name)) {
            progress(
                "unsandboxed",
                &format!(
                    "worker is NOT sandboxed: harness `{}` has an empty sandbox.wrap \
                     (shown once for this project; `atelier doctor` lists it)",
                    harness.name
                ),
            );
        }
        let result = execute(&rt, &harness, &mut job, progress)?;
        let outcome = result.outcome;
        jobs.push(result);
        match outcome {
            Outcome::Landed => {}
            Outcome::GatesPassed => break Stop::Review,
            Outcome::GatesFailed | Outcome::NoChange | Outcome::Failed | Outcome::Cancelled => {
                break Stop::Job;
            }
        }
    };
    Ok(Drained {
        jobs,
        stopped,
        skipped,
    })
}

fn short(id: &str) -> &str {
    id.get(..7).unwrap_or(id)
}
