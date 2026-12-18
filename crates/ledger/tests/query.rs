//! `ledger::query` against real repositories populated through the CLI.

#![allow(clippy::unwrap_used)]

mod common;

use common::World;
use ledger::event::Oid;
use ledger::query::{self, FileStatus, LineKind, Setup, Snapshot};
use ledger::store::Store;

#[test]
fn uninitialized_repo_reports_setup_and_creates_nothing() {
    let w = World::new("query-uninit");
    let a = w.clone("a");
    let store = Store::discover_from(&a.dir.join(".git")).unwrap();
    assert_eq!(query::setup(&store).unwrap(), Setup::NotInitialized);
    assert!(Snapshot::load(&store).is_err());
    assert!(
        !a.ledger_dir().exists(),
        "query must not create .git/ledger"
    );
    assert!(
        query::watch_paths(&store)
            .iter()
            .any(|p| p.ends_with("packed-refs"))
    );
}

#[test]
fn snapshot_groups_reports_blobs_and_diffs() {
    let w = World::new("query-full");
    let a = w.clone("a");
    a.ok(&["init", "--machine", "m1"]);
    let base_tree = a.tree("main");
    a.git(&["checkout", "--quiet", "-b", "work"]);

    a.commit_file("src.txt", "one\ntwo\nthree\n");
    let c1 = a.rev("HEAD");
    std::fs::write(a.dir.join("prompt.md"), "do the thing\n").unwrap();
    a.ok(&[
        "record",
        &c1,
        "--group",
        "bug:abc1234",
        "--meta",
        "model=m",
        "--meta",
        "prompt=@prompt.md",
    ]);
    std::fs::write(a.dir.join("test.log"), "all green\n").unwrap();
    a.ok(&[
        "attest",
        &c1,
        "--check",
        "test",
        "--outcome",
        "pass",
        "--meta",
        "log=@test.log",
    ]);
    a.ok(&["promote", &c1, "--commit", &c1]);

    let subdir = a.dir.join("nested");
    std::fs::create_dir_all(&subdir).unwrap();
    let store = Store::discover_from(&subdir).unwrap();
    assert!(matches!(query::setup(&store).unwrap(), Setup::Ready { .. }));
    let snap = Snapshot::load(&store).unwrap();

    let groups = snap.groups();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].name, "bug:abc1234");
    assert_eq!((groups[0].candidates, groups[0].promoted), (1, 1));

    let tree: Oid = a.tree(&c1).parse().unwrap();
    let reports = snap.group(&store, "bug:abc1234").unwrap();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].candidate.tree, tree);
    assert_eq!(reports[0].events.len(), 3);
    assert!(
        snap.report(&store, &"f".repeat(40).parse().unwrap())
            .is_err()
    );

    // Blobs: referenced ones are readable, others are not.
    let blob_ids: Vec<Oid> = snap
        .events
        .iter()
        .flat_map(|e| e.blobs().cloned())
        .collect();
    assert_eq!(blob_ids.len(), 2);
    let texts: Vec<String> = blob_ids
        .iter()
        .map(|id| {
            String::from_utf8(query::referenced_blob(&store, &snap, id).unwrap().unwrap()).unwrap()
        })
        .collect();
    assert!(texts.contains(&"all green\n".to_owned()));
    assert_eq!(query::referenced_blob(&store, &snap, &tree).unwrap(), None);

    // Base is main; diff from the base tree to the candidate tree.
    let base = query::main_base(&store).unwrap().unwrap();
    assert_eq!(base.name, "main");
    assert_eq!(base.tree.as_str(), base_tree);
    let files = query::diff_trees(&store, &base.tree, &tree, 3).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, "src.txt");
    assert_eq!(files[0].status, FileStatus::Added);
    let added: Vec<&str> = files[0].hunks[0]
        .lines
        .iter()
        .filter(|l| l.kind == LineKind::Add)
        .map(|l| l.text.as_str())
        .collect();
    assert_eq!(added, ["one", "two", "three"]);

    // Typed why/status match the CLI's view.
    let why = ledger::commands::why_report(&store, &c1).unwrap();
    assert_eq!(why.via, Some("promote"));
    let status = ledger::commands::status_report(&store, None).unwrap();
    assert_eq!(status.pending, 4);
    assert!(status.conflicts.is_empty());
}
