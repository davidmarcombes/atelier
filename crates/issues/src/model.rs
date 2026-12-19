//! Pure: structured labels (spec §2) and the typed [`Issue`] built from a
//! git-bug issue. No I/O.

use std::fmt;

use crate::gitbug::{RawIssue, Status};
use crate::{Error, Result};

/// Number of hex chars in a git-bug entity id.
pub const ID_LEN: usize = 64;
/// Number of hex chars shown as a short id (git-bug's human id).
pub const SHORT_LEN: usize = 7;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    Bug,
    Feat,
    Chore,
    Epic,
}

impl Kind {
    pub const ALL: [Kind; 4] = [Kind::Bug, Kind::Feat, Kind::Chore, Kind::Epic];

    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Bug => "bug",
            Kind::Feat => "feat",
            Kind::Chore => "chore",
            Kind::Epic => "epic",
        }
    }

    pub fn parse(s: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

/// Priority 0 (most urgent) to 3.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Prio(u8);

impl Prio {
    pub const MAX: u8 = 3;

    pub fn new(n: u8) -> Option<Prio> {
        (n <= Self::MAX).then_some(Prio(n))
    }

    pub fn get(self) -> u8 {
        self.0
    }
}

/// A stored relation. Only this direction is stored; the reverse is computed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Relation {
    BlockedBy,
    Parent,
    FoundIn,
}

impl Relation {
    pub const ALL: [Relation; 3] = [Relation::BlockedBy, Relation::Parent, Relation::FoundIn];

    /// Label prefix, without the colon.
    pub fn prefix(self) -> &'static str {
        match self {
            Relation::BlockedBy => "blocked-by",
            Relation::Parent => "parent",
            Relation::FoundIn => "found-in",
        }
    }
}

impl fmt::Display for Relation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.prefix())
    }
}

/// `state:doing`: an agent or a person is working on it.
pub const DOING: &str = "state:doing";
/// `state:review`: a candidate waits for a human decision (ADR 0040).
pub const REVIEW: &str = "state:review";

/// Where an open issue is in its work, besides open/closed. At most one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Doing,
    Review,
}

impl State {
    pub fn label(self) -> &'static str {
        match self {
            State::Doing => DOING,
            State::Review => REVIEW,
        }
    }
}

/// One label, classified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Label {
    Kind(Kind),
    Prio(Prio),
    Doing,
    Review,
    Relation(Relation, String),
    /// A known prefix with a bad value, e.g. `p:7` or `parent:abc`.
    Invalid {
        label: String,
        reason: String,
    },
    /// No known prefix. Allowed; `lint` warns.
    Other(String),
}

pub fn is_full_id(s: &str) -> bool {
    s.len() == ID_LEN
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn short(id: &str) -> &str {
    id.get(..SHORT_LEN).unwrap_or(id)
}

impl Label {
    pub fn parse(label: &str) -> Label {
        let invalid = |reason: &str| Label::Invalid {
            label: label.to_owned(),
            reason: reason.to_owned(),
        };
        let Some((prefix, value)) = label.split_once(':') else {
            return Label::Other(label.to_owned());
        };
        match prefix {
            "type" => Kind::parse(value).map_or_else(
                || invalid("type must be one of bug, feat, chore, epic"),
                Label::Kind,
            ),
            "p" => value
                .parse::<u8>()
                .ok()
                .filter(|_| value.len() == 1)
                .and_then(Prio::new)
                .map_or_else(|| invalid("priority must be 0, 1, 2 or 3"), Label::Prio),
            "state" if value == "doing" => Label::Doing,
            "state" if value == "review" => Label::Review,
            "state" => invalid("the states are `state:doing` and `state:review`"),
            _ => match Relation::ALL.into_iter().find(|r| r.prefix() == prefix) {
                Some(rel) if is_full_id(value) => Label::Relation(rel, value.to_owned()),
                Some(_) => invalid("relation labels need a full 64-hex issue id"),
                None => Label::Other(label.to_owned()),
            },
        }
    }
}

pub fn kind_label(kind: Kind) -> String {
    format!("type:{}", kind.as_str())
}

pub fn prio_label(prio: Prio) -> String {
    format!("p:{}", prio.get())
}

pub fn relation_label(rel: Relation, full_id: &str) -> String {
    format!("{}:{full_id}", rel.prefix())
}

/// A git-bug issue with its structured labels decoded. Duplicates are kept
/// (as lists) so `lint` can report them; accessors pick a sensible value.
#[derive(Debug, Clone)]
pub struct Issue {
    pub id: String,
    pub human_id: String,
    pub title: String,
    pub status: Status,
    pub created: i64,
    pub created_time: String,
    pub created_lamport: u64,
    pub author: String,
    pub labels: Vec<String>,
    pub kinds: Vec<Kind>,
    pub prios: Vec<Prio>,
    pub doing: bool,
    /// `state:review`.
    pub review: bool,
    pub blocked_by: Vec<String>,
    pub parents: Vec<String>,
    pub found_in: Vec<String>,
    pub invalid: Vec<(String, String)>,
    pub other: Vec<String>,
}

impl Issue {
    pub fn from_raw(raw: &RawIssue) -> Issue {
        let issue = Issue {
            id: raw.id.clone(),
            human_id: raw.human_id.clone(),
            title: raw.title.clone(),
            status: raw.status,
            created: raw.create_time.timestamp,
            created_time: raw.create_time.time.clone(),
            created_lamport: raw.create_time.lamport,
            author: raw.author.name.clone(),
            labels: Vec::new(),
            kinds: Vec::new(),
            prios: Vec::new(),
            doing: false,
            review: false,
            blocked_by: Vec::new(),
            parents: Vec::new(),
            found_in: Vec::new(),
            invalid: Vec::new(),
            other: Vec::new(),
        };
        issue.relabel(raw.labels().iter().cloned())
    }

    /// The same issue with `labels` instead (re-decoded, sorted like git-bug).
    /// Used to report the state after a label change without re-listing.
    #[must_use]
    pub fn relabel(&self, labels: impl IntoIterator<Item = String>) -> Issue {
        let mut labels: Vec<String> = labels.into_iter().collect();
        labels.sort();
        labels.dedup();
        let mut issue = Issue {
            labels: Vec::new(),
            kinds: Vec::new(),
            prios: Vec::new(),
            doing: false,
            review: false,
            blocked_by: Vec::new(),
            parents: Vec::new(),
            found_in: Vec::new(),
            invalid: Vec::new(),
            other: Vec::new(),
            ..self.clone()
        };
        for label in &labels {
            match Label::parse(label) {
                Label::Kind(k) => issue.kinds.push(k),
                Label::Prio(p) => issue.prios.push(p),
                Label::Doing => issue.doing = true,
                Label::Review => issue.review = true,
                Label::Relation(rel, id) => issue.relation_mut(rel).push(id),
                Label::Invalid { label, reason } => issue.invalid.push((label, reason)),
                Label::Other(l) => issue.other.push(l),
            }
        }
        issue.labels = labels;
        issue
    }

    /// Labels after adding `add` and removing `remove`.
    #[must_use]
    pub fn with_changes(&self, add: &[String], remove: &[String]) -> Issue {
        self.relabel(
            self.labels
                .iter()
                .filter(|l| !remove.contains(l))
                .chain(add)
                .cloned(),
        )
    }

    pub fn has_label(&self, label: &str) -> bool {
        self.labels.iter().any(|l| l == label)
    }

    pub fn relation(&self, rel: Relation) -> &[String] {
        match rel {
            Relation::BlockedBy => &self.blocked_by,
            Relation::Parent => &self.parents,
            Relation::FoundIn => &self.found_in,
        }
    }

    fn relation_mut(&mut self, rel: Relation) -> &mut Vec<String> {
        match rel {
            Relation::BlockedBy => &mut self.blocked_by,
            Relation::Parent => &mut self.parents,
            Relation::FoundIn => &mut self.found_in,
        }
    }

    /// The type, if exactly one `type:` label is present.
    pub fn kind(&self) -> Option<Kind> {
        match self.kinds.as_slice() {
            [k] => Some(*k),
            _ => None,
        }
    }

    pub fn is_epic(&self) -> bool {
        self.kinds.contains(&Kind::Epic)
    }

    /// The most urgent `p:` label (normally the only one).
    pub fn prio(&self) -> Option<Prio> {
        self.prios.iter().min().copied()
    }

    pub fn is_open(&self) -> bool {
        self.status == Status::Open
    }

    /// The state labels it carries (both only when `lint` would complain).
    pub fn states(&self) -> Vec<State> {
        [(self.doing, State::Doing), (self.review, State::Review)]
            .into_iter()
            .filter_map(|(on, s)| on.then_some(s))
            .collect()
    }

    pub fn short(&self) -> &str {
        &self.human_id
    }
}

/// Resolve a user-given id or prefix against known issues (case-insensitive).
pub fn resolve<'a>(issues: &'a [Issue], query: &str) -> Result<&'a Issue> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() || !q.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Error::NotFound(query.to_owned()));
    }
    let matches: Vec<&Issue> = issues.iter().filter(|i| i.id.starts_with(&q)).collect();
    match matches.as_slice() {
        [one] => Ok(one),
        [] => Err(Error::NotFound(query.to_owned())),
        many => Err(Error::Ambiguous {
            prefix: query.to_owned(),
            matches: many.iter().map(|i| i.human_id.clone()).collect(),
        }),
    }
}

/// Resolve `query` against a list of ids (e.g. an issue's relation targets,
/// which may point at issues that no longer exist).
pub fn resolve_in<'a>(ids: &'a [String], query: &str) -> Result<&'a str> {
    let q = query.trim().to_ascii_lowercase();
    let matches: Vec<&String> = ids
        .iter()
        .filter(|id| !q.is_empty() && id.starts_with(&q))
        .collect();
    match matches.as_slice() {
        [one] => Ok(one.as_str()),
        [] => Err(Error::NotFound(query.to_owned())),
        many => Err(Error::Ambiguous {
            prefix: query.to_owned(),
            matches: many.iter().map(|id| short(id).to_owned()).collect(),
        }),
    }
}

/// `blocked-by:<64 hex>` → `blocked-by:<7 hex>` for display.
pub fn display_label(label: &str) -> String {
    match label.split_once(':') {
        Some((p, v)) if is_full_id(v) => format!("{p}:{}", short(v)),
        _ => label.to_owned(),
    }
}

/// A title git-bug will store as one line.
pub fn validate_title(title: &str) -> Result<()> {
    if title.trim().is_empty() {
        Err(Error::Invalid("title is empty".to_owned()))
    } else if title.contains(['\n', '\r']) {
        Err(Error::Invalid("title must be a single line".to_owned()))
    } else {
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::gitbug::parse_list;

    const A: &str = "aaaaaaa000000000000000000000000000000000000000000000000000000001";

    #[test]
    fn parses_structured_labels() {
        assert_eq!(Label::parse("type:feat"), Label::Kind(Kind::Feat));
        assert_eq!(Label::parse("p:0"), Label::Prio(Prio(0)));
        assert_eq!(Label::parse("state:doing"), Label::Doing);
        assert_eq!(Label::parse("state:review"), Label::Review);
        assert_eq!(
            Label::parse(&format!("blocked-by:{A}")),
            Label::Relation(Relation::BlockedBy, A.to_owned())
        );
        assert_eq!(
            Label::parse("needs-triage"),
            Label::Other("needs-triage".into())
        );
        assert_eq!(
            Label::parse("area:parser"),
            Label::Other("area:parser".into())
        );
    }

    #[test]
    fn rejects_bad_values_of_known_prefixes() {
        for bad in [
            "type:story",
            "p:4",
            "p:01",
            "p:",
            "state:done",
            "parent:aaaaaaa",
            "found-in:",
        ] {
            assert!(
                matches!(Label::parse(bad), Label::Invalid { .. }),
                "{bad} should be invalid"
            );
        }
        let upper = format!("parent:{}", A.to_ascii_uppercase());
        assert!(matches!(Label::parse(&upper), Label::Invalid { .. }));
    }

    #[test]
    fn labels_round_trip() {
        assert_eq!(
            Label::parse(&kind_label(Kind::Chore)),
            Label::Kind(Kind::Chore)
        );
        assert_eq!(Label::parse(&prio_label(Prio(2))), Label::Prio(Prio(2)));
        let rel = relation_label(Relation::FoundIn, A);
        assert_eq!(
            Label::parse(&rel),
            Label::Relation(Relation::FoundIn, A.into())
        );
    }

    #[test]
    fn builds_issues_from_captured_listing() {
        let raw = parse_list(include_str!("../fixtures/list.json")).unwrap();
        let issues: Vec<Issue> = raw.iter().map(Issue::from_raw).collect();
        let (bug, feat, legacy) = (&issues[0], &issues[1], &issues[2]);
        assert_eq!(bug.kind(), Some(Kind::Bug));
        assert_eq!(bug.prio().map(Prio::get), Some(0));
        assert_eq!(bug.found_in, vec![feat.id.clone()]);
        assert!(feat.doing);
        assert_eq!(feat.blocked_by, vec![bug.id.clone()]);
        assert_eq!(legacy.kind(), None);
        assert_eq!(legacy.other, vec!["needs-triage".to_owned()]);
    }

    #[test]
    fn duplicates_are_kept_for_lint() {
        let raw = RawIssue::new(
            A,
            "t",
            Status::Open,
            0,
            &["p:2", "p:1", "type:bug", "type:feat"],
        );
        let issue = Issue::from_raw(&raw);
        assert_eq!(issue.prios.len(), 2);
        assert_eq!(issue.prio().map(Prio::get), Some(1));
        assert_eq!(issue.kind(), None);
    }

    #[test]
    fn resolves_prefixes() {
        let b = "aaaaaab000000000000000000000000000000000000000000000000000000002";
        let issues: Vec<Issue> = [A, b]
            .iter()
            .map(|id| Issue::from_raw(&RawIssue::new(id, "t", Status::Open, 0, &[])))
            .collect();
        assert_eq!(resolve(&issues, "AAAAAAA").unwrap().id, A);
        assert_eq!(resolve(&issues, "aaaaaab").unwrap().id, b);
        assert_eq!(resolve(&issues, "aaaa").unwrap_err().kind(), "ambiguous");
        assert_eq!(resolve(&issues, "ccc").unwrap_err().kind(), "not-found");
        assert_eq!(resolve(&issues, "zz").unwrap_err().kind(), "not-found");
        assert_eq!(resolve(&issues, "").unwrap_err().kind(), "not-found");
    }

    #[test]
    fn short_labels_for_display() {
        assert_eq!(
            display_label(&relation_label(Relation::Parent, &"a".repeat(ID_LEN))),
            "parent:aaaaaaa"
        );
        assert_eq!(display_label("p:0"), "p:0");
    }

    #[test]
    fn validates_titles() {
        assert!(validate_title("Fix it").is_ok());
        assert!(validate_title("  ").is_err());
        assert!(validate_title("two\nlines").is_err());
        assert!(validate_title("cr\r").is_err());
    }
}
