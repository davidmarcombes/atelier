//! The ledger source. Reads only through `ledger::query` and the typed
//! reports in `ledger::commands`; never parses ledger files or refs.

use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::extract::{OriginalUri, Path, Query, RawQuery, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use ledger::commands::{CandidateReport, LogEntry};
use ledger::event::{Event, Meta, MetaValue, Oid, Op, Outcome};
use ledger::query::{self, FileDiff, FileStatus, LineKind, Setup, Snapshot};
use ledger::state::State as CandState;
use ledger::store::Store;
use maud::{Html, html};
use time::OffsetDateTime;

use super::{efficiency, render};
use crate::layout::{self, Page, chip, fmt_time};
use crate::links;
use crate::source::{Cached, Health, HealthCache, RepoCtx, Shell, Source};

const ID: &str = "ledger";
const LIVE: &[&str] = &[ID];
/// Context lines around diff changes.
const DIFF_CONTEXT: u32 = 3;
/// Files shown per diff before cutting off.
const MAX_DIFF_FILES: usize = 200;
/// Lines of an attestation log shown inline.
const LOG_LINES: usize = 200;

pub struct LedgerSource {
    dir: PathBuf,
    health: HealthCache,
    snapshot: Cached<Snapshot>,
}

type St = State<(Arc<LedgerSource>, Shell)>;

impl LedgerSource {
    pub fn new(repo: &RepoCtx) -> LedgerSource {
        LedgerSource {
            dir: repo.dir.clone(),
            health: HealthCache::default(),
            snapshot: Cached::default(),
        }
    }

    fn store(&self) -> Result<Store, String> {
        Store::discover_from(&self.dir).map_err(|e| e.to_string())
    }

    fn snapshot(&self, store: &Store) -> Result<Arc<Snapshot>, String> {
        self.snapshot
            .get_or_load(|| Snapshot::load(store))
            .map_err(|e| e.to_string())
    }

    /// Store + snapshot, or an error page.
    fn load(&self, shell: &Shell) -> Result<(Store, Arc<Snapshot>), Response> {
        let store = self.store().map_err(|e| err500(shell, &e))?;
        let snap = self.snapshot(&store).map_err(|e| err500(shell, &e))?;
        Ok((store, snap))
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

impl Source for LedgerSource {
    fn id(&self) -> &'static str {
        ID
    }

    fn title(&self) -> &'static str {
        "Ledger"
    }

    fn health(&self) -> Health {
        self.health.get(|| {
            let store = match Store::discover_from(&self.dir) {
                Ok(s) => s,
                Err(e) => {
                    return Health::NotSetUp {
                        why: e.to_string(),
                        fix: "jj git init --colocate   # or: git init".to_owned(),
                    };
                }
            };
            match query::setup(&store) {
                Ok(Setup::NotInitialized) => Health::NotSetUp {
                    why: "The ledger is not initialized in this repository.".to_owned(),
                    fix: "ledger init --machine <machine-id>".to_owned(),
                },
                Ok(Setup::Ready { .. }) => match self.snapshot(&store) {
                    Ok(_) => Health::Ok,
                    Err(message) => Health::Error { message },
                },
                Err(e) => Health::Error {
                    message: e.to_string(),
                },
            }
        })
    }

    fn tile(&self) -> Html {
        let loaded = self.store().and_then(|s| self.snapshot(&s));
        let snap = match loaded {
            Ok(s) => s,
            Err(message) => return layout::health_box(&Health::Error { message }),
        };
        let now = OffsetDateTime::now_utc();
        let today = now.replace_time(time::Time::MIDNIGHT);
        html! {
            div.stats {
                div.stat { b { (snap.records_since(today)) } "candidates today (UTC)" }
                div.stat { b { (snap.pending.len()) } "unsynced events" }
                div.stat { b { (snap.conflicts.len()) } "conflicts" }
                (efficiency::tile_stat(&snap.events, now))
            }
            p { a href="/ledger" { "groups" } " · " a href="/ledger/efficiency" { "efficiency" } " · " a href="/ledger/status" { "status" } }
        }
    }

    fn routes(self: Arc<Self>, shell: Shell) -> Router {
        Router::new()
            .route("/", get(groups_page))
            .route("/group/{group}", get(group_page))
            .route("/cand/{tree}", get(candidate_page))
            .route("/blob/{oid}", get(blob))
            .route("/why", get(why_page))
            .route("/status", get(status_page))
            .route("/efficiency", get(efficiency_page))
            .with_state((self, shell))
    }

    fn watch_paths(&self) -> Vec<PathBuf> {
        Store::discover_from(&self.dir).map_or_default(|s| query::watch_paths(&s))
    }

    fn invalidate(&self) {
        self.snapshot.clear();
        self.health.clear();
    }
}

// ------------------------------------------------------------------ fragments

fn state_chip(state: CandState) -> Html {
    chip(state.as_str(), state.as_str())
}

fn outcome_str(o: Outcome) -> &'static str {
    match o {
        Outcome::Pass => "pass",
        Outcome::Fail => "fail",
        Outcome::Skip => "skip",
        Outcome::Error => "error",
    }
}

fn meta_of(e: &Event) -> &Meta {
    match &e.op {
        Op::Init(x) => &x.meta,
        Op::Record(x) => &x.meta,
        Op::Attest(x) => &x.meta,
        Op::Promote(x) => &x.meta,
        Op::Delete(x) => &x.meta,
    }
}

fn meta_table(meta: &Meta) -> Html {
    html! {
        dl.meta {
            @for (k, v) in meta {
                dt { (k) }
                dd {
                    @match v {
                        MetaValue::Text(t) => { (t) }
                        MetaValue::Blob { blob } => {
                            a href={ "/ledger/blob/" (blob.as_str()) } { "blob " (blob.short()) }
                        }
                    }
                }
            }
        }
    }
}

/// Gate results of a candidate as chips, in event order.
fn gate_chips(events: &[LogEntry]) -> Html {
    html! {
        @for e in events {
            @if let Op::Attest(a) = &e.event.op {
                (chip(outcome_str(a.outcome), &format!("{} {}", a.check, outcome_str(a.outcome))))
            }
        }
    }
}

/// Effective-or-not promote/delete events, with reasons.
fn decisions(events: &[LogEntry]) -> Html {
    html! {
        @for e in events {
            @match &e.event.op {
                Op::Promote(p) => {
                    div { (chip("promoted", "promoted")) " as "
                        a.mono href=(links::why_url(p.commit.as_str())) { (p.commit.short()) }
                        span.muted { " · " (fmt_time(e.event.at)) " · " (e.event.machine.as_str()) } }
                }
                Op::Delete(d) => {
                    div { (chip("deleted", "deleted"))
                        @if let Some(r) = &d.reason { " " (r) }
                        span.muted { " · " (fmt_time(e.event.at)) " · " (e.event.machine.as_str()) } }
                }
                _ => {}
            }
        }
    }
}

fn group_links(groups: impl IntoIterator<Item = impl AsRef<str>>) -> Html {
    html! {
        @for g in groups {
            a href=(links::group_url(g.as_ref())) { (g.as_ref()) } " "
        }
    }
}

/// Coloured unified diff, rendered server-side.
pub fn diff_html(files: &[FileDiff]) -> Html {
    html! {
        @for f in files.iter().take(MAX_DIFF_FILES) {
            div.diff {
                div.file {
                    (f.path)
                    " "
                    @match &f.status {
                        FileStatus::Added => { (chip("pass", "added")) }
                        FileStatus::Deleted => { (chip("fail", "deleted")) }
                        FileStatus::Modified => { (chip("", "modified")) }
                        FileStatus::Renamed { from } => { (chip("", &format!("renamed from {from}"))) }
                        FileStatus::Copied { from } => { (chip("", &format!("copied from {from}"))) }
                    }
                    @if let Some(why) = f.skipped { " " span.muted { "(" (why) ", not shown)" } }
                }
                @if !f.hunks.is_empty() {
                    table {
                        @for h in &f.hunks {
                            tr.hunk { td { (h.header) } }
                            @for l in &h.lines {
                                @let (class, sign) = match l.kind {
                                    LineKind::Add => ("add", "+"),
                                    LineKind::Remove => ("remove", "-"),
                                    LineKind::Context => ("ctx", " "),
                                };
                                tr class=(class) { td { (sign) (l.text) } }
                            }
                        }
                    }
                }
            }
        }
        @if files.len() > MAX_DIFF_FILES {
            p.muted { (files.len() - MAX_DIFF_FILES) " more files not shown" }
        }
    }
}

// ------------------------------------------------------------------ pages

#[derive(serde::Deserialize, Default)]
struct Filter {
    q: Option<String>,
}

async fn groups_page(
    State((src, shell)): St,
    OriginalUri(uri): OriginalUri,
    Query(filter): Query<Filter>,
) -> Response {
    render(move || {
        let (_, snap) = match src.load(&shell) {
            Ok(x) => x,
            Err(r) => return r,
        };
        let q = filter.q.unwrap_or_default().to_lowercase();
        // A rebase made when landing is the same attempt, not a candidate.
        let groups: Vec<_> = snap
            .groups_without(&[efficiency::REBASED_FROM])
            .into_iter()
            .filter(|g| q.is_empty() || g.name.to_lowercase().contains(&q))
            .collect();
        let ungrouped: Vec<_> = snap.candidates.values().filter(|c| c.groups.is_empty()).collect();
        let body = html! {
            h1 { "Ledger" }
            p { a href="/ledger/status" { "Status" } " · " a href="/ledger/efficiency" { "Efficiency" } " · " a href="/ledger/why" { "Why (commit → candidate)" } }
            form.filters method="get" action="/ledger" {
                div { label for="q" { "Filter groups" } input #q type="search" name="q" value=(q); }
                input type="submit" value="Filter";
            }
            @if groups.is_empty() {
                p.muted { "No groups." }
            } @else {
                table {
                    tr { th { "Group" } th { "Candidates" } th { "Promoted" } th { "Deleted" } th { "Conflicts" } th { "Last activity" } th { "Issue" } }
                    @for g in &groups {
                        tr {
                            td { a href=(links::group_url(&g.name)) { (g.name) } }
                            td { (g.candidates) } td { (g.promoted) } td { (g.deleted) }
                            td { @if g.conflicts > 0 { (chip("conflict", &g.conflicts.to_string())) } @else { "0" } }
                            td { (fmt_time(g.last_activity)) }
                            td { @if let Some(id) = links::group_issue(&g.name) { a href=(links::issue_url(id)) { (id) } } }
                        }
                    }
                }
            }
            @if !ungrouped.is_empty() {
                h2 { "Candidates without a group" }
                ul { @for c in &ungrouped {
                    li { a.mono href=(links::candidate_url(c.tree.as_str())) { (c.tree.short()) } " " (state_chip(c.state)) }
                } }
            }
        };
        page(&shell, "Ledger", &uri.to_string(), &body)
    })
    .await
}

fn first_record(r: &CandidateReport) -> Option<&Event> {
    r.events
        .iter()
        .map(|e| &e.event)
        .find(|e| matches!(e.op, Op::Record(_)))
}

async fn group_page(
    State((src, shell)): St,
    OriginalUri(uri): OriginalUri,
    Path(group): Path<String>,
) -> Response {
    render(move || {
        let (store, snap) = match src.load(&shell) {
            Ok(x) => x,
            Err(r) => return r,
        };
        let reports = match snap.group(&store, &group) {
            Ok(r) => r,
            Err(e) => return err500(&shell, &e.to_string()),
        };
        let issue = links::group_issue(&group);
        if reports.is_empty() && issue.is_none() {
            return err404(&shell, &format!("no candidates in group {group:?}"));
        }
        let body = html! {
            h1 { "Group " span.mono { (group) } }
            @if let Some(id) = issue {
                p { "Issue: " a href=(links::issue_url(id)) { (id) } }
            }
            @if reports.is_empty() { p.muted { "No candidates recorded for this group yet." } }
            (efficiency::comparison_table(&snap.events, &group, &efficiency::required_gates(&src.dir)))
            @if !reports.is_empty() { h2 { "Timeline" } }
            div.timeline {
                @for r in &reports {
                    @let c = &r.candidate;
                    article.card {
                        header {
                            a.mono href=(links::candidate_url(c.tree.as_str())) { (c.tree.short()) }
                            (state_chip(c.state))
                            @if r.conflict.is_some() { (chip("conflict", "conflict")) }
                            @if let Some(rec) = first_record(r) {
                                span.muted { (fmt_time(rec.at)) " · " (rec.machine.as_str()) }
                                @if let Op::Record(x) = &rec.op {
                                    @if let Some(ch) = &x.change_id { span.muted.mono { " · " (ch) } }
                                    @if let Some(MetaValue::Text(orig)) = x.meta.get(efficiency::REBASED_FROM) {
                                        " " span title="a rebase made when landing; not counted as an attempt" {
                                            (chip("closed", "rebase of"))
                                            " " a.mono href=(links::candidate_url(orig)) { (orig.get(..12).unwrap_or(orig)) }
                                        }
                                    }
                                }
                            }
                        }
                        div { (gate_chips(&r.events)) }
                        (decisions(&r.events))
                    }
                }
            }
        };
        page(&shell, &group, &uri.to_string(), &body)
    })
    .await
}

async fn candidate_page(
    State((src, shell)): St,
    OriginalUri(uri): OriginalUri,
    Path(tree): Path<String>,
) -> Response {
    render(move || {
        let Ok(tree) = tree.parse::<Oid>() else {
            return err404(&shell, &format!("{tree:?} is not a tree id"));
        };
        let (store, snap) = match src.load(&shell) {
            Ok(x) => x,
            Err(r) => return r,
        };
        let r = match snap.report(&store, &tree) {
            Ok(r) => r,
            Err(e) => return err404(&shell, &e.to_string()),
        };
        let c = &r.candidate;
        let diff = match query::main_base(&store) {
            Ok(Some(base)) if base.tree == c.tree => html! { p.muted { "Identical to " (base.name) "." } },
            Ok(Some(base)) => match query::diff_trees(&store, &base.tree, &c.tree, DIFF_CONTEXT) {
                Ok(files) => html! {
                    p.muted { "Against the current tip of " (base.name) " (" span.mono { (base.commit.short()) } ")." }
                    (diff_html(&files))
                },
                Err(e) => html! { pre.error { (e.to_string()) } },
            },
            Ok(None) => html! { p.muted { "No main or master branch to compare against." } },
            Err(e) => html! { pre.error { (e.to_string()) } },
        };
        let body = html! {
            h1 { "Candidate " span.mono { (c.tree.short()) } " " (state_chip(c.state)) }
            dl.meta {
                dt { "tree" } dd.mono { (c.tree.as_str()) }
                dt { "groups" } dd { (group_links(&c.groups)) }
                dt { "pinned" } dd { (if r.pinned { "yes" } else { "no" }) }
                dt { "landed as" } dd {
                    @for commit in &c.commits {
                        a.mono href=(links::why_url(commit.as_str())) { (commit.short()) } " "
                    }
                }
            }
            @if let Some(conflict) = &r.conflict {
                p.notice { "Conflicting decisions: promoted by " (conflict.promoted_by.len())
                    " event(s), deleted by " (conflict.deleted_by.len()) ". See " a href="/ledger/status" { "status" } "." }
            }
            h2 { "Provenance" }
            @for e in r.events.iter().filter(|e| matches!(e.event.op, Op::Record(_))) {
                div.card {
                    p.muted { "recorded " (fmt_time(e.event.at)) " on " (e.event.machine.as_str())
                        @if e.pending { " · " (chip("recorded", "not synced")) } }
                    @if let Op::Record(x) = &e.event.op {
                        @if let Some(ch) = &x.change_id { p { "change " span.mono { (ch) } } }
                    }
                    (meta_table(meta_of(&e.event)))
                }
            }
            h2 { "Gates" }
            @for e in &r.events {
                @if let Op::Attest(a) = &e.event.op {
                    div.card {
                        header { (chip(outcome_str(a.outcome), outcome_str(a.outcome))) b { (a.check) }
                            span.muted { (fmt_time(e.event.at)) " · " (e.event.machine.as_str()) } }
                        (meta_table(&a.meta))
                        @for v in a.meta.values() {
                            @if let MetaValue::Blob { blob } = v {
                                @if let Ok(Some(bytes)) = query::referenced_blob(&store, &snap, blob) {
                                    (layout::pre_truncated(&String::from_utf8_lossy(&bytes), LOG_LINES))
                                }
                            }
                        }
                    }
                }
            }
            h2 { "Decisions" }
            (decisions(&r.events))
            h2 { "Diff" }
            (diff)
        };
        page(&shell, &format!("Candidate {}", c.tree.short()), &uri.to_string(), &body)
    })
    .await
}

async fn blob(State((src, shell)): St, Path(oid): Path<String>) -> Response {
    render(move || {
        let Ok(id) = oid.parse::<Oid>() else {
            return err404(&shell, "not a blob id");
        };
        let (store, snap) = match src.load(&shell) {
            Ok(x) => x,
            Err(r) => return r,
        };
        match query::referenced_blob(&store, &snap, &id) {
            Ok(Some(bytes)) => {
                ([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], bytes).into_response()
            }
            Ok(None) => err404(&shell, "no ledger event references this blob"),
            Err(e) => err500(&shell, &e.to_string()),
        }
    })
    .await
}

#[derive(serde::Deserialize, Default)]
struct WhyQuery {
    commit: Option<String>,
}

async fn why_page(
    State((src, shell)): St,
    OriginalUri(uri): OriginalUri,
    Query(q): Query<WhyQuery>,
) -> Response {
    render(move || {
        let store = match src.store() {
            Ok(s) => s,
            Err(e) => return err500(&shell, &e),
        };
        let commit = q.commit.unwrap_or_default();
        let result = (!commit.trim().is_empty())
            .then(|| ledger::commands::why_report(&store, commit.trim()));
        let body = html! {
            h1 { "Why" }
            form.filters method="get" action="/ledger/why" {
                div { label for="commit" { "Commit" } input #commit type="text" name="commit" value=(commit) size="44"; }
                input type="submit" value="Explain";
            }
            @match &result {
                None => { p.muted { "Enter a commit to see the decision, candidate, gates and provenance behind it." } }
                Some(Err(e)) => { pre.error { (e.to_string()) } }
                Some(Ok(w)) => {
                    @match w.via {
                        None => { p { "No ledger facts about " span.mono { (w.commit.as_str()) } "." } }
                        Some(via) => {
                            p { span.mono { (w.commit.short()) } " — "
                                (if via == "promote" { "promoted as this commit" } else { "same tree as this commit (no promote names it)" }) }
                            @for r in &w.candidates {
                                article.card {
                                    h3 { "Decision" }
                                    (decisions(&r.events))
                                    h3 { "Candidate" }
                                    p { a.mono href=(links::candidate_url(r.candidate.tree.as_str())) { (r.candidate.tree.short()) } " "
                                        (state_chip(r.candidate.state)) " " (group_links(&r.candidate.groups)) }
                                    h3 { "Gates" }
                                    div { (gate_chips(&r.events)) }
                                    h3 { "Provenance" }
                                    @for e in r.events.iter().filter(|e| matches!(e.event.op, Op::Record(_))) {
                                        (meta_table(meta_of(&e.event)))
                                    }
                                }
                            }
                        }
                    }
                }
            }
        };
        page(&shell, "Why", &uri.to_string(), &body)
    })
    .await
}

async fn efficiency_page(
    State((src, shell)): St,
    OriginalUri(uri): OriginalUri,
    RawQuery(raw): RawQuery,
) -> Response {
    render(move || {
        let (_, snap) = match src.load(&shell) {
            Ok(x) => x,
            Err(r) => return r,
        };
        let pairs = crate::security::parse_form(raw.unwrap_or_default().as_bytes());
        let params = efficiency::Params::from_pairs(&pairs, OffsetDateTime::now_utc());
        let require = efficiency::required_gates(&src.dir);
        let body = efficiency::page_body(&snap.events, &params, &require);
        page(&shell, "Efficiency", &uri.to_string(), &body)
    })
    .await
}

async fn status_page(State((src, shell)): St, OriginalUri(uri): OriginalUri) -> Response {
    render(move || {
        let store = match src.store() {
            Ok(s) => s,
            Err(e) => return err500(&shell, &e),
        };
        let s = match ledger::commands::status_report(&store, None) {
            Ok(s) => s,
            Err(e) => return err500(&shell, &e.to_string()),
        };
        let body = html! {
            h1 { "Ledger status" }
            dl.meta {
                dt { "machine" } dd { @if let Some(m) = &s.machine { (m.as_str()) } }
                dt { "unsynced events" } dd { (s.pending) }
                dt { "last sync" } dd { @match &s.last_sync {
                    Some(ls) => { (fmt_time(ls.at)) " with " (ls.remote) }
                    None => { "never" }
                } }
                dt { "ledger head" } dd.mono { @if let Some(h) = &s.ledger { (h.short()) } @else { "(none)" } }
                @for (remote, id) in &s.remotes { dt { "remote " (remote) } dd.mono { (id.short()) } }
                dt { "candidates" } dd { @for (state, n) in &s.candidates { (state_chip(*state)) " " (n) " " } }
                dt { "pins" } dd { (s.pins) }
            }
            h2 { "Conflicting decisions" }
            @if s.conflicts.is_empty() {
                p.muted { "None." }
            } @else {
                table {
                    tr { th { "Candidate" } th { "Promoted by" } th { "Deleted by" } }
                    @for c in &s.conflicts {
                        tr {
                            td { a.mono href=(links::candidate_url(c.tree.as_str())) { (c.tree.short()) } }
                            td.mono { @for id in &c.promoted_by { (id.to_string()) br; } }
                            td.mono { @for id in &c.deleted_by { (id.to_string()) br; } }
                        }
                    }
                }
                p.muted { "Settle with " code { "ledger promote … --resolves <id>" } " or " code { "ledger delete … --resolves <id>" } "." }
            }
        };
        page(&shell, "Ledger status", &uri.to_string(), &body)
    })
    .await
}
