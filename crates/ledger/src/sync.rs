//! `ledger sync`: fold pending events, fetch, merge, push (spec §7).
//!
//! Local object and ref writes use gix with compare-and-swap. Network
//! transport shells out to `git fetch` / `git push` (ADR 0016): explicit
//! refspecs, never `--force`, never `--prune`.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::process::{Command, Stdio};

use serde::Serialize;

use crate::event::{Event, MachineId, Oid};
use crate::state::{self, Conflict, State};
use crate::store::{
    self, BLOBS_DIR, LEDGER_REF, Lock, PIN_REF_PREFIX, Store, blob_path, events_path, pin_ref,
};
use crate::{Context, Error, Result};

/// Refspecs per `git fetch`/`git push` invocation (Windows command-line limit).
const REFSPEC_CHUNK: usize = 100;
const PUSH_ATTEMPTS: usize = 3;

#[derive(Debug, Clone)]
pub struct SyncOptions {
    pub remote: String,
    /// Fold only: no fetch, no push.
    pub offline: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeKind {
    /// Nothing to do: remote missing, equal, or behind.
    UpToDate,
    FastForward,
    Merge,
}

/// What `sync --json` prints.
#[derive(Debug, Clone, Serialize)]
pub struct SyncReport {
    pub machine: MachineId,
    pub remote: Option<String>,
    /// Pending events folded into a new ledger commit.
    pub folded: usize,
    /// `refs/ledger/main` before and after.
    pub before: Option<Oid>,
    pub after: Option<Oid>,
    pub merge: Option<MergeKind>,
    pub pushed: bool,
    pub pins_fetched: usize,
    pub pins_pushed: usize,
    pub pins_deleted_remotely: usize,
    pub conflicts: Vec<Conflict>,
}

pub fn sync(store: &Store, opts: &SyncOptions) -> Result<SyncReport> {
    let me = store.require_machine()?;
    if !opts.offline {
        validate_remote(&opts.remote)?;
        // Fetch before folding, so a machine-id collision aborts with the
        // local ledger untouched. Network I/O never runs under the lock.
        fetch_remote_ledger(store, &opts.remote)?;
    }
    // The lock covers only check + fold: a slow push must not block writers.
    let lock = store.lock()?;
    let before = store.ref_id(LEDGER_REF)?;
    if !opts.offline {
        check_own_file(store, &me, &opts.remote)?;
    }
    let folded = fold(store, &lock, &me)?;
    drop(lock);
    let mut report = SyncReport {
        machine: me.clone(),
        remote: None,
        folded,
        before,
        after: None,
        merge: None,
        pushed: false,
        pins_fetched: 0,
        pins_pushed: 0,
        pins_deleted_remotely: 0,
        conflicts: Vec::new(),
    };
    if !opts.offline {
        report.remote = Some(opts.remote.clone());
        let mut attempt = 0;
        loop {
            attempt += 1;
            let remote = ls_remote(store, &opts.remote)?;
            fetch_ledger(store, &opts.remote, &remote)?;
            report.merge = Some(merge(store, &me, &opts.remote)?);
            let synced = store.synced_events()?;
            let candidates = state::candidates(&synced);
            report.pins_fetched = fetch_pins(store, &opts.remote, &remote, &candidates)?;
            match push(store, &opts.remote, &remote, &candidates)? {
                PushResult::Done {
                    pushed,
                    pins,
                    deleted,
                } => {
                    report.pushed = pushed;
                    report.pins_pushed = pins;
                    report.pins_deleted_remotely = deleted;
                    break;
                }
                PushResult::Rejected if attempt < PUSH_ATTEMPTS => {}
                PushResult::Rejected => return Err(Error::PushRejected(opts.remote.clone())),
            }
        }
        store.write_last_sync(&opts.remote)?;
    }
    report.after = store.ref_id(LEDGER_REF)?;
    let mut cache = crate::cache::Cache::open(&store.paths.cache)?;
    cache.refresh(store)?;
    report.conflicts = state::conflicts(&store.synced_events()?);
    Ok(report)
}

// ---- fold ---------------------------------------------------------------------

/// Spec §7 step 1. Idempotent: events already in our file are skipped.
pub fn fold(store: &Store, lock: &Lock, me: &MachineId) -> Result<usize> {
    let pending = store.read_pending()?;
    if pending.is_empty() {
        return Ok(0);
    }
    let head = store.ref_id(LEDGER_REF)?;
    let base_tree = match &head {
        Some(h) => store.tree_of_commit(h)?,
        None => Oid::from(gix::ObjectId::empty_tree(store.repo.object_hash())),
    };
    let own_path = events_path(me);
    let mut own = read_file_in_tree(store, &base_tree, &own_path)?.unwrap_or_default();
    let existing: HashSet<_> = store::parse_lines(&own, &own_path, Some(me))?
        .into_iter()
        .map(|e| e.id)
        .collect();

    let mut new: Vec<&Event> = Vec::new();
    for (i, e) in pending.iter().enumerate() {
        if e.machine != *me {
            return Err(Error::WrongMachine {
                path: store.paths.pending.display().to_string(),
                line: i + 1,
                expected: me.clone(),
                found: e.machine.clone(),
            });
        }
        if !existing.contains(&e.id) {
            new.push(e);
        }
    }
    if new.is_empty() {
        store.clear_pending(lock)?;
        return Ok(0);
    }

    if !own.is_empty() && !own.ends_with(b"\n") {
        own.push(b'\n');
    }
    let mut blobs = BTreeSet::new();
    for e in &new {
        own.extend_from_slice(e.to_line()?.as_bytes());
        own.push(b'\n');
        for b in e.blobs() {
            if !store.has_object(b) {
                return Err(Error::MissingBlob(b.clone()));
            }
            blobs.insert(b.clone());
        }
    }
    let own_blob = store.write_blob(&own)?;

    let mut editor = store
        .repo
        .edit_tree(base_tree.to_gix())
        .ctx(|| "editing ledger tree".into())?;
    upsert_blob(&mut editor, &own_path, &own_blob)?;
    for b in &blobs {
        upsert_blob(&mut editor, &blob_path(b), b)?;
    }
    let tree = Oid::from(editor.write().ctx(|| "writing ledger tree".into())?);

    let msg = format!("ledger: fold {} event(s) from {me}", new.len());
    let commit = write_commit(store, me, &tree, head.as_slice(), &msg)?;
    store.update_ref(LEDGER_REF, &commit, head.as_ref(), &msg)?;
    store.clear_pending(lock)?;
    Ok(new.len())
}

// ---- merge ----------------------------------------------------------------------

/// The remote copy of `events/<me>.jsonl` must be a prefix of ours; otherwise
/// another clone writes under our machine id.
pub fn check_own_file(store: &Store, me: &MachineId, remote: &str) -> Result<()> {
    let Some(theirs) = store.ref_id(&store::remote_tracking_ref(remote))? else {
        return Ok(());
    };
    let own_path = events_path(me);
    let their_tree = store.tree_of_commit(&theirs)?;
    let their_own = read_file_in_tree(store, &their_tree, &own_path)?.unwrap_or_default();
    let our_own = match store.ref_id(LEDGER_REF)? {
        Some(l) => {
            let t = store.tree_of_commit(&l)?;
            read_file_in_tree(store, &t, &own_path)?.unwrap_or_default()
        }
        None => Vec::new(),
    };
    if our_own.starts_with(&their_own) {
        Ok(())
    } else {
        Err(Error::MachineIdDiverged(me.clone()))
    }
}

/// Spec §7 step 3: integrate `refs/ledger-remotes/<remote>/main` into `refs/ledger/main`.
pub fn merge(store: &Store, me: &MachineId, remote: &str) -> Result<MergeKind> {
    check_own_file(store, me, remote)?;
    let local = store.ref_id(LEDGER_REF)?;
    let Some(theirs) = store.ref_id(&store::remote_tracking_ref(remote))? else {
        return Ok(MergeKind::UpToDate);
    };
    let their_tree = store.tree_of_commit(&theirs)?;
    let our_tree = match &local {
        Some(l) => Some(store.tree_of_commit(l)?),
        None => None,
    };

    let (Some(ours), Some(our_tree)) = (local, our_tree) else {
        store.update_ref(LEDGER_REF, &theirs, None, "ledger: fast-forward to remote")?;
        return Ok(MergeKind::FastForward);
    };
    if ours == theirs || is_ancestor(store, &theirs, &ours)? {
        return Ok(MergeKind::UpToDate);
    }
    if is_ancestor(store, &ours, &theirs)? && !any_ours_newer(store, me, &our_tree, &their_tree)? {
        // Their copy of our file equals ours (prefix check above, and they
        // descend from us), so a fast-forward loses nothing.
        store.update_ref(
            LEDGER_REF,
            &theirs,
            Some(&ours),
            "ledger: fast-forward to remote",
        )?;
        return Ok(MergeKind::FastForward);
    }

    // True merge: start from theirs, take our own file; for other machines'
    // files keep whichever copy extends the other (ADR 0020).
    let mut editor = store
        .repo
        .edit_tree(their_tree.to_gix())
        .ctx(|| "editing ledger tree".into())?;
    let their_files: BTreeMap<MachineId, Oid> = store
        .events_files(&their_tree)?
        .into_iter()
        .map(|f| (f.machine, f.blob))
        .collect();
    for f in store.events_files(&our_tree)? {
        if f.machine != *me
            && let Some(their_blob) = their_files.get(&f.machine)
            && !ours_is_newer(store, &f.machine, &f.blob, their_blob)?
        {
            continue;
        }
        upsert_blob(&mut editor, &events_path(&f.machine), &f.blob)?;
    }
    let their_blobs = blob_entries(store, &their_tree)?;
    for b in blob_entries(store, &our_tree)? {
        if !their_blobs.contains(&b) {
            upsert_blob(&mut editor, &blob_path(&b), &b)?;
        }
    }
    let tree = Oid::from(editor.write().ctx(|| "writing merged ledger tree".into())?);
    let msg = format!("ledger: merge {remote} into {me}");
    let commit = write_commit(store, me, &tree, &[ours.clone(), theirs], &msg)?;
    store.update_ref(LEDGER_REF, &commit, Some(&ours), &msg)?;
    Ok(MergeKind::Merge)
}

// ---- transport --------------------------------------------------------------------

/// Is `name` a configured remote of this repository?
pub fn remote_exists(store: &Store, name: &str) -> Result<bool> {
    validate_remote(name)?;
    let out = git(store, &["remote"])?;
    Ok(out.lines().any(|l| l.trim() == name))
}

/// Fetch only `refs/ledger/main` into `refs/ledger-remotes/<remote>/main`
/// (used by `init` to detect machine ids already in use).
pub fn fetch_remote_ledger(store: &Store, remote: &str) -> Result<()> {
    validate_remote(remote)?;
    let refs = ls_remote(store, remote)?;
    fetch_ledger(store, remote, &refs)
}

/// Remote refs under `refs/ledger/` (main and pins).
fn ls_remote(store: &Store, remote: &str) -> Result<BTreeMap<String, Oid>> {
    let out = git(
        store,
        &[
            "ls-remote",
            remote,
            LEDGER_REF,
            &format!("{PIN_REF_PREFIX}*"),
        ],
    )?;
    let mut refs = BTreeMap::new();
    for line in out.lines() {
        if let Some((id, name)) = line.split_once('\t')
            && let Ok(id) = id.parse()
        {
            refs.insert(name.to_owned(), id);
        }
    }
    Ok(refs)
}

fn fetch_ledger(store: &Store, remote: &str, refs: &BTreeMap<String, Oid>) -> Result<()> {
    if !refs.contains_key(LEDGER_REF) {
        return Ok(());
    }
    let spec = format!("{LEDGER_REF}:{}", store::remote_tracking_ref(remote));
    git(
        store,
        &[
            "fetch",
            "--quiet",
            "--no-tags",
            "--no-write-fetch-head",
            remote,
            &spec,
        ],
    )?;
    Ok(())
}

/// Fetch remote pins we lack, except those of candidates we know are deleted.
fn fetch_pins(
    store: &Store,
    remote: &str,
    refs: &BTreeMap<String, Oid>,
    candidates: &BTreeMap<Oid, state::Candidate>,
) -> Result<usize> {
    let local = store.pins()?;
    let wanted: Vec<String> = remote_pins(refs)
        .filter(|t| !local.contains(t))
        .filter(|t| candidates.get(t).is_none_or(|c| c.state != State::Deleted))
        .map(|t| format!("{0}:{0}", pin_ref(&t)))
        .collect();
    for chunk in wanted.chunks(REFSPEC_CHUNK) {
        let mut args = vec![
            "fetch",
            "--quiet",
            "--no-tags",
            "--no-write-fetch-head",
            remote,
        ];
        args.extend(chunk.iter().map(String::as_str));
        git(store, &args)?;
    }
    Ok(wanted.len())
}

enum PushResult {
    Done {
        pushed: bool,
        pins: usize,
        deleted: usize,
    },
    Rejected,
}

fn push(
    store: &Store,
    remote: &str,
    refs: &BTreeMap<String, Oid>,
    candidates: &BTreeMap<Oid, state::Candidate>,
) -> Result<PushResult> {
    let deleted = |t: &Oid| candidates.get(t).is_some_and(|c| c.state == State::Deleted);
    let mut specs = Vec::new();
    let local_main = store.ref_id(LEDGER_REF)?;
    if let Some(main) = &local_main
        && refs.get(LEDGER_REF) != Some(main)
    {
        specs.push(format!("{LEDGER_REF}:{LEDGER_REF}"));
    }
    let remote_set: BTreeSet<Oid> = remote_pins(refs).collect();
    let pins: Vec<String> = store
        .pins()?
        .into_iter()
        .filter(|t| !remote_set.contains(t) && !deleted(t))
        .map(|t| format!("{0}:{0}", pin_ref(&t)))
        .collect();
    let deletions: Vec<String> = remote_set
        .iter()
        .filter(|t| deleted(t))
        .map(|t| format!(":{}", pin_ref(t)))
        .collect();
    let (n_pins, n_del) = (pins.len(), deletions.len());
    specs.extend(pins);
    specs.extend(deletions);
    if specs.is_empty() {
        return Ok(PushResult::Done {
            pushed: false,
            pins: 0,
            deleted: 0,
        });
    }
    // The first chunk carries refs/ledger/main; a rejection there means retry.
    for chunk in specs.chunks(REFSPEC_CHUNK) {
        let mut args = vec!["push", "--porcelain", remote];
        args.extend(chunk.iter().map(String::as_str));
        match git(store, &args) {
            Ok(_) => {}
            Err(Error::GitCommand { stderr, .. })
                if stderr.contains("rejected")
                    || stderr.contains("fetch first")
                    || stderr.contains("non-fast-forward") =>
            {
                return Ok(PushResult::Rejected);
            }
            Err(e) => return Err(e),
        }
    }
    Ok(PushResult::Done {
        pushed: true,
        pins: n_pins,
        deleted: n_del,
    })
}

fn remote_pins(refs: &BTreeMap<String, Oid>) -> impl Iterator<Item = Oid> + '_ {
    refs.keys()
        .filter_map(|name| name.strip_prefix(PIN_REF_PREFIX))
        .filter_map(|t| t.parse().ok())
}

/// Run `git --git-dir <dir> <args>`; non-zero exit becomes `Error::GitCommand`.
fn git(store: &Store, args: &[&str]) -> Result<String> {
    let program = which::which("git").map_err(|e| Error::MissingProgram {
        program: "git".to_owned(),
        detail: e.to_string(),
    })?;
    let out = Command::new(program)
        .arg("--git-dir")
        .arg(store.repo.git_dir())
        .args(args)
        .stdin(Stdio::null())
        .output()
        .ctx(|| "running git (is it on PATH?)".into())?;
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    if out.status.success() {
        Ok(stdout)
    } else {
        // `push --porcelain` reports rejections on stdout.
        let stderr = format!("{}{}", String::from_utf8_lossy(&out.stderr), stdout);
        Err(Error::GitCommand {
            command: format!("git {}", args.join(" ")),
            status: out.status.to_string(),
            stderr: stderr.trim().to_owned(),
        })
    }
}

pub fn validate_remote(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if ok {
        Ok(())
    } else {
        Err(Error::InvalidRemote(name.to_owned()))
    }
}

// ---- tree / commit helpers ------------------------------------------------------

fn read_file_in_tree(store: &Store, tree: &Oid, path: &str) -> Result<Option<Vec<u8>>> {
    let tree = store
        .repo
        .find_tree(tree.to_gix())
        .ctx(|| format!("reading ledger tree {tree}"))?;
    match tree
        .lookup_entry_by_path(path)
        .ctx(|| format!("looking up {path}"))?
    {
        Some(entry) => Ok(Some(store.read_blob(&Oid::from(entry.object_id()))?)),
        None => Ok(None),
    }
}

/// Blob ids stored under `blobs/<xx>/<oid>` in a ledger tree.
fn blob_entries(store: &Store, tree: &Oid) -> Result<BTreeSet<Oid>> {
    let mut out = BTreeSet::new();
    let tree = store
        .repo
        .find_tree(tree.to_gix())
        .ctx(|| "reading ledger tree".into())?;
    let Some(dir) = tree
        .lookup_entry_by_path(BLOBS_DIR)
        .ctx(|| "reading blobs/".into())?
    else {
        return Ok(out);
    };
    let dir = store
        .repo
        .find_tree(dir.object_id())
        .ctx(|| "reading blobs/".into())?;
    for shard in dir.iter() {
        let shard = shard.ctx(|| "reading blobs/".into())?;
        let sub = store
            .repo
            .find_tree(shard.oid().to_owned())
            .ctx(|| "reading blobs/ shard".into())?;
        for entry in sub.iter() {
            let entry = entry.ctx(|| "reading blobs/ shard".into())?;
            out.insert(Oid::from(entry.oid().to_owned()));
        }
    }
    Ok(out)
}

fn upsert_blob(editor: &mut gix::object::tree::Editor<'_>, path: &str, id: &Oid) -> Result<()> {
    editor
        .upsert(path, gix::object::tree::EntryKind::Blob, id.to_gix())
        .ctx(|| format!("adding {path} to ledger tree"))?;
    Ok(())
}

fn write_commit(
    store: &Store,
    me: &MachineId,
    tree: &Oid,
    parents: &[Oid],
    msg: &str,
) -> Result<Oid> {
    let sig = store::signature(me.as_str());
    let commit = gix::objs::Commit {
        tree: tree.to_gix(),
        parents: parents.iter().map(Oid::to_gix).collect(),
        author: sig.clone(),
        committer: sig,
        encoding: None,
        message: format!("{msg}\n").into(),
        extra_headers: Vec::new(),
    };
    let id = store
        .repo
        .write_object(&commit)
        .ctx(|| "writing ledger commit".into())?;
    Ok(Oid::from(id))
}

/// Would taking their tree lose events we have for some other machine?
fn any_ours_newer(store: &Store, me: &MachineId, ours: &Oid, theirs: &Oid) -> Result<bool> {
    let their_files: BTreeMap<MachineId, Oid> = store
        .events_files(theirs)?
        .into_iter()
        .map(|f| (f.machine, f.blob))
        .collect();
    for f in store.events_files(ours)? {
        if f.machine == *me {
            continue;
        }
        match their_files.get(&f.machine) {
            None => return Ok(true),
            Some(t) if ours_is_newer(store, &f.machine, &f.blob, t)? => return Ok(true),
            Some(_) => {}
        }
    }
    Ok(false)
}

/// For another machine's events file present on both sides: `true` if our
/// copy strictly extends theirs, `false` if theirs extends (or equals) ours,
/// an error if neither is a prefix of the other.
fn ours_is_newer(store: &Store, machine: &MachineId, ours: &Oid, theirs: &Oid) -> Result<bool> {
    if ours == theirs {
        return Ok(false);
    }
    let (o, t) = (store.read_blob(ours)?, store.read_blob(theirs)?);
    if o.starts_with(&t) {
        Ok(true)
    } else if t.starts_with(&o) {
        Ok(false)
    } else {
        Err(Error::EventsDiverged(machine.clone()))
    }
}

fn is_ancestor(store: &Store, ancestor: &Oid, descendant: &Oid) -> Result<bool> {
    store
        .repo
        .is_ancestor(ancestor.to_gix(), descendant.to_gix())
        .ctx(|| format!("checking ancestry {ancestor}..{descendant}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_names() {
        for ok in ["origin", "up-stream", "my_remote.2"] {
            assert!(validate_remote(ok).is_ok(), "{ok}");
        }
        for bad in ["", "-x", "a b", "https://example.com/r.git", "../x"] {
            assert!(validate_remote(bad).is_err(), "{bad}");
        }
    }
}
