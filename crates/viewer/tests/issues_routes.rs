//! Issues pages and the one write action, against real git-bug. Skipped
//! (with a message) when git-bug is not available.

#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{StatusCode, header};
use common::{CSRF, Repo, get, git_bug_program, have_git_bug, post_form};

fn repo(name: &str) -> Option<Repo> {
    if !have_git_bug() {
        eprintln!("SKIPPED {name}: git-bug not found (set ISSUES_GIT_BUG or add git-bug to PATH)");
        return None;
    }
    let r = Repo::new(name, "sha1");
    r.git_bug(&[
        "user",
        "new",
        "--non-interactive",
        "-n",
        "Viewer Test",
        "-e",
        "v@example.invalid",
    ]);
    Some(r)
}

/// Create through the form; returns the short id from the redirect.
async fn create(app: &axum::Router, body: &str) -> String {
    let r = post_form(app, "/issues/new", body).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let loc = r.header(header::LOCATION);
    loc.strip_prefix("/issues/").unwrap().to_owned()
}

#[tokio::test]
async fn create_list_show_and_relations() {
    let Some(repo) = repo("issues-flow") else {
        return;
    };
    let program = git_bug_program();
    let (app, _) = repo.app(Some(&program));

    let form = get(&app, "/issues/new").await;
    assert_eq!(form.status, StatusCode::OK);
    assert!(
        form.body
            .contains(&format!(r#"name="csrf" value="{CSRF}""#))
    );

    let first = create(
        &app,
        "title=Parser+drops+field&body=Line+1%0D%0ALine+2&type=bug&prio=1",
    )
    .await;
    let second = create(
        &app,
        &format!("title=CSV+export&type=feat&prio=0&blocked_by={first}"),
    )
    .await;
    assert_eq!(first.len(), 7);

    let list = get(&app, "/issues").await;
    assert!(list.body.contains("Parser drops field") && list.body.contains("CSV export"));
    let filtered = get(&app, "/issues?q=csv").await;
    assert!(filtered.body.contains("CSV export") && !filtered.body.contains("Parser drops"));
    let by_type = get(&app, "/issues?type=bug").await;
    assert!(by_type.body.contains("Parser drops") && !by_type.body.contains("CSV export"));
    let closed = get(&app, "/issues?status=closed").await;
    assert!(closed.body.contains("No matching issues"));

    let ready = get(&app, "/issues/ready").await;
    assert!(ready.body.contains("Parser drops field"));
    assert!(
        !ready.body.contains("CSV export"),
        "blocked issues are not ready"
    );

    let shown = get(&app, &format!("/issues/{second}")).await;
    assert_eq!(shown.status, StatusCode::OK);
    assert!(shown.body.contains("blocked by"));
    assert!(shown.body.contains(&format!(r#"href="/issues/{first}""#)));
    assert!(
        shown
            .body
            .contains(&format!("/ledger/group/bug%3A{second}")),
        "link to the ledger group"
    );
    let body = get(&app, &format!("/issues/{first}")).await;
    assert!(
        body.body.contains("Line 1\nLine 2"),
        "CRLF from the browser is normalized"
    );
    assert!(body.body.contains("blocks"));

    let tree = get(&app, &format!("/issues/{first}/tree")).await;
    assert_eq!(tree.status, StatusCode::OK);
    assert!(tree.body.contains(&second));

    let lint_page = get(&app, "/issues/lint").await;
    assert!(lint_page.body.contains("2 issues, 0 errors"));

    let home = get(&app, "/").await;
    assert!(home.body.contains("<b>1</b>ready"), "{}", home.body);

    assert_eq!(
        get(&app, "/issues/fffffff").await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn form_validation_and_pickers() {
    let Some(repo) = repo("issues-form") else {
        return;
    };
    let program = git_bug_program();
    let (app, _) = repo.app(Some(&program));
    let a = create(&app, "title=Alpha+task&type=chore&prio=2").await;
    let b = create(&app, "title=Beta+epic&type=epic&prio=1").await;

    let bad_title = post_form(&app, "/issues/new", "title=two%0Alines&type=bug&prio=1").await;
    assert_eq!(bad_title.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(bad_title.body.contains("single line"));
    let two_parents = post_form(
        &app,
        "/issues/new",
        &format!("title=x&type=bug&prio=1&parent={a}&parent={b}"),
    )
    .await;
    assert_eq!(two_parents.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(two_parents.body.contains("Only one parent"));
    // Entered values survive the error.
    assert!(two_parents.body.contains("Alpha task") && two_parents.body.contains("Beta epic"));
    let unknown = post_form(
        &app,
        "/issues/new",
        "title=x&type=bug&prio=1&blocked_by=ffffff",
    )
    .await;
    assert_eq!(unknown.status, StatusCode::UNPROCESSABLE_ENTITY);
    let bad_prio = post_form(&app, "/issues/new", "title=x&type=bug&prio=7").await;
    assert_eq!(bad_prio.status, StatusCode::UNPROCESSABLE_ENTITY);

    let pick = get(&app, "/issues/pick?field=parent&q=beta").await;
    assert!(pick.body.contains("Beta epic") && !pick.body.contains("Alpha task"));
    assert!(
        pick.body.contains(r#"hx-swap="innerHTML""#),
        "single-valued pickers replace"
    );
    let pick = get(&app, "/issues/pick?field=blocked_by&q=a").await;
    assert!(pick.body.contains(r#"hx-swap="beforeend""#));
    assert_eq!(
        get(&app, "/issues/pick?field=evil&q=a").await.status,
        StatusCode::BAD_REQUEST
    );
    let chip = get(&app, &format!("/issues/pick/chip?field=parent&id={b}")).await;
    assert!(chip.body.contains(r#"type="hidden" name="parent""#));

    let child = create(
        &app,
        &format!("title=Child&type=feat&prio=1&parent={b}&found_in={a}"),
    )
    .await;
    let page = get(&app, &format!("/issues/{child}")).await;
    assert!(page.body.contains("parent") && page.body.contains("found in"));
    let prefill = get(&app, &format!("/issues/new?found_in={a}")).await;
    assert!(prefill.body.contains(r#"type="hidden" name="found_in""#));
}

/// The list shows open issues by default, and all of them when none is
/// open, so a finished project doesn't look empty.
#[tokio::test]
async fn list_defaults_to_all_when_nothing_is_open() {
    let Some(repo) = repo("issues-all-closed") else {
        return;
    };
    let program = git_bug_program();
    let (app, _) = repo.app(Some(&program));
    let a = create(&app, "title=First+thing&type=feat&prio=1").await;
    let b = create(&app, "title=Second+thing&type=bug&prio=2").await;
    repo.git_bug(&["bug", "status", "close", &a]);
    let (app, _) = repo.app(Some(&program));
    let r = get(&app, "/issues").await;
    assert!(r.body.contains("Second thing"));
    assert!(
        !r.body.contains("First thing"),
        "open only while one is open"
    );

    repo.git_bug(&["bug", "status", "close", &b]);
    let (app, _) = repo.app(Some(&program));
    let r = get(&app, "/issues").await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(
        r.body.contains("No open issues; showing all 2 closed."),
        "{}",
        r.body
    );
    assert!(r.body.contains("First thing") && r.body.contains("Second thing"));
    assert!(
        r.body
            .contains(r#"<option value="all" selected>all</option>"#),
        "{}",
        r.body
    );

    let r = get(&app, "/issues?status=open").await;
    assert!(r.body.contains("No matching issues."));
    assert!(
        r.body
            .contains(r#"href="/issues?status=closed">2 closed</a>"#),
        "{}",
        r.body
    );
}
