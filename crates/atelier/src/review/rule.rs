//! The rule: may a candidate land without a human? (docs/review-spec.md §3)
//!
//! A pure function of [`Facts`] the agent can't set: the base's review
//! policy, the gate attestations, the base → candidate diff and the issue.

use serde::Serialize;

use super::format::{Auto, Mode, ReviewFile};

/// How many `always-human:<path>` reasons to list at most.
pub const MAX_PATH_REASONS: usize = 5;

/// The label that sends an issue's candidates to a human, whatever the rule.
pub const HUMAN_LABEL: &str = "review:human";

/// One changed path between the base and the candidate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Changed {
    pub path: String,
    /// The path before a rename or copy.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// Added + removed lines; `None` for a binary or too large file.
    pub lines: Option<u64>,
}

/// What the rule looks at.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Facts {
    /// Required gates of `[auto].policy` (read from the base) that have no
    /// passing (or skipped) attestation for this tree and base.
    pub gates_not_passed: Vec<String>,
    pub changed: Vec<Changed>,
    /// The issue's `type:` (`bug`, …), if it has exactly one.
    pub issue_type: Option<String>,
    pub issue_labels: Vec<String>,
    /// What the reviewer pass said; `None` when the policy doesn't ask for
    /// one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reviewer: Option<ReviewerFacts>,
}

/// The reviewer pass's verdicts, counted (docs/review-spec.md §3.1).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ReviewerFacts {
    /// A verdict was found for this candidate.
    pub found: bool,
    pub met: usize,
    pub not_met: usize,
    pub unclear: usize,
}

impl Facts {
    pub fn lines(&self) -> u64 {
        self.changed.iter().filter_map(|c| c.lines).sum()
    }
}

/// The rule's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// It may land without a human.
    Auto,
    /// A human decides.
    Human,
}

impl Verdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Verdict::Auto => "auto",
            Verdict::Human => "human",
        }
    }
}

/// The verdict and every condition that failed (empty for `auto`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Judgement {
    pub verdict: Verdict,
    pub reasons: Vec<String>,
}

/// Evaluate the rule; `None` in `human` mode, where it isn't evaluated.
pub fn evaluate(policy: &ReviewFile, facts: &Facts) -> Option<Judgement> {
    (policy.mode != Mode::Human).then(|| judge(&policy.auto, facts))
}

/// Every condition of `auto`, checked against `facts`.
pub fn judge(auto: &Auto, facts: &Facts) -> Judgement {
    let mut reasons = Vec::new();
    for g in &facts.gates_not_passed {
        reasons.push(format!("gates:{g}"));
    }
    let human_paths: Vec<&str> = facts
        .changed
        .iter()
        .flat_map(|c| std::iter::once(c.path.as_str()).chain(c.from.as_deref()))
        .filter(|p| gates::glob::any(&auto.always_human, p))
        .collect();
    for p in human_paths.iter().take(MAX_PATH_REASONS) {
        reasons.push(format!("always-human:{p}"));
    }
    let files = facts.changed.len() as u64;
    if files > auto.max_changed_files {
        reasons.push(format!("too-many-files:{files}"));
    }
    if let Some(bin) = facts.changed.iter().find(|c| c.lines.is_none()) {
        reasons.push(format!("binary:{}", bin.path));
    }
    let lines = facts.lines();
    if lines > auto.max_changed_lines {
        reasons.push(format!("too-many-lines:{lines}"));
    }
    if !auto.issue_types.is_empty()
        && !facts
            .issue_type
            .as_ref()
            .is_some_and(|t| auto.issue_types.contains(t))
    {
        reasons.push(format!(
            "issue-type:{}",
            facts.issue_type.as_deref().unwrap_or("-")
        ));
    }
    if facts.issue_labels.iter().any(|l| l == HUMAN_LABEL) {
        reasons.push("label".to_owned());
    }
    if let Some(r) = &facts.reviewer {
        if !r.found {
            reasons.push("reviewer:none".to_owned());
        }
        if r.not_met > 0 {
            reasons.push(format!("reviewer:not-met:{}", r.not_met));
        }
        if r.unclear > 0 {
            reasons.push(format!("reviewer:unclear:{}", r.unclear));
        }
    }
    Judgement {
        verdict: if reasons.is_empty() {
            Verdict::Auto
        } else {
            Verdict::Human
        },
        reasons,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn auto() -> Auto {
        Auto {
            policy: "default".into(),
            max_changed_lines: 10,
            max_changed_files: 2,
            issue_types: vec!["bug".into()],
            always_human: vec![".atelier/**".into(), "Cargo.lock".into()],
        }
    }

    fn changed(path: &str, lines: Option<u64>) -> Changed {
        Changed {
            path: path.into(),
            from: None,
            lines,
        }
    }

    fn small_bug() -> Facts {
        Facts {
            gates_not_passed: vec![],
            changed: vec![changed("src/a.rs", Some(4))],
            issue_type: Some("bug".into()),
            issue_labels: vec!["type:bug".into()],
            reviewer: None,
        }
    }

    #[test]
    fn a_small_bug_fix_may_land() {
        let j = judge(&auto(), &small_bug());
        assert_eq!(j.verdict, Verdict::Auto);
        assert!(j.reasons.is_empty());
    }

    #[test]
    fn each_condition_has_its_reason() {
        type Change = Box<dyn Fn(&mut Facts)>;
        let cases: Vec<(Change, &str)> = vec![
            (
                Box::new(|f| f.gates_not_passed = vec!["test".into()]),
                "gates:test",
            ),
            (
                Box::new(|f| f.changed.push(changed(".atelier/gates.toml", Some(1)))),
                "always-human:.atelier/gates.toml",
            ),
            (
                Box::new(|f| {
                    f.changed.push(Changed {
                        path: "x".into(),
                        from: Some("Cargo.lock".into()),
                        lines: Some(0),
                    });
                }),
                "always-human:Cargo.lock",
            ),
            (
                Box::new(|f| {
                    f.changed.push(changed("b", Some(1)));
                    f.changed.push(changed("c", Some(1)));
                }),
                "too-many-files:3",
            ),
            (
                Box::new(|f| f.changed[0].lines = Some(11)),
                "too-many-lines:11",
            ),
            (Box::new(|f| f.changed[0].lines = None), "binary:src/a.rs"),
            (
                Box::new(|f| f.issue_type = Some("feat".into())),
                "issue-type:feat",
            ),
            (Box::new(|f| f.issue_type = None), "issue-type:-"),
            (
                Box::new(|f| f.issue_labels.push(HUMAN_LABEL.into())),
                "label",
            ),
            (
                Box::new(|f| f.reviewer = Some(ReviewerFacts::default())),
                "reviewer:none",
            ),
            (
                Box::new(|f| {
                    f.reviewer = Some(ReviewerFacts {
                        found: true,
                        met: 1,
                        not_met: 2,
                        unclear: 0,
                    });
                }),
                "reviewer:not-met:2",
            ),
            (
                Box::new(|f| {
                    f.reviewer = Some(ReviewerFacts {
                        found: true,
                        met: 0,
                        not_met: 0,
                        unclear: 1,
                    });
                }),
                "reviewer:unclear:1",
            ),
        ];
        for (change, reason) in cases {
            let mut f = small_bug();
            change(&mut f);
            let j = judge(&auto(), &f);
            assert_eq!(j.verdict, Verdict::Human, "{reason}");
            assert_eq!(j.reasons, [reason]);
        }
    }

    #[test]
    fn human_mode_never_evaluates() {
        let mut p = ReviewFile::absent();
        assert_eq!(evaluate(&p, &small_bug()), None);
        p.mode = Mode::Shadow;
        p.auto = auto();
        assert_eq!(evaluate(&p, &small_bug()).unwrap().verdict, Verdict::Auto);
    }

    #[test]
    fn no_issue_types_means_any_type() {
        let mut a = auto();
        a.issue_types.clear();
        let mut f = small_bug();
        f.issue_type = None;
        assert_eq!(judge(&a, &f).verdict, Verdict::Auto);
    }

    #[test]
    fn path_reasons_are_capped() {
        let mut f = small_bug();
        let mut a = auto();
        a.max_changed_files = 100;
        f.changed = (0..9)
            .map(|i| changed(&format!(".atelier/f{i}"), Some(0)))
            .collect();
        let j = judge(&a, &f);
        assert_eq!(j.reasons.len(), MAX_PATH_REASONS);
    }

    proptest! {
        /// `auto` exactly when no reason was found, and each limit crossed
        /// shows up as its reason.
        #[test]
        fn verdict_follows_the_reasons(
            lines in prop::collection::vec(prop::option::of(0u64..30), 0..5),
            gates in prop::collection::vec("[a-z]{1,4}", 0..3),
            typed in any::<bool>(),
            labelled in any::<bool>(),
            reviewer in prop::option::of((any::<bool>(), 0usize..3, 0usize..3, 0usize..3)),
        ) {
            let f = Facts {
                gates_not_passed: gates.clone(),
                changed: lines.iter().enumerate().map(|(i, l)| changed(&format!("f{i}"), *l)).collect(),
                issue_type: typed.then(|| "bug".to_owned()),
                issue_labels: if labelled { vec![HUMAN_LABEL.to_owned()] } else { vec![] },
                reviewer: reviewer.map(|(found, met, not_met, unclear)| ReviewerFacts { found, met, not_met, unclear }),
            };
            let a = auto();
            let j = judge(&a, &f);
            prop_assert_eq!(j.verdict == Verdict::Auto, j.reasons.is_empty());
            let total: u64 = lines.iter().flatten().sum();
            let too_many = format!("too-many-lines:{total}");
            prop_assert_eq!(total > a.max_changed_lines, j.reasons.contains(&too_many));
            prop_assert_eq!(lines.iter().any(Option::is_none), j.reasons.iter().any(|r| r.starts_with("binary:")));
            prop_assert_eq!(lines.len() as u64 > a.max_changed_files, j.reasons.iter().any(|r| r.starts_with("too-many-files:")));
            for g in &gates {
                let reason = format!("gates:{g}");
                prop_assert!(j.reasons.contains(&reason));
            }
            prop_assert_eq!(!typed, j.reasons.iter().any(|r| r.starts_with("issue-type:")));
            prop_assert_eq!(labelled, j.reasons.iter().any(|r| r == "label"));
            // The reviewer only adds reasons, and only when it was asked:
            // no verdict, a `not-met` or an `unclear` sends it to a human.
            let blocked = reviewer.is_some_and(|(found, _, n, u)| !found || n > 0 || u > 0);
            prop_assert_eq!(blocked, j.reasons.iter().any(|r| r.starts_with("reviewer:")));
        }
    }
}
