//! `atelier doctor`: machine, repository and profile checks. Read-only.

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::exec::{self, Runner};
use crate::profile::{Profile, Profiles, Source, mise_pins};
use crate::project::ProjectToml;
use crate::tools::{self, Found, Tool};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Ok,
    Warn,
    Error,
}

/// One line of the report.
#[derive(Debug, Clone, Serialize)]
pub struct Check {
    /// `machine`, `repo` or `profile`.
    pub area: &'static str,
    pub name: String,
    pub level: Level,
    pub detail: String,
    /// What to run or do about it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
}

impl Check {
    pub(crate) fn new(
        area: &'static str,
        name: impl Into<String>,
        level: Level,
        detail: impl Into<String>,
    ) -> Check {
        Check {
            area,
            name: name.into(),
            level,
            detail: detail.into(),
            fix: None,
        }
    }

    pub(crate) fn fix(mut self, fix: impl Into<String>) -> Check {
        self.fix = Some(fix.into());
        self
    }
}

/// The nearest directory at or above `start` holding `.jj` or `.git`. Like
/// git, the search doesn't go up into a directory listed in
/// `GIT_CEILING_DIRECTORIES`.
pub fn find_root(start: &Path) -> Option<PathBuf> {
    let ceilings: Vec<PathBuf> = std::env::var_os("GIT_CEILING_DIRECTORIES").map_or_default(|v| {
        std::env::split_paths(&v)
            .filter(|p| !p.as_os_str().is_empty())
            .collect()
    });
    find_root_below(start, &ceilings)
}

fn find_root_below(start: &Path, ceilings: &[PathBuf]) -> Option<PathBuf> {
    let same = |a: &Path, b: &Path| match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    };
    for (i, d) in start.ancestors().enumerate() {
        if i > 0 && ceilings.iter().any(|c| same(c, d)) {
            return None;
        }
        if d.join(".jj").is_dir() || d.join(".git").exists() {
            return Some(d.to_path_buf());
        }
    }
    None
}

/// Is each tool installed, and is its version in the tested range?
pub fn machine(tools: &[Tool], runner: &Runner, dir: &Path) -> Vec<Check> {
    tools
        .iter()
        .map(|t| {
            let missing_level = if t.required {
                Level::Error
            } else {
                Level::Warn
            };
            match tools::probe(runner, dir, t) {
                Found::Version(v) if t.in_range(&v) => Check::new("machine", &t.name, Level::Ok, v),
                Found::Version(v) => Check::new(
                    "machine",
                    &t.name,
                    Level::Warn,
                    format!("{v} is outside the tested range ({})", t.tested_range()),
                )
                .fix(format!("if something fails, {}", t.install)),
                Found::Unreadable(line) => Check::new(
                    "machine",
                    &t.name,
                    missing_level,
                    format!("`{}` ran but printed no version: {line}", t.program()),
                )
                .fix(t.install.clone()),
                Found::Missing => Check::new(
                    "machine",
                    &t.name,
                    missing_level,
                    format!("`{}` not found", t.program()),
                )
                .fix(t.install.clone()),
            }
        })
        .collect()
}

/// "This machine" (area `system`, ADR 0038): the OS, what atelier can do
/// with processes here, sandboxing per harness profile, long paths, and
/// where each tool resolves. Unavailable capabilities are warnings with
/// the reason.
pub fn system(
    tools: &[Tool],
    runner: &Runner,
    dir: &Path,
    root: Option<&Path>,
    harnesses: Option<&crate::harness::Harnesses>,
) -> Vec<Check> {
    let mut out = vec![Check::new(
        "system",
        "os",
        Level::Ok,
        format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
    )];
    for (name, cap) in crate::proc::capabilities() {
        out.push(match cap {
            Ok(how) => Check::new("system", name, Level::Ok, how),
            Err(why) => Check::new("system", name, Level::Warn, format!("unavailable: {why}"))
                .fix("see docs/runtime-spec.md, \"Platforms\""),
        });
    }
    match harnesses {
        Some(h) => {
            for p in h.all() {
                out.push(sandbox_check(p));
            }
        }
        None => out.push(
            Check::new(
                "system",
                "sandbox",
                Level::Warn,
                "harness profiles unreadable",
            )
            .fix("atelier run --harness <name> reports the profile error"),
        ),
    }
    out.extend(long_paths(runner, dir, root));
    for t in tools {
        let name = format!("which {}", t.name);
        out.push(match exec::resolve(t.program()) {
            Ok(p)
                if exec::on_path(&p)
                    || !exec::tool_dirs().iter().any(|d| p.parent() == Some(d)) =>
            {
                Check::new("system", name, Level::Ok, p.display().to_string())
            }
            Ok(p) => Check::new(
                "system",
                name,
                Level::Ok,
                format!(
                    "{} (not on this shell's PATH; atelier finds it in its tool directories)",
                    p.display()
                ),
            )
            .fix("open a new terminal to get the PATH `atelier setup` or the installer set"),
            Err(e) => {
                let level = if t.required {
                    Level::Error
                } else {
                    Level::Warn
                };
                Check::new("system", name, level, e.to_string()).fix(t.install.clone())
            }
        });
    }
    out
}

pub(crate) fn sandbox_check(h: &crate::harness::Harness) -> Check {
    let name = format!("sandbox {}", h.name);
    let Some(first) = h.wrap.first() else {
        return Check::new(
            "system",
            name,
            Level::Warn,
            "unavailable: empty sandbox.wrap, the agent runs unsandboxed",
        )
        .fix("use or copy a sandboxed profile (templates/harnesses/examples/)");
    };
    if let Err(why) = h.check_host_root() {
        return Check::new("system", name, Level::Warn, format!("unavailable: {why}"));
    }
    match exec::resolve(first) {
        Ok(p) => Check::new(
            "system",
            name,
            Level::Ok,
            match &h.workspace_root {
                Some(r) => format!("wrapped by {}, workspaces in {r}", p.display()),
                None => format!("wrapped by {}", p.display()),
            },
        ),
        Err(e) => Check::new("system", name, Level::Warn, format!("unavailable: {e}")).fix(
            format!("install `{first}`, or don't use harness `{}` here", h.name),
        ),
    }
}

/// Paths over 260 characters: no limit on unix; on Windows both git's
/// `core.longpaths` and the OS setting matter.
fn long_paths(runner: &Runner, dir: &Path, root: Option<&Path>) -> Vec<Check> {
    if !cfg!(windows) {
        return vec![Check::new(
            "system",
            "long paths",
            Level::Ok,
            "no path length limit",
        )];
    }
    let mut out = Vec::new();
    let git = runner
        .probe(
            dir,
            &exec::argv(&["git", "config", "--get", "core.longpaths"]),
        )
        .ok()
        .filter(exec::Outcome::success)
        .is_some_and(|o| o.stdout.trim() == "true");
    out.push(if git {
        Check::new(
            "system",
            "long paths (git)",
            Level::Ok,
            "core.longpaths=true",
        )
    } else {
        Check::new(
            "system",
            "long paths (git)",
            Level::Warn,
            "core.longpaths is not set: git fails on paths over 260 characters",
        )
        .fix(if root.is_some() {
            "git config core.longpaths true (atelier init does it)"
        } else {
            "git config --global core.longpaths true"
        })
    });
    let os = runner
        .probe(
            dir,
            &exec::argv(&[
                "reg",
                "query",
                r"HKLM\SYSTEM\CurrentControlSet\Control\FileSystem",
                "/v",
                "LongPathsEnabled",
            ]),
        )
        .ok()
        .filter(exec::Outcome::success)
        .is_some_and(|o| o.stdout.contains("0x1"));
    out.push(if os {
        Check::new("system", "long paths (os)", Level::Ok, "LongPathsEnabled=1")
    } else {
        Check::new(
            "system",
            "long paths (os)",
            Level::Warn,
            "Windows long paths are off: some tools fail on paths over 260 characters",
        )
        .fix("as administrator: New-ItemProperty HKLM:\\SYSTEM\\CurrentControlSet\\Control\\FileSystem -Name LongPathsEnabled -Value 1 -PropertyType DWORD -Force")
    });
    out
}

/// The first line of an error message; `issues` errors carry their own fix
/// on later lines, which atelier shows separately.
pub fn first_line(e: &impl std::fmt::Display) -> String {
    let s = e.to_string();
    s.lines()
        .next()
        .unwrap_or_default()
        .trim_end_matches(['.', ' '])
        .to_owned()
}

/// The fix for an `issues` library error.
pub fn issues_fix(e: &issues::Error) -> String {
    match e.kind() {
        "no-identity" => {
            "git-bug user new --non-interactive -n \"Your Name\" -e \"you@example.com\"".to_owned()
        }
        "not-installed" | "untested-version" => {
            "install git-bug 0.12.0 (see `atelier doctor`)".to_owned()
        }
        "sha256-repo" => {
            "none: git-bug can't use SHA-256 repositories, so issues are unavailable here"
                .to_owned()
        }
        _ => "see the message".to_owned(),
    }
}

/// The issues library pointed at the git-bug atelier would run.
pub fn issues_api(root: &Path) -> issues::api::Issues {
    issues::api::Issues::from_git_bug(issues::gitbug::GitBug::with_program(
        root,
        Some(exec::program_path("git-bug")),
    ))
}

/// Ledger state of the repository at `root`.
pub fn ledger_setup(root: &Path) -> Result<ledger::query::Setup, String> {
    let store = ledger::store::Store::discover_from(root).map_err(|e| e.to_string())?;
    ledger::query::setup(&store).map_err(|e| e.to_string())
}

/// mise's view of the project: is its config trusted, and are its pinned
/// tools installed (`system` pins count as installed)?
pub fn mise_state(
    runner: &Runner,
    root: &Path,
    mise_toml: &str,
) -> (Option<bool>, Result<Vec<String>, String>) {
    let trusted = runner
        .probe(root, &exec::argv(&["mise", "trust", "--show"]))
        .ok()
        .and_then(|o| {
            let t = o.text();
            if t.contains(": untrusted") {
                Some(false)
            } else if t.contains(": trusted") {
                Some(true)
            } else {
                None
            }
        });
    let pins = mise_pins(mise_toml).unwrap_or_default();
    let missing = runner
        .probe(root, &exec::argv(&["mise", "ls", "--current", "--json"]))
        .map_err(|e| e.to_string())
        .and_then(|o| {
            serde_json::from_str::<serde_json::Value>(&o.stdout)
                .map_err(|e| format!("unexpected `mise ls --json` output: {e}"))
        })
        .map(|v| {
            pins.iter()
                .filter(|(tool, version)| {
                    *version != "system"
                        && !v
                            .get(tool.as_str())
                            .and_then(|entries| entries.as_array())
                            .is_some_and(|entries| {
                                entries.iter().any(|e| {
                                    e.get("installed").and_then(serde_json::Value::as_bool)
                                        == Some(true)
                                })
                            })
                })
                .map(|(t, v)| format!("{t}@{v}"))
                .collect()
        });
    (trusted, missing)
}

/// Repository checks for the project at `root`.
#[allow(clippy::too_many_lines)] // one block per check, in output order
pub fn repo(root: &Path, profiles: &Profiles, runner: &Runner) -> Vec<Check> {
    let mut out = Vec::new();
    let (jj, git) = (root.join(".jj").is_dir(), root.join(".git").exists());
    out.push(match (jj, git) {
        (true, true) => Check::new("repo", "jj colocated", Level::Ok, "colocated with git"),
        (false, _) => Check::new(
            "repo",
            "jj colocated",
            Level::Error,
            "no .jj: this is a plain git repository",
        )
        .fix("jj git init --colocate"),
        (true, false) => Check::new(
            "repo",
            "jj colocated",
            Level::Error,
            "jj repository not colocated with git",
        )
        .fix("jj git colocation enable"),
    });

    out.push(match ledger_setup(root) {
        Ok(ledger::query::Setup::Ready { machine }) => Check::new(
            "repo",
            "ledger",
            Level::Ok,
            format!("initialised as machine `{machine}`"),
        ),
        Ok(ledger::query::Setup::NotInitialized) => {
            Check::new("repo", "ledger", Level::Error, "not initialised")
                .fix("ledger init --machine <machine-id>")
        }
        Err(e) => Check::new("repo", "ledger", Level::Error, e),
    });

    out.push(match issues_api(root).check() {
        Ok(r) => Check::new(
            "repo",
            "git-bug identity",
            Level::Ok,
            format!("{} ({})", r.identity.name, r.identity.short),
        ),
        Err(e) => {
            Check::new("repo", "git-bug identity", Level::Error, first_line(&e)).fix(issues_fix(&e))
        }
    });

    match std::fs::read_to_string(root.join("mise.toml")) {
        Err(_) => out.push(
            Check::new(
                "repo",
                "mise.toml",
                Level::Error,
                "no mise.toml: tool versions aren't pinned",
            )
            .fix("atelier init"),
        ),
        Ok(text) => {
            let (trusted, missing) = mise_state(runner, root, &text);
            out.push(match trusted {
                Some(true) => Check::new("repo", "mise trust", Level::Ok, "trusted"),
                Some(false) => Check::new(
                    "repo",
                    "mise trust",
                    Level::Error,
                    "mise.toml is not trusted",
                )
                .fix("mise trust"),
                None => Check::new(
                    "repo",
                    "mise trust",
                    Level::Warn,
                    "could not read `mise trust --show`",
                ),
            });
            out.push(match missing {
                Ok(m) if m.is_empty() => Check::new(
                    "repo",
                    "mise tools",
                    Level::Ok,
                    "all pinned tools installed",
                ),
                Ok(m) => Check::new(
                    "repo",
                    "mise tools",
                    Level::Error,
                    format!("not installed: {}", m.join(", ")),
                )
                .fix("mise install"),
                Err(e) => Check::new("repo", "mise tools", Level::Warn, e),
            });
        }
    }

    match ProjectToml::read(root) {
        Ok(None) => out.push(
            Check::new(
                "repo",
                "project.toml",
                Level::Warn,
                "not set up with atelier (.atelier/project.toml missing)",
            )
            .fix("atelier init"),
        ),
        Err(e) => out.push(Check::new(
            "repo",
            "project.toml",
            Level::Error,
            e.to_string(),
        )),
        Ok(Some(p)) => out.push(match profiles.get(&p.stack) {
            Err(_) => Check::new(
                "repo",
                "project.toml",
                Level::Error,
                format!("stack profile `{}` no longer exists", p.stack),
            )
            .fix(format!(
                "restore the `{}` profile, built in or under $XDG_CONFIG_HOME/atelier/stacks/",
                p.stack
            )),
            Ok(prof) if prof.source.label() != p.profile.source => Check::new(
                "repo",
                "project.toml",
                Level::Warn,
                format!(
                    "set up with the {} `{}` profile; the {} one is used now",
                    p.profile.source,
                    p.stack,
                    prof.source.label()
                ),
            ),
            Ok(prof) if prof.hash != p.profile.hash => Check::new(
                "repo",
                "project.toml",
                Level::Warn,
                format!(
                    "the `{}` profile changed since this project was set up",
                    p.stack
                ),
            ),
            Ok(_) => Check::new(
                "repo",
                "project.toml",
                Level::Ok,
                format!("stack `{}`, atelier {}", p.stack, p.atelier_version),
            ),
        }),
    }
    out
}

/// [`private_paths`] for the project at `root`, with its default harness.
pub fn project_private_paths(
    root: &Path,
    harnesses: Option<&crate::harness::Harnesses>,
) -> Vec<Check> {
    let Ok(Some(p)) = ProjectToml::read(root) else {
        return Vec::new();
    };
    let default = p
        .jobs
        .as_ref()
        .and_then(|j| j.harness.clone())
        .or_else(|| crate::config::read().ok().and_then(|c| c.jobs.harness));
    private_paths(&p, default.as_deref(), harnesses)
}

/// The project's `private_paths` (area `repo`): each one absolute here,
/// and the default harness (`[jobs] harness`, else the user config's)
/// passing every one to its agent as deny rules. No private paths, no
/// check.
pub fn private_paths(
    project: &ProjectToml,
    default_harness: Option<&str>,
    harnesses: Option<&crate::harness::Harnesses>,
) -> Vec<Check> {
    if project.private_paths.is_empty() {
        return Vec::new();
    }
    let name = "private paths";
    let (paths, skipped) = project.private_paths();
    let mut out: Vec<Check> = skipped
        .into_iter()
        .map(|w| Check::new("repo", name, Level::Warn, w))
        .collect();
    for p in paths.iter().filter(|p| !p.exists()) {
        out.push(
            Check::new(
                "repo",
                name,
                Level::Warn,
                format!("{} doesn't exist here", p.display()),
            )
            .fix("check the path in .atelier/project.toml"),
        );
    }
    let Some(h) = default_harness.and_then(|n| harnesses?.get(n).ok()) else {
        out.push(
            Check::new(
                "repo",
                name,
                Level::Warn,
                "no default harness to check: the one `atelier run --harness` names must deny them",
            )
            .fix("atelier setup --harness <name>, or [jobs] harness in .atelier/project.toml"),
        );
        return out;
    };
    if !h.denies_private_paths() {
        out.push(
            Check::new(
                "repo",
                name,
                Level::Error,
                format!(
                    "harness `{}` has no private_path_args: `atelier run` refuses it here",
                    h.name
                ),
            )
            .fix("use a harness profile that denies private paths (docs/harness-spec.md)"),
        );
        return out;
    }
    let args = h.private_args(&paths).unwrap_or_default();
    let missing: Vec<String> = paths
        .iter()
        .map(|p| crate::harness::path_forms(p))
        .filter(|(path, posix)| !args.iter().any(|a| a.contains(path) || a.contains(posix)))
        .map(|(path, _)| path)
        .collect();
    out.push(if missing.is_empty() {
        Check::new(
            "repo",
            name,
            Level::Ok,
            format!(
                "{} denied to harness `{}`'s agent ({} rules)",
                paths.len(),
                h.name,
                args.len()
            ),
        )
    } else {
        Check::new(
            "repo",
            name,
            Level::Error,
            format!(
                "harness `{}`'s private_path_args don't name {}",
                h.name,
                missing.join(", ")
            ),
        )
        .fix("put {path} or {posix_path} in each of its private_path_args")
    });
    out
}

/// Split an init argv into the subcommand path and the flags it uses:
/// `uv init --vcs none` → (`[init]`, `[--vcs]`).
pub fn init_flags(init: &[String]) -> (Vec<String>, Vec<String>) {
    let rest = init.get(1..).unwrap_or_default();
    let sub = rest
        .iter()
        .take_while(|a| !a.starts_with('-'))
        .cloned()
        .collect();
    let flags = rest
        .iter()
        .filter(|a| a.starts_with('-') && a.as_str() != "--")
        .map(|a| a.split('=').next().unwrap_or(a).to_owned())
        .collect();
    (sub, flags)
}

/// Does `help` mention `flag` as a whole token?
pub fn flag_present(help: &str, flag: &str) -> bool {
    let word = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '-');
    help.match_indices(flag).any(|(i, _)| {
        !word(help[..i].chars().next_back()) && !word(help[i + flag.len()..].chars().next())
    })
}

/// Does the stack's init command still accept its flags? Runs
/// `<tool> <subcommand> --help` through `mise exec` without installing.
pub fn profile_flags(profile: &Profile, runner: &Runner, dir: &Path) -> Check {
    let name = format!("{} init flags", profile.meta.name);
    let init = &profile.meta.init;
    let Some(tool) = init.first() else {
        return Check::new("profile", name, Level::Ok, "no init command");
    };
    let (sub, flags) = init_flags(init);
    let mut help = exec::argv(&["mise", "exec", "--"]);
    help.push(tool.clone());
    help.extend(sub.iter().cloned());
    help.push("--help".into());
    let shown = exec::display(&help[3..]);
    let where_ = match &profile.source {
        Source::Builtin => format!("templates/stacks/{}/profile.toml", profile.meta.name),
        Source::User(p) => p.join("profile.toml").display().to_string(),
    };
    match runner.probe_env(dir, &help, &[("MISE_EXEC_AUTO_INSTALL", "false")]) {
        Err(e) => Check::new(
            "profile",
            name,
            Level::Error,
            format!("could not run `{shown}`: {e}"),
        )
        .fix(format!("install `{tool}` or pin it in mise.toml")),
        Ok(out) if !out.success() && out.stdout.trim().is_empty() => Check::new(
            "profile",
            name,
            Level::Error,
            format!(
                "`{shown}` failed: {}",
                out.stderr.lines().next().unwrap_or("no output")
            ),
        )
        .fix(format!("install `{tool}` or pin it in mise.toml")),
        Ok(out) => {
            let text = out.text();
            let missing: Vec<&String> = flags.iter().filter(|f| !flag_present(&text, f)).collect();
            if missing.is_empty() {
                Check::new(
                    "profile",
                    name,
                    Level::Ok,
                    format!("`{}` accepts {}", exec::display(init), flags.join(" ")),
                )
            } else {
                Check::new(
                    "profile",
                    name,
                    Level::Error,
                    format!(
                        "`{shown}` doesn't list {}: the flag was renamed or removed",
                        missing
                            .iter()
                            .map(|f| f.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                )
                .fix(format!("update `init` in {where_}"))
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn private_paths_are_checked_against_the_default_harness() {
        use crate::harness::Harnesses;
        let base = std::env::temp_dir().join(format!("atelier-doctor-pp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let hdir = base.join(crate::harness::PROJECT_DIR);
        std::fs::create_dir_all(&hdir).unwrap();
        std::fs::write(
            hdir.join("plain.toml"),
            "name = \"plain\"\nagent = \"a\"\nversion_cmd = [\"a\"]\nargv = [\"a\"]\n\
             timeout_s = 1\ndefault_model = \"m\"\nusage = \"none\"\nsandbox = { wrap = [] }\n",
        )
        .unwrap();
        let all = Harnesses::load(Some(&base), None).unwrap();
        let text = format!(
            "version = 1\nstack = \"none\"\natelier_version = \"0\"\ninitialized = \"x\"\n\
             private_paths = [{}]\n[profile]\nsource = \"builtin\"\nhash = \"h\"\n",
            toml_edit::Value::from(base.display().to_string().as_str())
        );
        let project = ProjectToml::parse(&text).unwrap();
        let level = |h: Option<&str>| {
            private_paths(&project, h, Some(&all))
                .iter()
                .map(|c| c.level)
                .collect::<Vec<_>>()
        };
        // Every built-in profile denies them.
        let builtin = all
            .all()
            .find(|h| h.source == crate::harness::Source::Builtin)
            .unwrap()
            .name
            .clone();
        assert_eq!(level(Some(&builtin)), [Level::Ok]);
        assert_eq!(level(Some("plain")), [Level::Error]);
        assert_eq!(level(None), [Level::Warn]);
        let none = ProjectToml::parse(&text.replace("private_paths", "# private_paths")).unwrap();
        assert!(private_paths(&none, Some("plain"), Some(&all)).is_empty());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn splits_init_commands() {
        let v = |s: &[&str]| exec::argv(s);
        assert_eq!(
            init_flags(&v(&["uv", "init", "--vcs", "none"])),
            (v(&["init"]), v(&["--vcs"]))
        );
        assert_eq!(
            init_flags(&v(&["npm", "init", "-y"])),
            (v(&["init"]), v(&["-y"]))
        );
        assert_eq!(
            init_flags(&v(&["cargo", "init", "--vcs=none", "--lib"])),
            (v(&["init"]), v(&["--vcs", "--lib"]))
        );
    }

    #[test]
    fn finds_flags_as_whole_tokens() {
        let cargo = "      --vcs <VCS>                Initialize a new repository\n";
        assert!(flag_present(cargo, "--vcs"));
        assert!(!flag_present(cargo, "--vc"));
        assert!(!flag_present("  --vcs-renamed <X>", "--vcs"));
        assert!(flag_present("[-y|--yes] [-f|--force]", "-y"));
        assert!(flag_present("[-y|--yes] [-f|--force]", "--yes"));
        assert!(!flag_present("[-yes]", "-y"));
    }
    #[test]
    fn root_discovery_stops_at_a_ceiling() {
        let base = std::env::temp_dir().join(format!("atelier-find-root-{}", std::process::id()));
        let inner = base.join("ceiling/work/sub");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::create_dir_all(base.join(".jj")).unwrap();
        assert_eq!(find_root_below(&inner, &[]), Some(base.clone()));
        assert_eq!(find_root_below(&inner, &[base.join("ceiling")]), None);
        // The start directory itself is searched even when it's a ceiling.
        std::fs::create_dir_all(inner.join(".jj")).unwrap();
        assert_eq!(
            find_root_below(&inner, std::slice::from_ref(&inner)),
            Some(inner.clone())
        );
        std::fs::remove_dir_all(&base).unwrap();
    }
}
