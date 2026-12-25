//! Page shell and shared fragments. All HTML is escaped by maud.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use maud::{DOCTYPE, Html, html};
use time::OffsetDateTime;

use crate::source::{Health, Shell, Source};

/// htmx settings: no eval, no inline styles (CSP stays strict).
const HTMX_CONFIG: &str = r#"{"includeIndicatorStyles":false,"allowEval":false,"allowScriptTags":false,"historyCacheSize":0}"#;

/// What a page needs besides its body.
pub struct Page<'a> {
    /// Nav entry to highlight: a source id, or `""` for home.
    pub active: &'a str,
    pub title: &'a str,
    /// The page's own URL (path and query), re-fetched on live updates.
    pub uri: &'a str,
    /// SSE events (source ids) that make this page refresh.
    pub live: &'a [&'static str],
}

/// A full HTML page. `<main>` re-fetches itself when one of `page.live`
/// fires and swaps in the new `<main>`.
pub fn page(shell: &Shell, page: &Page<'_>, body: &Html) -> Html {
    let triggers = page
        .live
        .iter()
        .map(|id| format!("sse:{id}"))
        .collect::<Vec<_>>()
        .join(", ");
    let headers = format!(r#"{{"x-csrf-token": "{}"}}"#, shell.csrf());
    html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                meta name="htmx-config" content=(HTMX_CONFIG);
                title { (page.title) " · " (shell.project()) }
                link rel="stylesheet" href="/static/app.css";
                script src="/static/htmx.min.js" defer {}
                script src="/static/htmx-ext-sse.min.js" defer {}
            }
            body hx-ext="sse" sse-connect="/events" hx-headers=(headers) {
                header.top {
                    a.brand href="/" title="atelier" { (shell.project()) }
                    nav {
                        @for src in shell.sources() {
                            a href={ "/" (src.id()) }
                              class=@if src.id() == page.active { "active" } { (src.title()) }
                        }
                    }
                }
                @if triggers.is_empty() {
                    main #main { (body) }
                } @else {
                    main #main hx-get=(page.uri) hx-trigger=(triggers)
                        hx-select="#main" hx-swap="outerHTML" { (body) }
                }
            }
        }
    }
}

/// Generic page for a source that is not healthy (HTTP 200).
pub fn health_page(shell: &Shell, src: &dyn Source, health: &Health) -> Html {
    let uri = format!("/{}", src.id());
    page(
        shell,
        &Page {
            active: src.id(),
            title: src.title(),
            uri: &uri,
            live: &[],
        },
        &html! {
            h1 { (src.title()) }
            (health_box(health))
        },
    )
}

/// Why a source is unhealthy and how to fix it.
pub fn health_box(health: &Health) -> Html {
    let (class, label) = health.label();
    html! {
        div class={ "health " (class) } {
            p.status { (label) }
            @match health {
                Health::Ok => {}
                Health::NotSetUp { why, fix } => {
                    p { (why) }
                    p { "To set it up, run:" }
                    pre.cmd { (fix) }
                }
                Health::Unavailable { why } => { p { (why) } }
                Health::Error { message } => { pre.error { (message) } }
            }
        }
    }
}

/// An error page with the given status.
pub fn error_page(shell: &Shell, status: StatusCode, active: &str, message: &str) -> Response {
    let title = status.canonical_reason().unwrap_or("Error");
    let body = page(
        shell,
        &Page {
            active,
            title,
            uri: "/",
            live: &[],
        },
        &html! {
            h1 { (title) }
            pre.error { (message) }
        },
    );
    (status, body).into_response()
}

/// Fallback for unknown URLs (no shell available here).
pub async fn not_found_handler() -> Response {
    let body = html! {
        (DOCTYPE)
        html { head { title { "Not found · atelier" } link rel="stylesheet" href="/static/app.css"; }
               body { main { h1 { "Not found" } p { a href="/" { "Home" } } } } }
    };
    (StatusCode::NOT_FOUND, body).into_response()
}

/// `2026-12-18 09:15:02Z`.
pub fn fmt_time(t: OffsetDateTime) -> String {
    let t = t.to_offset(time::UtcOffset::UTC);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}Z",
        t.year(),
        u8::from(t.month()),
        t.day(),
        t.hour(),
        t.minute(),
        t.second()
    )
}

/// A small coloured label. `class` is one of the chip classes in `app.css`.
pub fn chip(class: &str, text: &str) -> Html {
    html! { span class={ "chip " (class) } { (text) } }
}

/// Text in a `<pre>`, cut to `max_lines`, with a note when truncated.
pub fn pre_truncated(text: &str, max_lines: usize) -> Html {
    let total = text.lines().count();
    let shown: Vec<&str> = text.lines().take(max_lines).collect();
    html! {
        pre.text { (shown.join("\n")) }
        @if total > max_lines {
            p.muted { "… " (total - max_lines) " more lines" }
        }
    }
}

/// Percent-encode a path segment (everything but unreserved characters).
pub fn encode_segment(s: &str) -> String {
    use std::fmt::Write as _;
    s.bytes().fold(String::new(), |mut out, b| {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
        out
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_path_segments() {
        assert_eq!(encode_segment("bug:abc1234"), "bug%3Aabc1234");
        assert_eq!(encode_segment("a b/c"), "a%20b%2Fc");
        assert_eq!(encode_segment("plain-1.0_x~"), "plain-1.0_x~");
    }

    #[test]
    fn formats_utc_times() {
        let t = OffsetDateTime::from_unix_timestamp(0).unwrap_or(OffsetDateTime::UNIX_EPOCH);
        assert_eq!(fmt_time(t), "1970-01-01 00:00:00Z");
    }

    #[test]
    fn truncates_long_text() {
        let html = pre_truncated("a\nb\nc", 2).into_string();
        assert!(html.contains("a\nb</pre>"));
        assert!(html.contains("1 more lines"));
    }
}
