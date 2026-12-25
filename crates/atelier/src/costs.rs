//! What agent jobs cost, per issue and in total, for `atelier status`
//! (docs/atelier-spec.md §8, "status").
//!
//! Two sources, joined on the job id: the ledger's records (`cost_usd`
//! meta on candidates of `bug:<issue>` groups; durable and synced), and
//! the jobs still in the runtime directory, for jobs that recorded nothing
//! (agent failures, no change). A job counted in the ledger is never
//! counted again from its `result.json`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use ledger::event::Op;
use serde::Serialize;
use time::OffsetDateTime;

use crate::review::queue::{GROUP_PREFIX, text};

/// One job's cost, from either source.
#[derive(Debug, Clone, PartialEq)]
pub struct Spent {
    /// The job id, when known (records made before jobs had ids have none).
    pub job: Option<String>,
    pub issue: String,
    pub usd: f64,
    pub at: OffsetDateTime,
}

/// One issue's total.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct IssueCost {
    pub issue: String,
    pub cost_usd: f64,
    pub jobs: usize,
}

/// Every issue's total, most expensive first, and the project's.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Costs {
    pub cost_usd: f64,
    pub jobs: usize,
    pub issues: Vec<IssueCost>,
    /// RFC 3339 lower bound, when one was given.
    pub since: Option<String>,
}

/// Add up `ledger` (records) and `runtime` (job results) entries at or
/// after `since`. A job id in both counts once, from the ledger.
pub fn total(ledger: &[Spent], runtime: &[Spent], since: Option<OffsetDateTime>) -> Costs {
    let in_ledger: BTreeSet<&str> = ledger.iter().filter_map(|s| s.job.as_deref()).collect();
    let mut per: BTreeMap<&str, (f64, usize)> = BTreeMap::new();
    let mut seen_runtime: BTreeSet<&str> = BTreeSet::new();
    let runtime_only = runtime.iter().filter(|s| {
        s.job
            .as_deref()
            .is_some_and(|j| !in_ledger.contains(j) && seen_runtime.insert(j))
    });
    for s in ledger
        .iter()
        .chain(runtime_only)
        .filter(|s| since.is_none_or(|t| s.at >= t))
    {
        let e = per.entry(s.issue.as_str()).or_default();
        e.0 += s.usd;
        e.1 += 1;
    }
    let mut issues: Vec<IssueCost> = per
        .into_iter()
        .map(|(issue, (usd, jobs))| IssueCost {
            issue: issue.to_owned(),
            cost_usd: usd,
            jobs,
        })
        .collect();
    issues.sort_by(|a, b| {
        b.cost_usd
            .total_cmp(&a.cost_usd)
            .then_with(|| a.issue.cmp(&b.issue))
    });
    Costs {
        cost_usd: issues.iter().map(|i| i.cost_usd).sum(),
        jobs: issues.iter().map(|i| i.jobs).sum(),
        issues,
        since: since.and_then(|t| {
            t.format(&time::format_description::well_known::Rfc3339)
                .ok()
        }),
    }
}

/// The ledger's records with a cost, in `bug:` groups (rebases carry no
/// cost, so they don't count twice).
fn from_ledger(root: &Path) -> Result<Vec<Spent>, String> {
    let store = ledger::store::Store::discover_from(root).map_err(|e| e.to_string())?;
    let snapshot = ledger::query::Snapshot::load(&store).map_err(|e| e.to_string())?;
    Ok(snapshot
        .events
        .iter()
        .filter_map(|e| {
            let Op::Record(r) = &e.op else { return None };
            let issue = r.group.as_deref()?.strip_prefix(GROUP_PREFIX)?;
            let usd = text(&r.meta, "cost_usd").and_then(ledger::wellknown::parse_decimal)?;
            Some(Spent {
                job: text(&r.meta, "job").map(str::to_owned),
                issue: issue.to_owned(),
                usd,
                at: e.at,
            })
        })
        .collect())
}

/// Finished jobs in the runtime directory that reported a cost, and their
/// reviewer passes (`<job>#reviewer`; never in the ledger).
fn from_runtime(root: &Path) -> Vec<Spent> {
    let Ok(rt) = crate::jobs::store::Runtime::open(root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for j in rt.jobs().unwrap_or_default() {
        let Some(r) = rt.load_result(&j.id).ok().flatten() else {
            continue;
        };
        let Some(issue) = r.issue.clone() else {
            continue;
        };
        if let Some(usd) = r.usage.cost_usd {
            out.push(Spent {
                job: Some(r.job.clone()),
                issue: issue.clone(),
                usd,
                at: r.finished,
            });
        }
        if let Some(usd) = r.reviewer.as_ref().and_then(|x| x.cost_usd) {
            out.push(Spent {
                job: Some(format!("{}#reviewer", r.job)),
                issue,
                usd,
                at: r.finished,
            });
        }
    }
    out
}

/// The project's costs since `since`. A ledger that can't be read is an
/// error string (status shows it as a warning).
pub fn collect(root: &Path, since: Option<OffsetDateTime>) -> Result<Costs, String> {
    Ok(total(&from_ledger(root)?, &from_runtime(root), since))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn spent(job: Option<&str>, issue: &str, usd: f64, at: i64) -> Spent {
        Spent {
            job: job.map(str::to_owned),
            issue: issue.into(),
            usd,
            at: OffsetDateTime::from_unix_timestamp(at).unwrap(),
        }
    }

    #[test]
    fn jobs_in_the_ledger_count_once_and_issues_are_sorted_by_cost() {
        let ledger = [
            spent(Some("j1"), "a", 0.5, 10),
            spent(Some("j2"), "b", 1.0, 20),
            spent(None, "a", 0.25, 30),
        ];
        let runtime = [
            spent(Some("j1"), "a", 0.5, 11),   // same job: not again
            spent(Some("j3"), "a", 0.125, 40), // failed job, no record
            spent(Some("j3"), "a", 0.125, 40), // listed twice: once
        ];
        let c = total(&ledger, &runtime, None);
        assert_eq!(c.jobs, 4);
        assert!((c.cost_usd - 1.875).abs() < 1e-9);
        assert_eq!(c.issues[0].issue, "b");
        assert_eq!((c.issues[1].issue.as_str(), c.issues[1].jobs), ("a", 3));

        let since = total(
            &ledger,
            &runtime,
            Some(OffsetDateTime::from_unix_timestamp(25).unwrap()),
        );
        assert_eq!(since.jobs, 2);
        assert!((since.cost_usd - 0.375).abs() < 1e-9);
        assert_eq!(since.since.as_deref(), Some("1970-01-01T00:00:25Z"));
    }

    proptest! {
        /// The total is the sum of the issues; every job id counts once.
        #[test]
        fn totals_add_up_and_job_ids_count_once(
            ledger in prop::collection::vec((prop::option::of(0u8..6), 0u8..3, 0u32..100), 0..8),
            runtime in prop::collection::vec((0u8..6, 0u8..3, 0u32..100), 0..8),
        ) {
            let l: Vec<Spent> = ledger.iter().map(|(j, i, c)| spent(
                j.map(|j| format!("j{j}")).as_deref(), &format!("i{i}"), f64::from(*c), 0)).collect();
            let r: Vec<Spent> = runtime.iter().map(|(j, i, c)| spent(
                Some(&format!("j{j}")), &format!("i{i}"), f64::from(*c), 0)).collect();
            let c = total(&l, &r, None);
            let sum: f64 = c.issues.iter().map(|i| i.cost_usd).sum();
            prop_assert!((c.cost_usd - sum).abs() < 1e-6);
            let ids: BTreeSet<String> = l.iter().chain(&r).filter_map(|s| s.job.clone()).collect();
            let anonymous = l.iter().filter(|s| s.job.is_none()).count();
            let ledger_dupes = {
                let named: Vec<&String> = l.iter().filter_map(|s| s.job.as_ref()).collect();
                named.len() - named.iter().collect::<BTreeSet<_>>().len()
            };
            // Ledger records are each counted (a job records one tree);
            // runtime adds only jobs the ledger doesn't have.
            prop_assert_eq!(c.jobs, ids.len() + anonymous + ledger_dupes);
        }
    }
}
