//! Placeholder for the orchestrator. It always reports "not available"; the
//! health guard renders that for every `/orchestrator` URL. The future
//! implementation reads `<git-common-dir>/atelier/runtime/` as specified in
//! `docs/runtime-spec.md`.

use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::routing::get;
use maud::{Html, html};

use crate::source::{Health, Shell, Source};

pub struct OrchestratorSource;

impl Source for OrchestratorSource {
    fn id(&self) -> &'static str {
        "orchestrator"
    }

    fn title(&self) -> &'static str {
        "Orchestrator"
    }

    fn health(&self) -> Health {
        Health::Unavailable {
            why: "Not available yet: the orchestrator is not implemented. Its file contract is \
                  specified in docs/runtime-spec.md."
                .to_owned(),
        }
    }

    fn tile(&self) -> Html {
        html! {}
    }

    fn routes(self: Arc<Self>, _shell: Shell) -> Router {
        // Never reached while unavailable: the health guard answers first.
        Router::new().route("/", get(|| async { "" }))
    }

    fn watch_paths(&self) -> Vec<PathBuf> {
        Vec::new()
    }

    fn invalidate(&self) {}
}
