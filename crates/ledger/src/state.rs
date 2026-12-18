//! Derived state of candidates (spec §4). Pure: computed from events, never stored.
//!
//! Input order matters: events of one machine must appear in that machine's
//! file order (synced events first, then pending). Events of different
//! machines may be interleaved arbitrarily.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde::Serialize;
use ulid::Ulid;

use crate::event::{Event, Oid, Op};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Recorded,
    Promoted,
    Deleted,
    Conflict,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Recorded => "recorded",
            State::Promoted => "promoted",
            State::Deleted => "deleted",
            State::Conflict => "conflict",
        }
    }
}

/// A candidate both promoted and deleted by effective decisions.
/// Reported, never resolved automatically.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Conflict {
    pub tree: Oid,
    pub promoted_by: Vec<Ulid>,
    pub deleted_by: Vec<Ulid>,
}

/// Everything derived about one tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Candidate {
    pub tree: Oid,
    pub state: State,
    pub recorded: bool,
    pub groups: BTreeSet<String>,
    /// Commits it was promoted as (effective promotes only).
    pub commits: Vec<Oid>,
    /// Ids of the effective promote/delete events.
    pub effective: Vec<Ulid>,
}

/// Derive every candidate mentioned by `events`.
pub fn candidates(events: &[Event]) -> BTreeMap<Oid, Candidate> {
    let mut by_tree: BTreeMap<&Oid, Vec<&Event>> = BTreeMap::new();
    for e in events {
        if let Some(tree) = e.tree() {
            by_tree.entry(tree).or_default().push(e);
        }
    }
    by_tree
        .into_iter()
        .map(|(tree, evs)| (tree.clone(), candidate(tree, &evs)))
        .collect()
}

/// Derive one candidate from its events (all about `tree`, in order).
pub fn candidate(tree: &Oid, events: &[&Event]) -> Candidate {
    let effective = effective_decisions(events);
    let promotes: Vec<&Event> = effective
        .iter()
        .copied()
        .filter(|e| matches!(e.op, Op::Promote(_)))
        .collect();
    let deletes = effective.len() - promotes.len();
    let state = match (promotes.len(), deletes) {
        (0, 0) => State::Recorded,
        (_, 0) => State::Promoted,
        (0, _) => State::Deleted,
        _ => State::Conflict,
    };
    let mut groups = BTreeSet::new();
    let mut recorded = false;
    for e in events {
        if let Op::Record(r) = &e.op {
            recorded = true;
            if let Some(g) = &r.group {
                groups.insert(g.clone());
            }
        }
    }
    Candidate {
        tree: tree.clone(),
        state,
        recorded,
        groups,
        commits: promotes
            .iter()
            .filter_map(|e| match &e.op {
                Op::Promote(p) => Some(p.commit.clone()),
                _ => None,
            })
            .collect(),
        effective: effective.iter().map(|e| e.id).collect(),
    }
}

/// Spec §4: keep the last decision per machine, then drop those named in
/// any `resolves` (ADR 0027). In that order, resolving a machine's current
/// decision clears that machine; its superseded decisions never come back.
pub fn effective_decisions<'a>(events: &[&'a Event]) -> Vec<&'a Event> {
    let resolved: HashSet<Ulid> = events
        .iter()
        .flat_map(|e| match &e.op {
            Op::Promote(p) => p.resolves.as_slice(),
            Op::Delete(d) => d.resolves.as_slice(),
            _ => &[],
        })
        .copied()
        .collect();
    let mut last: BTreeMap<&crate::event::MachineId, &'a Event> = BTreeMap::new();
    for e in events {
        if matches!(e.op, Op::Promote(_) | Op::Delete(_)) {
            last.insert(&e.machine, e);
        }
    }
    last.into_values()
        .filter(|e| !resolved.contains(&e.id))
        .collect()
}

pub fn conflict_of(events: &[&Event], tree: &Oid) -> Option<Conflict> {
    let effective = effective_decisions(events);
    let (mut promoted_by, mut deleted_by) = (Vec::new(), Vec::new());
    for e in effective {
        match e.op {
            Op::Promote(_) => promoted_by.push(e.id),
            Op::Delete(_) => deleted_by.push(e.id),
            _ => {}
        }
    }
    (!promoted_by.is_empty() && !deleted_by.is_empty()).then(|| Conflict {
        tree: tree.clone(),
        promoted_by,
        deleted_by,
    })
}

/// All conflicts, sorted by tree.
pub fn conflicts(events: &[Event]) -> Vec<Conflict> {
    let mut by_tree: BTreeMap<&Oid, Vec<&Event>> = BTreeMap::new();
    for e in events {
        if let Some(tree) = e.tree() {
            by_tree.entry(tree).or_default().push(e);
        }
    }
    by_tree
        .into_iter()
        .filter_map(|(tree, evs)| conflict_of(&evs, tree))
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::event::{Delete, Meta, Promote, Record, V1};
    use time::macros::datetime;

    const T: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
    const C: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678";

    fn ev(n: u128, machine: &str, op: Op) -> Event {
        Event {
            v: V1,
            id: Ulid::from(n),
            at: datetime!(2026-12-17 16:40:00 UTC),
            machine: machine.parse().unwrap(),
            op,
        }
    }
    fn tree() -> Oid {
        T.parse().unwrap()
    }
    fn record(n: u128, m: &str, group: Option<&str>) -> Event {
        ev(
            n,
            m,
            Op::Record(Record {
                tree: tree(),
                change_id: None,
                group: group.map(Into::into),
                meta: Meta::new(),
            }),
        )
    }
    fn promote(n: u128, m: &str, resolves: &[u128]) -> Event {
        ev(
            n,
            m,
            Op::Promote(Promote {
                tree: tree(),
                commit: C.parse().unwrap(),
                resolves: resolves.iter().map(|r| Ulid::from(*r)).collect(),
                meta: Meta::new(),
            }),
        )
    }
    fn delete(n: u128, m: &str, resolves: &[u128]) -> Event {
        ev(
            n,
            m,
            Op::Delete(Delete {
                tree: tree(),
                reason: None,
                resolves: resolves.iter().map(|r| Ulid::from(*r)).collect(),
                meta: Meta::new(),
            }),
        )
    }
    fn state(events: &[Event]) -> State {
        candidates(events)[&tree()].state
    }

    #[test]
    fn recorded_only() {
        let evs = [record(1, "a", Some("g"))];
        let c = &candidates(&evs)[&tree()];
        assert_eq!(c.state, State::Recorded);
        assert!(c.recorded);
        assert_eq!(c.groups.iter().collect::<Vec<_>>(), ["g"]);
    }

    #[test]
    fn promoted_and_deleted() {
        assert_eq!(
            state(&[record(1, "a", None), promote(2, "a", &[])]),
            State::Promoted
        );
        assert_eq!(
            state(&[record(1, "a", None), delete(2, "a", &[])]),
            State::Deleted
        );
    }

    #[test]
    fn same_machine_later_supersedes() {
        let evs = [
            record(1, "a", None),
            promote(2, "a", &[]),
            delete(3, "a", &[]),
        ];
        assert_eq!(state(&evs), State::Deleted);
        assert!(conflicts(&evs).is_empty());
    }

    #[test]
    fn cross_machine_contradiction_is_conflict() {
        let evs = [
            record(1, "a", None),
            promote(2, "a", &[]),
            delete(3, "b", &[]),
        ];
        assert_eq!(state(&evs), State::Conflict);
        let c = conflicts(&evs);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].promoted_by, [Ulid::from(2)]);
        assert_eq!(c[0].deleted_by, [Ulid::from(3)]);
    }

    #[test]
    fn interleaving_of_machines_does_not_matter() {
        let a = [
            record(1, "a", None),
            delete(3, "b", &[]),
            promote(2, "a", &[]),
        ];
        assert_eq!(state(&a), State::Conflict);
    }

    #[test]
    fn resolves_settles_conflict() {
        let evs = [
            record(1, "a", None),
            promote(2, "a", &[]),
            delete(3, "b", &[]),
            promote(4, "b", &[3]),
        ];
        assert_eq!(state(&evs), State::Promoted);
        let evs = [
            record(1, "a", None),
            promote(2, "a", &[]),
            delete(3, "b", &[]),
            delete(4, "b", &[2]),
        ];
        assert_eq!(state(&evs), State::Deleted);
    }

    #[test]
    fn opposite_resolutions_still_conflict() {
        let evs = [
            record(1, "a", None),
            promote(2, "a", &[]),
            delete(3, "b", &[]),
            promote(4, "a", &[3]),
            delete(5, "b", &[2]),
        ];
        assert_eq!(state(&evs), State::Conflict);
        assert_eq!(conflicts(&evs)[0].promoted_by, [Ulid::from(4)]);
    }

    /// ADR 0027: settling the conflict as reported must not bring back a
    /// decision the same machine had already superseded.
    #[test]
    fn resolving_does_not_resurrect_superseded_decisions() {
        let evs = [
            record(1, "a", None),
            promote(2, "a", &[]),
            delete(3, "b", &[]),
            delete(4, "b", &[]),
        ];
        assert_eq!(conflicts(&evs)[0].deleted_by, [Ulid::from(4)]);
        let mut settled = evs.to_vec();
        settled.push(promote(5, "a", &[4]));
        assert_eq!(state(&settled), State::Promoted);
        // A later decision by the same machine still counts.
        settled.push(delete(6, "b", &[]));
        assert_eq!(state(&settled), State::Conflict);
    }

    #[test]
    fn commits_of_effective_promotes() {
        let evs = [record(1, "a", None), promote(2, "a", &[])];
        assert_eq!(
            candidates(&evs)[&tree()].commits,
            [C.parse::<Oid>().unwrap()]
        );
    }
}
