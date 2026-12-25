//! `.atelier/project.toml` (committed): which stack and profile a project
//! was set up with. Paths of the other files atelier keeps in `.atelier/`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{Error, IoContext, Result};

pub const PROJECT: &str = ".atelier/project.toml";
pub const LOG: &str = ".atelier/init.log";
pub const GATES: &str = ".atelier/gates.toml";
pub const REVIEW: &str = crate::review::format::FILE;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectToml {
    pub version: u32,
    pub stack: String,
    pub atelier_version: String,
    /// Date of the first `atelier init` (UTC, `YYYY-MM-DD`).
    pub initialized: String,
    pub profile: ProfileRef,
    /// Paths no agent job may read or edit (absolute, or `~/…`); written by
    /// hand. `atelier run` passes them to the agent as deny rules.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub private_paths: Vec<String>,
    /// Defaults for `atelier run`; optional, written by hand.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jobs: Option<JobsConfig>,
    /// The install step after a land; optional, written by hand.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install: Option<InstallConfig>,
}

/// `[install]` in `.atelier/project.toml` (docs/atelier-spec.md,
/// "`[install]`"): run after each successful `land`, from the repository
/// root at the landed commit.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstallConfig {
    /// The command (argv, no shell) on every OS without its own below.
    pub argv: Option<Vec<String>>,
    /// The command on Windows, instead of `argv`.
    pub windows: Option<Vec<String>>,
    /// The command on Linux and macOS, instead of `argv`.
    pub unix: Option<Vec<String>>,
    /// Seconds before its process tree is killed (default 1800).
    pub timeout_s: Option<u64>,
}

/// `[jobs]` in `.atelier/project.toml` (docs/atelier-spec.md, "Jobs").
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobsConfig {
    /// Harness profile when `--harness` isn't given.
    pub harness: Option<String>,
    /// Revision new workspaces start from (default `main`).
    pub base: Option<String>,
    /// Workspace path, relative to the repository root; placeholders
    /// `{repo}` (the root's directory name) and `{job_id}`.
    pub workspaces: Option<String>,
    /// Variables for jobs; override the stack profile's `job_env`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileRef {
    /// `builtin` or `user`.
    pub source: String,
    /// `sha256:<hex>` of the profile's files at init time.
    pub hash: String,
}

impl ProjectToml {
    pub fn to_toml(&self) -> String {
        format!(
            "# Written by `atelier init`. Describes how this project was set up;\n\
             # see .atelier/init.log for the commands that ran.\n\
             version = {}\n\
             stack = \"{}\"\n\
             atelier_version = \"{}\"\n\
             initialized = \"{}\"\n\
             \n\
             [profile]\n\
             source = \"{}\"\n\
             hash = \"{}\"\n",
            self.version,
            self.stack,
            self.atelier_version,
            self.initialized,
            self.profile.source,
            self.profile.hash
        )
    }

    pub fn parse(text: &str) -> Result<ProjectToml> {
        let p: ProjectToml = toml_edit::de::from_str(text)
            .map_err(|e| Error::Environment(format!("{PROJECT}: {e}")))?;
        if let Some(bad) = p.private_paths.iter().find(|s| !private_form(s)) {
            return Err(Error::Environment(format!(
                "{PROJECT}: private_paths: `{bad}` must be absolute or start with `~/`"
            )));
        }
        if let Some(j) = &p.jobs {
            crate::jobs::check_env(&j.env)
                .map_err(|m| Error::Environment(format!("{PROJECT}: [jobs] env: {m}")))?;
        }
        if p.version != 1 {
            return Err(Error::Environment(format!(
                "{PROJECT}: unsupported version {}; this atelier understands version 1",
                p.version
            )));
        }
        Ok(p)
    }

    /// `root/.atelier/project.toml`, if present.
    pub fn read(root: &Path) -> Result<Option<ProjectToml>> {
        let path = root.join(PROJECT);
        match fs::read_to_string(&path) {
            Ok(text) => ProjectToml::parse(&text).map(Some),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).ctx(|| format!("reading {}", path.display())),
        }
    }
}

/// `~`, `~/…`, or absolute on some OS (`/…`, `\\…`, `C:/…`, `C:\…`):
/// project.toml is shared, so a path for another OS isn't an error here.
fn private_form(s: &str) -> bool {
    let b = s.as_bytes();
    s == "~"
        || s.starts_with("~/")
        || s.starts_with("~\\")
        || s.starts_with('/')
        || s.starts_with("\\\\")
        || (b.len() > 2
            && b[0].is_ascii_alphabetic()
            && b[1] == b':'
            && matches!(b[2], b'/' | b'\\'))
}

impl ProjectToml {
    /// `private_paths` as absolute paths on this machine (`~` is `HOME`,
    /// else `USERPROFILE`), and a warning for each that isn't one here (a
    /// path written for another OS, or no home directory).
    pub fn private_paths(&self) -> (Vec<PathBuf>, Vec<String>) {
        let home = crate::profile::home_dir();
        let mut paths = Vec::new();
        let mut warnings = Vec::new();
        for s in &self.private_paths {
            let p = match s.strip_prefix('~') {
                Some(rest) => home
                    .as_ref()
                    .map(|h| h.join(rest.trim_start_matches(['/', '\\']))),
                None => Some(PathBuf::from(s)),
            };
            match p {
                Some(p) if p.is_absolute() => paths.push(p),
                _ => warnings.push(format!(
                    "private path `{s}` is not an absolute path on this machine ({}); skipped",
                    std::env::consts::OS
                )),
            }
        }
        (paths, warnings)
    }
}

/// Today's date, UTC, `YYYY-MM-DD`.
pub fn today() -> String {
    let d = time::OffsetDateTime::now_utc().date();
    format!("{:04}-{:02}-{:02}", d.year(), u8::from(d.month()), d.day())
}

/// Now, UTC, RFC 3339 to the second.
pub fn now() -> String {
    let t = time::OffsetDateTime::now_utc();
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        t.year(),
        u8::from(t.month()),
        t.day(),
        t.hour(),
        t.minute(),
        t.second()
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_and_is_strict() {
        let p = ProjectToml {
            version: 1,
            stack: "rust".into(),
            atelier_version: "0.1.0".into(),
            initialized: "2026-12-18".into(),
            profile: ProfileRef {
                source: "builtin".into(),
                hash: "sha256:00".into(),
            },
            private_paths: Vec::new(),
            jobs: None,
            install: None,
        };
        assert_eq!(ProjectToml::parse(&p.to_toml()).unwrap(), p);
        let with_install = ProjectToml::parse(&format!(
            "{}\n[install]\nargv = [\"cargo\", \"install\", \"--path\", \".\"]\n\
             windows = [\"pwsh\", \"-File\", \"scripts/install.ps1\"]\ntimeout_s = 60\n",
            p.to_toml()
        ))
        .unwrap();
        let install = with_install.install.unwrap();
        assert_eq!(install.argv.unwrap()[0], "cargo");
        assert_eq!(install.windows.unwrap()[0], "pwsh");
        assert_eq!((install.unix, install.timeout_s), (None, Some(60)));
        assert!(
            ProjectToml::parse(&format!("{}\n[install]\nshell = \"make\"\n", p.to_toml())).is_err()
        );
        let with_jobs = ProjectToml::parse(&format!(
            "{}\n[jobs]\nharness = \"fake\"\nbase = \"trunk\"\n",
            p.to_toml()
        ))
        .unwrap();
        let jobs = with_jobs.jobs.unwrap();
        assert_eq!(jobs.harness.as_deref(), Some("fake"));
        assert_eq!(jobs.base.as_deref(), Some("trunk"));
        assert!(jobs.workspaces.is_none());
        let env = ProjectToml::parse(&format!(
            "{}\n[jobs]\nenv = {{ CARGO_TARGET_DIR = \"{{cache}}/t\" }}\n",
            p.to_toml()
        ))
        .unwrap();
        assert_eq!(env.jobs.unwrap().env["CARGO_TARGET_DIR"], "{cache}/t");
        assert!(
            ProjectToml::parse(&format!(
                "{}\n[jobs]\nenv = {{ X = \"{{repo}}\" }}\n",
                p.to_toml()
            ))
            .is_err()
        );
        assert!(ProjectToml::parse(&format!("{}\n[jobs]\nbogus = 1\n", p.to_toml())).is_err());
        let extra = format!(
            "{}colour = 1\n",
            p.to_toml()
                .replace("\n[profile]", "\ncolour = 1\n[profile]")
        );
        assert!(ProjectToml::parse(&extra).is_err());
        assert!(ProjectToml::parse(&p.to_toml().replace("version = 1", "version = 2")).is_err());
        assert_eq!(today().len(), 10);
        let private = |list: &str| {
            ProjectToml::parse(&p.to_toml().replace(
                "\n[profile]",
                &format!("\nprivate_paths = {list}\n[profile]"),
            ))
        };
        let ok = private(r#"["~/Documents/tree", "/srv/x", 'C:\data', "D:/y"]"#).unwrap();
        let (paths, warnings) = ok.private_paths();
        assert!(paths.iter().all(|p| p.is_absolute()), "{paths:?}");
        // Two of the four are another OS's absolute paths.
        assert_eq!(paths.len() + warnings.len(), 4);
        assert!(paths[0].ends_with("Documents/tree") || paths[0].ends_with("Documents\\tree"));
        assert!(private(r#"["relative/dir"]"#).is_err());
        assert!(private(r#"["~user/x"]"#).is_err());
        assert!(now().ends_with('Z'));
    }
}
