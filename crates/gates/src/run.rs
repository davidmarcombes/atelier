//! `gates run` and `gates show` (docs/gates-spec.md, "Running").
//!
//! 1. The workspace's tree (after a jj snapshot) must be the candidate.
//! 2. The policy comes from the base commit, never from the candidate:
//!    `.atelier/gates.toml` and `.atelier/gates/` are extracted from the
//!    base tree into a temporary directory, and scripts run from there.
//! 3. Gates run one after another in policy order, in the workspace, with a
//!    cleared environment plus an allowlist ([`crate::env`]), each killed
//!    with its whole process tree at its timeout.
//! 4. Each result is attested to the ledger with its capped log.

use std::fs::File;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gix::ObjectId;
use ledger::cli::{AttestArgs, MetaArg, MetaArgs, MetaSource, OutcomeArg};
use ledger::event::{MetaValue, Op};
use ledger::store::Store;
use serde::Serialize;

use crate::format::{DEFAULT_POLICY, FILE, Gate, GatesFile, SCRIPT_PREFIX};
use crate::source::{self, TempDir};
use crate::{Error, Result, builtin, check, hash, io};

/// How long a gate gets between the graceful stop and the kill.
const GRACE: Duration = Duration::from_secs(5);

/// How a gate ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Passed,
    Failed,
    Timeout,
    Skipped,
    /// It couldn't run (program missing, spawn failed).
    Error,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Passed => "passed",
            Outcome::Failed => "failed",
            Outcome::Timeout => "timeout",
            Outcome::Skipped => "skipped",
            Outcome::Error => "error",
        }
    }

    /// The ledger outcome: timeouts are failures, the rest map by name.
    pub fn ledger(self) -> OutcomeArg {
        match self {
            Outcome::Passed => OutcomeArg::Pass,
            Outcome::Failed | Outcome::Timeout => OutcomeArg::Fail,
            Outcome::Skipped => OutcomeArg::Skip,
            Outcome::Error => OutcomeArg::Error,
        }
    }

    /// Whether a required gate with this outcome blocks the candidate.
    pub fn blocks(self) -> bool {
        matches!(self, Outcome::Failed | Outcome::Timeout | Outcome::Error)
    }
}

/// One gate's result, as printed in the report.
#[derive(Debug, Clone, Serialize)]
pub struct GateResult {
    pub name: String,
    pub outcome: Outcome,
    pub required: bool,
    pub duration_s: f64,
    pub exit_code: Option<i32>,
    /// Ledger blob id of the captured output.
    pub log: Option<String>,
}

/// The `gates run --format json` document.
#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub v: u32,
    pub candidate: String,
    pub policy: String,
    pub passed: bool,
    pub gates: Vec<GateResult>,
}

/// `gates run` arguments.
#[derive(Debug, Clone)]
pub struct RunArgs {
    pub cand: String,
    pub workspace: PathBuf,
    pub policy: Option<String>,
    pub base: Option<String>,
    pub git_dir: Option<PathBuf>,
}

fn ledger_err(e: ledger::Error) -> Error {
    Error::Ledger(e)
}

/// A policy read from a base commit, extracted to a temporary directory.
#[derive(Debug)]
pub struct Policy {
    pub base: ObjectId,
    pub base_tree: ObjectId,
    pub name: String,
    pub file: GatesFile,
    /// Holds `.atelier/gates.toml` and `.atelier/gates/` from the base.
    pub dir: TempDir,
}

impl Policy {
    /// The gates of the chosen policy, in order.
    pub fn gates(&self) -> Vec<(&str, &Gate)> {
        self.file.policy_gates(&self.name).unwrap_or_default()
    }
}

/// The base commit of recorded candidate `tree`: the `base` meta key of its
/// most recent `record` event.
pub fn recorded_base(store: &Store, tree: &str) -> Result<Option<String>> {
    let (events, _) = ledger::commands::all_events(store).map_err(ledger_err)?;
    let mut records: Vec<_> = events
        .iter()
        .filter_map(|e| match &e.op {
            Op::Record(r) if r.tree.as_str() == tree => Some((e.id, r)),
            _ => None,
        })
        .collect();
    if records.is_empty() {
        return Err(Error::NotRecorded(tree.to_owned()));
    }
    records.sort_by_key(|(id, _)| *id);
    Ok(records.last().and_then(|(_, r)| match r.meta.get("base") {
        Some(MetaValue::Text(b)) if !b.is_empty() => Some(b.clone()),
        _ => None,
    }))
}

/// Read policy `name` (default `default`) from commit `base`.
pub fn policy_at(store: &Store, base: &str, name: Option<&str>) -> Result<Policy> {
    let repo = store.repo();
    let base_id = store
        .resolve_commit(base)
        .map_err(|_| Error::NoBase(format!("base `{base}` is not a commit in this repository")))?;
    let base = source::oid(base_id.as_str())?;
    let base_tree = source::tree_of(repo, base)?;
    let files = source::policy_files(repo, base_tree)?;
    if !files.contains_key(FILE) {
        return Err(Error::Config(format!(
            "the base commit {} has no {FILE}: the policy is read from the base, \
             so commit one there first",
            cliout::short(base_id.as_str())
        )));
    }
    let dir = TempDir::new("policy")?;
    source::extract(repo, &files, dir.path())?;
    let text = std::fs::read_to_string(dir.path().join(FILE))
        .map_err(|e| io(format!("reading {FILE}"), e))?;
    let (file, problems) = check::text(&text, dir.path(), false);
    if let (Some(file), true) = (file, problems.is_empty()) {
        let name = name.unwrap_or(DEFAULT_POLICY).to_owned();
        if !file.policy.contains_key(&name) {
            return Err(Error::Config(format!(
                "{FILE} at the base commit has no policy `{name}` (it has: {})",
                file.policy.keys().cloned().collect::<Vec<_>>().join(", ")
            )));
        }
        Ok(Policy {
            base,
            base_tree,
            name,
            file,
            dir,
        })
    } else {
        Err(Error::Config(format!(
            "{FILE} at the base commit {} is invalid: {}",
            cliout::short(base_id.as_str()),
            problems
                .iter()
                .map(|p| format!("{}: {}", p.at, p.message))
                .collect::<Vec<_>>()
                .join("; ")
        )))
    }
}

/// The `jj` to run: `$GATES_JJ`, else `jj` on `PATH`.
fn jj() -> Result<PathBuf> {
    let wanted = std::env::var_os("GATES_JJ")
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "jj".into());
    which::which(&wanted).map_err(|e| {
        Error::MissingProgram(format!(
            "`jj` not found ({e}): gates reads the workspace's tree with jj; \
             install it or set GATES_JJ"
        ))
    })
}

/// The tree of the workspace's working-copy commit, after jj snapshots it.
pub fn workspace_tree(repo: &gix::Repository, workspace: &Path) -> Result<ObjectId> {
    let out = Command::new(jj()?)
        .arg("-R")
        .arg(workspace)
        .args(["log", "-r", "@", "--no-graph", "-T", "commit_id"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| io("running jj", e))?;
    if !out.status.success() {
        return Err(Error::Git(format!(
            "reading the workspace's commit with jj failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    let commit = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    source::tree_of(repo, source::oid(&commit)?)
}

/// Open the ledger: `--git-dir`, else the repository holding `start`.
pub fn store(git_dir: Option<&Path>, start: &Path) -> Result<Store> {
    match git_dir {
        Some(d) => Store::open(Some(d)),
        None => Store::discover_from(start),
    }
    .map_err(ledger_err)
}

/// `gates run`. `progress` gets one line per gate (stderr in the CLI).
pub fn run(args: &RunArgs, progress: &dyn Fn(&str)) -> Result<Report> {
    let workspace =
        std::path::absolute(&args.workspace).map_err(|e| io(args.workspace.display(), e))?;
    if !workspace.is_dir() {
        return Err(Error::Io(format!(
            "workspace {} is not a directory",
            workspace.display()
        )));
    }
    let store = store(args.git_dir.as_deref(), &workspace)?;
    store.require_machine().map_err(ledger_err)?;
    let cand = store.resolve(&args.cand).map_err(ledger_err)?.tree;
    let cand_tree = source::oid(cand.as_str())?;
    let ws_tree = workspace_tree(store.repo(), &workspace)?;
    if ws_tree != cand_tree {
        return Err(Error::TreeMismatch {
            workspace: ws_tree.to_string(),
            candidate: cand.to_string(),
        });
    }
    let recorded = recorded_base(&store, cand.as_str())?;
    let base = match (&args.base, recorded) {
        (Some(b), _) => b.clone(),
        (None, Some(b)) => b,
        (None, None) => {
            return Err(Error::NoBase(format!(
                "candidate {} has no `base` in the ledger; pass --base <commit>",
                cliout::short(cand.as_str())
            )));
        }
    };
    let policy = policy_at(&store, &base, args.policy.as_deref())?;
    let stop = Arc::new(AtomicBool::new(false));
    proctree::catch_stop(&stop);
    let logs = TempDir::new("logs")?;
    let mut results = Vec::new();
    for (name, gate) in policy.gates() {
        if stop.load(Ordering::Relaxed) {
            return Err(Error::Cancelled(name.to_owned()));
        }
        progress(&format!("{name}: running"));
        let (result, log) = run_gate(
            store.repo(),
            name,
            gate,
            &policy,
            cand_tree,
            &workspace,
            &stop,
        )?;
        let result = attest(&store, &policy, &cand, gate, result, &log, logs.path())?;
        progress(&format!(
            "{name}: {} ({}s){}",
            result.outcome.as_str(),
            ledger::commands::number(result.duration_s),
            if result.required { "" } else { ", advisory" }
        ));
        results.push(result);
    }
    let passed = !results.iter().any(|r| r.required && r.outcome.blocks());
    Ok(Report {
        v: 1,
        candidate: cand.to_string(),
        policy: policy.name.clone(),
        passed,
        gates: results,
    })
}

/// Run one gate; its result (no log id yet) and its log, capped.
fn run_gate(
    repo: &gix::Repository,
    name: &str,
    gate: &Gate,
    policy: &Policy,
    cand: ObjectId,
    workspace: &Path,
    stop: &AtomicBool,
) -> Result<(GateResult, Vec<u8>)> {
    let start = Instant::now();
    let mut result = GateResult {
        name: name.to_owned(),
        outcome: Outcome::Error,
        required: gate.required,
        duration_s: 0.0,
        exit_code: None,
        log: None,
    };
    let max = usize::try_from(policy.file.log_max_bytes()).unwrap_or(usize::MAX);
    let log = if let Some(b) = gate.builtin {
        let v = builtin::run(b, gate, repo, policy.base_tree, cand)?;
        result.outcome = match v.passed {
            None => Outcome::Skipped,
            Some(true) => Outcome::Passed,
            Some(false) => Outcome::Failed,
        };
        v.log.into_bytes()
    } else {
        let (outcome, code, log) = command(name, gate, policy, workspace, stop)?;
        result.outcome = outcome;
        result.exit_code = code;
        log
    };
    result.duration_s = (start.elapsed().as_secs_f64() * 1000.0).round() / 1000.0;
    Ok((result, crate::logcap::cap(&log, max)))
}

/// A command gate: (outcome, exit code, raw log).
fn command(
    name: &str,
    gate: &Gate,
    policy: &Policy,
    workspace: &Path,
    stop: &AtomicBool,
) -> Result<(Outcome, Option<i32>, Vec<u8>)> {
    let argv: Vec<String> = gate
        .argv
        .iter()
        .flatten()
        .map(|a| {
            if a.starts_with(SCRIPT_PREFIX) {
                policy.dir.path().join(a).display().to_string()
            } else {
                a.clone()
            }
        })
        .collect();
    let Some((program, rest)) = argv.split_first() else {
        return Ok((Outcome::Error, None, b"gate has no argv\n".to_vec()));
    };
    let program = match which::which(program) {
        Ok(p) => p,
        Err(e) => {
            let msg = format!("gates: program `{program}` not found ({e})\n");
            return Ok((Outcome::Error, None, msg.into_bytes()));
        }
    };
    let logs = TempDir::new("gate")?;
    let log_path = logs.path().join("log");
    let out = File::create(&log_path).map_err(|e| io(log_path.display(), e))?;
    let err = out.try_clone().map_err(|e| io(log_path.display(), e))?;
    let mut cmd = Command::new(&program);
    cmd.args(rest)
        .current_dir(workspace)
        .env_clear()
        .envs(crate::env::build(std::env::vars_os(), &gate.env))
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err);
    let mut tree = match proctree::Tree::spawn(&mut cmd, None) {
        Ok(t) => t,
        Err(e) => {
            let msg = format!("gates: could not start `{}`: {e}\n", program.display());
            return Ok((Outcome::Error, None, msg.into_bytes()));
        }
    };
    let deadline = Instant::now() + Duration::from_secs(gate.timeout_s);
    let ended = proctree::supervise(
        &mut tree,
        Some(deadline),
        &|| stop.load(Ordering::Relaxed),
        GRACE,
    )
    .map_err(|e| io(format!("waiting for gate `{name}`"), e))?;
    let mut log = std::fs::read(&log_path).map_err(|e| io(log_path.display(), e))?;
    Ok(match ended {
        proctree::Ended::Cancelled => return Err(Error::Cancelled(name.to_owned())),
        proctree::Ended::TimedOut => {
            let _ = write!(
                log,
                "\n[gates: timed out after {}s; process tree killed]\n",
                gate.timeout_s
            );
            (Outcome::Timeout, None, log)
        }
        proctree::Ended::Exited(Some(0)) => (Outcome::Passed, Some(0), log),
        proctree::Ended::Exited(code) => (Outcome::Failed, code, log),
    })
}

/// Attest `result` to the ledger; returns it with its log's blob id.
fn attest(
    store: &Store,
    policy: &Policy,
    cand: &ledger::event::Oid,
    gate: &Gate,
    mut result: GateResult,
    log: &[u8],
    logs: &Path,
) -> Result<GateResult> {
    let text = |k: &str, v: String| MetaArg {
        key: k.to_owned(),
        value: MetaSource::Text(v),
    };
    let mut meta = vec![
        text("policy_name", policy.name.clone()),
        text("definition", hash::definition(gate, policy.dir.path())?),
        text("gate_outcome", result.outcome.as_str().to_owned()),
        text("duration_s", ledger::commands::number(result.duration_s)),
        text("base", policy.base.to_string()),
        MetaArg {
            key: "policy".into(),
            value: MetaSource::File(policy.dir.path().join(FILE)),
        },
    ];
    if let Some(c) = result.exit_code {
        meta.push(text("exit_code", c.to_string()));
    }
    if !log.is_empty() {
        let path = logs.join(format!("{}.log", result.name));
        std::fs::write(&path, log).map_err(|e| io(path.display(), e))?;
        result.log = Some(store.write_blob(log).map_err(ledger_err)?.to_string());
        meta.push(MetaArg {
            key: "log".into(),
            value: MetaSource::File(path),
        });
    }
    ledger::commands::attest(
        store,
        &AttestArgs {
            candidate: cand.to_string(),
            check: result.name.clone(),
            outcome: result.outcome.ledger(),
            meta: MetaArgs { entries: meta },
        },
    )
    .map_err(ledger_err)?;
    Ok(result)
}

/// One gate as `gates show` prints it: resolved exactly as `run` would.
#[derive(Debug, Clone, Serialize)]
pub struct Shown {
    pub name: String,
    pub required: bool,
    pub timeout_s: u64,
    /// The command (scripts as repo paths), or `builtin:<id>`.
    pub command: Vec<String>,
    /// The program `run` would start; `None` for built-ins or when missing.
    pub program: Option<String>,
    pub definition: String,
}

/// The `gates show` document.
#[derive(Debug, Clone, Serialize)]
pub struct ShowReport {
    pub v: u32,
    pub base: String,
    pub policy: String,
    pub gates: Vec<Shown>,
}

/// `gates show`: the policy at `base` (default `main`, or the candidate's
/// recorded base with `cand`).
pub fn show(
    store: &Store,
    base: Option<&str>,
    cand: Option<&str>,
    policy: Option<&str>,
) -> Result<ShowReport> {
    let base = match (base, cand) {
        (Some(b), _) => b.to_owned(),
        (None, Some(c)) => {
            let tree = store.resolve(c).map_err(ledger_err)?.tree;
            recorded_base(store, tree.as_str())?.ok_or_else(|| {
                Error::NoBase(format!(
                    "candidate {} has no `base` in the ledger; pass --base",
                    cliout::short(tree.as_str())
                ))
            })?
        }
        (None, None) => "main".to_owned(),
    };
    let p = policy_at(store, &base, policy)?;
    let mut gates = Vec::new();
    for (name, g) in p.gates() {
        let (command, program) = match (&g.argv, g.builtin) {
            (_, Some(b)) => (vec![format!("builtin:{}", b.name())], None),
            (Some(argv), None) => {
                let program = argv.first().and_then(|a| {
                    if a.starts_with(SCRIPT_PREFIX) {
                        Some(p.dir.path().join(a).display().to_string())
                    } else {
                        which::which(a).ok().map(|w| w.display().to_string())
                    }
                });
                (argv.clone(), program)
            }
            (None, None) => (Vec::new(), None),
        };
        gates.push(Shown {
            name: name.to_owned(),
            required: g.required,
            timeout_s: g.timeout_s,
            command,
            program,
            definition: hash::definition(g, p.dir.path())?,
        });
    }
    Ok(ShowReport {
        v: 1,
        base: p.base.to_string(),
        policy: p.name.clone(),
        gates,
    })
}
