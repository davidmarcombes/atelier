//! Command-line interface (docs/atelier-spec.md, "Commands").

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use clap::{Args, Parser, Subcommand};
use cliout::{Format, nonempty, opt, push};
use serde::Serialize;

use crate::doctor::{self, Check, Level};
use crate::exec::{self, Runner};
use crate::plan::{self, Inputs, Plan, Status};
use crate::profile::{self, Profiles};
use crate::sync;
use crate::tools;
use crate::{Error, Result};

#[derive(Debug, Parser)]
#[command(
    name = "atelier",
    version,
    about = "Project-level chores for atelier workshops",
    disable_help_subcommand = true,
    after_help = "Examples (more in `atelier <command> --help`):
  atelier status
  atelier run a1b2c3d --harness claude-code-default --detach"
)]
pub struct Cli {
    #[command(flatten)]
    pub format: cliout::FormatArgs,
    /// Print the plan and change nothing.
    #[arg(long, global = true)]
    pub dry_run: bool,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Make this machine ready: install tools, set the machine id and the
    /// default harness, check the harness.
    #[command(after_help = "Examples:
  atelier setup --machine-id desk --harness claude-code-default
  atelier setup --model opus
  atelier setup --dry-run")]
    Setup(SetupArgs),
    /// Make a directory workshop-ready (new or existing project).
    #[command(after_help = "Examples:
  atelier init --repo ../shop --stack rust --machine-id laptop
  atelier init --dry-run
  atelier init --stack python --machine-id laptop -- --package")]
    Init(InitArgs),
    /// Check tools, the repository and stack profiles.
    #[command(after_help = "Examples:
  atelier doctor
  atelier doctor --profiles
  atelier doctor --repo ../shop")]
    Doctor(DoctorArgs),
    /// Fetch and push code, issues and the ledger, in a fixed order.
    #[command(after_help = "Examples:
  atelier sync
  atelier sync --no-push
  atelier sync --remote backup")]
    Sync(SyncArgs),
    /// Run an agent on an issue in a fresh workspace, then record and gate its work.
    #[command(after_help = "Examples:
  atelier run a1b2c3d --harness claude-code-default
  atelier run a1b2c3d --model opus --detach
  atelier run a1b2c3d --prompt-file notes.md --keep-workspace")]
    Run(RunArgs),
    /// List running jobs (or all), or clean finished ones.
    #[command(after_help = "Examples:
  atelier jobs
  atelier jobs --all --issue a1b2c3d
  atelier jobs clean --older-than 7d")]
    Jobs(JobsArgs),
    /// Wait for jobs; the exit code says how they ended.
    #[command(after_help = "Examples:
  atelier wait 20261218-093002-k3f9
  atelier wait --any --timeout 600
  atelier wait --all")]
    Wait(WaitArgs),
    /// Print or follow a job's agent and gates output.
    #[command(after_help = "Examples:
  atelier logs k3f9
  atelier logs k3f9 --tail 40
  atelier logs k3f9 -f")]
    Logs(LogsArgs),
    /// Cancel a running job.
    #[command(after_help = "Examples:
  atelier cancel k3f9")]
    Cancel(CancelArgs),
    /// Ready issues, running jobs, recent results and warnings, in brief.
    #[command(after_help = "Examples:
  atelier status
  atelier status --since 2026-12-01
  atelier status --json")]
    Status(StatusArgs),
    /// Candidates waiting for a human decision, and the review policy.
    #[command(after_help = "Examples:
  atelier review
  atelier review show 4b825dc
  atelier review stats --since 2026-12-01
  atelier review check")]
    Review(ReviewArgs),
    /// Approve a candidate: put it on the target bookmark (rebasing and
    /// re-gating it if the bookmark moved), promote it, close its issue.
    #[command(after_help = "Examples:
  atelier land 4b825dc
  atelier land 4b825dc --reason \"reviewed the parser change\"
  atelier land 4b825dc --no-install")]
    Land(LandArgs),
    /// Reject a candidate: delete it with a reason, which goes to the issue
    /// so the next job sees it; the issue is ready again.
    #[command(after_help = "Examples:
  atelier reject 4b825dc --reason \"fixes the symptom, not the parser\"")]
    Reject(RejectArgs),
    /// Reject a candidate and start a job that continues from it, with the
    /// reason in its prompt.
    #[command(after_help = "Examples:
  atelier revise 4b825dc --reason \"also handle CRLF\"
  atelier revise 4b825dc --reason \"add a test\" --detach")]
    Revise(ReviseArgs),
    /// Run ready issues one at a time, each from the current base tip, until
    /// a candidate waits for review, a job fails, or nothing is ready.
    #[command(after_help = "Examples:
  atelier drain
  atelier drain --limit 3
  atelier drain --harness claude-code-default --model opus")]
    Drain(DrainArgs),
    /// Run a job created by `run --detach` (internal).
    #[command(name = "__job-exec", hide = true)]
    JobExec(JobExecArgs),
    /// Send Ctrl-Break to a detached job's console (internal, Windows).
    #[command(name = "__ctrl-break", hide = true)]
    CtrlBreak(CtrlBreakArgs),
}

#[derive(Debug, Args)]
pub struct RunArgs {
    /// Issue id (or unique prefix).
    pub issue: String,
    /// Harness profile (default: jobs.harness in .atelier/project.toml, else in the user config).
    #[arg(long)]
    pub harness: Option<String>,
    /// Model (default: jobs.model in the user config for its harness, else the harness's `default_model`).
    #[arg(long)]
    pub model: Option<String>,
    /// Revision to start from (default: jobs.base in project.toml, else main).
    #[arg(long)]
    pub base: Option<String>,
    /// File appended to the rendered prompt.
    #[arg(long)]
    pub prompt_file: Option<PathBuf>,
    /// Gate policy, passed to `gates run --policy`.
    #[arg(long)]
    pub policy: Option<String>,
    /// Print the job id and run in the background.
    #[arg(long)]
    pub detach: bool,
    /// Keep the workspace after the job (failed jobs always keep it).
    #[arg(long)]
    pub keep_workspace: bool,
    /// Don't run the install step (`[install]` in .atelier/project.toml) after a land.
    #[arg(long)]
    pub no_install: bool,
    #[arg(long)]
    pub repo: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct DrainArgs {
    /// Run at most N jobs.
    #[arg(long, value_name = "N")]
    pub limit: Option<usize>,
    /// Harness profile (default: jobs.harness in .atelier/project.toml, else in the user config).
    #[arg(long)]
    pub harness: Option<String>,
    /// Model (default: jobs.model in the user config for its harness, else the harness's `default_model`).
    #[arg(long)]
    pub model: Option<String>,
    /// Gate policy, passed to `gates run --policy`.
    #[arg(long)]
    pub policy: Option<String>,
    /// Don't run the install step (`[install]` in .atelier/project.toml) after a land.
    #[arg(long)]
    pub no_install: bool,
    #[arg(long)]
    pub repo: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct LandArgs {
    /// Candidate: tree id (or a unique prefix), or a revision.
    pub candidate: String,
    /// Why, recorded with the decision.
    #[arg(long)]
    pub reason: Option<String>,
    /// Don't run the install step (`[install]` in .atelier/project.toml) after a land.
    #[arg(long)]
    pub no_install: bool,
    #[arg(long)]
    pub repo: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct RejectArgs {
    /// Candidate: tree id (or a unique prefix), or a revision.
    pub candidate: String,
    /// Why (required): recorded, and added to the issue for the next job.
    #[arg(long)]
    pub reason: String,
    #[arg(long)]
    pub repo: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct ReviseArgs {
    /// Candidate: tree id (or a unique prefix), or a revision.
    pub candidate: String,
    /// What to change (required): recorded, and added to the issue, so the
    /// revision job's prompt has it.
    #[arg(long)]
    pub reason: String,
    /// Harness profile (default: jobs.harness in .atelier/project.toml, else in the user config).
    #[arg(long)]
    pub harness: Option<String>,
    /// Model (default: jobs.model in the user config for its harness, else the harness's `default_model`).
    #[arg(long)]
    pub model: Option<String>,
    /// File appended to the rendered prompt.
    #[arg(long)]
    pub prompt_file: Option<PathBuf>,
    /// Gate policy, passed to `gates run --policy`.
    #[arg(long)]
    pub policy: Option<String>,
    /// Print the job id and run in the background.
    #[arg(long)]
    pub detach: bool,
    /// Keep the workspace after the job.
    #[arg(long)]
    pub keep_workspace: bool,
    /// Don't run the install step (`[install]` in .atelier/project.toml) after a land.
    #[arg(long)]
    pub no_install: bool,
    #[arg(long)]
    pub repo: Option<PathBuf>,
}

#[derive(Debug, Args)]
#[command(args_conflicts_with_subcommands = true)]
pub struct ReviewArgs {
    /// Only this group (`bug:<issue>`).
    #[arg(long)]
    pub group: Option<String>,
    #[arg(long)]
    pub repo: Option<PathBuf>,
    #[command(subcommand)]
    pub action: Option<ReviewAction>,
}

#[derive(Debug, Subcommand)]
pub enum ReviewAction {
    /// One candidate: diff stat, gates, the rule's verdict and reasons, marks.
    #[command(after_help = "Examples:
  atelier review show 4b825dc
  atelier review show @-")]
    Show(ReviewShowArgs),
    /// Delete the candidates marked for delete (lists them without --yes).
    #[command(after_help = "Examples:
  atelier review prune
  atelier review prune --mark failed --yes")]
    Prune(ReviewPruneArgs),
    /// How often the rule and humans agree (shadow mode's evidence).
    #[command(after_help = "Examples:
  atelier review stats
  atelier review stats --since 2026-12-01")]
    Stats(ReviewStatsArgs),
    /// Validate a review policy (`.atelier/review.toml`); exit 1 on problems.
    #[command(after_help = "Examples:
  atelier review check
  atelier review check --file new-review.toml")]
    Check(ReviewCheckArgs),
    /// Print the JSON Schema of `review.toml`.
    #[command(after_help = "Examples:
  atelier review schema > docs/review.schema.json")]
    Schema,
}

#[derive(Debug, Args)]
pub struct ReviewShowArgs {
    /// Candidate: tree id (or a unique prefix), or a revision.
    pub candidate: String,
    #[arg(long)]
    pub repo: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct ReviewPruneArgs {
    /// Only candidates with this mark (`failed`, `stale-gates`, `conflict`).
    #[arg(long)]
    pub mark: Option<String>,
    /// Delete them; without it, only list them.
    #[arg(long)]
    pub yes: bool,
    #[arg(long)]
    pub repo: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct ReviewStatsArgs {
    /// Decisions at or after this time (`YYYY-MM-DD` or RFC 3339, UTC).
    #[arg(long, value_name = "DATE")]
    pub since: Option<String>,
    #[arg(long)]
    pub repo: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct ReviewCheckArgs {
    /// The file to check, relative to the repository root.
    #[arg(long, default_value = crate::review::format::FILE)]
    pub file: PathBuf,
    #[arg(long)]
    pub repo: Option<PathBuf>,
}

#[derive(Debug, Args)]
#[command(args_conflicts_with_subcommands = true)]
pub struct JobsArgs {
    /// Also finished jobs.
    #[arg(long)]
    pub all: bool,
    /// Only jobs for this issue (short id or prefix).
    #[arg(long)]
    pub issue: Option<String>,
    #[arg(long)]
    pub repo: Option<PathBuf>,
    #[command(subcommand)]
    pub action: Option<JobsAction>,
}

#[derive(Debug, Subcommand)]
pub enum JobsAction {
    /// Remove finished job directories, lost jobs and leftover workspaces.
    #[command(after_help = "Examples:
  atelier jobs clean
  atelier jobs clean --older-than 7d")]
    Clean(CleanArgs),
}

#[derive(Debug, Args)]
pub struct CleanArgs {
    /// Keep finished jobs younger than this (30m, 12h, 7d; default 0).
    #[arg(long, default_value = "0", value_parser = crate::jobs::parse_age)]
    pub older_than: std::time::Duration,
    #[arg(long)]
    pub repo: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct WaitArgs {
    /// Jobs to wait for (default: every running job).
    pub jobs: Vec<String>,
    /// Return when one of them is done.
    #[arg(long, conflicts_with = "all")]
    pub any: bool,
    /// Return when all are done (the default).
    #[arg(long)]
    pub all: bool,
    /// Give up after this many seconds (exit 124).
    #[arg(long)]
    pub timeout: Option<f64>,
    #[arg(long)]
    pub repo: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct LogsArgs {
    pub job: String,
    /// Only the last N lines.
    #[arg(long)]
    pub tail: Option<usize>,
    /// Keep printing until the job is done.
    #[arg(short = 'f', long)]
    pub follow: bool,
    #[arg(long)]
    pub repo: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct CancelArgs {
    pub job: String,
    #[arg(long)]
    pub repo: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct StatusArgs {
    /// Count costs from this time on (`YYYY-MM-DD` or RFC 3339, UTC).
    #[arg(long, value_name = "DATE")]
    pub since: Option<String>,
    #[arg(long)]
    pub repo: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct CtrlBreakArgs {
    pub pid: u32,
}

#[derive(Debug, Args)]
pub struct JobExecArgs {
    pub id: String,
    #[arg(long)]
    pub repo: PathBuf,
}

#[derive(Debug, Args)]
pub struct InitArgs {
    /// Project directory (default: the current directory). Created if missing.
    #[arg(long)]
    pub repo: Option<PathBuf>,
    /// Stack profile; required for a new project, detected otherwise.
    #[arg(long)]
    pub stack: Option<String>,
    /// Project name for the templates (default: the directory name).
    #[arg(long)]
    pub name: Option<String>,
    /// This machine's ledger id ([a-z0-9-], 1-64 chars) (default: `machine_id` in the user config).
    #[arg(long, env = "ATELIER_MACHINE_ID", value_parser = machine_id)]
    pub machine_id: Option<String>,
    /// Extra arguments for the stack's init command (new projects only).
    #[arg(last = true)]
    pub extra: Vec<String>,
}

#[derive(Debug, Args)]
pub struct SetupArgs {
    /// This machine's ledger id ([a-z0-9-], 1-64 chars), saved for `atelier init`.
    #[arg(long, value_parser = machine_id)]
    pub machine_id: Option<String>,
    /// Default harness profile for `atelier run`.
    #[arg(long)]
    pub harness: Option<String>,
    /// Default model, used with that harness.
    #[arg(long)]
    pub model: Option<String>,
    /// Don't install missing tools with mise; only report them.
    #[arg(long)]
    pub no_install: bool,
}

#[derive(Debug, Args)]
pub struct DoctorArgs {
    /// Repository to check (default: the one containing the current directory).
    #[arg(long)]
    pub repo: Option<PathBuf>,
    /// Check every stack profile's init flags, not only the one in use.
    #[arg(long)]
    pub profiles: bool,
}

#[derive(Debug, Args)]
pub struct SyncArgs {
    /// Repository to sync (default: the one containing the current directory).
    #[arg(long)]
    pub repo: Option<PathBuf>,
    #[arg(long, default_value = "origin")]
    pub remote: String,
    /// Fetch and sync the ledger, but push neither issues nor code.
    #[arg(long)]
    pub no_push: bool,
}

fn machine_id(s: &str) -> std::result::Result<String, String> {
    s.parse::<ledger::event::MachineId>()
        .map(|m| m.to_string())
        .map_err(|e| e.to_string())
}

/// What a command printed, and its exit code.
#[derive(Debug)]
pub struct Output {
    pub json: serde_json::Value,
    pub human: String,
    /// Compact lines, each ending in a newline (docs/atelier-spec.md §1).
    pub compact: String,
    /// `(class, message)`: stderr lines in compact output (already in `human`
    /// and `json`).
    pub warnings: Vec<(&'static str, String)>,
    pub code: i32,
}

/// The result of a run: a report (when there is one) and an error.
#[derive(Debug)]
pub struct Outcome {
    pub output: Option<Output>,
    pub error: Option<Error>,
}

impl Outcome {
    fn ok(output: Output) -> Outcome {
        Outcome {
            output: Some(output),
            error: None,
        }
    }

    fn err(error: Error) -> Outcome {
        Outcome {
            output: None,
            error: Some(error),
        }
    }

    pub fn exit_code(&self) -> i32 {
        match (&self.error, &self.output) {
            (Some(e), _) => e.exit_code(),
            (None, Some(o)) => o.code,
            (None, None) => 0,
        }
    }

    /// What to print on stdout and on stderr.
    pub fn render(&self, format: Format) -> (String, String) {
        if format == Format::Json {
            let mut doc = self
                .output
                .as_ref()
                .map_or_else(|| serde_json::json!({}), |o| o.json.clone());
            if let Some(e) = &self.error
                && let Some(map) = doc.as_object_mut()
            {
                map.insert(
                    "error".into(),
                    serde_json::json!({
                        "kind": e.kind(),
                        "message": e.to_string(),
                        "hint": e.hint(),
                        "exit": e.exit_code(),
                    }),
                );
            }
            (format!("{doc}\n"), String::new())
        } else if format == Format::Compact {
            let out = self
                .output
                .as_ref()
                .map_or_else(String::new, |o| o.compact.clone());
            let mut err = String::new();
            for (class, w) in self.output.iter().flat_map(|o| &o.warnings) {
                err.push_str(&cliout::warning_line(class, w));
                err.push('\n');
            }
            if let Some(e) = &self.error {
                let message = format!("{e}; fix: {}", e.hint());
                err.push_str(&cliout::error_line(e.kind(), &message));
                err.push('\n');
            }
            (out, err)
        } else {
            let out = self
                .output
                .as_ref()
                .map_or_else(String::new, |o| o.human.clone());
            let err = self.error.as_ref().map_or_else(String::new, |e| {
                format!("atelier: {e}\n  fix: {}\n", e.hint())
            });
            (out, err)
        }
    }
}

fn to_json<T: Serialize>(v: &T) -> serde_json::Value {
    serde_json::to_value(v).unwrap_or(serde_json::Value::Null)
}

fn current_dir() -> Result<PathBuf> {
    std::env::current_dir().map_err(|source| Error::Io {
        context: "reading the current directory".into(),
        source,
    })
}

fn absolute(p: Option<&Path>) -> Result<PathBuf> {
    let cwd = current_dir()?;
    Ok(match p {
        Some(p) if p.is_absolute() => p.to_path_buf(),
        Some(p) => cwd.join(p),
        None => cwd,
    })
}

impl Cli {
    pub fn run(&self) -> Outcome {
        let changes = match &self.command {
            Command::Run(_) => Some("run"),
            Command::Cancel(_) => Some("cancel"),
            Command::Land(_) => Some("land"),
            Command::Reject(_) => Some("reject"),
            Command::Revise(_) => Some("revise"),
            Command::Drain(_) => Some("drain"),
            Command::Review(ReviewArgs {
                action: Some(ReviewAction::Prune(_)),
                ..
            }) => Some("review prune"),
            Command::Jobs(JobsArgs {
                action: Some(JobsAction::Clean(_)),
                ..
            }) => Some("jobs clean"),
            _ => None,
        };
        if self.dry_run
            && let Some(cmd) = changes
        {
            return Outcome::err(Error::Environment(format!(
                "`{cmd}` has no --dry-run; it would change things"
            )));
        }
        match &self.command {
            Command::Setup(a) => match self.setup(a) {
                Ok(o) => Outcome::ok(o),
                Err(e) => Outcome::err(e),
            },
            Command::Init(a) => self.init(a),
            Command::Doctor(a) => match self.doctor(a) {
                Ok(o) => Outcome::ok(o),
                Err(e) => Outcome::err(e),
            },
            Command::Sync(a) => self.sync(a),
            Command::Run(a) => self.run_job(a.repo.as_deref(), a.detach, |_| {
                Ok(crate::jobs::Request {
                    issue: a.issue.clone(),
                    harness: a.harness.clone(),
                    model: a.model.clone(),
                    base: a.base.clone(),
                    prompt_file: a.prompt_file.clone(),
                    policy: a.policy.clone(),
                    keep_workspace: a.keep_workspace,
                    detach: a.detach,
                    revise: None,
                    no_install: a.no_install,
                })
            }),
            Command::Jobs(a) => wrap(jobs_cmd(a)),
            Command::Wait(a) => wrap(wait(a)),
            Command::Logs(a) => wrap(logs(a, self.format.resolve())),
            Command::Cancel(a) => wrap(cancel(a)),
            Command::Status(a) => wrap(status(a)),
            Command::Review(a) => wrap(review_cmd(a)),
            Command::Land(a) => wrap(land_cmd(a)),
            Command::Reject(a) => wrap(reject_cmd(a)),
            Command::Revise(a) => self.run_job(a.repo.as_deref(), a.detach, |root| {
                let (rejected, item) =
                    crate::review::decide::reject(root, &a.candidate, &a.reason, "revise")?;
                for w in &rejected.warnings {
                    eprintln!("atelier: warning: {w}");
                }
                let mut req = crate::review::decide::revision_request(root, &item)?;
                req.harness.clone_from(&a.harness);
                req.model.clone_from(&a.model);
                req.prompt_file.clone_from(&a.prompt_file);
                req.policy.clone_from(&a.policy);
                req.keep_workspace = a.keep_workspace;
                req.detach = a.detach;
                req.no_install = a.no_install;
                Ok(req)
            }),
            Command::Drain(a) => wrap(drain_cmd(a, self.format.resolve())),
            Command::CtrlBreak(a) => match crate::proc::ctrl_break(a.pid) {
                Ok(()) => Outcome::ok(Output {
                    json: serde_json::json!({ "sent": a.pid }),
                    human: String::new(),
                    compact: String::new(),
                    warnings: Vec::new(),
                    code: 0,
                }),
                Err(e) => Outcome::err(Error::Environment(format!(
                    "Ctrl-Break to process {}: {e}",
                    a.pid
                ))),
            },
            Command::JobExec(a) => match crate::jobs::exec_detached(&a.repo, &a.id) {
                Ok(r) => Outcome::ok(result_output(&r)),
                Err(e) => Outcome::err(e),
            },
        }
    }

    /// Create a job from the request `make` builds, then run it (or start
    /// it detached).
    fn run_job(
        &self,
        repo: Option<&Path>,
        detach: bool,
        make: impl FnOnce(&Path) -> Result<crate::jobs::Request>,
    ) -> Outcome {
        let format = self.format.resolve();
        let prepared = (|| {
            let root = repo_root(repo)?;
            if detach {
                crate::proc::require("detach", "atelier run --detach")?;
            }
            let req = make(&root)?;
            crate::jobs::create(&root, &req)
        })();
        let (rt, harness, mut job) = match prepared {
            Ok(x) => x,
            Err(e) => return Outcome::err(e),
        };
        let mut warnings = Vec::new();
        // Once per project and harness: every job logs it as an event, and
        // `atelier doctor` lists unsandboxed harnesses.
        if !harness.sandboxed() && rt.first_notice(&format!("unsandboxed-{}", harness.name)) {
            warnings.push((
                "unsandboxed",
                format!(
                    "worker is NOT sandboxed: harness `{}` has an empty sandbox.wrap \
                     (shown once for this project; `atelier doctor` lists it)",
                    harness.name
                ),
            ));
        }
        if detach {
            if let Err(e) = crate::jobs::detach::start(&rt, &job.id) {
                return Outcome::err(e);
            }
            let mut human = format!(
                "started job {}\n  atelier logs -f {0}\n  atelier wait {0}\n",
                job.id
            );
            for (_, w) in &warnings {
                let _ = writeln!(human, "atelier: WARNING: {w}");
            }
            return Outcome::ok(Output {
                json: serde_json::json!({ "job": job.id, "detached": true,
                    "warnings": warnings.iter().map(|(_, w)| w).collect::<Vec<_>>() }),
                human,
                compact: cliout::line(&[job.id.as_str()]) + "\n",
                warnings,
                code: 0,
            });
        }
        let progress = progress_printer(format);
        for (class, w) in &warnings {
            progress(class, w);
        }
        match crate::jobs::execute(&rt, &harness, &mut job, &progress) {
            Ok(r) => {
                let mut out = result_output(&r);
                if format == Format::Json {
                    out.json["warnings"] =
                        serde_json::json!(warnings.iter().map(|(_, w)| w).collect::<Vec<_>>());
                }
                Outcome::ok(out)
            }
            Err(e) => Outcome::err(e),
        }
    }
}

/// Progress of a foreground job on stderr: stages in human output,
/// warnings in human and compact output.
fn progress_printer(format: Format) -> impl Fn(&str, &str) {
    move |class: &str, msg: &str| match format {
        Format::Human if matches!(class, "stage" | "drain") => eprintln!("atelier: [{msg}]"),
        Format::Human => eprintln!("atelier: WARNING: {msg}"),
        Format::Compact if !matches!(class, "stage" | "drain") => {
            eprintln!("{}", cliout::warning_line(class, msg));
        }
        _ => {}
    }
}

fn drain_cmd(a: &DrainArgs, format: Format) -> Result<Output> {
    let root = repo_root(a.repo.as_deref())?;
    let req = crate::jobs::drain::DrainRequest {
        limit: a.limit,
        harness: a.harness.clone(),
        model: a.model.clone(),
        policy: a.policy.clone(),
        no_install: a.no_install,
    };
    let d = crate::jobs::drain::drain(&root, &req, &progress_printer(format))?;
    let mut human = String::new();
    let mut compact = String::new();
    let mut warnings = Vec::new();
    for r in &d.jobs {
        result_human(&mut human, r);
        let mut line = String::new();
        result_line(&mut line, r);
        compact.push_str("job\t");
        compact.push_str(&line);
        warnings.extend(r.warnings.iter().map(|w| ("job", w.clone())));
    }
    let last = d.jobs.last();
    let next = match d.stopped {
        crate::jobs::drain::Stop::Empty => "no ready issue left".to_owned(),
        crate::jobs::drain::Stop::Limit => format!("ran --limit {} jobs", d.jobs.len()),
        crate::jobs::drain::Stop::Review => format!(
            "a candidate waits for review: atelier review show {}",
            last.and_then(|r| r.candidate.as_ref())
                .map_or("-", |c| cliout::short(&c.tree))
        ),
        crate::jobs::drain::Stop::Job => format!(
            "job {} ended {}",
            last.map_or("-", |r| r.job.as_str()),
            last.map_or("-", |r| r.outcome.as_str())
        ),
    };
    let landed = d
        .jobs
        .iter()
        .filter(|r| r.outcome == crate::jobs::spec::Outcome::Landed)
        .count();
    let _ = writeln!(
        human,
        "drain: {} jobs, {landed} landed; stopped: {next}",
        d.jobs.len()
    );
    push(
        &mut compact,
        &[
            "stop",
            d.stopped.as_str(),
            &d.jobs.len().to_string(),
            &landed.to_string(),
        ],
    );
    Ok(Output {
        json: serde_json::json!({
            "jobs": to_json(&d.jobs),
            "stopped": d.stopped,
            "skipped": d.skipped,
        }),
        human,
        compact,
        warnings,
        code: d.exit_code(),
    })
}

fn jobs_cmd(a: &JobsArgs) -> Result<Output> {
    if let Some(JobsAction::Clean(c)) = &a.action {
        let root = repo_root(c.repo.as_deref())?;
        let rt = crate::jobs::store::Runtime::open(&root)?;
        let cleaned = crate::jobs::clean(&rt, c.older_than)?;
        let mut human = String::new();
        let mut compact = String::new();
        for c in &cleaned {
            let _ = writeln!(human, "removed {:<9} {} ({})", c.kind, c.name, c.path);
            push(&mut compact, &[c.kind, c.name.as_str(), c.path.as_str()]);
        }
        if cleaned.is_empty() {
            human.push_str("nothing to clean\n");
        }
        return Ok(Output {
            json: serde_json::json!({ "removed": to_json(&cleaned) }),
            human,
            compact,
            warnings: Vec::new(),
            code: 0,
        });
    }
    let root = repo_root(a.repo.as_deref())?;
    let rt = crate::jobs::store::Runtime::open(&root)?;
    let list: Vec<_> = rt
        .jobs()?
        .iter()
        .map(|j| rt.summary(j))
        .filter(|s| a.all || matches!(s.status, "running" | "lost"))
        .filter(|s| {
            a.issue
                .as_ref()
                .is_none_or(|i| s.issue.starts_with(i.as_str()))
        })
        .collect();
    Ok(Output {
        json: serde_json::json!({ "jobs": to_json(&list) }),
        human: jobs_human(&list),
        compact: jobs_compact(&list),
        warnings: Vec::new(),
        code: 0,
    })
}

impl Cli {
    fn setup(&self, a: &SetupArgs) -> Result<Output> {
        let tools = tools::builtin()?;
        let dir = current_dir()?;
        let req = crate::setup::Request {
            changes: crate::config::Changes {
                machine_id: a.machine_id.clone(),
                tool_dirs: None,
                harness: a.harness.clone(),
                model: a.model.clone(),
            },
            install: !a.no_install,
            dry_run: self.dry_run,
        };
        let mut runner = Runner::new();
        let report = crate::setup::run(&req, &tools, &mut runner, &dir);
        let checks = &report.checks;
        let errors = checks.iter().filter(|c| c.level == Level::Error).count();
        let warnings = checks.iter().filter(|c| c.level == Level::Warn).count();
        let config = report.config.as_ref().map(|p| p.display().to_string());
        Ok(Output {
            json: serde_json::json!({
                "config": config,
                "dry_run": self.dry_run,
                "checks": to_json(checks),
                "errors": errors,
                "warnings": warnings,
            }),
            human: doctor_human(checks, errors, warnings),
            compact: doctor_compact(checks),
            warnings: Vec::new(),
            code: i32::from(errors > 0),
        })
    }

    fn init(&self, a: &InitArgs) -> Outcome {
        let prepared = (|| {
            let profiles = Profiles::load(profile::user_dir().as_deref())?;
            let tools = tools::builtin()?;
            let inputs = Inputs {
                dir: absolute(a.repo.as_deref())?,
                stack: a.stack.clone(),
                name: a.name.clone(),
                machine_id: match &a.machine_id {
                    Some(m) => Some(m.clone()),
                    None => crate::config::read()?.machine_id,
                },
                extra: a.extra.clone(),
            };
            let runner = Runner::new();
            let plan = plan::prepare(&inputs, &profiles, &tools, &runner, self.dry_run)?;
            Ok::<_, Error>((inputs, plan))
        })();
        let (inputs, mut plan) = match prepared {
            Ok(x) => x,
            Err(e) => return Outcome::err(e),
        };
        if self.dry_run {
            plan.next = plan::next_steps(&plan, has_default_harness(&inputs.dir));
            return Outcome::ok(plan_output(&plan, true));
        }
        let mut runner = Runner::new();
        let result = plan::execute(&mut plan, &inputs, &mut runner);
        if result.is_ok() {
            plan.next = plan::next_steps(&plan, has_default_harness(&inputs.dir));
        }
        Outcome {
            output: Some(plan_output(&plan, false)),
            error: result.err(),
        }
    }

    fn doctor(&self, a: &DoctorArgs) -> Result<Output> {
        let profiles = Profiles::load(profile::user_dir().as_deref())?;
        let tools = tools::builtin()?;
        let start = absolute(a.repo.as_deref())?;
        let root = doctor::find_root(&start);
        if a.repo.is_some() && root.is_none() {
            return Err(Error::NotARepo {
                path: start.display().to_string(),
            });
        }
        let dir = root.clone().unwrap_or(start);
        let runner = Runner::new();
        if self.dry_run {
            let mut lines: Vec<String> = tools
                .iter()
                .map(|t| {
                    let mut argv = vec![t.program().to_owned()];
                    argv.extend(t.version.iter().cloned());
                    exec::display(&argv)
                })
                .collect();
            if root.is_some() {
                lines.push("mise trust --show".into());
                lines.push("mise ls --current --json".into());
                lines.push("(library) ledger status, issues init".into());
            }
            let human = format!(
                "atelier doctor is read-only. It would run:\n{}",
                lines.iter().fold(String::new(), |mut s, l| {
                    let _ = writeln!(s, "  {l}");
                    s
                })
            );
            let mut compact = String::new();
            for l in &lines {
                push(&mut compact, &[l.as_str()]);
            }
            return Ok(Output {
                json: serde_json::json!({ "dry_run": true, "commands": lines }),
                human,
                compact,
                warnings: Vec::new(),
                code: 0,
            });
        }
        let mut checks = doctor::machine(&tools, &runner, &dir);
        let harnesses =
            crate::harness::Harnesses::load(root.as_deref(), crate::harness::user_dir().as_deref())
                .ok();
        match crate::config::read() {
            Ok(cfg) => checks.extend(crate::setup::settings(&cfg, harnesses.as_ref())),
            Err(e) => checks.push(
                Check::new("config", crate::config::FILE, Level::Error, e.to_string())
                    .fix("fix or delete the file, then run atelier setup"),
            ),
        }
        checks.extend(doctor::system(
            &tools,
            &runner,
            &dir,
            root.as_deref(),
            harnesses.as_ref(),
        ));
        let mut in_use = Vec::new();
        if let Some(root) = &root {
            checks.extend(doctor::repo(root, &profiles, &runner));
            checks.extend(doctor::project_private_paths(root, harnesses.as_ref()));
            if let Ok(Some(p)) = crate::project::ProjectToml::read(root)
                && let Ok(prof) = profiles.get(&p.stack)
            {
                in_use.push(prof.meta.name.clone());
            }
        }
        for p in profiles.all() {
            if a.profiles || in_use.contains(&p.meta.name) {
                checks.push(doctor::profile_flags(p, &runner, &dir));
            }
        }
        let errors = checks.iter().filter(|c| c.level == Level::Error).count();
        let warnings = checks.iter().filter(|c| c.level == Level::Warn).count();
        Ok(Output {
            json: serde_json::json!({
                "repo": root.map(|r| r.display().to_string()),
                "checks": to_json(&checks),
                "errors": errors,
                "warnings": warnings,
            }),
            human: doctor_human(&checks, errors, warnings),
            compact: doctor_compact(&checks),
            warnings: Vec::new(),
            code: i32::from(errors > 0),
        })
    }

    fn sync(&self, a: &SyncArgs) -> Outcome {
        let start = match absolute(a.repo.as_deref()) {
            Ok(s) => s,
            Err(e) => return Outcome::err(e),
        };
        let Some(root) = doctor::find_root(&start) else {
            return Outcome::err(Error::NotARepo {
                path: start.display().to_string(),
            });
        };
        let (report, error) = if self.dry_run {
            (sync::plan(&a.remote, a.no_push), None)
        } else {
            let mut runner = Runner::new();
            sync::run(&root, &a.remote, a.no_push, &mut runner)
        };
        Outcome {
            output: Some(Output {
                json: serde_json::json!({ "dry_run": self.dry_run, "sync": to_json(&report) }),
                human: sync_human(&report, self.dry_run),
                compact: sync_compact(&report),
                warnings: report
                    .warnings
                    .iter()
                    .map(|w| ("sync", w.clone()))
                    .collect(),
                code: 0,
            }),
            error,
        }
    }
}

fn land_cmd(a: &LandArgs) -> Result<Output> {
    let root = repo_root(a.repo.as_deref())?;
    let l = crate::review::decide::land(
        &root,
        &a.candidate,
        crate::review::decide::DecidedBy::Human,
        a.reason.as_deref(),
        !a.no_install,
    )?;
    Ok(crate::review::landed_output(&l))
}

fn reject_cmd(a: &RejectArgs) -> Result<Output> {
    let root = repo_root(a.repo.as_deref())?;
    let (r, _) = crate::review::decide::reject(&root, &a.candidate, &a.reason, "reject")?;
    Ok(crate::review::rejected_output(&[r]))
}

fn review_cmd(a: &ReviewArgs) -> Result<Output> {
    match &a.action {
        None => crate::review::queue_cmd(&repo_root(a.repo.as_deref())?, a.group.as_deref()),
        Some(ReviewAction::Show(s)) => {
            crate::review::show_cmd(&repo_root(s.repo.as_deref())?, &s.candidate)
        }
        Some(ReviewAction::Prune(p)) => {
            let root = repo_root(p.repo.as_deref())?;
            let (marked, done) = crate::review::decide::prune(&root, p.mark.as_deref(), p.yes)?;
            Ok(crate::review::pruned_output(&marked, &done, p.yes))
        }
        Some(ReviewAction::Stats(s)) => {
            crate::review::stats_cmd(&repo_root(s.repo.as_deref())?, s.since.as_deref())
        }
        Some(ReviewAction::Check(c)) => {
            crate::review::check_cmd(&repo_root(c.repo.as_deref())?, &c.file)
        }
        Some(ReviewAction::Schema) => Ok(crate::review::schema_cmd()),
    }
}

fn wrap(r: Result<Output>) -> Outcome {
    match r {
        Ok(o) => Outcome::ok(o),
        Err(e) => Outcome::err(e),
    }
}

/// The repository containing `repo` (or the current directory).
fn repo_root(repo: Option<&Path>) -> Result<PathBuf> {
    let start = absolute(repo)?;
    doctor::find_root(&start).ok_or_else(|| Error::NotARepo {
        path: start.display().to_string(),
    })
}

// ------------------------------------------------------------------ jobs

use crate::jobs::spec::{JobResult, Shown};
use crate::jobs::store::Summary;

/// `<job> <outcome> <stage> <tree8|-> <issue|-> <summary>`.
fn result_line(out: &mut String, r: &JobResult) {
    push(
        out,
        &[
            r.job.as_str(),
            r.outcome.as_str(),
            r.stage.as_str(),
            opt(r.candidate.as_ref().map(|c| cliout::short(&c.tree))),
            opt(r.issue.as_deref()),
            nonempty(&r.summary),
        ],
    );
}

fn result_human(h: &mut String, r: &JobResult) {
    let _ = writeln!(
        h,
        "job {}: {} (issue {}, {})",
        r.job,
        r.outcome.as_str(),
        r.issue.as_deref().unwrap_or("-"),
        r.summary
    );
    if let Some(c) = &r.candidate {
        let _ = writeln!(
            h,
            "  candidate {} (commit {})",
            cliout::short(&c.tree),
            cliout::short(&c.commit)
        );
    }
    let _ = writeln!(
        h,
        "  harness {}, model {}",
        r.harness.as_deref().unwrap_or("-"),
        r.model
    );
    let u = &r.usage;
    let n = |v: Option<u64>| v.map_or_else(|| "?".to_owned(), |v| v.to_string());
    let _ = writeln!(
        h,
        "  tokens in {} out {} cached {}, turns {}, cost {}, {}",
        n(u.tokens_in),
        n(u.tokens_out),
        n(u.tokens_cached),
        n(u.turns),
        u.cost_usd.map_or_else(
            || "?".to_owned(),
            |c| format!("${}", crate::usage::decimal(c))
        ),
        r.duration_s
            .map_or_else(|| "?s".to_owned(), |d| format!("{d:.0}s")),
    );
    let _ = writeln!(
        h,
        "  workspace {} {}",
        if r.workspace.kept {
            "kept at"
        } else {
            "removed:"
        },
        r.workspace.path
    );
    for w in &r.warnings {
        let _ = writeln!(h, "  warning: {w}");
    }
}

fn result_output(r: &JobResult) -> Output {
    let mut human = String::new();
    result_human(&mut human, r);
    let mut compact = String::new();
    result_line(&mut compact, r);
    Output {
        json: serde_json::json!({ "result": to_json(r) }),
        human,
        compact,
        warnings: r.warnings.iter().map(|w| ("job", w.clone())).collect(),
        code: r.outcome.exit_code(),
    }
}

/// `<id> <issue> <harness> <model> <stage> <elapsed_s> <status>`.
fn jobs_compact(list: &[Summary]) -> String {
    let mut out = String::new();
    for s in list {
        push(
            &mut out,
            &[
                s.id.as_str(),
                s.issue.as_str(),
                s.harness.as_str(),
                s.model.as_str(),
                s.stage.as_str(),
                &s.elapsed_s.to_string(),
                s.status,
            ],
        );
    }
    out
}

fn elapsed(secs: i64) -> String {
    match secs {
        ..60 => format!("{secs}s"),
        60..3600 => format!("{}m{:02}s", secs / 60, secs % 60),
        _ => format!("{}h{:02}m", secs / 3600, (secs % 3600) / 60),
    }
}

fn jobs_human(list: &[Summary]) -> String {
    if list.is_empty() {
        return "no jobs\n".to_owned();
    }
    let mut h = String::new();
    let _ = writeln!(
        h,
        "{:<20} {:<8} {:<9} {:<8} {:<13} harness / model",
        "job", "issue", "stage", "elapsed", "status"
    );
    for s in list {
        let _ = writeln!(
            h,
            "{:<20} {:<8} {:<9} {:<8} {:<13} {} / {}",
            s.id,
            s.issue,
            s.stage.as_str(),
            elapsed(s.elapsed_s),
            s.status,
            s.harness,
            s.model
        );
    }
    h
}

fn wait(a: &WaitArgs) -> Result<Output> {
    let root = repo_root(a.repo.as_deref())?;
    let rt = crate::jobs::store::Runtime::open(&root)?;
    let ids = if a.jobs.is_empty() {
        rt.jobs()?
            .iter()
            .filter(|j| rt.shown(j) == Shown::Running)
            .map(|j| j.id.clone())
            .collect()
    } else {
        a.jobs
            .iter()
            .map(|q| rt.resolve(q))
            .collect::<Result<Vec<_>>>()?
    };
    let timeout = a
        .timeout
        .map(|t| std::time::Duration::from_secs_f64(t.max(0.0)));
    let (waited, timed_out) = crate::jobs::wait(&rt, &ids, a.any, timeout)?;
    let mut human = String::new();
    let mut compact = String::new();
    let mut json = Vec::new();
    for w in &waited {
        if let Some(r) = &w.result {
            result_human(&mut human, r);
            result_line(&mut compact, r);
        } else {
            let issue = w.job.issue.as_ref().map(|i| i.short.as_str());
            let _ = writeln!(
                human,
                "job {}: {} (issue {}, stage {})",
                w.job.id,
                w.shown.label(),
                issue.unwrap_or("-"),
                w.job.stage.as_str()
            );
            push(
                &mut compact,
                &[
                    w.job.id.as_str(),
                    w.shown.label(),
                    w.job.stage.as_str(),
                    "-",
                    opt(issue),
                    "-",
                ],
            );
        }
        json.push(serde_json::json!({
            "job": w.job.id,
            "status": w.shown.label(),
            "result": w.result.as_ref().map(to_json),
        }));
    }
    if timed_out {
        human.push_str("timed out\n");
    }
    Ok(Output {
        json: serde_json::json!({ "jobs": json, "timed_out": timed_out }),
        human,
        compact,
        warnings: if timed_out {
            vec![("timeout", "not every job finished in time".to_owned())]
        } else {
            Vec::new()
        },
        code: if timed_out {
            crate::jobs::spec::TIMEOUT_EXIT
        } else {
            crate::jobs::exit_code(&waited)
        },
    })
}

fn last_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = lines[lines.len().saturating_sub(n)..].join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

fn logs(a: &LogsArgs, format: Format) -> Result<Output> {
    use std::io::Write as _;
    let root = repo_root(a.repo.as_deref())?;
    let rt = crate::jobs::store::Runtime::open(&root)?;
    let id = rt.resolve(&a.job)?;
    let path = rt.file(&id, "out.log");
    let read = || String::from_utf8_lossy(&std::fs::read(&path).unwrap_or_default()).into_owned();
    let text = read();
    let shown = a
        .tail
        .map_or_else(|| text.clone(), |n| last_lines(&text, n));
    if a.follow && format != Format::Json {
        let mut stdout = std::io::stdout();
        let _ = stdout.write_all(shown.as_bytes());
        let _ = stdout.flush();
        let mut done = text.len();
        loop {
            let job = rt.load_job(&id)?;
            let running = rt.shown(&job) == Shown::Running;
            let now = std::fs::read(&path).unwrap_or_default();
            if now.len() > done {
                let _ = stdout.write_all(&now[done..]);
                let _ = stdout.flush();
                done = now.len();
            }
            if !running {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        return Ok(Output {
            json: serde_json::Value::Null,
            human: String::new(),
            compact: String::new(),
            warnings: Vec::new(),
            code: 0,
        });
    }
    Ok(Output {
        json: serde_json::json!({ "job": id, "log": shown }),
        human: shown.clone(),
        compact: shown,
        warnings: Vec::new(),
        code: 0,
    })
}

fn cancel(a: &CancelArgs) -> Result<Output> {
    let root = repo_root(a.repo.as_deref())?;
    let rt = crate::jobs::store::Runtime::open(&root)?;
    let id = rt.resolve(&a.job)?;
    crate::proc::require("cancel", "atelier cancel")?;
    let r = crate::jobs::detach::cancel(&rt, &id)?;
    let mut out = result_output(&r);
    // Cancelling worked even if the job had finished another way.
    out.code = 0;
    Ok(out)
}

/// Shown by `status`: at most this many of each kind, so the compact
/// output stays under ~15 lines.
const STATUS_READY: usize = 3;
const STATUS_JOBS: usize = 5;
const STATUS_RESULTS: usize = 3;
const STATUS_WARNINGS: usize = 3;
const STATUS_COST_ISSUES: usize = 3;

fn status(a: &StatusArgs) -> Result<Output> {
    let root = repo_root(a.repo.as_deref())?;
    let rt = crate::jobs::store::Runtime::open(&root)?;
    let state = rt.state()?;
    let mut warnings: Vec<(&'static str, String)> = Vec::new();
    let ready = match crate::jobs::ready(&root, STATUS_READY) {
        Ok(r) => r,
        Err(e) => {
            warnings.push(("issues", doctor::first_line(&e)));
            Vec::new()
        }
    };
    for j in &state.jobs {
        if j.status == "lost" {
            warnings.push((
                "lost",
                format!("job {} is lost; run `atelier jobs clean`", j.id),
            ));
        } else if !j.sandboxed {
            warnings.push((
                "unsandboxed",
                format!("job {} runs an unsandboxed harness", j.id),
            ));
        }
    }
    let since = a
        .since
        .as_deref()
        .map(|s| ledger::stats::parse_time(s, false))
        .transpose()
        .map_err(|e| Error::Environment(format!("--since: {e}")))?;
    let costs = match crate::costs::collect(&root, since) {
        Ok(c) => Some(c),
        Err(e) => {
            warnings.push(("ledger", format!("costs unavailable: {e}")));
            None
        }
    };
    let results: Vec<(Summary, Option<JobResult>)> = state
        .recent
        .iter()
        .take(STATUS_RESULTS)
        .map(|s| (s.clone(), rt.load_result(&s.id).ok().flatten()))
        .collect();

    let mut compact = status_compact(&ready, &state, &results, &warnings);
    let mut human = status_human(&ready, &state, &results, &warnings);
    if let Some(c) = &costs {
        costs_lines(&mut human, &mut compact, c);
    }
    Ok(Output {
        json: serde_json::json!({
            "ready": ready.iter().map(|i| serde_json::json!({
                "id": i.short(), "title": i.title,
                "prio": i.prio().map(issues::model::Prio::get),
                "type": i.kind().map(issues::model::Kind::as_str),
            })).collect::<Vec<_>>(),
            "running": state.running,
            "jobs": to_json(&state.jobs),
            "recent": results.iter().map(|(s, r)| serde_json::json!({
                "job": to_json(s), "result": r.as_ref().map(to_json),
            })).collect::<Vec<_>>(),
            "warnings": warnings.iter().map(|(c, m)| serde_json::json!({"class": c, "message": m})).collect::<Vec<_>>(),
            "costs": costs,
        }),
        human,
        compact,
        warnings: Vec::new(),
        code: 0,
    })
}

type StatusResults = [(Summary, Option<JobResult>)];

/// `status`'s cost lines: the most expensive issues, then the total.
fn costs_lines(human: &mut String, compact: &mut String, c: &crate::costs::Costs) {
    let usd = |v: f64| format!("${}", crate::usage::decimal(v));
    let _ = writeln!(
        human,
        "cost{}: {} over {} jobs, {} issues",
        c.since
            .as_deref()
            .map_or_else(String::new, |s| format!(" since {s}")),
        usd(c.cost_usd),
        c.jobs,
        c.issues.len()
    );
    for i in c.issues.iter().take(STATUS_READY + 2) {
        let _ = writeln!(human, "  {} {} ({} jobs)", i.issue, usd(i.cost_usd), i.jobs);
    }
    for i in c.issues.iter().take(STATUS_COST_ISSUES) {
        push(
            compact,
            &[
                "cost",
                i.issue.as_str(),
                &crate::usage::decimal(i.cost_usd),
                &i.jobs.to_string(),
            ],
        );
    }
    push(
        compact,
        &[
            "cost-total",
            &crate::usage::decimal(c.cost_usd),
            &c.jobs.to_string(),
            &c.issues.len().to_string(),
        ],
    );
}

fn status_compact(
    ready: &[issues::model::Issue],
    state: &crate::jobs::store::State,
    results: &StatusResults,
    warnings: &[(&'static str, String)],
) -> String {
    let mut compact = String::new();
    for i in ready {
        let prio = i.prio().map(|p| p.get().to_string());
        push(
            &mut compact,
            &[
                "ready",
                i.short(),
                opt(prio.as_deref()),
                opt(i.kind().map(issues::model::Kind::as_str)),
                i.title.as_str(),
            ],
        );
    }
    for j in state.jobs.iter().take(STATUS_JOBS) {
        push(
            &mut compact,
            &[
                "job",
                j.id.as_str(),
                j.issue.as_str(),
                j.stage.as_str(),
                &j.elapsed_s.to_string(),
                j.status,
            ],
        );
    }
    if state.jobs.len() > STATUS_JOBS {
        push(
            &mut compact,
            &["more-jobs", &(state.jobs.len() - STATUS_JOBS).to_string()],
        );
    }
    for (s, r) in results {
        push(
            &mut compact,
            &[
                "result",
                s.id.as_str(),
                s.issue.as_str(),
                s.status,
                r.as_ref().map_or("-", |r| nonempty(&r.summary)),
            ],
        );
    }
    for (class, w) in warnings.iter().take(STATUS_WARNINGS) {
        push(&mut compact, &["warn", class, w.as_str()]);
    }

    compact
}

fn status_human(
    ready: &[issues::model::Issue],
    state: &crate::jobs::store::State,
    results: &StatusResults,
    warnings: &[(&'static str, String)],
) -> String {
    let mut human = String::new();
    let _ = writeln!(human, "ready (top {STATUS_READY}):");
    if ready.is_empty() {
        let _ = writeln!(human, "  none");
    }
    for i in ready {
        let _ = writeln!(human, "  {} {}", i.short(), i.title);
    }
    let _ = writeln!(human, "jobs ({} running):", state.running);
    if state.jobs.is_empty() {
        let _ = writeln!(human, "  none");
    }
    for j in &state.jobs {
        let _ = writeln!(
            human,
            "  {} {} {} {} {}",
            j.id,
            j.issue,
            j.stage.as_str(),
            elapsed(j.elapsed_s),
            j.status
        );
    }
    let _ = writeln!(human, "recent:");
    if results.is_empty() {
        let _ = writeln!(human, "  none");
    }
    for (s, r) in results {
        let _ = writeln!(
            human,
            "  {} {} {}: {}",
            s.id,
            s.issue,
            s.status,
            r.as_ref().map_or("-", |r| r.summary.as_str())
        );
    }
    for (_, w) in warnings {
        let _ = writeln!(human, "warning: {w}");
    }
    human
}

fn label(s: Status, dry_run: bool) -> &'static str {
    match s {
        Status::Todo if dry_run => "todo",
        Status::Todo => "not run",
        Status::Applied => "done",
        Status::AlreadyDone => "ok",
        Status::Skipped => "skipped",
        Status::Warning => "warning",
        Status::Failed => "FAILED",
    }
}

fn plan_output(plan: &Plan, dry_run: bool) -> Output {
    let mut h = String::new();
    let mode = match plan.mode {
        plan::Mode::New => "new project",
        plan::Mode::Adopt => "adopting an existing project",
        plan::Mode::Reinit => "already initialised",
    };
    let _ = writeln!(
        h,
        "atelier init{}: {} ({mode}, stack {}, project {})",
        if dry_run { " --dry-run" } else { "" },
        plan.dir,
        plan.stack,
        plan.project
    );
    for s in &plan.steps {
        let _ = writeln!(
            h,
            "  {:<8} {:<22} {}",
            label(s.status, dry_run),
            s.id,
            s.detail
        );
        if let Some(c) = &s.command
            && matches!(s.status, Status::Todo | Status::Applied | Status::Failed)
        {
            let _ = writeln!(h, "  {:<8} {:<22} $ {c}", "", "");
        }
    }
    if !plan.warnings.is_empty() {
        let _ = writeln!(h, "warnings:");
        for w in &plan.warnings {
            let _ = writeln!(h, "  - {w}");
        }
    }
    if !plan.sidecars.is_empty() {
        let _ = writeln!(
            h,
            "not overwritten; atelier's version is next to each (merge, then delete it):"
        );
        for s in &plan.sidecars {
            let _ = writeln!(h, "  - {s}");
        }
    }
    if !plan.next.is_empty() {
        let _ = writeln!(h, "next:");
        for n in &plan.next {
            let _ = writeln!(h, "  {n}");
        }
    }
    let todo = plan
        .steps
        .iter()
        .filter(|s| s.status == Status::Todo)
        .count();
    if dry_run {
        let _ = writeln!(h, "{todo} step(s) to do; nothing was changed (--dry-run).");
    }
    let mut warnings: Vec<(&'static str, String)> =
        plan.warnings.iter().map(|w| ("init", w.clone())).collect();
    warnings.extend(plan.sidecars.iter().map(|s| {
        (
            "not-overwritten",
            format!("atelier's version is in {s}; merge it, then delete it"),
        )
    }));
    Output {
        json: serde_json::json!({ "dry_run": dry_run, "init": to_json(plan) }),
        human: h,
        compact: plan_compact(plan),
        warnings,
        code: 0,
    }
}

/// The JSON name of a status (`todo`, `applied`, `already-done`, …).
fn status_name(s: Status) -> String {
    to_json(&s).as_str().unwrap_or_default().to_owned()
}

/// `<step> <status> <command|-> <detail>`.
fn plan_compact(plan: &Plan) -> String {
    let mut out = String::new();
    for s in &plan.steps {
        push(
            &mut out,
            &[
                s.id.as_str(),
                &status_name(s.status),
                opt(s.command.as_deref()),
                nonempty(&s.detail),
            ],
        );
    }
    for n in &plan.next {
        push(&mut out, &["next", n.as_str()]);
    }
    out
}

/// Does `atelier run` in `dir` have a harness without `--harness`?
fn has_default_harness(dir: &Path) -> bool {
    let project = crate::project::ProjectToml::read(dir)
        .ok()
        .flatten()
        .and_then(|p| p.jobs)
        .and_then(|j| j.harness);
    project.is_some()
        || crate::config::read()
            .ok()
            .and_then(|c| c.jobs.harness)
            .is_some()
}

/// `<area> <check> <level> <detail> <fix|->`.
fn doctor_compact(checks: &[Check]) -> String {
    let mut out = String::new();
    for c in checks {
        let level = match c.level {
            Level::Ok => "ok",
            Level::Warn => "warn",
            Level::Error => "error",
        };
        push(
            &mut out,
            &[
                c.area,
                c.name.as_str(),
                level,
                nonempty(&c.detail),
                opt(c.fix.as_deref()),
            ],
        );
    }
    out
}

/// `<step> <status> <command> <detail>`.
fn sync_compact(r: &sync::Report) -> String {
    let mut out = String::new();
    for s in &r.steps {
        push(
            &mut out,
            &[
                s.name,
                &status_name(s.status),
                s.command.as_str(),
                nonempty(&s.detail),
            ],
        );
    }
    out
}

fn doctor_human(checks: &[Check], errors: usize, warnings: usize) -> String {
    let mut h = String::new();
    let _ = writeln!(h, "{:<8} {:<28} {:<6} detail", "area", "check", "status");
    for c in checks {
        let level = match c.level {
            Level::Ok => "ok",
            Level::Warn => "warn",
            Level::Error => "ERROR",
        };
        let _ = writeln!(h, "{:<8} {:<28} {:<6} {}", c.area, c.name, level, c.detail);
        if let Some(fix) = &c.fix
            && c.level != Level::Ok
        {
            let _ = writeln!(h, "{:<8} {:<28} {:<6} fix: {fix}", "", "", "");
        }
    }
    let _ = writeln!(h, "{errors} error(s), {warnings} warning(s)");
    h
}

fn sync_human(r: &sync::Report, dry_run: bool) -> String {
    let mut h = String::new();
    let _ = writeln!(
        h,
        "atelier sync{} (remote {})",
        if dry_run { " --dry-run" } else { "" },
        r.remote
    );
    for s in &r.steps {
        let _ = writeln!(
            h,
            "  {:<8} {:<12} $ {}",
            label(s.status, dry_run),
            s.name,
            s.command
        );
        if !s.detail.is_empty() {
            let _ = writeln!(h, "  {:<8} {:<12} {}", "", "", s.detail);
        }
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn every_command_has_examples() {
        for sub in Cli::command()
            .get_subcommands()
            .chain(
                Cli::command()
                    .find_subcommand("jobs")
                    .into_iter()
                    .flat_map(|j| j.get_subcommands().cloned().collect::<Vec<_>>())
                    .collect::<Vec<_>>()
                    .iter(),
            )
            .filter(|s| !s.is_hide_set())
        {
            let help = sub
                .get_after_help()
                .map_or_else(String::new, ToString::to_string);
            assert!(
                help.starts_with("Examples:"),
                "{} has no examples",
                sub.get_name()
            );
        }
    }

    fn step(id: &str, status: Status, command: Option<&str>, detail: &str) -> plan::Step {
        plan::Step {
            id: id.into(),
            status,
            detail: detail.into(),
            command: command.map(Into::into),
            action: None,
        }
    }

    #[test]
    fn compact_output() {
        let plan = Plan {
            dir: "/w/shop".into(),
            mode: plan::Mode::New,
            stack: "rust".into(),
            project: "shop".into(),
            steps: vec![
                step(
                    "preflight",
                    Status::AlreadyDone,
                    None,
                    "every required tool is present",
                ),
                step(
                    "stack init",
                    Status::Applied,
                    Some("mise exec -- cargo init --vcs none"),
                    "rust scaffolding",
                ),
                step(
                    "issues",
                    Status::Warning,
                    None,
                    "no git-bug identity is set\tsee below",
                ),
                step(
                    "jj change",
                    Status::Failed,
                    Some("jj commit -m \"Initialise workshop\""),
                    "",
                ),
            ],
            warnings: vec!["issues: no identity".into()],
            sidecars: vec!["AGENTS.md.atelier-new".into()],
            next: vec!["atelier run <issue id>".into()],
        };
        let out = Outcome {
            output: Some(plan_output(&plan, false)),
            error: Some(Error::Environment("boom".into())),
        };
        let (stdout, stderr) = out.render(Format::Compact);
        insta::assert_snapshot!("init_compact", format!("{stdout}--- stderr\n{stderr}"));

        let checks = vec![
            Check::new("machine", "jj", Level::Ok, "0.48.0"),
            Check::new("machine", "gitleaks", Level::Error, "not found").fix("install gitleaks"),
            Check::new("repo", "mise trust", Level::Warn, "untrusted").fix("mise trust"),
        ];
        insta::assert_snapshot!("doctor_compact", doctor_compact(&checks));

        let report = sync::plan("origin", true);
        insta::assert_snapshot!("sync_compact", sync_compact(&report));
    }

    fn summary(id: &str, status: &'static str, stage: crate::jobs::spec::Stage) -> Summary {
        Summary {
            id: id.into(),
            issue: "a1b2c3d".into(),
            title: Some("Parser drops the last line".into()),
            harness: "claude-code@2.1.285/claude-code-default".into(),
            model: "sonnet".into(),
            stage,
            status,
            outcome: None,
            sandboxed: false,
            created: time::macros::datetime!(2026-12-18 09:30:02 UTC),
            elapsed_s: 372,
            workspace: "/w/shop-ws/x".into(),
            pid: Some(4242),
        }
    }

    #[test]
    fn jobs_compact_output() {
        use crate::jobs::spec::{Candidate, GatesSummary, Outcome, Stage, WorkspaceInfo};
        let result = JobResult {
            v: 1,
            job: "20261218-093002-k3f9".into(),
            outcome: Outcome::GatesFailed,
            stage: Stage::Gating,
            reason: None,
            issue: Some("a1b2c3d".into()),
            candidate: Some(Candidate {
                tree: "4b825dc642cb6eb9a060e54bf8d69288fbee4904".into(),
                commit: "0123456789abcdef0123456789abcdef01234567".into(),
                change_id: "kxqyzmlp".into(),
            }),
            base: None,
            harness: Some("claude-code@2.1.285/claude-code-default".into()),
            model: "sonnet".into(),
            usage: crate::usage::Usage::default(),
            final_message: None,
            permission_denials: None,
            duration_s: Some(372.0),
            gates: Some(GatesSummary {
                passed: false,
                exit: Some(1),
                failed: vec!["test".into()],
            }),
            review: None,
            reviewer: None,
            workspace: WorkspaceInfo {
                path: "/w/shop-ws/x".into(),
                kept: false,
            },
            summary: "gates failed: test".into(),
            warnings: vec![],
            finished: time::macros::datetime!(2026-12-18 09:41:00 UTC),
        };
        let mut lines = String::new();
        result_line(&mut lines, &result);
        let list = vec![
            summary("20261218-093002-k3f9", "running", Stage::Agent),
            summary("20261218-094510-77aa", "lost", Stage::Gating),
        ];
        lines.push_str("--- jobs\n");
        lines.push_str(&jobs_compact(&list));
        let state = crate::jobs::store::State {
            v: 1,
            updated: time::macros::datetime!(2026-12-18 09:50:00 UTC),
            running: 1,
            jobs: (0..7)
                .map(|i| {
                    summary(
                        &format!("20261218-0930{i:02}-k3f9"),
                        "running",
                        Stage::Agent,
                    )
                })
                .collect(),
            recent: vec![],
        };
        let results = vec![(
            summary("20261218-080000-0001", "gates-failed", Stage::Gating),
            Some(result),
        )];
        let warnings: Vec<(&'static str, String)> = (0..5)
            .map(|i| {
                (
                    "unsandboxed",
                    format!("job {i} runs an unsandboxed harness"),
                )
            })
            .collect();
        let status = status_compact(&[], &state, &results, &warnings);
        assert!(status.lines().count() <= 15, "{status}");
        lines.push_str("--- status\n");
        lines.push_str(&status);
        insta::assert_snapshot!("jobs_compact", lines);
    }

    #[test]
    fn parses_init_with_extra_args() {
        let cli = Cli::try_parse_from([
            "atelier",
            "init",
            "--stack",
            "rust",
            "--machine-id",
            "m1",
            "--",
            "--lib",
            "--name",
            "x",
        ])
        .ok();
        let Some(Cli {
            command: Command::Init(a),
            ..
        }) = cli
        else {
            panic!("init did not parse");
        };
        assert_eq!(a.extra, ["--lib", "--name", "x"]);
        assert!(Cli::try_parse_from(["atelier", "init", "--machine-id", "Bad Id"]).is_err());
    }
}
