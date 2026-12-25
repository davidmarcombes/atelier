//! `atelier-view`: a local web UI over the workshop's tools.
//!
//! - Separate process; it reads each tool's state only through that tool's
//!   library crate (ADR 0026). No sockets to other processes.
//! - Each tool is a [`source::Source`], registered in [`source::registry`].
//! - Security ([`security`]): loopback only, Host check, startup token cookie,
//!   CSRF on every POST.
//! - Live updates ([`live`]): file watching (or polling) → SSE → htmx
//!   re-fetches the affected part of the page.
//!
//! Spec: `docs/viewer-spec.md`.

pub mod home;
pub mod layout;
pub mod links;
pub mod live;
pub mod security;
pub mod source;
pub mod sources;
pub mod statics;

use std::ffi::OsString;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::middleware;
use axum::routing::get;
use tokio::sync::broadcast;

use crate::security::Security;
use crate::source::{RepoCtx, Shell};

/// Default port.
pub const DEFAULT_PORT: u16 = 7777;

/// How the UI learns that a tool's files changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveMode {
    /// File watching, falling back to polling if watching fails.
    Watch,
    /// Poll file metadata at this interval.
    Poll(Duration),
    /// No live updates (tests).
    Off,
}

/// Everything needed to build the app for one repository.
#[derive(Debug, Clone)]
pub struct Config {
    /// Any directory inside the repository.
    pub repo: PathBuf,
    pub port: u16,
    /// git-bug program for the issues source (`None`: `ISSUES_GIT_BUG` or PATH).
    pub git_bug: Option<OsString>,
    pub live: LiveMode,
}

/// Shared by every handler.
#[derive(Clone)]
pub struct AppState {
    pub shell: Shell,
    pub events: broadcast::Sender<&'static str>,
}

/// The only address the viewer listens on: loopback, never a wildcard.
pub fn bind_addr(port: u16) -> SocketAddr {
    SocketAddr::from((Ipv4Addr::LOCALHOST, port))
}

/// Build the router: sources nested under `/<id>`, each behind its health
/// guard; home, static files and SSE; security around everything.
pub fn app(config: &Config, security: Security) -> (Router, AppState) {
    let repo = RepoCtx {
        dir: config.repo.clone(),
        git_bug: config.git_bug.clone(),
    };
    let sources = source::registry(&repo);
    let security = Arc::new(security);
    let shell = Shell::new(
        sources,
        security.csrf().to_owned(),
        source::project_name(&config.repo),
    );
    let (events, _) = broadcast::channel(64);
    let state = AppState {
        shell: shell.clone(),
        events,
    };

    let mut router = Router::new()
        .route("/", get(home::page))
        .route("/events", get(live::sse))
        .route("/static/{file}", get(statics::serve))
        .route("/efficiency", get(efficiency_redirect))
        .with_state(state.clone());
    for src in shell.sources() {
        let guarded = Arc::clone(src)
            .routes(shell.clone())
            .layer(middleware::from_fn_with_state(
                (Arc::clone(src), shell.clone()),
                source::health_guard,
            ));
        router = router.nest(&format!("/{}", src.id()), guarded);
    }
    let router = router
        .fallback(layout::not_found_handler)
        .layer(middleware::from_fn_with_state(security, security::guard));
    (router, state)
}

/// `/efficiency` is the ledger source's page; keep the query string.
async fn efficiency_redirect(
    axum::extract::RawQuery(q): axum::extract::RawQuery,
) -> axum::response::Redirect {
    let to = match q {
        Some(q) if !q.is_empty() => format!("/ledger/efficiency?{q}"),
        _ => "/ledger/efficiency".to_owned(),
    };
    axum::response::Redirect::to(&to)
}

/// Bind, print the access URL, start live updates, serve until Ctrl-C.
pub async fn run(config: Config) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(bind_addr(config.port)).await?;
    let port = listener.local_addr()?.port();
    let config = Config { port, ..config };
    let security = Security::generate(port)?;
    println!(
        "atelier-view: http://127.0.0.1:{port}/?t={}",
        security.token()
    );
    println!("(open this URL once; it sets a cookie. Ctrl-C to stop.)");
    let (router, state) = app(&config, security);
    live::start(
        state.shell.sources().to_vec(),
        state.events.clone(),
        config.live,
    );
    axum::serve(listener, router)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
}

/// Run `f` on the blocking pool (library calls block).
pub async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    tokio::task::spawn_blocking(f).await.ok()
}
