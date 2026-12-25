//! An issue's checklist: what a candidate must do, read from the issue's
//! Markdown body (docs/review-spec.md §4.3). Pure.
//!
//! Task-list items (`- [ ] …`, `- [x] …`, also `*`, `+` and `1.`) when the
//! body has any; else its list items; else nothing. Nested items count as
//! items too.

use serde::{Deserialize, Serialize};

/// One thing the issue asks for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub text: String,
    /// `Some(checked)` for a task-list item, `None` for a plain list item.
    pub checked: Option<bool>,
}

/// The list marker and the rest of the line: `- `, `* `, `+ `, `12. `,
/// `3) `. `None` if `line` (already trimmed at the start) isn't a list
/// item.
fn after_marker(line: &str) -> Option<&str> {
    if let Some(rest) = line
        .strip_prefix("- ")
        .or_else(|| line.strip_prefix("* "))
        .or_else(|| line.strip_prefix("+ "))
    {
        return Some(rest);
    }
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 || digits > 9 {
        return None;
    }
    // `digits` ASCII bytes: a char boundary.
    let rest = &line[digits..];
    rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") "))
}

/// `[ ] text` / `[x] text` / `[X] text`.
fn task(rest: &str) -> Option<(bool, &str)> {
    let checked = if rest.starts_with("[ ] ") {
        false
    } else if rest.starts_with("[x] ") || rest.starts_with("[X] ") {
        true
    } else {
        return None;
    };
    // `[ ] ` is four ASCII bytes.
    Some((checked, &rest[4..]))
}

/// The checklist of issue body `body`.
pub fn items(body: &str) -> Vec<Item> {
    let mut tasks = Vec::new();
    let mut plain = Vec::new();
    let mut fenced = false;
    for line in body.lines() {
        let t = line.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            continue;
        }
        let Some(rest) = after_marker(t) else {
            continue;
        };
        if let Some((checked, text)) = task(rest) {
            let text = text.trim();
            if !text.is_empty() {
                tasks.push(Item {
                    text: text.to_owned(),
                    checked: Some(checked),
                });
            }
        } else {
            let text = rest.trim();
            if !text.is_empty() {
                plain.push(Item {
                    text: text.to_owned(),
                    checked: None,
                });
            }
        }
    }
    if tasks.is_empty() { plain } else { tasks }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn texts(body: &str) -> Vec<String> {
        items(body).into_iter().map(|i| i.text).collect()
    }

    #[test]
    fn task_items_win_over_plain_ones() {
        let body = "Fix the parser.\n\n- context, not a task\n\n## Done when\n\
                    - [ ] the last line is kept\n  - [x] CRLF too\n* [X] a test covers it\n\
                    1. [ ] numbered\n";
        let got = items(body);
        assert_eq!(
            got.iter().map(|i| i.text.as_str()).collect::<Vec<_>>(),
            [
                "the last line is kept",
                "CRLF too",
                "a test covers it",
                "numbered"
            ]
        );
        assert_eq!(
            got.iter().map(|i| i.checked).collect::<Vec<_>>(),
            [Some(false), Some(true), Some(true), Some(false)]
        );
    }

    #[test]
    fn plain_items_without_tasks_and_nothing_without_lists() {
        assert_eq!(
            texts("- one\n+ two\n2) three\n10. four\n"),
            ["one", "two", "three", "four"]
        );
        assert!(items("Just prose.\n-not a list\n1.not either\n").is_empty());
        assert!(items("").is_empty());
    }

    #[test]
    fn code_blocks_are_not_checklists() {
        assert_eq!(texts("```\n- [ ] in code\n```\n- [ ] real\n"), ["real"]);
    }

    #[test]
    fn non_ascii_text_is_kept_whole() {
        assert_eq!(
            texts("- [ ] recentre la roue sur « Hélène »\n- [x] 日本語\n"),
            ["recentre la roue sur « Hélène »", "日本語"]
        );
        // A multi-byte character right after the marker or the digits.
        assert_eq!(texts("- é\n1.é\n１. full-width digit\n"), ["é"]);
    }

    proptest! {
        /// Any text: no panic, and every item is non-empty, trimmed and
        /// comes from one line of the body.
        #[test]
        fn items_never_panic_and_come_from_the_body(body in "(\\PC|\n| |-|\\[|\\]|x|[0-9]|\\.|`){0,80}") {
            for i in items(&body) {
                prop_assert!(!i.text.is_empty());
                prop_assert_eq!(i.text.trim(), i.text.as_str());
                prop_assert!(body.lines().any(|l| l.contains(i.text.as_str())));
            }
        }
    }
}
