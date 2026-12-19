//! Command-line interface (docs/gates-spec.md, "Commands").

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use clap::{Args, Parser, Subcommand};
use cliout::Format;
use serde_json::json;

use crate::run::{self, Report, RunArgs, ShowReport};
use crate::{Error, Result, check, format, io};

#[derive(Debug, Parser)]
#[command(
    name = "gates",
    version,
    about = "Run a policy of checks against a candidate and attest each result",
    disable_help_subcommand = true,
    after_help = "Examples (more in `gates <command> --help`):
  gates run --cand 3f2a91c0 --workspace ../shop-ws/job-1 --format json
  gates check"
)]
pub struct Cli {
    #[command(flatten)]
    pub format: cliout::FormatArgs,

    /// Git directory of the ledger, instead of discovering it.
    #[arg(long, global = true, env = "LEDGER_GIT_DIR", value_name = "PATH")]
    pub git_dir: Option<PathBuf>,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Run a policy's gates in a workspace and attest each result.
    #[command(
        after_help = "Examples:\n  # what atelier runs after an agent (exit 0 passed, 1 failed, 2 error)\n  gates run --cand 3f2a91c0 --workspace ../shop-ws/job-1 --format json\n  # another policy, base given explicitly\n  gates run --cand 3f2a91c0 --workspace . --policy full --base main"
    )]
    Run(RunCmd),
    /// Validate a gates file (format, references, programs, scripts).
    #[command(
        after_help = "Examples:\n  # before proposing a policy change\n  gates check\n  gates check --file other/.atelier/gates.toml"
    )]
    Check(CheckCmd),
    /// The gates `run` would run, resolved from the base commit.
    #[command(
        after_help = "Examples:\n  gates show\n  # the policy a recorded candidate is judged by\n  gates show --cand 3f2a91c0 --policy full"
    )]
    Show(ShowCmd),
    /// Print the JSON Schema of .atelier/gates.toml.
    #[command(after_help = "Examples:\n  gates schema > gates.schema.json")]
    Schema,
}

#[derive(Debug, Args)]
pub struct RunCmd {
    /// The candidate: a tree (or a commit) recorded in the ledger.
    #[arg(long, value_name = "TREE")]
    pub cand: String,
    /// The jj workspace holding the candidate; gates run there.
    #[arg(long, value_name = "PATH")]
    pub workspace: PathBuf,
    /// Policy to run [default: default]
    #[arg(long)]
    pub policy: Option<String>,
    /// Commit to read the policy from [default: the candidate's recorded base]
    #[arg(long, value_name = "COMMIT")]
    pub base: Option<String>,
}

#[derive(Debug, Args)]
pub struct CheckCmd {
    /// The file to check.
    #[arg(long, value_name = "PATH", default_value = ".atelier/gates.toml")]
    pub file: PathBuf,
}

#[derive(Debug, Args)]
pub struct ShowCmd {
    /// Policy to show [default: default]
    #[arg(long)]
    pub policy: Option<String>,
    /// Commit to read the policy from [default: main]
    #[arg(long, value_name = "COMMIT", conflicts_with = "cand")]
    pub base: Option<String>,
    /// Use this recorded candidate's base.
    #[arg(long, value_name = "TREE")]
    pub cand: Option<String>,
}

/// What a command printed, in every format, and its exit code.
#[derive(Debug, Clone)]
pub struct Output {
    pub json: serde_json::Value,
    pub human: String,
    pub compact: String,
    pub exit: u8,
}

impl Cli {
    /// Run the command. `progress` gets `gates run`'s per-gate lines.
    pub fn run(&self, progress: &dyn Fn(&str)) -> Result<Output> {
        match &self.command {
            Command::Run(a) => {
                let report = run::run(
                    &RunArgs {
                        cand: a.cand.clone(),
                        workspace: a.workspace.clone(),
                        policy: a.policy.clone(),
                        base: a.base.clone(),
                        git_dir: self.git_dir.clone(),
                    },
                    progress,
                )?;
                Ok(run_output(&report))
            }
            Command::Check(a) => check_file(&a.file),
            Command::Show(a) => {
                let cwd = std::env::current_dir().map_err(|e| io("current directory", e))?;
                let store = run::store(self.git_dir.as_deref(), &cwd)?;
                let r = run::show(
                    &store,
                    a.base.as_deref(),
                    a.cand.as_deref(),
                    a.policy.as_deref(),
                )?;
                Ok(show_output(&r))
            }
            Command::Schema => {
                let s = format::schema();
                Ok(Output {
                    json: serde_json::from_str(&s).unwrap_or_default(),
                    human: s.clone(),
                    compact: s,
                    exit: 0,
                })
            }
        }
    }
}

fn run_output(r: &Report) -> Output {
    let mut compact = String::new();
    let mut human = String::new();
    for g in &r.gates {
        cliout::push(
            &mut compact,
            &[
                "gate",
                &g.name,
                g.outcome.as_str(),
                cliout::flag(g.required),
                &ledger::commands::number(g.duration_s),
                &g.exit_code
                    .map_or_else(|| "-".to_owned(), |c| c.to_string()),
                cliout::opt(g.log.as_deref().map(cliout::short)),
            ],
        );
        let _ = writeln!(
            human,
            "{:<20} {:<8} {:>9}s{}",
            g.name,
            g.outcome.as_str(),
            ledger::commands::number(g.duration_s),
            if g.required { "" } else { "  (advisory)" }
        );
    }
    cliout::push(
        &mut compact,
        &[
            "result",
            cliout::short(&r.candidate),
            &r.policy,
            cliout::flag(r.passed),
        ],
    );
    let _ = write!(
        human,
        "{} {} (policy {})",
        if r.passed { "passed:" } else { "failed:" },
        cliout::short(&r.candidate),
        r.policy
    );
    Output {
        json: serde_json::to_value(r).unwrap_or_default(),
        human,
        compact,
        exit: u8::from(!r.passed),
    }
}

fn show_output(r: &ShowReport) -> Output {
    let mut compact = String::new();
    let mut human = format!("policy {} at base {}\n", r.policy, cliout::short(&r.base));
    cliout::push(&mut compact, &["policy", &r.policy, cliout::short(&r.base)]);
    for g in &r.gates {
        let command = g.command.join(" ");
        cliout::push(
            &mut compact,
            &[
                "gate",
                &g.name,
                cliout::flag(g.required),
                &g.timeout_s.to_string(),
                &g.definition,
                cliout::opt(g.program.as_deref()),
                &command,
            ],
        );
        let _ = writeln!(
            human,
            "  {:<20} {}{}  [{}s]",
            g.name,
            command,
            if g.required { "" } else { "  (advisory)" },
            g.timeout_s
        );
    }
    Output {
        json: serde_json::to_value(r).unwrap_or_default(),
        human: human.trim_end().to_owned(),
        compact,
        exit: 0,
    }
}

/// `gates check --file <path>`: problems → exit 1; unreadable → error.
pub fn check_file(file: &Path) -> Result<Output> {
    let text = std::fs::read_to_string(file).map_err(|e| io(file.display(), e))?;
    // Scripts are `.atelier/gates/…`, relative to the directory holding
    // `.atelier/`: two levels above `.atelier/gates.toml`.
    let root = file
        .parent()
        .and_then(Path::parent)
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let (parsed, problems) = check::text(&text, root, true);
    let mut compact = String::new();
    let mut human = String::new();
    for p in &problems {
        cliout::push(&mut compact, &["problem", &p.at, &p.message]);
        let _ = writeln!(human, "{}: {}", p.at, p.message);
    }
    if problems.is_empty() {
        let (gates, policies) = parsed.map_or((0, 0), |f| (f.gate.len(), f.policy.len()));
        cliout::push(
            &mut compact,
            &["ok", &gates.to_string(), &policies.to_string()],
        );
        let _ = write!(
            human,
            "{}: ok ({gates} gates, {policies} policies)",
            file.display()
        );
    } else {
        let _ = write!(human, "{}: {} problem(s)", file.display(), problems.len());
    }
    Ok(Output {
        json: json!({
            "v": 1,
            "file": file.display().to_string(),
            "ok": problems.is_empty(),
            "problems": problems,
        }),
        human,
        compact,
        exit: u8::from(!problems.is_empty()),
    })
}

/// Print `result` in `format`; the process exit code.
pub fn finish(result: Result<Output>, format: Format) -> u8 {
    match result {
        Ok(out) => {
            match format {
                Format::Json => println!("{}", out.json),
                Format::Human => println!("{}", out.human),
                Format::Compact => print!("{}", out.compact),
            }
            out.exit
        }
        Err(err) => {
            report_error(&err, format);
            err.exit_code()
        }
    }
}

fn report_error(err: &Error, format: Format) {
    match format {
        Format::Json => println!(
            "{}",
            json!({ "error": { "kind": err.kind(), "message": err.to_string() } })
        ),
        Format::Human => eprintln!("gates: {err}"),
        Format::Compact => eprintln!("{}", cliout::error_line(err.kind(), &err.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory as _;

    #[test]
    fn clap_definition_is_valid() {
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

    #[test]
    fn the_runner_contract_parses() {
        let cli = Cli::try_parse_from([
            "gates",
            "run",
            "--cand",
            "abc",
            "--workspace",
            "ws",
            "--policy",
            "p",
            "--format",
            "json",
        ])
        .map_err(|e| e.to_string());
        assert!(cli.is_ok(), "{cli:?}");
    }
}
