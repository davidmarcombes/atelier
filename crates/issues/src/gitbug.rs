//! The only place that runs git-bug. Every call goes through `GitBug::run`,
//! which maps git-bug's stderr messages (it always exits 1) to typed errors.
//!
//! Rules from the spike (`docs/issues-spike.md`):
//! - only ever pass a **full** id that is known to exist: an unknown id makes
//!   git-bug fall back to the `select`ed bug and act on it;
//! - label changes are not idempotent, so callers pass only real changes;
//! - `labels` is `null` when empty; `comments` is a count in the listing and
//!   an array in `show`.

use std::ffi::{OsStr, OsString};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Deserialize;

use crate::{Error, Result};

/// git-bug versions the wrapper was tested against (see the spike).
pub const TESTED_VERSIONS: &[&str] = &["0.12.0"];

/// Env var naming the git-bug program (default `git-bug` on `PATH`).
pub const PROGRAM_ENV: &str = "ISSUES_GIT_BUG";
/// Env var that lets `init` accept an untested git-bug version.
pub const ALLOW_UNTESTED_ENV: &str = "ISSUES_ALLOW_UNTESTED_GIT_BUG";

/// Open/closed, as git-bug reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Open,
    Closed,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Open => "open",
            Status::Closed => "closed",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct RawTime {
    pub timestamp: i64,
    #[serde(default)]
    pub time: String,
    /// Present in the listing only.
    #[serde(default)]
    pub lamport: u64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RawPerson {
    pub id: String,
    pub human_id: String,
    pub name: String,
}

/// One element of `git-bug bug --format json`. Unknown fields are ignored.
#[derive(Debug, Clone, Deserialize)]
pub struct RawIssue {
    pub id: String,
    pub human_id: String,
    pub create_time: RawTime,
    pub status: Status,
    #[serde(default)]
    labels: Option<Vec<String>>,
    pub title: String,
    pub author: RawPerson,
}

impl RawIssue {
    pub fn labels(&self) -> &[String] {
        self.labels.as_deref().unwrap_or_default()
    }

    /// Build one by hand (tests, fixtures).
    pub fn new(id: &str, title: &str, status: Status, created: i64, labels: &[&str]) -> RawIssue {
        RawIssue {
            id: id.to_owned(),
            human_id: id.chars().take(7).collect(),
            create_time: RawTime {
                timestamp: created,
                time: String::new(),
                lamport: 0,
            },
            status,
            labels: Some(labels.iter().map(|l| (*l).to_owned()).collect()),
            title: title.to_owned(),
            author: RawPerson {
                id: String::new(),
                human_id: String::new(),
                name: "test".to_owned(),
            },
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct RawComment {
    pub author: RawPerson,
    pub message: String,
}

/// `git-bug bug show <id> --format json`: the listing fields plus comments.
/// The first comment is the issue body.
#[derive(Debug, Clone, Deserialize)]
pub struct RawShow {
    #[serde(flatten)]
    pub issue: RawIssue,
    #[serde(default)]
    pub comments: Vec<RawComment>,
}

/// One element of `git-bug user --format json`.
#[derive(Debug, Clone, Deserialize)]
pub struct RawIdentity {
    pub id: String,
    pub human_id: String,
    pub name: String,
}

pub fn parse_list(json: &str) -> Result<Vec<RawIssue>> {
    serde_json::from_str(json).map_err(|e| bad_output("bug --format json", &e))
}

pub fn parse_show(json: &str) -> Result<RawShow> {
    serde_json::from_str(json).map_err(|e| bad_output("bug show --format json", &e))
}

pub fn parse_identities(json: &str) -> Result<Vec<RawIdentity>> {
    serde_json::from_str(json).map_err(|e| bad_output("user --format json", &e))
}

/// `git-bug v0.12.0 4ea4534b3a2e go1.27.3 windows amd64` → `0.12.0`.
pub fn parse_version(out: &str) -> Option<String> {
    let word = out.split_whitespace().nth(1)?;
    Some(word.strip_prefix('v').unwrap_or(word).to_owned())
}

/// `8ff450a created` → `8ff450a`.
fn parse_created(out: &str) -> Option<&str> {
    let line = out.lines().find(|l| l.trim_end().ends_with(" created"))?;
    line.split_whitespace().next()
}

fn bad_output(what: &str, detail: &dyn std::fmt::Display) -> Error {
    Error::BadOutput {
        what: what.to_owned(),
        detail: detail.to_string(),
    }
}

/// Map git-bug's stderr to an error. It exits 1 for everything, so the message
/// is all we have (spike, "Errors and exit codes").
fn classify(args: &[&str], code: Option<i32>, stderr: &str) -> Error {
    let has = |s: &str| stderr.contains(s);
    if has("must be run from within a git Repo") {
        Error::NotARepo
    } else if has("unknown extension: objectformat") {
        Error::Sha256Repo
    } else if has("No identity is set") {
        Error::NoIdentity {
            hint: String::new(),
        }
    } else if has("you must provide a bug id") {
        // We only pass full, known ids, so this means the issue vanished.
        Error::NotFound(args.last().copied().unwrap_or_default().to_owned())
    } else {
        Error::GitBugFailed {
            args: args.join(" "),
            code: code.map_or_else(|| "signal".to_owned(), |c| c.to_string()),
            stderr: stderr.trim().to_owned(),
        }
    }
}

/// Handle on git-bug for one repository.
#[derive(Debug, Clone)]
pub struct GitBug {
    program: OsString,
    dir: PathBuf,
}

impl GitBug {
    /// git-bug run in `dir`, using `$ISSUES_GIT_BUG` or `git-bug` from `PATH`.
    /// We call `git-bug` directly rather than `git bug`: same program, but
    /// `git bug --help` is intercepted by git and every call saves ~80 ms.
    pub fn new(dir: &Path) -> GitBug {
        let program = std::env::var_os(PROGRAM_ENV)
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| "git-bug".into());
        GitBug {
            program,
            dir: dir.to_owned(),
        }
    }

    /// git-bug run in `dir` using `program` (or the default lookup if `None`).
    pub fn with_program(dir: &Path, program: Option<OsString>) -> GitBug {
        match program {
            Some(program) => GitBug {
                program,
                dir: dir.to_owned(),
            },
            None => GitBug::new(dir),
        }
    }

    pub fn program(&self) -> String {
        self.program.to_string_lossy().into_owned()
    }

    fn run(&self, args: &[&str], stdin: Option<&str>) -> Result<String> {
        let mut cmd = Command::new(resolve(&self.program)?);
        cmd.args(args)
            .current_dir(&self.dir)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            });
        let mut child = cmd.spawn().map_err(|source| Error::NotInstalled {
            program: self.program(),
            source,
        })?;
        if let Some(input) = stdin
            && let Some(mut pipe) = child.stdin.take()
        {
            pipe.write_all(input.as_bytes())?;
        }
        let out = child.wait_with_output()?;
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        if out.status.success() {
            Ok(stdout)
        } else {
            Err(classify(args, out.status.code(), &stderr))
        }
    }

    /// Absolute path of the repository's common git directory (where
    /// git-bug keeps `refs/bugs`). Runs `git rev-parse`.
    pub fn git_common_dir(&self) -> Result<PathBuf> {
        let out = Command::new(resolve(OsStr::new("git"))?)
            .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
            .current_dir(&self.dir)
            .stdin(Stdio::null())
            .output()?;
        if !out.status.success() {
            return Err(Error::NotARepo);
        }
        let path = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        Ok(PathBuf::from(path))
    }

    /// The git-bug version, e.g. `0.12.0`.
    pub fn version(&self) -> Result<String> {
        let out = self.run(&["version"], None)?;
        parse_version(&out).ok_or_else(|| bad_output("version", &out.trim()))
    }

    /// Fail unless the version is in [`TESTED_VERSIONS`] (or the override is set).
    pub fn check_version(version: &str) -> Result<()> {
        let allow = std::env::var_os(ALLOW_UNTESTED_ENV).is_some_and(|v| v == "1");
        if allow || TESTED_VERSIONS.contains(&version) {
            Ok(())
        } else {
            Err(Error::UntestedVersion {
                found: version.to_owned(),
                tested: TESTED_VERSIONS.join(", "),
            })
        }
    }

    pub fn identities(&self) -> Result<Vec<RawIdentity>> {
        parse_identities(&self.run(&["user", "--format", "json"], None)?)
    }

    /// Full id of the current user's identity, or `None` if none is set.
    pub fn current_identity(&self) -> Result<Option<String>> {
        match self.run(&["user", "show", "--field", "id"], None) {
            Ok(out) => Ok(Some(out.trim().to_owned())),
            Err(Error::NoIdentity { .. }) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Every issue, open and closed.
    pub fn list(&self) -> Result<Vec<RawIssue>> {
        parse_list(&self.run(&["bug", "--format", "json"], None)?)
    }

    pub fn show(&self, full_id: &str) -> Result<RawShow> {
        parse_show(&self.run(&["bug", "show", full_id, "--format", "json"], None)?)
    }

    /// Create an issue; returns the human id git-bug printed. The body goes
    /// through stdin (no argv length limit; an empty body is fine).
    pub fn create(&self, title: &str, body: &str) -> Result<String> {
        let out = self.run(
            &["bug", "new", "--non-interactive", "-t", title, "-F", "-"],
            Some(body),
        )?;
        parse_created(&out)
            .map(str::to_owned)
            .ok_or_else(|| bad_output("bug new", &out.trim()))
    }

    /// Add labels. Callers pass only labels that are not already present.
    pub fn add_labels(&self, full_id: &str, labels: &[String]) -> Result<()> {
        self.label_op("new", full_id, labels)
    }

    /// Remove labels. Callers pass only labels that are present.
    pub fn remove_labels(&self, full_id: &str, labels: &[String]) -> Result<()> {
        self.label_op("rm", full_id, labels)
    }

    fn label_op(&self, op: &str, full_id: &str, labels: &[String]) -> Result<()> {
        if labels.is_empty() {
            return Ok(());
        }
        let mut args = vec!["bug", "label", op, full_id];
        args.extend(labels.iter().map(String::as_str));
        self.run(&args, None).map(drop)
    }

    pub fn set_status(&self, full_id: &str, status: Status) -> Result<()> {
        let op = match status {
            Status::Open => "open",
            Status::Closed => "close",
        };
        self.run(&["bug", "status", op, full_id], None).map(drop)
    }

    /// Add a comment. The message must not be empty (git-bug would exit 0
    /// without adding anything when given `-m ""`).
    pub fn comment(&self, full_id: &str, message: &str) -> Result<()> {
        if message.trim().is_empty() {
            return Err(Error::Invalid("comment message is empty".to_owned()));
        }
        self.run(
            &[
                "bug",
                "comment",
                "new",
                full_id,
                "--non-interactive",
                "-F",
                "-",
            ],
            Some(message),
        )
        .map(drop)
    }
}

/// The file to run for `program` (a name on `PATH` or a path), resolved
/// before spawning so `PATHEXT` is honoured on Windows (ADR 0038).
fn resolve(program: &OsStr) -> Result<PathBuf> {
    which::which(program).map_err(|e| Error::NotInstalled {
        program: program.to_string_lossy().into_owned(),
        source: std::io::Error::new(std::io::ErrorKind::NotFound, e.to_string()),
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const LIST: &str = include_str!("../fixtures/list.json");
    const SHOW: &str = include_str!("../fixtures/show.json");
    const USERS: &str = include_str!("../fixtures/users.json");

    #[test]
    fn parses_captured_listing() {
        let issues = parse_list(LIST).unwrap();
        assert_eq!(issues.len(), 3);
        let first = &issues[0];
        assert_eq!(first.id.len(), 64);
        assert_eq!(first.human_id, &first.id[..7]);
        assert_eq!(first.status, Status::Closed);
        assert!(first.labels().iter().any(|l| l == "type:bug"));
        assert!(first.create_time.lamport > 0);
        assert_eq!(issues[1].status, Status::Open);
    }

    #[test]
    fn null_labels_parse_as_empty() {
        let json = LIST.replacen("\"labels\": [", "\"labels\": null, \"x\": [", 1);
        let issues = parse_list(&json).unwrap();
        assert!(issues[0].labels().is_empty());
    }

    #[test]
    fn parses_captured_show() {
        let show = parse_show(SHOW).unwrap();
        assert_eq!(show.issue.status, Status::Closed);
        assert_eq!(show.comments.len(), 2);
        assert_eq!(show.comments[0].message, "Seen on CSV input.");
        assert_eq!(show.issue.create_time.lamport, 0);
    }

    #[test]
    fn parses_identities() {
        let ids = parse_identities(USERS).unwrap();
        assert_eq!(ids.len(), 1);
        assert_eq!(ids[0].name, "Fixture Agent");
    }

    #[test]
    fn parses_version_and_created() {
        assert_eq!(
            parse_version("git-bug v0.12.0 4ea4534b3a2e go1.27.3 windows amd64\n").as_deref(),
            Some("0.12.0")
        );
        assert_eq!(parse_created("\n8ff450a created\n"), Some("8ff450a"));
        assert_eq!(parse_created("nothing"), None);
    }

    #[test]
    fn classifies_stderr() {
        let c = |s: &str| classify(&["bug", "x"], Some(1), s).kind();
        assert_eq!(
            c("Error: git-bug must be run from within a git Repo"),
            "not-a-repo"
        );
        assert_eq!(c("Error: unknown extension: objectformat"), "sha256-repo");
        assert_eq!(c("Error: No identity is set.\nTo interact…"), "no-identity");
        assert_eq!(
            c("Error: you must provide a bug id or use the \"select\" command first"),
            "not-found"
        );
        assert_eq!(c("Error: something else"), "git-bug-failed");
    }

    #[test]
    fn untested_version_is_refused() {
        assert!(GitBug::check_version("0.12.0").is_ok());
        assert_eq!(GitBug::check_version("0.0.1").unwrap_err().exit_code(), 3);
    }
}
