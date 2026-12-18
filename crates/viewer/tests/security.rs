//! Security model (spec §4): Host check, token cookie, CSRF, headers, bind.

#![allow(clippy::unwrap_used)]

mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use common::{CSRF, HOST, PORT, Repo, TOKEN, get, req, send};

fn plain(uri: &str) -> axum::http::request::Builder {
    Request::builder().uri(uri).header(header::HOST, HOST)
}

#[tokio::test]
async fn wrong_host_is_rejected() {
    let (app, _) = Repo::new("sec-host", "sha1").app(None);
    for host in [
        "evil.example:7777",
        "127.0.0.1:9999",
        "localhost",
        "127.0.0.1",
    ] {
        let r = send(
            &app,
            Request::builder()
                .uri("/")
                .header(header::HOST, host)
                .header(header::COOKIE, format!("atelier-view-{PORT}={TOKEN}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{host}");
    }
    let no_host = send(
        &app,
        Request::builder().uri("/").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(no_host.status, StatusCode::FORBIDDEN);
    // The token doesn't help with a bad Host either.
    let r = send(
        &app,
        Request::builder()
            .uri(format!("/?t={TOKEN}"))
            .header(header::HOST, "evil.example:7777")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(r.header(header::SET_COOKIE).is_empty());
}

#[tokio::test]
async fn requests_without_the_cookie_are_forbidden() {
    let (app, _) = Repo::new("sec-cookie", "sha1").app(None);
    for uri in ["/", "/ledger", "/issues", "/static/htmx.min.js", "/events"] {
        let r = send(&app, plain(uri).body(Body::empty()).unwrap()).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{uri}");
    }
    let wrong = send(
        &app,
        plain("/")
            .header(header::COOKIE, format!("atelier-view-{PORT}=nope"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(wrong.status, StatusCode::FORBIDDEN);
    let other_port = send(
        &app,
        plain("/")
            .header(header::COOKIE, format!("atelier-view-1234={TOKEN}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(other_port.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn token_url_sets_a_strict_http_only_cookie_and_redirects() {
    let (app, _) = Repo::new("sec-token", "sha1").app(None);
    let r = send(
        &app,
        plain(&format!("/?t={TOKEN}")).body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert_eq!(r.header(header::LOCATION), "/");
    let cookie = r.header(header::SET_COOKIE);
    assert!(
        cookie.starts_with(&format!("atelier-view-{PORT}={TOKEN};")),
        "{cookie}"
    );
    assert!(cookie.contains("HttpOnly"));
    assert!(cookie.contains("SameSite=Strict"));

    let r = send(
        &app,
        plain(&format!("/issues?status=all&t={TOKEN}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(r.header(header::LOCATION), "/issues?status=all");

    let bad = send(&app, plain("/?t=wrong").body(Body::empty()).unwrap()).await;
    assert_eq!(bad.status, StatusCode::FORBIDDEN);
    assert!(bad.header(header::SET_COOKIE).is_empty());

    let home = get(&app, "/").await;
    assert_eq!(home.status, StatusCode::OK);
    assert!(home.body.contains("Workshop"));
}

#[tokio::test]
async fn posts_need_the_csrf_token() {
    let (app, _) = Repo::new("sec-csrf", "sha1").app(None);
    let form = |body: &str| {
        req(Method::POST, "/issues/new")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(body.to_owned()))
            .unwrap()
    };
    let missing = send(&app, form("title=x&type=bug&prio=1")).await;
    assert_eq!(missing.status, StatusCode::FORBIDDEN);
    let wrong = send(&app, form("csrf=nope&title=x&type=bug&prio=1")).await;
    assert_eq!(wrong.status, StatusCode::FORBIDDEN);

    // Right token: passes the guard (issues is not set up here, so the
    // health page answers).
    let ok = send(&app, form(&format!("csrf={CSRF}&title=x&type=bug&prio=1"))).await;
    assert_eq!(ok.status, StatusCode::OK);
    let header_ok = send(
        &app,
        req(Method::POST, "/issues/new")
            .header("x-csrf-token", CSRF)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(header_ok.status, StatusCode::OK);
}

#[tokio::test]
async fn responses_have_strict_headers_and_no_cors() {
    let (app, _) = Repo::new("sec-headers", "sha1").app(None);
    let r = send(
        &app,
        req(Method::GET, "/")
            .header(header::ORIGIN, "https://evil.example")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(
        r.header(header::CONTENT_SECURITY_POLICY)
            .contains("default-src 'self'")
    );
    assert!(
        r.header(header::CONTENT_SECURITY_POLICY)
            .contains("frame-ancestors 'none'")
    );
    assert_eq!(r.header(header::X_CONTENT_TYPE_OPTIONS), "nosniff");
    assert_eq!(r.header(header::REFERRER_POLICY), "no-referrer");
    assert!(
        r.headers
            .keys()
            .all(|k| !k.as_str().starts_with("access-control-"))
    );
    // Nothing is loaded from elsewhere.
    assert!(!r.body.contains("http://") && !r.body.contains("https://"));
}

#[tokio::test]
async fn binds_to_loopback_only() {
    assert!(viewer::bind_addr(7777).ip().is_loopback());
    assert_eq!(viewer::bind_addr(7777).port(), 7777);
    let listener = tokio::net::TcpListener::bind(viewer::bind_addr(0))
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    assert!(addr.ip().is_loopback());
    assert_ne!(addr.port(), 0);
}

#[tokio::test]
async fn static_files_are_embedded() {
    let (app, _) = Repo::new("sec-static", "sha1").app(None);
    let js = get(&app, "/static/htmx.min.js").await;
    assert_eq!(js.status, StatusCode::OK);
    assert!(
        js.header(header::CONTENT_TYPE)
            .starts_with("text/javascript")
    );
    assert!(js.body.contains("htmx"));
    assert_eq!(get(&app, "/static/app.css").await.status, StatusCode::OK);
    assert_eq!(
        get(&app, "/static/nope.js").await.status,
        StatusCode::NOT_FOUND
    );
    // SSE answers with an event stream (headers only; the body never ends).
    let resp = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        tower::ServiceExt::oneshot(
            app.clone(),
            req(Method::GET, "/events").body(Body::empty()).unwrap(),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers().get(header::CONTENT_TYPE).unwrap(),
        "text/event-stream"
    );
}
