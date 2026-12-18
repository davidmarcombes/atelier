//! Request security (spec §4). One middleware, applied to every route:
//!
//! 1. the `Host` header must be `127.0.0.1:<port>` or `localhost:<port>`
//!    (DNS-rebinding protection);
//! 2. `?t=<token>` with the startup token sets the session cookie
//!    (`HttpOnly; SameSite=Strict`) and redirects to the same URL without it;
//! 3. every other request needs that cookie;
//! 4. every non-GET request needs the CSRF token (form field `csrf` or header
//!    `x-csrf-token`);
//! 5. responses get CSP, frame, referrer and nosniff headers. No CORS headers,
//!    ever.

use std::sync::Arc;

use axum::body::{Body, Bytes, to_bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

/// Largest request body accepted (forms only).
pub const MAX_BODY: usize = 1 << 20;
/// Name of the CSRF form field.
pub const CSRF_FIELD: &str = "csrf";
/// Name of the CSRF header (htmx requests).
pub const CSRF_HEADER: &str = "x-csrf-token";

/// Startup secrets and the port they belong to.
#[derive(Clone)]
pub struct Security {
    port: u16,
    token: String,
    csrf: String,
}

impl std::fmt::Debug for Security {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Security")
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

fn random_hex() -> std::io::Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(std::io::Error::other)?;
    Ok(bytes.iter().fold(String::with_capacity(64), |mut s, b| {
        use std::fmt::Write as _;
        let _ = write!(s, "{b:02x}");
        s
    }))
}

/// Compare without exiting early on the first difference.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

impl Security {
    /// Fresh random token and CSRF token (32 bytes each, from the OS RNG).
    pub fn generate(port: u16) -> std::io::Result<Security> {
        Ok(Security {
            port,
            token: random_hex()?,
            csrf: random_hex()?,
        })
    }

    /// Fixed secrets, for tests.
    pub fn fixed(port: u16, token: &str, csrf: &str) -> Security {
        Security {
            port,
            token: token.to_owned(),
            csrf: csrf.to_owned(),
        }
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn csrf(&self) -> &str {
        &self.csrf
    }

    /// The session cookie's name; includes the port so two viewers on the
    /// same machine don't overwrite each other's cookie.
    pub fn cookie_name(&self) -> String {
        format!("atelier-view-{}", self.port)
    }

    pub fn host_ok(&self, headers: &HeaderMap) -> bool {
        let Some(host) = headers.get(header::HOST).and_then(|h| h.to_str().ok()) else {
            return false;
        };
        let host = host.to_ascii_lowercase();
        host == format!("127.0.0.1:{}", self.port) || host == format!("localhost:{}", self.port)
    }

    fn cookie_ok(&self, headers: &HeaderMap) -> bool {
        let name = self.cookie_name();
        headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(';'))
            .filter_map(|pair| pair.trim().split_once('='))
            .any(|(k, v)| k == name && constant_time_eq(v.as_bytes(), self.token.as_bytes()))
    }

    fn csrf_ok(&self, headers: &HeaderMap, body: &[u8]) -> bool {
        let header_ok = headers
            .get(CSRF_HEADER)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| constant_time_eq(v.as_bytes(), self.csrf.as_bytes()));
        header_ok
            || form_field(body, CSRF_FIELD)
                .is_some_and(|v| constant_time_eq(v.as_bytes(), self.csrf.as_bytes()))
    }
}

/// Decode an `application/x-www-form-urlencoded` body into ordered pairs
/// (repeated keys kept). Invalid `%` escapes are kept literally.
pub fn parse_form(body: &[u8]) -> Vec<(String, String)> {
    fn decode(s: &[u8]) -> String {
        let mut out = Vec::with_capacity(s.len());
        let mut i = 0;
        while i < s.len() {
            match s[i] {
                b'+' => out.push(b' '),
                b'%' if i + 2 < s.len() => {
                    let hex = |b: u8| (b as char).to_digit(16);
                    match (hex(s[i + 1]), hex(s[i + 2])) {
                        (Some(h), Some(l)) => {
                            out.push(u8::try_from(h * 16 + l).unwrap_or(b'?'));
                            i += 2;
                        }
                        _ => out.push(b'%'),
                    }
                }
                b => out.push(b),
            }
            i += 1;
        }
        String::from_utf8_lossy(&out).into_owned()
    }
    body.split(|b| *b == b'&')
        .filter(|part| !part.is_empty())
        .map(|part| match part.iter().position(|b| *b == b'=') {
            Some(eq) => (decode(&part[..eq]), decode(&part[eq + 1..])),
            None => (decode(part), String::new()),
        })
        .collect()
}

/// First value of `name` in a form body.
pub fn form_field(body: &[u8], name: &str) -> Option<String> {
    parse_form(body)
        .into_iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v)
}

/// `?t=<value>` from a query string, plus the query without it.
pub fn split_token(query: &str) -> (Option<String>, String) {
    let mut token = None;
    let rest: Vec<&str> = query
        .split('&')
        .filter(|part| match part.strip_prefix("t=") {
            Some(v) => {
                token = Some(v.to_owned());
                false
            }
            None => !part.is_empty(),
        })
        .collect();
    (token, rest.join("&"))
}

fn forbidden(why: &'static str) -> Response {
    (
        StatusCode::FORBIDDEN,
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        why,
    )
        .into_response()
}

/// The security middleware (see module docs).
pub async fn guard(State(sec): State<Arc<Security>>, req: Request, next: Next) -> Response {
    if !sec.host_ok(req.headers()) {
        return forbidden("forbidden: unexpected Host header\n");
    }

    let query = req.uri().query().unwrap_or_default().to_owned();
    if let (Some(t), rest) = split_token(&query) {
        if !constant_time_eq(t.as_bytes(), sec.token.as_bytes()) {
            return forbidden("forbidden: wrong token\n");
        }
        let path = req.uri().path();
        let location = if rest.is_empty() {
            path.to_owned()
        } else {
            format!("{path}?{rest}")
        };
        let cookie = format!(
            "{}={}; HttpOnly; SameSite=Strict; Path=/",
            sec.cookie_name(),
            sec.token
        );
        let mut resp = (StatusCode::SEE_OTHER, [(header::LOCATION, location)]).into_response();
        if let Ok(v) = HeaderValue::from_str(&cookie) {
            resp.headers_mut().insert(header::SET_COOKIE, v);
        }
        return with_security_headers(resp);
    }

    if !sec.cookie_ok(req.headers()) {
        return forbidden(
            "forbidden: no session. Open the URL that atelier-view printed at startup.\n",
        );
    }

    let req = if req.method() == Method::GET || req.method() == Method::HEAD {
        req
    } else {
        let (parts, body) = req.into_parts();
        let Ok(bytes): Result<Bytes, _> = to_bytes(body, MAX_BODY).await else {
            return (StatusCode::PAYLOAD_TOO_LARGE, "request body too large\n").into_response();
        };
        if !sec.csrf_ok(&parts.headers, &bytes) {
            return forbidden("forbidden: missing or wrong CSRF token\n");
        }
        Request::from_parts(parts, Body::from(bytes))
    };

    with_security_headers(next.run(req).await)
}

fn with_security_headers(mut resp: Response) -> Response {
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; \
             connect-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'",
        ),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_random_hex() {
        let a = Security::generate(1).unwrap_or_else(|_| Security::fixed(1, "x", "y"));
        assert_eq!(a.token().len(), 64);
        assert!(a.token().bytes().all(|b| b.is_ascii_hexdigit()));
        assert_ne!(a.token(), a.csrf());
    }

    #[test]
    fn splits_token_from_query() {
        assert_eq!(split_token("t=abc"), (Some("abc".into()), String::new()));
        assert_eq!(
            split_token("q=1&t=abc&x=2"),
            (Some("abc".into()), "q=1&x=2".into())
        );
        assert_eq!(split_token("q=1"), (None, "q=1".into()));
    }

    #[test]
    fn host_check_is_exact() {
        let s = Security::fixed(7777, "t", "c");
        let h = |v: &str| {
            let mut m = HeaderMap::new();
            m.insert(
                header::HOST,
                HeaderValue::from_str(v).unwrap_or(HeaderValue::from_static("x")),
            );
            m
        };
        assert!(s.host_ok(&h("127.0.0.1:7777")));
        assert!(s.host_ok(&h("localhost:7777")));
        assert!(s.host_ok(&h("LOCALHOST:7777")));
        for bad in [
            "127.0.0.1",
            "localhost",
            "evil.com:7777",
            "127.0.0.1:8888",
            "[::1]:7777",
            "127.0.0.1:7777.evil.com",
        ] {
            assert!(!s.host_ok(&h(bad)), "{bad}");
        }
        assert!(!s.host_ok(&HeaderMap::new()));
    }

    #[test]
    fn constant_time_eq_works() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"ab"));
    }

    #[test]
    fn parses_urlencoded_forms() {
        let pairs = parse_form(b"title=Fix+the%20bug&blocked_by=a1&blocked_by=b2&empty=&bad=%zz%4");
        assert_eq!(
            pairs,
            [
                ("title".into(), "Fix the bug".into()),
                ("blocked_by".into(), "a1".into()),
                ("blocked_by".into(), "b2".into()),
                ("empty".into(), String::new()),
                ("bad".into(), "%zz%4".into()),
            ]
        );
        assert_eq!(parse_form(b"x=%C3%A9")[0].1, "é");
    }

    #[test]
    fn reads_form_fields() {
        assert_eq!(form_field(b"a=1&csrf=xyz", "csrf").as_deref(), Some("xyz"));
        assert_eq!(form_field(b"a=1", "csrf"), None);
    }

    /// What a browser sends: every byte but unreserved ones percent-encoded,
    /// spaces as `+`.
    fn urlencode(s: &str) -> String {
        use std::fmt::Write as _;
        s.bytes().fold(String::new(), |mut out, b| {
            match b {
                b' ' => out.push('+'),
                b if b.is_ascii_alphanumeric() || b"-._~".contains(&b) => out.push(char::from(b)),
                b => {
                    let _ = write!(out, "%{b:02X}");
                }
            }
            out
        })
    }

    proptest::proptest! {
        /// `parse_form` inverts browser encoding, keeping order and repeats.
        #[test]
        fn parse_form_inverts_urlencoding(
            pairs in proptest::collection::vec((".*", ".*"), 0..6),
        ) {
            let body: Vec<String> = pairs
                .iter()
                .map(|(k, v)| format!("{}={}", urlencode(k), urlencode(v)))
                .collect();
            proptest::prop_assert_eq!(parse_form(body.join("&").as_bytes()), pairs);
        }

        /// Any body parses without panicking.
        #[test]
        fn parse_form_never_panics(body in proptest::collection::vec(proptest::num::u8::ANY, 0..256)) {
            let _ = parse_form(&body);
        }

        /// The token is taken out of the query and everything else is kept,
        /// in order.
        #[test]
        fn split_token_keeps_the_rest(
            parts in proptest::collection::vec("[a-su-z0-9=%]{1,8}", 0..5),
            token in proptest::option::of("[0-9a-f]{0,64}"),
            at in 0usize..6,
        ) {
            let mut all = parts.clone();
            if let Some(t) = &token {
                all.insert(at.min(all.len()), format!("t={t}"));
            }
            proptest::prop_assert_eq!(split_token(&all.join("&")), (token, parts.join("&")));
        }

        /// Equal exactly when the bytes are equal.
        #[test]
        fn constant_time_eq_is_equality(
            a in proptest::collection::vec(0u8..4, 0..6),
            b in proptest::collection::vec(0u8..4, 0..6),
        ) {
            proptest::prop_assert_eq!(constant_time_eq(&a, &b), a == b);
        }
    }
}
