//! The user's config, `$XDG_CONFIG_HOME/atelier/config.toml` (else
//! `~/.config/atelier/config.toml`): what belongs to this machine rather
//! than to a project. Written by `atelier setup`, read by `init` (machine
//! id) and `run` (harness, model). See docs/atelier-spec.md, "setup".

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::{Error, IoContext, Result};

pub const FILE: &str = "config.toml";

const HEADER: &str = "\
# atelier's settings for this machine, written by `atelier setup`
# (docs/atelier-spec.md, \"setup\"). Command-line flags and a project's
# .atelier/project.toml take precedence.
";

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UserConfig {
    /// This machine's ledger id, used by `atelier init`.
    pub machine_id: Option<String>,
    /// Directories where `atelier setup` found or installed the tools,
    /// searched after `PATH` (see [`crate::exec::tool_dirs`]).
    #[serde(default)]
    pub tool_dirs: Vec<String>,
    #[serde(default)]
    pub jobs: UserJobs,
}

/// `[jobs]`: defaults for `atelier run`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UserJobs {
    /// Harness profile when neither `--harness` nor the project names one.
    pub harness: Option<String>,
    /// Model for that harness when `--model` isn't given.
    pub model: Option<String>,
}

impl UserConfig {
    /// The model to use with harness `harness`: the configured model only
    /// goes with the configured harness, since model names are per agent.
    pub fn model_for(&self, harness: &str) -> Option<&str> {
        match (&self.jobs.harness, &self.jobs.model) {
            (Some(h), Some(m)) if h == harness => Some(m),
            _ => None,
        }
    }
}

/// Where the file is, if a config directory can be found.
pub fn path() -> Option<PathBuf> {
    crate::profile::config_dir().map(|d| d.join(FILE))
}

pub fn parse(path: &Path, text: &str) -> Result<UserConfig> {
    let c: UserConfig = toml_edit::de::from_str(text)
        .map_err(|e| Error::Environment(format!("{}: {e}", path.display())))?;
    if let Some(m) = &c.machine_id {
        m.parse::<ledger::event::MachineId>()
            .map_err(|e| Error::Environment(format!("{}: machine_id: {e}", path.display())))?;
    }
    Ok(c)
}

/// The config at `path`; a missing file is the empty config.
pub fn read_at(path: &Path) -> Result<UserConfig> {
    match ledger::files::read(path).ctx(|| format!("reading {}", path.display()))? {
        None => Ok(UserConfig::default()),
        Some(bytes) => parse(path, &String::from_utf8_lossy(&bytes)),
    }
}

/// The user's config; empty when there is no config directory or file.
pub fn read() -> Result<UserConfig> {
    path().map_or_else(|| Ok(UserConfig::default()), |p| read_at(&p))
}

/// What `setup` sets; `None` leaves a value as it is.
#[derive(Debug, Clone, Default)]
pub struct Changes {
    pub machine_id: Option<String>,
    /// Replaces `tool_dirs` when it differs.
    pub tool_dirs: Option<Vec<String>>,
    pub harness: Option<String>,
    pub model: Option<String>,
}

/// `text` (the current file, or `None`) with `changes` applied, keeping
/// comments and every other line; `None` when nothing changes.
pub fn apply(text: Option<&str>, changes: &Changes) -> Result<Option<String>> {
    let original = text.unwrap_or_default();
    let mut doc: toml_edit::DocumentMut = original
        .parse()
        .map_err(|e| Error::Environment(format!("{FILE}: {e}")))?;
    let mut dirty = false;
    if let Some(m) = &changes.machine_id
        && doc.get("machine_id").and_then(|v| v.as_str()) != Some(m)
    {
        doc["machine_id"] = toml_edit::value(m.as_str());
        dirty = true;
    }
    if let Some(dirs) = &changes.tool_dirs {
        let current: Option<Vec<&str>> = doc
            .get("tool_dirs")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str()).collect());
        if current.as_deref() != Some(&dirs.iter().map(String::as_str).collect::<Vec<_>>()[..]) {
            let mut array = toml_edit::Array::new();
            for d in dirs {
                array.push(d.as_str());
            }
            // Top-level keys go before the first table.
            doc.insert("tool_dirs", toml_edit::value(array));
            dirty = true;
        }
    }
    for (key, value) in [("harness", &changes.harness), ("model", &changes.model)] {
        let Some(v) = value else { continue };
        if doc
            .get("jobs")
            .and_then(|j| j.get(key))
            .and_then(|x| x.as_str())
            == Some(v)
        {
            continue;
        }
        if !doc.contains_table("jobs") {
            doc["jobs"] = toml_edit::table();
        }
        doc["jobs"][key] = toml_edit::value(v.as_str());
        dirty = true;
    }
    if !dirty {
        return Ok(None);
    }
    let body = doc.to_string();
    Ok(Some(if text.is_none() {
        format!("{HEADER}{body}")
    } else {
        body
    }))
}

/// Write the config file (creating its directory), LF endings.
pub fn write(path: &Path, text: &str) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).ctx(|| format!("creating {}", dir.display()))?;
    }
    ledger::files::write_atomic(path, text.replace("\r\n", "\n").as_bytes())
        .ctx(|| format!("writing {}", path.display()))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn changes(m: Option<&str>, h: Option<&str>, model: Option<&str>) -> Changes {
        Changes {
            machine_id: m.map(str::to_owned),
            tool_dirs: None,
            harness: h.map(str::to_owned),
            model: model.map(str::to_owned),
        }
    }

    #[test]
    fn parses_the_documented_file() {
        let c = parse(
            Path::new("config.toml"),
            "machine_id = \"desk\"\n[jobs]\nharness = \"claude-code-default\"\nmodel = \"sonnet\"\n",
        )
        .unwrap();
        assert_eq!(c.machine_id.as_deref(), Some("desk"));
        assert_eq!(c.model_for("claude-code-default"), Some("sonnet"));
        assert_eq!(c.model_for("other"), None);
        assert_eq!(parse(Path::new("c"), "").unwrap(), UserConfig::default());
    }

    #[test]
    fn rejects_unknown_keys_and_bad_machine_ids() {
        let e = parse(Path::new("c"), "colour = 1\n").unwrap_err();
        assert!(e.to_string().contains("colour"), "{e}");
        let e = parse(Path::new("c"), "machine_id = \"Not Valid\"\n").unwrap_err();
        assert!(e.to_string().contains("machine_id"), "{e}");
    }

    #[test]
    fn a_new_file_gets_a_header() {
        let t = apply(None, &changes(Some("desk"), Some("h"), None))
            .unwrap()
            .unwrap();
        assert!(t.starts_with("# atelier's settings"), "{t}");
        let c = parse(Path::new("c"), &t).unwrap();
        assert_eq!(c.machine_id.as_deref(), Some("desk"));
        assert_eq!(c.jobs.harness.as_deref(), Some("h"));
    }

    #[test]
    fn changes_keep_comments_and_other_values() {
        let before =
            "# mine\nmachine_id = \"desk\" # here\n\n[jobs]\n# my harness\nharness = \"a\"\n";
        let after = apply(Some(before), &changes(None, None, Some("opus")))
            .unwrap()
            .unwrap();
        assert!(
            after.contains("# mine") && after.contains("# my harness"),
            "{after}"
        );
        assert!(after.contains("machine_id = \"desk\" # here"), "{after}");
        let c = parse(Path::new("c"), &after).unwrap();
        assert_eq!(c.model_for("a"), Some("opus"));
    }

    #[test]
    fn tool_dirs_are_written_once_and_read_back() {
        let mut c = changes(None, None, None);
        c.tool_dirs = Some(vec!["C:/mise/shims".into(), "/home/me/.cargo/bin".into()]);
        let before = "machine_id = \"desk\"\n[jobs]\nharness = \"a\"\n";
        let after = apply(Some(before), &c).unwrap().unwrap();
        let parsed = parse(Path::new("c"), &after).unwrap();
        assert_eq!(parsed.tool_dirs, ["C:/mise/shims", "/home/me/.cargo/bin"]);
        assert_eq!(parsed.jobs.harness.as_deref(), Some("a"), "{after}");
        assert_eq!(apply(Some(&after), &c).unwrap(), None, "unchanged");
    }

    #[test]
    fn nothing_to_change_is_none() {
        let t = "machine_id = \"desk\"\n[jobs]\nharness = \"a\"\n";
        assert_eq!(
            apply(Some(t), &changes(Some("desk"), Some("a"), None)).unwrap(),
            None
        );
        assert_eq!(apply(None, &Changes::default()).unwrap(), None);
    }
}
