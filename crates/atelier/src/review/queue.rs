//! What waits for a decision, and why (docs/review-spec.md §3–§4.1).
//!
//! Everything here is read from the ledger, the repository and the issues:
//! nothing is stored. A candidate is reviewed when it was recorded in a
//! `bug:<issue>` group and has no decision yet.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use ledger::event::{Event, Meta, MetaValue, Oid, Op, Outcome, Record};
use ledger::query::{FileStatus, LineKind, Snapshot};
use ledger::state::State as CandState;
use ledger::store::Store;
use serde::Serialize;

use super::format::{self, Mode, ReviewFile};
use super::rule::{self, Changed, Facts, Judgement};
use crate::{Error, Result};

/// Groups whose candidates are reviewed: one per issue.
pub const GROUP_PREFIX: &str = "bug:";

/// A text meta value.
pub fn text<'a>(meta: &'a Meta, key: &str) -> Option<&'a str> {
    match meta.get(key) {
        Some(MetaValue::Text(t)) if !t.is_empty() => Some(t),
        _ => None,
    }
}

/// The latest `record` event of every tree, by event id.
pub fn latest_records(events: &[Event]) -> BTreeMap<Oid, (&Event, &Record)> {
    let mut out: BTreeMap<Oid, (&Event, &Record)> = BTreeMap::new();
    for e in events {
        if let Op::Record(r) = &e.op {
            let newer = out.get(&r.tree).is_none_or(|(old, _)| old.id < e.id);
            if newer {
                out.insert(r.tree.clone(), (e, r));
            }
        }
    }
    out
}

/// The latest outcome of each check `gates` attested on `tree` for policy
/// `policy` read from `base`.
pub fn latest_attests(
    events: &[Event],
    tree: &Oid,
    base: &str,
    policy: &str,
) -> BTreeMap<String, Outcome> {
    let mut latest: BTreeMap<String, (&Event, Outcome)> = BTreeMap::new();
    for e in events {
        if let Op::Attest(a) = &e.op
            && a.tree == *tree
            && text(&a.meta, "base") == Some(base)
            && text(&a.meta, "policy_name") == Some(policy)
            && latest.get(&a.check).is_none_or(|(old, _)| old.id < e.id)
        {
            latest.insert(a.check.clone(), (e, a.outcome));
        }
    }
    latest.into_iter().map(|(k, (_, o))| (k, o)).collect()
}

/// The policy of the most recent `gates run` on `tree` from `base`.
pub fn last_policy(events: &[Event], tree: &Oid, base: &str) -> Option<String> {
    events
        .iter()
        .filter_map(|e| match &e.op {
            Op::Attest(a) if a.tree == *tree && text(&a.meta, "base") == Some(base) => {
                text(&a.meta, "policy_name").map(|p| (e.id, p))
            }
            _ => None,
        })
        .max_by_key(|(id, _)| *id)
        .map(|(_, p)| p.to_owned())
}

/// Required gates with no passing (or skipped) latest attestation.
pub fn not_passed(required: &[String], attests: &BTreeMap<String, Outcome>) -> Vec<String> {
    required
        .iter()
        .filter(|g| !matches!(attests.get(*g), Some(Outcome::Pass | Outcome::Skip)))
        .cloned()
        .collect()
}

/// How the candidate's gates ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Gates {
    /// No `gates run` from its base.
    NotRun,
    Passed {
        policy: String,
    },
    Failed {
        policy: String,
        failing: Vec<String>,
    },
}

impl Gates {
    pub fn word(&self) -> &'static str {
        match self {
            Gates::NotRun => "not-run",
            Gates::Passed { .. } => "passed",
            Gates::Failed { .. } => "failed",
        }
    }
}

/// Reads policies at base commits, once each.
pub struct Bases<'s> {
    store: &'s Store,
    required: HashMap<(String, String), std::result::Result<Vec<String>, String>>,
    review: HashMap<String, (ReviewFile, Option<String>)>,
}

impl<'s> Bases<'s> {
    pub fn new(store: &'s Store) -> Bases<'s> {
        Bases {
            store,
            required: HashMap::new(),
            review: HashMap::new(),
        }
    }

    /// The required gates of `policy` in `.atelier/gates.toml` at `base`.
    pub fn required(
        &mut self,
        base: &str,
        policy: &str,
    ) -> std::result::Result<Vec<String>, String> {
        let key = (base.to_owned(), policy.to_owned());
        if let Some(r) = self.required.get(&key) {
            return r.clone();
        }
        let r = gates::run::policy_at(self.store, base, Some(policy))
            .map(|p| {
                p.gates()
                    .into_iter()
                    .filter(|(_, g)| g.required)
                    .map(|(n, _)| n.to_owned())
                    .collect()
            })
            .map_err(|e| e.to_string());
        self.required.insert(key, r.clone());
        r
    }

    /// The review policy at `base`, and why it is the fallback if it is
    /// (missing → humans decide; invalid → humans decide, with a message).
    pub fn review(&mut self, base: &str) -> (ReviewFile, Option<String>) {
        if let Some(r) = self.review.get(base) {
            return r.clone();
        }
        let r = match read_review(self.store, base) {
            Ok(Some(f)) => (f, None),
            Ok(None) => (ReviewFile::absent(), None),
            Err(e) => (ReviewFile::absent(), Some(e)),
        };
        self.review.insert(base.to_owned(), r.clone());
        r
    }
}

/// `.atelier/review.toml` at commit `base`, validated.
fn read_review(store: &Store, base: &str) -> std::result::Result<Option<ReviewFile>, String> {
    let repo = store.repo();
    let commit = store.resolve_commit(base).map_err(|e| e.to_string())?;
    let tree = gates::source::tree_of(repo, commit.to_gix()).map_err(|e| e.to_string())?;
    let Some(bytes) =
        gates::source::file_at(repo, tree, format::FILE).map_err(|e| e.to_string())?
    else {
        return Ok(None);
    };
    let f = format::parse(&String::from_utf8_lossy(&bytes))
        .map_err(|e| format!("{} at {}: {e}", format::FILE, cliout::short(base)))?;
    let problems = format::rules(&f);
    if problems.is_empty() {
        Ok(Some(f))
    } else {
        Err(format!(
            "{} at {} is invalid: {}",
            format::FILE,
            cliout::short(base),
            problems
                .iter()
                .map(|p| format!("{}: {}", p.at, p.message))
                .collect::<Vec<_>>()
                .join("; ")
        ))
    }
}

/// The files changed from tree `from` to tree `to`, with line counts.
pub fn changed(store: &Store, from: &Oid, to: &Oid) -> Result<Vec<Changed>> {
    let diffs = ledger::query::diff_trees(store, from, to, 0).map_err(|e| Error::ToolFailed {
        command: "diff".into(),
        message: e.to_string(),
    })?;
    Ok(diffs
        .into_iter()
        .map(|d| Changed {
            from: match &d.status {
                FileStatus::Renamed { from } | FileStatus::Copied { from } => Some(from.clone()),
                _ => None,
            },
            lines: d.skipped.is_none().then(|| {
                d.hunks
                    .iter()
                    .flat_map(|h| &h.lines)
                    .filter(|l| l.kind != LineKind::Context)
                    .count() as u64
            }),
            path: d.path,
        })
        .collect())
}

/// The issue a `bug:<short>` group is about.
#[derive(Debug, Clone, Serialize)]
pub struct IssueRef {
    pub id: String,
    pub short: String,
    pub title: String,
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub labels: Vec<String>,
}

/// One undecided candidate.
#[derive(Debug, Clone, Serialize)]
pub struct Item {
    pub tree: Oid,
    pub group: String,
    /// The commit the agent's change is in, if recorded.
    pub change_id: Option<String>,
    pub recorded: String,
    pub base: Option<String>,
    pub rebased_from: Option<String>,
    pub issue: Option<IssueRef>,
    pub gates: Gates,
    pub mode: Mode,
    /// Why the review policy is the fallback (`human`), if it is.
    pub policy_problem: Option<String>,
    /// The rule's verdict; absent in `human` mode.
    pub rule: Option<Judgement>,
    pub facts: Facts,
    /// `failed`, `stale-gates`, `conflict` (docs/review-spec.md §4.1).
    pub marks: Vec<String>,
}

impl Item {
    /// In the queue: gates passed and no mark.
    pub fn waiting(&self) -> bool {
        matches!(self.gates, Gates::Passed { .. }) && self.marks.is_empty()
    }

    pub fn issue_short(&self) -> &str {
        self.issue.as_ref().map_or_else(
            || self.group.strip_prefix(GROUP_PREFIX).unwrap_or("-"),
            |i| i.short.as_str(),
        )
    }
}

/// Everything review needs, loaded once.
pub struct Review {
    pub store: Store,
    pub snapshot: Snapshot,
    pub graph: std::result::Result<issues::graph::Graph, String>,
    /// `<git-common-dir>/atelier/runtime`, where jobs keep the reviewer
    /// pass's answer.
    pub runtime: Option<std::path::PathBuf>,
}

impl Review {
    pub fn open(root: &Path) -> Result<Review> {
        let store = Store::discover_from(root).map_err(|e| Error::ToolFailed {
            command: "ledger".into(),
            message: e.to_string(),
        })?;
        let snapshot = Snapshot::load(&store).map_err(|e| Error::ToolFailed {
            command: "ledger".into(),
            message: e.to_string(),
        })?;
        let graph = crate::doctor::issues_api(root)
            .load()
            .map_err(|e| e.to_string());
        let runtime = crate::jobs::store::Runtime::open(root).ok().map(|r| r.dir);
        Ok(Review {
            store,
            snapshot,
            graph,
            runtime,
        })
    }

    fn issue(&self, group: &str) -> Option<IssueRef> {
        let short = group.strip_prefix(GROUP_PREFIX)?;
        let g = self.graph.as_ref().ok()?;
        let i = g.resolve(short).ok()?;
        Some(IssueRef {
            id: i.id.clone(),
            short: i.short().to_owned(),
            title: i.title.clone(),
            kind: i.kind().map(|k| k.as_str().to_owned()),
            labels: i.labels.clone(),
        })
    }

    /// Every undecided candidate of a `bug:` group (optionally one group),
    /// oldest first, with marks.
    pub fn items(
        &self,
        group: Option<&str>,
        conflicts: &BTreeMap<String, String>,
    ) -> Result<Vec<Item>> {
        let events = &self.snapshot.events;
        let mut bases = Bases::new(&self.store);
        let mut out = Vec::new();
        for (tree, (event, record)) in latest_records(events) {
            let Some(g) = record.group.as_deref() else {
                continue;
            };
            let undecided = self
                .snapshot
                .candidates
                .get(&tree)
                .is_some_and(|c| c.state == CandState::Recorded);
            if !g.starts_with(GROUP_PREFIX) || !undecided || group.is_some_and(|w| w != g) {
                continue;
            }
            out.push(self.item(&mut bases, &tree, event, record)?);
        }
        mark(&mut out, conflicts);
        out.sort_by(|a, b| a.recorded.cmp(&b.recorded).then(a.tree.cmp(&b.tree)));
        Ok(out)
    }

    /// One candidate (decided or not), with its facts and verdict.
    pub fn item(
        &self,
        bases: &mut Bases<'_>,
        tree: &Oid,
        event: &Event,
        record: &Record,
    ) -> Result<Item> {
        let events = &self.snapshot.events;
        let group = record.group.clone().unwrap_or_default();
        let base = text(&record.meta, "base").map(str::to_owned);
        let issue = self.issue(&group);
        let gates_state = match &base {
            None => Gates::NotRun,
            Some(b) => match last_policy(events, tree, b) {
                None => Gates::NotRun,
                Some(policy) => {
                    let failing = match bases.required(b, &policy) {
                        Ok(req) => not_passed(&req, &latest_attests(events, tree, b, &policy)),
                        Err(_) => vec![policy.clone()],
                    };
                    if failing.is_empty() {
                        Gates::Passed { policy }
                    } else {
                        Gates::Failed { policy, failing }
                    }
                }
            },
        };
        let (review, policy_problem) = match &base {
            Some(b) => bases.review(b),
            None => (
                ReviewFile::absent(),
                Some("no recorded base: humans decide".to_owned()),
            ),
        };
        let mut facts = Facts {
            issue_type: issue.as_ref().and_then(|i| i.kind.clone()),
            issue_labels: issue.as_ref().map_or_else(Vec::new, |i| i.labels.clone()),
            ..Facts::default()
        };
        if let Some(b) = &base {
            let base_tree = self
                .store
                .resolve(b)
                .map_err(|e| Error::ToolFailed {
                    command: "ledger".into(),
                    message: e.to_string(),
                })?
                .tree;
            facts.changed = changed(&self.store, &base_tree, tree)?;
            let policy = &review.auto.policy;
            facts.gates_not_passed = match bases.required(b, policy) {
                Ok(req) => not_passed(&req, &latest_attests(events, tree, b, policy)),
                Err(_) => vec![policy.clone()],
            };
        }
        if review.reviewer.enabled {
            // The job that made it (a rebase carries its `job`) may have
            // left the reviewer's answer; no answer counts as none.
            let report = text(&record.meta, "job").and_then(|job| {
                self.runtime
                    .as_deref()
                    .and_then(|rt| crate::jobs::reviewer::load(rt, job))
            });
            facts.reviewer = Some(report.map_or_default(|r| r.facts()));
        }
        let rule = rule::evaluate(&review, &facts);
        Ok(Item {
            tree: tree.clone(),
            group,
            change_id: record.change_id.clone(),
            recorded: event
                .at
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap_or_default(),
            base,
            rebased_from: text(&record.meta, "rebased_from").map(str::to_owned),
            issue,
            gates: gates_state,
            mode: review.mode,
            policy_problem,
            rule,
            facts,
            marks: Vec::new(),
        })
    }
}

/// Add the marks (§4.1): `failed` when a required gate failed, `stale-gates`
/// on a candidate whose rebase failed its gates, `conflict` when `land`
/// found it conflicting with a `main` that hasn't moved since
/// (`conflicts`: tree → the main commit it conflicted with, already
/// filtered to the current tip).
pub fn mark(items: &mut [Item], conflicts: &BTreeMap<String, String>) {
    let stale: Vec<String> = items
        .iter()
        .filter(|i| matches!(i.gates, Gates::Failed { .. }))
        .filter_map(|i| i.rebased_from.clone())
        .collect();
    for i in items.iter_mut() {
        if matches!(i.gates, Gates::Failed { .. }) {
            i.marks.push("failed".into());
        }
        if stale.iter().any(|t| t == i.tree.as_str()) {
            i.marks.push("stale-gates".into());
        }
        if conflicts.contains_key(i.tree.as_str()) {
            i.marks.push("conflict".into());
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn required_gates_need_a_pass_or_a_skip() {
        let req = vec![
            "a".to_owned(),
            "b".to_owned(),
            "c".to_owned(),
            "d".to_owned(),
        ];
        let attests: BTreeMap<String, Outcome> = [
            ("a".to_owned(), Outcome::Pass),
            ("b".to_owned(), Outcome::Skip),
            ("c".to_owned(), Outcome::Fail),
        ]
        .into_iter()
        .collect();
        assert_eq!(not_passed(&req, &attests), ["c", "d"]);
    }
}
