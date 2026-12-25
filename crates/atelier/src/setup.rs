//! `atelier setup`: make this machine ready (docs/atelier-spec.md,
//! "setup"). Installs the required tools mise can install, writes the
//! user's config (machine id, default harness and model) and checks the
//! harness. Safe to re-run; `--dry-run` changes nothing.

use std::path::{Path, PathBuf};

use crate::IoContext;
use crate::config::{self, Changes, UserConfig};
use crate::doctor::{self, Check, Level};
use crate::exec::{self, Runner};
use crate::harness::{self, Harnesses};
use crate::tools::{self, Found, Tool};

/// What `atelier setup` was asked to do.
#[derive(Debug, Clone, Default)]
pub struct Request {
    pub changes: Changes,
    /// Install missing tools with mise.
    pub install: bool,
    pub dry_run: bool,
}

/// What it did and found, as doctor-style checks.
#[derive(Debug, Clone)]
pub struct Report {
    pub config: Option<PathBuf>,
    pub checks: Vec<Check>,
}

pub fn run(req: &Request, tools: &[Tool], runner: &mut Runner, dir: &Path) -> Report {
    let mut checks = Vec::new();
    let mise_ok = tools
        .iter()
        .find(|t| t.name == "mise")
        .is_some_and(|t| matches!(tools::probe(runner, dir, t), Found::Version(_)));
    for t in tools.iter().filter(|t| t.required) {
        checks.push(tool(t, req, mise_ok, runner, dir));
    }
    let harnesses = Harnesses::load(None, harness::user_dir().as_deref());
    let mut req = req.clone();
    req.changes.tool_dirs = Some(found_dirs(tools));
    let (path, cfg, config_checks) = write_config(&req, harnesses.as_ref().ok());
    checks.extend(config_checks);
    match (&harnesses, cfg) {
        (Err(e), _) => checks.push(
            Check::new("harness", "profiles", Level::Error, e.to_string())
                .fix("fix or remove the profile under $XDG_CONFIG_HOME/atelier/harnesses/"),
        ),
        (Ok(h), Some(cfg)) => {
            checks.extend(settings(&cfg, Some(h)));
            checks.extend(harness_checks(&cfg, h, runner, dir));
        }
        (Ok(_), None) => {}
    }
    Report {
        config: path,
        checks,
    }
}

/// Where the tools are, for `tool_dirs`: the directory of every tool that
/// resolves now, then mise's shims and cargo's bin directories if they
/// exist; `/`-separated, without duplicates.
fn found_dirs(tools: &[Tool]) -> Vec<String> {
    let resolved = tools
        .iter()
        .filter_map(|t| exec::resolve(t.program()).ok())
        .filter_map(|p| p.parent().map(Path::to_path_buf));
    let defaults = exec::default_tool_dirs().into_iter().filter(|d| d.is_dir());
    let mut out: Vec<String> = Vec::new();
    for d in resolved.chain(defaults) {
        let s = d.display().to_string().replace('\\', "/");
        if !out.contains(&s) {
            out.push(s);
        }
    }
    out
}

/// One required tool: fine as it is, installed now with mise, or what to
/// do by hand.
fn tool(t: &Tool, req: &Request, mise_ok: bool, runner: &mut Runner, dir: &Path) -> Check {
    let found = tools::probe(runner, dir, t);
    let usable = matches!(&found, Found::Version(v) if t.in_range(v));
    let as_doctor = || {
        let mut c = doctor::machine(std::slice::from_ref(t), runner, dir).remove(0);
        c.area = "tools";
        c
    };
    let Some(spec) = t.mise.as_deref().filter(|_| !usable && req.install) else {
        return as_doctor();
    };
    let argv = exec::argv(&["mise", "use", "-g", spec]);
    let shown = exec::display(&argv);
    if !mise_ok {
        return Check::new(
            "tools",
            &t.name,
            Level::Error,
            format!("not usable, and mise isn't installed to run `{shown}`"),
        )
        .fix("install mise: https://mise.jdx.dev/getting-started.html, then re-run atelier setup");
    }
    if req.dry_run {
        return Check::new(
            "tools",
            &t.name,
            Level::Warn,
            format!("would run `{shown}`"),
        );
    }
    if let Err(e) = runner.run(dir, &argv) {
        return Check::new("tools", &t.name, Level::Error, e.to_string()).fix(t.install.clone());
    }
    match tools::probe(runner, dir, t) {
        Found::Version(v) if t.in_range(&v) => Check::new(
            "tools",
            &t.name,
            Level::Ok,
            format!("{v}, installed with `{shown}`"),
        ),
        _ => Check::new(
            "tools",
            &t.name,
            Level::Warn,
            format!("installed with `{shown}`, but `{}` doesn't run it", t.program()),
        )
        .fix("put mise's shims directory on PATH (`mise doctor` shows it), or activate mise in your shell"),
    }
}

/// Validate the requested changes, write the config, and return it as it
/// now is (`None` if it can't be read or written).
fn write_config(
    req: &Request,
    harnesses: Option<&Harnesses>,
) -> (Option<PathBuf>, Option<UserConfig>, Vec<Check>) {
    let check = |level, detail: String| Check::new("config", config::FILE, level, detail);
    let Some(path) = config::path() else {
        return (
            None,
            None,
            vec![
                check(Level::Error, "no config directory".into())
                    .fix("set HOME (USERPROFILE on Windows) or XDG_CONFIG_HOME"),
            ],
        );
    };
    let shown = path.display().to_string();
    let text = match ledger::files::read(&path).ctx(|| format!("reading {shown}")) {
        Ok(t) => t.map(|b| String::from_utf8_lossy(&b).into_owned()),
        Err(e) => return (Some(path), None, vec![check(Level::Error, e.to_string())]),
    };
    let current = match text.as_deref().map(|t| config::parse(&path, t)).transpose() {
        Ok(c) => c.unwrap_or_default(),
        Err(e) => {
            return (
                Some(path),
                None,
                vec![check(Level::Error, e.to_string()).fix("fix or delete the file, then re-run")],
            );
        }
    };
    let c = &req.changes;
    if let (Some(name), Some(h)) = (&c.harness, harnesses)
        && let Err(e) = h.get(name)
    {
        return (
            Some(path),
            Some(current),
            vec![check(Level::Error, e.to_string())],
        );
    }
    if c.model.is_some() && c.harness.is_none() && current.jobs.harness.is_none() {
        return (
            Some(path),
            Some(current),
            vec![
                check(Level::Error, "--model needs a harness to go with".into())
                    .fix("atelier setup --harness <name> --model <model>"),
            ],
        );
    }
    let new = match config::apply(text.as_deref(), c) {
        Ok(n) => n,
        Err(e) => {
            return (
                Some(path),
                Some(current),
                vec![check(Level::Error, e.to_string())],
            );
        }
    };
    let Some(new) = new else {
        let detail = if text.is_some() {
            format!("{shown}, unchanged")
        } else {
            format!("{shown}, not created: nothing to set")
        };
        return (
            Some(path.clone()),
            Some(current),
            vec![check(Level::Ok, detail)],
        );
    };
    let parsed = match config::parse(&path, &new) {
        Ok(p) => p,
        Err(e) => {
            return (
                Some(path),
                Some(current),
                vec![check(Level::Error, e.to_string())],
            );
        }
    };
    if req.dry_run {
        return (
            Some(path),
            Some(parsed),
            vec![check(Level::Ok, format!("would write {shown}"))],
        );
    }
    match config::write(&path, &new) {
        Ok(()) => (
            Some(path),
            Some(parsed),
            vec![check(Level::Ok, format!("{shown}, written"))],
        ),
        Err(e) => (
            Some(path),
            Some(current),
            vec![check(Level::Error, e.to_string())],
        ),
    }
}

/// The config's values, and what's missing: shared with `doctor`.
pub fn settings(cfg: &UserConfig, harnesses: Option<&Harnesses>) -> Vec<Check> {
    let mut out = vec![match &cfg.machine_id {
        Some(m) => Check::new("config", "machine_id", Level::Ok, m.clone()),
        None => Check::new(
            "config",
            "machine_id",
            Level::Warn,
            "not set: `atelier init` can't set up the ledger",
        )
        .fix(format!(
            "atelier setup --machine-id {} (any [a-z0-9-] name for this machine)",
            suggested_id().unwrap_or_else(|| "<id>".into())
        )),
    }];
    let available = harnesses.map_or_else(|| "?".to_owned(), |h| h.names().join(", "));
    out.push(match &cfg.jobs.harness {
        Some(name) if harnesses.is_none_or(|h| h.get(name).is_ok()) => {
            Check::new("config", "jobs.harness", Level::Ok, name.clone())
        }
        Some(name) => Check::new(
            "config",
            "jobs.harness",
            Level::Error,
            format!("`{name}` is not a harness profile (available: {available})"),
        )
        .fix("atelier setup --harness <name>"),
        None => Check::new(
            "config",
            "jobs.harness",
            Level::Warn,
            "not set: `atelier run` needs --harness",
        )
        .fix(format!(
            "atelier setup --harness <name> (available: {available})"
        )),
    });
    if let Some(m) = &cfg.jobs.model {
        out.push(Check::new("config", "jobs.model", Level::Ok, m.clone()));
    }
    out
}

/// The configured harness runs here: its version, and whether it's
/// sandboxed.
fn harness_checks(cfg: &UserConfig, all: &Harnesses, runner: &Runner, dir: &Path) -> Vec<Check> {
    let Some(h) = cfg.jobs.harness.as_deref().and_then(|n| all.get(n).ok()) else {
        return Vec::new();
    };
    let mut out = vec![match h.version(runner, dir) {
        Ok(v) => Check::new("harness", &h.name, Level::Ok, h.key(&v)),
        Err(e) => Check::new("harness", &h.name, Level::Error, e)
            .fix(format!("install the `{}` agent CLI and log in", h.agent)),
    }];
    let mut sandbox = doctor::sandbox_check(h);
    sandbox.area = "harness";
    out.push(sandbox);
    out
}

/// This machine's name as a valid machine id, for the hint only: atelier
/// never picks an id itself.
fn suggested_id() -> Option<String> {
    let host = ["COMPUTERNAME", "HOSTNAME"]
        .iter()
        .find_map(|v| std::env::var(v).ok().filter(|s| !s.is_empty()))?;
    let id: String = host
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let id = id.trim_matches('-').chars().take(64).collect::<String>();
    id.parse::<ledger::event::MachineId>().ok()?;
    Some(id)
}
