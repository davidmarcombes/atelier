//! `.atelier/review.toml`, version 1 (docs/review-spec.md §2).
//!
//! These types are the format: the parser rejects unknown fields, and the
//! published JSON Schema (`docs/review.schema.json`, `atelier review
//! schema`) is generated from them. Rules a schema can't say are in
//! [`rules`] and [`with_gates`].

use std::path::Path;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Where the review policy lives, relative to the repository root.
pub const FILE: &str = ".atelier/review.toml";
/// Default for [`Auto::max_changed_lines`].
pub const DEFAULT_MAX_LINES: u64 = 200;
/// Default for [`Auto::max_changed_files`].
pub const DEFAULT_MAX_FILES: u64 = 10;

/// Who decides whether candidates land, and when a rule may.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(title = "atelier review.toml (v1)")]
pub struct ReviewFile {
    /// Format version; must be 1.
    #[schemars(range(min = 1, max = 1))]
    pub v: u32,
    /// `human`: only humans decide. `shadow`: humans decide, and the rule's
    /// verdict is recorded next to theirs. `auto`: the rule lands what it
    /// may. Default `human`.
    #[serde(default)]
    pub mode: Mode,
    /// `auto`: push the bookmark after each land. Default `human`.
    #[serde(default)]
    pub push: Push,
    /// Landing closes the candidate's issue. Default `true`.
    #[serde(default = "yes")]
    pub close_issue: bool,
    /// When the rule may land a candidate without a human.
    #[serde(default)]
    pub auto: Auto,
    /// A second agent that checks the candidate against the issue's
    /// checklist after its gates pass. Off by default (it costs a run).
    #[serde(default, skip_serializing_if = "Reviewer::is_off")]
    pub reviewer: Reviewer,
}

/// `[reviewer]`: the reviewer pass (docs/review-spec.md §3.1).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Reviewer {
    /// Run the reviewer pass after the gates pass. Default `false`.
    #[serde(default)]
    pub enabled: bool,
    /// Harness profile for the reviewer. Default: the job's harness.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    /// Model for the reviewer. Default: the job's model with the job's
    /// harness, else the harness's `default_model`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

impl Reviewer {
    fn is_off(&self) -> bool {
        *self == Reviewer::default()
    }
}

/// Who decides.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    #[default]
    Human,
    Shadow,
    Auto,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Human => "human",
            Mode::Shadow => "shadow",
            Mode::Auto => "auto",
        }
    }
}

/// Who pushes after a land.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Push {
    #[default]
    Human,
    Auto,
}

/// Conditions for the rule to say `auto`; all must hold.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Auto {
    /// The gate policy (in `gates.toml`) whose required gates must have
    /// passed. Default `default`.
    #[serde(default = "default_policy")]
    pub policy: String,
    /// Most added + removed lines (text files). Default 200.
    #[serde(default = "default_lines")]
    pub max_changed_lines: u64,
    /// Most changed files. Default 10.
    #[serde(default = "default_files")]
    pub max_changed_files: u64,
    /// Issue types the rule may land (`bug`, `feat`, `chore`, `epic`).
    /// Empty: any type.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issue_types: Vec<String>,
    /// Globs (gates-spec syntax); a change to any matching path always
    /// needs a human.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub always_human: Vec<String>,
}

impl Default for Auto {
    fn default() -> Auto {
        Auto {
            policy: default_policy(),
            max_changed_lines: DEFAULT_MAX_LINES,
            max_changed_files: DEFAULT_MAX_FILES,
            issue_types: Vec::new(),
            always_human: Vec::new(),
        }
    }
}

impl ReviewFile {
    /// What a base without `review.toml` means: humans decide and push.
    pub fn absent() -> ReviewFile {
        ReviewFile {
            v: 1,
            mode: Mode::Human,
            push: Push::Human,
            close_issue: true,
            auto: Auto::default(),
            reviewer: Reviewer::default(),
        }
    }
}

fn yes() -> bool {
    true
}

fn default_policy() -> String {
    gates::format::DEFAULT_POLICY.to_owned()
}

fn default_lines() -> u64 {
    DEFAULT_MAX_LINES
}

fn default_files() -> u64 {
    DEFAULT_MAX_FILES
}

/// Parse `review.toml` text (types only; see [`rules`]).
pub fn parse(text: &str) -> Result<ReviewFile, String> {
    toml_edit::de::from_str(text).map_err(|e| e.to_string().trim_end().to_owned())
}

/// The JSON Schema of [`ReviewFile`], pretty-printed with a final newline.
pub fn schema() -> String {
    let schema = schemars::schema_for!(ReviewFile);
    let mut s = serde_json::to_string_pretty(&schema).unwrap_or_default();
    s.push('\n');
    s
}

/// One problem `atelier review check` reports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Problem {
    /// Where: a key path such as `auto.issue_types`.
    pub at: String,
    pub message: String,
}

fn problem(at: &str, message: impl Into<String>) -> Problem {
    Problem {
        at: at.to_owned(),
        message: message.into(),
    }
}

/// Rules the types can't express.
pub fn rules(f: &ReviewFile) -> Vec<Problem> {
    let mut out = Vec::new();
    if f.v != 1 {
        out.push(problem(
            "v",
            format!("version {} is not supported (1)", f.v),
        ));
    }
    if !gates::check::valid_name(&f.auto.policy) {
        out.push(problem(
            "auto.policy",
            format!("`{}` is not a valid policy name", f.auto.policy),
        ));
    }
    for t in &f.auto.issue_types {
        if issues::model::Kind::parse(t).is_none() {
            out.push(problem(
                "auto.issue_types",
                format!("unknown issue type `{t}` (bug, feat, chore, epic)"),
            ));
        }
    }
    if let Some(h) = &f.reviewer.harness
        && (h.is_empty()
            || !h
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "._-".contains(c)))
    {
        out.push(problem(
            "reviewer.harness",
            format!("`{h}` is not a harness profile name"),
        ));
    }
    for g in &f.auto.always_human {
        let bad = g.is_empty()
            || g.starts_with('/')
            || g.contains('\\')
            || g.split('/').any(|part| part == ".." || part == ".");
        if bad {
            out.push(problem(
                "auto.always_human",
                format!("`{g}` must be a relative glob with `/` separators"),
            ));
        }
    }
    out
}

/// Rules that need the project's `gates.toml`: the policy must exist there.
pub fn with_gates(f: &ReviewFile, gates: &gates::format::GatesFile) -> Vec<Problem> {
    if gates.policy.contains_key(&f.auto.policy) {
        Vec::new()
    } else {
        vec![problem(
            "auto.policy",
            format!("gates.toml has no policy `{}`", f.auto.policy),
        )]
    }
}

/// `atelier review check` on `text`: the parsed file (if it parses) and
/// every problem. `root`, when given, is the project whose `gates.toml` the
/// policy must exist in (skipped when that file is absent or invalid:
/// `gates check` reports those).
pub fn check(text: &str, root: Option<&Path>) -> (Option<ReviewFile>, Vec<Problem>) {
    let f = match parse(text) {
        Ok(f) => f,
        Err(e) => return (None, vec![problem("", e)]),
    };
    let mut problems = rules(&f);
    if let Some(root) = root
        && let Ok(Some(bytes)) = ledger::files::read(&root.join(gates::format::FILE))
        && let Ok(g) = gates::format::parse(&String::from_utf8_lossy(&bytes))
    {
        problems.extend(with_gates(&f, &g));
    }
    (Some(f), problems)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const FULL: &str = r#"
v = 1
mode = "shadow"
push = "auto"
close_issue = false

[auto]
policy = "fast"
max_changed_lines = 50
max_changed_files = 3
issue_types = ["bug", "chore"]
always_human = [".atelier/**", "Cargo.lock"]

[reviewer]
enabled = true
harness = "claude-code-default"
model = "haiku"
"#;

    #[test]
    fn parses_every_field_and_defaults_the_rest() {
        let f = parse(FULL).unwrap();
        assert_eq!(
            (f.mode, f.push, f.close_issue),
            (Mode::Shadow, Push::Auto, false)
        );
        assert_eq!(f.auto.policy, "fast");
        assert_eq!(
            (f.auto.max_changed_lines, f.auto.max_changed_files),
            (50, 3)
        );
        assert_eq!(f.auto.always_human.len(), 2);
        assert!(f.reviewer.enabled);
        assert_eq!(f.reviewer.model.as_deref(), Some("haiku"));

        let min = parse("v = 1\n").unwrap();
        assert_eq!(min, ReviewFile::absent());
        assert_eq!(min.auto.policy, "default");
        assert!(rules(&min).is_empty());
    }

    #[test]
    fn unknown_fields_and_values_are_errors() {
        for bad in [
            "v = 1\nmood = \"auto\"\n",
            "v = 1\nmode = \"yolo\"\n",
            "v = 1\npush = \"always\"\n",
            "v = 1\n[auto]\nmax_lines = 3\n",
            "v = 1\n[reviewer]\nenable = true\n",
            "mode = \"auto\"\n",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn rules_report_each_problem() {
        let f = parse(
            r#"v = 2
[auto]
policy = "no spaces"
issue_types = ["bug", "story"]
always_human = ["/abs", "a\\b", "../up", "ok/**"]
"#,
        )
        .unwrap();
        let problems = rules(&f);
        let at: Vec<&str> = problems.iter().map(|p| p.at.as_str()).collect();
        assert_eq!(
            at,
            [
                "v",
                "auto.policy",
                "auto.issue_types",
                "auto.always_human",
                "auto.always_human",
                "auto.always_human",
            ]
        );
    }

    #[test]
    fn the_policy_must_exist_in_gates_toml() {
        let gates = gates::format::parse(
            "v = 1\n[gate.t]\nargv = [\"t\"]\n[policy.default]\ngates = [\"t\"]\n",
        )
        .unwrap();
        assert!(with_gates(&parse("v = 1\n").unwrap(), &gates).is_empty());
        let f = parse("v = 1\n[auto]\npolicy = \"fast\"\n").unwrap();
        assert_eq!(with_gates(&f, &gates)[0].at, "auto.policy");
    }

    #[test]
    fn the_published_schema_is_up_to_date() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/review.schema.json");
        let published = std::fs::read_to_string(path)
            .unwrap_or_default()
            .replace("\r\n", "\n");
        assert!(
            published == schema(),
            "docs/review.schema.json is out of date: run \
             `cargo run -p atelier -- review schema > docs/review.schema.json`"
        );
    }

    #[test]
    fn the_schema_says_what_the_parser_says() {
        let s: serde_json::Value = serde_json::from_str(&schema()).unwrap();
        assert_eq!(s["additionalProperties"], false);
        assert_eq!(s["required"], serde_json::json!(["v"]));
    }
}
