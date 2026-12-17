//! SQLite cache in `<git-common-dir>/ledger/cache.db`.
//!
//! Disposable: always rebuildable from the JSONL events, never synced,
//! never the only place a fact is stored. It holds the synced events of
//! `refs/ledger/main` so read commands don't re-parse the ledger tree.
//! Pending events are never cached; callers read them separately.

use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};

use crate::Result;
use crate::event::{Event, Oid};
use crate::store::Store;

/// Bump when the tables change; a mismatch means "drop and rebuild".
pub const CACHE_SCHEMA_VERSION: u32 = 1;

pub struct Cache {
    pub conn: Connection,
    /// The `refs/ledger/main` commit the cache reflects. `None` = empty ledger.
    pub built_from: Option<Oid>,
}

impl Cache {
    /// Open (or recreate) the cache at `path`. A corrupt or outdated cache
    /// is deleted and rebuilt, never repaired.
    pub fn open(path: &Path) -> Result<Cache> {
        match Self::try_open(path) {
            Ok(c) => Ok(c),
            Err(_) => {
                let _ = std::fs::remove_file(path);
                Self::try_open(path)
            }
        }
    }

    fn try_open(path: &Path) -> Result<Cache> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|source| crate::Error::Io {
                what: format!("creating {}", dir.display()),
                source,
            })?;
        }
        let conn = Connection::open(path)?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
        )?;
        let version: Option<String> = conn
            .query_row("SELECT value FROM meta WHERE key = 'schema'", [], |r| {
                r.get(0)
            })
            .optional()?;
        if version.as_deref() != Some(&CACHE_SCHEMA_VERSION.to_string()) {
            conn.execute_batch(
                "DROP TABLE IF EXISTS events;
                 DELETE FROM meta;",
            )?;
            conn.execute(
                "INSERT INTO meta (key, value) VALUES ('schema', ?1)",
                params![CACHE_SCHEMA_VERSION.to_string()],
            )?;
        }
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS events (
                 seq   INTEGER PRIMARY KEY,   -- global order: by machine, then file order
                 id    TEXT NOT NULL UNIQUE,
                 machine TEXT NOT NULL,
                 tree  TEXT,
                 json  TEXT NOT NULL
             );
             CREATE INDEX IF NOT EXISTS events_tree ON events (tree);",
        )?;
        let built_from: Option<String> = conn
            .query_row("SELECT value FROM meta WHERE key = 'built_from'", [], |r| {
                r.get(0)
            })
            .optional()?;
        Ok(Cache {
            conn,
            built_from: built_from.and_then(|s| s.parse().ok()),
        })
    }

    /// Rebuild if `refs/ledger/main` moved since the last build.
    pub fn refresh(&mut self, store: &Store) -> Result<()> {
        let head = store.ref_id(crate::store::LEDGER_REF)?;
        if head == self.built_from && self.has_built() {
            return Ok(());
        }
        let events = store.synced_events()?;
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM events", [])?;
        {
            let mut ins = tx.prepare(
                "INSERT OR IGNORE INTO events (id, machine, tree, json) VALUES (?1, ?2, ?3, ?4)",
            )?;
            for e in &events {
                ins.execute(params![
                    e.id.to_string(),
                    e.machine.as_str(),
                    e.tree().map(Oid::as_str),
                    e.to_line()?
                ])?;
            }
        }
        tx.execute("DELETE FROM meta WHERE key = 'built_from'", [])?;
        tx.execute(
            "INSERT INTO meta (key, value) VALUES ('built_from', ?1)",
            params![head.as_ref().map_or(String::new(), |h| h.to_string())],
        )?;
        tx.commit()?;
        self.built_from = head;
        Ok(())
    }

    fn has_built(&self) -> bool {
        self.conn
            .query_row(
                "SELECT 1 FROM meta WHERE key = 'built_from'",
                [],
                |_| Ok(()),
            )
            .optional()
            .ok()
            .flatten()
            .is_some()
    }

    /// All synced events, grouped by machine in file order.
    pub fn events(&self) -> Result<Vec<Event>> {
        self.query("SELECT json FROM events ORDER BY seq", [])
    }

    /// Synced events about one tree, in the same order as [`Cache::events`].
    pub fn events_for_tree(&self, tree: &Oid) -> Result<Vec<Event>> {
        self.query(
            "SELECT json FROM events WHERE tree = ?1 ORDER BY seq",
            [tree.as_str()],
        )
    }

    fn query<P: rusqlite::Params>(&self, sql: &str, p: P) -> Result<Vec<Event>> {
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map(p, |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(serde_json::from_str(&row?)?);
        }
        Ok(out)
    }
}
