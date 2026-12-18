//! Compact output of every command (docs/ledger-spec.md §8), as `insta`
//! snapshots, plus `stats` and the well-known-key warnings end to end.
//!
//! Event ids, times and commit ids change on every run; they are replaced by
//! placeholders before comparing. Tree ids are content hashes and stay.

#![allow(clippy::unwrap_used)]

mod common;

use common::{Clone as Repo, World};

/// Replace run-dependent values: event ids (`<ULID>`), times (`<AT>`), and
/// each `(value, placeholder)` in `known`.
fn normalize(text: &str, known: &[(String, &str)]) -> String {
    let ulid = |f: &str| {
        f.len() == 26
            && f.bytes()
                .all(|b| b.is_ascii_digit() || b.is_ascii_uppercase())
    };
    let at = |f: &str| f.len() == 20 && f.ends_with('Z') && f.as_bytes()[10] == b'T';
    let mut out = String::new();
    for line in text.lines() {
        let fields: Vec<String> = line
            .split('\t')
            .map(|field| {
                field
                    .split(',')
                    .map(|f| {
                        if ulid(f) {
                            "<ULID>".to_owned()
                        } else if at(f) {
                            "<AT>".to_owned()
                        } else {
                            known
                                .iter()
                                .find(|(v, _)| v == f)
                                .map_or_else(|| f.to_owned(), |(_, p)| (*p).to_owned())
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .collect();
        out.push_str(&fields.join("\t"));
        out.push('\n');
    }
    out
}

struct Fixture {
    _world: World,
    a: Repo,
    known: Vec<(String, &'static str)>,
}

impl Fixture {
    /// stdout of a compact run, which must succeed, normalized.
    fn compact(&self, args: &[&str]) -> String {
        let r = self.a.run(args);
        assert!(r.ok, "ledger {args:?}:\n{}{}", r.stdout, r.stderr);
        normalize(&r.stdout, &self.known)
    }
}

/// Two candidates in `bug:1`: the first promoted with full metadata, the
/// second deleted, with a malformed cost and no base.
fn fixture(name: &str) -> (Fixture, Vec<String>) {
    let world = World::new(name);
    let a = world.clone("a");
    let base = a.rev("HEAD");
    let mut snaps = Vec::new();
    let mut known = vec![(base[..8].to_owned(), "<BASE>")];
    let run = |a: &Repo, known: &[(String, &str)], args: &[&str]| {
        let r = a.run(args);
        assert!(r.ok, "ledger {args:?}:\n{}{}", r.stdout, r.stderr);
        format!(
            "{}{}",
            normalize(&r.stdout, known),
            normalize(&r.stderr, known)
        )
    };
    snaps.push(run(&a, &known, &["init", "--machine", "alpha"]));

    let c1 = a.commit_file("one", "1\n");
    known.push((c1[..8].to_owned(), "<C1>"));
    let base_meta = format!("base={base}");
    snaps.push(run(
        &a,
        &known,
        &[
            "record",
            "HEAD",
            "--group",
            "bug:1",
            "--meta",
            "harness=claude-code@2.3/atelier-min-v1",
            "--meta",
            "model=opus",
            "--meta",
            &base_meta,
            "--meta",
            "tokens_in=100",
            "--meta",
            "tokens_out=10",
            "--meta",
            "cost_usd=0.5",
            "--meta",
            "duration_s=60",
        ],
    ));
    snaps.push(run(
        &a,
        &known,
        &["attest", "HEAD", "--check", "test", "--outcome", "pass"],
    ));

    let c2 = a.commit_file("two", "2\n");
    known.push((c2[..8].to_owned(), "<C2>"));
    snaps.push(run(
        &a,
        &known,
        &[
            "record",
            "HEAD",
            "--group",
            "bug:1",
            "--meta",
            "harness=claude-code@2.3/atelier-min-v1",
            "--meta",
            "tokens_in=300",
            "--meta",
            "tokens_out=30",
            "--meta",
            "cost_usd=oops",
        ],
    ));
    snaps.push(run(
        &a,
        &known,
        &["attest", "HEAD", "--check", "test", "--outcome", "fail"],
    ));
    snaps.push(run(&a, &known, &["promote", &c1]));
    snaps.push(run(
        &a,
        &known,
        &["delete", "HEAD", "--reason", "superseded"],
    ));
    (
        Fixture {
            _world: world,
            a,
            known,
        },
        snaps,
    )
}

#[test]
fn compact_output_of_every_command() {
    let (mut f, writes) = fixture("compact");
    insta::assert_snapshot!("writes", writes.concat());
    insta::assert_snapshot!("log", f.compact(&["log"]));
    insta::assert_snapshot!("show", f.compact(&["show", "HEAD~1"]));
    insta::assert_snapshot!("why", f.compact(&["why", "HEAD~1"]));
    insta::assert_snapshot!("status", f.compact(&["status"]));
    insta::assert_snapshot!("gc_dry_run", f.compact(&["gc", "--dry-run"]));

    let sync = f.a.run(&["sync", "--offline"]);
    assert!(sync.ok, "{}", sync.stderr);
    let ledger = f.a.ok(&["status"])["ledger"].as_str().unwrap().to_owned();
    f.known.push((ledger[..8].to_owned(), "<LEDGER>"));
    insta::assert_snapshot!("sync", normalize(&sync.stdout, &f.known));
    insta::assert_snapshot!("status_after_sync", f.compact(&["status"]));
    insta::assert_snapshot!("gc", f.compact(&["gc"]));
}

#[test]
fn stats_in_every_format() {
    let (f, _) = fixture("stats");
    let args = [
        "stats",
        "--by",
        "harness",
        "--by",
        "model",
        "--median",
        "tokens_in+tokens_out",
        "--sum",
        "cost_usd",
    ];
    insta::assert_snapshot!("stats_compact", f.compact(&args));
    let human = f.a.run(&[&["--format", "human"][..], &args].concat());
    insta::assert_snapshot!("stats_human", human.stdout);

    let doc = f.a.ok(&args);
    let buckets = doc["buckets"].as_array().unwrap();
    assert_eq!(buckets.len(), 2, "{doc:#}");
    // model=opus: the promoted one, with cost; model missing: the deleted one.
    // Aggregates come sum, mean, median, p90: values[0] is sum(cost_usd).
    let (missing, opus) = (&buckets[0], &buckets[1]);
    assert!(missing["key"]["model"].is_null());
    assert_eq!(opus["key"]["model"], "opus");
    assert_eq!(opus["promoted"], 1);
    assert_eq!(missing["deleted"], 1);
    assert_eq!(missing["values"][0]["invalid"], 1);
    assert!(missing["values"][0]["value"].is_null());

    let none = f.a.run(&["stats", "--group", "bug:9", "--by", "harness"]);
    assert!(none.ok && none.stdout.is_empty());
    let bad = f.a.run(&["stats", "--since", "yesterday"]);
    assert!(!bad.ok);
    assert!(
        bad.stderr.starts_with("error\tinvalid-stats\t"),
        "{}",
        bad.stderr
    );
}

#[test]
fn record_warns_about_well_known_keys_but_records() {
    let w = World::new("wellknown");
    let a = w.clone("a");
    a.init("alpha");
    let doc = a.ok(&[
        "record",
        "HEAD",
        "--meta",
        "turns=many",
        "--meta",
        "prompt=inline",
    ]);
    let classes: Vec<&str> = doc["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["class"].as_str().unwrap())
        .collect();
    assert_eq!(classes, ["malformed", "not-a-blob", "missing-base"]);
    assert_eq!(doc["event"]["op"], "record");
    let r = a.run(&["--format", "human", "record", "HEAD", "--meta", "turns=3"]);
    assert!(r.ok);
    assert!(
        r.stderr.contains("ledger: warning: no --meta base="),
        "{}",
        r.stderr
    );
}
