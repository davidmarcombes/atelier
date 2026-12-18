//! Integration-test harness: a bare "remote" plus any number of clones, each
//! driven through the real `ledger` binary. Everything lives under
//! `target/tmp/<test-name>/` and is removed when the test passes.
//!
//! Git runs with a fixed identity and no global/system config, so tests don't
//! depend on the machine they run on.

#![allow(dead_code, clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

pub struct World {
    pub root: PathBuf,
    pub remote: PathBuf,
}

pub struct Clone {
    pub dir: PathBuf,
    world_root: PathBuf,
}

/// Result of one `ledger` run.
pub struct Run {
    pub ok: bool,
    pub stdout: String,
    pub stderr: String,
}

impl Run {
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.stdout).unwrap_or_else(|e| {
            panic!(
                "stdout is not JSON ({e}):\n{}\nstderr:\n{}",
                self.stdout, self.stderr
            )
        })
    }
}

impl World {
    /// A fresh world named after the test; any leftover from a previous run is wiped.
    pub fn new(name: &str) -> World {
        Self::with_format(name, "sha1")
    }

    /// Like [`World::new`], with a SHA-256 remote (clones inherit the format).
    pub fn sha256(name: &str) -> World {
        Self::with_format(name, "sha256")
    }

    fn with_format(name: &str, format: &str) -> World {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join("ledger-it")
            .join(name);
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("gitconfig"), "").unwrap();
        let remote = root.join("remote.git");
        let w = World { root, remote };
        w.git_in(
            &w.root,
            &[
                "init",
                "--quiet",
                "--bare",
                "--initial-branch=main",
                &format!("--object-format={format}"),
                "remote.git",
            ],
        );
        w
    }

    /// Clone the remote into `<root>/<name>`. The first clone creates `main`.
    pub fn clone(&self, name: &str) -> Clone {
        let has_main = !self
            .git_in(
                &self.root,
                &["--git-dir", "remote.git", "for-each-ref", "refs/heads/main"],
            )
            .is_empty();
        self.git_in(&self.root, &["clone", "--quiet", "remote.git", name]);
        let c = Clone {
            dir: self.root.join(name),
            world_root: self.root.clone(),
        };
        if !has_main {
            c.commit_file("README", "hello\n");
            c.git(&["push", "--quiet", "origin", "HEAD:main"]);
        }
        c
    }

    /// Another empty bare repository `<root>/<name>.git` (e.g. a mirror remote).
    pub fn bare(&self, name: &str) -> PathBuf {
        let dir = format!("{name}.git");
        self.git_in(
            &self.root,
            &["init", "--quiet", "--bare", "--initial-branch=main", &dir],
        );
        self.root.join(dir)
    }

    /// Refs on the remote, as `name -> id`.
    pub fn remote_refs(&self) -> Vec<(String, String)> {
        self.git_in(
            &self.root,
            &[
                "--git-dir",
                "remote.git",
                "for-each-ref",
                "--format=%(refname) %(objectname)",
            ],
        )
        .lines()
        .map(|l| {
            let (n, id) = l.split_once(' ').unwrap();
            (n.to_owned(), id.to_owned())
        })
        .collect()
    }

    pub fn remote_has_ref(&self, name: &str) -> bool {
        self.remote_refs().iter().any(|(n, _)| n == name)
    }

    fn git_in(&self, dir: &Path, args: &[&str]) -> String {
        git(dir, &self.root, args)
    }
}

impl Drop for World {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }
}

impl Clone {
    pub fn git(&self, args: &[&str]) -> String {
        git(&self.dir, &self.world_root, args)
    }

    /// Write `name`, commit it, return the commit id.
    pub fn commit_file(&self, name: &str, content: &str) -> String {
        std::fs::write(self.dir.join(name), content).unwrap();
        self.git(&["add", name]);
        self.git(&["commit", "--quiet", "-m", &format!("write {name}")]);
        self.rev("HEAD")
    }

    pub fn rev(&self, rev: &str) -> String {
        self.git(&["rev-parse", rev]).trim().to_owned()
    }

    pub fn tree(&self, rev: &str) -> String {
        self.rev(&format!("{rev}^{{tree}}"))
    }

    pub fn ledger_dir(&self) -> PathBuf {
        self.dir.join(".git").join("ledger")
    }

    /// Run `ledger <args>` in this clone.
    pub fn run(&self, args: &[&str]) -> Run {
        self.run_env(args, &[])
    }

    /// Like [`Clone::run`], with extra environment variables.
    pub fn run_env(&self, args: &[&str], env: &[(&str, &str)]) -> Run {
        let out: Output = Command::new(env!("CARGO_BIN_EXE_ledger"))
            .args(args)
            .current_dir(&self.dir)
            .envs(git_env(&self.world_root))
            .env_remove("LEDGER_GIT_DIR")
            .env_remove("LEDGER_LOCK_TIMEOUT")
            .envs(env.iter().copied())
            .output()
            .unwrap();
        Run {
            ok: out.status.success(),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        }
    }

    /// `ledger --json <args>`, which must succeed; returns the parsed output.
    pub fn ok(&self, args: &[&str]) -> Value {
        let r = self.run(&json_args(args));
        assert!(r.ok, "ledger {args:?} failed:\n{}{}", r.stdout, r.stderr);
        r.json()
    }

    /// `ledger --json <args>`, which must fail; returns the error message.
    pub fn err(&self, args: &[&str]) -> String {
        let r = self.run(&json_args(args));
        assert!(
            !r.ok,
            "ledger {args:?} unexpectedly succeeded:\n{}",
            r.stdout
        );
        r.json()["error"]["message"].as_str().unwrap().to_owned()
    }

    /// `init` + a first commit-free sanity check.
    pub fn init(&self, machine: &str) -> Value {
        self.ok(&["init", "--machine", machine])
    }
}

fn json_args<'a>(args: &[&'a str]) -> Vec<&'a str> {
    std::iter::once("--json")
        .chain(args.iter().copied())
        .collect()
}

fn git_env(root: &Path) -> Vec<(&'static str, String)> {
    vec![
        ("GIT_CONFIG_NOSYSTEM", "1".into()),
        (
            "GIT_CONFIG_GLOBAL",
            root.join("gitconfig").display().to_string(),
        ),
        ("GIT_AUTHOR_NAME", "test".into()),
        ("GIT_AUTHOR_EMAIL", "test@example.invalid".into()),
        ("GIT_COMMITTER_NAME", "test".into()),
        ("GIT_COMMITTER_EMAIL", "test@example.invalid".into()),
        ("GIT_TERMINAL_PROMPT", "0".into()),
    ]
}

fn git(dir: &Path, root: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "core.autocrlf=false", "-c", "init.defaultBranch=main"])
        .args(args)
        .current_dir(dir)
        .envs(git_env(root))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?} failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}
