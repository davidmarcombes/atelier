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
