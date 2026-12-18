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
  atelier doctor
  atelier init --repo ../shop --stack rust --machine-id laptop"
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
    /// This machine's ledger id ([a-z0-9-], 1-64 chars).
    #[arg(long, env = "ATELIER_MACHINE_ID", value_parser = machine_id)]
    pub machine_id: Option<String>,
    /// Extra arguments for the stack's init command (new projects only).
    #[arg(last = true)]
    pub extra: Vec<String>,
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
        match &self.command {
            Command::Init(a) => self.init(a),
            Command::Doctor(a) => match self.doctor(a) {
                Ok(o) => Outcome::ok(o),
                Err(e) => Outcome::err(e),
            },
            Command::Sync(a) => self.sync(a),
        }
    }

    fn init(&self, a: &InitArgs) -> Outcome {
        let prepared = (|| {
            let profiles = Profiles::load(profile::user_dir().as_deref())?;
            let tools = tools::builtin()?;
            let inputs = Inputs {
                dir: absolute(a.repo.as_deref())?,
                stack: a.stack.clone(),
                name: a.name.clone(),
                machine_id: a.machine_id.clone(),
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
            return Outcome::ok(plan_output(&plan, true));
        }
        let mut runner = Runner::new();
        let result = plan::execute(&mut plan, &inputs, &mut runner);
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
        let mut in_use = Vec::new();
        if let Some(root) = &root {
            checks.extend(doctor::repo(root, &profiles, &runner));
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
    out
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
    let _ = writeln!(h, "{:<8} {:<22} {:<6} detail", "area", "check", "status");
    for c in checks {
        let level = match c.level {
            Level::Ok => "ok",
            Level::Warn => "warn",
            Level::Error => "ERROR",
        };
        let _ = writeln!(h, "{:<8} {:<22} {:<6} {}", c.area, c.name, level, c.detail);
        if let Some(fix) = &c.fix
            && c.level != Level::Ok
        {
            let _ = writeln!(h, "{:<8} {:<22} {:<6} fix: {fix}", "", "", "");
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
        for sub in Cli::command().get_subcommands() {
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
