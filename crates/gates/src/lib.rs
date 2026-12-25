//! `gates`: runs a policy of checks against a candidate tree and attests
//! each result to the ledger. See `docs/gates-spec.md`.
//!
//! - [`format`](mod@format): `.atelier/gates.toml` as Rust types (and its JSON Schema).
//! - [`check`]: what `gates check` validates.
//! - [`source`]: reading trees from git (policy from the base, the diff).
//! - [`run`]: `gates run`: tree check, policy, gates in order, attest.
//! - [`builtin`]: `tests-touched` and `gates-config`; [`rusttests`]: where
//!   a Rust file keeps its tests, for `tests-touched`.
//! - [`env`](mod@env), [`logcap`], [`hash`], [`glob`]: the pieces `run` is made of.

pub mod builtin;
pub mod check;
pub mod cli;
pub mod env;
pub mod format;
pub mod glob;
pub mod hash;
pub mod logcap;
pub mod run;
pub mod rusttests;
pub mod source;

/// This binary's version (part of the `gates-config` definition hash).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// A gates error: nothing about the candidate, something kept `gates` from
/// judging it. Every class exits with 2 (docs/gates-spec.md, "Exit codes").
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// `.atelier/gates.toml` can't be read or is invalid.
    #[error("{0}")]
    Config(String),

    /// The workspace isn't at the candidate's tree.
    #[error(
        "the workspace's tree {workspace} is not the candidate {candidate}: \
         the workspace changed after the candidate was made"
    )]
    TreeMismatch {
        workspace: String,
        candidate: String,
    },

    /// No base commit to read the policy from.
    #[error("{0}")]
    NoBase(String),

    /// `ledger record` hasn't seen the candidate: nothing to attest to.
    #[error("candidate {0} is not recorded in the ledger; run `ledger record` first")]
    NotRecorded(String),

    /// Reading git objects failed.
    #[error("{0}")]
    Git(String),

    /// A ledger call failed (attesting, reading events).
    #[error("ledger: {0}")]
    Ledger(#[from] ledger::Error),

    /// A program `gates` itself needs (jj) is missing.
    #[error("{0}")]
    MissingProgram(String),

    #[error("{0}")]
    Io(String),

    /// Stopped by SIGTERM / Ctrl-Break while running a gate.
    #[error("cancelled while running gate `{0}`; its process tree was stopped")]
    Cancelled(String),
}

impl Error {
    /// Stable class for `--format json|compact`.
    pub fn kind(&self) -> &'static str {
        match self {
            Error::Config(_) => "config",
            Error::TreeMismatch { .. } => "tree-mismatch",
            Error::NoBase(_) => "no-base",
            Error::NotRecorded(_) => "not-recorded",
            Error::Git(_) => "git",
            Error::Ledger(_) => "ledger",
            Error::MissingProgram(_) => "missing-program",
            Error::Io(_) => "io",
            Error::Cancelled(_) => "cancelled",
        }
    }

    /// Every gates error exits with 2; 0 and 1 are verdicts.
    pub fn exit_code(&self) -> u8 {
        2
    }
}

/// `Error::Io` with what was being done.
pub(crate) fn io(what: impl std::fmt::Display, e: impl std::fmt::Display) -> Error {
    Error::Io(format!("{what}: {e}"))
}
