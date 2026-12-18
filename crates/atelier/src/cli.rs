//! Command-line interface (docs/atelier-spec.md, "Commands").

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use clap::{Args, Parser, Subcommand};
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
    about = "Project-level chores for atelier workshops"
)]
pub struct Cli {
    /// Print one JSON document on stdout instead of human output.
    #[arg(long, global = true)]
    pub json: bool,
    /// Print the plan and change nothing.
    #[arg(long, global = true)]
    pub dry_run: bool,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Make a directory workshop-ready (new or existing project).
    Init(InitArgs),
    /// Check tools, the repository and stack profiles.
    Doctor(DoctorArgs),
    /// Fetch and push code, issues and the ledger, in a fixed order.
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

    /// Everything to print on stdout (and, for humans, stderr).
    pub fn render(&self, json: bool) -> (String, String) {
        if json {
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
            return Ok(Output {
                json: serde_json::json!({ "dry_run": true, "commands": lines }),
                human,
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
    Output {
        json: serde_json::json!({ "dry_run": dry_run, "init": to_json(plan) }),
        human: h,
        code: 0,
    }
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
