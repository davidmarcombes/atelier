//! Jobs pages against runtime files written through atelier's own types
//! (`docs/runtime-spec.md`), and the project name in the header.

#![allow(clippy::unwrap_used)]

mod common;

use atelier::jobs::spec::{
    self, GatesSummary, HarnessInfo, IssueInfo, Job, JobResult, JobSpec, Outcome, Stage,
    StageRecord, Status, WorkspaceInfo,
};
use atelier::jobs::store::Runtime;
use atelier::usage::Usage;
use axum::http::StatusCode;
use common::{Repo, get};
use time::OffsetDateTime;

fn runtime(repo: &Repo) -> Runtime {
    Runtime {
        root: repo.dir.clone(),
        dir: repo.dir.join(".git").join("atelier").join("runtime"),
    }
}

fn job(id: &str, issue: &str) -> Job {
    let now = OffsetDateTime::now_utc();
    Job {
        v: spec::V,
        id: id.to_owned(),
        spec: JobSpec {
            issue: issue.to_owned(),
            harness: "claude-code-default".into(),
            model: None,
            base: None,
            prompt_file: None,
            policy: None,
            keep_workspace: false,
            detach: true,
            revise: None,
            no_install: false,
        },
        issue: Some(IssueInfo {
            id: format!("{issue}000000"),
            short: issue.to_owned(),
            title: format!("Title of {issue}"),
        }),
        harness: HarnessInfo {
            name: "claude-code-default".into(),
            source: "builtin".into(),
            key: Some("claude-code@1/claude-code-default".into()),
            sandboxed: false,
        },
        model: "sonnet".into(),
        base: None,
        workspace: format!("../ws/{id}"),
        pid: Some(1),
        agent_pid: None,
        created: now,
        updated: now,
        status: Status::Running,
        stage: Stage::Agent,
        stages: vec![StageRecord {
            stage: Stage::Prepare,
            started: now,
            ended: Some(now),
            ok: Some(true),
            message: None,
        }],
        outcome: None,
        env: std::collections::BTreeMap::new(),
        private_paths: vec![],
    }
}

/// A finished job with a result and an `out.log`, and a job whose process
/// is gone (`lost` in `state.json`). Returns their ids.
fn jobs_fixture(repo: &Repo) -> (String, String) {
    let rt = runtime(repo);
    let mut done = rt.create(|id| job(id, "abc1234")).unwrap();
    done.status = Status::Finished;
    done.stage = Stage::Finish;
    done.outcome = Some(Outcome::GatesPassed);
    rt.save_job(&done).unwrap();
    rt.save_result(&JobResult {
        v: spec::V,
        job: done.id.clone(),
        outcome: Outcome::GatesPassed,
        stage: Stage::Review,
        reason: None,
        issue: Some("abc1234".into()),
        candidate: None,
        base: None,
        harness: Some("claude-code@1/claude-code-default".into()),
        model: "claude-sonnet-5-5".into(),
        usage: Usage {
            tokens_in: Some(1000),
            cost_usd: Some(0.42),
            ..Usage::default()
        },
        duration_s: Some(75.0),
        gates: Some(GatesSummary {
            passed: true,
            exit: Some(0),
            failed: vec![],
        }),
        review: None,
        workspace: WorkspaceInfo {
            path: format!("../ws/{}", done.id),
            kept: false,
        },
        summary: "gates passed on bf2f05b9".into(),
        final_message: None,
        permission_denials: None,
        reviewer: None,
        warnings: vec![],
        finished: OffsetDateTime::now_utc(),
    })
    .unwrap();
    std::fs::write(
        rt.file(&done.id, "out.log"),
        "== atelier: agent: claude -p\n\
         {\"type\":\"result\",\"result\":\"Fixed the parser.\\nAll tests pass.\"}\n\
         == atelier: gates: gates run\ngates: fmt: passed (0.1s)\n",
    )
    .unwrap();
    let lost = rt.create(|id| job(id, "def5678")).unwrap();
    // Builds state.json the way a writer does; nobody holds `lost`'s lock.
    rt.rebuild_state().unwrap();
    (done.id, lost.id)
}

#[tokio::test]
async fn jobs_page_lists_status_issue_cost_and_final_message() {
    let repo = Repo::new("jobs-list", "sha1");
    let (app, _) = repo.app(None);
    let r = get(&app, "/jobs").await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains("No jobs."), "{}", r.body);

    let (done, lost) = jobs_fixture(&repo);
    let (app, _) = repo.app(None);
    let r = get(&app, "/jobs").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    for want in [
        format!("/jobs/job/{done}"),
        format!("/jobs/job/{lost}"),
        r#"href="/issues/abc1234""#.to_owned(),
        "Title of abc1234".to_owned(),
        r#"class="chip pass">gates-passed"#.to_owned(),
        r#"class="chip fail">lost"#.to_owned(),
        "<td>$0.42</td>".to_owned(),
        "<td>1m15s</td>".to_owned(),
        "<td>Fixed the parser.</td>".to_owned(),
        r#"hx-trigger="sse:jobs""#.to_owned(),
    ] {
        assert!(r.body.contains(&want), "{want} in {}", r.body);
    }
    let home = get(&app, "/").await;
    assert!(home.body.contains("tile-jobs"));
    assert!(home.body.contains("<b>2</b>jobs"), "{}", home.body);
}

#[tokio::test]
async fn job_page_shows_result_final_message_and_log() {
    let repo = Repo::new("jobs-show", "sha1");
    let (done, lost) = jobs_fixture(&repo);
    let (app, _) = repo.app(None);
    let r = get(&app, &format!("/jobs/job/{done}")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    for want in [
        "Fixed the parser.\nAll tests pass.",
        "gates passed on bf2f05b9",
        "claude-sonnet-5-5",
        "gates: fmt: passed (0.1s)",
        "not sandboxed",
        "prepare",
    ] {
        assert!(r.body.contains(want), "{want} in {}", r.body);
    }
    let r = get(&app, &format!("/jobs/job/{lost}")).await;
    assert!(r.body.contains("No <code>out.log</code>"), "{}", r.body);

    for bad in [
        "/jobs/job/..%2F..%2Fstate.json",
        "/jobs/job/20991231-000000-0000",
    ] {
        assert_eq!(get(&app, bad).await.status, StatusCode::NOT_FOUND, "{bad}");
    }
    assert!(
        !runtime(&repo)
            .dir
            .join("jobs")
            .join(&lost)
            .join("cancel")
            .exists(),
        "viewing writes nothing"
    );
}

#[tokio::test]
async fn header_and_titles_show_the_project_name() {
    let repo = Repo::new("jobs-project-name", "sha1");
    let (app, _) = repo.app(None);
    let r = get(&app, "/jobs").await;
    assert!(
        r.body.contains(r#"title="atelier">jobs-project-name</a>"#),
        "{}",
        r.body
    );
    assert!(r.body.contains("<title>Jobs · jobs-project-name</title>"));
    // From a subdirectory too.
    std::fs::create_dir_all(repo.dir.join("sub")).unwrap();
    assert_eq!(
        viewer::source::project_name(&repo.dir.join("sub")),
        "jobs-project-name"
    );
}
