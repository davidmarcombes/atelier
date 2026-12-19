//! Gates built into `gates`. They read the diff between the base commit
//! and the candidate; they run no program.

use std::fmt::Write as _;

use gix::ObjectId;

use crate::Result;
use crate::format::{Builtin, FILE, Gate, SCRIPTS_DIR};
use crate::source::{self, Change, TempDir};

/// What a built-in gate found. `passed: None` means skipped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    pub passed: Option<bool>,
    pub log: String,
}

/// Run built-in `b` for the change from tree `base` to tree `cand`.
pub fn run(
    b: Builtin,
    gate: &Gate,
    repo: &gix::Repository,
    base: ObjectId,
    cand: ObjectId,
) -> Result<Verdict> {
    let changes = source::changes(repo, base, cand)?;
    match b {
        Builtin::TestsTouched => Ok(tests_touched(gate, &changes)),
        Builtin::GatesConfig => gates_config(repo, cand, &changes),
    }
}

fn word(c: Change) -> &'static str {
    match c {
        Change::Added => "added",
        Change::Modified => "modified",
        Change::Deleted => "deleted",
    }
}

/// The test paths of `gate.params.paths`.
fn test_globs(gate: &Gate) -> Vec<String> {
    gate.params
        .get("paths")
        .and_then(|v| v.as_array())
        .map_or_else(Vec::new, |a| {
            a.iter()
                .filter_map(|p| p.as_str().map(str::to_owned))
                .collect()
        })
}

/// Fails when a test file that exists in the base is modified or deleted
/// (a rename is a deletion). Added test files are fine.
pub fn tests_touched(gate: &Gate, changes: &[(String, Change)]) -> Verdict {
    let globs = test_globs(gate);
    let tests: Vec<&(String, Change)> = changes
        .iter()
        .filter(|(p, _)| crate::glob::any(&globs, p))
        .collect();
    let touched: Vec<&&(String, Change)> =
        tests.iter().filter(|(_, c)| *c != Change::Added).collect();
    let mut log = String::new();
    if touched.is_empty() {
        let added = tests.len();
        let _ = writeln!(
            log,
            "no test file modified or deleted ({added} added; test paths: {})",
            globs.join(", ")
        );
        return Verdict {
            passed: Some(true),
            log,
        };
    }
    let _ = writeln!(
        log,
        "the candidate changes existing tests; only adding tests is allowed \
         (test paths: {}):",
        globs.join(", ")
    );
    for (p, c) in touched {
        let _ = writeln!(log, "  {}: {p}", word(*c));
    }
    Verdict {
        passed: Some(false),
        log,
    }
}

/// Skipped unless the candidate changes `.atelier/gates.toml` or
/// `.atelier/gates/`; then `gates check` on the candidate's version.
fn gates_config(
    repo: &gix::Repository,
    cand: ObjectId,
    changes: &[(String, Change)],
) -> Result<Verdict> {
    let config: Vec<&(String, Change)> = changes
        .iter()
        .filter(|(p, _)| p == FILE || p.starts_with(&format!("{SCRIPTS_DIR}/")))
        .collect();
    let mut log = String::new();
    if config.is_empty() {
        let _ = writeln!(log, "the candidate doesn't change {FILE} or {SCRIPTS_DIR}/");
        return Ok(Verdict { passed: None, log });
    }
    let _ = writeln!(log, "the candidate changes the gates config:");
    for (p, c) in &config {
        let _ = writeln!(log, "  {}: {p}", word(*c));
    }
    let files = source::policy_files(repo, cand)?;
    if !files.contains_key(FILE) {
        let _ = writeln!(log, "and it removes {FILE}: every project needs one");
        return Ok(Verdict {
            passed: Some(false),
            log,
        });
    }
    let dir = TempDir::new("candidate-config")?;
    source::extract(repo, &files, dir.path())?;
    let text = std::fs::read_to_string(dir.path().join(FILE))
        .map_err(|e| crate::io(format!("reading the candidate's {FILE}"), e))?;
    let (_, problems) = crate::check::text(&text, dir.path(), true);
    if problems.is_empty() {
        let _ = writeln!(log, "`gates check` on the candidate's version: no problems");
    } else {
        let _ = writeln!(log, "`gates check` on the candidate's version:");
        for p in &problems {
            let _ = writeln!(log, "  {}: {}", p.at, p.message);
        }
    }
    Ok(Verdict {
        passed: Some(problems.is_empty()),
        log,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn gate(paths: &[&str]) -> Gate {
        let toml = format!(
            "v = 1\n[gate.g]\nbuiltin = \"tests-touched\"\nparams = {{ paths = {paths:?} }}\n"
        );
        crate::format::parse(&toml).unwrap().gate["g"].clone()
    }

    #[test]
    fn adding_tests_is_fine_changing_them_is_not() {
        let g = gate(&["tests/**", "*_test.py"]);
        let added = [
            ("tests/new.rs".to_owned(), Change::Added),
            ("src/lib.rs".to_owned(), Change::Modified),
        ];
        let v = tests_touched(&g, &added);
        assert_eq!(v.passed, Some(true), "{}", v.log);
        assert!(v.log.contains("1 added"));
        let touched = [
            ("tests/old.rs".to_owned(), Change::Modified),
            ("pkg/a_test.py".to_owned(), Change::Deleted),
            ("src/lib.rs".to_owned(), Change::Modified),
        ];
        let v = tests_touched(&g, &touched);
        assert_eq!(v.passed, Some(false));
        assert!(v.log.contains("modified: tests/old.rs"), "{}", v.log);
        assert!(v.log.contains("deleted: pkg/a_test.py"), "{}", v.log);
        assert!(!v.log.contains("src/lib.rs"), "{}", v.log);
    }
}
