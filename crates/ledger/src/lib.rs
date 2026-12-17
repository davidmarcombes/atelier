//! `ledger` — the factory ledger of atelier.
//!
//! Records facts about candidates (git trees) as append-only, versioned JSONL
//! events. It is not an orchestrator. See `docs/ledger-spec.md`.
//!
//! Status: scaffold. Only [`event`] is complete; every command returns
//! [`Error::NotImplemented`].

pub mod cache;
pub mod cli;
pub mod event;
pub mod store;
pub mod sync;

/// Library error type. The binary wraps it with `anyhow`.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("`{0}` is not implemented yet")]
    NotImplemented(&'static str),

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
}

pub type Result<T, E = Error> = std::result::Result<T, E>;
