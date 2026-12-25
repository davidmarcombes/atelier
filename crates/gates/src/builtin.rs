//! Gates built into `gates`. They read the diff between the base commit
//! and the candidate; they run no program.

use std::fmt::Write as _;

use gix::ObjectId;

use crate::Result;
use crate::format::{Builtin, FILE, Gate, SCRIPTS_DIR};
use crate::rusttests;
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
        Builtin::TestsTouched => {
            let mut files = Vec::new();
            if inline_rust(gate) {
                let globs = test_globs(gate);
                for (path, change) in &changes {
                    let rust = std::path::Path::new(path)
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("rs"));
                    if !rust || crate::glob::any(&globs, path) {
                        continue;
                    }
                    let read = |tree| -> Result<Option<String>> {
                        Ok(source::file_at(repo, tree, path)?
                            .map(|b| String::from_utf8_lossy(&b).into_owned()))
                    };
                    files.push(Versions {
                        path: path.clone(),
                        change: *change,
                        base: read(base)?,
                        cand: read(cand)?,
                    });
                }
            }
            Ok(tests_touched(gate, &changes, &files))
        }
        Builtin::GatesConfig => gates_config(repo, cand, &changes),
    }
}

/// `params.inline = "rust"`: also look at tests inside Rust source files.
fn inline_rust(gate: &Gate) -> bool {
    gate.params.get("inline").and_then(|v| v.as_str()) == Some("rust")
}

/// Both versions of a changed Rust file outside the test paths.
#[derive(Debug, Clone)]
pub struct Versions {
    pub path: String,
    pub change: Change,
    pub base: Option<String>,
    pub cand: Option<String>,
}

/// `@@ -a,b +c,d @@` → the removed lines `a..a+b` and added lines
/// `c..c+d` (1-based, end exclusive), for a zero-context hunk.
fn hunk_ranges(header: &str) -> Option<((usize, usize), (usize, usize))> {
    let mut parts = header.split_whitespace().skip(1);
    let range = |s: &str, sign: char| -> Option<(usize, usize)> {
        let s = s.strip_prefix(sign)?;
        let (start, len) = s.split_once(',').unwrap_or((s, "1"));
        let (start, len): (usize, usize) = (start.parse().ok()?, len.parse().ok()?);
        Some((start, start + len))
    };
    Some((range(parts.next()?, '-')?, range(parts.next()?, '+')?))
}

/// In-file Rust tests: the files whose existing test regions lose or
/// change a line (or that are deleted with tests in them), and how many
/// test regions gain lines.
pub fn inline_changes(files: &[Versions]) -> (Vec<(String, &'static str)>, usize) {
    let mut touched = Vec::new();
    let mut added = 0;
    for f in files {
        let base_regions = f.base.as_deref().map_or_else(Vec::new, rusttests::regions);
        let cand_regions = f.cand.as_deref().map_or_else(Vec::new, rusttests::regions);
        match (f.change, f.base.as_deref(), f.cand.as_deref()) {
            (Change::Deleted, _, _) => {
                if !base_regions.is_empty() {
                    touched.push((f.path.clone(), "deleted"));
                }
            }
            (Change::Added, _, _) => added += cand_regions.len(),
            (Change::Modified, Some(a), Some(b)) => {
                let mut removed_in_tests = false;
                let mut grown = std::collections::BTreeSet::new();
                for h in ledger::query::line_diff(a.as_bytes(), b.as_bytes(), 0) {
                    let Some(((ra, rb), (aa, ab))) = hunk_ranges(&h.header) else {
                        continue;
                    };
                    removed_in_tests |= (ra..rb).any(|l| rusttests::contains(&base_regions, l));
                    for l in aa..ab {
                        if let Some(r) = cand_regions
                            .iter()
                            .position(|(s, e)| (*s..=*e).contains(&l))
                        {
                            grown.insert(r);
                        }
                    }
                }
                if removed_in_tests {
                    touched.push((f.path.clone(), "modified"));
                }
                added += grown.len();
            }
            (Change::Modified, _, _) => {}
        }
    }
    (touched, added)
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
/// (a rename is a deletion). Added test files are fine. With `inline =
/// "rust"`, `files` holds the changed Rust files outside the test paths:
/// a line removed or changed inside one of their `#[cfg(test)]` items or
/// `#[test]` functions counts as a modified test, and test regions that
/// gain lines count as added tests.
pub fn tests_touched(gate: &Gate, changes: &[(String, Change)], files: &[Versions]) -> Verdict {
    let globs = test_globs(gate);
    let tests: Vec<&(String, Change)> = changes
        .iter()
        .filter(|(p, _)| crate::glob::any(&globs, p))
        .collect();
    let mut touched: Vec<(String, &'static str)> = tests
        .iter()
        .filter(|(_, c)| *c != Change::Added)
        .map(|(p, c)| (p.clone(), word(*c)))
        .collect();
    let (inline_touched, inline_added) = inline_changes(files);
    let inline = if inline_rust(gate) {
        format!("; in-file Rust tests: {inline_added} added or extended")
    } else {
        String::new()
    };
    let mut log = String::new();
    if touched.is_empty() && inline_touched.is_empty() {
        let added = tests.len();
        let _ = writeln!(
            log,
            "no test file modified or deleted ({added} added; test paths: {}){inline}",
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
         (test paths: {}{}):",
        globs.join(", "),
        if inline_rust(gate) {
            "; and tests inside Rust files"
        } else {
            ""
        }
    );
    touched.extend(inline_touched.into_iter().map(|(p, w)| {
        (
            p,
            if w == "deleted" {
                "deleted (in-file tests)"
            } else {
                "modified (in-file tests)"
            },
        )
    }));
    for (p, w) in touched {
        let _ = writeln!(log, "  {w}: {p}");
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
        let v = tests_touched(&g, &added, &[]);
        assert_eq!(v.passed, Some(true), "{}", v.log);
        assert!(v.log.contains("1 added"));
        let touched = [
            ("tests/old.rs".to_owned(), Change::Modified),
            ("pkg/a_test.py".to_owned(), Change::Deleted),
            ("src/lib.rs".to_owned(), Change::Modified),
        ];
        let v = tests_touched(&g, &touched, &[]);
        assert_eq!(v.passed, Some(false));
        assert!(v.log.contains("modified: tests/old.rs"), "{}", v.log);
        assert!(v.log.contains("deleted: pkg/a_test.py"), "{}", v.log);
        assert!(!v.log.contains("src/lib.rs"), "{}", v.log);
    }

    fn inline_gate() -> Gate {
        let toml = "v = 1\n[gate.g]\nbuiltin = \"tests-touched\"\n\
                    params = { paths = [\"tests/**\"], inline = \"rust\" }\n";
        crate::format::parse(toml).unwrap().gate["g"].clone()
    }

    const BASE: &str = "/// Name: « Hélène »\npub fn f() -> u8 { 1 }\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn f_is_one() {\n        assert_eq!(super::f(), 1, \"é\");\n    }\n}\n";

    fn versions(change: Change, base: Option<&str>, cand: Option<&str>) -> Versions {
        Versions {
            path: "src/lib.rs".into(),
            change,
            base: base.map(str::to_owned),
            cand: cand.map(str::to_owned),
        }
    }

    fn changed(path: &str) -> Vec<(String, Change)> {
        vec![(path.to_owned(), Change::Modified)]
    }

    #[test]
    fn inline_rust_tests_count_as_tests() {
        let g = inline_gate();
        // Adding a test function to the existing module: added, passes.
        let grown = BASE.replace(
            "    }\n}\n",
            "    }\n\n    #[test]\n    fn f_is_not_zero() {\n        assert_ne!(super::f(), 0);\n    }\n}\n",
        );
        let v = tests_touched(
            &g,
            &changed("src/lib.rs"),
            &[versions(Change::Modified, Some(BASE), Some(&grown))],
        );
        assert_eq!(v.passed, Some(true), "{}", v.log);
        assert!(
            v.log.contains("in-file Rust tests: 1 added or extended"),
            "{}",
            v.log
        );

        // Changing code only: passes, nothing added.
        let code = BASE.replace("{ 1 }", "{ 1 + 0 }");
        let v = tests_touched(
            &g,
            &changed("src/lib.rs"),
            &[versions(Change::Modified, Some(BASE), Some(&code))],
        );
        assert_eq!(v.passed, Some(true), "{}", v.log);
        assert!(v.log.contains("0 added"), "{}", v.log);

        // Changing an existing assertion: fails (rameau trial item 22).
        let weakened = BASE.replace("super::f(), 1,", "super::f(), 2,");
        let v = tests_touched(
            &g,
            &changed("src/lib.rs"),
            &[versions(Change::Modified, Some(BASE), Some(&weakened))],
        );
        assert_eq!(v.passed, Some(false), "{}", v.log);
        assert!(
            v.log.contains("modified (in-file tests): src/lib.rs"),
            "{}",
            v.log
        );

        // A new file with tests adds them; deleting one with tests fails.
        let v = tests_touched(
            &g,
            &[("src/new.rs".into(), Change::Added)],
            &[versions(Change::Added, None, Some(BASE))],
        );
        assert_eq!(v.passed, Some(true), "{}", v.log);
        assert!(v.log.contains("1 added or extended"), "{}", v.log);
        let v = tests_touched(
            &g,
            &[("src/lib.rs".into(), Change::Deleted)],
            &[versions(Change::Deleted, Some(BASE), None)],
        );
        assert_eq!(v.passed, Some(false), "{}", v.log);
        assert!(v.log.contains("deleted (in-file tests)"), "{}", v.log);
    }

    #[test]
    fn hunk_headers_parse() {
        assert_eq!(hunk_ranges("@@ -3,2 +3,0 @@"), Some(((3, 5), (3, 3))));
        assert_eq!(hunk_ranges("@@ -7 +8 @@"), Some(((7, 8), (8, 9))));
        assert_eq!(hunk_ranges("@@ nonsense"), None);
    }
}
