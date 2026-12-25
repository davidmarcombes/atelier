//! `ledger stats`: counts and numeric aggregates over candidates, bucketed
//! by any meta keys (docs/ledger-spec.md, "stats").
//!
//! Generic: no meta key name is hard-coded here. The unit is the **attempt**
//! (one `record` event): its meta carries what producing it cost, while gate
//! results and the decision come from its tree. Decisions use the same rules
//! as every other command (`state`), and the events are the same as theirs
//! (cache plus pending), so the numbers always agree with `log` and `status`.

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::str::FromStr;

use serde::{Serialize, Serializer};
use time::OffsetDateTime;
use ulid::Ulid;

use crate::event::{Event, MachineId, Meta, MetaValue, Oid, Op, Outcome};
use crate::state::{self, State};
use crate::store::Store;
use crate::{Error, Result};

/// Keys taken from the event rather than its meta.
pub const PSEUDO_KEYS: &[&str] = &["@group", "@machine", "@month"];

/// An aggregate function.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Func {
    Sum,
    Mean,
    Median,
    P90,
}

impl Func {
    pub fn as_str(self) -> &'static str {
        match self {
            Func::Sum => "sum",
            Func::Mean => "mean",
            Func::Median => "median",
            Func::P90 => "p90",
        }
    }

    /// Apply to `values` (any order). `None` when there are none: a missing
    /// value is never treated as zero.
    pub fn apply(self, values: &[f64]) -> Option<f64> {
        if values.is_empty() {
            return None;
        }
        let mut v = values.to_vec();
        v.sort_by(f64::total_cmp);
        let n = v.len();
        #[allow(clippy::cast_precision_loss)] // counts are far below 2^52
        let len = n as f64;
        Some(match self {
            Func::Sum => v.iter().sum(),
            Func::Mean => v.iter().sum::<f64>() / len,
            Func::Median if n % 2 == 1 => v[n / 2],
            Func::Median => f64::midpoint(v[n / 2 - 1], v[n / 2]),
            // Nearest rank: the ceil(0.9 n)-th smallest value.
            Func::P90 => v[(n * 9).div_ceil(10).max(1) - 1],
        })
    }
}

/// A meta key, or a sum of keys (`tokens_in+tokens_out`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expr(pub Vec<String>);

impl FromStr for Expr {
    type Err = Error;
    fn from_str(s: &str) -> Result<Expr> {
        let keys: Vec<String> = s.split('+').map(str::trim).map(str::to_owned).collect();
        if keys.iter().any(String::is_empty) {
            return Err(Error::InvalidStats(format!(
                "{s:?}: expected a meta key or key+key…"
            )));
        }
        Ok(Expr(keys))
    }
}

impl fmt::Display for Expr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0.join("+"))
    }
}

impl Serialize for Expr {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

/// One requested aggregate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Aggregate {
    #[serde(rename = "fn")]
    pub func: Func,
    pub expr: Expr,
}

/// What to count. Empty `by` gives one bucket for everything.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Query {
    pub group: Option<String>,
    pub group_prefix: Option<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub since: Option<OffsetDateTime>,
    /// Exclusive upper bound.
    #[serde(with = "time::serde::rfc3339::option")]
    pub until: Option<OffsetDateTime>,
    /// Checks that must pass for "gates passed".
    pub require: Vec<String>,
    /// Skip records that carry any of these meta keys (e.g. `rebased_from`:
    /// a tree that isn't a new attempt). The ledger doesn't interpret them.
    pub without: Vec<String>,
    #[serde(skip)]
    pub by: Vec<String>,
    #[serde(skip)]
    pub aggregates: Vec<Aggregate>,
}

/// The combined verdict of one check on one tree: any `fail` fails it, else
/// any `pass` passes it, else any `skip` skips it; `error` alone says
/// nothing. Independent of event order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Pass,
    Fail,
    /// Deliberately not run (not applicable). Doesn't block, like a pass
    /// (`gates-spec.md`: "skipped doesn't block").
    Skip,
    None,
}

impl Verdict {
    /// Precedence when combining attestations: fail > pass > skip > none.
    fn rank(self) -> u8 {
        match self {
            Verdict::None => 0,
            Verdict::Skip => 1,
            Verdict::Pass => 2,
            Verdict::Fail => 3,
        }
    }

    fn of(o: Outcome) -> Verdict {
        match o {
            Outcome::Pass => Verdict::Pass,
            Outcome::Fail => Verdict::Fail,
            Outcome::Skip => Verdict::Skip,
            Outcome::Error => Verdict::None,
        }
    }

    /// A required check is satisfied by a pass or a skip.
    pub fn satisfies(self) -> bool {
        matches!(self, Verdict::Pass | Verdict::Skip)
    }
}

/// One `record` event with everything derived about it.
#[derive(Debug, Clone, Serialize)]
pub struct Attempt {
    pub id: Ulid,
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    pub machine: MachineId,
    pub tree: Oid,
    pub group: Option<String>,
    pub meta: Meta,
    /// The tree's decision state.
    pub state: State,
    /// Each attested check's verdict on the tree.
    pub checks: BTreeMap<String, Verdict>,
    /// Some check was attested, none failed, at least one passed, and every
    /// required check passed or was skipped.
    pub gates_passed: bool,
}

impl Attempt {
    /// Has at least one attestation.
    pub fn with_gates(&self) -> bool {
        !self.checks.is_empty()
    }

    /// The value of `key` for bucketing: a meta value (a blob as
    /// `blob:<id>`), or a pseudo key. `None` if absent.
    pub fn key(&self, key: &str) -> Option<String> {
        match key {
            "@group" => self.group.clone(),
            "@machine" => Some(self.machine.to_string()),
            "@month" => Some(format!(
                "{:04}-{:02}",
                self.at.year(),
                u8::from(self.at.month())
            )),
            k => self.meta.get(k).map(|v| match v {
                MetaValue::Text(s) => s.clone(),
                MetaValue::Blob { blob } => format!("blob:{blob}"),
            }),
        }
    }

    /// The numeric value of `expr`.
    pub fn number(&self, expr: &Expr) -> Num {
        let mut total = 0.0;
        let mut missing = false;
        for k in &expr.0 {
            match self.meta.get(k) {
                None => missing = true,
                Some(MetaValue::Blob { .. }) => return Num::Invalid,
                Some(MetaValue::Text(s)) => match parse_number(s) {
                    Some(v) => total += v,
                    None => return Num::Invalid,
                },
            }
        }
        if missing {
            Num::Missing
        } else {
            Num::Value(total)
        }
    }
}

/// An expression's value for one attempt.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Num {
    Value(f64),
    /// A key is absent.
    Missing,
    /// A key is present but not a number (or is a blob).
    Invalid,
}

/// A plain decimal number: optional `-`, digits, optional `.digits`.
pub fn parse_number(s: &str) -> Option<f64> {
    let body = s.strip_prefix('-').unwrap_or(s);
    let (int, frac) = body.split_once('.').unwrap_or((body, "0"));
    let digits = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    if !digits(int) || !digits(frac) {
        return None;
    }
    s.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// One aggregate over one bucket.
#[derive(Debug, Clone, Serialize)]
pub struct Value {
    #[serde(rename = "fn")]
    pub func: Func,
    pub expr: Expr,
    pub value: Option<f64>,
    /// Attempts with a numeric value.
    pub n: usize,
    /// Attempts lacking a key.
    pub missing: usize,
    /// Attempts with a non-numeric value.
    pub invalid: usize,
}

/// One bucket: attempts sharing the same `by` values.
#[derive(Debug, Clone, Serialize)]
pub struct Bucket {
    /// `by` key -> value (`null` when the attempt lacks the key).
    pub key: BTreeMap<String, Option<String>>,
    pub candidates: usize,
    pub with_gates: usize,
    pub gates_passed: usize,
    pub promoted: usize,
    pub deleted: usize,
    pub conflict: usize,
    pub values: Vec<Value>,
}

/// The `stats` report.
#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub filter: Query,
    pub by: Vec<String>,
    pub aggregates: Vec<Aggregate>,
    pub buckets: Vec<Bucket>,
}

fn selected(q: &Query, group: Option<&String>, meta: &Meta, at: OffsetDateTime) -> bool {
    q.without.iter().all(|k| !meta.contains_key(k))
        && q.group.as_ref().is_none_or(|g| group == Some(g))
        && q.group_prefix
            .as_ref()
            .is_none_or(|p| group.is_some_and(|g| g.starts_with(p.as_str())))
        && q.since.is_none_or(|s| at >= s)
        && q.until.is_none_or(|u| at < u)
}

/// Every attempt matching the query's filters (group, prefix, dates,
/// `without`), in event order.
pub fn attempts(events: &[Event], q: &Query) -> Vec<Attempt> {
    let candidates = state::candidates(events);
    let mut checks: BTreeMap<&Oid, BTreeMap<String, Verdict>> = BTreeMap::new();
    for e in events {
        if let Op::Attest(a) = &e.op {
            let v = checks
                .entry(&a.tree)
                .or_default()
                .entry(a.check.clone())
                .or_insert(Verdict::None);
            let new = Verdict::of(a.outcome);
            if new.rank() > v.rank() {
                *v = new;
            }
        }
    }
    events
        .iter()
        .filter_map(|e| match &e.op {
            Op::Record(r) if selected(q, r.group.as_ref(), &r.meta, e.at) => Some((e, r)),
            _ => None,
        })
        .map(|(e, r)| {
            let checks = checks.get(&r.tree).cloned().unwrap_or_default();
            let gates_passed = !checks.is_empty()
                && checks.values().all(|v| *v != Verdict::Fail)
                && checks.values().any(|v| *v == Verdict::Pass)
                && q.require
                    .iter()
                    .all(|c| checks.get(c).is_some_and(|v| v.satisfies()));
            Attempt {
                id: e.id,
                at: e.at,
                machine: e.machine.clone(),
                tree: r.tree.clone(),
                group: r.group.clone(),
                meta: r.meta.clone(),
                state: candidates.get(&r.tree).map_or(State::Recorded, |c| c.state),
                checks,
                gates_passed,
            }
        })
        .collect()
}

/// Bucket attempts by `q.by` and aggregate. Buckets are sorted by key
/// values, a missing value first.
pub fn compute(events: &[Event], q: &Query) -> Report {
    let mut groups: BTreeMap<Vec<Option<String>>, Vec<Attempt>> = BTreeMap::new();
    for a in attempts(events, q) {
        let key: Vec<Option<String>> = q.by.iter().map(|k| a.key(k)).collect();
        groups.entry(key).or_default().push(a);
    }
    let buckets = groups
        .into_iter()
        .map(|(key, list)| bucket(&q.by, key, &list, &q.aggregates))
        .collect();
    Report {
        filter: q.clone(),
        by: q.by.clone(),
        aggregates: q.aggregates.clone(),
        buckets,
    }
}

fn bucket(by: &[String], key: Vec<Option<String>>, list: &[Attempt], aggs: &[Aggregate]) -> Bucket {
    let count = |f: &dyn Fn(&Attempt) -> bool| list.iter().filter(|a| f(a)).count();
    Bucket {
        key: by.iter().cloned().zip(key).collect(),
        candidates: list.len(),
        with_gates: count(&|a| a.with_gates()),
        gates_passed: count(&|a| a.gates_passed),
        promoted: count(&|a| a.state == State::Promoted),
        deleted: count(&|a| a.state == State::Deleted),
        conflict: count(&|a| a.state == State::Conflict),
        values: aggs.iter().map(|agg| value(list, agg)).collect(),
    }
}

/// One aggregate over `list`.
pub fn value(list: &[Attempt], agg: &Aggregate) -> Value {
    let (mut values, mut missing, mut invalid) = (Vec::new(), 0, 0);
    for a in list {
        match a.number(&agg.expr) {
            Num::Value(v) => values.push(v),
            Num::Missing => missing += 1,
            Num::Invalid => invalid += 1,
        }
    }
    Value {
        func: agg.func,
        expr: agg.expr.clone(),
        value: agg.func.apply(&values),
        n: values.len(),
        missing,
        invalid,
    }
}

/// [`compute`] over the store's events (cache plus pending).
pub fn stats(store: &Store, q: &Query) -> Result<Report> {
    let (events, _): (Vec<Event>, HashSet<Ulid>) = crate::commands::all_events(store)?;
    Ok(compute(&events, q))
}

/// Parse `--since`/`--until`: `YYYY-MM-DD` (midnight UTC; for an upper
/// bound, the end of that day) or RFC 3339.
pub fn parse_time(s: &str, upper: bool) -> Result<OffsetDateTime> {
    use time::format_description::well_known::Rfc3339;
    if let Ok(t) = OffsetDateTime::parse(s, &Rfc3339) {
        return Ok(t);
    }
    let fmt = time::macros::format_description!("[year]-[month]-[day]");
    let d = time::Date::parse(s, &fmt).map_err(|_| {
        Error::InvalidStats(format!("{s:?}: expected YYYY-MM-DD or an RFC 3339 time"))
    })?;
    let d = if upper { d.next_day().unwrap_or(d) } else { d };
    Ok(d.midnight().assume_utc())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::event::{Attest, Delete, Promote, Record};

    const T1: &str = "1111111111111111111111111111111111111111";
    const T2: &str = "2222222222222222222222222222222222222222";
    const T3: &str = "3333333333333333333333333333333333333333";
    const C: &str = "cccccccccccccccccccccccccccccccccccccccc";

    fn ev(op: Op) -> Event {
        Event::new("m1".parse().unwrap(), op)
    }

    fn record(tree: &str, group: &str, meta: &[(&str, &str)]) -> Event {
        ev(Op::Record(Record {
            tree: tree.parse().unwrap(),
            change_id: None,
            group: Some(group.into()),
            meta: meta
                .iter()
                .map(|(k, v)| ((*k).to_owned(), MetaValue::Text((*v).to_owned())))
                .collect(),
        }))
    }

    fn attest(tree: &str, check: &str, outcome: Outcome) -> Event {
        ev(Op::Attest(Attest {
            tree: tree.parse().unwrap(),
            check: check.into(),
            outcome,
            meta: Meta::new(),
        }))
    }

    fn agg(func: Func, expr: &str) -> Aggregate {
        Aggregate {
            func,
            expr: expr.parse().unwrap(),
        }
    }

    fn sample() -> Vec<Event> {
        vec![
            record(
                T1,
                "bug:1",
                &[
                    ("harness", "a@1/x"),
                    ("tokens_in", "100"),
                    ("tokens_out", "10"),
                    ("cost_usd", "1.5"),
                ],
            ),
            record(
                T2,
                "bug:1",
                &[
                    ("harness", "a@1/x"),
                    ("tokens_in", "300"),
                    ("tokens_out", "30"),
                    ("cost_usd", "oops"),
                ],
            ),
            record(T3, "bug:2", &[("harness", "b@2/y"), ("tokens_in", "50")]),
            attest(T1, "test", Outcome::Pass),
            attest(T1, "lint", Outcome::Pass),
            attest(T2, "test", Outcome::Fail),
            attest(T2, "test", Outcome::Pass),
            attest(T3, "lint", Outcome::Error),
            ev(Op::Promote(Promote {
                tree: T1.parse().unwrap(),
                commit: C.parse().unwrap(),
                resolves: vec![],
                meta: Meta::new(),
            })),
            ev(Op::Delete(Delete {
                tree: T2.parse().unwrap(),
                reason: None,
                resolves: vec![],
                meta: Meta::new(),
            })),
        ]
    }

    #[test]
    fn functions() {
        let v = [5.0, 1.0, 3.0, 2.0, 4.0];
        assert_eq!(Func::Sum.apply(&v), Some(15.0));
        assert_eq!(Func::Mean.apply(&v), Some(3.0));
        assert_eq!(Func::Median.apply(&v), Some(3.0));
        assert_eq!(Func::Median.apply(&[1.0, 2.0]), Some(1.5));
        assert_eq!(Func::P90.apply(&v), Some(5.0));
        let ten: Vec<f64> = (1..=10).map(f64::from).collect();
        assert_eq!(Func::P90.apply(&ten), Some(9.0));
        assert_eq!(Func::P90.apply(&[7.0]), Some(7.0));
        assert_eq!(Func::Median.apply(&[]), None);
        assert_eq!(Func::Sum.apply(&[]), None);
    }

    #[test]
    fn numbers_and_exprs() {
        assert_eq!(parse_number("-1.25"), Some(-1.25));
        for bad in ["", "1e3", "NaN", ".5", "1.", "0x10", "1,0"] {
            assert_eq!(parse_number(bad), None, "{bad:?}");
        }
        assert_eq!(
            "a + b".parse::<Expr>().unwrap(),
            Expr(vec!["a".into(), "b".into()])
        );
        assert!("a++b".parse::<Expr>().is_err());
    }

    #[test]
    fn buckets_counts_and_aggregates() {
        let q = Query {
            by: vec!["harness".into()],
            aggregates: vec![
                agg(Func::Median, "tokens_in+tokens_out"),
                agg(Func::Sum, "cost_usd"),
            ],
            ..Query::default()
        };
        let r = compute(&sample(), &q);
        assert_eq!(r.buckets.len(), 2);
        let a = &r.buckets[0];
        assert_eq!(a.key["harness"].as_deref(), Some("a@1/x"));
        assert_eq!((a.candidates, a.with_gates, a.gates_passed), (2, 2, 1));
        assert_eq!((a.promoted, a.deleted, a.conflict), (1, 1, 0));
        // median of 110 and 330
        assert_eq!(a.values[0].value, Some(220.0));
        assert_eq!(a.values[0].n, 2);
        // "oops" is invalid, not zero and not dropped silently
        assert_eq!(
            (a.values[1].value, a.values[1].n, a.values[1].invalid),
            (Some(1.5), 1, 1)
        );
        let b = &r.buckets[1];
        // only `error` attested: has gates, didn't pass
        assert_eq!((b.with_gates, b.gates_passed), (1, 0));
        assert_eq!((b.values[0].value, b.values[0].missing), (None, 1));
        assert_eq!(b.values[1].missing, 1);
    }

    #[test]
    fn filters_require_and_missing_keys() {
        let q = Query {
            group_prefix: Some("bug:1".into()),
            require: vec!["lint".into()],
            by: vec!["model".into(), "@group".into()],
            ..Query::default()
        };
        let r = compute(&sample(), &q);
        assert_eq!(r.buckets.len(), 1);
        let b = &r.buckets[0];
        assert_eq!(b.key["model"], None);
        assert_eq!(b.key["@group"].as_deref(), Some("bug:1"));
        // T1 passed lint and test; T2 never attested lint
        assert_eq!((b.candidates, b.gates_passed), (2, 1));
        let none = Query {
            group: Some("bug:9".into()),
            ..Query::default()
        };
        assert!(compute(&sample(), &none).buckets.is_empty());
    }

    /// A required check that was skipped (not applicable) doesn't block,
    /// whatever the order of its attestations; a skip alone isn't a pass.
    #[test]
    fn a_skipped_required_check_does_not_block() {
        let q = Query {
            require: vec!["test".into(), "config".into()],
            ..Query::default()
        };
        let mut events = vec![
            record(T1, "bug:1", &[]),
            attest(T1, "test", Outcome::Pass),
            attest(T1, "config", Outcome::Skip),
            record(T2, "bug:1", &[]),
            attest(T2, "config", Outcome::Skip),
            attest(T2, "test", Outcome::Skip),
            record(T3, "bug:1", &[]),
            attest(T3, "test", Outcome::Pass),
            attest(T3, "config", Outcome::Skip),
            attest(T3, "config", Outcome::Fail),
        ];
        let a = attempts(&events, &q);
        assert_eq!(a[0].checks["config"], Verdict::Skip);
        assert!(a[0].gates_passed);
        assert!(!a[1].gates_passed, "only skips: nothing passed");
        assert_eq!(a[2].checks["config"], Verdict::Fail);
        assert!(!a[2].gates_passed);
        // Order doesn't matter: a pass after a skip is a pass.
        events.push(attest(T2, "test", Outcome::Pass));
        let a = attempts(&events, &q);
        assert_eq!(a[1].checks["test"], Verdict::Pass);
        assert!(a[1].gates_passed);
    }

    #[test]
    fn without_skips_records_carrying_a_key() {
        let mut events = sample();
        events.push(record(T1, "bug:1", &[("rebased_from", T2)]));
        let all = compute(&events, &Query::default());
        assert_eq!(all.buckets[0].candidates, 4);
        let q = Query {
            without: vec!["rebased_from".into(), "absent".into()],
            ..Query::default()
        };
        let r = compute(&events, &q);
        assert_eq!(r.buckets[0].candidates, 3);
        assert_eq!(r.buckets[0].promoted, 1);
    }

    #[test]
    fn one_bucket_without_by_and_time_bounds() {
        let r = compute(&sample(), &Query::default());
        assert_eq!(r.buckets.len(), 1);
        assert_eq!(r.buckets[0].candidates, 3);
        let later = Query {
            since: Some(parse_time("2999-01-01", false).unwrap()),
            ..Query::default()
        };
        assert!(compute(&sample(), &later).buckets.is_empty());
        let until = parse_time("2026-12-18", true).unwrap();
        assert_eq!(until, parse_time("2026-12-19T00:00:00Z", false).unwrap());
        assert!(parse_time("18/12/2026", false).is_err());
    }
}
