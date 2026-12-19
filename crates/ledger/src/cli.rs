//! Command-line interface. Mirrors the CLI section of `docs/ledger-spec.md`.

use std::path::PathBuf;
use std::str::FromStr;

use clap::{Args, Parser, Subcommand};
use ulid::Ulid;

use crate::commands::{self, Output};
use crate::event::{MachineId, Outcome};
use crate::stats::{self, Aggregate, Expr, Func};
use crate::store::Store;
use crate::{Error, Result};

#[derive(Debug, Parser)]
#[command(
    name = "ledger",
    version,
    about = "Factory ledger: records facts about candidate trees",
    disable_help_subcommand = true,
    after_help = "Examples (more in `ledger <command> --help`):
  ledger record @ --group bug:3f2a91c --meta base=$(git rev-parse main) --meta model=opus
  ledger stats --group-prefix bug: --by harness --median cost_usd"
)]
pub struct Cli {
    #[command(flatten)]
    pub format: cliout::FormatArgs,

    /// Git directory to use instead of discovering it from the current directory.
    #[arg(long, global = true, env = "LEDGER_GIT_DIR", value_name = "PATH")]
    pub git_dir: Option<PathBuf>,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Choose this machine's id and create local ledger state.
    #[command(
        after_help = "Examples:\n  ledger init --machine laptop\n  ledger init --machine ci-1 --offline"
    )]
    Init(InitArgs),
    /// Record a candidate tree.
    #[command(
        after_help = "Examples:\n  ledger record @ --group bug:3f2a91c --meta base=$(git rev-parse main)\n  ledger record HEAD --meta harness=claude-code@2.3/atelier-min-v1 --meta tokens_in=41200 --meta prompt=@prompt.md\n\nWell-known meta keys: see docs/ledger-spec.md (malformed ones only warn)."
    )]
    Record(RecordArgs),
    /// Attach a check result to a candidate.
    #[command(
        after_help = "Examples:\n  ledger attest @ --check cargo-test --outcome pass\n  ledger attest 3f2a91c0 --check secrets --outcome fail --meta log=@gitleaks.txt"
    )]
    Attest(AttestArgs),
    /// Record that a candidate landed in the code store as a commit.
    #[command(
        after_help = "Examples:\n  ledger promote @- --commit main\n  ledger promote 3f2a91c0 --commit main --resolves 01JFG7TAC1D2E3F4G5H6J7K8M9"
    )]
    Promote(PromoteArgs),
    /// Tombstone a candidate (its pin is dropped by `gc`).
    #[command(after_help = "Examples:\n  ledger delete 9be0d4a7 --reason superseded")]
    Delete(DeleteArgs),
    /// List events.
    #[command(
        after_help = "Examples:\n  ledger log -n 20\n  ledger log --group bug:3f2a91c\n  ledger log --conflicts"
    )]
    Log(LogArgs),
    /// Show everything known about one candidate.
    #[command(after_help = "Examples:\n  ledger show @\n  ledger show 3f2a91c0")]
    Show(ShowArgs),
    /// Explain where a promoted commit came from.
    #[command(after_help = "Examples:\n  ledger why main\n  ledger why HEAD~3")]
    Why(WhyArgs),
    /// Pending events, sync state, conflicts.
    #[command(after_help = "Examples:\n  ledger status\n  ledger status --group bug:3f2a91c")]
    Status(StatusArgs),
    /// Fold pending events into refs/ledger/main, fetch, merge, push.
    #[command(after_help = "Examples:\n  ledger sync\n  ledger sync --offline")]
    Sync(SyncArgs),
    /// Drop pin refs of deleted candidates.
    #[command(after_help = "Examples:\n  ledger gc --dry-run\n  ledger gc")]
    Gc(GcArgs),
    /// Counts and aggregates over candidates, bucketed by meta keys.
    #[command(
        after_help = "Examples:\n  ledger stats --by harness --by model --median tokens_in+tokens_out --median cost_usd\n  ledger stats --group-prefix bug: --since 2026-12-01 --by @month --sum cost_usd\n  ledger stats --by harness --require cargo-test --without rebased_from --p90 duration_s"
    )]
    Stats(StatsArgs),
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
            Command::Stats(_) => "stats",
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
            Command::Stats(a) => commands::stats(&store, a),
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
pub struct StatsArgs {
    /// Only candidates recorded in this group.
    #[arg(long, conflicts_with = "group_prefix")]
    pub group: Option<String>,
    /// Only candidates recorded in a group starting with this (e.g. `bug:`).
    #[arg(long)]
    pub group_prefix: Option<String>,
    /// Recorded at or after this time (`YYYY-MM-DD` or RFC 3339, UTC).
    #[arg(long, value_name = "DATE")]
    pub since: Option<String>,
    /// Recorded before the end of this day (or before this RFC 3339 time).
    #[arg(long, value_name = "DATE")]
    pub until: Option<String>,
    /// Bucket by this meta key (or `@group`, `@machine`, `@month`). Repeatable.
    #[arg(long, value_name = "KEY")]
    pub by: Vec<String>,
    /// A check that must pass for "gates passed". Repeatable.
    #[arg(long, value_name = "CHECK")]
    pub require: Vec<String>,
    /// Skip records that have this meta key (e.g. `rebased_from`). Repeatable.
    #[arg(long, value_name = "KEY")]
    pub without: Vec<String>,
    /// Sum of a key or of `key+key…`. Repeatable.
    #[arg(long, value_name = "EXPR")]
    pub sum: Vec<Expr>,
    /// Mean. Repeatable.
    #[arg(long, value_name = "EXPR")]
    pub mean: Vec<Expr>,
    /// Median. Repeatable.
    #[arg(long, value_name = "EXPR")]
    pub median: Vec<Expr>,
    /// 90th percentile (nearest rank). Repeatable.
    #[arg(long, value_name = "EXPR")]
    pub p90: Vec<Expr>,
}

impl StatsArgs {
    /// The library query. Aggregates come in the order sum, mean, median,
    /// p90, each in command-line order.
    pub fn query(&self) -> Result<stats::Query> {
        let mut aggregates = Vec::new();
        for (func, exprs) in [
            (Func::Sum, &self.sum),
            (Func::Mean, &self.mean),
            (Func::Median, &self.median),
            (Func::P90, &self.p90),
        ] {
            aggregates.extend(exprs.iter().map(|e| Aggregate {
                func,
                expr: e.clone(),
            }));
        }
        Ok(stats::Query {
            group: self.group.clone(),
            group_prefix: self.group_prefix.clone(),
            since: self
                .since
                .as_deref()
                .map(|s| stats::parse_time(s, false))
                .transpose()?,
            until: self
                .until
                .as_deref()
                .map(|s| stats::parse_time(s, true))
                .transpose()?,
            require: self.require.clone(),
            without: self.without.clone(),
            by: self.by.clone(),
            aggregates,
        })
    }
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
            &[
                "stats",
                "--group-prefix",
                "bug:",
                "--by",
                "harness",
                "--median",
                "tokens_in+tokens_out",
                "--p90",
                "cost_usd",
            ],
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
