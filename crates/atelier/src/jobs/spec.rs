//! What a job is: its request ([`JobSpec`]), its live record (`job.json`,
//! [`Job`]), its outcome (`result.json`, [`JobResult`]) and the runtime
//! events (docs/runtime-spec.md). Pure data; no I/O.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::usage::Usage;

/// Schema version of every runtime file.
pub const V: u32 = 1;

/// What `atelier run` was asked to do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobSpec {
    /// The issue id or prefix as given.
    pub issue: String,
    pub harness: String,
    /// `--model`; `None` means the harness's `default_model`.
    pub model: Option<String>,
    /// Revision to start from; `None` means `[jobs] base`, else `main`.
    pub base: Option<String>,
    /// Absolute path of `--prompt-file`.
    pub prompt_file: Option<String>,
    pub policy: Option<String>,
    pub keep_workspace: bool,
    pub detach: bool,
    /// A revision job (`atelier revise`): the workspace starts at the
    /// revised candidate's commit, while `base` stays the original base
    /// (docs/review-spec.md §5.2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revise: Option<Revise>,
    /// `--no-install`: a land the rule makes skips the install step.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_install: bool,
}

/// The candidate a revision job continues from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Revise {
    /// Its tree (recorded as `revises`).
    pub tree: String,
    /// The commit holding it, where the workspace starts.
    pub commit: String,
}

/// The stages of a job, in order (docs/atelier-spec.md, "run").
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Stage {
    Prepare,
    Prompt,
    Agent,
    Snapshot,
    Record,
    Gating,
    /// After gates passed: the issue waits for review; the rule may land it.
    Review,
    Finish,
}

impl Stage {
    pub fn as_str(self) -> &'static str {
        match self {
            Stage::Prepare => "prepare",
            Stage::Prompt => "prompt",
            Stage::Agent => "agent",
            Stage::Snapshot => "snapshot",
            Stage::Record => "record",
            Stage::Gating => "gating",
            Stage::Review => "review",
            Stage::Finish => "finish",
        }
    }
}

/// How a job ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Outcome {
    GatesPassed,
    GatesFailed,
    NoChange,
    Failed,
    Cancelled,
    /// Gates passed and the rule landed it (`auto` review mode).
    Landed,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::GatesPassed => "gates-passed",
            Outcome::GatesFailed => "gates-failed",
            Outcome::NoChange => "no-change",
            Outcome::Failed => "failed",
            Outcome::Cancelled => "cancelled",
            Outcome::Landed => "landed",
        }
    }

    /// Exit code of `run` and `wait` (docs/atelier-spec.md, "Exit codes").
    pub fn exit_code(self) -> i32 {
        match self {
            Outcome::GatesPassed | Outcome::Landed => 0,
            Outcome::GatesFailed => 7,
            Outcome::NoChange => 8,
            Outcome::Failed => 9,
            Outcome::Cancelled => 10,
        }
    }
}

/// Exit code of `wait` for a lost job (same as failed).
pub const LOST_EXIT: i32 = 9;
/// Exit code of `wait` when `--timeout` passes first (as `timeout(1)`).
pub const TIMEOUT_EXIT: i32 = 124;

/// `running` until `result.json` is written. `lost` is never stored: it is
/// a running job whose process is gone ([`super::store::Runtime::state`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    Running,
    Finished,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueInfo {
    pub id: String,
    pub short: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessInfo {
    pub name: String,
    /// `builtin`, `project` or `user`.
    pub source: String,
    /// The `harness` meta key, once the version is known.
    pub key: Option<String>,
    pub sandboxed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageRecord {
    pub stage: Stage,
    #[serde(with = "time::serde::rfc3339")]
    pub started: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub ended: Option<OffsetDateTime>,
    /// `None` while running.
    pub ok: Option<bool>,
    pub message: Option<String>,
}

/// `jobs/<id>/job.json`: the request and where the job is now. Written
/// atomically by the job's own process only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub v: u32,
    pub id: String,
    pub spec: JobSpec,
    /// Filled in by `prepare`.
    pub issue: Option<IssueInfo>,
    pub harness: HarnessInfo,
    /// The model asked for (`--model` or the harness default).
    pub model: String,
    /// Base commit id, once resolved.
    pub base: Option<String>,
    /// Absolute workspace path.
    pub workspace: String,
    /// Variables the job adds for its gates, and for an unsandboxed agent:
    /// the stack's `job_env` and the project's `[jobs] env`, resolved.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// The project's private paths, absolute here and `/`-separated, as
    /// `prepare` resolved them; the agent is denied them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub private_paths: Vec<String>,
    /// The process running the job (`atelier run` or `__job-exec`).
    pub pid: Option<u32>,
    /// The agent's process (and, on unix, process group) while it runs.
    pub agent_pid: Option<u32>,
    #[serde(with = "time::serde::rfc3339")]
    pub created: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated: OffsetDateTime,
    pub status: Status,
    pub stage: Stage,
    pub stages: Vec<StageRecord>,
    pub outcome: Option<Outcome>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candidate {
    pub tree: String,
    pub commit: String,
    pub change_id: String,
}

/// What the `gates` tool reported.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatesSummary {
    pub passed: bool,
    pub exit: Option<i32>,
    /// Gates whose outcome was `failed`, `timeout` or `error`, required or not.
    pub failed: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceInfo {
    pub path: String,
    pub kept: bool,
}

/// What the review stage found (docs/review-spec.md §4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewSummary {
    /// The review policy's mode: `human`, `shadow` or `auto`.
    pub mode: String,
    /// The rule's verdict, `auto` or `human`; null in `human` mode.
    pub verdict: Option<String>,
    pub reasons: Vec<String>,
    /// The rule landed it (outcome `landed`).
    pub landed: bool,
    /// The landed commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// Why the rule tried to land it and couldn't (`<kind>: <message>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_landed: Option<String>,
}

/// `jobs/<id>/result.json`: how the job ended. Written once, atomically.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobResult {
    pub v: u32,
    pub job: String,
    pub outcome: Outcome,
    /// The stage the job ended in.
    pub stage: Stage,
    /// Why it failed or was cancelled.
    pub reason: Option<String>,
    /// Issue short id.
    pub issue: Option<String>,
    pub candidate: Option<Candidate>,
    pub base: Option<String>,
    pub harness: Option<String>,
    pub model: String,
    pub usage: Usage,
    /// The agent's last message, from its harness's usage parser.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_message: Option<String>,
    /// Tool calls the agent was refused; absent when the parser can't tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_denials: Option<Vec<crate::usage::Denial>>,
    /// Agent wall-clock seconds.
    pub duration_s: Option<f64>,
    pub gates: Option<GatesSummary>,
    /// The review stage's verdict (docs/review-spec.md §4), when gates passed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<ReviewSummary>,
    /// The reviewer pass's answer (docs/review-spec.md §3.1), when it ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewer: Option<super::reviewer::Report>,
    pub workspace: WorkspaceInfo,
    /// One line for people and the manager agent.
    pub summary: String,
    /// Problems that didn't change the outcome (cleanup, `issues stop`).
    pub warnings: Vec<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub finished: OffsetDateTime,
}

/// One line of `events.jsonl`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub v: u32,
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    #[serde(flatten)]
    pub kind: EventKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum EventKind {
    JobStarted {
        job: String,
        issue: String,
        workspace: String,
        harness: String,
        model: String,
    },
    JobStage {
        job: String,
        stage: Stage,
    },
    CandidateRecorded {
        job: String,
        tree: String,
        group: String,
    },
    JobFinished {
        job: String,
        outcome: Outcome,
        stage: Stage,
        tree: Option<String>,
        message: Option<String>,
    },
    Warning {
        job: String,
        class: String,
        message: String,
    },
}

/// What `jobs` and `state.json` show for a job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Shown {
    Running,
    Lost,
    Finished(Outcome),
}

impl Shown {
    pub fn label(self) -> &'static str {
        match self {
            Shown::Running => "running",
            Shown::Lost => "lost",
            Shown::Finished(o) => o.as_str(),
        }
    }
}

/// A new job id: `YYYYMMDD-HHMMSS-xxxx` (UTC; `xxxx` four hex digits from
/// the clock and pid), matching `[a-z0-9-]{1,64}`. Callers retry on a
/// collision.
pub fn new_id(now: OffsetDateTime, salt: u32) -> String {
    let nanos = now.nanosecond();
    let mix = nanos ^ std::process::id().rotate_left(16) ^ salt.wrapping_mul(2_654_435_761);
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}-{:04x}",
        now.year(),
        u8::from(now.month()),
        now.day(),
        now.hour(),
        now.minute(),
        now.second(),
        mix & 0xffff
    )
}

/// Whether `s` is a valid job id (runtime-spec rule 8).
pub fn valid_id(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_valid_and_sortable() {
        let t = time::macros::datetime!(2026-12-18 09:30:02.5 UTC);
        let a = new_id(t, 0);
        assert!(a.starts_with("20261218-093002-"), "{a}");
        assert_eq!(a.len(), 20);
        assert!(valid_id(&a));
        assert_ne!(a, new_id(t, 1));
        assert!(!valid_id("Job 1"));
        assert!(!valid_id(""));
    }

    #[test]
    fn outcomes_and_events_serialize_as_documented() {
        assert_eq!(
            serde_json::to_value(Outcome::GatesPassed).unwrap(),
            "gates-passed"
        );
        let e = Event {
            v: V,
            at: time::macros::datetime!(2026-12-18 09:30:02 UTC),
            kind: EventKind::JobStage {
                job: "j".into(),
                stage: Stage::Gating,
            },
        };
        assert_eq!(
            serde_json::to_string(&e).unwrap(),
            r#"{"v":1,"at":"2026-12-18T09:30:02Z","type":"job-stage","job":"j","stage":"gating"}"#
        );
        let back: Event = serde_json::from_str(&serde_json::to_string(&e).unwrap()).unwrap();
        assert_eq!(back, e);
    }
}
