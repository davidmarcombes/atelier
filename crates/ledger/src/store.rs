//! Storage layout: the local pending file and the `refs/ledger/*` refs.
//! Types and names only; no I/O yet. See "Layout" in `docs/ledger-spec.md`.

use std::path::PathBuf;

use crate::event::MachineId;

/// The ledger history. Orphan ref, never checked out, written with plumbing.
pub const LEDGER_REF: &str = "refs/ledger/main";
/// Everything `sync` pushes.
pub const LEDGER_REF_NAMESPACE: &str = "refs/ledger/";
/// `refs/ledger/c/<tree>` pins a candidate tree so git gc keeps it.
pub const PIN_REF_PREFIX: &str = "refs/ledger/c/";
/// Where `sync` fetches the remote ledger: `refs/ledger-remotes/<remote>/main`.
/// Outside `refs/ledger/` so it is never pushed back, outside
/// `refs/remotes/` so jj does not import it as a bookmark.
pub const REMOTE_TRACKING_PREFIX: &str = "refs/ledger-remotes/";

/// In the ledger tree: `events/<machine-id>.jsonl`.
pub const EVENTS_DIR: &str = "events";
/// In the ledger tree: `blobs/<oid[0..2]>/<oid>`.
pub const BLOBS_DIR: &str = "blobs";

/// Local, never-synced state lives in `<git-common-dir>/ledger/`.
pub const LOCAL_DIR: &str = "ledger";
pub const PENDING_FILE: &str = "pending.jsonl";
pub const CACHE_FILE: &str = "cache.db";
pub const MACHINE_ID_FILE: &str = "machine-id";
pub const LOCK_FILE: &str = "lock";

/// Resolved paths under `<git-common-dir>/ledger/`.
#[derive(Debug, Clone)]
pub struct LocalPaths {
    pub root: PathBuf,
    pub pending: PathBuf,
    pub cache: PathBuf,
    pub machine_id: PathBuf,
    pub lock: PathBuf,
}

/// An opened ledger: the git repository plus local state.
pub struct Store {
    pub repo: gix::Repository,
    pub paths: LocalPaths,
    pub machine: MachineId,
}
