//! Property tests for the issue graph (spec §2, §5) and label decoding.
//! Invariants listed in `agents/verification.md`.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;

use issues::gitbug::{RawIssue, Status};
use issues::graph::Graph;
use issues::model::{self, Issue, Kind, Label, Prio, Relation};
use proptest::prelude::*;

/// Up to this many issues; one more id is used as a dangling target.
const MAX: usize = 7;

fn id(i: usize) -> String {
    // Distinct 64-hex ids that also differ in their 7-char prefix.
    format!("{i:x}").repeat(model::ID_LEN)
}

/// One generated issue: status, labels and relation targets (indices; `MAX`
/// is a dangling id).
#[derive(Debug, Clone)]
struct Spec {
    open: bool,
    doing: bool,
    kind: Option<u8>,
    prio: Option<u8>,
    created: i64,
    blocked_by: Vec<usize>,
    parents: Vec<usize>,
}

fn spec() -> impl Strategy<Value = Spec> {
    let targets = prop::collection::vec(0..=MAX, 0..3);
    (
        any::<bool>(),
        prop::bool::weighted(0.2),
        prop::option::of(0u8..4),
        prop::option::of(0u8..4),
        0i64..5,
        targets.clone(),
        prop::collection::vec(0..=MAX, 0..2),
    )
        .prop_map(
            |(open, doing, kind, prio, created, blocked_by, parents)| Spec {
                open,
                doing,
                kind,
                prio,
                created,
                blocked_by,
                parents,
            },
        )
}

fn issue_of(i: usize, s: &Spec, open: bool) -> Issue {
    let mut labels: Vec<String> = Vec::new();
    if s.doing {
        labels.push(model::DOING.to_owned());
    }
    if let Some(k) = s.kind {
        labels.push(model::kind_label(
            [Kind::Bug, Kind::Feat, Kind::Chore, Kind::Epic][usize::from(k)],
        ));
    }
    if let Some(p) = s.prio {
        labels.push(model::prio_label(Prio::new(p).unwrap()));
    }
    labels.extend(
        s.blocked_by
            .iter()
            .map(|t| model::relation_label(Relation::BlockedBy, &id(*t))),
    );
    labels.extend(
        s.parents
            .iter()
            .map(|t| model::relation_label(Relation::Parent, &id(*t))),
    );
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    let status = if open { Status::Open } else { Status::Closed };
    Issue::from_raw(&RawIssue::new(
        &id(i),
        &format!("issue {i}"),
        status,
        s.created,
        &labels,
    ))
}

fn graph_of(specs: &[Spec]) -> Graph {
    Graph::new(
        specs
            .iter()
            .enumerate()
            .map(|(i, s)| issue_of(i, s, s.open))
            .collect(),
    )
}

fn graph() -> impl Strategy<Value = Vec<Spec>> {
    prop::collection::vec(spec(), 1..=MAX)
}

/// Reference reachability over stored `rel` edges (Floyd–Warshall), indices
/// `0..=MAX` (the dangling id has no outgoing edges).
fn closure(g: &Graph, rel: Relation) -> Vec<Vec<bool>> {
    let n = MAX + 1;
    let mut r = vec![vec![false; n]; n];
    for (a, row) in r.iter_mut().enumerate() {
        if let Some(issue) = g.get(&id(a)) {
            for t in issue.relation(rel) {
                row[(0..n).find(|b| id(*b) == *t).unwrap()] = true;
            }
        }
    }
    for k in 0..n {
        for a in 0..n {
            for b in 0..n {
                if r[a][k] && r[k][b] {
                    r[a][b] = true;
                }
            }
        }
    }
    r
}

/// Spec §5, stated directly.
fn ready_by_definition(g: &Graph, issue: &Issue) -> bool {
    issue.is_open()
        && !issue.doing
        && !issue.kinds.contains(&Kind::Epic)
        && issue
            .blocked_by
            .iter()
            .all(|t| g.get(t).is_some_and(|b| !b.is_open()))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// `ready` is exactly spec §5, most urgent first (prio, then age, then id).
    #[test]
    fn ready_matches_definition(specs in graph()) {
        let g = graph_of(&specs);
        let ready: Vec<&str> = g.ready(None).iter().map(|i| i.id.as_str()).collect();
        let expected: BTreeSet<&str> = g
            .issues()
            .iter()
            .filter(|i| ready_by_definition(&g, i))
            .map(|i| i.id.as_str())
            .collect();
        prop_assert_eq!(ready.iter().copied().collect::<BTreeSet<_>>(), expected);
        prop_assert_eq!(ready.len(), g.ready(None).len());
        let keys: Vec<(u8, i64, &str)> = g
            .ready(None)
            .iter()
            .map(|i| (i.prio().map_or(4, Prio::get), i.created, i.id.as_str()))
            .collect();
        prop_assert!(keys.windows(2).all(|w| w[0] <= w[1]), "not sorted: {:?}", keys);
        for k in [Kind::Bug, Kind::Feat, Kind::Chore] {
            let of_kind: Vec<&str> = g.ready(Some(k)).iter().map(|i| i.id.as_str()).collect();
            let filtered: Vec<&str> = g
                .ready(None)
                .iter()
                .filter(|i| i.kinds.contains(&k))
                .map(|i| i.id.as_str())
                .collect();
            prop_assert_eq!(of_kind, filtered);
        }
    }

    /// `unblocked_by_closing(x)` is exactly the open issues blocked now and
    /// unblocked once `x` is closed.
    #[test]
    fn unblocked_by_closing_is_exact(specs in graph(), x in 0..MAX) {
        prop_assume!(x < specs.len());
        let before = graph_of(&specs);
        let after = Graph::new(
            specs.iter().enumerate().map(|(i, s)| issue_of(i, s, s.open && i != x)).collect(),
        );
        let got: BTreeSet<&str> = before
            .unblocked_by_closing(&id(x))
            .iter()
            .map(|i| i.id.as_str())
            .collect();
        let expected: BTreeSet<&str> = before
            .issues()
            .iter()
            .filter(|i| {
                i.is_open()
                    && before.is_blocked(i)
                    && !after.is_blocked(after.get(&i.id).unwrap())
            })
            .map(|i| i.id.as_str())
            .collect();
        prop_assert_eq!(got, expected);
    }

    /// `would_cycle` agrees with reachability, and refusing exactly those
    /// edges keeps an acyclic graph acyclic.
    #[test]
    fn would_cycle_is_exact(specs in graph(), a in 0..MAX, b in 0..=MAX) {
        prop_assume!(a < specs.len());
        let g = graph_of(&specs);
        for rel in [Relation::BlockedBy, Relation::Parent] {
            let reach = closure(&g, rel);
            prop_assert_eq!(g.would_cycle(rel, &id(a), &id(b)), a == b || reach[b][a]);

            let acyclic = (0..=MAX).all(|i| !reach[i][i]);
            if acyclic && !g.would_cycle(rel, &id(a), &id(b)) {
                let mut added = specs.clone();
                match rel {
                    Relation::BlockedBy => added[a].blocked_by.push(b),
                    _ => added[a].parents.push(b),
                }
                let g2 = graph_of(&added);
                prop_assert!(g2.cycles(rel).is_empty());
            }
        }
    }

    /// `cycles` finds a cycle iff there is one, and every cycle it reports is
    /// real, starts at its smallest id, and is reported once.
    #[test]
    fn cycles_are_real_and_complete(specs in graph()) {
        let g = graph_of(&specs);
        for rel in [Relation::BlockedBy, Relation::Parent] {
            let reach = closure(&g, rel);
            let cycles = g.cycles(rel);
            prop_assert_eq!(cycles.is_empty(), (0..=MAX).all(|i| !reach[i][i]));
            let unique: BTreeSet<&Vec<String>> = cycles.iter().collect();
            prop_assert_eq!(unique.len(), cycles.len());
            for c in &cycles {
                prop_assert!(!c.is_empty());
                prop_assert_eq!(c.iter().min(), c.first());
                for (k, from) in c.iter().enumerate() {
                    let to = &c[(k + 1) % c.len()];
                    let edges = g.get(from).unwrap().relation(rel);
                    prop_assert!(edges.contains(to), "{} -> {} is not an edge", from, to);
                }
            }
        }
    }

    /// Tree views terminate on cycles, expand each issue at most once, and
    /// show exactly what is reachable.
    #[test]
    fn trees_show_each_reachable_issue_once(specs in graph(), x in 0..MAX) {
        prop_assume!(x < specs.len());
        let g = graph_of(&specs);
        let reach = closure(&g, Relation::BlockedBy);
        let node = g.blocked_by_tree(&id(x));
        let mut expanded = Vec::new();
        let mut all = BTreeSet::new();
        let mut stack = vec![&node];
        while let Some(n) = stack.pop() {
            all.insert(n.id.clone());
            if !n.repeat {
                expanded.push(n.id.clone());
            }
            stack.extend(&n.children);
        }
        let unique: BTreeSet<&String> = expanded.iter().collect();
        prop_assert_eq!(unique.len(), expanded.len());
        let expected: BTreeSet<String> = (0..=MAX)
            .filter(|t| *t == x || reach[x][*t])
            .map(id)
            .collect();
        prop_assert_eq!(all, expected);
    }

    /// Labels written by `issues` decode back to what was written; any other
    /// string decodes without panicking.
    #[test]
    fn labels_roundtrip(k in 0usize..4, p in 0u8..4, t in 0..=MAX, junk in any::<String>()) {
        let kind = [Kind::Bug, Kind::Feat, Kind::Chore, Kind::Epic][k];
        prop_assert_eq!(Label::parse(&model::kind_label(kind)), Label::Kind(kind));
        let prio = Prio::new(p).unwrap();
        prop_assert_eq!(Label::parse(&model::prio_label(prio)), Label::Prio(prio));
        for rel in [Relation::BlockedBy, Relation::Parent, Relation::FoundIn] {
            prop_assert_eq!(
                Label::parse(&model::relation_label(rel, &id(t))),
                Label::Relation(rel, id(t))
            );
        }
        let _ = Label::parse(&junk);
        let _ = model::short(&junk);
    }
}
