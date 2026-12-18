//! `ledger` — the factory ledger of atelier.
//!
//! Records facts about candidates (git trees) as append-only, versioned JSONL
//! events. It is not an orchestrator. See `docs/ledger-spec.md`.

pub mod cache;
pub mod cli;
pub mod commands;
pub mod event;
pub mod files;
pub mod query;
pub mod state;
pub mod stats;
pub mod store;
pub mod sync;
pub mod wellknown;

use std::path::PathBuf;

use crate::event::{MachineId, Oid};

/// Library error type. [`Error::kind`] is its stable class in `--json` and compact output.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("unsupported event schema version {0} (this build reads v1)")]
    UnsupportedVersion(u32),

    #[error("invalid object id {0:?}: expected 40 or 64 lowercase hex characters")]
    InvalidOid(String),

    #[error(
        "invalid machine id {0:?}: expected 1-64 chars of [a-z0-9-], not starting or ending with '-'"
    )]
    InvalidMachineId(String),

    #[error("invalid --meta {0:?}: expected key=value or key=@path")]
    InvalidMeta(String),

    #[error("invalid remote name {0:?}: expected a configured remote name like `origin`")]
    InvalidRemote(String),

    #[error("no git repository found from {0} (use --git-dir or LEDGER_GIT_DIR)")]
    NoRepository(PathBuf),

    #[error("ledger is not initialized in this repository; run `ledger init --machine <id>`")]
    NotInitialized,

    #[error("ledger is already initialized here as machine `{0}`")]
    AlreadyInitialized(MachineId),

    #[error(
        "machine id `{0}` is already used in the ledger (events/{0}.jsonl exists); choose another"
    )]
    MachineIdInUse(MachineId),

    #[error(
        "remote events/{0}.jsonl is not a prefix of the local one: machine id `{0}` is used by another clone; sync aborted"
    )]
    MachineIdDiverged(MachineId),

    #[error("{0:?} does not resolve to a commit or tree")]
    NotATree(String),

    #[error("{0:?} does not resolve to a commit")]
    NotACommit(String),

    #[error("candidate {0} has not been recorded; run `ledger record` first")]
    UnknownCandidate(Oid),

    #[error("--resolves {id}: {why}")]
    InvalidResolves { id: String, why: String },

    #[error("pin refs/ledger/c/{0} exists but points elsewhere")]
    PinMismatch(Oid),

    #[error("blob {0} referenced by a pending event is missing from the object database")]
    MissingBlob(Oid),

    #[error("{path}:{line}: invalid event: {source}")]
    CorruptEvent {
        path: String,
        line: usize,
        #[source]
        source: serde_json::Error,
    },

    #[error("{path}:{line}: event belongs to machine `{found}`, file belongs to `{expected}`")]
    WrongMachine {
        path: String,
        line: usize,
        expected: MachineId,
        found: MachineId,
    },

    #[error(
        "another ledger process holds {}; gave up after {secs}s (set LEDGER_LOCK_TIMEOUT to wait longer)",
        .path.display()
    )]
    LockTimeout { path: PathBuf, secs: u64 },

    #[error(
        "events/{0}.jsonl differs between local and remote and neither extends the other; refusing to merge"
    )]
    EventsDiverged(MachineId),

    #[error("`{program}` not found on PATH ({detail})")]
    MissingProgram { program: String, detail: String },

    #[error("{0} changed concurrently; retry")]
    Concurrent(String),

    #[error("`{command}` failed ({status}): {stderr}")]
    GitCommand {
        command: String,
        status: String,
        stderr: String,
    },

    #[error("push to `{0}` was still rejected after 3 attempts")]
    PushRejected(String),

    #[error("{what}: {source}")]
    Git {
        what: String,
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },

    #[error("{what}: {source}")]
    Io {
        what: String,
        #[source]
        source: std::io::Error,
    },

    #[error("cache: {0}")]
    Cache(#[from] rusqlite::Error),

    #[error("json: {0}")]
    Json(#[from] serde_json::Error),

    #[error("stats: {0}")]
    InvalidStats(String),
}

impl Error {
    /// Stable error class for `--json` and compact output.
    pub fn kind(&self) -> &'static str {
        match self {
            Error::UnsupportedVersion(_) => "unsupported-version",
            Error::InvalidOid(_) => "invalid-oid",
            Error::InvalidMachineId(_) => "invalid-machine-id",
            Error::InvalidMeta(_) => "invalid-meta",
            Error::InvalidRemote(_) => "invalid-remote",
            Error::NoRepository(_) => "not-a-repo",
            Error::NotInitialized => "not-initialized",
            Error::AlreadyInitialized(_) => "already-initialized",
            Error::MachineIdInUse(_) => "machine-id-in-use",
            Error::MachineIdDiverged(_) => "machine-id-diverged",
            Error::NotATree(_) => "not-a-tree",
            Error::NotACommit(_) => "not-a-commit",
            Error::UnknownCandidate(_) => "unknown-candidate",
            Error::InvalidResolves { .. } => "invalid-resolves",
            Error::PinMismatch(_) => "pin-mismatch",
            Error::MissingBlob(_) => "missing-blob",
            Error::CorruptEvent { .. } => "corrupt-event",
            Error::WrongMachine { .. } => "wrong-machine",
            Error::LockTimeout { .. } => "lock-timeout",
            Error::EventsDiverged(_) => "events-diverged",
            Error::Concurrent(_) => "concurrent",
            Error::MissingProgram { .. } => "missing-program",
            Error::GitCommand { .. } => "git-failed",
            Error::PushRejected(_) => "push-rejected",
            Error::Git { .. } => "git",
            Error::Io { .. } => "io",
            Error::Cache(_) => "cache",
            Error::Json(_) => "json",
            Error::InvalidStats(_) => "invalid-stats",
        }
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Attach a description to gix and io errors.
pub(crate) trait Context<T> {
    fn ctx(self, what: impl FnOnce() -> String) -> Result<T>;
}

impl<T> Context<T> for std::result::Result<T, gix::Error> {
    fn ctx(self, what: impl FnOnce() -> String) -> Result<T> {
        self.map_err(|e| Error::Git {
            what: what(),
            source: Box::new(e),
        })
    }
}

impl<T> Context<T> for std::io::Result<T> {
    fn ctx(self, what: impl FnOnce() -> String) -> Result<T> {
        self.map_err(|source| Error::Io {
            what: what(),
            source,
        })
    }
}
