//! The jobs source: `atelier run` jobs, read from the runtime files
//! (`docs/runtime-spec.md`) through `atelier::jobs::store::Runtime`. Read
//! only: it never takes a job's lock (a starting job would find it held),
//! so a job that isn't finished shows the status `state.json`'s last writer
//! saw (`running` or `lost`).

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use atelier::jobs::spec::{self, Job, JobResult, Outcome, Status};
use atelier::jobs::store::Runtime;
use axum::Router;
use axum::extract::{OriginalUri, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use maud::{Html, html};

use super::efficiency::{fmt_cost, fmt_duration, fmt_tokens};
use super::render;
use crate::layout::{self, Page, chip, fmt_time};
use crate::links;
use crate::source::{self, Cached, Health, HealthCache, RepoCtx, Shell, Source};

const ID: &str = "jobs";
const LIVE: &[&str] = &[ID];
/// How much of `out.log` the job page shows.
const LOG_TAIL_BYTES: u64 = 64 * 1024;
/// Lines of `out.log` shown, from the end.
const LOG_LINES: usize = 200;
/// The final message's excerpt in the list.
const EXCERPT_CHARS: usize = 140;

/// One job with what's known about it.
pub struct Row {
    pub job: Job,
    pub result: Option<JobResult>,
    /// `running`, `lost` or the outcome.
    pub status: String,
}

pub struct JobsSource {
    dir: PathBuf,
    health: HealthCache,
    rows: Cached<Vec<Row>>,
    /// Final messages of finished jobs, which don't change.
    messages: Mutex<HashMap<String, Option<String>>>,
}

type St = State<(Arc<JobsSource>, Shell)>;

impl JobsSource {
    pub fn new(repo: &RepoCtx) -> JobsSource {
        JobsSource {
            dir: repo.dir.clone(),
            health: HealthCache::default(),
            rows: Cached::default(),
            messages: Mutex::new(HashMap::new()),
        }
    }

    fn runtime(&self) -> Option<Runtime> {
        let (root, common) = source::repo_root(&self.dir)?;
        Some(Runtime {
            root,
            dir: common.join("atelier").join("runtime"),
        })
    }

    /// Every readable job, newest first.
    fn rows(&self) -> Result<Arc<Vec<Row>>, String> {
        let rt = self.runtime().ok_or("not inside a repository")?;
        self.rows.get_or_load(|| {
            let stored = rt.stored_statuses().unwrap_or_default();
            let mut rows: Vec<Row> = rt
                .jobs()
                .map_err(|e| e.to_string())?
                .into_iter()
                .map(|job| row(&rt, &stored, job))
                .collect();
            rows.reverse();
            Ok(rows)
        })
    }

    /// The agent's final message; cached once the job is finished.
    fn final_message(&self, rt: &Runtime, job: &Job) -> Option<String> {
        let mut cache = self
            .messages
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(m) = cache.get(&job.id) {
            return m.clone();
        }
        let m = rt.final_message(&job.id).ok().flatten();
        if job.status == Status::Finished {
            cache.insert(job.id.clone(), m.clone());
        }
        m
    }
}

fn row(rt: &Runtime, stored: &BTreeMap<String, String>, job: Job) -> Row {
    let result = rt.load_result(&job.id).ok().flatten();
    let status = match (job.status, job.outcome) {
        (Status::Finished, o) => o.unwrap_or(Outcome::Failed).as_str().to_owned(),
        (Status::Running, _) => stored
            .get(&job.id)
            .cloned()
            .unwrap_or_else(|| "running".to_owned()),
    };
    Row {
        job,
        result,
        status,
    }
}

/// Chip class for a job status.
fn status_chip(status: &str) -> Html {
    let class = match status {
        "gates-passed" | "landed" => "pass",
        "gates-failed" | "failed" | "lost" => "fail",
        "running" => "doing",
        _ => "closed",
    };
    chip(class, status)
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

impl Source for JobsSource {
    fn id(&self) -> &'static str {
        ID
    }

    fn title(&self) -> &'static str {
        "Jobs"
    }

    fn health(&self) -> Health {
        self.health.get(|| match self.runtime() {
            None => Health::NotSetUp {
                why: "Not inside a git repository.".to_owned(),
                fix: "jj git init --colocate   # or: git init".to_owned(),
            },
            Some(_) => match self.rows() {
                Ok(_) => Health::Ok,
                Err(message) => Health::Error { message },
            },
        })
    }

    fn tile(&self) -> Html {
        let rows = match self.rows() {
            Ok(r) => r,
            Err(message) => return layout::health_box(&Health::Error { message }),
        };
        let running = rows.iter().filter(|r| r.status == "running").count();
        let lost = rows.iter().filter(|r| r.status == "lost").count();
        html! {
            div.stats {
                div.stat { b { (running) } "running" }
                @if lost > 0 { div.stat { b { (lost) } "lost" } }
                div.stat { b { (rows.len()) } "jobs" }
            }
            @if let Some(last) = rows.first() {
                p { "Last: " a.mono href=(links::job_url(&last.job.id)) { (last.job.id) } " " (status_chip(&last.status)) }
            }
        }
    }

    fn routes(self: Arc<Self>, shell: Shell) -> Router {
        Router::new()
            .route("/", get(list_page))
            .route("/job/{id}", get(job_page))
            .with_state((self, shell))
    }

    /// `state.json` is replaced after every job change and `events.jsonl`
    /// gets a line per stage; `out.log` isn't watched (it changes all the
    /// time while an agent runs).
    fn watch_paths(&self) -> Vec<PathBuf> {
        self.runtime().map_or_else(Vec::new, |rt| {
            vec![rt.dir.join("state.json"), rt.dir.join("events.jsonl")]
        })
    }

    fn invalidate(&self) {
        self.rows.clear();
        self.health.clear();
    }
}

// ------------------------------------------------------------------ pages

fn issue_cell(job: &Job) -> Html {
    let short = job
        .issue
        .as_ref()
        .map_or(job.spec.issue.as_str(), |i| i.short.as_str());
    html! {
        td {
            a.mono href=(links::issue_url(short)) { (short) }
            @if let Some(i) = &job.issue { " " (i.title) }
        }
    }
}

/// A value, or a muted dash when unknown.
fn opt_cell(v: Option<f64>, fmt: fn(f64) -> String) -> Html {
    if let Some(v) = v {
        html! { td { (fmt(v)) } }
    } else {
        html! { td.muted { "—" } }
    }
}

/// The first line of `text`, cut to [`EXCERPT_CHARS`].
fn excerpt(text: &str) -> String {
    let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    if line.chars().count() > EXCERPT_CHARS {
        let cut: String = line.chars().take(EXCERPT_CHARS).collect();
        format!("{cut}…")
    } else {
        line.to_owned()
    }
}

async fn list_page(State((src, shell)): St, OriginalUri(uri): OriginalUri) -> Response {
    render(move || {
        let (rows, rt) = match (src.rows(), src.runtime()) {
            (Ok(r), Some(rt)) => (r, rt),
            (Err(e), _) => return err(&shell, StatusCode::INTERNAL_SERVER_ERROR, &e),
            (_, None) => {
                return err(&shell, StatusCode::INTERNAL_SERVER_ERROR, "not inside a repository");
            }
        };
        let body = html! {
            h1 { "Jobs" }
            p.muted { "Agent jobs started with " code { "atelier run" } ", newest first (same as "
                code { "atelier jobs --all" } "). Finished jobs stay until " code { "atelier jobs clean" } "." }
            @if rows.is_empty() {
                p.muted { "No jobs. Start one with " code { "atelier run <issue>" } "." }
            } @else {
                table {
                    tr { th { "Job" } th { "Issue" } th { "Status" } th { "Model" } th { "Cost" } th { "Time" } th { "Final message" } }
                    @for r in rows.iter() {
                        @let message = src.final_message(&rt, &r.job);
                        tr {
                            td { a.mono href=(links::job_url(&r.job.id)) { (r.job.id) } }
                            (issue_cell(&r.job))
                            td { (status_chip(&r.status))
                                @if r.status == "running" { span.muted { " " (r.job.stage.as_str()) } } }
                            td { (r.result.as_ref().map_or(r.job.model.as_str(), |x| x.model.as_str())) }
                            (opt_cell(r.result.as_ref().and_then(|x| x.usage.cost_usd), fmt_cost))
                            (opt_cell(r.result.as_ref().and_then(|x| x.duration_s), fmt_duration))
                            td {
                                @match &message {
                                    Some(m) => { (excerpt(m)) }
                                    None => { span.muted { "—" } }
                                }
                            }
                        }
                    }
                }
            }
        };
        page(&shell, "Jobs", &uri.to_string(), &body)
    })
    .await
}

fn err(shell: &Shell, status: StatusCode, msg: &str) -> Response {
    layout::error_page(shell, status, ID, msg)
}

/// The last [`LOG_LINES`] lines of `text`.
fn last_lines(text: &str) -> (usize, String) {
    let lines: Vec<&str> = text.lines().collect();
    let skip = lines.len().saturating_sub(LOG_LINES);
    (skip, lines[skip..].join("\n"))
}

fn result_section(r: &JobResult) -> Html {
    let u = &r.usage;
    #[allow(clippy::cast_precision_loss)] // token counts are far below 2^52
    let tokens = |n: Option<u64>| n.map_or_else(|| "—".to_owned(), |n| fmt_tokens(n as f64));
    html! {
        h2 { "Result" }
        dl.meta {
            dt { "summary" } dd { (r.summary) }
            @if let Some(reason) = &r.reason { dt { "reason" } dd { (reason) } }
            dt { "stopped in" } dd { (r.stage.as_str()) }
            @if let Some(c) = &r.candidate {
                dt { "candidate" } dd { a.mono href=(links::candidate_url(&c.tree)) { (c.tree.get(..12).unwrap_or(&c.tree)) } }
            }
            dt { "harness" } dd { (r.harness.as_deref().unwrap_or("—")) }
            dt { "model" } dd { (r.model) }
            dt { "tokens in / out / cached" } dd { (tokens(u.tokens_in)) " / " (tokens(u.tokens_out)) " / " (tokens(u.tokens_cached)) }
            dt { "turns" } dd { (u.turns.map_or_else(|| "—".to_owned(), |t| t.to_string())) }
            dt { "cost" } dd { (u.cost_usd.map_or_else(|| "—".to_owned(), fmt_cost)) }
            dt { "agent time" } dd { (r.duration_s.map_or_else(|| "—".to_owned(), fmt_duration)) }
            @if let Some(g) = &r.gates {
                dt { "gates" } dd {
                    @if g.passed { (chip("pass", "passed")) } @else { (chip("fail", "failed")) }
                    @for f in &g.failed { (chip("fail", f)) }
                }
            }
            @if let Some(rv) = &r.review {
                dt { "review" } dd {
                    (rv.mode)
                    @if let Some(v) = &rv.verdict { ", rule: " (v) }
                    @if rv.landed { ", " (chip("pass", "landed")) }
                    @if let Some(n) = &rv.not_landed { ", not landed: " (n) }
                    @for reason in &rv.reasons { " " (chip("closed", reason)) }
                }
            }
            @for w in &r.warnings { dt { "warning" } dd { (chip("warning", w)) } }
            dt { "finished" } dd { (fmt_time(r.finished)) }
        }
    }
}

async fn job_page(
    State((src, shell)): St,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
) -> Response {
    render(move || {
        // Only well-formed ids reach the file system (no `..`, no `/`).
        if !spec::valid_id(&id) {
            return err(&shell, StatusCode::NOT_FOUND, &format!("no job {id:?}"));
        }
        let (rows, rt) = match (src.rows(), src.runtime()) {
            (Ok(r), Some(rt)) => (r, rt),
            (Err(e), _) => return err(&shell, StatusCode::INTERNAL_SERVER_ERROR, &e),
            (_, None) => {
                return err(&shell, StatusCode::INTERNAL_SERVER_ERROR, "not inside a repository");
            }
        };
        let Some(r) = rows.iter().find(|r| r.job.id == id) else {
            return err(&shell, StatusCode::NOT_FOUND, &format!("no job {id:?}"));
        };
        let job = &r.job;
        let message = src.final_message(&rt, job);
        let log = rt.log_tail(&id, LOG_TAIL_BYTES).ok().flatten();
        let body = html! {
            h1 { "Job " span.mono { (job.id) } " " (status_chip(&r.status)) }
            dl.meta {
                dt { "issue" } dd {
                    @let short = job.issue.as_ref().map_or(job.spec.issue.as_str(), |i| i.short.as_str());
                    a.mono href=(links::issue_url(short)) { (short) }
                    @if let Some(i) = &job.issue { " " (i.title) }
                }
                dt { "harness" } dd { (job.harness.key.as_deref().unwrap_or(&job.harness.name))
                    @if !job.harness.sandboxed { " " (chip("warning", "not sandboxed")) } }
                dt { "model" } dd { (job.model) }
                @if let Some(b) = &job.base { dt { "base" } dd.mono { (b) } }
                dt { "workspace" } dd.mono { (job.workspace) }
                dt { "stage" } dd { (job.stage.as_str()) }
                dt { "created" } dd { (fmt_time(job.created)) }
                dt { "updated" } dd { (fmt_time(job.updated)) }
            }
            h2 { "Final message" }
            @match &message {
                Some(m) => { pre.text { (m) } }
                None => { p.muted { "None (the agent hasn't finished, or its output has no final message)." } }
            }
            @if let Some(res) = &r.result { (result_section(res)) }
            h2 { "Stages" }
            table {
                tr { th { "Stage" } th { "Started" } th { "Ended" } th { "OK" } th { "Message" } }
                @for s in &job.stages {
                    tr {
                        td { (s.stage.as_str()) }
                        td { (fmt_time(s.started)) }
                        td { @if let Some(e) = s.ended { (fmt_time(e)) } }
                        td { @match s.ok { Some(true) => { (chip("pass", "ok")) } Some(false) => { (chip("fail", "failed")) } None => {} } }
                        td { (s.message.as_deref().unwrap_or("")) }
                    }
                }
            }
            h2 { "Log" }
            @match &log {
                Some(text) => {
                    @let (skipped, shown) = last_lines(text);
                    p.muted { "The end of " code { "out.log" } " (" code { "atelier logs " (job.id) } ")"
                        @if skipped > 0 { "; " (skipped) " earlier lines not shown" } "." }
                    pre.text { (shown) }
                }
                None => { p.muted { "No " code { "out.log" } "." } }
            }
        };
        page(&shell, &format!("Job {id}"), &uri.to_string(), &body)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excerpts_and_tails() {
        assert_eq!(excerpt("\n  \nDone.\nMore."), "Done.");
        let long = "x".repeat(EXCERPT_CHARS + 5);
        assert_eq!(excerpt(&long).chars().count(), EXCERPT_CHARS + 1);
        let text: String = (0..LOG_LINES + 3).map(|i| i.to_string() + "\n").collect();
        let (skipped, shown) = last_lines(&text);
        assert_eq!(skipped, 3);
        assert!(shown.starts_with("3\n"));
    }
}
