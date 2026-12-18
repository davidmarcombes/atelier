//! Merging into files the user may already have. Pure: text in, text out.
//!
//! - `.gitignore`, `.gitattributes`: append missing lines; never reorder
//!   or remove.
//! - `mise.toml`: add missing pins; never change an existing one. A pin that
//!   differs from the profile's is reported as a conflict and kept.

use serde::Serialize;

use crate::profile::mise_pins;
use crate::{Error, Result};

/// The header written before lines atelier appends to `.gitignore`.
pub const GITIGNORE_HEADER: &str = "# added by atelier";

/// What atelier wants in `.gitattributes` (ADR 0038): text files are
/// normalised and checked out with LF on every OS.
pub const GITATTRIBUTES: &[&str] = &["* text=auto eol=lf"];

/// `existing` with the missing `wanted` lines appended, or `None` if every
/// line is already there (compared after trimming whitespace). Same rules as
/// [`gitignore`].
pub fn gitattributes(existing: Option<&str>) -> Option<String> {
    let wanted: Vec<String> = GITATTRIBUTES.iter().map(|s| (*s).to_owned()).collect();
    gitignore(existing, &wanted)
}

/// `existing` with the missing `wanted` lines appended, or `None` if every
/// line is already there (compared after trimming whitespace).
pub fn gitignore(existing: Option<&str>, wanted: &[String]) -> Option<String> {
    let have: Vec<&str> = existing
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .collect();
    let mut missing: Vec<&str> = Vec::new();
    for w in wanted {
        let w = w.trim();
        if !have.contains(&w) && !missing.contains(&w) {
            missing.push(w);
        }
    }
    if missing.is_empty() {
        return None;
    }
    let mut out = existing.unwrap_or_default().to_owned();
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    if !out.is_empty() {
        out.push('\n');
    }
    out.push_str(GITIGNORE_HEADER);
    out.push('\n');
    for m in missing {
        out.push_str(m);
        out.push('\n');
    }
    Some(out)
}

/// A pin the project already has with another version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PinConflict {
    pub tool: String,
    /// Kept.
    pub existing: String,
    /// What the profile wanted.
    pub profile: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MiseMerge {
    /// New content, or `None` when nothing changes.
    pub content: Option<String>,
    pub added: Vec<(String, String)>,
    pub conflicts: Vec<PinConflict>,
}

/// Merge the profile's `mise.toml` into the project's.
pub fn mise_toml(existing: Option<&str>, profile: &str) -> Result<MiseMerge> {
    let wanted =
        mise_pins(profile).map_err(|m| Error::Environment(format!("profile mise.toml: {m}")))?;
    let Some(existing) = existing else {
        return Ok(MiseMerge {
            content: Some(profile.to_owned()),
            added: wanted.into_iter().collect(),
            conflicts: Vec::new(),
        });
    };
    let have = mise_pins(existing).map_err(|m| {
        Error::Environment(format!(
            "mise.toml: {m}; fix it, then re-run `atelier init`"
        ))
    })?;
    let mut doc: toml_edit::DocumentMut = existing
        .parse()
        .map_err(|e: toml_edit::TomlError| Error::Environment(format!("mise.toml: {e}")))?;
    let mut added = Vec::new();
    let mut conflicts = Vec::new();
    for (tool, version) in wanted {
        match have.get(&tool) {
            Some(v) if *v == version => {}
            Some(v) => conflicts.push(PinConflict {
                tool,
                existing: v.clone(),
                profile: version,
            }),
            None => {
                let tools = doc
                    .entry("tools")
                    .or_insert_with(toml_edit::table)
                    .as_table_like_mut()
                    .ok_or_else(|| {
                        Error::Environment("mise.toml: `tools` must be a table".into())
                    })?;
                tools.insert(&tool, toml_edit::value(version.clone()));
                added.push((tool, version));
            }
        }
    }
    Ok(MiseMerge {
        content: (!added.is_empty()).then(|| doc.to_string()),
        added,
        conflicts,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {

    #[test]
    fn gitattributes_appends_lf_once_and_keeps_order() {
        let new = gitattributes(None).unwrap();
        assert!(new.ends_with("* text=auto eol=lf\n"), "{new}");
        let theirs = "*.png binary\n*.sh text eol=lf\n";
        let merged = gitattributes(Some(theirs)).unwrap();
        assert!(merged.starts_with(theirs), "never reordered: {merged}");
        assert_eq!(gitattributes(Some(&merged)), None, "idempotent");
    }

    use super::*;

    fn lines(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn gitignore_appends_only_missing_lines() {
        assert_eq!(
            gitignore(None, &lines(&["/target", "mise.local.toml"])).as_deref(),
            Some("# added by atelier\n/target\nmise.local.toml\n")
        );
        let existing = "# mine\n*.log\n/target";
        assert_eq!(
            gitignore(Some(existing), &lines(&["/target", ".venv/", ".venv/"])).as_deref(),
            Some("# mine\n*.log\n/target\n\n# added by atelier\n.venv/\n")
        );
        assert_eq!(
            gitignore(Some("a\n  /target  \n"), &lines(&["/target"])),
            None
        );
    }

    #[test]
    fn mise_merge_adds_keeps_and_reports() {
        let profile = "[tools]\npython = \"3.14.11\"\nuv = \"0.13.17\"\n";
        let fresh = mise_toml(None, profile).unwrap();
        assert_eq!(fresh.content.as_deref(), Some(profile));
        assert_eq!(fresh.added.len(), 2);

        let existing = "# my pins\n[tools]\npython = \"3.13.0\"  # keep\n\n[env]\nX = \"1\"\n";
        let m = mise_toml(Some(existing), profile).unwrap();
        assert_eq!(
            m.conflicts,
            [PinConflict {
                tool: "python".into(),
                existing: "3.13.0".into(),
                profile: "3.14.11".into(),
            }]
        );
        assert_eq!(m.added, [("uv".to_owned(), "0.13.17".to_owned())]);
        let out = m.content.unwrap();
        assert!(
            out.starts_with("# my pins\n[tools]\npython = \"3.13.0\"  # keep\n"),
            "{out}"
        );
        assert!(out.contains("uv = \"0.13.17\""));
        assert!(out.contains("[env]\nX = \"1\""));
        assert_eq!(mise_pins(&out).unwrap()["python"], "3.13.0");

        let same = mise_toml(Some(profile), profile).unwrap();
        assert_eq!(same.content, None);
        assert!(same.added.is_empty() && same.conflicts.is_empty());

        let table = "[tools]\npython = { version = \"3.14.11\" }\n";
        let t = mise_toml(Some(table), "[tools]\npython = \"3.14.11\"\n").unwrap();
        assert_eq!(t.content, None);

        let no_tools = mise_toml(Some("[env]\nA = \"b\"\n"), "[tools]\nuv = \"1\"\n").unwrap();
        assert!(no_tools.content.unwrap().contains("[tools]\nuv = \"1\""));

        assert_eq!(
            mise_toml(Some("tools = 3"), profile).unwrap_err().kind(),
            "environment"
        );
    }
}
