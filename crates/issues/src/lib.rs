//! `issues`: planning on top of git-bug (relations, a ready queue, validated
//! labels). See `docs/issues-spec.md`.
//!
//! - [`gitbug`] is the only module that runs a subprocess (`git-bug`, and
//!   `git rev-parse` to locate the git directory).
//! - [`model`] and [`graph`] are pure: they turn parsed git-bug data into
//!   issues with typed fields and compute relations over them.
//! - [`api`] is the typed surface for other programs (CLI, viewer).
//! - [`lint`] is pure: convention checks.
//! - [`cli`] parses arguments and formats human and `--json` output.

pub mod api;
pub mod cli;
pub mod gitbug;
pub mod graph;
pub mod lint;
pub mod model;

/// Everything that can go wrong, grouped by exit code (spec §6).
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The git-bug binary could not be started.
    #[error(
        "cannot run `{program}`: {source}. Install git-bug (see docs/issues-spec.md) or set ISSUES_GIT_BUG"
    )]
    NotInstalled {
        program: String,
        source: std::io::Error,
    },
    /// git-bug runs, but its version is not one we tested.
    #[error(
        "git-bug {found} is not a tested version (tested: {tested}); set ISSUES_ALLOW_UNTESTED_GIT_BUG=1 to use it anyway"
    )]
    UntestedVersion { found: String, tested: String },

    #[error("not inside a git repository")]
    NotARepo,
    #[error("this is a SHA-256 repository; git-bug 0.12 only supports SHA-1 repositories")]
    Sha256Repo,
    #[error("no git-bug identity is set{hint}")]
    NoIdentity { hint: String },

    #[error("no issue matches `{0}`")]
    NotFound(String),
    #[error("`{prefix}` is ambiguous: {}", .matches.join(", "))]
    Ambiguous {
        prefix: String,
        matches: Vec<String>,
    },

    /// The request itself is wrong: bad title, cycle, conflicting relation…
    #[error("{0}")]
    Invalid(String),

    /// git-bug failed in a way we don't classify, or printed something we
    /// can't parse.
    #[error("`git-bug {args}` failed (exit {code}): {stderr}")]
    GitBugFailed {
        args: String,
        code: String,
        stderr: String,
    },
    #[error("unexpected git-bug output for `{what}`: {detail}")]
    BadOutput { what: String, detail: String },

    /// `new` created the issue but could not add its labels.
    #[error("created {short}, but adding its labels failed (run `issues lint`): {source}")]
    LabelsAfterCreate { short: String, source: Box<Error> },

    #[error("{0}")]
    Io(#[from] std::io::Error),
}

impl Error {
    /// Process exit code for this error (spec §6). `0` is success, `1` is
    /// "lint found errors", `2` is a usage error (clap).
    pub fn exit_code(&self) -> u8 {
        match self {
            Error::NotInstalled { .. } | Error::UntestedVersion { .. } => 3,
            Error::NotARepo | Error::Sha256Repo | Error::NoIdentity { .. } | Error::Io(_) => 4,
            Error::NotFound(_) | Error::Ambiguous { .. } => 5,
            Error::Invalid(_) => 6,
            Error::GitBugFailed { .. } | Error::BadOutput { .. } => 7,
            Error::LabelsAfterCreate { source, .. } => source.exit_code(),
        }
    }

    /// Stable machine-readable name of the error class, used in `--json` output.
    pub fn kind(&self) -> &'static str {
        match self {
            Error::NotInstalled { .. } => "not-installed",
            Error::UntestedVersion { .. } => "untested-version",
            Error::NotARepo => "not-a-repo",
            Error::Sha256Repo => "sha256-repo",
            Error::NoIdentity { .. } => "no-identity",
            Error::NotFound(_) => "not-found",
            Error::Ambiguous { .. } => "ambiguous",
            Error::Invalid(_) => "invalid",
            Error::GitBugFailed { .. } => "git-bug-failed",
            Error::BadOutput { .. } => "bad-output",
            Error::Io(_) => "io",
            Error::LabelsAfterCreate { .. } => "labels-after-create",
        }
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;
