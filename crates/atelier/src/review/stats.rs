//! `atelier review stats`: does the rule agree with humans? (docs/review-spec.md §6)

use std::collections::{BTreeMap, BTreeSet};

use ledger::event::{Event, Oid, Op};
use serde::Serialize;
use time::OffsetDateTime;

use super::queue::{GROUP_PREFIX, latest_records, text};

/// What a human did.
pub const ACTIONS: [&str; 4] = ["land", "reject", "revise", "prune"];

/// One cell: decisions with this rule verdict and this action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Cell {
    /// `auto`, `human`, or `none` (human mode: no verdict).
    pub rule: String,
    pub action: String,
    pub count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Agreement {
    /// Human decisions counted (one per candidate; rebases excluded).
    pub decisions: usize,
    /// The rule said `auto` and the human landed it.
    pub agreed: usize,
    /// The rule said `auto` and the human rejected or revised it: each is a
    /// candidate `auto` mode would have landed wrongly.
    pub overruled: usize,
    pub cells: Vec<Cell>,
}

/// Human decisions written by atelier since `since`, by rule verdict and
/// action. A rebased tree's decision isn't counted (its original's is).
pub fn agreement(events: &[Event], since: Option<OffsetDateTime>) -> Agreement {
    let records = latest_records(events);
    let rebased: BTreeSet<&Oid> = records
        .iter()
        .filter(|(_, (_, r))| text(&r.meta, "rebased_from").is_some())
        .map(|(t, _)| t)
        .collect();
    let mut cells: BTreeMap<(String, String), usize> = BTreeMap::new();
    let mut decisions = 0;
    for e in events {
        let (tree, meta) = match &e.op {
            Op::Promote(p) => (&p.tree, &p.meta),
            Op::Delete(d) => (&d.tree, &d.meta),
            _ => continue,
        };
        let in_group = records
            .get(tree)
            .and_then(|(_, r)| r.group.as_deref())
            .is_some_and(|g| g.starts_with(GROUP_PREFIX));
        if !in_group
            || rebased.contains(tree)
            || text(meta, "decided_by") != Some("human")
            || since.is_some_and(|s| e.at < s)
        {
            continue;
        }
        let Some(action) = text(meta, "review_action").filter(|a| ACTIONS.contains(a)) else {
            continue;
        };
        let rule = text(meta, "rule_verdict").unwrap_or("none");
        decisions += 1;
        *cells
            .entry((rule.to_owned(), action.to_owned()))
            .or_default() += 1;
    }
    let count = |rule: &str, actions: &[&str]| -> usize {
        cells
            .iter()
            .filter(|((r, a), _)| r == rule && actions.contains(&a.as_str()))
            .map(|(_, n)| n)
            .sum()
    };
    Agreement {
        decisions,
        agreed: count("auto", &["land"]),
        overruled: count("auto", &["reject", "revise"]),
        cells: cells
            .iter()
            .map(|((rule, action), count)| Cell {
                rule: rule.clone(),
                action: action.clone(),
                count: *count,
            })
            .collect(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use ledger::event::{Delete, MachineId, Meta, MetaValue, Promote, Record};

    use super::*;

    const T1: &str = "1111111111111111111111111111111111111111";
    const T2: &str = "2222222222222222222222222222222222222222";
    const T3: &str = "3333333333333333333333333333333333333333";
    const T4: &str = "4444444444444444444444444444444444444444";
    const C: &str = "cccccccccccccccccccccccccccccccccccccccc";

    fn meta(kv: &[(&str, &str)]) -> Meta {
        kv.iter()
            .map(|(k, v)| ((*k).to_owned(), MetaValue::Text((*v).to_owned())))
            .collect()
    }

    fn ev(op: Op) -> Event {
        Event::new(MachineId::try_from("m1".to_owned()).unwrap(), op)
    }

    fn record(tree: &str, kv: &[(&str, &str)]) -> Event {
        ev(Op::Record(Record {
            tree: tree.parse().unwrap(),
            change_id: None,
            group: Some("bug:abc1234".into()),
            meta: meta(kv),
        }))
    }

    fn promote(tree: &str, kv: &[(&str, &str)]) -> Event {
        ev(Op::Promote(Promote {
            tree: tree.parse().unwrap(),
            commit: C.parse().unwrap(),
            resolves: vec![],
            meta: meta(kv),
        }))
    }

    fn delete(tree: &str, kv: &[(&str, &str)]) -> Event {
        ev(Op::Delete(Delete {
            tree: tree.parse().unwrap(),
            reason: None,
            resolves: vec![],
            meta: meta(kv),
        }))
    }

    #[test]
    fn counts_human_decisions_by_verdict_and_action() {
        let a = [
            ("decided_by", "human"),
            ("rule_verdict", "auto"),
            ("review_action", "land"),
        ];
        let b = [
            ("decided_by", "human"),
            ("rule_verdict", "auto"),
            ("review_action", "reject"),
        ];
        let c = [
            ("decided_by", "human"),
            ("rule_verdict", "human"),
            ("review_action", "revise"),
        ];
        let events = vec![
            record(T1, &[]),
            record(T2, &[]),
            record(T3, &[]),
            record(T4, &[("rebased_from", T1)]),
            promote(T1, &a),
            promote(T4, &a),
            delete(T2, &b),
            delete(T3, &c),
            // the rule decided: not a human decision
            promote(
                T3,
                &[
                    ("decided_by", "rule"),
                    ("rule_verdict", "auto"),
                    ("review_action", "land"),
                ],
            ),
        ];
        let s = agreement(&events, None);
        assert_eq!((s.decisions, s.agreed, s.overruled), (3, 1, 1));
        assert_eq!(s.cells.len(), 3);
        let future = OffsetDateTime::now_utc() + time::Duration::days(1);
        assert_eq!(agreement(&events, Some(future)).decisions, 0);
    }
}
