//! Well-known meta keys (docs/ledger-spec.md, "Well-known meta keys").
//!
//! A **convention** layered on the generic `--meta` map: tools and the viewer
//! read these keys, the ledger stores them like any other key. [`validate`]
//! only produces warnings; nothing here can reject an event. The storage
//! code never depends on this module.

use std::fmt;

use serde::Serialize;

use crate::event::{Meta, MetaValue, Oid};

/// What a well-known key's value must look like.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Non-empty text.
    Text,
    /// `<agent-cli>@<version>/<config-name>`, no whitespace.
    Harness,
    /// A full hex commit id (40 or 64 characters).
    CommitId,
    /// A full hex tree id (40 or 64 characters): another candidate.
    TreeId,
    /// An integer ≥ 0 (digits only).
    Count,
    /// A decimal ≥ 0 (`12`, `0.84`).
    Decimal,
    /// A blob (`--meta key=@file`).
    Blob,
}

/// One well-known key.
#[derive(Debug, Clone, Copy)]
pub struct Key {
    pub name: &'static str,
    pub kind: Kind,
    pub meaning: &'static str,
}

/// Every well-known key, in documentation order.
pub const KEYS: &[Key] = &[
    Key {
        name: "harness",
        kind: Kind::Harness,
        meaning: "agent CLI, version and config, e.g. claude-code@2.3/atelier-min-v1",
    },
    Key {
        name: "model",
        kind: Kind::Text,
        meaning: "model id as reported by the agent",
    },
    Key {
        name: "base",
        kind: Kind::CommitId,
        meaning: "commit the candidate was started from",
    },
    Key {
        name: "tokens_in",
        kind: Kind::Count,
        meaning: "input tokens, excluding cache reads",
    },
    Key {
        name: "tokens_cached",
        kind: Kind::Count,
        meaning: "cache-read input tokens",
    },
    Key {
        name: "tokens_out",
        kind: Kind::Count,
        meaning: "output tokens",
    },
    Key {
        name: "turns",
        kind: Kind::Count,
        meaning: "agent turns / model calls",
    },
    Key {
        name: "cost_usd",
        kind: Kind::Decimal,
        meaning: "cost in USD, as reported or computed by the caller",
    },
    Key {
        name: "duration_s",
        kind: Kind::Decimal,
        meaning: "wall-clock seconds to produce the candidate",
    },
    Key {
        name: "prompt",
        kind: Kind::Blob,
        meaning: "the task prompt",
    },
    Key {
        name: "policy",
        kind: Kind::Blob,
        meaning: "the gate policy used",
    },
    Key {
        name: "rebased_from",
        kind: Kind::TreeId,
        meaning: "the candidate this tree is a rebase of: not a new attempt",
    },
    Key {
        name: "revises",
        kind: Kind::TreeId,
        meaning: "the candidate this one revises after a human asked for changes",
    },
];

/// The well-known key called `name`, if any.
pub fn key(name: &str) -> Option<&'static Key> {
    KEYS.iter().find(|k| k.name == name)
}

/// Why a well-known value can't be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    /// A text key holds a blob.
    IsBlob,
    /// A blob key holds text.
    NotBlob,
    /// Text that doesn't match the key's format.
    Malformed { expected: &'static str },
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParseError::IsBlob => f.write_str("is a blob, expected text"),
            ParseError::NotBlob => f.write_str("is text, expected a blob (use key=@file)"),
            ParseError::Malformed { expected } => write!(f, "expected {expected}"),
        }
    }
}

/// `harness`, split into its parts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Harness<'a> {
    pub agent: &'a str,
    pub version: &'a str,
    pub config: &'a str,
}

fn text<'a>(meta: &'a Meta, key: &str) -> Option<Result<&'a str, ParseError>> {
    meta.get(key).map(|v| match v {
        MetaValue::Text(s) => Ok(s.as_str()),
        MetaValue::Blob { .. } => Err(ParseError::IsBlob),
    })
}

fn blob<'a>(meta: &'a Meta, key: &str) -> Option<Result<&'a Oid, ParseError>> {
    meta.get(key).map(|v| match v {
        MetaValue::Blob { blob } => Ok(blob),
        MetaValue::Text(_) => Err(ParseError::NotBlob),
    })
}

/// Parse a count: digits only, fits in `u64`.
pub fn parse_count(s: &str) -> Option<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// Parse a non-negative decimal: digits, optionally `.` and more digits.
pub fn parse_decimal(s: &str) -> Option<f64> {
    let (int, frac) = s.split_once('.').unwrap_or((s, "0"));
    let digits = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    if !digits(int) || !digits(frac) {
        return None;
    }
    s.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Parse `<agent-cli>@<version>/<config-name>`.
pub fn parse_harness(s: &str) -> Option<Harness<'_>> {
    if s.chars().any(char::is_whitespace) {
        return None;
    }
    let (agent, rest) = s.split_once('@')?;
    let (version, config) = rest.split_once('/')?;
    let ok = !agent.is_empty()
        && !agent.contains('/')
        && !version.is_empty()
        && !version.contains('@')
        && !config.is_empty();
    ok.then_some(Harness {
        agent,
        version,
        config,
    })
}

fn malformed(expected: &'static str) -> ParseError {
    ParseError::Malformed { expected }
}

fn count(meta: &Meta, key: &str) -> Option<Result<u64, ParseError>> {
    text(meta, key).map(|r| r.and_then(|s| parse_count(s).ok_or(malformed("an integer ≥ 0"))))
}

fn decimal(meta: &Meta, key: &str) -> Option<Result<f64, ParseError>> {
    text(meta, key).map(|r| r.and_then(|s| parse_decimal(s).ok_or(malformed("a decimal ≥ 0"))))
}

pub fn harness(meta: &Meta) -> Option<Result<Harness<'_>, ParseError>> {
    text(meta, "harness").map(|r| {
        r.and_then(|s| parse_harness(s).ok_or(malformed("<agent-cli>@<version>/<config-name>")))
    })
}

pub fn model(meta: &Meta) -> Option<Result<&str, ParseError>> {
    text(meta, "model").map(|r| {
        r.and_then(|s| {
            if s.is_empty() {
                Err(malformed("non-empty text"))
            } else {
                Ok(s)
            }
        })
    })
}

pub fn base(meta: &Meta) -> Option<Result<Oid, ParseError>> {
    text(meta, "base").map(|r| {
        r.and_then(|s| {
            s.parse::<Oid>()
                .map_err(|_| malformed("a full hex commit id (40 or 64 characters)"))
        })
    })
}

pub fn tokens_in(meta: &Meta) -> Option<Result<u64, ParseError>> {
    count(meta, "tokens_in")
}

pub fn tokens_cached(meta: &Meta) -> Option<Result<u64, ParseError>> {
    count(meta, "tokens_cached")
}

pub fn tokens_out(meta: &Meta) -> Option<Result<u64, ParseError>> {
    count(meta, "tokens_out")
}

pub fn turns(meta: &Meta) -> Option<Result<u64, ParseError>> {
    count(meta, "turns")
}

pub fn cost_usd(meta: &Meta) -> Option<Result<f64, ParseError>> {
    decimal(meta, "cost_usd")
}

pub fn duration_s(meta: &Meta) -> Option<Result<f64, ParseError>> {
    decimal(meta, "duration_s")
}

pub fn prompt(meta: &Meta) -> Option<Result<&Oid, ParseError>> {
    blob(meta, "prompt")
}

pub fn policy(meta: &Meta) -> Option<Result<&Oid, ParseError>> {
    blob(meta, "policy")
}

/// A problem with a well-known key. Never an error: the event is recorded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Warning {
    pub key: String,
    /// `malformed`, `not-a-blob`, `is-a-blob` or `missing-base`.
    pub class: &'static str,
    pub message: String,
}

/// Check one key against its well-known kind.
fn check(key: &Key, meta: &Meta) -> Option<ParseError> {
    let name = key.name;
    let text_ok = |ok: fn(&str) -> bool, expected: &'static str| {
        text(meta, name)?
            .and_then(|s| {
                if ok(s) {
                    Ok(())
                } else {
                    Err(malformed(expected))
                }
            })
            .err()
    };
    match key.kind {
        Kind::Text => text_ok(|s| !s.is_empty(), "non-empty text"),
        Kind::Harness => text_ok(
            |s| parse_harness(s).is_some(),
            "<agent-cli>@<version>/<config-name>",
        ),
        Kind::CommitId => text_ok(
            |s| s.parse::<Oid>().is_ok(),
            "a full hex commit id (40 or 64 characters)",
        ),
        Kind::TreeId => text_ok(
            |s| s.parse::<Oid>().is_ok(),
            "a full hex tree id (40 or 64 characters)",
        ),
        Kind::Count => count(meta, name)?.err(),
        Kind::Decimal => decimal(meta, name)?.err(),
        Kind::Blob => blob(meta, name)?.err(),
    }
}

/// Warnings for a `record` event's meta: malformed well-known keys, and a
/// missing `base`. Unknown keys are fine.
pub fn validate(meta: &Meta) -> Vec<Warning> {
    let mut out = Vec::new();
    for key in KEYS {
        if let Some(e) = check(key, meta) {
            let class = match e {
                ParseError::IsBlob => "is-a-blob",
                ParseError::NotBlob => "not-a-blob",
                ParseError::Malformed { .. } => "malformed",
            };
            out.push(Warning {
                key: key.name.to_owned(),
                class,
                message: format!("--meta {}: {e}", key.name),
            });
        }
    }
    if !meta.contains_key("base") {
        out.push(Warning {
            key: "base".to_owned(),
            class: "missing-base",
            message: "no --meta base=<commit>: this candidate can't be replayed later".to_owned(),
        });
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const COMMIT: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678";

    fn meta(pairs: &[(&str, &str)]) -> Meta {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), MetaValue::Text((*v).to_owned())))
            .collect()
    }

    #[test]
    fn parses_values() {
        assert_eq!(parse_count("0"), Some(0));
        assert_eq!(parse_count("41200"), Some(41200));
        for bad in [
            "",
            "-1",
            "1.0",
            "1e3",
            " 1",
            "+1",
            "99999999999999999999999",
        ] {
            assert_eq!(parse_count(bad), None, "{bad:?}");
        }
        assert_eq!(parse_decimal("0.84"), Some(0.84));
        assert_eq!(parse_decimal("12"), Some(12.0));
        for bad in ["", ".5", "5.", "-1", "1e3", "NaN", "inf", "0,84"] {
            assert_eq!(parse_decimal(bad), None, "{bad:?}");
        }
        let h = parse_harness("claude-code@2.3/atelier-min-v1").unwrap();
        assert_eq!(
            (h.agent, h.version, h.config),
            ("claude-code", "2.3", "atelier-min-v1")
        );
        for bad in [
            "claude-code",
            "a@1",
            "@1/x",
            "a@/x",
            "a@1/",
            "a b@1/x",
            "a/b@1/x",
        ] {
            assert!(parse_harness(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn typed_accessors() {
        let m = meta(&[("tokens_in", "100"), ("cost_usd", "x"), ("base", COMMIT)]);
        assert_eq!(tokens_in(&m), Some(Ok(100)));
        assert!(matches!(
            cost_usd(&m),
            Some(Err(ParseError::Malformed { .. }))
        ));
        assert_eq!(tokens_out(&m), None);
        assert_eq!(base(&m).unwrap().unwrap().as_str(), COMMIT);
        let blob: Oid = COMMIT.parse().unwrap();
        let mut m = Meta::new();
        m.insert("prompt".into(), MetaValue::Text("inline".into()));
        m.insert("model".into(), MetaValue::Blob { blob });
        assert_eq!(prompt(&m), Some(Err(ParseError::NotBlob)));
        assert_eq!(model(&m), Some(Err(ParseError::IsBlob)));
    }

    #[test]
    fn validate_warns_and_never_fails() {
        let good = meta(&[
            ("harness", "claude-code@2.3/atelier-min-v1"),
            ("model", "claude-opus-5-5"),
            ("base", COMMIT),
            ("tokens_in", "41200"),
            ("tokens_out", "6100"),
            ("cost_usd", "0.84"),
            ("rebased_from", COMMIT),
            ("anything", "else"),
        ]);
        assert!(validate(&good).is_empty(), "{:?}", validate(&good));

        let bad = meta(&[
            ("harness", "claude"),
            ("turns", "-3"),
            ("prompt", "inline"),
            ("revises", "abc"),
        ]);
        let classes: Vec<(String, &str)> = validate(&bad)
            .into_iter()
            .map(|w| (w.key, w.class))
            .collect();
        assert_eq!(
            classes,
            [
                ("harness".to_owned(), "malformed"),
                ("turns".to_owned(), "malformed"),
                ("prompt".to_owned(), "not-a-blob"),
                ("revises".to_owned(), "malformed"),
                ("base".to_owned(), "missing-base"),
            ]
        );
    }
}
