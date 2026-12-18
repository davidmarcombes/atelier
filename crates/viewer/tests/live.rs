//! Live updates: a change to the ledger's files produces a `ledger` event,
//! with file watching and with the polling fallback.

#![allow(clippy::unwrap_used)]

mod common;

use std::time::Duration;

use common::Repo;
use viewer::LiveMode;

async fn expect_ledger_event(name: &str, mode: LiveMode) {
    let repo = Repo::new(name, "sha1");
    repo.ledger(&["init", "--machine", "m1"]);
    let (_app, state) = repo.app(None);
    let mut rx = state.events.subscribe();
    viewer::live::start(state.shell.sources().to_vec(), state.events.clone(), mode);
    // Give the watcher time to arm before changing anything.
    tokio::time::sleep(Duration::from_millis(800)).await;

    let head = repo.git(&["rev-parse", "HEAD"]);
    repo.ledger(&["record", &head, "--group", "live"]);

    let got = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            match rx.recv().await {
                Ok("ledger") => return true,
                Ok(_) => {}
                Err(_) => return false,
            }
        }
    })
    .await;
    assert_eq!(got, Ok(true), "no ledger event ({mode:?})");
}

#[tokio::test(flavor = "multi_thread")]
async fn watching_reports_ledger_changes() {
    expect_ledger_event("live-watch", LiveMode::Watch).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn polling_reports_ledger_changes() {
    expect_ledger_event("live-poll", LiveMode::Poll(Duration::from_millis(200))).await;
}
