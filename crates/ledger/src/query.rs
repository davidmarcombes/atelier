//! Typed, read-only queries for viewers such as `atelier-view`.
//!
//! Nothing here writes, with one exception inherited from every read
//! command: [`Snapshot::load`] refreshes the disposable `cache.db`. Checking
//! [`setup`] first creates nothing, so looking at an uninitialized repository
//! leaves it untouched.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

use serde::Serialize;
use time::OffsetDateTime;
use ulid::Ulid;

use crate::commands::{self, CandidateReport};
use crate::event::{Event, MachineId, Oid, Op};
use crate::state::{self, Candidate, Conflict, State};
use crate::store::Store;
use crate::{Context as _, Error, Result};

/// Is the ledger usable in this clone?
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Setup {
    /// `ledger init` has not run here.
    NotInitialized,
    Ready {
        machine: MachineId,
    },
}

/// Reads only `machine-id`; creates no file or directory.
pub fn setup(store: &Store) -> Result<Setup> {
    Ok(match store.machine()? {
        Some(machine) => Setup::Ready { machine },
        None => Setup::NotInitialized,
    })
}

/// Paths whose changes mean the ledger may have changed: local state, ledger
/// refs, and `packed-refs`. Some may not exist yet.
pub fn watch_paths(store: &Store) -> Vec<PathBuf> {
    let common = store.repo.common_dir();
    vec![
        store.paths.root.clone(),
        common.join("refs").join("ledger"),
        common.join("refs").join("ledger-remotes"),
        common.join("packed-refs"),
    ]
}

/// Every known event (synced, then pending) and what derives from them.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub events: Vec<Event>,
    pub pending: HashSet<Ulid>,
    pub candidates: BTreeMap<Oid, Candidate>,
    pub conflicts: Vec<Conflict>,
}

/// One `--group` value and what happened in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GroupSummary {
    pub name: String,
    pub candidates: usize,
    pub recorded: usize,
    pub promoted: usize,
    pub deleted: usize,
    pub conflicts: usize,
    #[serde(with = "time::serde::rfc3339")]
    pub last_activity: OffsetDateTime,
}

impl Snapshot {
    /// Load everything. Fails with [`Error::NotInitialized`] (creating
    /// nothing) if `ledger init` has not run here.
    pub fn load(store: &Store) -> Result<Snapshot> {
        if setup(store)? == Setup::NotInitialized {
            return Err(Error::NotInitialized);
        }
        let (events, pending) = commands::all_events(store)?;
        Ok(Snapshot::from_events(events, pending))
    }

    /// Derive candidates and conflicts from `events` (no I/O).
    pub fn from_events(events: Vec<Event>, pending: HashSet<Ulid>) -> Snapshot {
        Snapshot {
            candidates: state::candidates(&events),
            conflicts: state::conflicts(&events),
            events,
            pending,
        }
    }

    /// Events about `tree`, in order.
    pub fn events_for(&self, tree: &Oid) -> Vec<&Event> {
        self.events
            .iter()
            .filter(|e| e.tree() == Some(tree))
            .collect()
    }

    /// The `show` report for one candidate.
    pub fn report(&self, store: &Store, tree: &Oid) -> Result<CandidateReport> {
        if !self.candidates.contains_key(tree) {
            return Err(Error::UnknownCandidate(tree.clone()));
        }
        commands::candidate_report(store, &self.events, &self.pending, tree)
    }

    /// Number of `record` events at or after `since`.
    pub fn records_since(&self, since: OffsetDateTime) -> usize {
        self.events
            .iter()
            .filter(|e| matches!(e.op, Op::Record(_)) && e.at >= since)
            .count()
    }

    /// Is `id` referenced as a blob from some event's `meta`?
    pub fn references_blob(&self, id: &Oid) -> bool {
        self.events.iter().any(|e| e.blobs().any(|b| b == id))
    }

    fn first_seen(&self, tree: &Oid) -> Option<OffsetDateTime> {
        self.events_for(tree).iter().map(|e| e.at).min()
    }

    /// Every group, most recently active first.
    pub fn groups(&self) -> Vec<GroupSummary> {
        self.groups_without(&[])
    }

    /// Like [`Snapshot::groups`], without the candidates whose every
    /// `record` carries one of the meta keys in `without` (like `ledger
    /// stats --without`; e.g. `rebased_from`, a rebase made when landing).
    /// Their events still count for `last_activity`. The ledger doesn't
    /// interpret the keys.
    pub fn groups_without(&self, without: &[&str]) -> Vec<GroupSummary> {
        let mut by_name: BTreeMap<&str, GroupSummary> = BTreeMap::new();
        let conflicted: HashSet<&Oid> = self.conflicts.iter().map(|c| &c.tree).collect();
        for c in self.candidates.values() {
            let events = self.events_for(&c.tree);
            let records: Vec<_> = events
                .iter()
                .filter_map(|e| match &e.op {
                    Op::Record(r) => Some(r),
                    _ => None,
                })
                .collect();
            let left_out = !records.is_empty()
                && records
                    .iter()
                    .all(|r| without.iter().any(|k| r.meta.contains_key(*k)));
            let last = events
                .iter()
                .map(|e| e.at)
                .max()
                .unwrap_or(OffsetDateTime::UNIX_EPOCH);
            for name in &c.groups {
                let g = by_name.entry(name).or_insert_with(|| GroupSummary {
                    name: name.clone(),
                    candidates: 0,
                    recorded: 0,
                    promoted: 0,
                    deleted: 0,
                    conflicts: 0,
                    last_activity: OffsetDateTime::UNIX_EPOCH,
                });
                g.last_activity = g.last_activity.max(last);
                if left_out {
                    continue;
                }
                g.candidates += 1;
                match c.state {
                    State::Recorded => g.recorded += 1,
                    State::Promoted => g.promoted += 1,
                    State::Deleted => g.deleted += 1,
                    State::Conflict => {}
                }
                if conflicted.contains(&c.tree) {
                    g.conflicts += 1;
                }
            }
        }
        let mut out: Vec<GroupSummary> = by_name.into_values().collect();
        out.sort_by(|a, b| {
            b.last_activity
                .cmp(&a.last_activity)
                .then_with(|| a.name.cmp(&b.name))
        });
        out
    }

    /// Reports for the candidates of one group, oldest first.
    pub fn group(&self, store: &Store, name: &str) -> Result<Vec<CandidateReport>> {
        let mut trees: Vec<&Oid> = self
            .candidates
            .values()
            .filter(|c| c.groups.contains(name))
            .map(|c| &c.tree)
            .collect();
        trees.sort_by_key(|t| (self.first_seen(t), (*t).clone()));
        trees.into_iter().map(|t| self.report(store, t)).collect()
    }
}

/// A blob's bytes, but only if some event references it (so a viewer can't
/// be used to read arbitrary objects). `None` if unreferenced.
pub fn referenced_blob(store: &Store, snapshot: &Snapshot, id: &Oid) -> Result<Option<Vec<u8>>> {
    if !snapshot.references_blob(id) {
        return Ok(None);
    }
    store.read_blob(id).map(Some)
}

/// The tip of the main branch, used as the base for candidate diffs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Base {
    /// `main` or `master`.
    pub name: String,
    pub commit: Oid,
    pub tree: Oid,
}

/// `refs/heads/main`, else `refs/heads/master`, else `None`.
pub fn main_base(store: &Store) -> Result<Option<Base>> {
    for name in ["main", "master"] {
        if let Some(commit) = store.ref_id(&format!("refs/heads/{name}"))? {
            let tree = store.resolve(commit.as_str())?.tree;
            return Ok(Some(Base {
                name: name.to_owned(),
                commit,
                tree,
            }));
        }
    }
    Ok(None)
}

/// How a file changed between two trees.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum FileStatus {
    Added,
    Deleted,
    Modified,
    Renamed { from: String },
    Copied { from: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LineKind {
    Context,
    Add,
    Remove,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DiffLine {
    pub kind: LineKind,
    /// The line without its terminator (lossy UTF-8).
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Hunk {
    /// `@@ -a,b +c,d @@`
    pub header: String,
    pub lines: Vec<DiffLine>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileDiff {
    pub path: String,
    pub status: FileStatus,
    /// Why no hunks were computed: `binary` or `too large`.
    pub skipped: Option<&'static str>,
    pub hunks: Vec<Hunk>,
}

/// Files bigger than this (either side) are listed without hunks.
pub const MAX_DIFF_BYTES: usize = 1 << 20;

/// Structured unified diff from tree `old` to tree `new`, with `context`
/// lines around each change. Renames follow the repository's diff config.
pub fn diff_trees(store: &Store, old: &Oid, new: &Oid, context: u32) -> Result<Vec<FileDiff>> {
    use gix::diff::tree_with_rewrites::Change;

    let repo = &store.repo;
    let old_tree = repo
        .find_tree(old.to_gix())
        .ctx(|| format!("reading tree {old}"))?;
    let new_tree = repo
        .find_tree(new.to_gix())
        .ctx(|| format!("reading tree {new}"))?;
    let changes = repo
        .diff_tree_to_tree(&old_tree, &new_tree, None)
        .ctx(|| format!("diffing {old}..{new}"))?;

    let mut out = Vec::new();
    for change in changes {
        let (mode, _) = change.entry_mode_and_id();
        let (old_mode, _) = change.source_entry_mode_and_id();
        if !(mode.is_blob_or_symlink() || old_mode.is_blob_or_symlink()) {
            continue; // trees and submodules
        }
        let path = change.location().to_string();
        let (status, before, after) = match &change {
            Change::Addition { id, .. } => (FileStatus::Added, None, Some(*id)),
            Change::Deletion { id, .. } => (FileStatus::Deleted, Some(*id), None),
            Change::Modification {
                previous_id, id, ..
            } => (FileStatus::Modified, Some(*previous_id), Some(*id)),
            Change::Rewrite {
                source_location,
                source_id,
                id,
                copy,
                ..
            } => {
                let from = source_location.to_string();
                let status = if *copy {
                    FileStatus::Copied { from }
                } else {
                    FileStatus::Renamed { from }
                };
                (status, Some(*source_id), Some(*id))
            }
        };
        let read = |id: Option<gix::ObjectId>| -> Result<Vec<u8>> {
            match id {
                Some(id) => store.read_blob(&Oid::from(id)),
                None => Ok(Vec::new()),
            }
        };
        let (a, b) = (read(before)?, read(after)?);
        let (skipped, hunks) = if a.len() > MAX_DIFF_BYTES || b.len() > MAX_DIFF_BYTES {
            (Some("too large"), Vec::new())
        } else if is_binary(&a) || is_binary(&b) {
            (Some("binary"), Vec::new())
        } else {
            (None, line_diff(&a, &b, context))
        };
        out.push(FileDiff {
            path,
            status,
            skipped,
            hunks,
        });
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

/// Git's heuristic: a NUL byte in the first 8000 bytes.
fn is_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8000).any(|b| *b == 0)
}

/// Unified-diff hunks between two texts.
pub fn line_diff(before: &[u8], after: &[u8], context: u32) -> Vec<Hunk> {
    use gix::diff::blob::unified_diff::{ConsumeHunk, ContextSize, DiffLineKind, HunkHeader};
    use gix::diff::blob::{Algorithm, Diff, InternedInput, UnifiedDiff};

    #[derive(Default)]
    struct Collect(Vec<Hunk>);

    impl ConsumeHunk for Collect {
        type Out = Vec<Hunk>;

        fn consume_hunk(
            &mut self,
            h: HunkHeader,
            lines: &[(DiffLineKind, &[u8])],
        ) -> std::io::Result<()> {
            let header = format!(
                "@@ -{},{} +{},{} @@",
                h.before_hunk_start, h.before_hunk_len, h.after_hunk_start, h.after_hunk_len
            );
            let lines = lines
                .iter()
                .map(|(kind, text)| DiffLine {
                    kind: match kind {
                        DiffLineKind::Context => LineKind::Context,
                        DiffLineKind::Add => LineKind::Add,
                        DiffLineKind::Remove => LineKind::Remove,
                    },
                    text: String::from_utf8_lossy(text)
                        .trim_end_matches(['\n', '\r'])
                        .to_owned(),
                })
                .collect();
            self.0.push(Hunk { header, lines });
            Ok(())
        }

        fn finish(self) -> Vec<Hunk> {
            self.0
        }
    }

    let input = InternedInput::new(before, after);
    let diff = Diff::compute(Algorithm::Histogram, &input);
    UnifiedDiff::new(
        &diff,
        &input,
        Collect::default(),
        ContextSize::symmetrical(context),
    )
    .consume()
    .unwrap_or_default()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::event::{Attest, Delete, Outcome, Promote, Record};

    fn oid(c: char) -> Oid {
        Oid::try_from(c.to_string().repeat(40)).unwrap()
    }

    fn ev(machine: &str, at: i64, op: Op) -> Event {
        let mut e = Event::new(MachineId::try_from(machine.to_owned()).unwrap(), op);
        e.at = OffsetDateTime::from_unix_timestamp(at).unwrap();
        e
    }

    fn record(tree: char, group: &str) -> Op {
        Op::Record(Record {
            tree: oid(tree),
            change_id: None,
            group: Some(group.to_owned()),
            meta: Meta::default(),
        })
    }

    use crate::event::Meta;

    fn snapshot() -> Snapshot {
        let events = vec![
            ev("m1", 100, record('a', "bug:1")),
            ev("m1", 110, record('b', "bug:1")),
            ev(
                "m1",
                120,
                Op::Attest(Attest {
                    tree: oid('a'),
                    check: "test".into(),
                    outcome: Outcome::Pass,
                    meta: Meta::default(),
                }),
            ),
            ev(
                "m1",
                130,
                Op::Promote(Promote {
                    tree: oid('a'),
                    commit: oid('c'),
                    resolves: vec![],
                    meta: Meta::default(),
                }),
            ),
            ev(
                "m1",
                140,
                Op::Delete(Delete {
                    tree: oid('b'),
                    reason: Some("worse".into()),
                    resolves: vec![],
                    meta: Meta::default(),
                }),
            ),
            ev("m2", 200, record('d', "feat-x")),
            ev(
                "m2",
                210,
                Op::Promote(Promote {
                    tree: oid('d'),
                    commit: oid('e'),
                    resolves: vec![],
                    meta: Meta::default(),
                }),
            ),
            ev(
                "m1",
                220,
                Op::Delete(Delete {
                    tree: oid('d'),
                    reason: None,
                    resolves: vec![],
                    meta: Meta::default(),
                }),
            ),
        ];
        Snapshot::from_events(events, HashSet::new())
    }

    #[test]
    fn groups_count_states_and_sort_by_activity() {
        let groups = snapshot().groups();
        assert_eq!(groups.len(), 2);
        let (fx, bug) = (&groups[0], &groups[1]);
        assert_eq!(fx.name, "feat-x");
        assert_eq!((fx.candidates, fx.conflicts), (1, 1));
        assert_eq!(fx.last_activity.unix_timestamp(), 220);
        assert_eq!(bug.name, "bug:1");
        assert_eq!(
            (
                bug.candidates,
                bug.recorded,
                bug.promoted,
                bug.deleted,
                bug.conflicts
            ),
            (2, 0, 1, 1, 0)
        );
        assert_eq!(bug.last_activity.unix_timestamp(), 140);
    }

    /// A rebased copy (its record carries `rebased_from`) promoted to the
    /// same commit as the original isn't a second candidate.
    #[test]
    fn groups_without_leave_out_tagged_candidates() {
        let mut events = snapshot().events;
        let mut meta = Meta::default();
        meta.insert(
            "rebased_from".to_owned(),
            crate::event::MetaValue::Text(oid('a').to_string()),
        );
        events.push(ev(
            "m1",
            300,
            Op::Record(Record {
                tree: oid('f'),
                change_id: None,
                group: Some("bug:1".to_owned()),
                meta,
            }),
        ));
        events.push(ev(
            "m1",
            310,
            Op::Promote(Promote {
                tree: oid('f'),
                commit: oid('c'),
                resolves: vec![],
                meta: Meta::default(),
            }),
        ));
        let s = Snapshot::from_events(events, HashSet::new());
        let bug = |gs: Vec<GroupSummary>| gs.into_iter().find(|g| g.name == "bug:1").unwrap();
        let all = bug(s.groups());
        assert_eq!((all.candidates, all.promoted), (3, 2));
        let attempts = bug(s.groups_without(&["rebased_from"]));
        assert_eq!((attempts.candidates, attempts.promoted), (2, 1));
        assert_eq!(attempts.last_activity.unix_timestamp(), 310);
    }

    #[test]
    fn counts_records_since() {
        let s = snapshot();
        assert_eq!(s.records_since(OffsetDateTime::UNIX_EPOCH), 3);
        assert_eq!(
            s.records_since(OffsetDateTime::from_unix_timestamp(150).unwrap()),
            1
        );
    }

    #[test]
    fn line_diff_produces_typed_hunks() {
        let hunks = line_diff(b"a\nb\nc\nd\n", b"a\nB\nc\nd\ne\n", 1);
        assert_eq!(hunks.len(), 1);
        let kinds: Vec<(LineKind, &str)> = hunks[0]
            .lines
            .iter()
            .map(|l| (l.kind, l.text.as_str()))
            .collect();
        assert_eq!(
            kinds,
            [
                (LineKind::Context, "a"),
                (LineKind::Remove, "b"),
                (LineKind::Add, "B"),
                (LineKind::Context, "c"),
                (LineKind::Context, "d"),
                (LineKind::Add, "e"),
            ]
        );
        assert!(hunks[0].header.starts_with("@@ -1,"));
        assert!(line_diff(b"same\n", b"same\n", 3).is_empty());
    }

    #[test]
    fn binary_detection() {
        assert!(is_binary(b"ab\0cd"));
        assert!(!is_binary(b"plain text\n"));
    }
}
