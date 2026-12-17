//! Command-line interface. Mirrors the CLI section of `docs/ledger-spec.md`.

use std::path::PathBuf;
use std::str::FromStr;

use clap::{Args, Parser, Subcommand};
use ulid::Ulid;

use crate::commands::{self, Output};
use crate::event::{MachineId, Outcome};
use crate::store::Store;
use crate::{Error, Result};

#[derive(Debug, Parser)]
#[command(
    name = "ledger",
    version,
    about = "Factory ledger: records facts about candidate trees"
)]
pub struct Cli {
    /// Print one JSON document on stdout instead of human output.
    #[arg(long, global = true)]
    pub json: bool,

    /// Git directory to use instead of discovering it from the current directory.
    #[arg(long, global = true, env = "LEDGER_GIT_DIR", value_name = "PATH")]
    pub git_dir: Option<PathBuf>,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Choose this machine's id and create local ledger state.
    Init(InitArgs),
    /// Record a candidate tree.
    Record(RecordArgs),
    /// Attach a check result to a candidate.
    Attest(AttestArgs),
    /// Record that a candidate landed in the code store as a commit.
    Promote(PromoteArgs),
    /// Tombstone a candidate (its pin is dropped by `gc`).
    Delete(DeleteArgs),
    /// List events.
    Log(LogArgs),
    /// Show everything known about one candidate.
    Show(ShowArgs),
    /// Explain where a promoted commit came from.
    Why(WhyArgs),
    /// Pending events, sync state, conflicts.
    Status(StatusArgs),
    /// Fold pending events into refs/ledger/main, fetch, merge, push.
    Sync(SyncArgs),
    /// Drop pin refs of deleted candidates.
    Gc(GcArgs),
}

impl Command {
    pub fn name(&self) -> &'static str {
        match self {
            Command::Init(_) => "init",
            Command::Record(_) => "record",
            Command::Attest(_) => "attest",
            Command::Promote(_) => "promote",
            Command::Delete(_) => "delete",
            Command::Log(_) => "log",
            Command::Show(_) => "show",
            Command::Why(_) => "why",
            Command::Status(_) => "status",
            Command::Sync(_) => "sync",
            Command::Gc(_) => "gc",
        }
    }
}

impl Cli {
    /// Open the repository and run the command.
    pub fn run(&self) -> Result<Output> {
        let store = Store::open(self.git_dir.as_deref())?;
        match &self.command {
            Command::Init(a) => commands::init(&store, a),
            Command::Record(a) => commands::record(&store, a),
            Command::Attest(a) => commands::attest(&store, a),
            Command::Promote(a) => commands::promote(&store, a),
            Command::Delete(a) => commands::delete(&store, a),
            Command::Log(a) => commands::log(&store, a),
            Command::Show(a) => commands::show(&store, a),
            Command::Why(a) => commands::why(&store, a),
            Command::Status(a) => commands::status(&store, a),
            Command::Sync(a) => commands::sync(&store, a),
            Command::Gc(a) => commands::gc(&store, a),
        }
    }
}

#[derive(Debug, Args)]
pub struct InitArgs {
    /// Machine id ([a-z0-9-], 1-64 chars). Not the hostname; choose it.
    #[arg(long)]
    pub machine: MachineId,
    /// Remote whose ledger is fetched first, to detect a machine id already in use.
    /// Skipped if no such remote is configured.
    #[arg(long, default_value = "origin")]
    pub remote: String,
    /// Don't fetch; only check ledgers already present locally.
    #[arg(long)]
    pub offline: bool,
}

#[derive(Debug, Args)]
pub struct RecordArgs {
    /// Commit or tree whose tree is the candidate.
    pub candidate: String,
    /// jj change id (metadata only).
    #[arg(long)]
    pub change_id: Option<String>,
    /// Free-form group name for related candidates.
    #[arg(long)]
    pub group: Option<String>,
    #[command(flatten)]
    pub meta: MetaArgs,
}

#[derive(Debug, Args)]
pub struct AttestArgs {
    /// Commit or tree identifying a recorded candidate.
    pub candidate: String,
    /// Name of the check, e.g. `cargo-test`.
    #[arg(long)]
    pub check: String,
    #[arg(long, value_enum)]
    pub outcome: OutcomeArg,
    #[command(flatten)]
    pub meta: MetaArgs,
}

#[derive(Debug, Args)]
pub struct PromoteArgs {
    /// Commit or tree identifying a recorded candidate.
    pub candidate: String,
    /// The commit that landed. Defaults to CANDIDATE, which must then be a commit.
    #[arg(long)]
    pub commit: Option<String>,
    /// Id of a conflicting promote/delete event this settles. Repeatable.
    #[arg(long = "resolves", value_name = "EVENT_ID")]
    pub resolves: Vec<Ulid>,
    #[command(flatten)]
    pub meta: MetaArgs,
}

#[derive(Debug, Args)]
pub struct DeleteArgs {
    /// Commit or tree identifying a recorded candidate.
    pub candidate: String,
    #[arg(long)]
    pub reason: Option<String>,
    /// Id of a conflicting promote/delete event this settles. Repeatable.
    #[arg(long = "resolves", value_name = "EVENT_ID")]
    pub resolves: Vec<Ulid>,
    #[command(flatten)]
    pub meta: MetaArgs,
}

#[derive(Debug, Args)]
pub struct LogArgs {
    /// Only events about this candidate.
    #[arg(long)]
    pub candidate: Option<String>,
    /// Only candidates in this group.
    #[arg(long)]
    pub group: Option<String>,
    /// Only events written by this machine.
    #[arg(long)]
    pub machine: Option<MachineId>,
    /// Only candidates with conflicting decisions.
    #[arg(long)]
    pub conflicts: bool,
    /// Show at most N events (newest first).
    #[arg(long, short = 'n', value_name = "N")]
    pub limit: Option<usize>,
}

#[derive(Debug, Args)]
pub struct ShowArgs {
    /// Commit or tree identifying a candidate.
    pub candidate: String,
}

#[derive(Debug, Args)]
pub struct WhyArgs {
    /// A commit in the code store.
    pub commit: String,
}

#[derive(Debug, Args)]
pub struct StatusArgs {
    /// Restrict the summary to one group.
    #[arg(long)]
    pub group: Option<String>,
}

#[derive(Debug, Args)]
pub struct SyncArgs {
    /// Remote to fetch from and push to.
    #[arg(long, default_value = "origin")]
    pub remote: String,
    /// Only fold pending events into refs/ledger/main; no fetch, no push.
    #[arg(long)]
    pub offline: bool,
}

#[derive(Debug, Args)]
pub struct GcArgs {
    /// Print what would be dropped without dropping it.
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Debug, Args)]
pub struct MetaArgs {
    /// Provenance, repeatable: `key=value`, `key=@path` (file stored as a blob),
    /// `key=@@text` (literal value starting with `@`).
    #[arg(long = "meta", value_name = "KEY=VALUE")]
    pub entries: Vec<MetaArg>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetaArg {
    pub key: String,
    pub value: MetaSource,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MetaSource {
    Text(String),
    File(PathBuf),
}

impl FromStr for MetaArg {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self> {
        let (key, value) = s
            .split_once('=')
            .filter(|(k, _)| !k.is_empty())
            .ok_or_else(|| Error::InvalidMeta(s.to_owned()))?;
        let value = if let Some(rest) = value.strip_prefix("@@") {
            MetaSource::Text(format!("@{rest}"))
        } else if let Some(path) = value.strip_prefix('@') {
            if path.is_empty() {
                return Err(Error::InvalidMeta(s.to_owned()));
            }
            MetaSource::File(PathBuf::from(path))
        } else {
            MetaSource::Text(value.to_owned())
        };
        Ok(MetaArg {
            key: key.to_owned(),
            value,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum OutcomeArg {
    Pass,
    Fail,
    Skip,
    Error,
}

impl From<OutcomeArg> for Outcome {
    fn from(o: OutcomeArg) -> Outcome {
        match o {
            OutcomeArg::Pass => Outcome::Pass,
            OutcomeArg::Fail => Outcome::Fail,
            OutcomeArg::Skip => Outcome::Skip,
            OutcomeArg::Error => Outcome::Error,
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn clap_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn every_command_parses() {
        let argv: &[&[&str]] = &[
            &["init", "--machine", "atelier-laptop"],
            &[
                "record",
                "@",
                "--group",
                "g",
                "--meta",
                "model=opus",
                "--meta",
                "prompt=@p.md",
            ],
            &[
                "attest",
                "HEAD",
                "--check",
                "cargo-test",
                "--outcome",
                "error",
            ],
            &["promote", "HEAD", "--commit", "main"],
            &[
                "delete",
                "HEAD",
                "--reason",
                "superseded",
                "--resolves",
                "01JFG7TAC1D2E3F4G5H6J7K8M9",
            ],
            &["log", "--conflicts", "-n", "10"],
            &["show", "HEAD"],
            &["why", "HEAD"],
            &["status"],
            &["sync", "--offline"],
            &["gc", "--dry-run"],
        ];
        for args in argv {
            let cli = Cli::try_parse_from(std::iter::once("ledger").chain(args.iter().copied()))
                .unwrap_or_else(|e| panic!("{args:?}: {e}"));
            assert_eq!(cli.command.name(), args[0]);
        }
    }

    #[test]
    fn parses_meta() {
        let m: MetaArg = "model=opus".parse().unwrap();
        assert_eq!(m.value, MetaSource::Text("opus".into()));
        let m: MetaArg = "prompt=@notes/p.md".parse().unwrap();
        assert_eq!(m.value, MetaSource::File("notes/p.md".into()));
        let m: MetaArg = "handle=@@me".parse().unwrap();
        assert_eq!(m.value, MetaSource::Text("@me".into()));
        let m: MetaArg = "empty=".parse().unwrap();
        assert_eq!(m.value, MetaSource::Text(String::new()));
        for bad in ["novalue", "=x", "k=@"] {
            assert!(bad.parse::<MetaArg>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn rejects_bad_machine_id() {
        assert!(Cli::try_parse_from(["ledger", "init", "--machine", "My Laptop"]).is_err());
    }
}
