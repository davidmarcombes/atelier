//! Harness profiles (docs/harness-spec.md): how to run one agent CLI, as
//! data. Built-ins in `templates/harnesses/`, then the project's
//! `.atelier/harnesses/`, then the user's `$XDG_CONFIG_HOME/atelier/harnesses/`;
//! a later profile replaces an earlier one of the same name.
//!
//! No agent CLI is named in code: everything about one lives in its profile
//! and, for its usage report, in [`crate::usage`].

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::exec::Runner;
use crate::templates::BUILTIN;
use crate::{Error, IoContext, Result, usage};

/// Placeholders allowed in `argv`, `stdin`, `cwd`, `env` values and
/// `sandbox.wrap`.
pub const PLACEHOLDERS: [&str; 4] = ["prompt_file", "workspace", "model", "job_id"];

/// An `argv` or `sandbox.wrap` element that expands to `private_path_args`
/// once per private path (none without private paths).
pub const PRIVATE_PATHS: &str = "{private_paths}";

/// Placeholders allowed in `private_path_args`.
pub const PATH_PLACEHOLDERS: [&str; 2] = ["path", "posix_path"];

/// Directory of project profiles, relative to the repository root.
pub const PROJECT_DIR: &str = ".atelier/harnesses";

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct HarnessFile {
    name: String,
    agent: String,
    version_cmd: Vec<String>,
    argv: Vec<String>,
    #[serde(default)]
    stdin: Option<String>,
    #[serde(default = "default_cwd")]
    cwd: String,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    env_remove: Vec<String>,
    #[serde(default)]
    env_keep: Vec<String>,
    #[serde(default)]
    private_path_args: Vec<String>,
    timeout_s: u64,
    default_model: String,
    usage: String,
    sandbox: SandboxFile,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct SandboxFile {
    wrap: Vec<String>,
    #[serde(default)]
    workspace_root: Option<String>,
    #[serde(default)]
    host_root: Option<String>,
}

fn default_cwd() -> String {
    "{workspace}".to_owned()
}

/// Where a profile came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase", tag = "kind", content = "path")]
pub enum Source {
    Builtin,
    Project(PathBuf),
    User(PathBuf),
}

impl Source {
    pub fn label(&self) -> &'static str {
        match self {
            Source::Builtin => "builtin",
            Source::Project(_) => "project",
            Source::User(_) => "user",
        }
    }
}

/// A validated harness profile.
#[derive(Debug, Clone)]
pub struct Harness {
    pub name: String,
    pub agent: String,
    pub version_cmd: Vec<String>,
    pub argv: Vec<String>,
    pub stdin: Option<String>,
    pub cwd: String,
    pub env: BTreeMap<String, String>,
    pub env_remove: Vec<String>,
    /// Exceptions to `env_remove`: variables kept although it matches them.
    pub env_keep: Vec<String>,
    /// What `{private_paths}` becomes per private path: the agent's own
    /// deny rules, with `{path}` and `{posix_path}`.
    pub private_path_args: Vec<String>,
    pub timeout_s: u64,
    pub default_model: String,
    pub usage: String,
    /// `sandbox.wrap`: argv prefix; empty means not sandboxed.
    pub wrap: Vec<String>,
    /// `sandbox.workspace_root`: where job workspaces go, as the worker
    /// sees it; `None` uses the project's `[jobs] workspaces`.
    pub workspace_root: Option<String>,
    /// `sandbox.host_root`: how this machine reaches `workspace_root`, when
    /// the worker's path isn't a path here (`\\wsl$\<distro>\…`).
    pub host_root: Option<String>,
    pub source: Source,
}

/// Values for the placeholders.
#[derive(Debug, Clone)]
pub struct Vars {
    pub prompt_file: String,
    /// The workspace as the worker sees it: `{workspace}` in `argv`,
    /// `sandbox.wrap` and `env`.
    pub workspace: String,
    /// The workspace as this machine sees it: `{workspace}` in `cwd` and
    /// `stdin`, which atelier itself uses.
    pub host_workspace: String,
    pub model: String,
    pub job_id: String,
    /// The project's private paths, absolute on this machine.
    pub private_paths: Vec<PathBuf>,
}

impl Vars {
    fn get(&self, name: &str) -> Option<&str> {
        match name {
            "prompt_file" => Some(&self.prompt_file),
            "workspace" => Some(&self.workspace),
            "model" => Some(&self.model),
            "job_id" => Some(&self.job_id),
            _ => None,
        }
    }
}

/// What to spawn for one run: everything substituted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    /// `sandbox.wrap` followed by `argv`.
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    pub env_remove: Vec<String>,
    pub env_keep: Vec<String>,
    pub stdin: Option<PathBuf>,
}

/// Replace `{name}` placeholders in one string. `{{` and `}}` are literal
/// braces. With `vars` `None`, only checks that every placeholder is known.
pub fn substitute(s: &str, vars: Option<&Vars>) -> std::result::Result<String, String> {
    fill(s, &PLACEHOLDERS, &|name| vars.and_then(|v| v.get(name)))
}

/// A private path as `{path}` (absolute, `/`-separated: `C:/Users/me/x`)
/// and `{posix_path}` (`/c/Users/me/x` on Windows, the same elsewhere),
/// without a trailing separator.
pub fn path_forms(p: &Path) -> (String, String) {
    let native = p.display().to_string();
    let slashed = if cfg!(windows) {
        native.replace('\\', "/")
    } else {
        native
    };
    let slashed = match slashed.trim_end_matches('/') {
        "" => "/".to_owned(),
        s => s.to_owned(),
    };
    let posix = match slashed.as_bytes() {
        [d, b':', rest @ ..] if d.is_ascii_alphabetic() => format!(
            "/{}{}",
            char::from(d.to_ascii_lowercase()),
            String::from_utf8_lossy(rest)
        ),
        _ => slashed.clone(),
    };
    (slashed, posix)
}

/// `private_path_args` for each of `paths`, in order.
fn private_args(
    templates: &[String],
    paths: &[PathBuf],
) -> std::result::Result<Vec<String>, String> {
    let mut out = Vec::new();
    for p in paths {
        let (path, posix) = path_forms(p);
        for t in templates {
            out.push(fill(t, &PATH_PLACEHOLDERS, &|name| match name {
                "path" => Some(path.as_str()),
                "posix_path" => Some(posix.as_str()),
                _ => None,
            })?);
        }
    }
    Ok(out)
}

fn fill<'a>(
    s: &str,
    known: &[&str],
    value: &dyn Fn(&str) -> Option<&'a str>,
) -> std::result::Result<String, String> {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
                out.push('{');
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
                out.push('}');
            }
            '{' => {
                let mut name = String::new();
                loop {
                    match chars.next() {
                        Some('}') => break,
                        Some(c) => name.push(c),
                        None => return Err(format!("unclosed `{{` in `{s}`")),
                    }
                }
                if !known.contains(&name.as_str()) {
                    return Err(format!(
                        "unknown placeholder `{{{name}}}` in `{s}` (known: {})",
                        known.join(", ")
                    ));
                }
                if let Some(v) = value(&name) {
                    out.push_str(v);
                }
            }
            '}' => return Err(format!("lone `}}` in `{s}` (write `}}}}`)")),
            c => out.push(c),
        }
    }
    Ok(out)
}

fn is_name(s: &str) -> bool {
    s.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "-_.".contains(c))
}

fn is_env_pattern(s: &str) -> bool {
    let name = s.strip_suffix('*').unwrap_or(s);
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Whether `p` names a directory on this machine without help: absolute
/// here, or relative (to the repository root). `/home/me` on Windows and
/// `~/ws` anywhere are not.
fn host_usable(p: &str) -> bool {
    let path = Path::new(p);
    let drive = p.as_bytes().get(1) == Some(&b':');
    !p.starts_with('~') && (path.is_absolute() || !path.has_root()) && (cfg!(windows) || !drive)
}

/// `sandbox.workspace_root` and `sandbox.host_root`: no placeholders but
/// `{repo}`; a worker path this machine can't use needs a `host_root`, and
/// a `host_root` must be absolute here.
fn check_roots(s: &SandboxFile) -> std::result::Result<(), String> {
    for (key, v) in [
        ("workspace_root", &s.workspace_root),
        ("host_root", &s.host_root),
    ] {
        if let Some(v) = v {
            if v.trim().is_empty() {
                return Err(format!("sandbox.{key} must not be empty"));
            }
            if v.replace("{repo}", "").contains(['{', '}']) {
                return Err(format!(
                    "sandbox.{key} takes no placeholder but `{{repo}}`: `{v}`"
                ));
            }
        }
    }
    match (&s.workspace_root, &s.host_root) {
        (None, Some(_)) => Err("sandbox.host_root needs sandbox.workspace_root".into()),
        (Some(w), None) if !host_usable(w) => Err(format!(
            "sandbox.workspace_root `{w}` is not a path on this machine ({}); \
             add sandbox.host_root saying how this machine reaches it \
             (e.g. `\\\\wsl$\\<distro>\\…` for a WSL worker)",
            std::env::consts::OS
        )),
        (_, Some(h)) if !Path::new(h).is_absolute() => Err(format!(
            "sandbox.host_root `{h}` must be an absolute path on this machine ({})",
            std::env::consts::OS
        )),
        _ => Ok(()),
    }
}

/// `private_path_args` take `{path}` and `{posix_path}` only, and go with
/// a `{private_paths}` element in `argv` or `sandbox.wrap`.
fn check_private(f: &HarnessFile) -> std::result::Result<(), String> {
    for t in &f.private_path_args {
        fill(t, &PATH_PLACEHOLDERS, &|_| None)?;
    }
    let expands = f
        .argv
        .iter()
        .chain(&f.sandbox.wrap)
        .any(|a| a == PRIVATE_PATHS);
    if expands == f.private_path_args.is_empty() {
        return Err(format!(
            "private_path_args and a `{PRIVATE_PATHS}` element in argv (or sandbox.wrap) \
             go together: one says what to pass per private path, the other where"
        ));
    }
    Ok(())
}

/// Parse and validate one profile; `stem` is its file name without `.toml`.
pub fn parse(stem: &str, text: &str, source: Source) -> Result<Harness> {
    let bad = |message: String| Error::InvalidHarness {
        name: stem.to_owned(),
        message,
    };
    let f: HarnessFile = toml_edit::de::from_str(text).map_err(|e| bad(e.to_string()))?;
    if f.name != stem {
        return Err(bad(format!(
            "`name = \"{}\"` must match the file name `{stem}.toml`",
            f.name
        )));
    }
    if !is_name(&f.name) {
        return Err(bad(
            "name: use lower-case letters, digits, `-`, `_` and `.`".into(),
        ));
    }
    if !is_name(&f.agent) {
        return Err(bad(
            "agent: use lower-case letters, digits, `-`, `_` and `.` (it becomes \
             the `<agent>` part of the `harness` meta key)"
                .into(),
        ));
    }
    if f.version_cmd.first().is_none_or(String::is_empty) {
        return Err(bad("version_cmd must name a program".into()));
    }
    if f.argv.first().is_none_or(String::is_empty) {
        return Err(bad("argv must name a program".into()));
    }
    if f.timeout_s == 0 {
        return Err(bad("timeout_s must be > 0".into()));
    }
    if f.default_model.trim().is_empty() {
        return Err(bad("default_model must not be empty".into()));
    }
    if !usage::PARSERS.contains(&f.usage.as_str()) {
        return Err(bad(format!(
            "usage `{}` is not a parser (known: {})",
            f.usage,
            usage::PARSERS.join(", ")
        )));
    }
    for v in &f.version_cmd {
        if v.contains(['{', '}']) {
            return Err(bad(format!("version_cmd takes no placeholders: `{v}`")));
        }
    }
    let templated = f
        .argv
        .iter()
        .chain(&f.sandbox.wrap)
        .filter(|a| *a != PRIVATE_PATHS)
        .chain(f.stdin.iter())
        .chain(std::iter::once(&f.cwd))
        .chain(f.env.values());
    for s in templated {
        substitute(s, None).map_err(bad)?;
    }
    check_roots(&f.sandbox).map_err(bad)?;
    check_private(&f).map_err(bad)?;
    for k in f.env.keys() {
        if k.is_empty() || k.contains('=') {
            return Err(bad(format!("env: invalid variable name `{k}`")));
        }
    }
    for (key, list) in [("env_remove", &f.env_remove), ("env_keep", &f.env_keep)] {
        if let Some(p) = list.iter().find(|p| !is_env_pattern(p)) {
            return Err(bad(format!(
                "{key}: `{p}` is not a variable name (a trailing `*` matches a prefix)"
            )));
        }
    }
    Ok(Harness {
        name: f.name,
        agent: f.agent,
        version_cmd: f.version_cmd,
        argv: f.argv,
        stdin: f.stdin,
        cwd: f.cwd,
        env: f.env,
        env_remove: f.env_remove,
        env_keep: f.env_keep,
        private_path_args: f.private_path_args,
        timeout_s: f.timeout_s,
        default_model: f.default_model,
        usage: f.usage,
        wrap: f.sandbox.wrap,
        workspace_root: f.sandbox.workspace_root,
        host_root: f.sandbox.host_root,
        source,
    })
}

impl Harness {
    /// Whether the profile passes the project's private paths to the agent
    /// (`private_path_args`).
    pub fn denies_private_paths(&self) -> bool {
        !self.private_path_args.is_empty()
    }

    /// What `{private_paths}` becomes for `paths`.
    pub fn private_args(&self, paths: &[PathBuf]) -> std::result::Result<Vec<String>, String> {
        private_args(&self.private_path_args, paths)
    }

    /// `false` when `sandbox.wrap` is empty.
    pub fn sandboxed(&self) -> bool {
        !self.wrap.is_empty()
    }

    /// Job `job_id`'s workspace as the worker sees it, when the profile
    /// sets `sandbox.workspace_root`.
    pub fn worker_workspace(&self, repo: &str, job_id: &str) -> Option<String> {
        let root = self.workspace_root.as_ref()?.replace("{repo}", repo);
        let sep = if root.contains('\\') && !root.contains('/') {
            '\\'
        } else {
            '/'
        };
        Some(format!(
            "{}{sep}{job_id}",
            root.trim_end_matches(['/', '\\'])
        ))
    }

    /// The directory this machine reaches `sandbox.workspace_root` at
    /// (relative to `root`), when the profile sets one.
    pub fn host_workspace_root(&self, root: &Path, repo: &str) -> Option<PathBuf> {
        let r = self.host_root.as_ref().or(self.workspace_root.as_ref())?;
        Some(root.join(r.replace("{repo}", repo)))
    }

    /// Fail clearly when `sandbox.host_root` isn't usable here (a WSL
    /// distro not installed, a volume not mounted): its part before any
    /// `{repo}` must be an existing directory.
    pub fn check_host_root(&self) -> std::result::Result<(), String> {
        let Some(h) = &self.host_root else {
            return Ok(());
        };
        let fixed: PathBuf = Path::new(h)
            .components()
            .take_while(|c| !c.as_os_str().to_string_lossy().contains("{repo}"))
            .collect();
        if fixed.is_dir() {
            Ok(())
        } else {
            Err(format!(
                "sandbox.host_root: `{}` is not a directory this machine can reach; \
                 start the worker's distro or container, create the directory, \
                 or fix the profile",
                fixed.display()
            ))
        }
    }

    /// The `harness` meta key: `<agent>@<version>/<name>`.
    pub fn key(&self, version: &str) -> String {
        format!("{}@{version}/{}", self.agent, self.name)
    }

    /// Run `version_cmd` in `dir` and extract the version: the first run of
    /// digits and dots containing a dot, in stdout then stderr
    /// (`2.1.285 (Claude Code)` → `2.1.285`).
    pub fn version(&self, runner: &Runner, dir: &Path) -> std::result::Result<String, String> {
        let shown = crate::exec::display(&self.version_cmd);
        let out = runner
            .probe(dir, &self.version_cmd)
            .map_err(|e| format!("`{shown}` could not start: {e}"))?;
        if !out.success() {
            return Err(format!(
                "`{shown}` failed ({}): {}",
                out.code
                    .map_or_else(|| "signal".to_owned(), |c| format!("exit {c}")),
                out.text().trim()
            ));
        }
        crate::tools::extract_version(&out.stdout)
            .or_else(|| crate::tools::extract_version(&out.stderr))
            .ok_or_else(|| format!("`{shown}` printed no version: {}", out.text().trim()))
    }

    /// Everything substituted for one run.
    pub fn invocation(&self, vars: &Vars) -> std::result::Result<Invocation, String> {
        let private = self.private_args(&vars.private_paths)?;
        let all = |v: &[String]| -> std::result::Result<Vec<String>, String> {
            let mut out = Vec::new();
            for s in v {
                if s == PRIVATE_PATHS {
                    out.extend(private.iter().cloned());
                } else {
                    out.push(substitute(s, Some(vars))?);
                }
            }
            Ok(out)
        };
        let mut argv = all(&self.wrap)?;
        argv.extend(all(&self.argv)?);
        let host = Vars {
            workspace: vars.host_workspace.clone(),
            ..vars.clone()
        };
        let env = self
            .env
            .iter()
            .map(|(k, v)| Ok((k.clone(), substitute(v, Some(vars))?)))
            .collect::<std::result::Result<Vec<_>, String>>()?;
        Ok(Invocation {
            argv,
            cwd: PathBuf::from(substitute(&self.cwd, Some(&host))?),
            env,
            env_remove: self.env_remove.clone(),
            env_keep: self.env_keep.clone(),
            stdin: self
                .stdin
                .as_deref()
                .map(|s| substitute(s, Some(&host)).map(PathBuf::from))
                .transpose()?,
        })
    }
}

/// Whether a child loses inherited variable `name`: an `env_remove`
/// pattern matches it and no `env_keep` pattern does.
pub fn env_removed(remove: &[String], keep: &[String], name: &str) -> bool {
    remove.iter().any(|p| env_matches(p, name)) && !keep.iter().any(|p| env_matches(p, name))
}

/// Whether `env_remove` pattern `pattern` matches variable `name`.
pub fn env_matches(pattern: &str, name: &str) -> bool {
    pattern
        .strip_suffix('*')
        .map_or_else(|| name == pattern, |prefix| name.starts_with(prefix))
}

/// Every available profile, by name.
#[derive(Debug, Clone, Default)]
pub struct Harnesses {
    map: BTreeMap<String, Harness>,
}

/// `$XDG_CONFIG_HOME/atelier/harnesses` (see [`crate::profile::config_dir`]).
pub fn user_dir() -> Option<PathBuf> {
    crate::profile::config_dir().map(|c| c.join("harnesses"))
}

impl Harnesses {
    /// Built-ins, then `<root>/.atelier/harnesses/`, then `user`.
    pub fn load(root: Option<&Path>, user: Option<&Path>) -> Result<Harnesses> {
        let mut map = BTreeMap::new();
        if let Some(dir) = BUILTIN.get_dir("harnesses") {
            for f in dir.files() {
                let Some(stem) = toml_stem(f.path()) else {
                    continue;
                };
                let text = String::from_utf8_lossy(f.contents());
                map.insert(stem.clone(), parse(&stem, &text, Source::Builtin)?);
            }
        }
        if let Some(root) = root {
            load_dir(&root.join(PROJECT_DIR), Source::Project, &mut map)?;
        }
        if let Some(user) = user {
            load_dir(user, Source::User, &mut map)?;
        }
        Ok(Harnesses { map })
    }

    pub fn names(&self) -> Vec<String> {
        self.map.keys().cloned().collect()
    }

    /// Every profile, by name.
    pub fn all(&self) -> impl Iterator<Item = &Harness> {
        self.map.values()
    }

    pub fn get(&self, name: &str) -> Result<&Harness> {
        self.map.get(name).ok_or_else(|| Error::UnknownHarness {
            name: name.to_owned(),
            available: self.names(),
        })
    }
}

fn toml_stem(p: &Path) -> Option<String> {
    (p.extension()? == "toml").then(|| p.file_stem().map(|s| s.to_string_lossy().into_owned()))?
}

fn load_dir(
    dir: &Path,
    source: fn(PathBuf) -> Source,
    map: &mut BTreeMap<String, Harness>,
) -> Result<()> {
    if !dir.is_dir() {
        return Ok(());
    }
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .ctx(|| format!("reading {}", dir.display()))?
        .filter_map(std::result::Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_file() && toml_stem(p).is_some())
        .collect();
    files.sort();
    for path in files {
        let Some(stem) = toml_stem(&path) else {
            continue;
        };
        let text = fs::read_to_string(&path).ctx(|| format!("reading {}", path.display()))?;
        map.insert(stem.clone(), parse(&stem, &text, source(path))?);
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const MINIMAL: &str = r#"
name = "fake"
agent = "fake-agent"
version_cmd = ["fake", "--version"]
argv = ["fake", "--model", "{model}", "--job={job_id}"]
stdin = "{prompt_file}"
timeout_s = 60
default_model = "m-1"
usage = "none"
sandbox = { wrap = [] }
"#;

    fn vars() -> Vars {
        Vars {
            prompt_file: "/run/jobs/j 1/prompt \"x\".md".into(),
            workspace: "/w/it's here".into(),
            host_workspace: "/w/it's here".into(),
            model: "big model".into(),
            job_id: "j-1".into(),
            private_paths: Vec::new(),
        }
    }

    #[test]
    fn private_paths_expand_where_the_profile_says() {
        let text = MINIMAL.replace(
            "argv = [\"fake\", \"--model\", \"{model}\", \"--job={job_id}\"]",
            "argv = [\"fake\", \"--deny\", \"{private_paths}\", \"--end\"]\n\
             private_path_args = [\"Read(/{posix_path}/**)\", \"{path}\"]",
        );
        let h = parse("fake", &text, Source::Builtin).unwrap();
        assert!(h.denies_private_paths());
        let none = h.invocation(&vars()).unwrap();
        assert_eq!(none.argv, ["fake", "--deny", "--end"]);
        let mut v = vars();
        let secret = std::env::temp_dir().join("family tree");
        v.private_paths = vec![secret.clone()];
        let (path, posix) = path_forms(&secret);
        let inv = h.invocation(&v).unwrap();
        assert_eq!(
            inv.argv,
            [
                "fake".to_owned(),
                "--deny".to_owned(),
                format!("Read(/{posix}/**)"),
                path,
                "--end".to_owned()
            ]
        );
        // One without the other, or another placeholder, is refused.
        let only_args = format!("{MINIMAL}private_path_args = [\"{{path}}\"]\n");
        assert!(parse("fake", &only_args, Source::Builtin).is_err());
        let only_element = MINIMAL.replace("\"--job={job_id}\"", "\"{private_paths}\"");
        assert!(parse("fake", &only_element, Source::Builtin).is_err());
        let bad = text.replace("{path}\"]", "{model}\"]");
        assert!(parse("fake", &bad, Source::Builtin).is_err());
        // In a single argument, it's an unknown placeholder.
        let inside = MINIMAL.replace("--job={job_id}", "x{private_paths}");
        assert!(parse("fake", &inside, Source::Builtin).is_err());
    }

    #[test]
    fn path_forms_are_slashed_and_posix() {
        if cfg!(windows) {
            assert_eq!(
                path_forms(Path::new(r"C:\Users\me\tree\")),
                ("C:/Users/me/tree".to_owned(), "/c/Users/me/tree".to_owned())
            );
        } else {
            assert_eq!(
                path_forms(Path::new("/home/me/tree/")),
                ("/home/me/tree".to_owned(), "/home/me/tree".to_owned())
            );
        }
    }

    #[test]
    fn builtins_are_valid() {
        let h = Harnesses::load(None, None).unwrap();
        assert!(!h.names().is_empty());
        for name in h.names() {
            let p = h.get(&name).unwrap();
            assert_eq!(p.source, Source::Builtin);
            assert!(p.key("1.2.3").ends_with(&format!("@1.2.3/{name}")));
        }
    }

    #[test]
    fn validation_is_strict() {
        let ok = parse("fake", MINIMAL, Source::Builtin).unwrap();
        assert!(!ok.sandboxed());
        assert_eq!(ok.cwd, "{workspace}");
        assert_eq!(ok.key("2.3.1"), "fake-agent@2.3.1/fake");
        let bad = |from: &str, to: &str| {
            let text = MINIMAL.replace(from, to);
            assert_ne!(text, MINIMAL, "{from}");
            parse("fake", &text, Source::Builtin)
                .err()
                .map_or_else(|| panic!("accepted {to}"), |e| e.to_string())
        };
        assert!(bad("name = \"fake\"", "name = \"other\"").contains("file name"));
        assert!(bad("agent = \"fake-agent\"", "agent = \"a/b\"").contains("agent"));
        assert!(bad("{model}", "{modle}").contains("unknown placeholder"));
        assert!(bad("--job={job_id}", "--job={job_id").contains("unclosed"));
        assert!(bad("timeout_s = 60", "timeout_s = 0").contains("timeout_s"));
        assert!(bad("usage = \"none\"", "usage = \"gpt\"").contains("not a parser"));
        assert!(bad("sandbox = { wrap = [] }", "").contains("sandbox"));
        assert!(bad("usage = \"none\"", "usage = \"none\"\ncolour = 1").contains("colour"));
        assert!(
            bad("[\"fake\", \"--version\"]", "[\"fake\", \"{model}\"]").contains("version_cmd")
        );
        assert!(
            bad("sandbox = {", "env_remove = [\"BAD-NAME\"]\nsandbox = {").contains("env_remove")
        );
    }

    fn with_sandbox(sandbox: &str) -> Result<Harness> {
        parse(
            "fake",
            &MINIMAL.replace("sandbox = { wrap = [] }", sandbox),
            Source::Builtin,
        )
    }

    #[test]
    fn workspace_roots_are_checked_at_load() {
        let err = |s: &str| with_sandbox(s).err().map(|e| e.to_string());
        // Relative (to the repository) and absolute-here roots need no host_root.
        assert!(err("sandbox = { wrap = [], workspace_root = \"../{repo}-ws\" }").is_none());
        let here = std::env::temp_dir().join("ws").display().to_string();
        let here = toml_edit::Value::from(here.as_str()).to_string();
        assert!(
            err(&format!(
                "sandbox = {{ wrap = [], workspace_root = {here} }}"
            ))
            .is_none()
        );
        let msg = err("sandbox = { wrap = [], workspace_root = \"~/ws\" }").unwrap();
        assert!(msg.contains("add sandbox.host_root"), "{msg}");
        assert!(
            err(&format!(
                "sandbox = {{ wrap = [], workspace_root = \"~/ws\", host_root = {here} }}"
            ))
            .is_none()
        );
        let msg =
            err("sandbox = { wrap = [], workspace_root = \"ws\", host_root = \"rel\" }").unwrap();
        assert!(msg.contains("must be an absolute path"), "{msg}");
        let msg = err(&format!("sandbox = {{ wrap = [], host_root = {here} }}")).unwrap();
        assert!(msg.contains("needs sandbox.workspace_root"), "{msg}");
        let msg = err("sandbox = { wrap = [], workspace_root = \"ws/{job_id}\" }").unwrap();
        assert!(msg.contains("no placeholder but"), "{msg}");
        // The other OS's paths: a Linux worker path on Windows, a drive on unix.
        let other = if cfg!(windows) {
            "/home/me/ws"
        } else {
            "C:/ws"
        };
        let msg = err(&format!(
            "sandbox = {{ wrap = [], workspace_root = \"{other}\" }}"
        ))
        .unwrap();
        assert!(msg.contains("not a path on this machine"), "{msg}");
    }

    #[test]
    fn the_worker_and_this_machine_see_their_own_workspace_paths() {
        let abs = if cfg!(windows) { "C:/abs" } else { "/abs" };
        let h = with_sandbox(&format!(
            "cwd = \"{{workspace}}\"\n\
             sandbox = {{ wrap = [\"wsl\", \"--cd\", \"{{workspace}}\", \"--\"], \
             workspace_root = \"~/ws/{{repo}}/\", host_root = \"{abs}\" }}"
        ));
        let h = h.unwrap();
        assert_eq!(h.worker_workspace("shop", "j-1").unwrap(), "~/ws/shop/j-1");
        let host = h.host_workspace_root(Path::new("/r"), "shop").unwrap();
        assert!(
            host.is_absolute() && host.ends_with("abs"),
            "{}",
            host.display()
        );
        let v = Vars {
            workspace: h.worker_workspace("shop", "j-1").unwrap(),
            host_workspace: "H:/ws/j-1".into(),
            ..vars()
        };
        let inv = h.invocation(&v).unwrap();
        assert_eq!(inv.argv[..4], ["wsl", "--cd", "~/ws/shop/j-1", "--"]);
        assert_eq!(inv.cwd, PathBuf::from("H:/ws/j-1"));
        assert!(h.check_host_root().is_err(), "{abs} does not exist");
        assert!(
            parse("fake", MINIMAL, Source::Builtin)
                .unwrap()
                .worker_workspace("shop", "j-1")
                .is_none()
        );
    }

    #[test]
    fn example_profiles_are_valid_where_they_apply_and_not_loaded() {
        let dir = BUILTIN.get_dir("harnesses/examples").unwrap();
        let mut stems = Vec::new();
        for f in dir.files() {
            let Some(stem) = toml_stem(f.path()) else {
                continue;
            };
            let parsed = parse(
                &stem,
                &String::from_utf8_lossy(f.contents()),
                Source::Builtin,
            );
            if stem == "claude-code-wsl" && !cfg!(windows) {
                let msg = parsed.err().unwrap().to_string();
                assert!(msg.contains("host_root"), "{msg}");
            } else {
                assert!(parsed.unwrap().sandboxed(), "{stem}");
            }
            stems.push(stem);
        }
        stems.sort();
        assert_eq!(
            stems,
            [
                "claude-code-bwrap",
                "claude-code-podman",
                "claude-code-podman-macos",
                "claude-code-wsl"
            ]
        );
        let loaded = Harnesses::load(None, None).unwrap();
        assert!(stems.iter().all(|s| loaded.get(s).is_err()));
    }

    #[test]
    fn substitution_is_per_element_and_literal() {
        let h = parse(
            "fake",
            &MINIMAL.replace(
                "sandbox = { wrap = [] }",
                "env = { JOB = \"{job_id}\", LIT = \"{{x}}\" }\n\
                 env_remove = [\"CLAUDE*\", \"HOME\"]\n\
                 sandbox = { wrap = [\"bwrap\", \"--bind\", \"{workspace}\", \"{workspace}\", \"--\"] }",
            ),
            Source::Builtin,
        )
        .unwrap();
        let inv = h.invocation(&vars()).unwrap();
        assert_eq!(
            inv.argv,
            [
                "bwrap",
                "--bind",
                "/w/it's here",
                "/w/it's here",
                "--",
                "fake",
                "--model",
                "big model",
                "--job=j-1"
            ]
        );
        assert_eq!(inv.cwd, PathBuf::from("/w/it's here"));
        assert_eq!(
            inv.stdin,
            Some(PathBuf::from("/run/jobs/j 1/prompt \"x\".md"))
        );
        assert_eq!(
            inv.env,
            [
                ("JOB".to_owned(), "j-1".to_owned()),
                ("LIT".to_owned(), "{x}".to_owned())
            ]
        );
        assert!(env_matches("CLAUDE*", "CLAUDE_CODE_SESSION_ID"));
        assert!(env_matches("CLAUDE*", "CLAUDE"));
        assert!(!env_matches("HOME", "HOMEPATH"));
        let (remove, keep) = (
            vec!["CLAUDE*".to_owned()],
            vec!["CLAUDE_CONFIG_DIR".to_owned()],
        );
        assert!(env_removed(&remove, &keep, "CLAUDECODE"));
        assert!(!env_removed(&remove, &keep, "CLAUDE_CONFIG_DIR"));
        assert!(!env_removed(&remove, &keep, "PATH"));
        assert_eq!(substitute("a}}b{{c", None).unwrap(), "a}b{c");
        assert!(substitute("a}b", None).is_err());
    }

    /// Started from inside an agent session, the worker must not inherit
    /// the session's variables; the user's own settings stay.
    #[test]
    fn built_in_profiles_drop_a_parent_sessions_variables() {
        for h in Harnesses::load(None, None).unwrap().all() {
            let gone = |n: &str| env_removed(&h.env_remove, &h.env_keep, n);
            for n in ["CLAUDECODE", "CLAUDE_CODE_SESSION_ID", "ANTHROPIC_BASE_URL"] {
                assert!(gone(n), "{}: {n} is inherited", h.name);
            }
            for n in ["CLAUDE_CONFIG_DIR", "PATH", "HOME"] {
                assert!(!gone(n), "{}: {n} is removed", h.name);
            }
        }
    }

    #[test]
    fn later_sources_override_earlier_ones() {
        let base = std::env::temp_dir().join(format!("atelier-harness-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let project = base.join("repo");
        let user = base.join("user");
        fs::create_dir_all(project.join(PROJECT_DIR)).unwrap();
        fs::create_dir_all(&user).unwrap();
        let builtin = Harnesses::load(None, None).unwrap().names()[0].clone();
        let profile = |model: &str| {
            MINIMAL
                .replace("name = \"fake\"", &format!("name = \"{builtin}\""))
                .replace("m-1", model)
        };
        fs::write(
            project.join(PROJECT_DIR).join(format!("{builtin}.toml")),
            profile("project"),
        )
        .unwrap();
        fs::write(project.join(PROJECT_DIR).join("fake.toml"), MINIMAL).unwrap();
        fs::write(project.join(PROJECT_DIR).join("notes.txt"), "ignored").unwrap();
        let h = Harnesses::load(Some(&project), Some(&user)).unwrap();
        assert_eq!(h.get(&builtin).unwrap().default_model, "project");
        assert_eq!(h.get(&builtin).unwrap().source.label(), "project");
        fs::write(user.join(format!("{builtin}.toml")), profile("user")).unwrap();
        let h = Harnesses::load(Some(&project), Some(&user)).unwrap();
        assert_eq!(h.get(&builtin).unwrap().default_model, "user");
        assert_eq!(h.get("fake").unwrap().source.label(), "project");
        assert_eq!(
            h.get("nope").err().map(|e| e.kind()),
            Some("unknown-harness")
        );
        fs::write(user.join("broken.toml"), "name = 1").unwrap();
        assert_eq!(
            Harnesses::load(Some(&project), Some(&user))
                .err()
                .map(|e| e.kind()),
            Some("invalid-harness")
        );
        fs::remove_dir_all(&base).unwrap();
    }
}
