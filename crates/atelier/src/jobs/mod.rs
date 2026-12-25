//! Agent jobs (docs/atelier-spec.md, "Jobs"; docs/runtime-spec.md): one
//! job runs one agent on one issue in its own jj workspace, then snapshots,
//! records and gates what it produced. State lives in files under
//! `<git-common-dir>/atelier/runtime/`, so any process can watch, wait for
//! or cancel a job.

pub mod detach;
pub mod drain;
pub mod reviewer;
pub mod spec;
pub mod stages;
pub mod store;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use time::OffsetDateTime;

use crate::harness::{self, Harness, Harnesses};
use crate::project::ProjectToml;
use crate::{Error, IoContext, Result};
use spec::{HarnessInfo, Job, JobResult, JobSpec, Outcome, Shown, Stage, Status};
use store::Runtime;

/// Default workspace path, relative to the repository root.
pub const DEFAULT_WORKSPACES: &str = "../{repo}-ws/{job_id}";
/// Default base revision.
pub const DEFAULT_BASE: &str = "main";

/// The placeholder in job variables: the project's cache directory.
pub const CACHE: &str = "{cache}";

/// Check job variables (a stack's `job_env`, a project's `[jobs] env`):
/// names of letters, digits and `_`; no placeholder but `{cache}`.
pub fn check_env(env: &BTreeMap<String, String>) -> std::result::Result<(), String> {
    for (k, v) in env {
        if k.is_empty() || !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(format!("`{k}` is not a variable name"));
        }
        if v.replace(CACHE, "").contains(['{', '}']) {
            return Err(format!(
                "`{k} = \"{v}\"`: the only placeholder is `{CACHE}`"
            ));
        }
    }
    Ok(())
}

/// A job's variables: the stack's `job_env`, then the project's `[jobs]
/// env` (which wins), with `{cache}` replaced by `cache`. A variable
/// `inherited` says atelier's own environment sets is left out: the
/// environment wins, as everywhere else in atelier.
pub fn job_env(
    stack: &BTreeMap<String, String>,
    project: &BTreeMap<String, String>,
    cache: &Path,
    inherited: impl Fn(&str) -> bool,
) -> BTreeMap<String, String> {
    let mut cache = cache.display().to_string();
    if cfg!(windows) {
        cache = cache.replace('\\', "/");
    }
    stack
        .iter()
        .chain(project)
        .filter(|(k, _)| !inherited(k))
        .map(|(k, v)| (k.clone(), v.replace(CACHE, &cache)))
        .collect()
}

/// The repository's directory name: `{repo}` in workspace paths.
pub fn repo_name(root: &Path) -> String {
    root.file_name()
        .map_or_else(|| "repo".to_owned(), |n| n.to_string_lossy().into_owned())
}

/// Profiles available in the repository at `root`.
pub fn harnesses(root: &Path) -> Result<Harnesses> {
    Harnesses::load(Some(root), harness::user_dir().as_deref())
}

/// What `atelier run` was given.
#[derive(Debug, Clone, Default)]
pub struct Request {
    pub issue: String,
    pub harness: Option<String>,
    pub model: Option<String>,
    pub base: Option<String>,
    pub prompt_file: Option<PathBuf>,
    pub policy: Option<String>,
    pub keep_workspace: bool,
    pub detach: bool,
    pub revise: Option<spec::Revise>,
    pub no_install: bool,
}

/// `--prompt-file`, checked and made repository-relative.
fn prompt_file(root: &Path, p: Option<&Path>) -> Result<Option<String>> {
    let Some(p) = p else {
        return Ok(None);
    };
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()
            .ctx(|| "reading the current directory".to_owned())?
            .join(p)
    };
    if !abs.is_file() {
        return Err(Error::Environment(format!(
            "--prompt-file {} is not a file",
            abs.display()
        )));
    }
    Ok(Some(store::portable(root, &abs)))
}

/// Validate a request against the project and its profiles, and create the
/// job directory. Nothing runs yet.
pub fn create(root: &Path, req: &Request) -> Result<(Runtime, Harness, Job)> {
    let project = ProjectToml::read(root)?;
    let config = project
        .as_ref()
        .and_then(|p| p.jobs.clone())
        .unwrap_or_default();
    let all = harnesses(root)?;
    let user = crate::config::read()?;
    let name = req
        .harness
        .clone()
        .or_else(|| config.harness.clone())
        .or_else(|| user.jobs.harness.clone())
        .ok_or_else(|| Error::UnknownHarness {
            name: "(none given)".into(),
            available: all.names(),
        })?;
    let h = all.get(&name)?.clone();
    refuse_unprotected(project.as_ref(), &h)?;
    let prompt_file = prompt_file(root, req.prompt_file.as_deref())?;
    let spec = JobSpec {
        issue: req.issue.clone(),
        model: req
            .model
            .clone()
            .or_else(|| user.model_for(&name).map(str::to_owned)),
        harness: name,
        base: Some(
            req.base
                .clone()
                .or(config.base)
                .unwrap_or_else(|| DEFAULT_BASE.to_owned()),
        ),
        prompt_file,
        policy: req.policy.clone(),
        keep_workspace: req.keep_workspace,
        detach: req.detach,
        revise: req.revise.clone(),
        no_install: req.no_install,
    };
    let template = config
        .workspaces
        .unwrap_or_else(|| DEFAULT_WORKSPACES.to_owned());
    let repo = repo_name(root);
    h.check_host_root()
        .map_err(|message| Error::InvalidHarness {
            name: h.name.clone(),
            message,
        })?;
    let profile_root = h.host_workspace_root(root, &repo);
    refuse_busy(root, &req.issue)?;
    let rt = Runtime::open(root)?;
    let env = job_env(
        &stack_env(project.as_ref()),
        &config.env,
        &rt.cache_dir(),
        |k| std::env::var_os(k).is_some(),
    );
    let model = spec
        .model
        .clone()
        .unwrap_or_else(|| h.default_model.clone());
    let job = rt.create(|id| {
        let now = OffsetDateTime::now_utc();
        let path = profile_root.as_ref().map_or_else(
            || root.join(template.replace("{repo}", &repo).replace("{job_id}", id)),
            |r| r.join(id),
        );
        Job {
            v: spec::V,
            id: id.to_owned(),
            spec: spec.clone(),
            issue: None,
            harness: HarnessInfo {
                name: h.name.clone(),
                source: h.source.label().to_owned(),
                key: None,
                sandboxed: h.sandboxed(),
            },
            model: model.clone(),
            base: None,
            workspace: store::portable(root, &path),
            env: env.clone(),
            private_paths: Vec::new(),
            pid: None,
            agent_pid: None,
            created: now,
            updated: now,
            status: Status::Running,
            stage: Stage::Prepare,
            stages: Vec::new(),
            outcome: None,
        }
    })?;
    Ok((rt, h, job))
}

/// A project with private paths runs only harnesses that deny them.
fn refuse_unprotected(project: Option<&ProjectToml>, h: &Harness) -> Result<()> {
    if project.is_some_and(|p| !p.private_paths.is_empty()) && !h.denies_private_paths() {
        return Err(Error::InvalidHarness {
            name: h.name.clone(),
            message: "the project has private_paths, but this profile has no \
                      private_path_args to deny them to its agent; use a profile that has \
                      (docs/harness-spec.md, \"Private paths\")"
                .into(),
        });
    }
    Ok(())
}

/// The project's stack's `job_env`; a stack profile that's gone or broken
/// adds nothing (`doctor` reports it).
fn stack_env(project: Option<&ProjectToml>) -> BTreeMap<String, String> {
    let Some(p) = project else {
        return BTreeMap::new();
    };
    crate::profile::Profiles::load(crate::profile::user_dir().as_deref())
        .ok()
        .and_then(|all| all.get(&p.stack).ok().map(|s| s.meta.job_env.clone()))
        .unwrap_or_default()
}

/// One candidate per issue (docs/review-spec.md §4.2): refuse an issue that
/// is `state:doing` or `state:review`, or that has an undecided candidate
/// whose gates passed. An issue that can't be read is left to `prepare`.
fn refuse_busy(root: &Path, issue: &str) -> Result<()> {
    use crate::review::{self, queue::Review};
    let api = crate::doctor::issues_api(root);
    let Ok(graph) = api.load() else {
        return Ok(());
    };
    let Ok(i) = graph.resolve(issue) else {
        return Ok(());
    };
    let busy = |message: String| {
        Err(Error::Review {
            why: "issue-busy",
            message,
        })
    };
    if i.doing {
        return busy(format!(
            "issue {} is state:doing: a job or a person is on it",
            i.short()
        ));
    }
    if i.review {
        return busy(format!(
            "issue {} is waiting for review: land, reject or revise its candidate first",
            i.short()
        ));
    }
    let Ok(r) = Review::open(root) else {
        return Ok(());
    };
    let tip = review::target(root).ok().and_then(|t| review::tip(&r, &t));
    let conflicts = review::conflicts(root, tip.as_deref());
    let group = format!("{}{}", review::queue::GROUP_PREFIX, i.short());
    if let Some(w) = r
        .items(Some(&group), &conflicts)?
        .iter()
        .find(|w| w.waiting())
    {
        return busy(format!(
            "issue {} has candidate {} waiting for a decision: land, reject or revise it",
            i.short(),
            w.tree.short()
        ));
    }
    Ok(())
}

/// Run a created job in this process (`run` in the foreground and
/// `__job-exec`): take its lock, record the pid, run every stage.
pub fn execute(
    rt: &Runtime,
    h: &Harness,
    job: &mut Job,
    progress: &dyn Fn(&str, &str),
) -> Result<JobResult> {
    let Some(_lock) = rt.lock(&job.id)? else {
        return Err(Error::Environment(format!(
            "job {} is already running in another process",
            job.id
        )));
    };
    if job.status == Status::Finished {
        return Err(Error::Environment(format!(
            "job {} has already finished",
            job.id
        )));
    }
    job.pid = Some(std::process::id());
    rt.save_job(job)?;
    let cancel = Arc::new(AtomicBool::new(false));
    crate::proc::catch_stop(&cancel);
    let ctx = stages::Ctx {
        rt,
        harness: h,
        cancel,
        cancel_file: rt.file(&job.id, detach::CANCEL_FILE),
        progress,
    };
    Ok(stages::execute(&ctx, job))
}

/// `__job-exec <id>`: run a job `run --detach` created.
pub fn exec_detached(root: &Path, id: &str) -> Result<JobResult> {
    // First: leave the parent's session (unix) or keep the job's Job
    // Object reachable for `cancel` (Windows). Without it, `cancel` can
    // still stop the job through its cancel file, so carry on.
    if let Err(e) = crate::proc::adopt_detached(&crate::proc::job_name(id)) {
        eprintln!("atelier: warning: detaching job {id}: {e}");
    }
    let rt = Runtime::open(root)?;
    let mut job = rt.load_job(id)?;
    let all = harnesses(root)?;
    let h = all.get(&job.spec.harness)?.clone();
    execute(&rt, &h, &mut job, &|_, _| {})
}

/// A job as `wait` reports it.
#[derive(Debug, Clone)]
pub struct Waited {
    pub job: Job,
    pub shown: Shown,
    pub result: Option<JobResult>,
}

impl Waited {
    pub fn done(&self) -> bool {
        !matches!(self.shown, Shown::Running)
    }

    /// `wait`'s exit code for this job.
    pub fn exit_code(&self) -> i32 {
        match self.shown {
            Shown::Running => 0,
            Shown::Lost => spec::LOST_EXIT,
            Shown::Finished(o) => o.exit_code(),
        }
    }
}

fn look(rt: &Runtime, id: &str) -> Result<Waited> {
    let job = rt.load_job(id)?;
    let shown = rt.shown(&job);
    let result = if matches!(shown, Shown::Finished(_)) {
        rt.load_result(id)?
    } else {
        None
    };
    Ok(Waited { job, shown, result })
}

/// Block until all (or, with `any`, one) of `ids` are finished or lost, or
/// `timeout` passes. Returns every job's state and whether it timed out.
pub fn wait(
    rt: &Runtime,
    ids: &[String],
    any: bool,
    timeout: Option<Duration>,
) -> Result<(Vec<Waited>, bool)> {
    let deadline = timeout.map(|t| Instant::now() + t);
    loop {
        let all = ids
            .iter()
            .map(|id| look(rt, id))
            .collect::<Result<Vec<_>>>()?;
        let done = if any {
            all.iter().any(Waited::done)
        } else {
            all.iter().all(Waited::done)
        };
        if done {
            return Ok((all, false));
        }
        if deadline.is_some_and(|d| Instant::now() >= d) {
            return Ok((all, true));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The worst exit code among finished or lost jobs (`wait`, `run`).
pub fn exit_code(waited: &[Waited]) -> i32 {
    waited
        .iter()
        .filter(|w| w.done())
        .map(Waited::exit_code)
        .max()
        .unwrap_or(0)
}

/// What `jobs clean` removed.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Cleaned {
    /// `job`, `lost-job` or `workspace`.
    pub kind: &'static str,
    pub name: String,
    pub path: String,
}

/// Parse `--older-than`: `30m`, `12h`, `7d`, or seconds.
pub fn parse_age(s: &str) -> std::result::Result<Duration, String> {
    let (num, unit) = s
        .find(|c: char| !c.is_ascii_digit())
        .map_or((s, ""), |i| s.split_at(i));
    let n: u64 = num
        .parse()
        .map_err(|_| format!("`{s}`: expected a number with an optional unit s, m, h or d"))?;
    let secs = match unit {
        "" | "s" => n,
        "m" => n * 60,
        "h" => n * 3600,
        "d" => n * 86_400,
        _ => return Err(format!("`{s}`: unknown unit `{unit}` (use s, m, h or d)")),
    };
    Ok(Duration::from_secs(secs))
}

/// `jobs clean`: remove finished job directories older than `older_than`,
/// finish lost jobs (as `failed`) and remove them, and forget leftover
/// workspaces named like jobs whose job directory is gone. A kept workspace
/// stays as long as its job does.
pub fn clean(rt: &Runtime, older_than: Duration) -> Result<Vec<Cleaned>> {
    let mut out = Vec::new();
    let now = OffsetDateTime::now_utc();
    let age = time::Duration::try_from(older_than).unwrap_or(time::Duration::MAX);
    // Jobs whose directory stays: their workspaces stay too.
    let mut kept = Vec::new();
    for mut job in rt.jobs()? {
        let shown = rt.shown(&job);
        let kind = match shown {
            Shown::Running => {
                kept.push(job.id.clone());
                continue;
            }
            Shown::Lost => {
                let Some(_lock) = rt.lock(&job.id)? else {
                    kept.push(job.id.clone());
                    continue;
                };
                stages::abandon(
                    rt,
                    &mut job,
                    Outcome::Failed,
                    "lost: the job's process died without finishing",
                );
                "lost-job"
            }
            Shown::Finished(_) if now - job.updated < age => {
                kept.push(job.id.clone());
                continue;
            }
            Shown::Finished(_) => "job",
        };
        let dir = rt.job_dir(&job.id);
        std::fs::remove_dir_all(&dir).ctx(|| format!("removing {}", dir.display()))?;
        out.push(Cleaned {
            kind,
            name: job.id.clone(),
            path: dir.display().to_string(),
        });
    }
    let listed = crate::exec::Runner::new()
        .probe(
            &rt.root,
            &crate::exec::argv(&[
                "jj",
                "workspace",
                "list",
                "-T",
                "name ++ \"\\t\" ++ root ++ \"\\n\"",
            ]),
        )
        .ctx(|| "running jj workspace list".to_owned())?;
    for line in listed.stdout.lines() {
        let Some((name, path)) = line.split_once('\t') else {
            continue;
        };
        let job_like = spec::valid_id(name) && name.len() == 20 && name.as_bytes()[8] == b'-';
        if !job_like || kept.iter().any(|k| k == name) {
            continue;
        }
        crate::exec::Runner::new().run(
            &rt.root,
            &crate::exec::argv(&["jj", "workspace", "forget", name]),
        )?;
        let p = Path::new(path);
        if p.exists() {
            std::fs::remove_dir_all(p).ctx(|| format!("removing {}", p.display()))?;
        }
        out.push(Cleaned {
            kind: "workspace",
            name: name.to_owned(),
            path: path.to_owned(),
        });
    }
    let _ = rt.rebuild_state();
    Ok(out)
}

/// The ready queue for `status`: up to `n` issues, or why it's unavailable.
pub fn ready(root: &Path, n: usize) -> std::result::Result<Vec<issues::model::Issue>, String> {
    let api = crate::doctor::issues_api(root);
    let graph = api.load().map_err(|e| e.to_string())?;
    Ok(graph.ready(None).into_iter().take(n).cloned().collect())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn job_variables_merge_and_leave_inherited_ones_alone() {
        let map = |kv: &[(&str, &str)]| -> BTreeMap<String, String> {
            kv.iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect()
        };
        let stack = map(&[("TARGET", "{cache}/target"), ("A", "stack")]);
        let project = map(&[("A", "project"), ("B", "b")]);
        let env = job_env(
            &stack,
            &project,
            Path::new("/repo/.git/atelier/cache"),
            |k| k == "B",
        );
        assert_eq!(
            env,
            map(&[
                ("A", "project"),
                ("TARGET", "/repo/.git/atelier/cache/target")
            ])
        );
        assert!(check_env(&map(&[("X", "{cache}")])).is_ok());
        assert!(check_env(&map(&[("X", "{repo}")])).is_err());
        assert!(check_env(&map(&[("BAD-NAME", "x")])).is_err());
    }

    #[test]
    fn ages() {
        assert_eq!(parse_age("90").unwrap(), Duration::from_secs(90));
        assert_eq!(parse_age("30m").unwrap(), Duration::from_mins(30));
        assert_eq!(parse_age("7d").unwrap(), Duration::from_hours(7 * 24));
        assert!(parse_age("7w").is_err());
        assert!(parse_age("d").is_err());
    }
}
