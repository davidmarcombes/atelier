//! Static files embedded in the binary. Nothing is fetched from the network.
//! Vendored files, versions and hashes: `crates/viewer/static/VENDORED.md`.

use axum::extract::Path;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};

const HTMX: &[u8] = include_bytes!("../static/htmx.min.js");
const HTMX_SSE: &[u8] = include_bytes!("../static/htmx-ext-sse.min.js");
const CSS: &[u8] = include_bytes!("../static/app.css");

/// The embedded file named `name`, with its content type.
pub fn lookup(name: &str) -> Option<(&'static str, &'static [u8])> {
    match name {
        "htmx.min.js" => Some(("text/javascript; charset=utf-8", HTMX)),
        "htmx-ext-sse.min.js" => Some(("text/javascript; charset=utf-8", HTMX_SSE)),
        "app.css" => Some(("text/css; charset=utf-8", CSS)),
        _ => None,
    }
}

pub async fn serve(Path(file): Path<String>) -> Response {
    match lookup(&file) {
        Some((ctype, bytes)) => ([(header::CONTENT_TYPE, ctype)], bytes).into_response(),
        None => (StatusCode::NOT_FOUND, "not found\n").into_response(),
    }
}
