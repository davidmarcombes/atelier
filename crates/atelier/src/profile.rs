//! Stack profiles: data folders, not code (ADR 0030).
//!
//! Built-ins come from `templates/stacks/<name>/` (embedded). User profiles
//! in `$XDG_CONFIG_HOME/atelier/stacks/<name>/` replace a built-in of the
//! same name as a whole. A profile folder holds exactly:
//!
//! - `profile.toml`, `gates.toml`, `mise.toml` (all required),
//! - `review.toml` (optional; default: the `none` stack's),
//! - `agents/<name>.md` (optional),
//! - `files/**` (optional; written into the project, see `templates`).
//!
//! Anything else, and any unknown key, is an error.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::templates::{BUILTIN, files_under};
use crate::{Error, IoContext, Result};

/// `profile.toml`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Meta {
    pub name: String,
    pub description: String,
    /// argv of the stack's own init command, run without VCS; empty for none.
    pub init: Vec<String>,
    /// Files whose presence means "this stack" (adopt mode).
    pub detect: Vec<String>,
    /// Tools this stack needs; each must be pinned in the profile's mise.toml.
    pub tools: Vec<String>,
    /// Lines to add to `.gitignore`.
    pub gitignore: Vec<String>,
    /// Variables for the project's jobs (gates, unsandboxed agents), such
    /// as a build cache shared by every job; `{cache}` is the project's
    /// cache directory. The project's `[jobs] env` overrides them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub job_env: BTreeMap<String, String>,
}

/// Where a profile came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Builtin,
    User(PathBuf),
}

impl Source {
    pub fn label(&self) -> &'static str {
        match self {
            Source::Builtin => "builtin",
            Source::User(_) => "user",
        }
    }
}

/// A loaded, validated profile.
#[derive(Debug, Clone)]
pub struct Profile {
    pub meta: Meta,
    /// `gates.toml`, parsed (docs/gates-spec.md).
    pub gates: gates::format::GatesFile,
    /// `gates.toml` as written, copied into projects.
    pub gates_toml: String,
    /// `review.toml`, parsed (docs/review-spec.md).
    pub review: crate::review::format::ReviewFile,
    /// `review.toml` as written (or the default), copied into projects.
    pub review_toml: String,
    /// `mise.toml` as written.
    pub mise_toml: String,
    /// Tool → pinned version, from `mise.toml`'s `[tools]`.
    pub pins: BTreeMap<String, String>,
    /// `agents/<name>.md`, if any.
    pub agents: Option<String>,
    /// `files/**`: (path relative to `files/`, content).
    pub files: Vec<(String, String)>,
    pub source: Source,
    /// `sha256:<hex>` over every file of the profile.
    pub hash: String,
}

/// The review policy of a profile without `review.toml`: the `none` stack's.
fn default_review() -> Result<String> {
    BUILTIN
        .get_file("stacks/none/review.toml")
        .and_then(|f| f.contents_utf8())
        .map(str::to_owned)
        .ok_or_else(|| {
            Error::Environment(
                "templates/stacks/none/review.toml is missing from the binary".into(),
            )
        })
}

/// Parse and validate one profile from its files (path relative to the
/// profile folder, with `/`).
pub fn parse(dir_name: &str, files: &BTreeMap<String, String>, source: Source) -> Result<Profile> {
    let bad = |message: String| Error::InvalidProfile {
        name: dir_name.to_owned(),
        message,
    };
    let need = |file: &str| {
        files
            .get(file)
            .ok_or_else(|| bad(format!("{file} is missing")))
    };
    let agents_file = format!("agents/{dir_name}.md");
    for path in files.keys() {
        let known = ["profile.toml", "gates.toml", "mise.toml", "review.toml"]
            .contains(&path.as_str())
            || *path == agents_file
            || path.starts_with("files/");
        if !known {
            return Err(bad(format!(
                "unexpected file {path} (allowed: profile.toml, gates.toml, mise.toml, review.toml, {agents_file}, files/**)"
            )));
        }
    }

    let meta: Meta = toml_edit::de::from_str(need("profile.toml")?)
        .map_err(|e| bad(format!("profile.toml: {e}")))?;
    let gates_toml = need("gates.toml")?.clone();
    let gates = gates::format::parse(&gates_toml).map_err(|e| bad(format!("gates.toml: {e}")))?;
    let review_toml = match files.get("review.toml") {
        Some(t) => t.clone(),
        None => default_review()?,
    };
    let review =
        crate::review::format::parse(&review_toml).map_err(|e| bad(format!("review.toml: {e}")))?;
    let mise_toml = need("mise.toml")?.clone();
    let pins = mise_pins(&mise_toml).map_err(|m| bad(format!("mise.toml: {m}")))?;

    if meta.name != dir_name {
        return Err(bad(format!(
            "profile.toml says name = \"{}\" but the folder is {dir_name}",
            meta.name
        )));
    }
    if meta.description.trim().is_empty() {
        return Err(bad("description is empty".into()));
    }
    if meta.init.iter().any(String::is_empty) {
        return Err(bad("init has an empty argument".into()));
    }
    for d in &meta.detect {
        if d.is_empty() || d.contains("..") || Path::new(d).is_absolute() {
            return Err(bad(format!("detect entry `{d}` must be a relative path")));
        }
    }
    for t in &meta.tools {
        if !pins.contains_key(t) {
            return Err(bad(format!("tool `{t}` is not pinned in mise.toml")));
        }
    }
    crate::jobs::check_env(&meta.job_env).map_err(|m| bad(format!("job_env: {m}")))?;
    if meta
        .gitignore
        .iter()
        .any(|l| l.trim().is_empty() || l.contains('\n'))
    {
        return Err(bad(
            "gitignore entries must be single non-empty lines".into()
        ));
    }
    let mut review_problems = crate::review::format::rules(&review);
    review_problems.extend(crate::review::format::with_gates(&review, &gates));
    if !review_problems.is_empty() {
        return Err(bad(format!(
            "review.toml: {}",
            review_problems
                .iter()
                .map(|p| format!("{}: {}", p.at, p.message))
                .collect::<Vec<_>>()
                .join("; ")
        )));
    }
    let problems = gates::check::rules(&gates);
    if !problems.is_empty() {
        return Err(bad(format!(
            "gates.toml: {}",
            problems
                .iter()
                .map(|p| format!("{}: {}", p.at, p.message))
                .collect::<Vec<_>>()
                .join("; ")
        )));
    }

    let mut hasher = Sha256::new();
    for (path, content) in files {
        hasher.update(path.as_bytes());
        hasher.update([0]);
        hasher.update(content.as_bytes());
        hasher.update([0]);
    }
    let hash = hasher
        .finalize()
        .iter()
        .fold(String::from("sha256:"), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        });

    Ok(Profile {
        agents: files.get(&agents_file).cloned(),
        files: files
            .iter()
            .filter_map(|(p, c)| p.strip_prefix("files/").map(|r| (r.to_owned(), c.clone())))
            .collect(),
        meta,
        gates,
        gates_toml,
        review,
        review_toml,
        mise_toml,
        pins,
        source,
        hash,
    })
}

/// `[tools]` of a mise.toml as tool → version. Values may be a string or a
/// table with a `version` string.
pub fn mise_pins(text: &str) -> std::result::Result<BTreeMap<String, String>, String> {
    let doc: toml_edit::DocumentMut = text
        .parse()
        .map_err(|e: toml_edit::TomlError| e.to_string())?;
    let Some(tools) = doc.get("tools") else {
        return Ok(BTreeMap::new());
    };
    let tools = tools
        .as_table_like()
        .ok_or_else(|| "`tools` must be a table".to_owned())?;
    tools
        .iter()
        .map(|(k, v)| {
            let version = v
                .as_str()
                .or_else(|| {
                    v.as_table_like()
                        .and_then(|t| t.get("version"))
                        .and_then(|x| x.as_str())
                })
                .ok_or_else(|| format!("tools.{k} must be a version string"))?;
            Ok((k.to_owned(), version.to_owned()))
        })
        .collect()
}

/// `$XDG_CONFIG_HOME/atelier/stacks`, else `~/.config/atelier/stacks`
/// (`HOME`, or `USERPROFILE` on Windows), on every OS.
pub fn user_dir() -> Option<PathBuf> {
    config_dir().map(|c| c.join("stacks"))
}

/// `$XDG_CONFIG_HOME/atelier`, else `~/.config/atelier` (`HOME`, or
/// `USERPROFILE` on Windows), on every OS.
pub fn config_dir() -> Option<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|x| !x.is_empty())
        .map(PathBuf::from)
        .or_else(|| home_dir().map(|h| h.join(".config")))?;
    Some(config.join("atelier"))
}

/// The user's home directory: `HOME`, else `USERPROFILE` (Windows).
pub fn home_dir() -> Option<PathBuf> {
    ["HOME", "USERPROFILE"].iter().find_map(|v| {
        std::env::var_os(v)
            .filter(|x| !x.is_empty())
            .map(PathBuf::from)
    })
}

/// Every available profile: built-ins, then user profiles replacing
/// built-ins of the same name.
#[derive(Debug, Clone)]
pub struct Profiles {
    map: BTreeMap<String, Profile>,
}

impl Profiles {
    pub fn load(user: Option<&Path>) -> Result<Profiles> {
        let mut map = BTreeMap::new();
        let stacks = BUILTIN.get_dir("stacks").ok_or_else(|| {
            Error::Environment("templates/stacks is missing from the binary".into())
        })?;
        for dir in stacks.dirs() {
            let name = dir
                .path()
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            let files = files_under(dir)
                .into_iter()
                .map(|(p, b)| (p, String::from_utf8_lossy(b).into_owned()))
                .collect();
            map.insert(name.clone(), parse(&name, &files, Source::Builtin)?);
        }
        if let Some(user) = user
            && user.is_dir()
        {
            let entries = fs::read_dir(user).ctx(|| format!("reading {}", user.display()))?;
            let mut dirs: Vec<PathBuf> = entries
                .filter_map(std::result::Result::ok)
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            dirs.sort();
            for dir in dirs {
                let name = dir
                    .file_name()
                    .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                let files = read_tree(&dir)?;
                map.insert(
                    name.clone(),
                    parse(&name, &files, Source::User(dir.clone()))?,
                );
            }
        }
        Ok(Profiles { map })
    }

    pub fn names(&self) -> Vec<String> {
        self.map.keys().cloned().collect()
    }

    pub fn all(&self) -> impl Iterator<Item = &Profile> {
        self.map.values()
    }

    pub fn get(&self, name: &str) -> Result<&Profile> {
        self.map.get(name).ok_or_else(|| Error::UnknownStack {
            name: name.to_owned(),
            available: self.names(),
        })
    }

    /// Adopt mode: the one profile whose `detect` matches a file in `dir`.
    pub fn detect(&self, dir: &Path) -> Result<&Profile> {
        let found: Vec<&Profile> = self
            .map
            .values()
            .filter(|p| p.meta.detect.iter().any(|d| dir.join(d).exists()))
            .collect();
        match found.as_slice() {
            [one] => Ok(one),
            [] => Err(Error::Detect(format!(
                "no stack profile matches {} (available: {}); none of their detect files exist",
                dir.display(),
                self.names().join(", ")
            ))),
            many => Err(Error::Detect(format!(
                "several stack profiles match {}: {}",
                dir.display(),
                many.iter()
                    .map(|p| p.meta.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))),
        }
    }
}

/// Every file under `dir`, as (relative path with `/`, content).
fn read_tree(dir: &Path) -> Result<BTreeMap<String, String>> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, String>) -> Result<()> {
        let entries = fs::read_dir(dir).ctx(|| format!("reading {}", dir.display()))?;
        for entry in entries {
            let path = entry.ctx(|| format!("reading {}", dir.display()))?.path();
            if path.is_dir() {
                walk(base, &path, out)?;
            } else {
                let rel: Vec<String> = path
                    .strip_prefix(base)
                    .unwrap_or(&path)
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect();
                let content =
                    fs::read_to_string(&path).ctx(|| format!("reading {}", path.display()))?;
                out.insert(rel.join("/"), content);
            }
        }
        Ok(())
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out)?;
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn files(profile: &str, gates: &str, mise: &str) -> BTreeMap<String, String> {
        [
            ("profile.toml", profile),
            ("gates.toml", gates),
            ("mise.toml", mise),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
    }

    const PROFILE: &str = "name = \"py\"\ndescription = \"d\"\ninit = [\"uv\", \"init\", \"--vcs\", \"none\"]\n\
        detect = [\"pyproject.toml\"]\ntools = [\"uv\"]\ngitignore = [\".venv/\"]\n";
    const GATES: &str = "v = 1\n[gate.t]\nargv = [\"pytest\"]\ntimeout_s = 10\n\
        [policy.default]\ngates = [\"t\"]\n";
    const MISE: &str = "[tools]\nuv = \"0.13.17\"\n";

    fn err(profile: &str, gates: &str, mise: &str) -> String {
        parse("py", &files(profile, gates, mise), Source::Builtin)
            .unwrap_err()
            .to_string()
    }

    #[test]
    fn parses_a_valid_profile() {
        let p = parse("py", &files(PROFILE, GATES, MISE), Source::Builtin).unwrap();
        assert_eq!(p.meta.init, ["uv", "init", "--vcs", "none"]);
        assert_eq!(p.pins["uv"], "0.13.17");
        assert_eq!(p.gates.gate["t"].timeout_s, 10);
        assert!(p.hash.starts_with("sha256:") && p.hash.len() == 7 + 64);
        // no review.toml: the `none` stack's
        assert_eq!(p.review.mode, crate::review::format::Mode::Shadow);
        assert!(p.review_toml.contains("always_human"));
    }

    #[test]
    fn review_toml_is_validated() {
        let mut f = files(PROFILE, GATES, MISE);
        f.insert("review.toml".into(), "v = 1\nmode = \"yolo\"\n".into());
        let e = parse("py", &f, Source::Builtin).unwrap_err().to_string();
        assert!(e.contains("review.toml"), "{e}");
        f.insert(
            "review.toml".into(),
            "v = 1\n[auto]\npolicy = \"fast\"\n".into(),
        );
        let e = parse("py", &f, Source::Builtin).unwrap_err().to_string();
        assert!(e.contains("no policy `fast`"), "{e}");
    }

    #[test]
    fn rejects_invalid_profiles() {
        assert!(err(&format!("{PROFILE}colour = 1\n"), GATES, MISE).contains("colour"));
        assert!(
            err(
                &PROFILE.replace("name = \"py\"", "name = \"other\""),
                GATES,
                MISE
            )
            .contains("folder")
        );
        assert!(err(PROFILE, GATES, "[tools]\n").contains("not pinned"));
        assert!(err(PROFILE, &GATES.replace("v = 1", "v = 2"), MISE).contains("only version 1"));
        assert!(
            err(PROFILE, &format!("{GATES}[gate.t]\nargv = [\"x\"]\n"), MISE).contains("duplicate")
        );
        assert!(
            err(
                PROFILE,
                &GATES.replace("timeout_s = 10", "timeout_s = 0"),
                MISE
            )
            .contains("timeout")
        );
        assert!(
            err(
                &PROFILE.replace("\"pyproject.toml\"", "\"../x\""),
                GATES,
                MISE
            )
            .contains("relative")
        );
        let mut extra = files(PROFILE, GATES, MISE);
        extra.insert("gate.toml".into(), String::new());
        assert!(
            parse("py", &extra, Source::Builtin)
                .unwrap_err()
                .to_string()
                .contains("unexpected file gate.toml")
        );
    }

    #[test]
    fn builtins_load_and_detect() {
        let all = Profiles::load(None).unwrap();
        assert_eq!(all.names(), ["node", "none", "python", "rust"]);
        assert!(
            all.get("rust")
                .unwrap()
                .files
                .iter()
                .any(|(p, _)| p == "rust-toolchain.toml")
        );
        assert_eq!(all.get("cobol").unwrap_err().kind(), "unknown-stack");
        for p in all.all() {
            assert!(
                p.gates
                    .policy_gates("default")
                    .unwrap()
                    .iter()
                    .any(|(n, _)| *n == "secrets"),
                "{}",
                p.meta.name
            );
            assert!(p.meta.tools.iter().any(|t| t == "gitleaks"));
            assert_eq!(
                p.review.mode,
                crate::review::format::Mode::Shadow,
                "{}",
                p.meta.name
            );
            assert!(
                p.review
                    .auto
                    .always_human
                    .iter()
                    .any(|g| g == ".atelier/**"),
                "{}",
                p.meta.name
            );
        }
    }

    #[test]
    fn user_profiles_override_builtins() {
        let dir = std::env::temp_dir().join(format!("atelier-profile-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let rust = dir.join("rust");
        fs::create_dir_all(rust.join("agents")).unwrap();
        fs::write(
            rust.join("profile.toml"),
            PROFILE
                .replace("\"py\"", "\"rust\"")
                .replace("\"d\"", "\"my rust\""),
        )
        .unwrap();
        fs::write(rust.join("gates.toml"), GATES).unwrap();
        fs::write(rust.join("mise.toml"), MISE).unwrap();
        fs::write(rust.join("agents").join("rust.md"), "mine\n").unwrap();
        let all = Profiles::load(Some(&dir)).unwrap();
        let p = all.get("rust").unwrap();
        assert_eq!(p.meta.description, "my rust");
        assert_eq!(p.source, Source::User(rust.clone()));
        assert_eq!(p.agents.as_deref(), Some("mine\n"));
        assert_eq!(all.get("python").unwrap().source, Source::Builtin);
        fs::write(rust.join("stray.txt"), "x").unwrap();
        assert_eq!(
            Profiles::load(Some(&dir)).unwrap_err().kind(),
            "invalid-profile"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn detection_needs_exactly_one_match() {
        let all = Profiles::load(None).unwrap();
        let dir = std::env::temp_dir().join(format!("atelier-detect-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        assert_eq!(all.detect(&dir).unwrap_err().kind(), "detect");
        fs::write(dir.join("Cargo.toml"), "").unwrap();
        assert_eq!(all.detect(&dir).unwrap().meta.name, "rust");
        fs::write(dir.join("package.json"), "{}").unwrap();
        let e = all.detect(&dir).unwrap_err().to_string();
        assert!(e.contains("node, rust"), "{e}");
        let _ = fs::remove_dir_all(&dir);
    }
}
