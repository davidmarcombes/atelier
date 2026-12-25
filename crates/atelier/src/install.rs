//! The install step after a land (docs/atelier-spec.md, "`[install]`";
//! ADR 0049): the project's own command that rebuilds and installs what it
//! ships, run from the repository root once the working copy is on the
//! landed commit. A failure is reported; it never undoes the land.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::exec::{self, Ended, Spawn};
use crate::project::InstallConfig;

/// Default for `[install] timeout_s`.
pub const DEFAULT_TIMEOUT_S: u64 = 1800;

/// What the install step did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installed {
    /// `ok`, `failed` or `skipped`.
    pub status: String,
    /// The command, as a user would type it; `None` when none applies here.
    pub command: Option<String>,
    /// Where its output went, when it ran.
    pub log: Option<String>,
    /// Why it failed or was skipped.
    pub message: Option<String>,
}

impl Installed {
    fn skipped(command: Option<String>, message: impl Into<String>) -> Installed {
        Installed {
            status: "skipped".into(),
            command,
            log: None,
            message: Some(message.into()),
        }
    }
}

impl InstallConfig {
    /// The command for this OS: `windows` or `unix` when set, else `argv`.
    pub fn command(&self) -> Option<&[String]> {
        let os = if cfg!(windows) {
            self.windows.as_deref()
        } else {
            self.unix.as_deref()
        };
        os.or(self.argv.as_deref()).filter(|a| !a.is_empty())
    }
}

/// `<git-common-dir>/atelier/runtime/review/install.log`.
fn log_path(root: &Path) -> crate::Result<PathBuf> {
    let dir = crate::jobs::store::Runtime::open(root)?.dir.join("review");
    std::fs::create_dir_all(&dir).map_err(|source| crate::Error::Io {
        context: format!("creating {}", dir.display()),
        source,
    })?;
    Ok(dir.join("install.log"))
}

/// Run `config`'s command in `root` (whose working copy is the landed
/// commit `landed`), appending its output to the install log.
pub fn run(root: &Path, config: &InstallConfig, landed: &str) -> Installed {
    let Some(argv) = config.command() else {
        return Installed::skipped(
            None,
            format!(
                "[install] has no command for this OS (set `argv` or `{}`)",
                if cfg!(windows) { "windows" } else { "unix" }
            ),
        );
    };
    let shown = exec::display(argv);
    let log = match log_path(root) {
        Ok(p) => p,
        Err(e) => return Installed::skipped(Some(shown), e.to_string()),
    };
    {
        use std::io::Write as _;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log)
        {
            let _ = writeln!(
                f,
                "== atelier: install at {} ({}): {shown}",
                cliout::short(landed),
                crate::project::now()
            );
        }
    }
    let failed = |message: String| Installed {
        status: "failed".into(),
        command: Some(shown.clone()),
        log: Some(log.display().to_string()),
        message: Some(message),
    };
    let timeout = Duration::from_secs(config.timeout_s.unwrap_or(DEFAULT_TIMEOUT_S));
    let mut child = match exec::spawn_supervised(&Spawn {
        dir: root,
        argv,
        env: &[],
        env_remove: &[],
        env_keep: &[],
        stdin: None,
        stdout: &log,
        stderr: &log,
        tree: None,
    }) {
        Ok(c) => c,
        Err(e) => return failed(format!("could not start `{}`: {e}", argv[0])),
    };
    let ended = exec::supervise(
        &mut child,
        Some(Instant::now() + timeout),
        &|| false,
        crate::jobs::stages::GRACE,
    );
    match ended {
        Ok(Ended::Exited(Some(0))) => Installed {
            status: "ok".into(),
            command: Some(shown.clone()),
            log: Some(log.display().to_string()),
            message: None,
        },
        Ok(Ended::Exited(Some(c))) => failed(format!("exited with code {c}")),
        Ok(Ended::Exited(None)) => failed("killed by a signal".into()),
        Ok(Ended::TimedOut) => failed(format!("timed out after {}s", timeout.as_secs())),
        Ok(Ended::Cancelled) => failed("cancelled".into()),
        Err(e) => failed(format!("waiting for it: {e}")),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn config(
        argv: Option<&[&str]>,
        windows: Option<&[&str]>,
        unix: Option<&[&str]>,
    ) -> InstallConfig {
        let v = |a: Option<&[&str]>| a.map(|a| a.iter().map(|s| (*s).to_owned()).collect());
        InstallConfig {
            argv: v(argv),
            windows: v(windows),
            unix: v(unix),
            timeout_s: None,
        }
    }

    #[test]
    fn the_os_command_wins_over_argv() {
        let c = config(Some(&["make", "install"]), Some(&["win"]), Some(&["nix"]));
        let want = if cfg!(windows) { "win" } else { "nix" };
        assert_eq!(c.command().unwrap()[0], want);
        let c = config(Some(&["make", "install"]), None, None);
        assert_eq!(c.command().unwrap()[0], "make");
        let other = if cfg!(windows) {
            config(None, None, Some(&["nix"]))
        } else {
            config(None, Some(&["win"]), None)
        };
        assert!(other.command().is_none());
        assert!(config(Some(&[]), None, None).command().is_none());
    }
}
