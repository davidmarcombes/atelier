//! Built-in templates (embedded from the repository's `templates/`) and
//! rendering with minijinja.
//!
//! Rendered: everything under `templates/project/`, the stack's
//! `agents/<stack>.md`, and profile `files/` whose name ends in `.j2` (the
//! suffix is dropped). Other profile files are copied as they are, so a file
//! that contains `{{` (a CI workflow, say) needs no escaping.

use std::collections::BTreeMap;

use include_dir::{Dir, include_dir};
use minijinja::{Environment, UndefinedBehavior};
use serde::Serialize;

use crate::profile::Profile;
use crate::project;
use crate::{Error, Result};

/// The repository's `templates/` directory.
pub static BUILTIN: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/../../templates");

/// Lines atelier itself wants in every `.gitignore`: mise's per-user
/// override files.
pub const ATELIER_GITIGNORE: &[&str] = &["mise.local.toml", ".mise.local.toml"];

/// Every file under `dir`, as (path relative to `dir` with `/`, bytes).
pub fn files_under(dir: &Dir<'static>) -> Vec<(String, &'static [u8])> {
    fn walk(d: &Dir<'static>, base: &std::path::Path, out: &mut Vec<(String, &'static [u8])>) {
        for f in d.files() {
            let rel = f.path().strip_prefix(base).unwrap_or(f.path());
            let rel: Vec<String> = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect();
            out.push((rel.join("/"), f.contents()));
        }
        for sub in d.dirs() {
            walk(sub, base, out);
        }
    }
    let mut out = Vec::new();
    walk(dir, dir.path(), &mut out);
    out.sort();
    out
}

/// Variables available to every template.
#[derive(Debug, Clone, Serialize)]
pub struct Vars {
    pub project: String,
    pub stack: String,
    pub atelier_version: String,
    /// Tool name → tested range, e.g. `jj` → `>= 0.48.0, < 0.49.0`.
    pub tested_versions: BTreeMap<String, String>,
    pub stack_agents: bool,
    /// The `default` policy's gates, in order.
    pub gates: Vec<GateView>,
    /// Every policy name.
    pub policies: Vec<String>,
    /// Regex-escaped directory names to allowlist in `.gitleaks.toml`.
    pub ignored_dirs: Vec<String>,
}

/// A gate as the project's `agents/gates.md` shows it.
#[derive(Debug, Clone, Serialize)]
pub struct GateView {
    pub name: String,
    /// The command line, or `None` for a built-in gate.
    pub command: Option<String>,
    pub builtin: Option<String>,
    pub required: bool,
}

/// The `default` policy's gates of `f`, and its policy names.
pub fn gate_views(f: &gates::format::GatesFile) -> (Vec<GateView>, Vec<String>) {
    let gates = f
        .policy_gates(gates::format::DEFAULT_POLICY)
        .unwrap_or_default()
        .into_iter()
        .map(|(name, g)| GateView {
            name: name.to_owned(),
            command: g.argv.as_deref().map(crate::exec::display),
            builtin: g.builtin.map(|b| b.name().to_owned()),
            required: g.required,
        })
        .collect();
    (gates, f.policy.keys().cloned().collect())
}

pub fn render(name: &str, source: &str, vars: &Vars) -> Result<String> {
    let mut env = Environment::new();
    env.set_undefined_behavior(UndefinedBehavior::Strict);
    let syntax = minijinja::syntax::SyntaxConfig::builder()
        .keep_trailing_newline(true)
        .build()
        .map_err(|e| template_error(name, &e))?;
    env.set_syntax(syntax);
    env.render_str(source, minijinja::value::Serde(vars))
        .map_err(|e| template_error(name, &e))
}

fn template_error(name: &str, e: &minijinja::Error) -> Error {
    Error::InvalidProfile {
        name: name.to_owned(),
        message: format!("template error: {e}"),
    }
}

/// Directory names from `.gitignore` lines that gitleaks should skip:
/// `/target` → `target`, `.venv/` → `\.venv`. Glob patterns are left out.
pub fn ignored_dirs(gitignore: &[String]) -> Vec<String> {
    gitignore
        .iter()
        .map(|l| l.trim().trim_start_matches('/').trim_end_matches('/'))
        .filter(|l| !l.is_empty() && !l.contains(['*', '?', '[', '!', '#']))
        .map(|l| {
            l.chars().fold(String::new(), |mut s, c| {
                if "\\.+(){}|^$".contains(c) {
                    s.push('\\');
                }
                s.push(c);
                s
            })
        })
        .collect()
}

/// Every file `init` writes from templates, as (repo-relative path,
/// content): common project templates, the stack's agent file and extra
/// files, and the gate policy.
pub fn outputs(profile: &Profile, vars: &Vars) -> Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    let project = BUILTIN
        .get_dir("project")
        .ok_or_else(|| Error::Environment("templates/project is missing from the binary".into()))?;
    for (path, bytes) in files_under(project) {
        let source = String::from_utf8_lossy(bytes);
        out.push((path.clone(), render(&path, &source, vars)?));
    }
    if let Some(agents) = &profile.agents {
        let path = format!("agents/{}.md", profile.meta.name);
        out.push((path.clone(), render(&path, agents, vars)?));
    }
    for (path, content) in &profile.files {
        match path.strip_suffix(".j2") {
            Some(plain) => out.push((plain.to_owned(), render(path, content, vars)?)),
            None => out.push((path.clone(), content.clone())),
        }
    }
    out.push((project::GATES.to_owned(), profile.gates_toml.clone()));
    out.push((project::REVIEW.to_owned(), profile.review_toml.clone()));
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {

    /// Templates are stored with LF (ADR 0038); a CRLF checkout of this
    /// repository would otherwise leak CR into generated files.
    #[test]
    fn every_builtin_template_is_lf() {
        fn walk(dir: &Dir<'_>, bad: &mut Vec<String>) {
            for f in dir.files() {
                if f.contents().contains(&b'\r') {
                    bad.push(f.path().display().to_string());
                }
            }
            for d in dir.dirs() {
                walk(d, bad);
            }
        }
        let mut bad = Vec::new();
        walk(&BUILTIN, &mut bad);
        assert!(bad.is_empty(), "CR in {bad:?}");
    }

    use super::*;
    use crate::profile::Profiles;

    fn vars(profile: &Profile) -> Vars {
        Vars {
            project: "demo".into(),
            stack: profile.meta.name.clone(),
            atelier_version: "0.1.0".into(),
            tested_versions: [
                ("jj", ">= 0.48.0, < 0.49.0"),
                ("git", ">= 2.40.0"),
                ("git-bug", ">= 0.12.0, < 0.13.0"),
                ("ledger", ">= 0.1.0, < 0.2.0"),
                ("gitleaks", ">= 8.19.0, < 9.0.0"),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect(),
            stack_agents: profile.agents.is_some(),
            gates: gate_views(&profile.gates).0,
            policies: gate_views(&profile.gates).1,
            ignored_dirs: ignored_dirs(&profile.meta.gitignore),
        }
    }

    #[test]
    fn renders_every_builtin_stack() {
        let profiles = Profiles::load(None).unwrap();
        for name in ["rust", "python", "node", "none"] {
            let p = profiles.get(name).unwrap();
            let files: BTreeMap<String, String> =
                outputs(p, &vars(p)).unwrap().into_iter().collect();
            let agents = &files["AGENTS.md"];
            assert!(agents.starts_with("# AGENTS.md — demo\n"), "{agents}");
            assert!(agents.ends_with('\n'));
            assert_eq!(
                agents.contains(&format!("agents/{name}.md")),
                name != "none"
            );
            assert_eq!(files["CLAUDE.md"], "@AGENTS.md\n");
            assert!(files["agents/jj.md"].contains("Tested with jj >= 0.48.0, < 0.49.0"));
            assert!(files["agents/gates.md"].contains("**secrets**: `gitleaks dir ."));
            assert!(files.contains_key(".atelier/gates.toml"));
            assert!(!files.values().any(|c| c.contains("{{") || c.contains("{%")));
            let leaks = &files[".gitleaks.toml"];
            assert!(leaks.contains("useDefault = true"));
            leaks.parse::<toml_edit::DocumentMut>().unwrap();
        }
        let rust = profiles.get("rust").unwrap();
        let files: BTreeMap<String, String> =
            outputs(rust, &vars(rust)).unwrap().into_iter().collect();
        assert!(files["rust-toolchain.toml"].contains("channel = \"1.100.1\""));
        assert!(files[".gitleaks.toml"].contains("'''(^|/)target/'''"));
    }

    #[test]
    fn gitleaks_dirs_are_escaped_and_globs_skipped() {
        let lines: Vec<String> = [
            "/target",
            ".venv/",
            "__pycache__/",
            "*.log",
            "node_modules/",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        assert_eq!(
            ignored_dirs(&lines),
            ["target", "\\.venv", "__pycache__", "node_modules"]
        );
    }

    #[test]
    fn undefined_variables_are_errors() {
        let profiles = Profiles::load(None).unwrap();
        let p = profiles.get("none").unwrap();
        let err = render("x", "{{ nope }}", &vars(p)).unwrap_err();
        assert_eq!(err.kind(), "invalid-profile");
    }
}
