//! The dashboard: one tile per source. Each tile refreshes itself when its
//! source's SSE event fires.

use std::sync::Arc;

use axum::extract::State;
use axum::response::{IntoResponse, Response};
use maud::{Html, html};

use crate::AppState;
use crate::layout::{self, Page};
use crate::source::Source;

fn tile(src: &Arc<dyn Source>) -> Html {
    let health = src.health();
    let id = src.id();
    let (class, label) = health.label();
    html! {
        section.tile id={ "tile-" (id) }
            hx-get="/" hx-select={ "#tile-" (id) } hx-trigger={ "sse:" (id) } hx-swap="outerHTML" {
            h2 { a href={ "/" (id) } { (src.title()) } span class={ "dot " (class) } title=(label) {} }
            @if health.is_ok() {
                (src.tile())
            } @else {
                (layout::health_box(&health))
            }
        }
    }
}

pub async fn page(State(state): State<AppState>) -> Response {
    let shell = state.shell.clone();
    crate::blocking(move || {
        let tiles: Vec<Html> = shell.sources().iter().map(tile).collect();
        layout::page(
            &shell,
            &Page {
                active: "",
                title: "Workshop",
                uri: "/",
                live: &[],
            },
            &html! {
                h1 { "Workshop" }
                div.tiles { @for t in &tiles { (t) } }
            },
        )
        .into_response()
    })
    .await
    .unwrap_or_else(|| {
        (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "render failed",
        )
            .into_response()
    })
}
