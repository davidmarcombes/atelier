//! Pure: checks label conventions and relations (spec §4, `lint`).

use crate::graph::Graph;
use crate::model::{self, Issue, Relation};

/// One lint finding (spec §4, `lint`).
#[derive(Debug, Clone)]
pub struct Finding {
    pub error: bool,
    pub code: &'static str,
    pub id: Option<String>,
    pub message: String,
}

/// Problems with an issue's `state:` labels, as (code, message).
fn state_problems(i: &Issue) -> Vec<(&'static str, &'static str)> {
    let mut out = Vec::new();
    if i.doing && !i.is_open() {
        out.push(("doing-closed", "state:doing on a closed issue"));
    }
    if i.review && !i.is_open() {
        out.push(("review-closed", "state:review on a closed issue"));
    }
    if i.doing && i.review {
        out.push(("duplicate-state", "both state:doing and state:review"));
    }
    out
}

/// Every lint finding for a set of issues, errors and warnings mixed.
pub fn findings(g: &Graph) -> Vec<Finding> {
    let mut out = Vec::new();
    let mut push = |error: bool, code: &'static str, id: &str, message: String| {
        out.push(Finding {
            error,
            code,
            id: Some(id.to_owned()),
            message,
        });
    };
    for i in g.issues() {
        let id = i.id.as_str();
        match i.kinds.len() {
            0 => push(true, "missing-type", id, "no type: label".to_owned()),
            1 => {}
            _ => push(
                true,
                "duplicate-type",
                id,
                format!("{} type: labels", i.kinds.len()),
            ),
        }
        match i.prios.len() {
            0 => push(true, "missing-prio", id, "no p: label".to_owned()),
            1 => {}
            _ => push(
                true,
                "duplicate-prio",
                id,
                format!("{} p: labels", i.prios.len()),
            ),
        }
        for (label, reason) in &i.invalid {
            push(
                true,
                "invalid-label",
                id,
                format!("{}: {reason}", model::display_label(label)),
            );
        }
        for label in &i.other {
            let msg = if label.starts_with("status:") {
                format!("{label}: `status:` clashes with git-bug's query keyword; use state:doing")
            } else {
                format!("{label}: no known prefix")
            };
            push(false, "unknown-label", id, msg);
        }
        if i.parents.len() > 1 {
            push(
                true,
                "multiple-parents",
                id,
                format!("{} parent: labels", i.parents.len()),
            );
        }
        for rel in Relation::ALL {
            for target in i.relation(rel) {
                if target == id {
                    push(true, "self-relation", id, format!("{rel} points at itself"));
                } else if g.get(target).is_none() {
                    push(
                        true,
                        "dangling-relation",
                        id,
                        format!("{rel}:{} does not exist", model::short(target)),
                    );
                }
            }
        }
        for (code, message) in state_problems(i) {
            push(true, code, id, message.to_owned());
        }
    }
    for rel in Relation::ALL {
        for cycle in g.cycles(rel) {
            if cycle.len() < 2 {
                continue; // reported as self-relation
            }
            let shorts: Vec<&str> = cycle.iter().map(|c| model::short(c)).collect();
            push(
                true,
                "cycle",
                &cycle[0],
                format!("{rel} cycle: {} > {}", shorts.join(" > "), shorts[0]),
            );
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::gitbug::{RawIssue, Status};
    use crate::model::Issue;

    fn id(name: &str) -> String {
        name.repeat(model::ID_LEN)
    }

    fn issue(name: &str, status: Status, labels: &[String]) -> Issue {
        let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
        Issue::from_raw(&RawIssue::new(&id(name), name, status, 0, &labels))
    }

    fn codes(g: &Graph) -> Vec<(&'static str, String)> {
        let mut v: Vec<_> = findings(g)
            .into_iter()
            .map(|f| (f.code, f.id.map_or_default(|i| i[..1].to_owned())))
            .collect();
        v.sort();
        v
    }

    fn l(s: &str) -> String {
        s.to_owned()
    }

    #[test]
    fn clean_issues_have_no_findings() {
        let g = Graph::new(vec![
            issue("a", Status::Open, &[l("type:bug"), l("p:1")]),
            issue(
                "b",
                Status::Closed,
                &[
                    l("type:feat"),
                    l("p:0"),
                    model::relation_label(Relation::BlockedBy, &id("a")),
                ],
            ),
        ]);
        assert!(findings(&g).is_empty());
    }

    #[test]
    fn lint_reports_each_problem() {
        let rel = |r, n: &str| model::relation_label(r, &id(n));
        let g = Graph::new(vec![
            issue("a", Status::Open, &[l("p:1"), l("p:2"), l("type:bug")]),
            issue("b", Status::Open, &[l("type:bug"), l("type:feat")]),
            issue(
                "c",
                Status::Closed,
                &[
                    l("type:bug"),
                    l("p:0"),
                    l("state:doing"),
                    l("state:review"),
                    l("status:open"),
                    l("p:9"),
                ],
            ),
            issue(
                "d",
                Status::Open,
                &[
                    l("type:bug"),
                    l("p:0"),
                    rel(Relation::BlockedBy, "e"),
                    rel(Relation::Parent, "9"),
                ],
            ),
            issue(
                "e",
                Status::Open,
                &[
                    l("type:bug"),
                    l("p:0"),
                    rel(Relation::BlockedBy, "d"),
                    rel(Relation::FoundIn, "e"),
                ],
            ),
            issue(
                "f",
                Status::Open,
                &[
                    l("type:chore"),
                    l("p:3"),
                    rel(Relation::Parent, "a"),
                    rel(Relation::Parent, "b"),
                ],
            ),
        ]);
        assert_eq!(
            codes(&g),
            vec![
                ("cycle", l("d")),
                ("dangling-relation", l("d")),
                ("doing-closed", l("c")),
                ("duplicate-prio", l("a")),
                ("duplicate-state", l("c")),
                ("duplicate-type", l("b")),
                ("invalid-label", l("c")),
                ("missing-prio", l("b")),
                ("multiple-parents", l("f")),
                ("review-closed", l("c")),
                ("self-relation", l("e")),
                ("unknown-label", l("c")),
            ]
        );
    }
}
