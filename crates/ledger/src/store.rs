//! Storage: git dir discovery, local files under `<git-common-dir>/ledger/`,
//! `refs/ledger/*`, blobs, and reading the ledger tree.
//! See "Layout" and "Write path" in `docs/ledger-spec.md`.

use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gix::bstr::ByteSlice;
use gix::refs::transaction::{Change, LogChange, PreviousValue, RefEdit, RefLog};

use crate::event::{Event, MachineId, Oid};
use crate::{Context, Error, Result};

/// The ledger history. Orphan ref, never checked out, written with plumbing.
pub const LEDGER_REF: &str = "refs/ledger/main";
/// Everything `sync` pushes lives under here.
pub const LEDGER_REF_NAMESPACE: &str = "refs/ledger/";
/// `refs/ledger/c/<tree>` pins a candidate tree so git gc keeps it.
pub const PIN_REF_PREFIX: &str = "refs/ledger/c/";
/// Where `sync` fetches the remote ledger: `refs/ledger-remotes/<remote>/main`.
/// Outside `refs/ledger/` so it is never pushed back, outside
/// `refs/remotes/` so jj does not import it as a bookmark.
pub const REMOTE_TRACKING_PREFIX: &str = "refs/ledger-remotes/";

/// In the ledger tree: `events/<machine-id>.jsonl`.
pub const EVENTS_DIR: &str = "events";
/// In the ledger tree: `blobs/<oid[0..2]>/<oid>`.
pub const BLOBS_DIR: &str = "blobs";

/// Local, never-synced state lives in `<git-common-dir>/ledger/`.
pub const LOCAL_DIR: &str = "ledger";
pub const PENDING_FILE: &str = "pending.jsonl";
pub const CACHE_FILE: &str = "cache.db";
pub const MACHINE_ID_FILE: &str = "machine-id";
pub const LOCK_FILE: &str = "lock";
pub const LAST_SYNC_FILE: &str = "last-sync";

/// Seconds to wait for the lock; overrides the 30 s default.
pub const LOCK_TIMEOUT_ENV: &str = "LEDGER_LOCK_TIMEOUT";
const DEFAULT_LOCK_TIMEOUT: Duration = Duration::from_secs(30);

/// Resolved paths under `<git-common-dir>/ledger/`.
#[derive(Debug, Clone)]
pub struct LocalPaths {
    pub root: PathBuf,
    pub pending: PathBuf,
    pub cache: PathBuf,
    pub machine_id: PathBuf,
    pub lock: PathBuf,
    pub last_sync: PathBuf,
}

impl LocalPaths {
    fn new(common_dir: &Path) -> LocalPaths {
        let root = common_dir.join(LOCAL_DIR);
        LocalPaths {
            pending: root.join(PENDING_FILE),
            cache: root.join(CACHE_FILE),
            machine_id: root.join(MACHINE_ID_FILE),
            lock: root.join(LOCK_FILE),
            last_sync: root.join(LAST_SYNC_FILE),
            root,
        }
    }
}

/// An opened ledger: the git repository plus local state.
pub struct Store {
    pub repo: gix::Repository,
    pub paths: LocalPaths,
}

/// Held while appending to `pending.jsonl` or syncing. Released on drop.
pub struct Lock {
    _file: File,
}

/// What a CANDIDATE argument resolved to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub tree: Oid,
    /// Set when the revision is (or peels to) a commit.
    pub commit: Option<Oid>,
}

/// One machine's events file in a ledger tree.
#[derive(Debug, Clone)]
pub struct EventsFile {
    pub machine: MachineId,
    pub blob: Oid,
    pub events: Vec<Event>,
}

impl Store {
    /// Open the repository: `git_dir` if given, else the nearest `.jj` or
    /// `.git` above the current directory (jj secondary workspaces have no
    /// `.git`; their `.jj/repo` leads to the git store).
    pub fn open(git_dir: Option<&Path>) -> Result<Store> {
        let repo = if let Some(dir) = git_dir {
            gix::open(dir).ctx(|| format!("opening git dir {}", dir.display()))?
        } else {
            let cwd = std::env::current_dir().ctx(|| "reading current directory".into())?;
            discover(&cwd)?
        };
        let paths = LocalPaths::new(repo.common_dir());
        Ok(Store { repo, paths })
    }

    /// Open the repository containing `start` (same discovery as [`Store::open`]
    /// without a git dir, but from `start` instead of the current directory).
    pub fn discover_from(start: &Path) -> Result<Store> {
        let repo = discover(start)?;
        let paths = LocalPaths::new(repo.common_dir());
        Ok(Store { repo, paths })
    }

    // ---- local files -------------------------------------------------------

    /// This clone's machine id, if `init` ran.
    pub fn machine(&self) -> Result<Option<MachineId>> {
        match fs::read_to_string(&self.paths.machine_id) {
            Ok(s) => Ok(Some(s.trim().parse()?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(Error::Io {
                what: format!("reading {}", self.paths.machine_id.display()),
                source: e,
            }),
        }
    }

    pub fn require_machine(&self) -> Result<MachineId> {
        self.machine()?.ok_or(Error::NotInitialized)
    }

    /// Write the machine id file; fails if it exists.
    pub fn write_machine(&self, machine: &MachineId) -> Result<()> {
        self.ensure_dir()?;
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&self.paths.machine_id)
            .ctx(|| format!("creating {}", self.paths.machine_id.display()))?;
        f.write_all(format!("{machine}\n").as_bytes())
            .ctx(|| format!("writing {}", self.paths.machine_id.display()))
    }

    fn ensure_dir(&self) -> Result<()> {
        fs::create_dir_all(&self.paths.root)
            .ctx(|| format!("creating {}", self.paths.root.display()))
    }

    /// Take the ledger lock, waiting up to [`lock_timeout`] for another
    /// `ledger` process to release it.
    pub fn lock(&self) -> Result<Lock> {
        self.ensure_dir()?;
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&self.paths.lock)
            .ctx(|| format!("opening {}", self.paths.lock.display()))?;
        let timeout = lock_timeout();
        let start = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Lock { _file: file }),
                Err(TryLockError::WouldBlock) if start.elapsed() < timeout => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(TryLockError::WouldBlock) => {
                    return Err(Error::LockTimeout {
                        path: self.paths.lock.clone(),
                        secs: timeout.as_secs(),
                    });
                }
                Err(TryLockError::Error(e)) => {
                    return Err(Error::Io {
                        what: format!("locking {}", self.paths.lock.display()),
                        source: e,
                    });
                }
            }
        }
    }

    /// When and where the last successful online `sync` went.
    pub fn last_sync(&self) -> Result<Option<LastSync>> {
        let bytes = crate::files::read(&self.paths.last_sync)
            .ctx(|| format!("reading {}", self.paths.last_sync.display()))?;
        Ok(bytes.and_then(|b| serde_json::from_slice(&b).ok()))
    }

    pub fn write_last_sync(&self, remote: &str) -> Result<()> {
        let rec = LastSync {
            at: time::OffsetDateTime::now_utc()
                .replace_nanosecond(0)
                .unwrap_or_else(|_| time::OffsetDateTime::now_utc()),
            remote: remote.to_owned(),
        };
        crate::files::write_atomic(&self.paths.last_sync, &serde_json::to_vec(&rec)?)
            .ctx(|| format!("writing {}", self.paths.last_sync.display()))
    }

    /// Append one event to `pending.jsonl` in a single write. The lock makes
    /// appends from several processes safe on every OS (ADR 0038).
    pub fn append_pending(&self, _lock: &Lock, event: &Event) -> Result<()> {
        let mut line = event.to_line()?;
        line.push('\n');
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.paths.pending)
            .ctx(|| format!("opening {}", self.paths.pending.display()))?;
        f.write_all(line.as_bytes())
            .ctx(|| format!("appending to {}", self.paths.pending.display()))?;
        f.sync_data()
            .ctx(|| format!("syncing {}", self.paths.pending.display()))
    }

    /// Events in `pending.jsonl`. Safe without the lock: a final line without
    /// `\n` is an append in progress and is skipped.
    pub fn read_pending(&self) -> Result<Vec<Event>> {
        let path = &self.paths.pending;
        match crate::files::read(path).ctx(|| format!("reading {}", path.display()))? {
            Some(bytes) => parse_lines(
                crate::files::complete_lines(&bytes),
                &path.display().to_string(),
                None,
            ),
            None => Ok(Vec::new()),
        }
    }

    pub fn clear_pending(&self, _lock: &Lock) -> Result<()> {
        match fs::remove_file(&self.paths.pending) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(Error::Io {
                what: format!("removing {}", self.paths.pending.display()),
                source: e,
            }),
            _ => Ok(()),
        }
    }

    // ---- revisions and objects ----------------------------------------------

    /// The git repository, for tools that read trees (`gates` extracts its
    /// policy from the base commit). Read-only use: ledger refs and files
    /// are written through this module only.
    pub fn repo(&self) -> &gix::Repository {
        &self.repo
    }

    /// Resolve a CANDIDATE argument (commit, tree, or anything peeling to them).
    pub fn resolve(&self, rev: &str) -> Result<Resolved> {
        let tree = self
            .repo
            .rev_parse_single(format!("{rev}^{{tree}}").as_str())
            .map_err(|_| Error::NotATree(rev.to_owned()))?;
        let commit = self
            .repo
            .rev_parse_single(format!("{rev}^{{commit}}").as_str())
            .ok()
            .map(Oid::from);
        Ok(Resolved {
            tree: Oid::from(tree),
            commit,
        })
    }

    pub fn resolve_commit(&self, rev: &str) -> Result<Oid> {
        self.repo
            .rev_parse_single(format!("{rev}^{{commit}}").as_str())
            .map(Oid::from)
            .map_err(|_| Error::NotACommit(rev.to_owned()))
    }

    /// Store a file as a git blob.
    pub fn write_blob_file(&self, path: &Path) -> Result<Oid> {
        let bytes = fs::read(path).ctx(|| format!("reading {}", path.display()))?;
        self.write_blob(&bytes)
    }

    pub fn write_blob(&self, bytes: &[u8]) -> Result<Oid> {
        let id = self.repo.write_blob(bytes).ctx(|| "writing blob".into())?;
        Ok(Oid::from(id))
    }

    pub fn has_object(&self, id: &Oid) -> bool {
        self.repo.has_object(id.to_gix())
    }

    // ---- refs -------------------------------------------------------------------

    pub fn ref_id(&self, name: &str) -> Result<Option<Oid>> {
        let r = self
            .repo
            .try_find_reference(name)
            .ctx(|| format!("reading {name}"))?;
        Ok(r.and_then(|r| r.target().try_id().map(|id| Oid::from(id.to_owned()))))
    }

    /// Compare-and-swap: `expected = None` means "must not exist".
    pub fn update_ref(
        &self,
        name: &str,
        new: &Oid,
        expected: Option<&Oid>,
        msg: &str,
    ) -> Result<()> {
        let expected = match expected {
            Some(old) => PreviousValue::MustExistAndMatch(gix::refs::Target::Object(old.to_gix())),
            None => PreviousValue::MustNotExist,
        };
        let edit = RefEdit {
            change: Change::Update {
                log: LogChange {
                    mode: RefLog::AndReference,
                    force_create_reflog: false,
                    message: msg.into(),
                },
                expected,
                new: gix::refs::Target::Object(new.to_gix()),
            },
            name: full_name(name)?,
            deref: false,
        };
        self.edit(edit, name)
    }

    pub fn delete_ref(&self, name: &str, expected: &Oid) -> Result<()> {
        let edit = RefEdit {
            change: Change::Delete {
                expected: PreviousValue::MustExistAndMatch(gix::refs::Target::Object(
                    expected.to_gix(),
                )),
                log: RefLog::AndReference,
            },
            name: full_name(name)?,
            deref: false,
        };
        self.edit(edit, name)
    }

    fn edit(&self, edit: RefEdit, name: &str) -> Result<()> {
        let sig = signature("ledger");
        let mut buf = gix::date::parse::TimeBuf::default();
        self.repo
            .edit_references_as(Some(edit), Some(sig.to_ref(&mut buf)))
            .map(|_| ())
            .map_err(|e| Error::Git {
                what: format!("updating {name} (concurrent update?)"),
                source: Box::new(e),
            })
    }

    /// All refs under `prefix`, with their (direct) target ids.
    pub fn refs_under(&self, prefix: &str) -> Result<Vec<(String, Oid)>> {
        let platform = self.repo.references().ctx(|| "listing refs".into())?;
        let iter = platform
            .prefixed(prefix)
            .ctx(|| format!("listing refs under {prefix}"))?;
        let mut out = Vec::new();
        for r in iter {
            let r = r.map_err(|e| Error::Git {
                what: format!("listing refs under {prefix}"),
                source: Box::new(e),
            })?;
            if let Some(id) = r.target().try_id() {
                out.push((r.name().as_bstr().to_string(), Oid::from(id.to_owned())));
            }
        }
        Ok(out)
    }

    /// Trees pinned by `refs/ledger/c/*`.
    pub fn pins(&self) -> Result<BTreeSet<Oid>> {
        Ok(self
            .refs_under(PIN_REF_PREFIX)?
            .into_iter()
            .filter_map(|(name, _)| name[PIN_REF_PREFIX.len()..].parse().ok())
            .collect())
    }

    /// Create `refs/ledger/c/<tree>` pointing at the pin commit for `tree`
    /// (see [`Store::pin_commit`]); fine if it already does.
    pub fn pin(&self, tree: &Oid) -> Result<()> {
        let name = pin_ref(tree);
        let commit = self.pin_commit(tree)?;
        match self.ref_id(&name)? {
            Some(existing) if existing == commit => Ok(()),
            Some(_) => Err(Error::PinMismatch(tree.clone())),
            None => self.update_ref(&name, &commit, None, "ledger: pin candidate"),
        }
    }

    /// The parentless commit wrapping `tree` that pins point at (ADR 0023).
    /// Deterministic (fixed identity, time 0, fixed message), so every machine
    /// writes the same commit for the same tree and pin refs never conflict.
    /// Hosts like GitHub reject refs that point directly at trees.
    pub fn pin_commit(&self, tree: &Oid) -> Result<Oid> {
        let sig = gix::actor::Signature {
            name: "ledger".into(),
            email: "pin@ledger.invalid".into(),
            time: gix::date::Time::new(0, 0),
        };
        let commit = gix::objs::Commit {
            tree: tree.to_gix(),
            parents: Vec::<gix::ObjectId>::new().into(),
            author: sig.clone(),
            committer: sig,
            encoding: None,
            message: format!("ledger: pin {tree}\n").into(),
            extra_headers: Vec::new(),
        };
        let id = self
            .repo
            .write_object(&commit)
            .ctx(|| format!("writing pin commit for {tree}"))?;
        Ok(Oid::from(id))
    }

    /// Drop `refs/ledger/c/<tree>` if present. Returns whether it existed.
    pub fn unpin(&self, tree: &Oid) -> Result<bool> {
        let name = pin_ref(tree);
        match self.ref_id(&name)? {
            Some(existing) => {
                self.delete_ref(&name, &existing)?;
                Ok(true)
            }
            None => Ok(false),
        }
    }

    // ---- ledger tree --------------------------------------------------------------

    pub fn tree_of_commit(&self, commit: &Oid) -> Result<Oid> {
        let c = self
            .repo
            .find_commit(commit.to_gix())
            .ctx(|| format!("reading ledger commit {commit}"))?;
        let tree = c
            .tree_id()
            .ctx(|| format!("reading tree of ledger commit {commit}"))?;
        Ok(Oid::from(tree))
    }

    /// All `events/*.jsonl` files in a ledger tree, sorted by machine id.
    pub fn events_files(&self, tree: &Oid) -> Result<Vec<EventsFile>> {
        let tree = self
            .repo
            .find_tree(tree.to_gix())
            .ctx(|| format!("reading ledger tree {tree}"))?;
        let Some(dir) = tree
            .lookup_entry_by_path(EVENTS_DIR)
            .ctx(|| "reading events/".into())?
        else {
            return Ok(Vec::new());
        };
        let dir = self
            .repo
            .find_tree(dir.object_id())
            .ctx(|| "reading events/".into())?;
        let mut files = Vec::new();
        for entry in dir.iter() {
            let entry = entry.ctx(|| "reading events/".into())?;
            let name = entry.filename().to_str_lossy().into_owned();
            let Some(machine) = name.strip_suffix(".jsonl") else {
                continue;
            };
            let machine: MachineId = machine.parse()?;
            let blob = Oid::from(entry.oid().to_owned());
            let bytes = self.read_blob(&blob)?;
            let events = parse_lines(&bytes, &format!("events/{name}"), Some(&machine))?;
            files.push(EventsFile {
                machine,
                blob,
                events,
            });
        }
        files.sort_by(|a, b| a.machine.cmp(&b.machine));
        Ok(files)
    }

    pub fn read_blob(&self, id: &Oid) -> Result<Vec<u8>> {
        let mut blob = self
            .repo
            .find_blob(id.to_gix())
            .ctx(|| format!("reading blob {id}"))?;
        Ok(blob.take_data())
    }

    /// Does any known ledger (local or fetched) already have `events/<machine>.jsonl`?
    pub fn machine_known(&self, machine: &MachineId) -> Result<bool> {
        let mut heads: Vec<Oid> = self.ref_id(LEDGER_REF)?.into_iter().collect();
        heads.extend(
            self.refs_under(REMOTE_TRACKING_PREFIX)?
                .into_iter()
                .map(|(_, id)| id),
        );
        for head in heads {
            let tree = self.tree_of_commit(&head)?;
            if self
                .events_files(&tree)?
                .iter()
                .any(|f| f.machine == *machine)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Synced events from `refs/ledger/main`, grouped by machine in file order.
    pub fn synced_events(&self) -> Result<Vec<Event>> {
        let Some(head) = self.ref_id(LEDGER_REF)? else {
            return Ok(Vec::new());
        };
        let tree = self.tree_of_commit(&head)?;
        Ok(self
            .events_files(&tree)?
            .into_iter()
            .flat_map(|f| f.events)
            .collect())
    }
}

/// Contents of `<git-common-dir>/ledger/last-sync` (local, never synced).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LastSync {
    #[serde(with = "time::serde::rfc3339")]
    pub at: time::OffsetDateTime,
    pub remote: String,
}

/// How long [`Store::lock`] waits: `LEDGER_LOCK_TIMEOUT` seconds if set and
/// valid, else 30 s.
pub fn lock_timeout() -> Duration {
    std::env::var(LOCK_TIMEOUT_ENV)
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .map_or(DEFAULT_LOCK_TIMEOUT, Duration::from_secs)
}

pub fn pin_ref(tree: &Oid) -> String {
    format!("{PIN_REF_PREFIX}{tree}")
}

pub fn remote_tracking_ref(remote: &str) -> String {
    format!("{REMOTE_TRACKING_PREFIX}{remote}/main")
}

pub fn blob_path(id: &Oid) -> String {
    format!("{BLOBS_DIR}/{}/{id}", &id.as_str()[..2])
}

pub fn events_path(machine: &MachineId) -> String {
    format!("{EVENTS_DIR}/{machine}.jsonl")
}

/// Signature used for ledger commits and reflog entries. Deliberately not the
/// user's identity: the ledger is machine-written.
pub fn signature(who: &str) -> gix::actor::Signature {
    gix::actor::Signature {
        name: "ledger".into(),
        email: format!("{who}@ledger.invalid").into(),
        time: gix::date::Time::now_utc(),
    }
}

fn full_name(name: &str) -> Result<gix::refs::FullName> {
    name.try_into()
        .map_err(|e: gix::validate::reference::name::Error| Error::Git {
            what: format!("invalid ref name {name}"),
            source: Box::new(e),
        })
}

/// Parse JSONL. When `machine` is given, every event must belong to it.
pub fn parse_lines(bytes: &[u8], path: &str, machine: Option<&MachineId>) -> Result<Vec<Event>> {
    let mut out = Vec::new();
    for (i, line) in bytes.split(|b| *b == b'\n').enumerate() {
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let event: Event = serde_json::from_slice(line).map_err(|source| Error::CorruptEvent {
            path: path.to_owned(),
            line: i + 1,
            source,
        })?;
        if let Some(expected) = machine
            && event.machine != *expected
        {
            return Err(Error::WrongMachine {
                path: path.to_owned(),
                line: i + 1,
                expected: expected.clone(),
                found: event.machine,
            });
        }
        out.push(event);
    }
    Ok(out)
}

/// Nearest `.jj/repo` or `.git` from `start` upwards.
fn discover(start: &Path) -> Result<gix::Repository> {
    for dir in start.ancestors() {
        let jj_repo = dir.join(".jj").join("repo");
        if jj_repo.exists()
            && let Some(git_dir) = jj_git_dir(&jj_repo)?
        {
            return gix::open(&git_dir).ctx(|| format!("opening {}", git_dir.display()));
        }
        if dir.join(".git").exists() {
            return gix::discover(dir).ctx(|| format!("opening {}", dir.display()));
        }
    }
    Err(Error::NoRepository(start.to_path_buf()))
}

/// Follow `.jj/repo` (a dir, or a file pointing at the main workspace's
/// `.jj/repo`) to `store/git_target`. `None` if the store is not git-backed.
fn jj_git_dir(jj_repo: &Path) -> Result<Option<PathBuf>> {
    let repo_dir = if jj_repo.is_file() {
        let target =
            fs::read_to_string(jj_repo).ctx(|| format!("reading {}", jj_repo.display()))?;
        let target = PathBuf::from(target.trim());
        if target.is_absolute() {
            target
        } else {
            jj_repo.parent().unwrap_or(jj_repo).join(target)
        }
    } else {
        jj_repo.to_path_buf()
    };
    let store = repo_dir.join("store");
    let git_target = store.join("git_target");
    match fs::read_to_string(&git_target) {
        Ok(t) => {
            let t = PathBuf::from(t.trim());
            Ok(Some(normalize(&if t.is_absolute() {
                t
            } else {
                store.join(t)
            })))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Error::Io {
            what: format!("reading {}", git_target.display()),
            source: e,
        }),
    }
}

/// Lexically resolve `.` and `..` (jj stores `git_target` as `../../../.git`).
fn normalize(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(c);
                }
            }
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_jj_git_target() {
        let p = normalize(Path::new("/r/.jj/repo/store/../../../.git"));
        assert_eq!(p, Path::new("/r/.git"));
    }

    #[test]
    fn layout_paths() {
        let t: Oid = "4b825dc642cb6eb9a060e54bf8d69288fbee4904"
            .parse()
            .unwrap_or_else(|_| unreachable!());
        assert_eq!(
            blob_path(&t),
            "blobs/4b/4b825dc642cb6eb9a060e54bf8d69288fbee4904"
        );
        assert_eq!(
            pin_ref(&t),
            "refs/ledger/c/4b825dc642cb6eb9a060e54bf8d69288fbee4904"
        );
        assert_eq!(
            remote_tracking_ref("origin"),
            "refs/ledger-remotes/origin/main"
        );
    }

    #[test]
    fn parse_lines_checks_machine() {
        let line = br#"{"v":1,"id":"01JFG7Q2M3X8K4T9VZ5N6P0RAB","at":"2026-12-17T16:40:00Z","machine":"a","op":"init"}"#;
        let a: MachineId = "a".parse().unwrap_or_else(|_| unreachable!());
        let b: MachineId = "b".parse().unwrap_or_else(|_| unreachable!());
        assert_eq!(
            parse_lines(line, "x", Some(&a)).map(|v| v.len()).ok(),
            Some(1)
        );
        assert!(matches!(
            parse_lines(line, "x", Some(&b)),
            Err(Error::WrongMachine { .. })
        ));
        let bad = b"{\"v\":1}\n";
        assert!(matches!(
            parse_lines(bad, "x", None),
            Err(Error::CorruptEvent { line: 1, .. })
        ));
    }
}
