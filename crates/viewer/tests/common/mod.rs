//! Test harness: throwaway repositories under `target/tmp/viewer-it/<name>/`,
//! populated through the tools' own libraries, and requests sent to the
//! router with `tower::ServiceExt::oneshot`.

#![allow(dead_code, clippy::unwrap_used)]

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use clap::Parser as _;
use tower::ServiceExt as _;
use viewer::security::Security;
use viewer::{AppState, Config, LiveMode};

pub const PORT: u16 = 7777;
pub const TOKEN: &str = "test-token";
pub const CSRF: &str = "test-csrf";
pub const HOST: &str = "127.0.0.1:7777";

/// A git-bug program that does not exist (issues "not set up").
pub const NO_GIT_BUG: &str = "atelier-test-no-such-git-bug";

pub fn git_bug_program() -> String {
    std::env::var("ISSUES_GIT_BUG")
        .ok()
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| "git-bug".to_owned())
}

pub fn have_git_bug() -> bool {
    Command::new(git_bug_program())
        .arg("version")
        .output()
        .is_ok_and(|o| o.status.success())
}

pub struct Repo {
    pub dir: PathBuf,
}

impl Repo {
    /// A fresh repository with one commit on `main`.
    pub fn new(name: &str, format: &str) -> Repo {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join("viewer-it")
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let r = Repo { dir };
        r.git(&[
            "init",
            "--quiet",
            "--initial-branch=main",
            &format!("--object-format={format}"),
        ]);
        r.commit_file("README", "hello\n");
        r
    }

    pub fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(args)
            .current_dir(&self.dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    pub fn commit_file(&self, name: &str, content: &str) -> String {
        std::fs::write(self.dir.join(name), content).unwrap();
        self.git(&["add", name]);
        self.git(&["commit", "--quiet", "-m", &format!("write {name}")]);
        self.git(&["rev-parse", "HEAD"])
    }

    pub fn tree(&self, rev: &str) -> String {
        self.git(&["rev-parse", &format!("{rev}^{{tree}}")])
    }

    /// Run `ledger <args>` through the ledger library's own CLI.
    pub fn ledger(&self, args: &[&str]) {
        let git_dir = self.dir.join(".git");
        let mut command_line = vec!["ledger", "--git-dir", git_dir.to_str().unwrap()];
        command_line.extend_from_slice(args);
        let cli = ledger::cli::Cli::try_parse_from(&command_line).unwrap();
        if let Err(e) = cli.run() {
            panic!("ledger {args:?}: {e}");
        }
    }

    /// Write a scratch file outside the work tree; returns its path.
    pub fn scratch(&self, name: &str, content: &str) -> String {
        let dir = self.dir.with_extension("scratch");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(name);
        std::fs::write(&p, content).unwrap();
        p.to_str().unwrap().to_owned()
    }

    pub fn git_bug(&self, args: &[&str]) -> String {
        let out = Command::new(git_bug_program())
            .args(args)
            .current_dir(&self.dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git-bug {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    pub fn app(&self, git_bug: Option<&str>) -> (Router, AppState) {
        let config = Config {
            repo: self.dir.clone(),
            port: PORT,
            git_bug: Some(OsString::from(git_bug.unwrap_or(NO_GIT_BUG))),
            live: LiveMode::Off,
        };
        viewer::app(&config, Security::fixed(PORT, TOKEN, CSRF))
    }
}

pub struct Resp {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: String,
}

impl Resp {
    pub fn header(&self, name: header::HeaderName) -> String {
        self.headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned()
    }
}

/// A request with the right Host and session cookie.
pub fn req(method: Method, uri: &str) -> axum::http::request::Builder {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, HOST)
        .header(header::COOKIE, format!("atelier-view-{PORT}={TOKEN}"))
}

pub async fn send(app: &Router, req: Request<Body>) -> Resp {
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = to_bytes(resp.into_body(), 16 << 20).await.unwrap();
    Resp {
        status,
        headers,
        body: String::from_utf8_lossy(&bytes).into_owned(),
    }
}

pub async fn get(app: &Router, uri: &str) -> Resp {
    send(app, req(Method::GET, uri).body(Body::empty()).unwrap()).await
}

/// POST a form body with the right CSRF token.
pub async fn post_form(app: &Router, uri: &str, body: &str) -> Resp {
    let body = format!("csrf={CSRF}&{body}");
    send(
        app,
        req(Method::POST, uri)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(body))
            .unwrap(),
    )
    .await
}
