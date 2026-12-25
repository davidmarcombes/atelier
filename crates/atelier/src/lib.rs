//! `atelier`: machine setup (`setup`) and project-level chores for workshop repositories (`init`,
//! `doctor`, `sync`) and agent jobs (`run`, `jobs`, `wait`, `logs`,
//! `cancel`, `status`). See `docs/atelier-spec.md`.
//!
//! It mostly orchestrates other tools. Every process is spawned through
//! [`exec`]; `ledger` and `issues` are called through their libraries.

pub mod cli;
pub mod config;
pub mod costs;
pub mod doctor;
pub mod exec;
pub mod harness;
pub mod install;
pub mod jobs;
pub mod merge;
pub mod plan;
pub mod proc;
pub mod profile;
pub mod project;
pub mod prompt;
pub mod review;
pub mod setup;
pub mod sync;
pub mod templates;
pub mod tools;
pub mod usage;

/// This binary's version, recorded in `.atelier/project.toml`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Every failure, by class. Each class has its own exit code (spec, "Exit
/// codes") and a hint saying what to run to fix it.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Required tools are missing or unusable (preflight).
    #[error("required tools are missing or broken: {}", .0.join(", "))]
    MissingTools(Vec<String>),

    #[error("{path} is not inside a jj or git repository")]
    NotARepo { path: String },

    /// The directory or repository is in a state atelier won't touch.
    #[error("{0}")]
    Environment(String),

    #[error("unknown stack `{name}` (available: {})", .available.join(", "))]
    UnknownStack {
        name: String,
        available: Vec<String>,
    },

    /// Adopt mode found zero or several matching stacks.
    #[error("{0}")]
    Detect(String),

    #[error("invalid stack profile `{name}`: {message}")]
    InvalidProfile { name: String, message: String },

    #[error("unknown harness `{name}` (available: {})", .available.join(", "))]
    UnknownHarness {
        name: String,
        available: Vec<String>,
    },

    #[error("invalid harness profile `{name}`: {message}")]
    InvalidHarness { name: String, message: String },

    /// No job matches, or several do.
    #[error("{0}")]
    UnknownJob(String),

    /// Not available on this machine; the message says why and what would
    /// make it work.
    #[error("{0}")]
    Unsupported(String),

    /// A program to run isn't installed (or not where its variable says).
    #[error("{detail} (needed by {needed_by})")]
    MissingProgram {
        program: String,
        needed_by: String,
        detail: String,
    },

    #[error("`{command}` failed with {status}{}", tail(.stderr))]
    CommandFailed {
        command: String,
        status: String,
        stderr: String,
    },

    /// `ledger` or `issues` (called as libraries) failed.
    #[error("`{command}` failed: {message}")]
    ToolFailed { command: String, message: String },

    #[error("{context}: {source}")]
    Io {
        context: String,
        source: std::io::Error,
    },

    /// A review command refused, or `land` stopped without landing
    /// (docs/review-spec.md): `why` is `not-eligible`, `conflict`,
    /// `gates-failed-after-rebase`, `rule-after-rebase` or `decided`.
    #[error("{message}")]
    Review { why: &'static str, message: String },
}

fn tail(stderr: &str) -> String {
    let lines: Vec<&str> = stderr.trim_end().lines().collect();
    if lines.is_empty() {
        String::new()
    } else {
        let start = lines.len().saturating_sub(8);
        format!(":\n{}", lines[start..].join("\n"))
    }
}

impl Error {
    /// Process exit code (spec, "Exit codes"). `1` is "doctor found errors"
    /// and `2` is a usage error (clap); neither is an `Error`.
    pub fn exit_code(&self) -> i32 {
        match self {
            Error::MissingTools(_) | Error::MissingProgram { .. } => 3,
            Error::NotARepo { .. }
            | Error::Environment(_)
            | Error::Io { .. }
            | Error::Unsupported(_) => 4,
            Error::UnknownStack { .. }
            | Error::Detect(_)
            | Error::InvalidProfile { .. }
            | Error::UnknownHarness { .. }
            | Error::InvalidHarness { .. }
            | Error::UnknownJob(_) => 5,
            Error::CommandFailed { .. } | Error::ToolFailed { .. } => 6,
            Error::Review { .. } => 11,
        }
    }

    /// Stable name of the class, used in `--json` output.
    pub fn kind(&self) -> &'static str {
        match self {
            Error::MissingTools(_) => "missing-tools",
            Error::MissingProgram { .. } => "missing-program",
            Error::NotARepo { .. } => "not-a-repo",
            Error::Environment(_) => "environment",
            Error::UnknownStack { .. } => "unknown-stack",
            Error::Detect(_) => "detect",
            Error::InvalidProfile { .. } => "invalid-profile",
            Error::UnknownHarness { .. } => "unknown-harness",
            Error::InvalidHarness { .. } => "invalid-harness",
            Error::UnknownJob(_) => "unknown-job",
            Error::Unsupported(_) => "unsupported",
            Error::CommandFailed { .. } => "command-failed",
            Error::ToolFailed { .. } => "tool-failed",
            Error::Io { .. } => "io",
            Error::Review { why, .. } => why,
        }
    }

    /// What to run or do next.
    pub fn hint(&self) -> String {
        match self {
            Error::MissingTools(_) => {
                "run `atelier doctor` for install hints, then retry".to_owned()
            }
            Error::NotARepo { .. } => {
                "run it inside a project, or pass --repo <path>; `atelier init` creates one"
                    .to_owned()
            }
            Error::Environment(_) => "see the message above".to_owned(),
            Error::UnknownStack { .. } => {
                "pass one of the available stacks with --stack; add your own under \
                 $XDG_CONFIG_HOME/atelier/stacks/<name>/"
                    .to_owned()
            }
            Error::Detect(_) => "pass --stack <name> to choose".to_owned(),
            Error::InvalidProfile { .. } => {
                "fix the profile (docs/atelier-spec.md, \"Stack profiles\")".to_owned()
            }
            Error::UnknownHarness { .. } => {
                "pass --harness <name> or set [jobs] harness in .atelier/project.toml; \
                 add profiles under .atelier/harnesses/"
                    .to_owned()
            }
            Error::InvalidHarness { .. } => "fix the profile (docs/harness-spec.md)".to_owned(),
            Error::UnknownJob(_) => "list jobs with `atelier jobs --all`".to_owned(),
            Error::Unsupported(_) => "see the message for what would make it work".to_owned(),
            Error::MissingProgram { program, .. } => format!(
                "install `{program}` (or set ATELIER_{}); `atelier doctor` checks every tool",
                program.to_ascii_uppercase().replace('-', "_")
            ),
            Error::CommandFailed { .. } | Error::ToolFailed { .. } => {
                "fix the cause shown above, then re-run; finished steps are skipped".to_owned()
            }
            Error::Io { .. } => "check the path and its permissions".to_owned(),
            Error::Review { why, .. } => match *why {
                // Not `revise`: a revision starts from the candidate on its
                // old base (docs/review-spec.md §5.2) and would conflict again.
                "conflict" => "`atelier reject <candidate> --reason ...`, then \
                               `atelier run <issue>`: a new job starts from the current tip"
                    .to_owned(),
                "gates-failed-after-rebase" => {
                    "the rebased change fails the gates: reject or revise it".to_owned()
                }
                "issue-busy" => "`atelier review` lists what waits; `atelier jobs` what runs; \
                                 `issues stop <issue>` if nothing is on it"
                    .to_owned(),
                _ => "see `atelier review show <candidate>`".to_owned(),
            },
        }
    }
}

/// Attach a context message to an I/O error.
pub(crate) trait IoContext<T> {
    fn ctx(self, context: impl FnOnce() -> String) -> Result<T>;
}

impl<T> IoContext<T> for std::io::Result<T> {
    fn ctx(self, context: impl FnOnce() -> String) -> Result<T> {
        self.map_err(|source| Error::Io {
            context: context(),
            source,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A conflicting candidate is redone by a new job on the current tip:
    /// `revise` would start from its old base and conflict again.
    #[test]
    fn the_conflict_hint_says_reject_then_run() {
        let e = Error::Review {
            why: "conflict",
            message: String::new(),
        };
        let hint = e.hint();
        assert!(
            hint.contains("atelier reject") && hint.contains("atelier run"),
            "{hint}"
        );
        assert!(!hint.contains("revise"), "{hint}");
    }
}
