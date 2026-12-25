//! Each source renders "not set up" / "not available" (HTTP 200, never a
//! 500) when its tool isn't initialised, and viewing creates nothing.

#![allow(clippy::unwrap_used)]

mod common;

use axum::http::StatusCode;
use common::{Repo, get, git_bug_program, have_git_bug};

#[tokio::test]
async fn uninitialised_ledger_shows_the_init_command() {
    let repo = Repo::new("nsu-ledger", "sha1");
    let (app, _) = repo.app(None);
    for uri in [
        "/ledger",
        "/ledger/status",
        "/ledger/group/x",
        "/ledger/why",
    ] {
        let r = get(&app, uri).await;
        assert_eq!(r.status, StatusCode::OK, "{uri}");
        assert!(r.body.contains("not set up"), "{uri}: {}", r.body);
        assert!(r.body.contains("ledger init --machine"), "{uri}");
    }
    let home = get(&app, "/").await;
    assert!(home.body.contains("ledger init --machine"));
    assert!(
        !repo.dir.join(".git").join("ledger").exists(),
        "viewing must not create .git/ledger"
    );
}

#[tokio::test]
async fn missing_git_bug_shows_how_to_install_it() {
    let (app, _) = Repo::new("nsu-gitbug", "sha1").app(None);
    for uri in ["/issues", "/issues/ready", "/issues/new", "/issues/abc"] {
        let r = get(&app, uri).await;
        assert_eq!(r.status, StatusCode::OK, "{uri}");
        assert!(r.body.contains("not set up"), "{uri}");
        assert!(r.body.contains("install git-bug 0.12.0"), "{uri}");
    }
}

/// Outside any repository (a directory in the system temp dir), the jobs
/// source says how to make one.
#[tokio::test]
async fn jobs_outside_a_repository_show_how_to_make_one() {
    let dir = std::env::temp_dir().join(format!("atelier-view-norepo-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    if viewer::source::repo_root(&dir).is_some() {
        eprintln!(
            "SKIPPED jobs_outside_a_repository_show_how_to_make_one: temp dir is in a repository"
        );
        return;
    }
    let config = viewer::Config {
        repo: dir.clone(),
        port: common::PORT,
        git_bug: Some(common::NO_GIT_BUG.into()),
        live: viewer::LiveMode::Off,
    };
    let (app, _) = viewer::app(
        &config,
        viewer::security::Security::fixed(common::PORT, common::TOKEN, common::CSRF),
    );
    for uri in ["/jobs", "/jobs/job/20261218-154123-3b24"] {
        let r = get(&app, uri).await;
        assert_eq!(r.status, StatusCode::OK, "{uri}");
        assert!(r.body.contains("not set up"), "{uri}: {}", r.body);
        assert!(r.body.contains("git init"), "{uri}");
    }
    let home = get(&app, "/").await;
    assert!(home.body.contains("tile-jobs"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn missing_identity_and_sha256_repos_with_real_git_bug() {
    if !have_git_bug() {
        eprintln!("SKIPPED missing_identity_and_sha256_repos_with_real_git_bug: git-bug not found");
        return;
    }
    let program = git_bug_program();
    let (app, _) = Repo::new("nsu-identity", "sha1").app(Some(&program));
    let r = get(&app, "/issues").await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(
        r.body.contains("git bug user new --non-interactive"),
        "{}",
        r.body
    );

    let (app, _) = Repo::new("nsu-sha256", "sha256").app(Some(&program));
    let r = get(&app, "/issues").await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains("not available"));
    assert!(r.body.contains("SHA-256"));
}

#[tokio::test]
async fn unknown_urls_are_404() {
    let (app, _) = Repo::new("nsu-404", "sha1").app(None);
    assert_eq!(get(&app, "/nope").await.status, StatusCode::NOT_FOUND);
}
