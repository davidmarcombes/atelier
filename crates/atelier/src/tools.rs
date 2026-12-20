//! `templates/tools.toml`: the machine tools atelier expects, how to read
//! their versions, and the tested ranges.

use std::cmp::Ordering;
use std::path::Path;

use serde::Deserialize;

use crate::exec::Runner;
use crate::templates::BUILTIN;
use crate::{Error, Result};

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolsFile {
    tool: Vec<Tool>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tool {
    pub name: String,
    /// Program to run; defaults to `name`.
    #[serde(default)]
    pub program: Option<String>,
    /// Arguments that print the version.
    pub version: Vec<String>,
    /// Lowest tested version (inclusive).
    pub min: String,
    /// First untested version (exclusive), if any.
    #[serde(default)]
    pub below: Option<String>,
    pub required: bool,
    /// How to install it.
    pub install: String,
    /// What `atelier setup` passes to `mise use -g` to install it.
    #[serde(default)]
    pub mise: Option<String>,
}

impl Tool {
    pub fn program(&self) -> &str {
        self.program.as_deref().unwrap_or(&self.name)
    }

    /// `>= 0.48.0, < 0.49.0`
    pub fn tested_range(&self) -> String {
        match &self.below {
            Some(b) => format!(">= {}, < {b}", self.min),
            None => format!(">= {}", self.min),
        }
    }

    pub fn in_range(&self, version: &str) -> bool {
        compare(version, &self.min) != Ordering::Less
            && self
                .below
                .as_deref()
                .is_none_or(|b| compare(version, b) == Ordering::Less)
    }
}

/// The built-in tool list.
pub fn builtin() -> Result<Vec<Tool>> {
    let text = BUILTIN
        .get_file("tools.toml")
        .and_then(|f| f.contents_utf8())
        .ok_or_else(|| {
            Error::Environment("templates/tools.toml is missing from the binary".into())
        })?;
    parse(text)
}

pub fn parse(text: &str) -> Result<Vec<Tool>> {
    let file: ToolsFile = toml_edit::de::from_str(text).map_err(|e| Error::InvalidProfile {
        name: "tools.toml".into(),
        message: e.to_string(),
    })?;
    Ok(file.tool)
}

/// The first run of digits and dots that contains a dot
/// (docs/atelier-spike.md §6): `jj 0.48.0-7c41…` → `0.48.0`,
/// `git-bug v0.12.0 …` → `0.12.0`.
pub fn extract_version(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            let run = text[start..i].trim_end_matches('.');
            if run.contains('.') {
                return Some(run.to_owned());
            }
        } else {
            i += 1;
        }
    }
    None
}

/// Compare dotted versions numerically; missing parts count as 0.
pub fn compare(a: &str, b: &str) -> Ordering {
    let parts = |s: &str| -> Vec<u64> { s.split('.').map(|p| p.parse().unwrap_or(0)).collect() };
    let (a, b) = (parts(a), parts(b));
    for i in 0..a.len().max(b.len()) {
        let o = a.get(i).unwrap_or(&0).cmp(b.get(i).unwrap_or(&0));
        if o != Ordering::Equal {
            return o;
        }
    }
    Ordering::Equal
}

/// What a tool's version check found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    Version(String),
    /// Ran, but printed no version.
    Unreadable(String),
    /// Could not be started.
    Missing,
}

pub fn probe(runner: &Runner, dir: &Path, tool: &Tool) -> Found {
    let mut argv = vec![tool.program().to_owned()];
    argv.extend(tool.version.iter().cloned());
    match runner.probe(dir, &argv) {
        Ok(out) => match extract_version(&out.text()) {
            Some(v) if out.success() => Found::Version(v),
            _ => Found::Unreadable(out.text().lines().next().unwrap_or_default().to_owned()),
        },
        Err(_) => Found::Missing,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn extracts_versions_seen_in_the_spike() {
        for (out, v) in [
            (
                "jj 0.48.0-7c41378fabc3603d72c4b77fc3ab77cc0aab1412",
                "0.48.0",
            ),
            ("git version 2.56.1.windows.2", "2.56.1"),
            (
                "git-bug v0.12.0 4ea4534b3a2e go1.27.3 windows amd64",
                "0.12.0",
            ),
            ("2026.12.11 windows-x64 (2026-12-17)", "2026.12.11"),
            ("ledger 0.1.0", "0.1.0"),
            ("8.30.1", "8.30.1"),
            ("Difftastic 0.72.0\n\nRevision:  6201bc9", "0.72.0"),
            ("ripgrep 16.0.0 (rev 669cb4c755)", "16.0.0"),
            ("ast-grep 0.51.4", "0.51.4"),
        ] {
            assert_eq!(extract_version(out).as_deref(), Some(v), "{out}");
        }
        assert_eq!(extract_version("no version here 7"), None);
    }

    #[test]
    fn compares_and_checks_ranges() {
        assert_eq!(compare("0.48.0", "0.48"), Ordering::Equal);
        assert_eq!(compare("0.48.10", "0.48.9"), Ordering::Greater);
        assert_eq!(compare("2026.12.11", "2026.1.0"), Ordering::Greater);
        let t = &builtin().unwrap()[0];
        assert_eq!(t.name, "jj");
        assert_eq!(t.tested_range(), ">= 0.48.0, < 0.49.0");
        assert!(t.in_range("0.48.0") && t.in_range("0.48.9"));
        assert!(!t.in_range("0.49.0") && !t.in_range("0.47.5"));
    }

    #[test]
    fn builtin_list_is_complete_and_strict() {
        let tools = builtin().unwrap();
        let required: Vec<&str> = tools
            .iter()
            .filter(|t| t.required)
            .map(|t| t.name.as_str())
            .collect();
        assert_eq!(
            required,
            [
                "jj", "git", "git-bug", "mise", "ledger", "issues", "gates", "gitleaks"
            ]
        );
        let optional: Vec<&str> = tools
            .iter()
            .filter(|t| !t.required)
            .map(|t| t.name.as_str())
            .collect();
        assert_eq!(optional, ["difftastic", "ripgrep", "fd", "ast-grep"]);
        let err = parse("[[tool]]\nname = \"x\"\nversion = []\nmin = \"1\"\nrequired = true\ninstall = \"\"\ncolour = 1\n").unwrap_err();
        assert!(err.to_string().contains("colour"), "{err}");
    }

    /// `atelier setup` installs what CI tests with: each `mise` spec is a
    /// pin of the repository's mise.toml, and in the tested range.
    #[test]
    fn mise_specs_match_the_repository_pins() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../mise.toml");
        let pins: toml_edit::DocumentMut = std::fs::read_to_string(path).unwrap().parse().unwrap();
        let tools = builtin().unwrap();
        let mut seen = 0;
        for t in &tools {
            let Some(spec) = &t.mise else { continue };
            let (name, version) = spec.rsplit_once('@').unwrap();
            assert_eq!(pins["tools"][name].as_str(), Some(version), "{spec}");
            assert!(t.in_range(version), "{spec} outside {}", t.tested_range());
            seen += 1;
        }
        assert_eq!(seen, 3);
    }
}
