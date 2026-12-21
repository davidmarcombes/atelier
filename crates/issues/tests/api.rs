//! `issues::api` against real git-bug (skipped when git-bug is missing).

#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::process::Command;

use issues::api::{Issues, NewIssue};
use issues::graph::RefStatus;
use issues::model::{Kind, Prio};

fn program() -> String {
    std::env::var("ISSUES_GIT_BUG")
        .ok()
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| "git-bug".to_owned())
}

/// A fresh SHA-1 repo, or `None` (with a message) when git-bug can't run.
fn repo(name: &str, identity: bool) -> Option<PathBuf> {
    if !Command::new(program())
        .arg("version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        eprintln!("SKIPPED {name}: git-bug not found (set ISSUES_GIT_BUG or add git-bug to PATH)");
        return None;
    }
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("issues-api")
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let run = |cmd: &str, args: &[&str]| {
        let out = Command::new(cmd)
            .args(args)
            .current_dir(&dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(out.status.success(), "{cmd} {args:?}");
    };
    run("git", &["init", "-q", "--object-format=sha1"]);
    if identity {
        run(
            &program(),
            &[
                "user",
                "new",
                "--non-interactive",
                "-n",
                "Api Test",
                "-e",
                "api@example.invalid",
            ],
        );
    }
    Some(dir)
}

fn new_issue(title: &str, kind: Kind, blocked_by: Vec<String>) -> NewIssue {
    NewIssue {
        title: title.to_owned(),
        body: format!("body of {title}"),
        kind,
        prio: Prio::new(1).unwrap(),
        blocked_by,
        parent: None,
        found_in: None,
    }
}

#[test]
fn check_reports_missing_identity_then_ready() {
    let Some(dir) = repo("check", false) else {
        return;
    };
    let issues = Issues::open(&dir);
    let err = issues.check().unwrap_err();
    assert_eq!(err.kind(), "no-identity");
    assert!(err.to_string().contains("git bug user new"));

    let Some(dir) = repo("check-ok", true) else {
        return;
    };
    let report = Issues::open(&dir).check().unwrap();
    assert_eq!(report.identity.name, "Api Test");
    assert_eq!(report.version, "0.12.0");
}

#[test]
fn create_detail_and_watch_paths() {
    let Some(dir) = repo("create", true) else {
        return;
    };
    let issues = Issues::open(&dir);
    let a = issues
        .create(&new_issue("first", Kind::Bug, vec![]))
        .unwrap();
    let b = issues
        .create(&new_issue("second", Kind::Feat, vec![a.short().to_owned()]))
        .unwrap();
    assert_eq!(b.blocked_by, vec![a.id.clone()]);

    let bad = new_issue("two\nlines", Kind::Bug, vec![]);
    assert_eq!(issues.create(&bad).unwrap_err().kind(), "invalid");
    let dangling = new_issue("x", Kind::Bug, vec!["ffffff".to_owned()]);
    assert_eq!(issues.create(&dangling).unwrap_err().kind(), "not-found");

    let graph = issues.load().unwrap();
    assert_eq!(graph.issues().len(), 2);
    let d = issues.detail(&graph, &b.id[..8]).unwrap();
    assert_eq!(d.body, "body of second");
    assert_eq!(d.relations.blocked_by[0].status, RefStatus::Open);
    let da = issues.detail(&graph, &a.id).unwrap();
    assert_eq!(da.relations.blocks[0].id, b.id);

    let paths = issues.watch_paths().unwrap();
    assert!(
        paths
            .iter()
            .any(|p| p.ends_with("refs/bugs") || p.ends_with("refs\\bugs"))
    );
    assert!(paths[0].is_absolute());
    // Reading must not touch a watched path, or a viewer that reloads on
    // change loops (git-bug rewrites its cache, `git-bug/`, on every read).
    assert!(!paths.iter().any(|p| p.ends_with("git-bug")));
}
