//! Efficiency views over the ledger: accuracy (gates, decisions) against
//! cost (well-known meta keys), computed by `ledger::stats` — the same
//! function behind `ledger stats`. Missing data is shown as missing ("cost
//! known for 12/30"), never as zero.

use std::collections::BTreeSet;
use std::path::Path;

use ledger::event::{Event, MetaValue, Op};
use ledger::state::State as CandState;
use ledger::stats::{self, Aggregate, Attempt, Bucket, Func, Query, Value, Verdict};
use ledger::wellknown;
use maud::{Html, html};
use time::{Duration, OffsetDateTime};

use crate::layout::chip;
use crate::links;

/// Default buckets on the efficiency page.
pub const DEFAULT_BY: [&str; 2] = ["harness", "model"];
/// Days covered by default (and by the home tile).
pub const DEFAULT_DAYS: i64 = 30;
/// How many `by` selectors the page offers.
pub const MAX_BY: usize = 3;
/// Total tokens: input plus output. Cache reads are priced differently and
/// would dominate, so they're shown separately.
pub const TOTAL_TOKENS: &str = "tokens_in+tokens_out";

/// The required gates of the `default` policy in the project's
/// `.atelier/gates.toml` (found at the root above `dir`), if any.
pub fn required_gates(dir: &Path) -> Vec<String> {
    let Some(root) = dir
        .ancestors()
        .find(|d| d.join(".git").exists() || d.join(".jj").is_dir())
    else {
        return Vec::new();
    };
    // Retries once: `atelier` may be replacing the file (ADR 0038).
    let Ok(Some(bytes)) = ledger::files::read(&root.join(gates::format::FILE)) else {
        return Vec::new();
    };
    let Ok(file) = gates::format::parse(&String::from_utf8_lossy(&bytes)) else {
        return Vec::new();
    };
    file.policy_gates(gates::format::DEFAULT_POLICY)
        .unwrap_or_default()
        .into_iter()
        .filter(|(_, g)| g.required)
        .map(|(name, _)| name.to_owned())
        .collect()
}

// ------------------------------------------------------------------ formatting

/// `950`, `41.2k`, `1.3M`.
pub fn fmt_tokens(v: f64) -> String {
    if v < 1_000.0 {
        format!("{v:.0}")
    } else if v < 1_000_000.0 {
        format!("{:.1}k", v / 1_000.0)
    } else {
        format!("{:.1}M", v / 1_000_000.0)
    }
}

/// `$0.84`; sub-cent values keep four decimals.
pub fn fmt_cost(v: f64) -> String {
    if v > 0.0 && v < 0.01 {
        format!("${v:.4}")
    } else {
        format!("${v:.2}")
    }
}

/// `45s`, `6m12s`, `1h02m`.
pub fn fmt_duration(v: f64) -> String {
    // Whole seconds; durations are far below u64::MAX.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let s = v.max(0.0).round() as u64;
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m{:02}s", s / 60, s % 60),
        _ => format!("{}h{:02}m", s / 3600, (s % 3600) / 60),
    }
}

/// `12/30 (40%)`.
fn ratio(part: usize, whole: usize) -> String {
    if whole == 0 {
        "—".to_owned()
    } else {
        #[allow(clippy::cast_precision_loss)] // small counts
        let pct = part as f64 * 100.0 / whole as f64;
        format!("{part}/{whole} ({pct:.0}%)")
    }
}

/// A cell for one aggregate: the value and how many candidates had it.
fn value_cell(v: &Value, total: usize, what: &str, fmt: fn(f64) -> String) -> Html {
    let mut title = format!("{what} known for {}/{total}", v.n);
    if v.invalid > 0 {
        title = format!("{title} ({} not a number)", v.invalid);
    }
    html! {
        td title=(title) {
            @match v.value {
                Some(x) => { (fmt(x)) }
                None => { span.muted { "—" } }
            }
            " " span.muted { "(" (v.n) "/" (total) ")" }
        }
    }
}

/// A well-known meta value as text: the formatted number, `—` when absent,
/// a warning chip when malformed.
fn meta_cell<T>(v: Option<Result<T, wellknown::ParseError>>, fmt: impl Fn(T) -> String) -> Html {
    match v {
        None => html! { td.muted { "—" } },
        Some(Ok(x)) => html! { td { (fmt(x)) } },
        Some(Err(e)) => {
            html! { td { (chip("warning", "invalid")) span.muted title=(e.to_string()) { "?" } } }
        }
    }
}

fn text_cell(a: &Attempt, key: &str) -> Html {
    match a.meta.get(key) {
        Some(MetaValue::Text(t)) => html! { td { (t) } },
        Some(MetaValue::Blob { .. }) => html! { td { (chip("warning", "blob")) } },
        None => html! { td.muted { "—" } },
    }
}

#[allow(clippy::cast_precision_loss)] // token counts are far below 2^52
fn count(n: u64) -> String {
    fmt_tokens(n as f64)
}

fn gates_cell(a: &Attempt) -> Html {
    if a.checks.is_empty() {
        return html! { td.muted { "—" } };
    }
    let passed = a.checks.values().filter(|v| **v == Verdict::Pass).count();
    let skipped = a.checks.values().filter(|v| **v == Verdict::Skip).count();
    let failed = a.checks.values().any(|v| *v == Verdict::Fail);
    let class = if a.gates_passed {
        "pass"
    } else if failed {
        "fail"
    } else {
        "warning"
    };
    let detail: Vec<String> = a
        .checks
        .iter()
        .map(|(c, v)| {
            let v = match v {
                Verdict::Pass => "pass",
                Verdict::Fail => "fail",
                Verdict::Skip => "skip",
                Verdict::None => "no result",
            };
            format!("{c}: {v}")
        })
        .collect();
    let mut text = format!("{passed}/{} pass", a.checks.len());
    if skipped > 0 {
        text = format!("{text}, {skipped} skip");
    }
    html! {
        td title=(detail.join(", ")) { (chip(class, &text)) }
    }
}

// ------------------------------------------------------------------ group table

/// Records carrying this key aren't attempts but a rebase made by
/// `atelier land` (`review-spec.md` §6.1), so they're never counted.
pub const REBASED_FROM: &str = "rebased_from";

fn not_attempts() -> Vec<String> {
    vec![REBASED_FROM.to_owned()]
}

/// One row per recorded attempt in `group`: harness, model, gates,
/// decision, tokens, turns, cost, duration.
pub fn comparison_table(events: &[Event], group: &str, require: &[String]) -> Html {
    let q = Query {
        group: Some(group.to_owned()),
        require: require.to_vec(),
        without: not_attempts(),
        ..Query::default()
    };
    let attempts = stats::attempts(events, &q);
    if attempts.is_empty() {
        return html! {};
    }
    html! {
        h2 { "Comparison" }
        table.compare {
            tr {
                th { "Candidate" } th { "Harness" } th { "Model" } th { "Gates" } th { "Decision" }
                th { "In" } th { "Out" } th { "Cached" } th { "Turns" } th { "Cost" } th { "Time" }
            }
            @for a in &attempts {
                tr {
                    td { a.mono href=(links::candidate_url(a.tree.as_str())) { (a.tree.short()) } }
                    (text_cell(a, "harness"))
                    (text_cell(a, "model"))
                    (gates_cell(a))
                    td { (chip(a.state.as_str(), a.state.as_str())) }
                    (meta_cell(wellknown::tokens_in(&a.meta), count))
                    (meta_cell(wellknown::tokens_out(&a.meta), count))
                    (meta_cell(wellknown::tokens_cached(&a.meta), count))
                    (meta_cell(wellknown::turns(&a.meta), |n| n.to_string()))
                    (meta_cell(wellknown::cost_usd(&a.meta), fmt_cost))
                    (meta_cell(wellknown::duration_s(&a.meta), fmt_duration))
                }
            }
        }
    }
}

// ------------------------------------------------------------------ efficiency page

/// Filters of the efficiency page, from its query string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Params {
    pub by: Vec<String>,
    /// `YYYY-MM-DD`, inclusive.
    pub from: String,
    /// `YYYY-MM-DD`, inclusive.
    pub to: String,
    pub prefix: String,
}

fn ymd(t: OffsetDateTime) -> String {
    format!("{:04}-{:02}-{:02}", t.year(), u8::from(t.month()), t.day())
}

impl Params {
    /// From decoded query pairs; defaults: harness × model, the last
    /// [`DEFAULT_DAYS`] days, every group.
    pub fn from_pairs(pairs: &[(String, String)], now: OffsetDateTime) -> Params {
        let get = |k: &str| {
            pairs
                .iter()
                .find(|(n, _)| n == k)
                .map(|(_, v)| v.trim().to_owned())
        };
        let by: Vec<String> = pairs
            .iter()
            .filter(|(n, v)| n == "by" && !v.trim().is_empty())
            .map(|(_, v)| v.trim().to_owned())
            .take(MAX_BY)
            .collect();
        let explicit_by = pairs.iter().any(|(n, _)| n == "by");
        Params {
            by: if explicit_by {
                by
            } else {
                DEFAULT_BY.map(str::to_owned).to_vec()
            },
            from: get("from").unwrap_or_else(|| ymd(now - Duration::days(DEFAULT_DAYS))),
            to: get("to").unwrap_or_else(|| ymd(now)),
            prefix: get("prefix").unwrap_or_default(),
        }
    }

    /// The stats query, or a message for a bad date.
    pub fn query(&self, require: &[String]) -> Result<Query, String> {
        let date = |s: &str, upper: bool| {
            if s.is_empty() {
                Ok(None)
            } else {
                stats::parse_time(s, upper)
                    .map(Some)
                    .map_err(|e| e.to_string())
            }
        };
        let agg = |func, expr: &str| Aggregate {
            func,
            expr: expr
                .parse()
                .unwrap_or_else(|_| stats::Expr(vec![expr.to_owned()])),
        };
        Ok(Query {
            group: None,
            group_prefix: (!self.prefix.is_empty()).then(|| self.prefix.clone()),
            since: date(&self.from, false)?,
            until: date(&self.to, true)?,
            require: require.to_vec(),
            without: not_attempts(),
            by: self.by.clone(),
            aggregates: vec![
                agg(Func::Median, TOTAL_TOKENS),
                agg(Func::P90, TOTAL_TOKENS),
                agg(Func::Median, "cost_usd"),
                agg(Func::Median, "duration_s"),
            ],
        })
    }
}

/// Keys worth offering in the `by` selectors: the pseudo keys, then every
/// text meta key seen on a record event.
pub fn key_choices(events: &[Event]) -> Vec<String> {
    let mut keys: BTreeSet<String> = BTreeSet::new();
    for e in events {
        if let Op::Record(r) = &e.op {
            keys.extend(
                r.meta
                    .iter()
                    .filter(|(_, v)| matches!(v, MetaValue::Text(_)))
                    .map(|(k, _)| k.clone()),
            );
        }
    }
    for k in DEFAULT_BY {
        keys.insert(k.to_owned());
    }
    stats::PSEUDO_KEYS
        .iter()
        .map(|k| (*k).to_owned())
        .chain(keys)
        .collect()
}

fn bucket_row(b: &Bucket, by: &[String]) -> Html {
    let total = b.candidates;
    html! {
        tr {
            @for k in by {
                td { @match &b.key[k] { Some(v) => { (v) } None => { span.muted { "(none)" } } } }
            }
            td { (total) }
            td title={ "gate results known for " (b.with_gates) "/" (total) } { (ratio(b.gates_passed, b.with_gates)) }
            td { (ratio(b.promoted, total)) }
            (value_cell(&b.values[0], total, "tokens", fmt_tokens))
            (value_cell(&b.values[1], total, "tokens", fmt_tokens))
            (value_cell(&b.values[2], total, "cost", fmt_cost))
            (value_cell(&b.values[3], total, "duration", fmt_duration))
        }
    }
}

/// The page body (without the shell).
pub fn page_body(events: &[Event], params: &Params, require: &[String]) -> Html {
    let choices = key_choices(events);
    let report = params.query(require).map(|q| stats::compute(events, &q));
    html! {
        h1 { "Efficiency" }
        p.muted {
            "Accuracy (gates, decisions) against cost (meta keys "
            code { "tokens_in" } ", " code { "tokens_out" } ", " code { "cost_usd" } ", " code { "duration_s" } ")"
            " per candidate. Tokens are input + output, without cache reads. "
            "Each value says how many candidates had it; missing is never counted as zero."
            @if !require.is_empty() { " Gates passed means these passed or were skipped: " (require.join(", ")) "." }
        }
        form.filters method="get" action="/ledger/efficiency" {
            @for i in 0..MAX_BY {
                @let current = params.by.get(i).map_or("", String::as_str);
                div {
                    label for={ "by" (i) } { @if i == 0 { "By" } @else { "then by" } }
                    select id={ "by" (i) } name="by" {
                        option value="" selected[current.is_empty()] { "—" }
                        @for k in &choices {
                            option value=(k) selected[k == current] { (k) }
                        }
                    }
                }
            }
            div { label for="from" { "From" } input #from type="date" name="from" value=(params.from); }
            div { label for="to" { "To" } input #to type="date" name="to" value=(params.to); }
            div { label for="prefix" { "Group prefix" } input #prefix type="search" name="prefix" placeholder="bug:" value=(params.prefix); }
            input type="submit" value="Apply";
        }
        @match &report {
            Err(e) => { pre.error { (e) } }
            Ok(r) if r.buckets.is_empty() => { p.muted { "No candidates match." } }
            Ok(r) => {
                table.compare {
                    tr {
                        @for k in &r.by { th { (k) } }
                        th { "Candidates" } th { "Gates passed" } th { "Promoted" }
                        th { "Median tokens" } th { "p90 tokens" } th { "Median cost" } th { "Median time" }
                    }
                    @for b in &r.buckets { (bucket_row(b, &r.by)) }
                }
            }
        }
    }
}

// ------------------------------------------------------------------ home tile

/// Median `cost_usd` of candidates promoted among those recorded in the
/// last [`DEFAULT_DAYS`] days, with how many had a cost.
pub fn median_promoted_cost(events: &[Event], now: OffsetDateTime) -> (Option<f64>, usize, usize) {
    let q = Query {
        since: Some(now - Duration::days(DEFAULT_DAYS)),
        without: not_attempts(),
        ..Query::default()
    };
    let promoted: Vec<Attempt> = stats::attempts(events, &q)
        .into_iter()
        .filter(|a| a.state == CandState::Promoted)
        .collect();
    let v = stats::value(
        &promoted,
        &Aggregate {
            func: Func::Median,
            expr: stats::Expr(vec!["cost_usd".to_owned()]),
        },
    );
    (v.value, v.n, promoted.len())
}

/// The tile's stat.
pub fn tile_stat(events: &[Event], now: OffsetDateTime) -> Html {
    let (median, n, total) = median_promoted_cost(events, now);
    html! {
        div.stat title={ "cost known for " (n) "/" (total) " promoted candidates" } {
            b { @match median { Some(v) => { (fmt_cost(v)) } None => { "—" } } }
            "median cost per promoted candidate (" (DEFAULT_DAYS) " days"
            @if total > 0 { ", cost known for " (n) "/" (total) }
            ")"
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Readers never see a half-written `gates.toml` while it is replaced
    /// over and over, on every OS (ADR 0038).
    #[test]
    fn required_gates_reads_survive_concurrent_rewrites() {
        let root = std::env::temp_dir().join(format!("viewer-gates-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".atelier")).unwrap();
        std::fs::create_dir_all(root.join(".jj")).unwrap();
        let file = root.join(".atelier/gates.toml");
        let text = |n: usize| {
            use std::fmt::Write as _;
            let mut t = String::from("v = 1\n[policy.default]\ngates = [");
            for i in 0..20 {
                let _ = write!(t, "\"g{i}\", ");
            }
            t.push_str("]\n");
            for i in 0..20 {
                let required = i % 2 == 0;
                let _ = write!(
                    t,
                    "[gate.g{i}]\nargv = [\"x\"]\nrequired = {required}\n# {n}\n"
                );
            }
            t
        };
        ledger::files::write_atomic(&file, text(0).as_bytes()).unwrap();
        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|s| {
            s.spawn(|| {
                for n in 1..200 {
                    ledger::files::write_atomic(&file, text(n).as_bytes()).unwrap();
                }
                done.store(true, std::sync::atomic::Ordering::SeqCst);
            });
            for _ in 0..2 {
                s.spawn(|| {
                    while !done.load(std::sync::atomic::Ordering::SeqCst) {
                        assert_eq!(required_gates(&root).len(), 10);
                    }
                });
            }
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn formats() {
        assert_eq!(fmt_tokens(950.0), "950");
        assert_eq!(fmt_tokens(41_230.0), "41.2k");
        assert_eq!(fmt_tokens(1_260_000.0), "1.3M");
        assert_eq!(fmt_cost(0.84), "$0.84");
        assert_eq!(fmt_cost(0.0042), "$0.0042");
        assert_eq!(fmt_cost(0.0), "$0.00");
        assert_eq!(fmt_duration(45.0), "45s");
        assert_eq!(fmt_duration(372.0), "6m12s");
        assert_eq!(fmt_duration(3720.0), "1h02m");
        assert_eq!(ratio(3, 4), "3/4 (75%)");
        assert_eq!(ratio(0, 0), "—");
    }

    #[test]
    fn params_defaults_and_explicit_values() {
        let now = OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap();
        let p = Params::from_pairs(&[], now);
        assert_eq!(p.by, ["harness", "model"]);
        assert_eq!(
            (p.from.as_str(), p.to.as_str()),
            ("2026-12-16", "2027-01-15")
        );
        let pairs: Vec<(String, String)> = [
            ("by", "@month"),
            ("by", ""),
            ("by", "model"),
            ("prefix", "bug:"),
        ]
        .iter()
        .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
        .collect();
        let p = Params::from_pairs(&pairs, now);
        assert_eq!(p.by, ["@month", "model"]);
        assert_eq!(p.prefix, "bug:");
        let q = p.query(&[]).unwrap();
        assert_eq!(q.group_prefix.as_deref(), Some("bug:"));
        let bad = Params {
            from: "soon".into(),
            ..p
        };
        assert!(bad.query(&[]).is_err());
    }

    #[test]
    fn required_gates_come_from_gates_toml() {
        let root = std::env::temp_dir().join(format!("atelier-view-gates-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(root.join(".atelier")).unwrap();
        std::fs::create_dir_all(root.join("sub")).unwrap();
        assert!(required_gates(&root.join("sub")).is_empty());
        std::fs::write(
            root.join(".atelier/gates.toml"),
            "v = 1\n[gate.test]\nargv = [\"t\"]\n\
             [gate.bench]\nargv = [\"b\"]\nrequired = false\n\
             [gate.lint]\nargv = [\"l\"]\n\
             [gate.other]\nargv = [\"o\"]\n\
             [policy.default]\ngates = [\"test\", \"bench\", \"lint\"]\n",
        )
        .unwrap();
        assert_eq!(required_gates(&root.join("sub")), ["test", "lint"]);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
