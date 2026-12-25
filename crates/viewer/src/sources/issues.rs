//! The issues source. Reads and writes only through `issues::api` (all
//! validation applies); never runs or parses git-bug itself.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{OriginalUri, Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use issues::api::{Issues, NewIssue};
use issues::gitbug::GitBug;
use issues::graph::{Graph, IssueRef, Node};
use issues::lint;
use issues::model::{Issue, Kind, Prio};
use maud::{Html, html};

use super::render;
use crate::layout::{self, Page, chip};
use crate::links;
use crate::security::{CSRF_FIELD, parse_form};
use crate::source::{Cached, Health, HealthCache, RepoCtx, Shell, Source};

const ID: &str = "issues";
const LIVE: &[&str] = &[ID];
/// Relation pickers on the "new issue" form: (field, label, multiple).
const PICKERS: [(&str, &str, bool); 3] = [
    ("blocked_by", "Blocked by", true),
    ("parent", "Parent", false),
    ("found_in", "Found in", false),
];
/// Search results shown by a picker.
const PICK_LIMIT: usize = 10;

pub struct IssuesSource {
    dir: PathBuf,
    program: Option<OsString>,
    health: HealthCache,
    graph: Cached<Graph>,
}

type St = State<(Arc<IssuesSource>, Shell)>;

impl IssuesSource {
    pub fn new(repo: &RepoCtx) -> IssuesSource {
        IssuesSource {
            dir: repo.dir.clone(),
            program: repo.git_bug.clone(),
            health: HealthCache::default(),
            graph: Cached::default(),
        }
    }

    fn api(&self) -> Issues {
        Issues::from_git_bug(GitBug::with_program(&self.dir, self.program.clone()))
    }

    fn graph(&self) -> Result<Arc<Graph>, String> {
        self.graph
            .get_or_load(|| self.api().load())
            .map_err(|e| e.to_string())
    }

    fn load(&self, shell: &Shell) -> Result<Arc<Graph>, Response> {
        self.graph().map_err(|e| err500(shell, &e))
    }
}

fn err500(shell: &Shell, msg: &str) -> Response {
    layout::error_page(shell, StatusCode::INTERNAL_SERVER_ERROR, ID, msg)
}

fn err404(shell: &Shell, msg: &str) -> Response {
    layout::error_page(shell, StatusCode::NOT_FOUND, ID, msg)
}

fn page(shell: &Shell, title: &str, uri: &str, body: &Html) -> Response {
    layout::page(
        shell,
        &Page {
            active: ID,
            title,
            uri,
            live: LIVE,
        },
        body,
    )
    .into_response()
}

/// Map `issues`' error classes to health (see `docs/issues-spec.md` §6).
fn health_of(err: &issues::Error) -> Health {
    let why = err.to_string();
    match err.kind() {
        "not-installed" => Health::NotSetUp {
            why,
            fix: "install git-bug 0.12.0 on PATH (see docs/issues-spec.md), or set ISSUES_GIT_BUG"
                .to_owned(),
        },
        "untested-version" => Health::NotSetUp {
            why,
            fix: "install git-bug 0.12.0, or set ISSUES_ALLOW_UNTESTED_GIT_BUG=1".to_owned(),
        },
        "no-identity" => Health::NotSetUp {
            why: "No git-bug identity is set in this repository.".to_owned(),
            fix: "git bug user new --non-interactive -n \"Your Name\" -e \"you@example.com\""
                .to_owned(),
        },
        "not-a-repo" => Health::NotSetUp {
            why,
            fix: "jj git init --colocate   # or: git init".to_owned(),
        },
        "sha256-repo" => Health::Unavailable {
            why: "git-bug 0.12 cannot open SHA-256 repositories, so issues are not available \
                  here (ADR 0025)."
                .to_owned(),
        },
        _ => Health::Error { message: why },
    }
}

impl Source for IssuesSource {
    fn id(&self) -> &'static str {
        ID
    }

    fn title(&self) -> &'static str {
        "Issues"
    }

    fn health(&self) -> Health {
        self.health.get(|| match self.api().check() {
            Ok(_) => match self.graph() {
                Ok(_) => Health::Ok,
                Err(message) => Health::Error { message },
            },
            Err(e) => health_of(&e),
        })
    }

    fn tile(&self) -> Html {
        let g = match self.graph() {
            Ok(g) => g,
            Err(message) => return layout::health_box(&Health::Error { message }),
        };
        let open = g.issues().iter().filter(|i| i.is_open()).count();
        let doing = g.issues().iter().filter(|i| i.is_open() && i.doing).count();
        let review = g
            .issues()
            .iter()
            .filter(|i| i.is_open() && i.review)
            .count();
        let lint_errors = lint::findings(&g).iter().filter(|f| f.error).count();
        html! {
            div.stats {
                div.stat { b { (open) } "open" }
                div.stat { b { (g.ready(None).len()) } "ready" }
                div.stat { b { (doing) } "doing" }
                div.stat { b { (review) } "in review" }
                div.stat { b { (lint_errors) } "lint errors" }
            }
            p { a href="/issues/ready" { "ready queue" } " · " a href="/issues/new" { "new issue" } }
        }
    }

    fn routes(self: Arc<Self>, shell: Shell) -> Router {
        Router::new()
            .route("/", get(list_page))
            .route("/ready", get(ready_page))
            .route("/lint", get(lint_page))
            .route("/new", get(new_form).post(create))
            .route("/pick", get(pick))
            .route("/pick/chip", get(pick_chip))
            .route("/pick/none", get(|| async { "" }))
            .route("/{id}", get(issue_page))
            .route("/{id}/tree", get(tree_page))
            .with_state((self, shell))
    }

    fn watch_paths(&self) -> Vec<PathBuf> {
        self.api().watch_paths().unwrap_or_default()
    }

    fn invalidate(&self) {
        self.graph.clear();
        self.health.clear();
    }
}

// ------------------------------------------------------------------ fragments

fn status_chip(i: &Issue) -> Html {
    let s = i.status.as_str();
    chip(s, s)
}

fn ref_html(r: &IssueRef) -> Html {
    let s = r.status.as_str();
    html! {
        a.mono href=(links::issue_url(&r.short)) { (r.short) } " "
        (chip(s, s)) " "
        @if let Some(t) = &r.title { (t) } @else { span.muted { "(no such issue)" } }
    }
}

fn issue_rows(g: &Graph, list: &[&Issue]) -> Html {
    html! {
        table {
            tr { th { "Id" } th { "Status" } th { "Prio" } th { "Type" } th { "Title" } }
            @for i in list {
                tr {
                    td { a.mono href=(links::issue_url(i.short())) { (i.short()) } }
                    td { (status_chip(i))
                        @if i.doing { (chip("doing", "doing")) }
                        @if i.review { (chip("doing", "review")) }
                        @if i.is_open() && g.is_blocked(i) { (chip("blocked", "blocked")) } }
                    td { @if let Some(p) = i.prio() { "p" (p.get()) } @else { span.muted { "–" } } }
                    td { @if let Some(k) = i.kind() { (k.as_str()) } @else { span.muted { "–" } } }
                    td { (i.title) }
                }
            }
        }
    }
}

// ------------------------------------------------------------------ pages

#[derive(serde::Deserialize, Default)]
struct ListFilter {
    status: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    prio: Option<String>,
    state: Option<String>,
    q: Option<String>,
}

fn select(name: &str, current: &str, options: &[(&str, &str)]) -> Html {
    html! {
        select name=(name) id=(name) {
            @for (value, label) in options {
                option value=(value) selected[*value == current] { (label) }
            }
        }
    }
}

async fn list_page(
    State((src, shell)): St,
    OriginalUri(uri): OriginalUri,
    Query(f): Query<ListFilter>,
) -> Response {
    render(move || {
        let g = match src.load(&shell) {
            Ok(g) => g,
            Err(r) => return r,
        };
        // Default: open issues, or all of them when none is open (an empty
        // first screen reads as missing data).
        let any_open = g.issues().iter().any(Issue::is_open);
        let defaulted = f.status.is_none() && !any_open && !g.issues().is_empty();
        let status = f
            .status
            .unwrap_or_else(|| if defaulted { "all" } else { "open" }.to_owned());
        let closed = g.issues().iter().filter(|i| !i.is_open()).count();
        let kind = f.kind.unwrap_or_default();
        let prio = f.prio.unwrap_or_default();
        let state = f.state.unwrap_or_default();
        let q = f.q.unwrap_or_default();
        let ql = q.to_lowercase();
        let mut list: Vec<&Issue> = g
            .issues()
            .iter()
            .filter(|i| match status.as_str() {
                "open" => i.is_open(),
                "closed" => !i.is_open(),
                _ => true,
            })
            .filter(|i| kind.is_empty() || i.kind().map(Kind::as_str) == Some(kind.as_str()))
            .filter(|i| prio.is_empty() || i.prio().map(|p| p.get().to_string()) == Some(prio.clone()))
            .filter(|i| match state.as_str() {
                "doing" => i.doing,
                "review" => i.review,
                "idle" => !i.doing && !i.review,
                _ => true,
            })
            .filter(|i| ql.is_empty() || i.title.to_lowercase().contains(&ql) || i.id.starts_with(&ql))
            .collect();
        list.sort_by_key(|i| (i.prio().map_or(Prio::MAX + 1, Prio::get), i.created, i.id.clone()));
        let body = html! {
            h1 { "Issues" }
            p { a href="/issues/ready" { "Ready queue" } " · " a href="/issues/lint" { "Lint" } " · " a href="/issues/new" { "New issue" } }
            form.filters method="get" action="/issues" {
                div { label for="status" { "Status" } (select("status", &status, &[("open", "open"), ("closed", "closed"), ("all", "all")])) }
                div { label for="type" { "Type" } (select("type", &kind, &[("", "any"), ("bug", "bug"), ("feat", "feat"), ("chore", "chore"), ("epic", "epic")])) }
                div { label for="prio" { "Prio" } (select("prio", &prio, &[("", "any"), ("0", "p0"), ("1", "p1"), ("2", "p2"), ("3", "p3")])) }
                div { label for="state" { "State" } (select("state", &state, &[("", "any"), ("doing", "doing"), ("review", "in review"), ("idle", "neither")])) }
                div { label for="q" { "Text" } input #q type="search" name="q" value=(q); }
                input type="submit" value="Filter";
            }
            @if defaulted { p.muted { "No open issues; showing all " (closed) " closed." } }
            @if list.is_empty() {
                p.muted { "No matching issues."
                    @if status == "open" && closed > 0 { " " a href="/issues?status=closed" { (closed) " closed" } "." } }
            } @else { (issue_rows(&g, &list)) }
        };
        page(&shell, "Issues", &uri.to_string(), &body)
    })
    .await
}

async fn ready_page(State((src, shell)): St, OriginalUri(uri): OriginalUri) -> Response {
    render(move || {
        let g = match src.load(&shell) {
            Ok(g) => g,
            Err(r) => return r,
        };
        let ready = g.ready(None);
        let body = html! {
            h1 { "Ready" }
            p.muted { "Open, not in progress, not epics, every blocker closed; most urgent first. Same as " code { "issues ready" } "." }
            @if ready.is_empty() { p.muted { "Nothing ready." } } @else { (issue_rows(&g, &ready)) }
        };
        page(&shell, "Ready", &uri.to_string(), &body)
    })
    .await
}

async fn lint_page(State((src, shell)): St, OriginalUri(uri): OriginalUri) -> Response {
    render(move || {
        let g = match src.load(&shell) {
            Ok(g) => g,
            Err(r) => return r,
        };
        let findings = lint::findings(&g);
        let errors = findings.iter().filter(|f| f.error).count();
        let body = html! {
            h1 { "Lint" }
            p { (g.issues().len()) " issues, " (errors) " errors, " (findings.len() - errors) " warnings" }
            @if !findings.is_empty() {
                table {
                    tr { th { "Level" } th { "Issue" } th { "Code" } th { "Message" } }
                    @for f in &findings {
                        tr {
                            td { @if f.error { (chip("error", "error")) } @else { (chip("warning", "warning")) } }
                            td { @if let Some(id) = &f.id { a.mono href=(links::issue_url(issues::model::short(id))) { (issues::model::short(id)) } } }
                            td.mono { (f.code) }
                            td { (f.message) }
                        }
                    }
                }
            }
        };
        page(&shell, "Lint", &uri.to_string(), &body)
    })
    .await
}

fn relation_section(title: &str, refs: &[IssueRef]) -> Html {
    html! {
        @if !refs.is_empty() {
            dt { (title) }
            dd { @for r in refs { div { (ref_html(r)) } } }
        }
    }
}

async fn issue_page(
    State((src, shell)): St,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
) -> Response {
    render(move || {
        let g = match src.load(&shell) {
            Ok(g) => g,
            Err(r) => return r,
        };
        let d = match src.api().detail(&g, &id) {
            Ok(d) => d,
            Err(e) if matches!(e.kind(), "not-found" | "ambiguous") => return err404(&shell, &e.to_string()),
            Err(e) => return err500(&shell, &e.to_string()),
        };
        let i = &d.issue;
        let r = &d.relations;
        let group = links::issue_group(i.short());
        let body = html! {
            h1 { span.mono { (i.short()) } " " (i.title) }
            p {
                (status_chip(i))
                @if i.doing { (chip("doing", "doing")) }
                @if i.review { (chip("doing", "review")) }
                @if let Some(k) = i.kind() { (chip("", k.as_str())) }
                @if let Some(p) = i.prio() { (chip("", &format!("p{}", p.get()))) }
                span.muted { " opened by " (i.author) " · " (i.created_time) }
            }
            p {
                a href=(links::group_url(&group)) { "Ledger candidates (" (group) ")" } " · "
                a href={ (links::issue_url(i.short())) "/tree" } { "Tree" } " · "
                a href={ "/issues/new?found_in=" (i.short()) } { "Report an issue found here" }
            }
            dl.meta {
                dt { "labels" } dd { @for l in &i.labels { (chip("", &issues::model::display_label(l))) } }
                (relation_section("blocked by", &r.blocked_by))
                (relation_section("blocks", &r.blocks))
                (relation_section("parent", &r.parent))
                (relation_section("children", &r.children))
                (relation_section("found in", &r.found_in))
                (relation_section("discoveries", &r.discoveries))
            }
            @if d.body.is_empty() { p.muted { "No description." } } @else { pre.text { (d.body) } }
            @for c in &d.comments {
                h3 { (c.author) }
                pre.text { (c.message) }
            }
        };
        page(&shell, i.short(), &uri.to_string(), &body)
    })
    .await
}

fn tree_html(g: &Graph, n: &Node, target: &str) -> Html {
    let r = g.reference(&n.id);
    html! {
        li class=@if n.id == target { "target" } {
            span { (ref_html(&r)) @if n.repeat { span.muted { " (see above)" } } }
            @if !n.children.is_empty() {
                ul { @for c in &n.children { (tree_html(g, c, target)) } }
            }
        }
    }
}

async fn tree_page(
    State((src, shell)): St,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
) -> Response {
    render(move || {
        let g = match src.load(&shell) {
            Ok(g) => g,
            Err(r) => return r,
        };
        let issue = match g.resolve(&id) {
            Ok(i) => i,
            Err(e) => return err404(&shell, &e.to_string()),
        };
        let trees = [
            ("Hierarchy (parent → children)", g.hierarchy(&issue.id)),
            ("Waits on (blocked-by)", g.blocked_by_tree(&issue.id)),
            ("Waited on by (blocks)", g.blocks_tree(&issue.id)),
        ];
        let body = html! {
            h1 { "Tree of " a.mono href=(links::issue_url(issue.short())) { (issue.short()) } }
            @for (title, node) in &trees {
                h2 { (title) }
                ul.tree { (tree_html(&g, node, &issue.id)) }
            }
        };
        page(
            &shell,
            &format!("Tree {}", issue.short()),
            &uri.to_string(),
            &body,
        )
    })
    .await
}

// ------------------------------------------------------------------ new issue

/// What the form holds, for (re-)rendering.
#[derive(Default)]
struct FormValues {
    title: String,
    body: String,
    kind: String,
    prio: String,
    relations: Vec<(String, String)>,
}

fn chip_input(g: &Graph, field: &str, id: &str) -> Html {
    // Accept prefixes (typed or bookmarked ids); the hidden input gets the full id.
    let r = g
        .resolve(id)
        .map_or_else(|_| g.reference(id), |i| g.reference(&i.id));
    html! {
        span.chip {
            input type="hidden" name=(field) value=(r.id);
            span.mono { (r.short) } " " (r.title.as_deref().unwrap_or("(no such issue)"))
            button type="button" title="remove" hx-get="/issues/pick/none"
                hx-target="closest .chip" hx-swap="outerHTML" { "×" }
        }
    }
}

fn new_form_html(shell: &Shell, g: &Graph, v: &FormValues, error: Option<&str>) -> Html {
    let kind = if v.kind.is_empty() {
        "bug"
    } else {
        v.kind.as_str()
    };
    let prio = if v.prio.is_empty() {
        "2"
    } else {
        v.prio.as_str()
    };
    html! {
        h1 { "New issue" }
        @if let Some(e) = error { p.notice { (e) } }
        form.stack method="post" action="/issues/new" {
            input type="hidden" name=(CSRF_FIELD) value=(shell.csrf());
            div { label for="title" { "Title" } input #title type="text" name="title" required value=(v.title); }
            div { label for="body" { "Description" } textarea #body name="body" { (v.body) } }
            div.filters {
                div { label for="type" { "Type" } (select("type", kind, &[("bug", "bug"), ("feat", "feat"), ("chore", "chore"), ("epic", "epic")])) }
                div { label for="prio" { "Priority" } (select("prio", prio, &[("0", "p0 (most urgent)"), ("1", "p1"), ("2", "p2"), ("3", "p3")])) }
            }
            @for (field, label, multiple) in PICKERS {
                div.picker {
                    label { (label) @if !multiple { span.muted { " (one)" } } }
                    div.chips id={ "chips-" (field) } {
                        @for (f, id) in &v.relations { @if f == field { (chip_input(g, field, id)) } }
                    }
                    input type="search" name="q" placeholder="search by title or id" autocomplete="off"
                        hx-get={ "/issues/pick?field=" (field) } hx-trigger="input changed delay:200ms, search"
                        hx-target={ "#results-" (field) } hx-sync="this:replace";
                    ul.results id={ "results-" (field) } {}
                }
            }
            input type="submit" value="Create issue";
        }
    }
}

#[derive(serde::Deserialize, Default)]
struct NewQuery {
    found_in: Option<String>,
}

async fn new_form(
    State((src, shell)): St,
    OriginalUri(uri): OriginalUri,
    Query(q): Query<NewQuery>,
) -> Response {
    render(move || {
        let g = match src.load(&shell) {
            Ok(g) => g,
            Err(r) => return r,
        };
        let mut v = FormValues::default();
        if let Some(found) = q.found_in.as_deref().and_then(|f| g.resolve(f).ok()) {
            v.relations.push(("found_in".to_owned(), found.id.clone()));
        }
        let body = new_form_html(&shell, &g, &v, None);
        layout::page(
            &shell,
            &Page {
                active: ID,
                title: "New issue",
                uri: &uri.to_string(),
                live: &[],
            },
            &body,
        )
        .into_response()
    })
    .await
}

async fn create(State((src, shell)): St, body: Bytes) -> Response {
    render(move || {
        let mut v = FormValues::default();
        for (k, val) in parse_form(&body) {
            match k.as_str() {
                "title" => v.title = val,
                "body" => v.body = val.replace("\r\n", "\n"),
                "type" => v.kind = val,
                "prio" => v.prio = val,
                "blocked_by" | "parent" | "found_in" if !val.trim().is_empty() => {
                    v.relations.push((k, val.trim().to_owned()));
                }
                _ => {}
            }
        }
        let g = match src.load(&shell) {
            Ok(g) => g,
            Err(r) => return r,
        };
        let rerender = |msg: &str| {
            let body = new_form_html(&shell, &g, &v, Some(msg));
            let page = layout::page(
                &shell,
                &Page {
                    active: ID,
                    title: "New issue",
                    uri: "/issues/new",
                    live: &[],
                },
                &body,
            );
            (StatusCode::UNPROCESSABLE_ENTITY, page).into_response()
        };
        let Some(kind) = Kind::parse(&v.kind) else {
            return rerender("Choose a type.");
        };
        let Some(prio) = v.prio.parse::<u8>().ok().and_then(Prio::new) else {
            return rerender("Choose a priority from 0 to 3.");
        };
        let single = |field: &str| -> Result<Option<String>, String> {
            let vals: Vec<&String> = v
                .relations
                .iter()
                .filter(|(f, _)| f == field)
                .map(|(_, id)| id)
                .collect();
            match vals.as_slice() {
                [] => Ok(None),
                [one] => Ok(Some((*one).clone())),
                _ => Err(format!("Only one {} is allowed.", field.replace('_', " "))),
            }
        };
        let (parent, found_in) = match (single("parent"), single("found_in")) {
            (Ok(p), Ok(f)) => (p, f),
            (Err(e), _) | (_, Err(e)) => return rerender(&e),
        };
        let request = NewIssue {
            title: v.title.clone(),
            body: v.body.clone(),
            kind,
            prio,
            blocked_by: v
                .relations
                .iter()
                .filter(|(f, _)| f == "blocked_by")
                .map(|(_, id)| id.clone())
                .collect(),
            parent,
            found_in,
        };
        match src.api().create(&request) {
            Ok(issue) => {
                src.invalidate();
                (
                    StatusCode::SEE_OTHER,
                    [(header::LOCATION, links::issue_url(issue.short()))],
                )
                    .into_response()
            }
            Err(e) => rerender(&e.to_string()),
        }
    })
    .await
}

#[derive(serde::Deserialize, Default)]
struct PickQuery {
    field: Option<String>,
    q: Option<String>,
    id: Option<String>,
}

fn picker_field(f: Option<&str>) -> Option<(&'static str, bool)> {
    PICKERS
        .iter()
        .find(|(name, _, _)| Some(*name) == f)
        .map(|(name, _, multiple)| (*name, *multiple))
}

/// Search results for a picker (htmx fragment).
async fn pick(State((src, shell)): St, Query(p): Query<PickQuery>) -> Response {
    render(move || {
        let Some((field, multiple)) = picker_field(p.field.as_deref()) else {
            return (StatusCode::BAD_REQUEST, "unknown field\n").into_response();
        };
        let g = match src.load(&shell) {
            Ok(g) => g,
            Err(r) => return r,
        };
        let q = p.q.unwrap_or_default().trim().to_lowercase();
        if q.is_empty() {
            return Html::default().into_response();
        }
        let matches: Vec<&Issue> = g
            .issues()
            .iter()
            .filter(|i| i.title.to_lowercase().contains(&q) || i.id.starts_with(&q))
            .take(PICK_LIMIT)
            .collect();
        let swap = if multiple { "beforeend" } else { "innerHTML" };
        html! {
            @for i in &matches {
                li { button type="button" hx-get={ "/issues/pick/chip?field=" (field) "&id=" (i.id) }
                        hx-target={ "#chips-" (field) } hx-swap=(swap) {
                    span.mono { (i.short()) } " " (i.title) " " (status_chip(i))
                } }
            }
            @if matches.is_empty() { li.muted { "no match" } }
        }
        .into_response()
    })
    .await
}

/// One chosen relation as a removable chip with a hidden input (htmx fragment).
async fn pick_chip(State((src, shell)): St, Query(p): Query<PickQuery>) -> Response {
    render(move || {
        let Some((field, _)) = picker_field(p.field.as_deref()) else {
            return (StatusCode::BAD_REQUEST, "unknown field\n").into_response();
        };
        let g = match src.load(&shell) {
            Ok(g) => g,
            Err(r) => return r,
        };
        match p.id.as_deref().map(|id| g.resolve(id)) {
            Some(Ok(issue)) => chip_input(&g, field, &issue.id).into_response(),
            _ => (StatusCode::NOT_FOUND, "no such issue\n").into_response(),
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_error_classes_to_health() {
        let h = health_of(&issues::Error::Sha256Repo);
        assert!(matches!(h, Health::Unavailable { .. }));
        let h = health_of(&issues::Error::NoIdentity {
            hint: String::new(),
        });
        assert!(matches!(h, Health::NotSetUp { ref fix, .. } if fix.contains("git bug user new")));
        let h = health_of(&issues::Error::NotARepo);
        assert!(matches!(h, Health::NotSetUp { .. }));
        let h = health_of(&issues::Error::Invalid("x".into()));
        assert!(matches!(h, Health::Error { .. }));
    }
}
