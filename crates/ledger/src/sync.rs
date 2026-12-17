//! `ledger sync`: fold pending events, fetch, merge, push.
//! Types only; the algorithm is in "Sync" in `docs/ledger-spec.md`.

use serde::Serialize;
use ulid::Ulid;

use crate::event::Oid;

#[derive(Debug, Clone)]
pub struct SyncOptions {
    pub remote: String,
    /// Fold only: no fetch, no push.
    pub offline: bool,
}

/// What `sync --json` prints.
#[derive(Debug, Clone, Serialize)]
pub struct SyncReport {
    /// Pending events folded into a new ledger commit.
    pub folded: usize,
    /// `refs/ledger/main` before and after.
    pub before: Option<Oid>,
    pub after: Option<Oid>,
    pub fetched: bool,
    pub pushed: bool,
    pub conflicts: Vec<Conflict>,
}

/// A candidate both promoted and deleted, by different machines.
/// Reported, never resolved automatically.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Conflict {
    pub tree: Oid,
    pub promoted_by: Vec<Ulid>,
    pub deleted_by: Vec<Ulid>,
}
