//! Ledger pages against a repository populated through the ledger library.

#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{StatusCode, header};
use common::{Repo, get};
use ledger::event::Oid;
use ledger::query::Snapshot;
use ledger::store::Store;

struct Fixture {
    repo: Repo,
    c1: String,
    tree1: String,
    tree2: String,
}

/// `main` with a README; candidate 1 (adds src.txt) in group `bug:abc1234`,
/// gated and promoted; candidate 2 in group `feat-x`, deleted.
fn fixture(name: &str) -> Fixture {
    let repo = Repo::new(name, "sha1");
    repo.ledger(&["init", "--machine", "m1"]);
    repo.git(&["checkout", "--quiet", "-b", "work"]);
    let c1 = repo.commit_file("src.txt", "one\ntwo\nthree\n");
    let tree1 = repo.tree(&c1);
    let prompt = repo.scratch("prompt.md", "fix the parser\n");
    let log = repo.scratch("test.log", "all green\n");
    repo.ledger(&[
        "record",
        &c1,
        "--group",
        "bug:abc1234",
        "--change-id",
        "kqxyz",
        "--meta",
        "model=test-model",
        "--meta",
        &format!("prompt=@{prompt}"),
    ]);
    repo.ledger(&[
        "attest",
        &c1,
        "--check",
        "test",
        "--outcome",
        "pass",
        "--meta",
        &format!("log=@{log}"),
    ]);
    repo.ledger(&["attest", &c1, "--check", "lint", "--outcome", "fail"]);
    repo.ledger(&["promote", &c1, "--commit", &c1]);

    let c2 = repo.commit_file("other.txt", "x\n");
    let tree2 = repo.tree(&c2);
    repo.ledger(&["record", &c2, "--group", "feat-x"]);
    repo.ledger(&["delete", &c2, "--reason", "worse than the other one"]);
    Fixture {
        repo,
        c1,
        tree1,
        tree2,
    }
}

#[tokio::test]
async fn groups_page_lists_and_filters() {
    let f = fixture("ledger-groups");
    let (app, _) = f.repo.app(None);
    let r = get(&app, "/ledger").await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains("/ledger/group/bug%3Aabc1234"));
    assert!(r.body.contains("feat-x"));
    assert!(
        r.body.contains("/issues/abc1234"),
        "bug: groups link to their issue"
    );
    // The main element refreshes on ledger events.
    assert!(r.body.contains(r#"hx-trigger="sse:ledger""#));

    let r = get(&app, "/ledger?q=feat").await;
    assert!(r.body.contains("feat-x"));
    assert!(!r.body.contains("bug:abc1234"));
}

#[tokio::test]
async fn group_page_shows_gates_decisions_and_issue_link() {
    let f = fixture("ledger-group");
    let (app, _) = f.repo.app(None);
    let r = get(&app, "/ledger/group/bug%3Aabc1234").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.body.contains(r#"class="chip pass">test pass"#));
    assert!(r.body.contains(r#"class="chip fail">lint fail"#));
    assert!(r.body.contains("promoted"));
    assert!(r.body.contains("kqxyz"));
    assert!(r.body.contains(r#"href="/issues/abc1234""#));
    assert!(r.body.contains(&f.tree1[..12]));

    let r = get(&app, "/ledger/group/feat-x").await;
    assert!(r.body.contains("worse than the other one"));
    assert!(r.body.contains(&f.tree2[..12]));

    assert_eq!(
        get(&app, "/ledger/group/nope").await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn candidate_page_shows_meta_logs_and_diff_against_main() {
    let f = fixture("ledger-cand");
    let (app, _) = f.repo.app(None);
    let r = get(&app, &format!("/ledger/cand/{}", f.tree1)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.body.contains("test-model"));
    assert!(
        r.body.contains("/ledger/blob/"),
        "blob meta values link to the blob"
    );
    assert!(r.body.contains("all green"), "attestation log shown inline");
    assert!(r.body.contains("src.txt"));
    assert!(
        r.body.contains(r#"<tr class="add"><td>+one</td></tr>"#),
        "{}",
        r.body
    );
    assert!(r.body.contains("current tip of main"));
    assert!(r.body.contains(&format!("/ledger/why?commit={}", f.c1)));

    assert_eq!(
        get(&app, "/ledger/cand/zzz").await.status,
        StatusCode::NOT_FOUND
    );
    let unknown = "f".repeat(40);
    assert_eq!(
        get(&app, &format!("/ledger/cand/{unknown}")).await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn blobs_are_served_only_when_referenced() {
    let f = fixture("ledger-blob");
    let store = Store::discover_from(&f.repo.dir).unwrap();
    let snap = Snapshot::load(&store).unwrap();
    let blobs: Vec<Oid> = snap
        .events
        .iter()
        .flat_map(|e| e.blobs().cloned())
        .collect();
    assert_eq!(blobs.len(), 2);
    let (app, _) = f.repo.app(None);
    let mut texts = Vec::new();
    for b in &blobs {
        let r = get(&app, &format!("/ledger/blob/{}", b.as_str())).await;
        assert_eq!(r.status, StatusCode::OK);
        assert!(r.header(header::CONTENT_TYPE).starts_with("text/plain"));
        texts.push(r.body);
    }
    assert!(texts.contains(&"all green\n".to_owned()));
    // A real object that no event references: refused.
    let r = get(&app, &format!("/ledger/blob/{}", f.tree1)).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn why_and_status_pages() {
    let f = fixture("ledger-why");
    let (app, _) = f.repo.app(None);
    let r = get(&app, &format!("/ledger/why?commit={}", f.c1)).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains("promoted as this commit"));
    assert!(r.body.contains("test-model"));
    let r = get(&app, "/ledger/why?commit=not-a-rev").await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains("does not resolve to a commit"));

    let r = get(&app, "/ledger/status").await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains("unsynced events"));
    assert!(r.body.contains("<dd>7</dd>"), "{}", r.body);
    assert!(r.body.contains("never"));
}

#[tokio::test]
async fn home_tile_counts() {
    let f = fixture("ledger-home");
    let (app, _) = f.repo.app(None);
    let r = get(&app, "/").await;
    assert!(r.body.contains("tile-ledger"));
    assert!(r.body.contains("<b>2</b>candidates today"), "{}", r.body);
    assert!(r.body.contains("<b>7</b>unsynced events"));
}

/// Three attempts in `bench:a` with well-known meta: two by `claude@1/x`
/// (one promoted with every value, one deleted with an invalid cost), one
/// by `codex@2/y` without any cost.
fn efficiency_fixture(name: &str) -> Repo {
    let repo = Repo::new(name, "sha1");
    repo.ledger(&["init", "--machine", "m1"]);
    let base = repo.git(&["rev-parse", "HEAD"]);
    let base = base.trim();
    let runs: [(&str, &str, &[&str], &str); 3] = [
        (
            "a.txt",
            "claude@1/x",
            &[
                "tokens_in=1000",
                "tokens_out=500",
                "tokens_cached=200",
                "turns=7",
                "cost_usd=0.84",
                "duration_s=372",
            ],
            "promote",
        ),
        (
            "b.txt",
            "claude@1/x",
            &["tokens_in=3000", "tokens_out=1000", "cost_usd=lots"],
            "delete",
        ),
        (
            "c.txt",
            "codex@2/y",
            &["tokens_in=2000", "tokens_out=0"],
            "keep",
        ),
    ];
    for (file, harness, meta, decision) in runs {
        let c = repo.commit_file(file, "x\n");
        let mut args = vec![
            "record".to_owned(),
            c.clone(),
            "--group".to_owned(),
            "bench:a".to_owned(),
        ];
        for m in [
            format!("base={base}"),
            format!("harness={harness}"),
            "model=m-1".to_owned(),
        ]
        .into_iter()
        .chain(meta.iter().map(|m| (*m).to_owned()))
        {
            args.push("--meta".to_owned());
            args.push(m);
        }
        repo.ledger(&args.iter().map(String::as_str).collect::<Vec<_>>());
        repo.ledger(&["attest", &c, "--check", "test", "--outcome", "pass"]);
        match decision {
            "promote" => repo.ledger(&["promote", &c, "--commit", &c]),
            "delete" => repo.ledger(&["delete", &c, "--reason", "worse"]),
            _ => {}
        }
    }
    repo
}

#[tokio::test]
async fn group_page_compares_attempts() {
    let repo = efficiency_fixture("ledger-compare");
    let (app, _) = repo.app(None);
    let r = get(&app, "/ledger/group/bench%3Aa").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.body.contains("<h2>Comparison</h2>"), "{}", r.body);
    for cell in [
        "<td>claude@1/x</td>",
        "<td>codex@2/y</td>",
        "<td>1.0k</td>",
        "<td>200</td>",
        "<td>7</td>",
        "<td>$0.84</td>",
        "<td>6m12s</td>",
    ] {
        assert!(r.body.contains(cell), "{cell} in {}", r.body);
    }
    assert!(
        r.body.contains(r#"class="chip warning">invalid"#),
        "cost_usd=lots is flagged"
    );
}

#[tokio::test]
async fn efficiency_page_buckets_and_counts_what_is_known() {
    let repo = efficiency_fixture("ledger-efficiency");
    let (app, _) = repo.app(None);
    let r = get(&app, "/ledger/efficiency").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // Default buckets: harness × model.
    assert!(
        r.body.contains("<td>claude@1/x</td><td>m-1</td><td>2</td>"),
        "{}",
        r.body
    );
    assert!(r.body.contains("<td>codex@2/y</td><td>m-1</td><td>1</td>"));
    // claude: median tokens of 1500 and 4000; cost known for 1 of 2 (one invalid).
    assert!(r.body.contains("2.8k"), "{}", r.body);
    assert!(r.body.contains("cost known for 1/2 (1 not a number)"));
    assert!(r.body.contains("2/2 (100%)"), "gates passed");
    assert!(r.body.contains("1/2 (50%)"), "promoted");
    // codex: no cost at all.
    assert!(r.body.contains("cost known for 0/1"));

    let r = get(&app, "/ledger/efficiency?by=%40group&prefix=nope").await;
    assert!(r.body.contains("No candidates match."));
    let r = get(&app, "/ledger/efficiency?by=%40group&from=&to=").await;
    assert!(r.body.contains("<td>bench:a</td><td>3</td>"), "{}", r.body);
    let r = get(&app, "/ledger/efficiency?from=yesterday").await;
    assert!(r.body.contains(r#"<pre class="error">"#));

    let r = get(&app, "/efficiency?by=model").await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert_eq!(r.header(header::LOCATION), "/ledger/efficiency?by=model");
}

#[tokio::test]
async fn home_tile_shows_median_promoted_cost() {
    let repo = efficiency_fixture("ledger-home-cost");
    let (app, _) = repo.app(None);
    let r = get(&app, "/").await;
    assert!(
        r.body.contains(
            "<b>$0.84</b>median cost per promoted candidate (30 days, cost known for 1/1)"
        ),
        "{}",
        r.body
    );
}

/// What `atelier land` leaves after a rebase: the attempt, and its rebased
/// copy (tagged `rebased_from`), both gated with a skipped required gate
/// and promoted as the same commit.
fn rebased_landing(name: &str) -> (Repo, String) {
    let repo = Repo::new(name, "sha1");
    std::fs::create_dir_all(repo.dir.join(".atelier")).unwrap();
    std::fs::write(
        repo.dir.join(".atelier/gates.toml"),
        "v = 1\n[gate.test]\nargv = [\"t\"]\n[gate.config]\nbuiltin = \"gates-config\"\n\
         [policy.default]\ngates = [\"test\", \"config\"]\n",
    )
    .unwrap();
    repo.ledger(&["init", "--machine", "m1"]);
    repo.git(&["checkout", "--quiet", "-b", "work"]);
    let c1 = repo.commit_file("a.txt", "a\n");
    let tree1 = repo.tree(&c1);
    let c2 = repo.commit_file("b.txt", "b\n");
    for (c, meta) in [
        (&c1, vec!["cost_usd=0.5".to_owned()]),
        (&c2, vec![format!("rebased_from={tree1}")]),
    ] {
        let mut args = vec!["record", c, "--group", "bug:abc1234"];
        for m in &meta {
            args.extend(["--meta", m]);
        }
        repo.ledger(&args);
        repo.ledger(&["attest", c, "--check", "test", "--outcome", "pass"]);
        repo.ledger(&["attest", c, "--check", "config", "--outcome", "skip"]);
    }
    repo.ledger(&["promote", &c1, "--commit", &c2]);
    repo.ledger(&["promote", &c2, "--commit", &c2]);
    (repo, tree1)
}

#[tokio::test]
async fn a_rebased_landing_is_one_candidate_and_a_skipped_gate_passes() {
    let (repo, tree1) = rebased_landing("ledger-rebased");
    let (app, _) = repo.app(None);
    let r = get(&app, "/ledger").await;
    assert!(
        r.body.contains("<td>1</td><td>1</td><td>0</td>"),
        "one candidate, promoted once: {}",
        r.body
    );

    let r = get(&app, "/ledger/efficiency?by=&from=&to=").await;
    assert!(
        r.body
            .contains(r#"<td title="gate results known for 1/1">1/1 (100%)</td>"#),
        "a skipped required gate doesn't block: {}",
        r.body
    );
    assert!(r.body.contains("passed or were skipped: test, config"));

    let r = get(&app, "/ledger/group/bug%3Aabc1234").await;
    assert!(r.body.contains("1/2 pass, 1 skip"), "{}", r.body);
    assert!(r.body.contains("rebase of"), "{}", r.body);
    assert!(r.body.contains(&format!("/ledger/cand/{tree1}")));
}
