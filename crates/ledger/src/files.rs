//! Files shared between processes, on every OS (ADR 0038).
//!
//! - Appends happen under a lock file (`Store::lock`, or the caller's own),
//!   never relying on `O_APPEND` atomicity.
//! - Rewrites go through [`write_atomic`]: a temporary file in the same
//!   directory, fsynced, then renamed. On Windows a rename fails while another
//!   process has the target open without `FILE_SHARE_DELETE`; it is retried
//!   with a short, bounded backoff, then reported clearly.
//! - Readers open, read and close at once ([`read`]); a briefly unreadable
//!   file is retried once. A final line without `\n` is a write in progress
//!   and is ignored by line readers ([`complete_lines`]).
//!
//! `atelier` and `atelier-view` use these helpers too.

use std::fs::{self, File};
use std::io::{self, Write as _};
use std::path::Path;
use std::time::Duration;

/// Backoff between rename attempts: 5, 10, 20, … ms, capped at 200 ms.
const RENAME_TRIES: u32 = 20;
/// Pause before the one retry of a failed read.
const READ_RETRY: Duration = Duration::from_millis(25);

/// Write `bytes` to `path` atomically. Readers see the old content or the
/// new one, never a mix.
///
/// # Errors
/// I/O errors; a rename still refused after about 3 s is reported as
/// "`path` is held open by another process".
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let tmp = dir.join(format!(".{name}.{}.{}.tmp", std::process::id(), unique()));
    {
        let mut f = File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    let result = rename_retrying(&tmp, path);
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Rename `from` over `to`, retrying while the target is in use.
///
/// # Errors
/// The last I/O error, or a clear "held open" error after the retries.
pub fn rename_retrying(from: &Path, to: &Path) -> io::Result<()> {
    let mut delay = Duration::from_millis(5);
    for _ in 0..RENAME_TRIES {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if busy(&e) => {
                std::thread::sleep(delay);
                delay = (delay * 2).min(Duration::from_millis(200));
            }
            Err(e) => return Err(e),
        }
    }
    fs::rename(from, to).map_err(|e| {
        if busy(&e) {
            io::Error::new(
                e.kind(),
                format!(
                    "{} is held open by another process (rename retried for ~3s): {e}",
                    to.display()
                ),
            )
        } else {
            e
        }
    })
}

/// Read a whole file; `Ok(None)` if it doesn't exist. A failure other than
/// "not found" is retried once after a short pause (a writer replacing it).
///
/// # Errors
/// The second failure.
pub fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => {
            std::thread::sleep(READ_RETRY);
            match fs::read(path) {
                Ok(b) => Ok(Some(b)),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e),
            }
        }
    }
}

/// The part of a JSONL file made of complete lines: everything up to and
/// including the last `\n`.
#[must_use]
pub fn complete_lines(bytes: &[u8]) -> &[u8] {
    bytes
        .iter()
        .rposition(|b| *b == b'\n')
        .map_or(&[][..], |i| &bytes[..=i])
}

/// Sharing violations and their cousins: worth retrying.
fn busy(e: &io::Error) -> bool {
    // ERROR_SHARING_VIOLATION (32) and ERROR_LOCK_VIOLATION (33) map to
    // `Uncategorized`/`ResourceBusy` depending on the toolchain; access
    // denied (5) is what a pending delete or an open handle gives on rename.
    matches!(
        e.kind(),
        io::ErrorKind::PermissionDenied | io::ErrorKind::ResourceBusy
    ) || matches!(e.raw_os_error(), Some(32 | 33) if cfg!(windows))
}

/// A per-process counter, so two threads never share a temporary name.
fn unique() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir()
            .join("ledger-files-tests")
            .join(format!("{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn complete_lines_drops_a_partial_last_line() {
        assert_eq!(complete_lines(b"a\nb\nc"), b"a\nb\n");
        assert_eq!(complete_lines(b"a\n"), b"a\n");
        assert_eq!(complete_lines(b"abc"), b"");
        assert_eq!(complete_lines(b""), b"");
    }

    #[test]
    fn read_of_a_missing_file_is_none() {
        let dir = scratch("missing");
        assert!(read(&dir.join("nope")).unwrap().is_none());
    }

    /// Writers replace a file while readers read it: every read sees one
    /// whole version, and no write fails (Windows sharing rules included).
    #[test]
    fn atomic_rewrites_under_concurrent_readers() {
        let dir = scratch("rewrite");
        let path = dir.join("state.json");
        write_atomic(&path, b"[0]").unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let readers: Vec<_> = (0..3)
            .map(|_| {
                let (path, stop) = (path.clone(), stop.clone());
                std::thread::spawn(move || {
                    let mut seen = 0;
                    while !stop.load(Ordering::Relaxed) {
                        let bytes = read(&path).unwrap().expect("never missing");
                        let v: Vec<u32> = serde_json::from_slice(&bytes).expect("whole");
                        assert_eq!(v.len(), 1);
                        seen += 1;
                    }
                    seen
                })
            })
            .collect();
        let writers: Vec<_> = (0..2)
            .map(|w| {
                let path = path.clone();
                std::thread::spawn(move || {
                    for i in 0..100 {
                        write_atomic(&path, format!("[{}]", w * 1000 + i).as_bytes()).unwrap();
                    }
                })
            })
            .collect();
        for w in writers {
            w.join().unwrap();
        }
        stop.store(true, Ordering::Relaxed);
        for r in readers {
            assert!(r.join().unwrap() > 0);
        }
        let leftovers = fs::read_dir(&dir).unwrap().count();
        assert_eq!(leftovers, 1, "no temporary files left behind");
    }
}
