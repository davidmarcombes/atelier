//! Live updates (spec §5): watch each source's files, and when one changes,
//! drop that source's caches and send an SSE event named after the source.
//! Pages listen with `hx-trigger="sse:<id>"` and re-fetch themselves.
//!
//! Watching uses `notify`. If the watcher can't start or a path can't be
//! watched, we fall back to polling file metadata (size, mtime) every few
//! seconds. Paths that don't exist yet (e.g. before `ledger init`) are retried
//! until they appear.

use std::collections::{BTreeSet, HashMap};
use std::convert::Infallible;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::response::sse::{Event, KeepAlive, Sse};
use notify::{RecursiveMode, Watcher};
use tokio::sync::broadcast;
use tokio_stream::Stream;
use tokio_stream::StreamExt as _;
use tokio_stream::wrappers::BroadcastStream;

use crate::source::Source;
use crate::{AppState, LiveMode};

/// Default polling interval for [`LiveMode::Watch`]'s fallback.
pub const FALLBACK_POLL: Duration = Duration::from_secs(3);
/// Quiet time before a burst of file events is reported once.
const DEBOUNCE: Duration = Duration::from_millis(250);
/// How often missing paths are retried.
const RETRY_MISSING: Duration = Duration::from_secs(2);

/// `GET /events`: one SSE event per changed source, named after its id.
pub async fn sse(
    State(state): State<AppState>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let stream = BroadcastStream::new(state.events.subscribe()).filter_map(|msg| {
        msg.ok()
            .map(|id| Ok(Event::default().event(id).data("changed")))
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}

/// Start the background thread for `mode`. Returns immediately.
pub fn start(sources: Vec<Arc<dyn Source>>, tx: broadcast::Sender<&'static str>, mode: LiveMode) {
    if mode == LiveMode::Off {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("atelier-view-live".to_owned())
        .spawn(move || {
            // watch_paths may run git, so compute them here, off the runtime.
            let watched: Vec<(usize, PathBuf)> = sources
                .iter()
                .enumerate()
                .flat_map(|(i, s)| s.watch_paths().into_iter().map(move |p| (i, p)))
                .collect();
            let notify = |i: usize| {
                sources[i].invalidate();
                let _ = tx.send(sources[i].id());
            };
            match mode {
                LiveMode::Poll(every) => poll(&watched, every, &notify),
                LiveMode::Watch => {
                    if let Err(e) = watch(&watched, &notify) {
                        eprintln!(
                            "atelier-view: file watching failed ({e}); polling every {}s",
                            FALLBACK_POLL.as_secs()
                        );
                        poll(&watched, FALLBACK_POLL, &notify);
                    }
                }
                LiveMode::Off => {}
            }
        });
    if let Err(e) = spawned {
        eprintln!("atelier-view: cannot start live updates: {e}");
    }
}

/// Which sources a changed path belongs to.
fn owners(watched: &[(usize, PathBuf)], path: &Path) -> BTreeSet<usize> {
    watched
        .iter()
        .filter(|(_, p)| path.starts_with(p))
        .map(|(i, _)| *i)
        .collect()
}

fn watch(watched: &[(usize, PathBuf)], notify: &dyn Fn(usize)) -> notify::Result<()> {
    let (events_tx, events_rx) = mpsc::channel();
    let mut fs_watcher = notify::recommended_watcher(events_tx)?;
    let mut missing: Vec<PathBuf> = Vec::new();
    for (_, path) in watched {
        arm(&mut fs_watcher, path, &mut missing)?;
    }
    let mut dirty: BTreeSet<usize> = BTreeSet::new();
    let mut last_retry = Instant::now();
    loop {
        match events_rx.recv_timeout(DEBOUNCE) {
            Ok(Ok(event)) => {
                for p in &event.paths {
                    dirty.extend(owners(watched, p));
                }
            }
            Ok(Err(_)) => {}
            Err(mpsc::RecvTimeoutError::Timeout) => {
                for i in std::mem::take(&mut dirty) {
                    notify(i);
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
        }
        if !missing.is_empty() && last_retry.elapsed() >= RETRY_MISSING {
            last_retry = Instant::now();
            let before = std::mem::take(&mut missing);
            for path in &before {
                arm(&mut fs_watcher, path, &mut missing)?;
                if !missing.contains(path) {
                    // It appeared: whatever created it is a change.
                    dirty.extend(owners(watched, path));
                }
            }
        }
    }
}

/// Watch `path` if it exists (directories recursively); otherwise remember it.
fn arm(
    watcher: &mut notify::RecommendedWatcher,
    path: &Path,
    missing: &mut Vec<PathBuf>,
) -> notify::Result<()> {
    if !path.exists() {
        missing.push(path.to_owned());
        return Ok(());
    }
    let mode = if path.is_dir() {
        RecursiveMode::Recursive
    } else {
        RecursiveMode::NonRecursive
    };
    match watcher.watch(path, mode) {
        Ok(()) => Ok(()),
        // Deleted between the check and the watch: retry later.
        Err(e) if matches!(e.kind, notify::ErrorKind::PathNotFound) => {
            missing.push(path.to_owned());
            Ok(())
        }
        Err(e) => Err(e),
    }
}

/// Hash of (path, size, mtime) for every file under `path`. Reads no contents.
pub fn fingerprint(path: &Path, h: &mut DefaultHasher) {
    let Ok(meta) = std::fs::metadata(path) else {
        path.hash(h);
        0u8.hash(h);
        return;
    };
    if meta.is_dir() {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(path)
            .map_or_default(|rd| rd.filter_map(|e| e.ok().map(|e| e.path())).collect());
        entries.sort();
        for e in entries {
            fingerprint(&e, h);
        }
    } else {
        path.hash(h);
        meta.len().hash(h);
        meta.modified().ok().hash(h);
    }
}

fn poll(watched: &[(usize, PathBuf)], every: Duration, notify: &dyn Fn(usize)) {
    let snapshot = || {
        let mut by_source: HashMap<usize, DefaultHasher> = HashMap::new();
        for (i, path) in watched {
            fingerprint(path, by_source.entry(*i).or_default());
        }
        by_source
            .into_iter()
            .map(|(i, h)| (i, h.finish()))
            .collect::<HashMap<usize, u64>>()
    };
    let mut last = snapshot();
    loop {
        std::thread::sleep(every);
        let now = snapshot();
        for (i, fp) in &now {
            if last.get(i) != Some(fp) {
                notify(*i);
            }
        }
        last = now;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owners_match_by_prefix() {
        let watched = vec![
            (0, PathBuf::from("/r/.git/ledger")),
            (1, PathBuf::from("/r/.git/refs/bugs")),
            (0, PathBuf::from("/r/.git/packed-refs")),
            (1, PathBuf::from("/r/.git/packed-refs")),
        ];
        assert_eq!(
            owners(&watched, Path::new("/r/.git/ledger/pending.jsonl")),
            BTreeSet::from([0])
        );
        assert_eq!(
            owners(&watched, Path::new("/r/.git/packed-refs")),
            BTreeSet::from([0, 1])
        );
        assert!(owners(&watched, Path::new("/r/.git/objects/ab")).is_empty());
    }

    #[test]
    fn fingerprint_changes_with_files() {
        let dir = std::env::temp_dir().join(format!("atelier-view-fp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap_or_default();
        let fp = || {
            let mut h = DefaultHasher::new();
            fingerprint(&dir, &mut h);
            h.finish()
        };
        let a = fp();
        std::fs::write(dir.join("x"), "1").unwrap_or_default();
        let b = fp();
        assert_ne!(a, b);
        assert_eq!(b, fp());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
