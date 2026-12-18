//! One module per tool. Register new ones in [`crate::source::registry`].

pub mod efficiency;
pub mod issues;
pub mod ledger;
pub mod orchestrator;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

/// Run a page renderer on the blocking pool; a panic becomes a 500.
pub(crate) async fn render(f: impl FnOnce() -> Response + Send + 'static) -> Response {
    crate::blocking(f)
        .await
        .unwrap_or_else(|| (StatusCode::INTERNAL_SERVER_ERROR, "render failed\n").into_response())
}
