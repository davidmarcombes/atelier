//! The stages of a job (docs/atelier-spec.md, "run"): prepare, prompt,
//! agent, snapshot, record, gating, review, finish. Each is recorded in `job.json`
//! and as an event; the first failure stops the job, and `finish` always
//! runs. The agent only edits files: snapshotting, gating and recording are
//! done here, by deterministic code (ADR 0036).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::Deserialize;
use time::OffsetDateTime;

use super::spec::{
    Candidate, EventKind, GatesSummary, IssueInfo, Job, JobResult, JobSpec, Outcome, ReviewSummary,
    Stage, StageRecord, Status, WorkspaceInfo,
};
use super::store::Runtime;
use crate::exec::{self, Ended, Runner, Spawn};
use crate::harness::{Harness, Vars};
use crate::usage::{self, Usage};
use crate::{doctor, prompt};

/// How long a killed agent or gates run gets between TERM and KILL.
pub const GRACE: Duration = Duration::from_secs(5);

/// The hook for limits (concurrency, budgets), called first in `prepare`.
/// Nothing is limited yet.
#[allow(clippy::unnecessary_wraps)] // the hook's contract is to be able to refuse
pub fn preflight(_spec: &JobSpec) -> crate::Result<()> {
    Ok(())
}

/// What a job runs with.
pub struct Ctx<'a> {
    pub rt: &'a Runtime,
    pub harness: &'a Harness,
    /// Set by the stop handler (SIGTERM, Ctrl-Break) to cancel the job.
    pub cancel: Arc<AtomicBool>,
    /// `jobs/<id>/cancel`, written by `atelier cancel`.
    pub cancel_file: PathBuf,
    /// Progress for a foreground run: `(class, message)`, class `stage` or
    /// a warning class such as `unsandboxed`.
    pub progress: &'a dyn Fn(&str, &str),
}

/// Why the stages stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Stop {
    Failed(String),
    Cancelled,
    NoChange,
    Gates(bool),
}

/// What the stages found out, for `finish`.
#[derive(Debug, Default)]
pub struct Found {
    /// `issues start` changed the issue, so `finish` stops it.
    pub issue_started: bool,
    pub workspace_made: bool,
    pub detail: Option<issues::api::Detail>,
    pub usage: Usage,
    pub duration_s: Option<f64>,
    pub candidate: Option<Candidate>,
    pub gates: Option<GatesSummary>,
    pub review: Option<ReviewSummary>,
    pub reviewer: Option<super::reviewer::Report>,
    pub warnings: Vec<String>,
}

fn fail(msg: impl Into<String>) -> Stop {
    Stop::Failed(msg.into())
}

fn now() -> OffsetDateTime {
    OffsetDateTime::now_utc()
}

/// Save `job.json` and rebuild `state.json`; problems become warnings.
fn save(rt: &Runtime, job: &mut Job, found: &mut Found) {
    job.updated = now();
    if let Err(e) = rt.save_job(job) {
        found.warnings.push(format!("saving job.json: {e}"));
    }
    if let Err(e) = rt.rebuild_state() {
        found.warnings.push(format!("rebuilding state.json: {e}"));
    }
}

fn event(rt: &Runtime, found: &mut Found, kind: EventKind) {
    if let Err(e) = rt.event(kind) {
        found
            .warnings
            .push(format!("appending to events.jsonl: {e}"));
    }
}

fn begin(rt: &Runtime, job: &mut Job, found: &mut Found, stage: Stage) {
    job.stage = stage;
    job.stages.push(StageRecord {
        stage,
        started: now(),
        ended: None,
        ok: None,
        message: None,
    });
    save(rt, job, found);
    event(
        rt,
        found,
        EventKind::JobStage {
            job: job.id.clone(),
            stage,
        },
    );
}

fn end(rt: &Runtime, job: &mut Job, found: &mut Found, ok: bool, message: Option<String>) {
    if let Some(s) = job.stages.last_mut() {
        s.ended = Some(now());
        s.ok = Some(ok);
        s.message = message;
    }
    save(rt, job, found);
}

/// Run `cmd` (a `jj` or `git` argv) in the repository root; its stdout.
fn tool(root: &Path, cmd: &[&str]) -> Result<String, Stop> {
    Runner::new()
        .run(root, &exec::argv(cmd))
        .map(|o| o.stdout)
        .map_err(|e| fail(e.to_string()))
}

fn tree_of(root: &Path, commit: &str) -> Result<String, Stop> {
    Ok(tool(
        root,
        &[
            "git",
            "rev-parse",
            "--verify",
            &format!("{commit}^{{tree}}"),
        ],
    )?
    .trim()
    .to_owned())
}

fn description(job: &Job) -> String {
    let title = job.issue.as_ref().map_or("", |i| i.title.as_str());
    format!("atelier job {}: {title}", job.id)
}

impl Ctx<'_> {
    /// Whether the job was asked to stop, by signal or by `atelier cancel`.
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst) || self.cancel_file.exists()
    }
}

/// Run every stage, then `finish`.
pub fn execute(ctx: &Ctx<'_>, job: &mut Job) -> JobResult {
    let mut found = Found::default();
    let mut stopped = (Stage::Gating, Stop::Failed("no stage ran".into()));
    for stage in [
        Stage::Prepare,
        Stage::Prompt,
        Stage::Agent,
        Stage::Snapshot,
        Stage::Record,
        Stage::Gating,
    ] {
        if ctx.cancelled() {
            stopped = (stage, Stop::Cancelled);
            break;
        }
        (ctx.progress)("stage", stage.as_str());
        begin(ctx.rt, job, &mut found, stage);
        let r = match stage {
            Stage::Prepare => prepare(ctx, job, &mut found),
            Stage::Prompt => write_prompt(ctx, job, &mut found),
            Stage::Agent => agent(ctx, job, &mut found),
            Stage::Snapshot => snapshot(ctx, job, &mut found),
            Stage::Record => record(ctx, job, &mut found),
            Stage::Gating => gating(ctx, job, &mut found),
            Stage::Review | Stage::Finish => Ok(None),
        };
        match r {
            Ok(None) => end(ctx.rt, job, &mut found, true, None),
            Ok(Some(stop)) => {
                end(ctx.rt, job, &mut found, true, None);
                stopped = (stage, stop);
                break;
            }
            Err(stop) => {
                let msg = match &stop {
                    Stop::Failed(m) => Some(m.clone()),
                    Stop::Cancelled => Some("cancelled".to_owned()),
                    _ => None,
                };
                end(ctx.rt, job, &mut found, false, msg);
                stopped = (stage, stop);
                break;
            }
        }
    }
    let (mut stage, stop) = stopped;
    let (mut outcome, reason) = match stop {
        Stop::Failed(m) => (Outcome::Failed, Some(m)),
        Stop::Cancelled => (Outcome::Cancelled, Some("cancelled".to_owned())),
        Stop::NoChange => (Outcome::NoChange, None),
        Stop::Gates(true) => (Outcome::GatesPassed, None),
        Stop::Gates(false) => (Outcome::GatesFailed, None),
    };
    // Past gating the candidate stands; the review stage can't fail the job.
    if outcome == Outcome::GatesPassed {
        stage = Stage::Review;
        (ctx.progress)("stage", stage.as_str());
        begin(ctx.rt, job, &mut found, stage);
        review(ctx, job, &mut found);
        if found.review.as_ref().is_some_and(|r| r.landed) {
            outcome = Outcome::Landed;
        }
        end(ctx.rt, job, &mut found, true, None);
    }
    (ctx.progress)("stage", Stage::Finish.as_str());
    finish(ctx.rt, job, &mut found, stage, outcome, reason)
}

fn prepare(ctx: &Ctx<'_>, job: &mut Job, found: &mut Found) -> Result<Option<Stop>, Stop> {
    preflight(&job.spec).map_err(|e| fail(format!("preflight: {e}")))?;
    let root = &ctx.rt.root;
    let version = ctx
        .harness
        .version(&Runner::new(), root)
        .map_err(|e| fail(format!("harness `{}`: {e}", ctx.harness.name)))?;
    job.harness.key = Some(ctx.harness.key(&version));

    let rev = job.spec.base.clone().unwrap_or_else(|| "main".to_owned());
    let out = tool(
        root,
        &[
            "jj",
            "log",
            "--no-graph",
            "-r",
            &rev,
            "-T",
            "commit_id ++ \"\\n\"",
        ],
    )?;
    let commits: Vec<&str> = out.lines().filter(|l| !l.is_empty()).collect();
    let [base] = commits.as_slice() else {
        return Err(fail(format!(
            "base `{rev}` must name exactly one commit, not {}",
            commits.len()
        )));
    };
    job.base = Some((*base).to_owned());
    if let Some(p) = crate::project::ProjectToml::read(root).map_err(|e| fail(e.to_string()))? {
        let (paths, warnings) = p.private_paths();
        job.private_paths = paths
            .iter()
            .map(|p| crate::harness::path_forms(p).0)
            .collect();
        for w in warnings {
            (ctx.progress)("private-paths", &w);
            found.warnings.push(w);
        }
    }

    let api = doctor::issues_api(root);
    let graph = api.load().map_err(|e| fail(format!("issues: {e}")))?;
    let detail = api
        .detail(&graph, &job.spec.issue)
        .map_err(|e| fail(format!("issues: {e}")))?;
    if !detail.issue.is_open() {
        return Err(fail(format!("issue {} is closed", detail.issue.short())));
    }
    job.issue = Some(IssueInfo {
        id: detail.issue.id.clone(),
        short: detail.issue.short().to_owned(),
        title: detail.issue.title.clone(),
    });
    save(ctx.rt, job, found);
    event(
        ctx.rt,
        found,
        EventKind::JobStarted {
            job: job.id.clone(),
            issue: detail.issue.short().to_owned(),
            workspace: job.workspace.clone(),
            harness: job.harness.key.clone().unwrap_or_default(),
            model: job.model.clone(),
        },
    );

    // `jj workspace add` doesn't create missing parents (jobs-spike §1).
    let ws = ctx.rt.native(&job.workspace);
    let ws_arg = ws.display().to_string();
    if let Some(parent) = ws.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| fail(format!("creating {}: {e}", parent.display())))?;
    }
    // A revision starts from the revised candidate; its base stays the
    // original one (docs/review-spec.md §5.2).
    let start = job
        .spec
        .revise
        .as_ref()
        .map_or(*base, |r| r.commit.as_str());
    tool(
        root,
        &[
            "jj",
            "workspace",
            "add",
            "--name",
            &job.id,
            "-r",
            start,
            "-m",
            &description(job),
            &ws_arg,
        ],
    )?;
    found.workspace_made = true;

    let (_, changed) = api
        .set_doing(&graph, &detail.issue.id, true)
        .map_err(|e| fail(format!("issues start: {e}")))?;
    found.issue_started = changed;
    found.detail = Some(detail);
    Ok(None)
}

fn write_prompt(ctx: &Ctx<'_>, job: &mut Job, found: &mut Found) -> Result<Option<Stop>, Stop> {
    let Some(detail) = &found.detail else {
        return Err(fail("no issue detail"));
    };
    let extra = match &job.spec.prompt_file {
        Some(p) => Some(
            std::fs::read_to_string(ctx.rt.native(p))
                .map_err(|e| fail(format!("reading --prompt-file {p}: {e}")))?,
        ),
        None => None,
    };
    let (name, source) = prompt::template(&ctx.rt.root).map_err(|e| fail(e.to_string()))?;
    let text = prompt::render(
        &name,
        &source,
        &prompt::Input {
            detail,
            job_id: &job.id,
            base: job.base.as_deref().unwrap_or_default(),
            workspace: &ctx.rt.native(&job.workspace).display().to_string(),
            extra: extra.as_deref(),
        },
    )
    .map_err(|e| fail(e.to_string()))?;
    let path = ctx.rt.file(&job.id, "prompt.md");
    std::fs::write(&path, text).map_err(|e| fail(format!("writing {}: {e}", path.display())))?;
    Ok(None)
}

/// Append a marker line to `out.log`, so the agent's and the gates' output
/// can be told apart.
fn log_marker(path: &Path, line: &str) {
    use std::io::Write as _;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(f, "== atelier: {line}");
    }
}

fn agent(ctx: &Ctx<'_>, job: &mut Job, found: &mut Found) -> Result<Option<Stop>, Stop> {
    let h = ctx.harness;
    // On every job, in the event log; on the terminal, `run` says it once
    // per project (`atelier doctor` keeps listing it).
    if !h.sandboxed() {
        let msg = format!(
            "worker is NOT sandboxed: harness `{}` has an empty sandbox.wrap",
            h.name
        );
        event(
            ctx.rt,
            found,
            EventKind::Warning {
                job: job.id.clone(),
                class: "unsandboxed".into(),
                message: msg,
            },
        );
    }
    let prompt_file = ctx.rt.file(&job.id, "prompt.md");
    let host_workspace = ctx.rt.native(&job.workspace).display().to_string();
    let vars = Vars {
        prompt_file: prompt_file.display().to_string(),
        workspace: h
            .worker_workspace(&super::repo_name(&ctx.rt.root), &job.id)
            .unwrap_or_else(|| host_workspace.clone()),
        host_workspace,
        model: job.model.clone(),
        job_id: job.id.clone(),
        private_paths: job.private_paths.iter().map(PathBuf::from).collect(),
    };
    let inv = h.invocation(&vars).map_err(fail)?;
    let env = agent_env(job, h, &inv.env);
    let log = ctx.rt.file(&job.id, "out.log");
    log_marker(&log, &format!("agent: {}", exec::display(&inv.argv)));
    let start = Instant::now();
    let mut child = exec::spawn_supervised(&Spawn {
        dir: &inv.cwd,
        argv: &inv.argv,
        env: &env,
        env_remove: &inv.env_remove,
        env_keep: &inv.env_keep,
        stdin: inv.stdin.as_deref(),
        stdout: &log,
        stderr: &log,
        tree: Some(&crate::proc::child_name(&job.id)),
    })
    .map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            fail(
                crate::Error::MissingProgram {
                    program: inv.argv[0].clone(),
                    needed_by: format!("harness profile `{}`", h.name),
                    detail: e.to_string(),
                }
                .to_string(),
            )
        } else {
            fail(format!("could not start `{}`: {e}", inv.argv[0]))
        }
    })?;
    job.agent_pid = Some(child.id());
    save(ctx.rt, job, found);
    let ended = exec::supervise(
        &mut child,
        Some(start + Duration::from_secs(h.timeout_s)),
        &|| ctx.cancelled(),
        GRACE,
    )
    .map_err(|e| fail(format!("waiting for the agent: {e}")))?;
    found.duration_s = Some(start.elapsed().as_secs_f64());
    job.agent_pid = None;
    save(ctx.rt, job, found);
    let output = std::fs::read(&log).unwrap_or_default();
    found.usage = usage::parse(&h.usage, &String::from_utf8_lossy(&output));
    match ended {
        Ended::Exited(Some(0)) => Ok(None),
        Ended::Exited(Some(c)) => Err(fail(format!("agent exited with code {c}"))),
        Ended::Exited(None) => Err(fail("agent was killed by a signal")),
        Ended::TimedOut => Err(fail(format!("agent timed out after {}s", h.timeout_s))),
        Ended::Cancelled => Err(Stop::Cancelled),
    }
}

/// The agent's extra variables: the job's (a shared build cache) unless the
/// worker is sandboxed, since only its profile knows what a sandbox can
/// reach; then the profile's own `env`, which wins.
fn agent_env(job: &Job, h: &Harness, profile: &[(String, String)]) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = if h.sandboxed() {
        Vec::new()
    } else {
        job.env
            .iter()
            .filter(|(k, _)| !profile.iter().any(|(p, _)| p == *k))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    };
    env.extend(profile.iter().cloned());
    env
}

fn snapshot(ctx: &Ctx<'_>, job: &Job, found: &mut Found) -> Result<Option<Stop>, Stop> {
    let root = &ctx.rt.root;
    let ws = ctx.rt.native(&job.workspace).display().to_string();
    tool(root, &["jj", "-R", &ws, "util", "snapshot"])?;
    let read = || -> Result<(String, String, String), Stop> {
        let out = tool(
            root,
            &[
                "jj",
                "-R",
                &ws,
                "--ignore-working-copy",
                "log",
                "--no-graph",
                "-r",
                "@",
                "-T",
                "commit_id ++ \" \" ++ change_id ++ \"\\n\" ++ description",
            ],
        )?;
        let (first, desc) = out.split_once('\n').unwrap_or((out.as_str(), ""));
        let (commit, change) = first
            .split_once(' ')
            .ok_or_else(|| fail(format!("unexpected jj output: {first}")))?;
        Ok((commit.to_owned(), change.to_owned(), desc.trim().to_owned()))
    };
    let (mut commit, mut change_id, desc) = read()?;
    let wanted = description(job);
    if desc != wanted {
        // The agent changed it; describing rewrites the commit (same tree).
        tool(root, &["jj", "-R", &ws, "describe", "-m", &wanted])?;
        (commit, change_id, _) = read()?;
    }
    let tree = tree_of(root, &commit)?;
    let base = job.base.clone().unwrap_or_default();
    // Compare trees, not jj's `empty`: an agent that committed itself
    // leaves `@` empty with the work in `@-` (jobs-spike §1).
    let revised = job.spec.revise.as_ref().map(|r| r.tree.as_str());
    if tree == tree_of(root, &base)? || revised == Some(tree.as_str()) {
        return Ok(Some(Stop::NoChange));
    }
    found.candidate = Some(Candidate {
        tree,
        commit,
        change_id,
    });
    Ok(None)
}

fn record(ctx: &Ctx<'_>, job: &mut Job, found: &mut Found) -> Result<Option<Stop>, Stop> {
    let Some(c) = found.candidate.clone() else {
        return Err(fail("no candidate"));
    };
    let issue = job.issue.clone().ok_or_else(|| fail("no issue"))?;
    let store = ledger::store::Store::discover_from(&ctx.rt.root)
        .map_err(|e| fail(format!("ledger: {e}")))?;
    let model = found
        .usage
        .model
        .clone()
        .unwrap_or_else(|| job.model.clone());
    let mut entries = vec![
        format!("harness={}", job.harness.key.clone().unwrap_or_default()),
        format!("model={model}"),
        format!("base={}", job.base.clone().unwrap_or_default()),
    ];
    entries.extend(
        found
            .usage
            .meta()
            .into_iter()
            .map(|(k, v)| format!("{k}={v}")),
    );
    if let Some(d) = found.duration_s {
        entries.push(format!("duration_s={}", usage::decimal(d)));
    }
    entries.push(format!(
        "prompt=@{}",
        ctx.rt.file(&job.id, "prompt.md").display()
    ));
    entries.push(format!("job={}", job.id));
    if let Some(r) = &job.spec.revise {
        entries.push(format!("revises={}", r.tree));
    }
    let meta = entries
        .iter()
        .map(|e| e.parse::<ledger::cli::MetaArg>())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| fail(format!("ledger meta: {e}")))?;
    let group = format!("bug:{}", issue.short);
    let args = ledger::cli::RecordArgs {
        candidate: c.commit.clone(),
        change_id: Some(c.change_id.clone()),
        group: Some(group.clone()),
        meta: ledger::cli::MetaArgs { entries: meta },
    };
    let out =
        ledger::commands::record(&store, &args).map_err(|e| fail(format!("ledger record: {e}")))?;
    for w in out.warnings {
        (ctx.progress)("ledger", &w.message);
        found.warnings.push(format!("ledger record: {}", w.message));
    }
    event(
        ctx.rt,
        found,
        EventKind::CandidateRecorded {
            job: job.id.clone(),
            tree: c.tree,
            group,
        },
    );
    Ok(None)
}

/// `gates run --format json` output (docs/gates-spec.md, "Runner").
#[derive(Debug, Deserialize)]
struct GatesReport {
    v: u32,
    passed: bool,
    gates: Vec<GateEntry>,
}

#[derive(Debug, Deserialize)]
struct GateEntry {
    name: String,
    outcome: String,
}

fn tail(path: &Path, lines: usize) -> String {
    let text = String::from_utf8_lossy(&std::fs::read(path).unwrap_or_default()).into_owned();
    let all: Vec<&str> = text.trim_end().lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

fn gating(ctx: &Ctx<'_>, job: &mut Job, found: &mut Found) -> Result<Option<Stop>, Stop> {
    let Some(c) = found.candidate.clone() else {
        return Err(fail("no candidate"));
    };
    let log = ctx.rt.file(&job.id, "out.log");
    let report_path = ctx.rt.file(&job.id, "gates.json");
    let _ = std::fs::remove_file(&report_path);
    let mut argv = exec::argv(&[
        "gates",
        "run",
        "--cand",
        &c.tree,
        "--workspace",
        &ctx.rt.native(&job.workspace).display().to_string(),
    ]);
    if let Some(p) = &job.spec.policy {
        argv.extend(["--policy".to_owned(), p.clone()]);
    }
    argv.extend(["--format".to_owned(), "json".to_owned()]);
    log_marker(&log, &format!("gates: {}", exec::display(&argv)));
    let env: Vec<(String, String)> = job.env.clone().into_iter().collect();
    let mut child = exec::spawn_supervised(&Spawn {
        dir: &ctx.rt.root,
        argv: &argv,
        env: &env,
        env_remove: &[],
        env_keep: &[],
        stdin: None,
        stdout: &report_path,
        stderr: &log,
        tree: Some(&crate::proc::child_name(&job.id)),
    })
    .map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            fail(
                "`gates` is not installed: the gating stage runs `gates run` \
                 (docs/gates-spec.md); install it or point ATELIER_GATES at it",
            )
        } else {
            fail(format!("could not start `gates`: {e}"))
        }
    })?;
    let ended = exec::supervise(&mut child, None, &|| ctx.cancelled(), GRACE)
        .map_err(|e| fail(format!("waiting for gates: {e}")))?;
    let code = match ended {
        Ended::Cancelled => return Err(Stop::Cancelled),
        Ended::TimedOut => return Err(fail("gates timed out")),
        Ended::Exited(code) => code,
    };
    if !matches!(code, Some(0 | 1)) {
        return Err(fail(format!(
            "gates error ({}): {}",
            code.map_or_else(|| "killed by a signal".to_owned(), |c| format!("exit {c}")),
            tail(&log, 5)
        )));
    }
    let text = std::fs::read_to_string(&report_path).unwrap_or_default();
    let report: GatesReport = serde_json::from_str(&text)
        .map_err(|e| fail(format!("gates printed invalid JSON ({e}): {}", text.trim())))?;
    if report.v != 1 {
        return Err(fail(format!("gates JSON version {} is not 1", report.v)));
    }
    if report.passed != (code == Some(0)) {
        return Err(fail(format!(
            "gates exit code {code:?} disagrees with \"passed\": {}",
            report.passed
        )));
    }
    found.gates = Some(GatesSummary {
        passed: report.passed,
        exit: code,
        failed: report
            .gates
            .iter()
            .filter(|g| matches!(g.outcome.as_str(), "failed" | "timeout" | "error"))
            .map(|g| g.name.clone())
            .collect(),
    });
    Ok(Some(Stop::Gates(report.passed)))
}

/// The review stage (docs/review-spec.md §4, §4.2): the issue waits for a
/// decision (`state:review`), the verdict goes to `result.json`, and in
/// `auto` mode with an `auto` verdict the rule lands the candidate.
/// Problems are warnings: the candidate passed its gates either way.
fn review(ctx: &Ctx<'_>, job: &Job, found: &mut Found) {
    use crate::review::{decide, describe, find, queue::Review};
    let root = &ctx.rt.root;
    let Some(c) = found.candidate.clone() else {
        return;
    };
    if let Some(issue) = &job.issue {
        let api = doctor::issues_api(root);
        let r = api
            .load()
            .and_then(|g| api.set_state(&g, &issue.id, Some(issues::model::State::Review)));
        match r {
            // `finish` must not clear the label again.
            Ok(_) => found.issue_started = false,
            Err(e) => found
                .warnings
                .push(format!("issues review {}: {e}", issue.short)),
        }
    }
    let open = || {
        Review::open(root).and_then(|r| {
            let tree = find(&r, &c.tree)?;
            let item = describe(&r, root, &tree)?;
            let policy = decide::policy_of(&r, &item);
            Ok((item, policy))
        })
    };
    let mut item = open();
    // The reviewer pass, when the base's policy asks for one: its answer
    // is a fact the rule reads, so the item is described again after it.
    if let Ok((_, policy)) = &item
        && policy.reviewer.enabled
        && let Some(detail) = &found.detail
    {
        (ctx.progress)("stage", "review: reviewer pass");
        let report = super::reviewer::run(ctx, job, detail, &c.commit, &c.tree, &policy.reviewer);
        if let Some(m) = &report.message {
            found.warnings.push(format!("reviewer: {m}"));
        }
        found.reviewer = Some(report);
        item = open();
    }
    let item = match item.map(|(i, _)| i) {
        Ok(i) => i,
        Err(e) => {
            found.warnings.push(format!("review: {e}"));
            return;
        }
    };
    if let Some(p) = &item.policy_problem {
        found.warnings.push(format!("review policy: {p}"));
    }
    let mut summary = ReviewSummary {
        mode: item.mode.as_str().to_owned(),
        verdict: item.rule.as_ref().map(|j| j.verdict.as_str().to_owned()),
        reasons: item.rule.as_ref().map_or_default(|j| j.reasons.clone()),
        landed: false,
        commit: None,
        not_landed: None,
    };
    if decide::rule_may_land(&item) {
        (ctx.progress)("stage", "review: the rule lands it");
        match decide::land(
            root,
            &c.tree,
            decide::DecidedBy::Rule,
            None,
            !job.spec.no_install,
        ) {
            Ok(l) => {
                summary.landed = true;
                summary.commit = Some(l.commit);
                found
                    .warnings
                    .extend(l.warnings.into_iter().map(|w| format!("land: {w}")));
            }
            Err(e) => summary.not_landed = Some(format!("{}: {e}", e.kind())),
        }
    }
    found.review = Some(summary);
}

fn summary(outcome: Outcome, stage: Stage, reason: Option<&str>, found: &Found) -> String {
    match outcome {
        Outcome::Landed => format!(
            "landed {} as {}",
            found
                .candidate
                .as_ref()
                .map_or("-", |c| cliout::short(&c.tree)),
            found
                .review
                .as_ref()
                .and_then(|r| r.commit.as_deref())
                .map_or("-", cliout::short)
        ),
        Outcome::GatesPassed => format!(
            "gates passed on {}",
            found
                .candidate
                .as_ref()
                .map_or("-", |c| cliout::short(&c.tree))
        ),
        Outcome::GatesFailed => format!(
            "gates failed: {}",
            found
                .gates
                .as_ref()
                .map_or_else(String::new, |g| g.failed.join(", "))
        ),
        Outcome::NoChange => "the agent changed nothing".to_owned(),
        Outcome::Failed => format!("failed at {}: {}", stage.as_str(), reason.unwrap_or("?")),
        Outcome::Cancelled => format!("cancelled at {}", stage.as_str()),
    }
}

/// Stop the issue, remove the workspace unless kept, write `result.json`
/// and mark the job finished. Also used for jobs whose process is gone
/// (`cancel`, `jobs clean`).
pub fn finish(
    rt: &Runtime,
    job: &mut Job,
    found: &mut Found,
    stage: Stage,
    outcome: Outcome,
    reason: Option<String>,
) -> JobResult {
    begin(rt, job, found, Stage::Finish);
    let root = &rt.root;
    if found.issue_started
        && let Some(issue) = &job.issue
    {
        let api = doctor::issues_api(root);
        let r = api.load().and_then(|g| api.set_doing(&g, &issue.id, false));
        if let Err(e) = r {
            found
                .warnings
                .push(format!("issues stop {}: {e}", issue.short));
        }
    }
    let ws = rt.native(&job.workspace);
    let keep = job.spec.keep_workspace || outcome == Outcome::Failed || !found.workspace_made;
    if !keep {
        if let Err(e) =
            Runner::new().run(root, &exec::argv(&["jj", "workspace", "forget", &job.id]))
        {
            found.warnings.push(format!("jj workspace forget: {e}"));
        }
        if ws.exists()
            && let Err(e) = std::fs::remove_dir_all(&ws)
        {
            found
                .warnings
                .push(format!("removing {}: {e}", ws.display()));
        }
    }
    let result = JobResult {
        v: super::spec::V,
        job: job.id.clone(),
        outcome,
        stage,
        summary: summary(outcome, stage, reason.as_deref(), found),
        reason,
        issue: job.issue.as_ref().map(|i| i.short.clone()),
        candidate: found.candidate.clone(),
        base: job.base.clone(),
        harness: job.harness.key.clone(),
        model: found
            .usage
            .model
            .clone()
            .unwrap_or_else(|| job.model.clone()),
        usage: found.usage.clone(),
        final_message: found.usage.final_message.clone(),
        permission_denials: found.usage.denials.clone(),
        duration_s: found.duration_s,
        gates: found.gates.clone(),
        review: found.review.clone(),
        reviewer: found.reviewer.clone(),
        workspace: WorkspaceInfo {
            path: job.workspace.clone(),
            kept: ws.exists(),
        },
        warnings: found.warnings.clone(),
        finished: now(),
    };
    if let Err(e) = rt.save_result(&result) {
        found.warnings.push(format!("writing result.json: {e}"));
    }
    job.status = Status::Finished;
    job.outcome = Some(outcome);
    job.agent_pid = None;
    end(rt, job, found, true, None);
    event(
        rt,
        found,
        EventKind::JobFinished {
            job: job.id.clone(),
            outcome,
            stage,
            tree: result.candidate.as_ref().map(|c| c.tree.clone()),
            message: result.reason.clone(),
        },
    );
    result
}

/// Finish a job whose process is gone (killed, crashed, lost). The caller
/// holds the job's lock. The issue is stopped if the job got that far.
pub fn abandon(rt: &Runtime, job: &mut Job, outcome: Outcome, reason: &str) -> JobResult {
    let mut found = Found {
        // `issues start` is the last step of `prepare`; stopping is idempotent.
        issue_started: job.issue.is_some() && job.stage > Stage::Prepare,
        workspace_made: rt.native(&job.workspace).exists(),
        ..Found::default()
    };
    let stage = job.stage;
    finish(rt, job, &mut found, stage, outcome, Some(reason.to_owned()))
}
