//! The runtime directory `<git-common-dir>/atelier/runtime/`
//! (docs/runtime-spec.md): job directories, atomic JSON writes, the
//! per-job lock that says "this job's process is alive", `events.jsonl`, and
//! `state.json` rebuilt from the job directories under `state.lock`.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Write as _};
use std::path::{Component, Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;
use time::OffsetDateTime;

use super::spec::{self, Event, EventKind, Job, JobResult, Outcome, Shown, Stage, Status};
use crate::exec::Runner;
use crate::{Error, IoContext, Result};

/// `events.jsonl` is rotated to `events.1.jsonl` past this size.
const EVENTS_MAX: u64 = 10 * 1024 * 1024;
/// A job whose process hasn't taken its lock yet (detach is starting it)
/// counts as running for this long.
const STARTING_GRACE: time::Duration = time::Duration::seconds(10);
/// Finished jobs kept in `state.json`'s `recent`.
const RECENT: usize = 10;

/// The runtime directory of one repository.
#[derive(Debug, Clone)]
pub struct Runtime {
    /// Repository root (the main workspace).
    pub root: PathBuf,
    /// `<git-common-dir>/atelier/runtime`.
    pub dir: PathBuf,
}

/// Write `bytes` to `path` atomically, retrying the rename briefly while
/// another process has the file open on Windows (`ledger::files`, ADR 0038).
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    ledger::files::write_atomic(path, bytes)
}

/// Read and parse a JSON file; `Ok(None)` if it doesn't exist. A briefly
/// unreadable file (a writer replacing it) is retried once.
fn read_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    let Some(bytes) = ledger::files::read(path).ctx(|| format!("reading {}", path.display()))?
    else {
        return Ok(None);
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|e| Error::Environment(format!("{}: {e}", path.display())))
}

/// `path` as stored in the runtime files (ADR 0038): relative to the
/// repository root `root` with `/` separators (`../shop-ws/<id>`), or
/// absolute with `/` separators when it is on another drive.
pub fn portable(root: &Path, path: &Path) -> String {
    let (root, path) = (normalize(root), normalize(path));
    let (rc, pc): (Vec<_>, Vec<_>) = (root.components().collect(), path.components().collect());
    let common = rc.iter().zip(&pc).take_while(|(a, b)| a == b).count();
    let joined = |parts: Vec<String>| parts.join("/");
    let name = |c: &Component<'_>| c.as_os_str().to_string_lossy().into_owned();
    // Same drive (Windows) or both absolute (unix): a relative path works.
    if common == 0 {
        return path.display().to_string().replace('\\', "/");
    }
    let mut parts: Vec<String> = rc[common..].iter().map(|_| "..".to_owned()).collect();
    parts.extend(pc[common..].iter().map(name));
    if parts.is_empty() {
        ".".to_owned()
    } else {
        joined(parts)
    }
}

/// A stored path (see [`portable`]) as a native path.
pub fn native(root: &Path, stored: &str) -> PathBuf {
    let p = Path::new(stored);
    let joined = if p.is_absolute() || p.has_root() {
        p.to_path_buf()
    } else {
        root.join(p)
    };
    let mut out = PathBuf::new();
    for c in joined.components() {
        out.push(c);
    }
    normalize(&out)
}

/// Remove `.` and resolve `..` lexically.
fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            c => out.push(c),
        }
    }
    out
}

fn to_json<T: Serialize>(v: &T) -> Vec<u8> {
    let mut out = serde_json::to_vec_pretty(v).unwrap_or_default();
    out.push(b'\n');
    out
}

/// `state.json` (docs/runtime-spec.md).
#[derive(Debug, Clone, Serialize)]
pub struct State {
    pub v: u32,
    #[serde(with = "time::serde::rfc3339")]
    pub updated: OffsetDateTime,
    /// Jobs whose process is alive.
    pub running: usize,
    /// Running and lost jobs, oldest first.
    pub jobs: Vec<Summary>,
    /// The last finished jobs, newest first.
    pub recent: Vec<Summary>,
}

/// One job, as `jobs`, `status` and `state.json` show it.
#[derive(Debug, Clone, Serialize)]
pub struct Summary {
    pub id: String,
    /// Issue short id (or the id as given, before `prepare` resolved it).
    pub issue: String,
    pub title: Option<String>,
    /// The `harness` key when known, else the profile name.
    pub harness: String,
    pub model: String,
    pub stage: Stage,
    /// `running`, `lost` or the outcome.
    pub status: &'static str,
    pub outcome: Option<Outcome>,
    pub sandboxed: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub created: OffsetDateTime,
    /// Seconds since `created` (running) or until the last update.
    pub elapsed_s: i64,
    pub workspace: String,
    pub pid: Option<u32>,
}

impl Runtime {
    /// A stored path (relative to the repository, `/`-separated) as a
    /// native path.
    pub fn native(&self, stored: &str) -> PathBuf {
        native(&self.root, stored)
    }

    /// The runtime directory of the repository at `root` (not created).
    pub fn open(root: &Path) -> Result<Runtime> {
        let argv = crate::exec::argv(&["git", "rev-parse", "--git-common-dir"]);
        let out = Runner::new()
            .probe(root, &argv)
            .ctx(|| "running git rev-parse --git-common-dir".to_owned())?;
        if !out.success() {
            return Err(Error::NotARepo {
                path: root.display().to_string(),
            });
        }
        let common = PathBuf::from(out.stdout.trim());
        let common = if common.is_absolute() {
            common
        } else {
            root.join(common)
        };
        Ok(Runtime {
            root: root.to_path_buf(),
            dir: common.join("atelier").join("runtime"),
        })
    }

    /// `<git-common-dir>/atelier/cache`: build caches shared by the
    /// project's jobs (`{cache}` in job variables). Never synced; safe to
    /// delete.
    pub fn cache_dir(&self) -> PathBuf {
        self.dir
            .parent()
            .map_or_else(|| self.dir.join("cache"), |a| a.join("cache"))
    }

    /// Whether this is the first time notice `key` (a file name) is shown
    /// for this project: true once, then false while the runtime directory
    /// lasts. Problems count as a first time, so a notice isn't lost.
    pub fn first_notice(&self, key: &str) -> bool {
        let dir = self.dir.join("notices");
        if fs::create_dir_all(&dir).is_err() {
            return true;
        }
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dir.join(key))
        {
            Ok(_) => true,
            Err(e) => e.kind() != io::ErrorKind::AlreadyExists,
        }
    }

    pub fn jobs_dir(&self) -> PathBuf {
        self.dir.join("jobs")
    }

    pub fn job_dir(&self, id: &str) -> PathBuf {
        self.jobs_dir().join(id)
    }

    /// A file in the job's directory: `job.json`, `prompt.md`, `out.log`,
    /// `result.json`, `gates.json`, `exec.log`, `lock`.
    pub fn file(&self, id: &str, name: &str) -> PathBuf {
        self.job_dir(id).join(name)
    }

    /// Create the job's directory with a fresh id and write `job.json`.
    /// `make` builds the job for the id it is given.
    pub fn create(&self, make: impl Fn(&str) -> Job) -> Result<Job> {
        let jobs = self.jobs_dir();
        fs::create_dir_all(&jobs).ctx(|| format!("creating {}", jobs.display()))?;
        for salt in 0..1000 {
            let id = spec::new_id(OffsetDateTime::now_utc(), salt);
            match fs::create_dir(self.job_dir(&id)) {
                Ok(()) => {
                    File::create(self.file(&id, "lock"))
                        .ctx(|| format!("creating the lock of job {id}"))?;
                    let job = make(&id);
                    self.save_job(&job)?;
                    return Ok(job);
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => {
                    return Err(e).ctx(|| format!("creating {}", self.job_dir(&id).display()));
                }
            }
        }
        Err(Error::Environment("could not find a free job id".into()))
    }

    pub fn save_job(&self, job: &Job) -> Result<()> {
        let path = self.file(&job.id, "job.json");
        write_atomic(&path, &to_json(job)).ctx(|| format!("writing {}", path.display()))
    }

    pub fn load_job(&self, id: &str) -> Result<Job> {
        read_json(&self.file(id, "job.json"))?
            .ok_or_else(|| Error::UnknownJob(format!("no job `{id}`")))
    }

    pub fn save_result(&self, r: &JobResult) -> Result<()> {
        let path = self.file(&r.job, "result.json");
        write_atomic(&path, &to_json(r)).ctx(|| format!("writing {}", path.display()))
    }

    pub fn load_result(&self, id: &str) -> Result<Option<JobResult>> {
        read_json(&self.file(id, "result.json"))
    }

    /// Every job id, oldest first (ids sort by creation time).
    pub fn ids(&self) -> Result<Vec<String>> {
        let dir = self.jobs_dir();
        let entries = match fs::read_dir(&dir) {
            Ok(e) => e,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e).ctx(|| format!("reading {}", dir.display())),
        };
        let mut ids: Vec<String> = entries
            .filter_map(std::result::Result::ok)
            .filter(|e| e.path().join("job.json").is_file())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| spec::valid_id(n))
            .collect();
        ids.sort();
        Ok(ids)
    }

    /// Every readable job, oldest first.
    pub fn jobs(&self) -> Result<Vec<Job>> {
        Ok(self
            .ids()?
            .iter()
            .filter_map(|id| self.load_job(id).ok())
            .collect())
    }

    /// The job `query` names: a full id, or a prefix or suffix of exactly one.
    pub fn resolve(&self, query: &str) -> Result<String> {
        let ids = self.ids()?;
        if ids.iter().any(|i| i == query) {
            return Ok(query.to_owned());
        }
        let hits: Vec<&String> = ids
            .iter()
            .filter(|i| !query.is_empty() && (i.starts_with(query) || i.ends_with(query)))
            .collect();
        match hits.as_slice() {
            [one] => Ok((*one).clone()),
            [] => Err(Error::UnknownJob(format!("no job matches `{query}`"))),
            many => Err(Error::UnknownJob(format!(
                "`{query}` matches {} jobs: {}",
                many.len(),
                many.iter()
                    .map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))),
        }
    }

    /// Take the job's lock for as long as the returned file lives. `None`
    /// when another process holds it.
    pub fn lock(&self, id: &str) -> Result<Option<File>> {
        let path = self.file(id, "lock");
        let f = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .ctx(|| format!("opening {}", path.display()))?;
        match f.try_lock() {
            Ok(()) => Ok(Some(f)),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(e)) => Err(e).ctx(|| format!("locking {}", path.display())),
        }
    }

    /// Whether some process holds the job's lock, i.e. is running it.
    pub fn held(&self, id: &str) -> bool {
        matches!(self.lock(id), Ok(None))
    }

    /// Running, lost or finished.
    pub fn shown(&self, job: &Job) -> Shown {
        if job.status == Status::Finished {
            return Shown::Finished(job.outcome.unwrap_or(Outcome::Failed));
        }
        let starting =
            job.pid.is_none() && OffsetDateTime::now_utc() - job.created < STARTING_GRACE;
        if starting || self.held(&job.id) {
            Shown::Running
        } else {
            Shown::Lost
        }
    }

    pub fn summary(&self, job: &Job) -> Summary {
        let shown = self.shown(job);
        let end = match shown {
            Shown::Running | Shown::Lost => OffsetDateTime::now_utc(),
            Shown::Finished(_) => job.updated,
        };
        Summary {
            id: job.id.clone(),
            issue: job
                .issue
                .as_ref()
                .map_or_else(|| job.spec.issue.clone(), |i| i.short.clone()),
            title: job.issue.as_ref().map(|i| i.title.clone()),
            harness: job
                .harness
                .key
                .clone()
                .unwrap_or_else(|| job.harness.name.clone()),
            model: job.model.clone(),
            stage: job.stage,
            status: shown.label(),
            outcome: job.outcome,
            sandboxed: job.harness.sandboxed,
            created: job.created,
            elapsed_s: (end - job.created).whole_seconds().max(0),
            workspace: job.workspace.clone(),
            pid: job.pid,
        }
    }

    fn state_lock(&self) -> Result<File> {
        fs::create_dir_all(&self.dir).ctx(|| format!("creating {}", self.dir.display()))?;
        let path = self.dir.join("state.lock");
        let f = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .ctx(|| format!("opening {}", path.display()))?;
        f.lock().ctx(|| format!("locking {}", path.display()))?;
        Ok(f)
    }

    /// Append one event to `events.jsonl` (whole lines, under `state.lock`),
    /// rotating it past 10 MiB.
    pub fn event(&self, kind: EventKind) -> Result<()> {
        let _lock = self.state_lock()?;
        let path = self.dir.join("events.jsonl");
        if fs::metadata(&path).is_ok_and(|m| m.len() > EVENTS_MAX) {
            let _ = fs::rename(&path, self.dir.join("events.1.jsonl"));
        }
        let mut line = serde_json::to_string(&Event {
            v: spec::V,
            at: OffsetDateTime::now_utc()
                .replace_nanosecond(0)
                .unwrap_or_else(|_| OffsetDateTime::now_utc()),
            kind,
        })
        .unwrap_or_default();
        line.push('\n');
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .and_then(|mut f| f.write_all(line.as_bytes()))
            .ctx(|| format!("appending to {}", path.display()))
    }

    /// The snapshot `state.json` holds, computed from the job directories.
    pub fn state(&self) -> Result<State> {
        let mut jobs = Vec::new();
        let mut recent = Vec::new();
        for job in self.jobs()? {
            let s = self.summary(&job);
            if job.status == Status::Finished {
                recent.push(s);
            } else {
                jobs.push(s);
            }
        }
        recent.sort_by(|a, b| b.id.cmp(&a.id));
        recent.truncate(RECENT);
        Ok(State {
            v: spec::V,
            updated: OffsetDateTime::now_utc(),
            running: jobs.iter().filter(|j| j.status == "running").count(),
            jobs,
            recent,
        })
    }

    /// The status (`running` or `lost`) of each unfinished job as the last
    /// writer of `state.json` saw it. Reads only, never locks: for readers
    /// in other processes, like the viewer, which must not take a job's
    /// lock (a starting job would find it held). Empty without the file.
    pub fn stored_statuses(&self) -> Result<std::collections::BTreeMap<String, String>> {
        let state: Option<serde_json::Value> = read_json(&self.dir.join("state.json"))?;
        let jobs = state
            .as_ref()
            .and_then(|s| s["jobs"].as_array())
            .map_or(&[][..], Vec::as_slice);
        Ok(jobs
            .iter()
            .filter_map(|j| {
                Some((
                    j["id"].as_str()?.to_owned(),
                    j["status"].as_str()?.to_owned(),
                ))
            })
            .collect())
    }

    /// The last `max` bytes of the job's `out.log` (from the first whole
    /// line when cut), lossily decoded. `None` without the file.
    pub fn log_tail(&self, id: &str, max: u64) -> Result<Option<String>> {
        use std::io::{Read as _, Seek as _, SeekFrom};
        let path = self.file(id, "out.log");
        let mut f = match File::open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).ctx(|| format!("opening {}", path.display())),
        };
        let len = f.metadata().map_or(0, |m| m.len());
        let start = len.saturating_sub(max);
        let mut bytes = Vec::new();
        f.seek(SeekFrom::Start(start))
            .and_then(|_| f.read_to_end(&mut bytes))
            .ctx(|| format!("reading {}", path.display()))?;
        let text = String::from_utf8_lossy(&bytes);
        let text = match text.find('\n') {
            Some(i) if start > 0 => &text[i + 1..],
            _ => &text[..],
        };
        Ok(Some(text.to_owned()))
    }

    /// The agent's final message: the one `result.json` keeps, else
    /// `usage::final_message` on the end of the job's `out.log` (its last
    /// 1 MiB, for jobs from before results kept it). `None` without one.
    pub fn final_message(&self, id: &str) -> Result<Option<String>> {
        const TAIL: u64 = 1024 * 1024;
        if let Some(m) = self.load_result(id)?.and_then(|r| r.final_message) {
            return Ok(Some(m));
        }
        Ok(self
            .log_tail(id, TAIL)?
            .and_then(|t| crate::usage::final_message(&t)))
    }

    /// Rebuild `state.json` from the job directories, under `state.lock`.
    pub fn rebuild_state(&self) -> Result<()> {
        let _lock = self.state_lock()?;
        let state = self.state()?;
        let path = self.dir.join("state.json");
        write_atomic(&path, &to_json(&state)).ctx(|| format!("writing {}", path.display()))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::jobs::spec::{HarnessInfo, JobSpec};

    fn runtime(name: &str) -> Runtime {
        let dir = std::env::temp_dir().join(format!("atelier-store-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        Runtime {
            root: dir.clone(),
            dir,
        }
    }

    #[test]
    fn stored_paths_are_relative_with_forward_slashes() {
        let root = std::env::temp_dir().join("shop");
        let ws = root.join("..").join("shop-ws").join("20261218-154123-3b24");
        let stored = portable(&root, &ws);
        assert_eq!(stored, "../shop-ws/20261218-154123-3b24");
        assert_eq!(native(&root, &stored), normalize(&ws));
        assert_eq!(portable(&root, &root.join("a").join("b")), "a/b");
        assert_eq!(portable(&root, &root), ".");
        #[cfg(windows)]
        {
            let other = Path::new(r"Z:\elsewhere\ws");
            let stored = portable(Path::new(r"C:\src\shop"), other);
            assert_eq!(stored, "Z:/elsewhere/ws");
            assert_eq!(native(Path::new(r"C:\src\shop"), &stored), other);
        }
    }

    /// The helper process for the test below: just waits.
    #[test]
    #[ignore = "run by the_job_lock_is_never_inherited_by_children"]
    fn lock_inheritance_child() {
        if std::env::var_os("ATELIER_TEST_CHILD").is_some() {
            std::thread::sleep(std::time::Duration::from_secs(20));
        }
    }

    /// A child (the agent, a grandchild it leaves behind) must not keep the
    /// job's lock alive after the job's process is gone: the lock is what
    /// says "lost" (ADR 0038). Rust opens files non-inheritable; this keeps
    /// it that way, through the same spawn path as the agent.
    #[test]
    fn the_job_lock_is_never_inherited_by_children() {
        let rt = runtime("inherit");
        let made = rt.create(|id| job(id, "abc")).unwrap();
        let lock = rt.lock(&made.id).unwrap().unwrap();
        let exe = std::env::current_exe().unwrap();
        let log = rt.dir.join("child.log");
        let argv = vec![
            exe.display().to_string(),
            "--ignored".to_owned(),
            "--exact".to_owned(),
            "jobs::store::tests::lock_inheritance_child".to_owned(),
        ];
        let mut child = crate::exec::spawn_supervised(&crate::exec::Spawn {
            dir: &rt.dir,
            argv: &argv,
            env: &[("ATELIER_TEST_CHILD".to_owned(), "1".to_owned())],
            env_remove: &[],
            env_keep: &[],
            stdin: None,
            stdout: &log,
            stderr: &log,
            tree: None,
        })
        .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(child.try_wait().unwrap().is_none(), "the child is running");
        drop(lock);
        assert!(
            !rt.held(&made.id),
            "the running child holds the job's lock: it inherited the handle"
        );
        child.kill();
    }

    pub(crate) fn job(id: &str, issue: &str) -> Job {
        let now = OffsetDateTime::now_utc();
        Job {
            v: spec::V,
            id: id.to_owned(),
            spec: JobSpec {
                issue: issue.to_owned(),
                harness: "fake".into(),
                model: None,
                base: None,
                prompt_file: None,
                policy: None,
                keep_workspace: false,
                detach: false,
                revise: None,
                no_install: false,
            },
            issue: None,
            harness: HarnessInfo {
                name: "fake".into(),
                source: "project".into(),
                key: None,
                sandboxed: false,
            },
            model: "m-1".into(),
            base: None,
            workspace: format!("/w/{id}"),
            env: std::collections::BTreeMap::new(),
            private_paths: Vec::new(),
            pid: Some(1),
            agent_pid: None,
            created: now,
            updated: now,
            status: Status::Running,
            stage: Stage::Prepare,
            stages: Vec::new(),
            outcome: None,
        }
    }

    #[test]
    fn jobs_resolve_lock_and_show_lost() {
        let rt = runtime("resolve");
        let a = rt.create(|id| job(id, "abc")).unwrap();
        let b = rt.create(|id| job(id, "def")).unwrap();
        assert_ne!(a.id, b.id);
        // Same-second ids sort by their random suffix, not by creation.
        let mut both = [a.id.clone(), b.id.clone()];
        both.sort();
        assert_eq!(rt.ids().unwrap(), both);
        assert_eq!(rt.resolve(&a.id).unwrap(), a.id);
        assert_eq!(rt.resolve(&a.id[16..]).unwrap(), a.id, "suffix");
        assert!(rt.resolve("2").is_err(), "ambiguous prefix");
        assert_eq!(
            rt.resolve("nope").err().map(|e| e.kind()),
            Some("unknown-job")
        );

        // Nobody holds the lock and the job has a pid: lost.
        assert_eq!(rt.shown(&a), Shown::Lost);
        let held = rt.lock(&a.id).unwrap().unwrap();
        assert!(rt.lock(&a.id).unwrap().is_none(), "second lock fails");
        assert_eq!(rt.shown(&a), Shown::Running);
        drop(held);
        assert_eq!(rt.shown(&a), Shown::Lost);
        // A detached job before its process started is not lost yet.
        let mut starting = a.clone();
        starting.pid = None;
        assert_eq!(rt.shown(&starting), Shown::Running);
        let mut done = a;
        done.status = Status::Finished;
        done.outcome = Some(Outcome::NoChange);
        assert_eq!(rt.shown(&done), Shown::Finished(Outcome::NoChange));
        fs::remove_dir_all(&rt.dir).unwrap();
    }

    /// What readers in other processes get without taking any lock: the
    /// writer's view of unfinished jobs, and the agent's final message.
    #[test]
    fn readers_get_stored_statuses_and_the_final_message() {
        let rt = runtime("readers");
        assert!(rt.stored_statuses().unwrap().is_empty(), "no state.json");
        let a = rt.create(|id| job(id, "abc")).unwrap();
        let mut b = rt.create(|id| job(id, "def")).unwrap();
        b.status = Status::Finished;
        b.outcome = Some(Outcome::GatesPassed);
        rt.save_job(&b).unwrap();
        rt.rebuild_state().unwrap();
        let s = rt.stored_statuses().unwrap();
        assert_eq!(s.len(), 1, "finished jobs aren't listed: {s:?}");
        assert_eq!(s[&a.id], "lost", "nobody holds its lock");

        assert_eq!(rt.final_message(&a.id).unwrap(), None, "no out.log");
        fs::write(
            rt.file(&a.id, "out.log"),
            "== atelier: agent: claude\n{\"type\":\"result\",\"result\":\"Done: fixed it.\"}\n\
             == atelier: gates: gates run\ngates: fmt: passed (0.1s)\n",
        )
        .unwrap();
        assert_eq!(
            rt.final_message(&a.id).unwrap().as_deref(),
            Some("Done: fixed it.")
        );
        let tail = rt.log_tail(&a.id, 40).unwrap().unwrap();
        assert_eq!(tail, "gates: fmt: passed (0.1s)\n", "cut at a whole line");
        fs::remove_dir_all(&rt.dir).unwrap();
    }

    #[test]
    fn state_survives_concurrent_writers() {
        let rt = runtime("concurrent");
        let threads: Vec<_> = (0..8)
            .map(|t| {
                let rt = rt.clone();
                std::thread::spawn(move || {
                    for i in 0..5 {
                        let mut j = rt.create(|id| job(id, &format!("i{t}-{i}"))).unwrap();
                        rt.event(EventKind::JobStage {
                            job: j.id.clone(),
                            stage: Stage::Agent,
                        })
                        .unwrap();
                        if i % 2 == 0 {
                            j.status = Status::Finished;
                            j.outcome = Some(Outcome::GatesPassed);
                            rt.save_job(&j).unwrap();
                        }
                        rt.rebuild_state().unwrap();
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        rt.rebuild_state().unwrap();
        let text = fs::read_to_string(rt.dir.join("state.json")).unwrap();
        let state: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(state["v"], 1);
        assert_eq!(
            state["jobs"].as_array().unwrap().len(),
            8 * 2,
            "unfinished jobs"
        );
        assert_eq!(state["recent"].as_array().unwrap().len(), RECENT);
        assert_eq!(state["running"], 0, "nobody holds a lock");
        let events = fs::read_to_string(rt.dir.join("events.jsonl")).unwrap();
        assert_eq!(events.lines().count(), 8 * 5);
        for line in events.lines() {
            let e: Event = serde_json::from_str(line).unwrap();
            assert_eq!(e.v, 1);
        }
        let leftovers = fs::read_dir(&rt.dir)
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .ends_with(".tmp")
            })
            .count();
        assert_eq!(leftovers, 0, "no temporary files left");
        fs::remove_dir_all(&rt.dir).unwrap();
    }
}
