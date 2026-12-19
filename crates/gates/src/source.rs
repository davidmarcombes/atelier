//! Reading git trees: the policy files of a commit, and what changed
//! between two trees. Read-only, through gix (the ledger's repository).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use gix::ObjectId;

use crate::format::{FILE, SCRIPTS_DIR};
use crate::{Error, Result, io};

fn git(what: impl std::fmt::Display, e: impl std::fmt::Display) -> Error {
    Error::Git(format!("{what}: {e}"))
}

pub fn oid(hex: &str) -> Result<ObjectId> {
    ObjectId::from_hex(hex.as_bytes()).map_err(|e| git(format!("object id {hex}"), e))
}

/// The tree of commit `commit`.
pub fn tree_of(repo: &gix::Repository, commit: ObjectId) -> Result<ObjectId> {
    repo.find_commit(commit)
        .map_err(|e| git(format!("reading commit {commit}"), e))?
        .tree_id()
        .map(gix::Id::detach)
        .map_err(|e| git(format!("reading the tree of commit {commit}"), e))
}

/// One file in a tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct File {
    pub id: ObjectId,
    pub executable: bool,
    /// A symlink or a submodule: not a regular file.
    pub special: bool,
}

/// How a path differs between two trees.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Added,
    Modified,
    Deleted,
}

/// Entries of tree `id`: name → (object, is a tree, file info).
fn entries(repo: &gix::Repository, id: ObjectId) -> Result<BTreeMap<String, (bool, File)>> {
    let tree = repo
        .find_tree(id)
        .map_err(|e| git(format!("reading tree {id}"), e))?;
    let mut out = BTreeMap::new();
    for e in tree.iter() {
        let e = e.map_err(|e| git(format!("reading tree {id}"), e))?;
        let mode = e.mode();
        out.insert(
            e.filename().to_string(),
            (
                mode.is_tree(),
                File {
                    id: e.oid().to_owned(),
                    executable: mode.is_executable(),
                    special: !mode.is_blob_or_symlink() || mode.is_link(),
                },
            ),
        );
    }
    Ok(out)
}

/// Every file under tree `id`, as `prefix/path` → file.
pub fn files(
    repo: &gix::Repository,
    id: ObjectId,
    prefix: &str,
    out: &mut BTreeMap<String, File>,
) -> Result<()> {
    for (name, (is_tree, f)) in entries(repo, id)? {
        let path = join(prefix, &name);
        if is_tree {
            files(repo, f.id, &path, out)?;
        } else {
            out.insert(path, f);
        }
    }
    Ok(())
}

fn join(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_owned()
    } else {
        format!("{prefix}/{name}")
    }
}

/// Paths that differ between trees `from` and `to`, sorted. Identical
/// subtrees are skipped without reading them.
pub fn changes(
    repo: &gix::Repository,
    from: ObjectId,
    to: ObjectId,
) -> Result<Vec<(String, Change)>> {
    let mut out = Vec::new();
    diff(repo, Some(from), Some(to), "", &mut out)?;
    Ok(out)
}

fn diff(
    repo: &gix::Repository,
    from: Option<ObjectId>,
    to: Option<ObjectId>,
    prefix: &str,
    out: &mut Vec<(String, Change)>,
) -> Result<()> {
    if from == to {
        return Ok(());
    }
    let a = from
        .map(|id| entries(repo, id))
        .transpose()?
        .unwrap_or_default();
    let b = to
        .map(|id| entries(repo, id))
        .transpose()?
        .unwrap_or_default();
    let names: std::collections::BTreeSet<&String> = a.keys().chain(b.keys()).collect();
    for name in names {
        let path = join(prefix, name);
        match (a.get(name), b.get(name)) {
            (Some((true, x)), Some((true, y))) => diff(repo, Some(x.id), Some(y.id), &path, out)?,
            (Some((true, x)), other) => {
                diff(repo, Some(x.id), None, &path, out)?;
                if let Some((false, _)) = other {
                    out.push((path, Change::Added));
                }
            }
            (other, Some((true, y))) => {
                if let Some((false, _)) = other {
                    out.push((path.clone(), Change::Deleted));
                }
                diff(repo, None, Some(y.id), &path, out)?;
            }
            (Some((false, x)), Some((false, y))) => {
                if x != y {
                    out.push((path, Change::Modified));
                }
            }
            (Some(_), None) => out.push((path, Change::Deleted)),
            (None, Some(_)) => out.push((path, Change::Added)),
            (None, None) => {}
        }
    }
    out.sort_by(|x, y| x.0.cmp(&y.0));
    Ok(())
}

/// The contents of the regular file at `path` (with `/`) in tree `tree`, or
/// `None` when there is no such file.
pub fn file_at(repo: &gix::Repository, tree: ObjectId, path: &str) -> Result<Option<Vec<u8>>> {
    let mut id = tree;
    let mut parts = path.split('/').peekable();
    while let Some(name) = parts.next() {
        let Some((is_tree, f)) = entries(repo, id)?.remove(name) else {
            return Ok(None);
        };
        match (is_tree, parts.peek().is_some()) {
            (true, true) => id = f.id,
            (false, false) if !f.special => {
                let blob = repo
                    .find_blob(f.id)
                    .map_err(|e| git(format!("reading {path}"), e))?;
                return Ok(Some(blob.data.clone()));
            }
            _ => return Ok(None),
        }
    }
    Ok(None)
}

/// The policy files of `tree`: `.atelier/gates.toml` and everything under
/// `.atelier/gates/`.
pub fn policy_files(repo: &gix::Repository, tree: ObjectId) -> Result<BTreeMap<String, File>> {
    let mut all = BTreeMap::new();
    let root = entries(repo, tree)?;
    if let Some((true, dot)) = root.get(".atelier") {
        files(repo, dot.id, ".atelier", &mut all)?;
    }
    all.retain(|p, _| p == FILE || p.starts_with(&format!("{SCRIPTS_DIR}/")));
    Ok(all)
}

/// Write `files` under `dir` (scripts executable where the tree says so).
pub fn extract(repo: &gix::Repository, files: &BTreeMap<String, File>, dir: &Path) -> Result<()> {
    for (path, f) in files {
        if f.special {
            return Err(Error::Config(format!(
                "{path} is a symlink or submodule; gate scripts must be regular files"
            )));
        }
        let mut blob = repo
            .find_blob(f.id)
            .map_err(|e| git(format!("reading {path}"), e))?;
        let target = dir.join(path);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| io(parent.display(), e))?;
        }
        std::fs::write(&target, blob.take_data()).map_err(|e| io(target.display(), e))?;
        #[cfg(unix)]
        if f.executable {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755))
                .map_err(|e| io(target.display(), e))?;
        }
    }
    Ok(())
}

/// A directory under the system temp dir, removed when dropped.
#[derive(Debug)]
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(what: &str) -> Result<TempDir> {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let dir = std::env::temp_dir().join(format!(
            "gates-{what}-{}-{}-{nanos}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).map_err(|e| io(dir.display(), e))?;
        Ok(TempDir(dir))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
