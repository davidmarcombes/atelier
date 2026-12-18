//! `atelier sync`: fetch and push code, issues and the ledger, in a fixed
//! order, stopping at the first failure (docs/atelier-spec.md, "sync";
//! ADR 0032).
//!
//! 1. `jj git fetch --remote <r>`
//! 2. `git-bug pull <r>` (skipped when the remote has no refs at all)
//! 3. `ledger sync --remote <r>` (fetches, merges and pushes the ledger refs)
//! 4. `git-bug push <r>` (skipped with `--no-push`)
//! 5. `jj git push --remote <r>` (skipped with `--no-push`)
//!
//! The ledger goes before the code push: if it fails, no code is pushed
//! without its record.

use std::path::Path;

use serde::Serialize;

use crate::exec::{self, Runner};
use crate::plan::Status;
use crate::{Error, Result};

#[derive(Debug, Clone, Serialize)]
pub struct SyncStep {
    pub name: &'static str,
    pub command: String,
    pub status: Status,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub remote: String,
    pub steps: Vec<SyncStep>,
    pub warnings: Vec<String>,
}

/// jj template listing every bookmark: name, remote (empty for local),
/// tracked, one per line.
const BOOKMARKS: &str = r#"name ++ "\t" ++ remote ++ "\t" ++ tracked ++ "\n""#;

/// Local bookmarks that jj won't push to `remote` because they aren't
/// tracked there (jj prints a warning and exits 0; docs/atelier-spike.md §5).
pub fn untracked(listing: &str, remote: &str) -> Vec<String> {
    let rows: Vec<Vec<&str>> = listing.lines().map(|l| l.split('\t').collect()).collect();
    let mut out: Vec<String> = rows
        .iter()
        .filter(|r| r.len() >= 3 && r[1].is_empty())
        .map(|r| r[0])
        .filter(|name| {
            !rows
                .iter()
                .any(|r| r.len() >= 3 && r[0] == *name && r[1] == remote && r[2] == "true")
        })
        .map(str::to_owned)
        .collect();
    out.sort();
    out.dedup();
    out
}

fn steps(remote: &str, no_push: bool) -> Vec<SyncStep> {
    let s = |name, argv: &[&str], skip: bool| SyncStep {
        name,
        command: exec::display(&exec::argv(argv)),
        status: if skip { Status::Skipped } else { Status::Todo },
        detail: if skip {
            "--no-push".to_owned()
        } else {
            String::new()
        },
    };
    vec![
        s(
            "fetch code",
            &["jj", "git", "fetch", "--remote", remote],
            false,
        ),
        s("pull issues", &["git-bug", "pull", remote], false),
        s(
            "sync ledger",
            &["ledger", "sync", "--remote", remote],
            false,
        ),
        s("push issues", &["git-bug", "push", remote], no_push),
        s(
            "push code",
            &["jj", "git", "push", "--remote", remote],
            no_push,
        ),
    ]
}

/// Plan only (`--dry-run`).
pub fn plan(remote: &str, no_push: bool) -> Report {
    Report {
        remote: remote.to_owned(),
        steps: steps(remote, no_push),
        warnings: Vec::new(),
    }
}

/// Run the sync from the repository at `root`. The report says what was
/// and wasn't done, also on failure.
pub fn run(
    root: &Path,
    remote: &str,
    no_push: bool,
    runner: &mut Runner,
) -> (Report, Option<Error>) {
    let mut report = plan(remote, no_push);
    let exists = runner
        .probe(root, &exec::argv(&["git", "remote", "get-url", remote]))
        .is_ok_and(|o| o.success());
    if !exists {
        return (
            report,
            Some(Error::Environment(format!(
                "no remote `{remote}`; add it with `jj git remote add {remote} <url-or-path>`"
            ))),
        );
    }
    for i in 0..report.steps.len() {
        if report.steps[i].status != Status::Todo {
            continue;
        }
        let result = match i {
            0 => runner
                .run(
                    root,
                    &exec::argv(&["jj", "git", "fetch", "--remote", remote]),
                )
                .map(|_| None),
            1 => {
                let empty = runner
                    .probe(root, &exec::argv(&["git", "ls-remote", remote]))
                    .is_ok_and(|o| o.success() && o.stdout.trim().is_empty());
                if empty {
                    report.steps[i].status = Status::Skipped;
                    report.steps[i].detail = "the remote is empty: nothing to pull".into();
                    continue;
                }
                runner
                    .run(root, &exec::argv(&["git-bug", "pull", remote]))
                    .map(|_| None)
            }
            2 => ledger_sync(root, remote, runner).map(Some),
            3 => runner
                .run(root, &exec::argv(&["git-bug", "push", remote]))
                .map(|_| None),
            _ => push_code(root, remote, runner, &mut report.warnings),
        };
        match result {
            Ok(detail) => {
                report.steps[i].status = if detail
                    .as_deref()
                    .is_some_and(|d| d.starts_with("not pushed"))
                {
                    Status::Warning
                } else {
                    Status::Applied
                };
                report.steps[i].detail = detail.unwrap_or_default();
            }
            Err(e) => {
                report.steps[i].status = Status::Failed;
                report.steps[i].detail = e.to_string();
                for later in &mut report.steps[i + 1..] {
                    if later.status == Status::Todo {
                        later.detail = "not run: an earlier step failed".into();
                    }
                }
                return (report, Some(e));
            }
        }
    }
    (report, None)
}

fn ledger_sync(root: &Path, remote: &str, runner: &mut Runner) -> Result<String> {
    let shown = exec::argv(&["ledger", "sync", "--remote", remote]);
    let fail = |message: String| Error::ToolFailed {
        command: exec::display(&shown),
        message,
    };
    let result = ledger::store::Store::discover_from(root)
        .map_err(|e| fail(e.to_string()))
        .and_then(|store| {
            let args = ledger::cli::SyncArgs {
                remote: remote.to_owned(),
                offline: false,
            };
            ledger::commands::sync(&store, &args).map_err(|e| fail(e.to_string()))
        });
    runner.record_library(&shown, result.is_ok());
    result.map(|out| out.human.lines().next().unwrap_or_default().to_owned())
}

fn push_code(
    root: &Path,
    remote: &str,
    runner: &mut Runner,
    warnings: &mut Vec<String>,
) -> Result<Option<String>> {
    let listing = runner
        .probe(
            root,
            &exec::argv(&["jj", "bookmark", "list", "--all-remotes", "-T", BOOKMARKS]),
        )
        .map_or_else(|_| String::new(), |o| o.stdout);
    let skipped = untracked(&listing, remote);
    runner.run(
        root,
        &exec::argv(&["jj", "git", "push", "--remote", remote]),
    )?;
    if skipped.is_empty() {
        return Ok(None);
    }
    let fixes: Vec<String> = skipped
        .iter()
        .map(|b| format!("jj bookmark track {b} --remote {remote}"))
        .collect();
    let msg = format!(
        "not pushed (not tracked on {remote}): {}. To push them: {}, then `atelier sync` again",
        skipped.join(", "),
        fixes.join("; ")
    );
    warnings.push(msg.clone());
    Ok(Some(msg))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_bookmarks_not_tracked_on_the_remote() {
        // As printed by jj 0.48 (docs/atelier-spike.md §5).
        let listing =
            "feat\t\tfalse\nfeat\tgit\ttrue\nmain\t\tfalse\nmain\tgit\ttrue\nmain\torigin\ttrue\n";
        assert_eq!(untracked(listing, "origin"), ["feat"]);
        assert_eq!(untracked(listing, "nas"), ["feat", "main"]);
        assert!(untracked("", "origin").is_empty());
    }

    #[test]
    fn no_push_skips_the_pushes_only() {
        let r = plan("origin", true);
        let statuses: Vec<Status> = r.steps.iter().map(|s| s.status).collect();
        assert_eq!(
            statuses,
            [
                Status::Todo,
                Status::Todo,
                Status::Todo,
                Status::Skipped,
                Status::Skipped
            ]
        );
        assert_eq!(r.steps[2].command, "ledger sync --remote origin");
    }
}
