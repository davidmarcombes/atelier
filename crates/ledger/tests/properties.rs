//! Property tests for the ledger's derived state (spec §4) and event
//! encoding (spec §3). Invariants listed in `agents/verification.md`.
#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet};

use ledger::event::{
    Attest, Delete, Event, MachineId, Meta, MetaValue, Oid, Op, Outcome, Promote, Record, V1,
};
use ledger::state::{self, State};
use ledger::store::parse_lines;
use proptest::prelude::*;
use time::OffsetDateTime;
use ulid::Ulid;

const TREES: [&str; 2] = [
    "4b825dc642cb6eb9a060e54bf8d69288fbee4904",
    "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678",
];
const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
const MACHINES: [&str; 3] = ["alpha", "beta", "gamma"];

/// One generated write: which machine, what, about which tree. `pick`
/// chooses earlier decisions about the same tree to resolve.
#[derive(Debug, Clone)]
struct Step {
    machine: usize,
    kind: u8,
    tree: usize,
    group: u8,
    pick: u8,
}

fn step() -> impl Strategy<Value = Step> {
    (
        0..MACHINES.len(),
        0u8..4,
        0..TREES.len(),
        0u8..3,
        any::<u8>(),
    )
        .prop_map(|(machine, kind, tree, group, pick)| Step {
            machine,
            kind,
            tree,
            group,
            pick,
        })
}

fn oid(s: &str) -> Oid {
    s.parse().unwrap()
}

fn at(n: usize) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_800_000_000 + i64::try_from(n).unwrap()).unwrap()
}

/// Build events in a valid global order (every machine's events in its own
/// file order). `resolves` only names earlier decisions about the same tree,
/// as `ledger` enforces at write time.
fn build(steps: &[Step]) -> Vec<Event> {
    let mut events: Vec<Event> = Vec::new();
    for (n, s) in steps.iter().enumerate() {
        let tree = oid(TREES[s.tree]);
        let earlier: Vec<Ulid> = events
            .iter()
            .filter(|e| matches!(e.op, Op::Promote(_) | Op::Delete(_)) && e.tree() == Some(&tree))
            .map(|e| e.id)
            .collect();
        let resolves: Vec<Ulid> = earlier
            .iter()
            .rev()
            .take(8)
            .enumerate()
            .filter(|(i, _)| s.pick & (1 << i) != 0)
            .map(|(_, id)| *id)
            .collect();
        let op = match s.kind {
            0 => Op::Record(Record {
                tree,
                change_id: None,
                group: [None, Some("g1"), Some("bug:abc1234")][usize::from(s.group)]
                    .map(Into::into),
                meta: Meta::new(),
            }),
            1 => Op::Attest(Attest {
                tree,
                check: "test".to_owned(),
                outcome: Outcome::Pass,
                meta: Meta::new(),
            }),
            2 => Op::Promote(Promote {
                tree,
                commit: oid(COMMIT),
                resolves,
                meta: Meta::new(),
            }),
            _ => Op::Delete(Delete {
                tree,
                reason: None,
                resolves,
                meta: Meta::new(),
            }),
        };
        events.push(Event {
            v: V1,
            id: Ulid::from(n as u128 + 1),
            at: at(n),
            machine: MACHINES[s.machine].parse().unwrap(),
            op,
        });
    }
    events
}

/// Another valid interleaving of the same events: each machine's events keep
/// their relative order; `choices` decides which machine goes next.
fn interleave(events: &[Event], choices: &[u8]) -> Vec<Event> {
    let mut queues: BTreeMap<&MachineId, std::collections::VecDeque<&Event>> = BTreeMap::new();
    for e in events {
        queues.entry(&e.machine).or_default().push_back(e);
    }
    let mut out = Vec::with_capacity(events.len());
    let mut c = choices.iter().cycle();
    while out.len() < events.len() {
        let live: Vec<&MachineId> = queues
            .iter()
            .filter(|(_, q)| !q.is_empty())
            .map(|(m, _)| *m)
            .collect();
        let pick = live[usize::from(*c.next().unwrap_or(&0)) % live.len()];
        out.push(queues.get_mut(pick).unwrap().pop_front().unwrap().clone());
    }
    out
}

fn decisions_of<'a>(events: &'a [Event], tree: &Oid) -> Vec<&'a Event> {
    events.iter().filter(|e| e.tree() == Some(tree)).collect()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// Machines sync in any order, so the derived state must not depend on how
    /// their files are interleaved (ADR 0005, 0012).
    #[test]
    fn state_ignores_interleaving(
        steps in prop::collection::vec(step(), 0..24),
        choices in prop::collection::vec(any::<u8>(), 1..24),
    ) {
        let events = build(&steps);
        let other = interleave(&events, &choices);
        prop_assert_eq!(state::candidates(&events), state::candidates(&other));
        prop_assert_eq!(state::conflicts(&events), state::conflicts(&other));
    }

    /// State, effective decisions, commits and conflicts agree with each other
    /// and with spec §4.
    #[test]
    fn state_is_consistent(steps in prop::collection::vec(step(), 0..24)) {
        let events = build(&steps);
        let resolved: BTreeSet<Ulid> = events
            .iter()
            .flat_map(|e| match &e.op {
                Op::Promote(p) => p.resolves.clone(),
                Op::Delete(d) => d.resolves.clone(),
                _ => Vec::new(),
            })
            .collect();
        let by_id: BTreeMap<Ulid, &Event> = events.iter().map(|e| (e.id, e)).collect();
        let conflicts: BTreeMap<Oid, state::Conflict> = state::conflicts(&events)
            .into_iter()
            .map(|c| (c.tree.clone(), c))
            .collect();

        for (tree, c) in state::candidates(&events) {
            let effective: Vec<&Event> = c.effective.iter().map(|id| by_id[id]).collect();
            // Spec §4 [0027]: each machine's last decision about this tree,
            // unless some event resolves it.
            let mut last: BTreeMap<&MachineId, Ulid> = BTreeMap::new();
            for d in decisions_of(&events, &tree) {
                if matches!(d.op, Op::Promote(_) | Op::Delete(_)) {
                    last.insert(&d.machine, d.id);
                }
            }
            let expected: BTreeSet<Ulid> =
                last.into_values().filter(|id| !resolved.contains(id)).collect();
            let got: BTreeSet<Ulid> = c.effective.iter().copied().collect();
            prop_assert_eq!(got.len(), c.effective.len());
            prop_assert_eq!(got, expected);
            let promotes = effective.iter().filter(|e| matches!(e.op, Op::Promote(_))).count();
            let deletes = effective.len() - promotes;
            let expected = match (promotes, deletes) {
                (0, 0) => State::Recorded,
                (_, 0) => State::Promoted,
                (0, _) => State::Deleted,
                _ => State::Conflict,
            };
            prop_assert_eq!(c.state, expected);
            prop_assert_eq!(c.commits.len(), promotes);
            prop_assert_eq!(c.state == State::Conflict, conflicts.contains_key(&tree));
            if let Some(k) = conflicts.get(&tree) {
                prop_assert_eq!(k.promoted_by.len(), promotes);
                prop_assert_eq!(k.deleted_by.len(), deletes);
            }
            let recorded = decisions_of(&events, &tree)
                .iter()
                .any(|e| matches!(e.op, Op::Record(_)));
            prop_assert_eq!(c.recorded, recorded);
        }
    }

    /// Settling a conflict as spec §4 describes (a decision with
    /// `--resolves` for each opposing event the conflict lists) clears it.
    #[test]
    fn settling_a_conflict_clears_it(
        steps in prop::collection::vec(step(), 0..24),
        settler in 0..MACHINES.len(),
        promote in any::<bool>(),
    ) {
        let mut events = build(&steps);
        for c in state::conflicts(&events.clone()) {
            let opposing = if promote { c.deleted_by.clone() } else { c.promoted_by.clone() };
            let op = if promote {
                Op::Promote(Promote { tree: c.tree.clone(), commit: oid(COMMIT), resolves: opposing, meta: Meta::new() })
            } else {
                Op::Delete(Delete { tree: c.tree.clone(), reason: None, resolves: opposing, meta: Meta::new() })
            };
            events.push(Event {
                v: V1,
                id: Ulid::from(events.len() as u128 + 1),
                at: at(events.len()),
                machine: MACHINES[settler].parse().unwrap(),
                op,
            });
            let tree = c.tree.clone();
            let after = state::candidate(&tree, &decisions_of(&events, &tree));
            prop_assert_ne!(after.state, State::Conflict, "still a conflict after settling {:?}", c);
        }
    }
}

// ------------------------------------------------------------ encoding

fn machine_id() -> impl Strategy<Value = MachineId> {
    "[a-z0-9]([a-z0-9-]{0,10}[a-z0-9])?".prop_map(|s| s.parse().unwrap())
}

fn any_oid() -> impl Strategy<Value = Oid> {
    prop_oneof!["[0-9a-f]{40}", "[0-9a-f]{64}"].prop_map(|s| s.parse().unwrap())
}

fn meta() -> impl Strategy<Value = Meta> {
    let value = prop_oneof![
        any::<String>().prop_map(MetaValue::Text),
        any_oid().prop_map(|blob| MetaValue::Blob { blob }),
    ];
    prop::collection::btree_map(any::<String>(), value, 0..4)
}

fn ulids() -> impl Strategy<Value = Vec<Ulid>> {
    prop::collection::vec(any::<u128>().prop_map(Ulid::from), 0..3)
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        meta().prop_map(|meta| Op::Init(ledger::event::Init { meta })),
        (
            any_oid(),
            prop::option::of(any::<String>()),
            prop::option::of(any::<String>()),
            meta()
        )
            .prop_map(|(tree, change_id, group, meta)| Op::Record(Record {
                tree,
                change_id,
                group,
                meta
            })),
        (any_oid(), any::<String>(), 0u8..4, meta()).prop_map(|(tree, check, o, meta)| {
            let outcome =
                [Outcome::Pass, Outcome::Fail, Outcome::Skip, Outcome::Error][usize::from(o)];
            Op::Attest(Attest {
                tree,
                check,
                outcome,
                meta,
            })
        }),
        (any_oid(), any_oid(), ulids(), meta()).prop_map(|(tree, commit, resolves, meta)| {
            Op::Promote(Promote {
                tree,
                commit,
                resolves,
                meta,
            })
        }),
        (
            any_oid(),
            prop::option::of(any::<String>()),
            ulids(),
            meta()
        )
            .prop_map(|(tree, reason, resolves, meta)| Op::Delete(Delete {
                tree,
                reason,
                resolves,
                meta
            })),
    ]
}

fn event() -> impl Strategy<Value = Event> {
    // Whole seconds between 1970 and 9999, as written by `Event::new`.
    (any::<u128>(), 0i64..253_402_300_799, machine_id(), op()).prop_map(
        |(id, secs, machine, op)| Event {
            v: V1,
            id: Ulid::from(id),
            at: OffsetDateTime::from_unix_timestamp(secs).unwrap(),
            machine,
            op,
        },
    )
}

proptest! {
    /// Every event survives JSONL encoding: one line each, read back equal
    /// and in order.
    #[test]
    fn events_roundtrip_through_jsonl(events in prop::collection::vec(event(), 0..6)) {
        let mut file = String::new();
        for e in &events {
            let line = e.to_line().unwrap();
            prop_assert!(!line.contains('\n'));
            file.push_str(&line);
            file.push('\n');
        }
        prop_assert_eq!(parse_lines(file.as_bytes(), "p", None).unwrap(), events);
    }

    /// Corrupt input is an error, never a panic.
    #[test]
    fn parse_lines_never_panics(bytes in prop::collection::vec(any::<u8>(), 0..256)) {
        let _ = parse_lines(&bytes, "p", None);
    }
}
