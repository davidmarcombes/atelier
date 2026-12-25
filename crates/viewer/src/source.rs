//! The source interface: one implementation per tool, registered in
//! [`registry`]. See `docs/viewer-spec.md` §2.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use maud::Html;

use crate::layout;
use crate::sources::{issues::IssuesSource, jobs::JobsSource, ledger::LedgerSource};

/// The repository the viewer looks at. Everything per-repo hangs off this, so
/// several repositories later means several `RepoCtx`.
#[derive(Debug, Clone)]
pub struct RepoCtx {
    /// Any directory inside the repository; libraries discover the rest.
    pub dir: PathBuf,
    pub git_bug: Option<OsString>,
}

/// The repository's main workspace (the directory holding `.git`, so
/// every jj workspace of a repository gives the same one) and its git
/// common dir. `None` outside a repository.
pub fn repo_root(dir: &Path) -> Option<(PathBuf, PathBuf)> {
    let store = ledger::store::Store::discover_from(dir).ok()?;
    let common = std::path::absolute(store.repo.common_dir()).ok()?;
    let root = if common.file_name().is_some_and(|n| n == ".git") {
        common.parent()?.to_path_buf()
    } else {
        std::path::absolute(store.repo.workdir()?).ok()?
    };
    Some((root, common))
}

/// The project's name: the directory name of [`repo_root`], else of the
/// nearest directory above `dir` with `.git` or `.jj`, else of `dir`.
pub fn project_name(dir: &Path) -> String {
    let dir = std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf());
    let root = repo_root(&dir).map_or_else(
        || {
            dir.ancestors()
                .find(|d| d.join(".git").exists() || d.join(".jj").is_dir())
                .unwrap_or(&dir)
                .to_path_buf()
        },
        |(root, _)| root,
    );
    root.file_name().map_or_else(
        || "atelier".to_owned(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// Can a source show its pages?
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Health {
    Ok,
    /// The tool is usable once someone runs `fix`.
    NotSetUp {
        why: String,
        fix: String,
    },
    /// The tool can't work here (not implemented, unsupported repository).
    Unavailable {
        why: String,
    },
    /// Reading the tool's state failed.
    Error {
        message: String,
    },
}

impl Health {
    pub fn is_ok(&self) -> bool {
        *self == Health::Ok
    }

    /// CSS class and short label for nav dots and tiles.
    pub fn label(&self) -> (&'static str, &'static str) {
        match self {
            Health::Ok => ("ok", "ok"),
            Health::NotSetUp { .. } => ("setup", "not set up"),
            Health::Unavailable { .. } => ("unavailable", "not available"),
            Health::Error { .. } => ("error", "error"),
        }
    }
}

/// One tool shown by the viewer.
///
/// Methods other than `id`/`title`/`routes` may block (they call the tool's
/// library); callers run them on the blocking pool. None may panic: problems
/// are reported through [`Health`] or an error page.
pub trait Source: Send + Sync + 'static {
    /// URL prefix (`/<id>`), SSE event name, nav key.
    fn id(&self) -> &'static str;
    /// Nav label.
    fn title(&self) -> &'static str;
    /// Cheap after the first call (cached until [`Source::invalidate`]).
    fn health(&self) -> Health;
    /// Dashboard tile body; only called when healthy.
    fn tile(&self) -> Html;
    /// Pages, nested under `/<id>` behind the health guard.
    fn routes(self: Arc<Self>, shell: Shell) -> Router;
    /// Files whose changes affect this source (from the tool's library).
    fn watch_paths(&self) -> Vec<PathBuf>;
    /// A watched file changed: drop cached data.
    fn invalidate(&self);
}

/// The one place sources are registered. Order = nav order.
pub fn registry(repo: &RepoCtx) -> Vec<Arc<dyn Source>> {
    vec![
        Arc::new(LedgerSource::new(repo)),
        Arc::new(IssuesSource::new(repo)),
        Arc::new(JobsSource::new(repo)),
    ]
}

/// What every page needs: the nav (all sources), the CSRF token and the
/// project's name.
#[derive(Clone)]
pub struct Shell {
    sources: Arc<OnceLock<Vec<Arc<dyn Source>>>>,
    csrf: Arc<str>,
    project: Arc<str>,
}

impl Shell {
    pub fn new(sources: Vec<Arc<dyn Source>>, csrf: String, project: String) -> Shell {
        let cell = OnceLock::new();
        let _ = cell.set(sources);
        Shell {
            sources: Arc::new(cell),
            csrf: csrf.into(),
            project: project.into(),
        }
    }

    /// Shown in the header and page titles ([`project_name`]).
    pub fn project(&self) -> &str {
        &self.project
    }

    pub fn sources(&self) -> &[Arc<dyn Source>] {
        self.sources.get().map_or(&[], Vec::as_slice)
    }

    pub fn source(&self, id: &str) -> Option<&Arc<dyn Source>> {
        self.sources().iter().find(|s| s.id() == id)
    }

    pub fn csrf(&self) -> &str {
        &self.csrf
    }
}

/// Health cached until invalidated. Unhealthy results are re-checked after a
/// few seconds, so installing or initialising a tool shows up without a
/// restart even when no watched file changes.
#[derive(Default)]
pub struct HealthCache {
    slot: Mutex<Option<(Health, Instant)>>,
}

const RECHECK_UNHEALTHY: Duration = Duration::from_secs(5);

impl HealthCache {
    pub fn get(&self, compute: impl FnOnce() -> Health) -> Health {
        let mut slot = self
            .slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((h, at)) = slot.as_ref()
            && (h.is_ok() || at.elapsed() < RECHECK_UNHEALTHY)
        {
            return h.clone();
        }
        let h = compute();
        *slot = Some((h.clone(), Instant::now()));
        h
    }

    pub fn clear(&self) {
        *self
            .slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }
}

/// A cached value of type `T`, cleared by [`Source::invalidate`].
pub struct Cached<T> {
    slot: Mutex<Option<Arc<T>>>,
}

impl<T> Default for Cached<T> {
    fn default() -> Self {
        Cached {
            slot: Mutex::new(None),
        }
    }
}

impl<T> Cached<T> {
    /// The cached value, or `load()`'s result (cached only on success).
    pub fn get_or_load<E>(&self, load: impl FnOnce() -> Result<T, E>) -> Result<Arc<T>, E> {
        let mut slot = self
            .slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(v) = slot.as_ref() {
            return Ok(Arc::clone(v));
        }
        let v = Arc::new(load()?);
        *slot = Some(Arc::clone(&v));
        Ok(v)
    }

    pub fn clear(&self) {
        *self
            .slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }
}

/// Middleware in front of every source's routes: if the source is not
/// healthy, render the generic "not set up / not available / error" page
/// (HTTP 200) instead of calling the handler.
pub async fn health_guard(
    State((src, shell)): State<(Arc<dyn Source>, Shell)>,
    req: Request,
    next: Next,
) -> Response {
    let probe = Arc::clone(&src);
    let health = crate::blocking(move || probe.health())
        .await
        .unwrap_or_else(|| Health::Error {
            message: "health check panicked".to_owned(),
        });
    if health.is_ok() {
        next.run(req).await
    } else {
        layout::health_page(&shell, src.as_ref(), &health).into_response()
    }
}
