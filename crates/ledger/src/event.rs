//! Event schema v1: serde types for every ledger event.
//!
//! One event = one JSON object on one line of `events/<machine-id>.jsonl`.
//! This module does no I/O. Field order of the serialized form is part of the
//! spec (`docs/ledger-spec.md`); the tests pin it.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use ulid::Ulid;

use crate::Error;

/// The only schema version this build reads or writes.
pub const SCHEMA_VERSION: u32 = 1;

/// Marker for `"v": 1`. Deserializing any other version fails.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u32", into = "u32")]
pub struct V1;

impl TryFrom<u32> for V1 {
    type Error = Error;
    fn try_from(v: u32) -> Result<Self, Error> {
        if v == SCHEMA_VERSION {
            Ok(V1)
        } else {
            Err(Error::UnsupportedVersion(v))
        }
    }
}

impl From<V1> for u32 {
    fn from(_: V1) -> u32 {
        SCHEMA_VERSION
    }
}

/// A git object id in lowercase hex: 40 chars (SHA-1) or 64 (SHA-256).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Oid(String);

impl Oid {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// First 12 hex chars, for human output.
    pub fn short(&self) -> &str {
        &self.0[..12]
    }

    pub fn to_gix(&self) -> gix::ObjectId {
        // Validated hex of a supported length, so this cannot fail.
        gix::ObjectId::from_hex(self.0.as_bytes()).unwrap_or_else(|_| unreachable!())
    }
}

impl From<gix::ObjectId> for Oid {
    fn from(id: gix::ObjectId) -> Oid {
        Oid(id.to_hex().to_string())
    }
}

impl From<gix::Id<'_>> for Oid {
    fn from(id: gix::Id<'_>) -> Oid {
        Oid::from(id.detach())
    }
}

impl TryFrom<String> for Oid {
    type Error = Error;
    fn try_from(s: String) -> Result<Self, Error> {
        let ok = matches!(s.len(), 40 | 64)
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if ok {
            Ok(Oid(s))
        } else {
            Err(Error::InvalidOid(s))
        }
    }
}

impl FromStr for Oid {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self, Error> {
        Oid::try_from(s.to_owned())
    }
}

impl From<Oid> for String {
    fn from(o: Oid) -> String {
        o.0
    }
}

impl fmt::Display for Oid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Machine id chosen at `ledger init`. Used as a file name
/// (`events/<id>.jsonl`), hence the strict charset.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct MachineId(String);

impl MachineId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for MachineId {
    type Error = Error;
    fn try_from(s: String) -> Result<Self, Error> {
        let ok = (1..=64).contains(&s.len())
            && s.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            && !s.starts_with('-')
            && !s.ends_with('-');
        if ok {
            Ok(MachineId(s))
        } else {
            Err(Error::InvalidMachineId(s))
        }
    }
}

impl FromStr for MachineId {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self, Error> {
        MachineId::try_from(s.to_owned())
    }
}

impl From<MachineId> for String {
    fn from(m: MachineId) -> String {
        m.0
    }
}

impl fmt::Display for MachineId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A `--meta` value: inline text, or a git blob kept under `blobs/` in the ledger tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MetaValue {
    Text(String),
    Blob { blob: Oid },
}

/// Opaque provenance. Keys are free-form; the ledger attaches no meaning to them.
pub type Meta = BTreeMap<String, MetaValue>;

/// Envelope shared by every event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub v: V1,
    /// Unique, roughly time-ordered. Used for deduplication during sync.
    pub id: Ulid,
    /// Wall-clock time on the writing machine, UTC. Informational only:
    /// never used to order or resolve events across machines.
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    pub machine: MachineId,
    #[serde(flatten)]
    pub op: Op,
}

impl Event {
    /// A new v1 event with a fresh id, stamped now (UTC).
    pub fn new(machine: MachineId, op: Op) -> Event {
        Event {
            v: V1,
            id: Ulid::generate(),
            // Truncate to whole seconds: keeps lines short and canonical.
            at: OffsetDateTime::now_utc()
                .replace_nanosecond(0)
                .unwrap_or_else(|_| OffsetDateTime::now_utc()),
            machine,
            op,
        }
    }

    /// Blob ids referenced from `meta`.
    pub fn blobs(&self) -> impl Iterator<Item = &Oid> {
        let meta = match &self.op {
            Op::Init(e) => &e.meta,
            Op::Record(e) => &e.meta,
            Op::Attest(e) => &e.meta,
            Op::Promote(e) => &e.meta,
            Op::Delete(e) => &e.meta,
        };
        meta.values().filter_map(|v| match v {
            MetaValue::Blob { blob } => Some(blob),
            MetaValue::Text(_) => None,
        })
    }

    pub fn op_name(&self) -> &'static str {
        match &self.op {
            Op::Init(_) => "init",
            Op::Record(_) => "record",
            Op::Attest(_) => "attest",
            Op::Promote(_) => "promote",
            Op::Delete(_) => "delete",
        }
    }

    /// One JSONL line, without the trailing newline.
    pub fn to_line(&self) -> crate::Result<String> {
        Ok(serde_json::to_string(self)?)
    }

    /// The candidate tree this event is about, if any.
    pub fn tree(&self) -> Option<&Oid> {
        match &self.op {
            Op::Init(_) => None,
            Op::Record(e) => Some(&e.tree),
            Op::Attest(e) => Some(&e.tree),
            Op::Promote(e) => Some(&e.tree),
            Op::Delete(e) => Some(&e.tree),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    Init(Init),
    Record(Record),
    Attest(Attest),
    Promote(Promote),
    Delete(Delete),
}

/// A machine starts writing to the ledger.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Init {
    #[serde(default, skip_serializing_if = "Meta::is_empty")]
    pub meta: Meta,
}

/// A candidate tree exists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub tree: Oid,
    /// jj change id, if the caller knows it. Metadata only, never a key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Meta::is_empty")]
    pub meta: Meta,
}

/// A check result about a candidate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attest {
    pub tree: Oid,
    pub check: String,
    pub outcome: Outcome,
    #[serde(default, skip_serializing_if = "Meta::is_empty")]
    pub meta: Meta,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// The check ran and succeeded.
    Pass,
    /// The check ran and the candidate failed it.
    Fail,
    /// The check was deliberately not run (e.g. not applicable).
    Skip,
    /// The check could not run or crashed; says nothing about the candidate.
    Error,
}

/// The candidate landed in the code store as `commit`.
/// `commit^{tree}` may differ from `tree` (e.g. after a rebase onto main).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Promote {
    pub tree: Oid,
    pub commit: Oid,
    /// Ids of conflicting promote/delete events this event settles (ADR 0017).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resolves: Vec<Ulid>,
    #[serde(default, skip_serializing_if = "Meta::is_empty")]
    pub meta: Meta,
}

/// Tombstone. `gc` later drops the pin ref; the events stay forever.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delete {
    pub tree: Oid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Ids of conflicting promote/delete events this event settles (ADR 0017).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resolves: Vec<Ulid>,
    #[serde(default, skip_serializing_if = "Meta::is_empty")]
    pub meta: Meta,
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use time::macros::datetime;

    const TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
    const BLOB: &str = "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391";
    const COMMIT: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678";

    fn env(id: &str, op: Op) -> Event {
        Event {
            v: V1,
            id: Ulid::from_string(id).unwrap(),
            at: datetime!(2026-12-17 16:40:00 UTC),
            machine: "atelier-laptop".parse().unwrap(),
            op,
        }
    }

    fn oid(s: &str) -> Oid {
        s.parse().unwrap()
    }

    /// Parses `line`, checks it equals `expected`, and checks re-serializing
    /// gives back exactly `line` (field order and formatting are part of the spec).
    fn roundtrip(line: &str, expected: &Event) {
        let parsed: Event = serde_json::from_str(line).unwrap();
        assert_eq!(&parsed, expected);
        let out = serde_json::to_string(&parsed).unwrap();
        assert_eq!(out, line);
        assert!(!out.contains('\n'));
    }

    #[test]
    fn init_roundtrip() {
        roundtrip(
            r#"{"v":1,"id":"01JFG7Q2M3X8K4T9VZ5N6P0RAB","at":"2026-12-17T16:40:00Z","machine":"atelier-laptop","op":"init"}"#,
            &env("01JFG7Q2M3X8K4T9VZ5N6P0RAB", Op::Init(Init::default())),
        );
    }

    #[test]
    fn record_roundtrip() {
        let meta = Meta::from([
            ("model".into(), MetaValue::Text("opus".into())),
            ("prompt".into(), MetaValue::Blob { blob: oid(BLOB) }),
        ]);
        roundtrip(
            &format!(
                r#"{{"v":1,"id":"01JFG7R0C1D2E3F4G5H6J7K8M9","at":"2026-12-17T16:40:00Z","machine":"atelier-laptop","op":"record","tree":"{TREE}","change_id":"kxqyzmlpvwtrsnou","group":"parser-refactor","meta":{{"model":"opus","prompt":{{"blob":"{BLOB}"}}}}}}"#
            ),
            &env(
                "01JFG7R0C1D2E3F4G5H6J7K8M9",
                Op::Record(Record {
                    tree: oid(TREE),
                    change_id: Some("kxqyzmlpvwtrsnou".into()),
                    group: Some("parser-refactor".into()),
                    meta,
                }),
            ),
        );
    }

    #[test]
    fn record_minimal_roundtrip() {
        roundtrip(
            &format!(
                r#"{{"v":1,"id":"01JFG7R0C1D2E3F4G5H6J7K8MA","at":"2026-12-17T16:40:00Z","machine":"atelier-laptop","op":"record","tree":"{TREE}"}}"#
            ),
            &env(
                "01JFG7R0C1D2E3F4G5H6J7K8MA",
                Op::Record(Record {
                    tree: oid(TREE),
                    change_id: None,
                    group: None,
                    meta: Meta::new(),
                }),
            ),
        );
    }

    #[test]
    fn attest_roundtrip() {
        roundtrip(
            &format!(
                r#"{{"v":1,"id":"01JFG7S9C1D2E3F4G5H6J7K8M9","at":"2026-12-17T16:40:00Z","machine":"atelier-laptop","op":"attest","tree":"{TREE}","check":"cargo-test","outcome":"fail","meta":{{"log":{{"blob":"{BLOB}"}}}}}}"#
            ),
            &env(
                "01JFG7S9C1D2E3F4G5H6J7K8M9",
                Op::Attest(Attest {
                    tree: oid(TREE),
                    check: "cargo-test".into(),
                    outcome: Outcome::Fail,
                    meta: Meta::from([("log".into(), MetaValue::Blob { blob: oid(BLOB) })]),
                }),
            ),
        );
    }

    #[test]
    fn promote_roundtrip() {
        roundtrip(
            &format!(
                r#"{{"v":1,"id":"01JFG7TAC1D2E3F4G5H6J7K8M9","at":"2026-12-17T16:40:00Z","machine":"atelier-laptop","op":"promote","tree":"{TREE}","commit":"{COMMIT}"}}"#
            ),
            &env(
                "01JFG7TAC1D2E3F4G5H6J7K8M9",
                Op::Promote(Promote {
                    tree: oid(TREE),
                    commit: oid(COMMIT),
                    resolves: Vec::new(),
                    meta: Meta::new(),
                }),
            ),
        );
    }

    #[test]
    fn delete_roundtrip() {
        roundtrip(
            &format!(
                r#"{{"v":1,"id":"01JFG7VBC1D2E3F4G5H6J7K8M9","at":"2026-12-17T16:40:00Z","machine":"atelier-laptop","op":"delete","tree":"{TREE}","reason":"superseded","resolves":["01JFG7TAC1D2E3F4G5H6J7K8M9"]}}"#
            ),
            &env(
                "01JFG7VBC1D2E3F4G5H6J7K8M9",
                Op::Delete(Delete {
                    tree: oid(TREE),
                    reason: Some("superseded".into()),
                    resolves: vec![Ulid::from_string("01JFG7TAC1D2E3F4G5H6J7K8M9").unwrap()],
                    meta: Meta::new(),
                }),
            ),
        );
    }

    #[test]
    fn outcome_values() {
        for (o, s) in [
            (Outcome::Pass, r#""pass""#),
            (Outcome::Fail, r#""fail""#),
            (Outcome::Skip, r#""skip""#),
            (Outcome::Error, r#""error""#),
        ] {
            assert_eq!(serde_json::to_string(&o).unwrap(), s);
            assert_eq!(serde_json::from_str::<Outcome>(s).unwrap(), o);
        }
        assert!(serde_json::from_str::<Outcome>(r#""flaky""#).is_err());
    }

    #[test]
    fn rejects_other_versions() {
        let line = r#"{"v":2,"id":"01JFG7Q2M3X8K4T9VZ5N6P0RAB","at":"2026-12-17T16:40:00Z","machine":"m","op":"init"}"#;
        assert!(serde_json::from_str::<Event>(line).is_err());
    }

    #[test]
    fn rejects_unknown_op() {
        let line = r#"{"v":1,"id":"01JFG7Q2M3X8K4T9VZ5N6P0RAB","at":"2026-12-17T16:40:00Z","machine":"m","op":"run_started"}"#;
        assert!(serde_json::from_str::<Event>(line).is_err());
    }

    #[test]
    fn validates_ids() {
        assert!(
            "ABCDEF0123456789abcdef0123456789abcdef01"
                .parse::<Oid>()
                .is_err()
        );
        assert!("abc".parse::<Oid>().is_err());
        assert!(TREE.parse::<Oid>().is_ok());
        assert!("a".repeat(64).parse::<Oid>().is_ok());
        assert!("atelier-laptop".parse::<MachineId>().is_ok());
        for bad in ["", "-a", "a-", "Laptop", "a/b", "a.b", &"a".repeat(65)] {
            assert!(bad.parse::<MachineId>().is_err(), "{bad:?}");
        }
    }

    /// Every line in a `jsonl` code block of the spec must parse and re-serialize
    /// byte-for-byte. Keeps docs/ledger-spec.md in sync with this module.
    #[test]
    fn spec_examples_roundtrip() {
        let spec = include_str!("../../../docs/ledger-spec.md");
        let mut in_block = false;
        let mut seen = 0;
        for line in spec.lines() {
            match (in_block, line.trim()) {
                (false, "```jsonl") => in_block = true,
                (true, "```") => in_block = false,
                (true, l) if !l.is_empty() => {
                    let ev: Event = serde_json::from_str(l)
                        .unwrap_or_else(|e| panic!("spec example does not parse: {e}\n{l}"));
                    assert_eq!(
                        serde_json::to_string(&ev).unwrap(),
                        l,
                        "spec example is not canonical"
                    );
                    seen += 1;
                }
                _ => {}
            }
        }
        assert!(
            seen >= 5,
            "expected at least one spec example per op, found {seen}"
        );
    }
}
