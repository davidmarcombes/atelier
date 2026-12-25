//! Cross-tool links. They live here, not in the libraries: the ledger and
//! issues crates know nothing about each other (ADR 0025, 0026).
//!
//! Convention: candidates produced for an issue are recorded with
//! `ledger record … --group bug:<short-id>`.

use crate::layout::encode_segment;

/// Group-name prefix linking a ledger group to an issue.
pub const BUG_GROUP_PREFIX: &str = "bug:";

/// The ledger group for an issue: `bug:<short-id>`.
pub fn issue_group(short_id: &str) -> String {
    format!("{BUG_GROUP_PREFIX}{short_id}")
}

/// The issue id (or prefix) a group name refers to, if it follows the
/// convention (`bug:` + hex).
pub fn group_issue(group: &str) -> Option<&str> {
    let id = group.strip_prefix(BUG_GROUP_PREFIX)?;
    (!id.is_empty() && id.bytes().all(|b| b.is_ascii_hexdigit())).then_some(id)
}

pub fn issue_url(id: &str) -> String {
    format!("/issues/{}", encode_segment(id))
}

pub fn group_url(group: &str) -> String {
    format!("/ledger/group/{}", encode_segment(group))
}

pub fn candidate_url(tree: &str) -> String {
    format!("/ledger/cand/{}", encode_segment(tree))
}

pub fn job_url(id: &str) -> String {
    format!("/jobs/job/{}", encode_segment(id))
}

pub fn why_url(commit: &str) -> String {
    format!("/ledger/why?commit={}", encode_segment(commit))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_issue_groups() {
        let g = issue_group("8ff450a");
        assert_eq!(g, "bug:8ff450a");
        assert_eq!(group_issue(&g), Some("8ff450a"));
        assert_eq!(group_issue("bug:"), None);
        assert_eq!(group_issue("bug:not-hex"), None);
        assert_eq!(group_issue("feat-x"), None);
        assert_eq!(group_url(&g), "/ledger/group/bug%3A8ff450a");
    }
}
