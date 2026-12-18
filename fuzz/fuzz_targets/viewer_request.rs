//! Any bytes as the parts of a request the security layer reads: form body,
//! query string and Host header. Nothing panics, and only the two loopback
//! hosts on the right port are ever accepted.
#![no_main]

use http::{HeaderMap, HeaderValue, header};
use libfuzzer_sys::fuzz_target;
use viewer::security::{Security, form_field, parse_form, split_token};

fuzz_target!(|data: &[u8]| {
    let _ = parse_form(data);
    let _ = form_field(data, "csrf");

    if let Ok(query) = std::str::from_utf8(data) {
        let (token, rest) = split_token(query);
        assert!(rest.len() <= query.len());
        if token.is_none() {
            assert!(!query.split('&').any(|p| p.starts_with("t=")));
        }
    }

    if let Ok(value) = HeaderValue::from_bytes(data) {
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, value);
        let sec = Security::fixed(7777, "token", "csrf");
        if sec.host_ok(&headers) {
            let host = String::from_utf8_lossy(data).to_ascii_lowercase();
            assert!(host == "127.0.0.1:7777" || host == "localhost:7777", "accepted {host:?}");
        }
    }
});
