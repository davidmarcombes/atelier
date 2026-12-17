//! SQLite cache in `<git-common-dir>/ledger/cache.db`.
//!
//! Disposable: always rebuildable from the JSONL events, never synced,
//! never the only place a fact is stored. Types only; no logic yet.

use crate::event::Oid;

/// Bump when the cache tables change; a mismatch means "drop and rebuild".
pub const CACHE_SCHEMA_VERSION: u32 = 1;

pub struct Cache {
    pub conn: rusqlite::Connection,
    /// The `refs/ledger/main` commit the cache reflects (pending events are
    /// re-read on every open). `None` = empty or needs rebuild.
    pub built_from: Option<Oid>,
}
