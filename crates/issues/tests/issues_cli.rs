//! End-to-end tests: the real `issues` binary driving the real git-bug in
//! throwaway repos under `target/tmp/issues-it/<test>/`.
//!
//! Skipped (with a message) when git-bug is not available: set
//! `ISSUES_GIT_BUG` or put `git-bug` on `PATH`.

// Tests name issues a, b, c… for readability.
#![allow(clippy::unwrap_used, clippy::many_single_char_names)]

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

fn git_bug_program() -> String {
    std::env::var("ISSUES_GIT_BUG")
        .ok()
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| "git-bug".to_owned())
}

/// `None` (and a message) when git-bug can't run, so the test returns early.
fn repo(name: &str) -> Option<Repo> {
    let ok = Command::new(git_bug_program())
        .arg("version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !ok {
        eprintln!("SKIPPED {name}: git-bug not found (set ISSUES_GIT_BUG or add git-bug to PATH)");
        return None;
    }
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("issues-it")
        .join(name);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("gitconfig"), "").unwrap();
    let repo = Repo {
        dir: root.join("repo"),
        root,
    };
    std::fs::create_dir_all(&repo.dir).unwrap();
    repo.git(&["init", "-q", "--object-format=sha1"]);
    Some(repo)
}

struct Repo {
    root: PathBuf,
    dir: PathBuf,
}

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Run {
    fn json(&self) -> Value {
        serde_json::from_str(&self.stdout).unwrap_or_else(|e| {
            panic!(
                "stdout is not JSON ({e}):\n{}\nstderr:\n{}",
                self.stdout, self.stderr
            )
        })
    }
}

impl Repo {
    fn env(&self, cmd: &mut Command) {
        cmd.current_dir(&self.dir)
            .env("GIT_CONFIG_GLOBAL", self.root.join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
            .env_remove("ISSUES_ALLOW_UNTESTED_GIT_BUG");
    }

    fn git(&self, args: &[&str]) {
        let mut cmd = Command::new("git");
        self.env(&mut cmd);
        let out = cmd.args(args).output().unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// Run git-bug directly (test setup and "manual edits").
    fn git_bug(&self, args: &[&str]) -> String {
        let mut cmd = Command::new(git_bug_program());
        self.env(&mut cmd);
        let out = cmd.args(args).output().unwrap();
        assert!(
            out.status.success(),
            "git-bug {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn identity(&self) {
        self.git_bug(&[
            "user",
            "new",
            "--non-interactive",
            "-n",
            "Test Agent",
            "-e",
            "agent@example.invalid",
        ]);
    }

    fn run(&self, args: &[&str]) -> Run {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_issues"));
        self.env(&mut cmd);
        let out = cmd.args(args).output().unwrap();
        Run {
            code: out.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        }
    }

    /// `issues --json <args>`, asserting success; returns the document.
    fn ok(&self, args: &[&str]) -> Value {
        let mut all = vec!["--json"];
        all.extend_from_slice(args);
        let run = self.run(&all);
        assert_eq!(
            run.code, 0,
            "issues {args:?}\nstdout: {}\nstderr: {}",
            run.stdout, run.stderr
        );
        run.json()
    }

    /// `issues --json <args>`, asserting exit `code`; returns the document.
    fn fails(&self, code: i32, args: &[&str]) -> Value {
        let mut all = vec!["--json"];
        all.extend_from_slice(args);
        let run = self.run(&all);
        assert_eq!(
            run.code, code,
            "issues {args:?}\nstdout: {}\nstderr: {}",
            run.stdout, run.stderr
        );
        if run.stdout.is_empty() {
            Value::Null
        } else {
            run.json()
        }
    }

    /// Create an issue; returns its full id.
    fn new_issue(&self, title: &str, extra: &[&str]) -> String {
        let mut args = vec!["new", title];
        args.extend_from_slice(extra);
        let doc = self.ok(&args);
        doc["issue"]["id"].as_str().unwrap().to_owned()
    }
}

fn shorts(list: &Value) -> Vec<String> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|v| v["short"].as_str().unwrap().to_owned())
        .collect()
}

fn s(id: &str) -> String {
    id[..7].to_owned()
}

#[test]
fn init_checks_version_and_identity() {
    let Some(r) = repo("init") else { return };
    let doc = r.fails(4, &["init"]);
    assert_eq!(doc["error"]["kind"], "no-identity");
    let msg = doc["error"]["message"].as_str().unwrap();
    assert!(msg.contains("git bug user new --non-interactive"), "{msg}");

    r.identity();
    let doc = r.ok(&["init"]);
    assert_eq!(doc["git_bug"]["version"], "0.12.0");
    assert_eq!(doc["identity"]["name"], "Test Agent");
    assert_eq!(doc["identity"]["id"].as_str().unwrap().len(), 64);
}

#[test]
fn refuses_sha256_repos_and_non_repos() {
    let Some(r) = repo("env") else { return };
    let sha256 = r.root.join("sha256");
    std::fs::create_dir_all(&sha256).unwrap();
    let out = Command::new("git")
        .args(["init", "-q", "--object-format=sha256"])
        .current_dir(&sha256)
        .output()
        .unwrap();
    assert!(out.status.success());
    let doc = r.fails(4, &["-C", sha256.to_str().unwrap(), "ready"]);
    assert_eq!(doc["error"]["kind"], "sha256-repo");

    let plain = r.root.join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    // CARGO_TARGET_TMPDIR is inside the atelier checkout; stop discovery here.
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_issues"));
    r.env(&mut cmd);
    let out = cmd
        .args(["--json", "ready"])
        .current_dir(&plain)
        .env("GIT_CEILING_DIRECTORIES", &r.root)
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(4),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );

    let doc = r.fails(6, &["-C", "does/not/exist", "ready"]);
    assert_eq!(doc["error"]["kind"], "invalid");
}

#[test]
fn new_validates_and_writes_labels_and_relations() {
    let Some(r) = repo("new") else { return };
    r.identity();
    let epic = r.new_issue("Export", &["--type", "epic", "--prio", "1"]);
    let a = r.new_issue(
        "Parser bug",
        &["--type", "bug", "--prio", "0", "--body", "Body text"],
    );
    let b = r.new_issue(
        "CSV export",
        &[
            "--type",
            "feat",
            "--prio",
            "1",
            "--blocked-by",
            &s(&a),
            "--parent",
            &s(&epic),
        ],
    );
    let body_file = r.root.join("body.md");
    std::fs::write(&body_file, "From a file\nsecond line\n").unwrap();
    let c = r.new_issue(
        "Found while fixing",
        &[
            "--type",
            "chore",
            "--prio",
            "3",
            "--found-in",
            &a,
            "-F",
            body_file.to_str().unwrap(),
        ],
    );

    let doc = r.ok(&["show", &s(&b)]);
    let labels = doc["issue"]["labels"].as_array().unwrap();
    assert!(labels.contains(&Value::from(format!("blocked-by:{a}"))));
    assert!(labels.contains(&Value::from(format!("parent:{epic}"))));
    assert_eq!(doc["issue"]["type"], "feat");
    assert_eq!(doc["issue"]["prio"], 1);
    assert_eq!(doc["relations"]["blocked_by"][0]["status"], "open");

    let doc = r.ok(&["show", &a]);
    assert_eq!(doc["issue"]["body"], "Body text");
    assert_eq!(shorts(&doc["relations"]["blocks"]), [s(&b)]);
    assert_eq!(shorts(&doc["relations"]["discoveries"]), [s(&c)]);

    let doc = r.ok(&["show", &c]);
    assert_eq!(doc["issue"]["body"], "From a file\nsecond line");
    assert_eq!(
        shorts(&r.ok(&["show", &epic])["relations"]["children"]),
        [s(&b)]
    );

    // Rejected before anything is written.
    r.fails(6, &["new", "two\nlines", "--type", "bug", "--prio", "1"]);
    r.fails(
        5,
        &[
            "new",
            "x",
            "--type",
            "bug",
            "--prio",
            "1",
            "--blocked-by",
            "ffffff",
        ],
    );
    r.fails(2, &["new", "x", "--type", "story", "--prio", "1"]);
    r.fails(2, &["new", "x", "--type", "bug", "--prio", "4"]);
    assert_eq!(r.ok(&["ready"])["issues"].as_array().unwrap().len(), 2);
}

#[test]
fn ready_start_close_flow() {
    let Some(r) = repo("flow") else { return };
    r.identity();
    let a = r.new_issue("first, p1", &["--type", "bug", "--prio", "1"]);
    let b = r.new_issue("urgent", &["--type", "bug", "--prio", "0"]);
    let c = r.new_issue(
        "waits on a",
        &["--type", "feat", "--prio", "0", "--blocked-by", &a],
    );
    let d = r.new_issue("later p1", &["--type", "chore", "--prio", "1"]);
    let _epic = r.new_issue("epic", &["--type", "epic", "--prio", "0"]);

    assert_eq!(shorts(&r.ok(&["ready"])["issues"]), [s(&b), s(&a), s(&d)]);
    assert_eq!(
        shorts(&r.ok(&["ready", "--type", "chore"])["issues"]),
        [s(&d)]
    );
    assert_eq!(shorts(&r.ok(&["ready", "--limit", "1"])["issues"]), [s(&b)]);

    assert_eq!(r.ok(&["start", &s(&b)])["changed"], true);
    assert_eq!(r.ok(&["start", &s(&b)])["changed"], false);
    assert_eq!(shorts(&r.ok(&["ready"])["issues"]), [s(&a), s(&d)]);
    assert_eq!(r.ok(&["stop", &s(&b)])["issue"]["doing"], false);

    // doing → review: ready skips it, start refuses it, stop clears it
    r.ok(&["start", &s(&b)]);
    let doc = r.ok(&["review", &s(&b)]);
    assert_eq!(doc["issue"]["doing"], false);
    assert_eq!(doc["issue"]["review"], true);
    assert_eq!(r.ok(&["review", &s(&b)])["changed"], false);
    assert_eq!(shorts(&r.ok(&["ready"])["issues"]), [s(&a), s(&d)]);
    r.fails(6, &["start", &s(&b)]);
    assert_eq!(r.ok(&["stop", &s(&b)])["issue"]["review"], false);

    r.ok(&["review", &a]);
    let doc = r.ok(&["close", &s(&a), "--reason", "fixed in abc123"]);
    assert_eq!(doc["issue"]["status"], "closed");
    assert_eq!(doc["issue"]["doing"], false);
    assert_eq!(doc["issue"]["review"], false);
    assert_eq!(shorts(&doc["unblocked"]), [s(&c)]);
    assert_eq!(r.ok(&["close", &a])["changed"], false);

    let shown = r.ok(&["show", &a]);
    assert_eq!(shown["issue"]["comments"][0]["message"], "fixed in abc123");
    assert!(
        !shown["issue"]["labels"]
            .as_array()
            .unwrap()
            .contains(&Value::from("state:doing"))
    );
    assert_eq!(shorts(&r.ok(&["ready"])["issues"]), [s(&b), s(&c), s(&d)]);
    r.fails(6, &["start", &a]);

    let human = r.run(&["--format", "human", "ready"]);
    assert_eq!(human.code, 0);
    assert!(human.stdout.starts_with(&s(&b)), "{}", human.stdout);
}

#[test]
fn link_unlink_refuse_cycles_and_unknown_ids() {
    let Some(r) = repo("link") else { return };
    r.identity();
    let a = r.new_issue("a", &["--type", "bug", "--prio", "1"]);
    let b = r.new_issue("b", &["--type", "bug", "--prio", "1", "--blocked-by", &a]);
    let p = r.new_issue("p", &["--type", "epic", "--prio", "1"]);
    let q = r.new_issue("q", &["--type", "epic", "--prio", "1"]);

    let doc = r.fails(6, &["link", &a, "--blocked-by", &b]);
    assert!(doc["error"]["message"].as_str().unwrap().contains("cycle"));
    r.fails(6, &["link", &a, "--blocked-by", &a]);
    r.fails(5, &["link", &a, "--blocked-by", "ffffffff"]);
    r.fails(2, &["link", &a]);

    let doc = r.ok(&["link", &a, "--parent", &p, "--found-in", &b]);
    assert_eq!(doc["added"].as_array().unwrap().len(), 2);
    assert_eq!(
        r.ok(&["link", &a, "--parent", &p])["added"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    let doc = r.fails(6, &["link", &a, "--parent", &q]);
    assert!(
        doc["error"]["message"]
            .as_str()
            .unwrap()
            .contains("already has parent")
    );

    let doc = r.ok(&["unlink", &a, "--parent", &s(&p)]);
    assert_eq!(doc["removed"], Value::from(vec![format!("parent:{p}")]));
    r.ok(&["link", &a, "--parent", &q]);
    r.fails(5, &["unlink", &a, "--blocked-by", &b]);

    // A dangling relation (written by hand) can still be unlinked by prefix.
    let ghost = "0123456789abcdef".repeat(4);
    r.git_bug(&["bug", "label", "new", &b, &format!("blocked-by:{ghost}")]);
    let doc = r.ok(&["show", &b]);
    let statuses: Vec<&str> = doc["relations"]["blocked_by"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["status"].as_str().unwrap())
        .collect();
    assert!(statuses.contains(&"missing"), "{statuses:?}");
    r.ok(&["unlink", &b, "--blocked-by", "0123456"]);
}

#[test]
fn unknown_ids_never_touch_the_selected_bug() {
    let Some(r) = repo("select") else { return };
    r.identity();
    let a = r.new_issue("selected one", &["--type", "bug", "--prio", "1"]);
    r.git_bug(&["bug", "select", &a]);
    r.fails(5, &["start", "deadbeef"]);
    r.fails(5, &["close", "deadbeef"]);
    let doc = r.ok(&["show", &a]);
    assert_eq!(doc["issue"]["status"], "open");
    assert_eq!(doc["issue"]["doing"], false);
}

#[test]
fn lint_reports_manual_edits() {
    let Some(r) = repo("lint") else { return };
    r.identity();
    let clean = r.ok(&["lint"]);
    assert_eq!(clean["errors"].as_array().unwrap().len(), 0);

    let a = r.new_issue("a", &["--type", "bug", "--prio", "1"]);
    let b = r.new_issue("b", &["--type", "bug", "--prio", "1", "--blocked-by", &a]);
    r.git_bug(&[
        "bug",
        "label",
        "new",
        &a,
        "p:0",
        "status:open",
        &format!("blocked-by:{b}"),
    ]);
    r.git_bug(&["bug", "label", "new", &b, "state:doing"]);
    r.git_bug(&["bug", "status", "close", &b]);
    r.git_bug(&["bug", "new", "--non-interactive", "-t", "bare", "-m", ""]);

    let doc = r.fails(1, &["lint"]);
    let mut codes: Vec<&str> = doc["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["code"].as_str().unwrap())
        .collect();
    codes.sort_unstable();
    assert_eq!(
        codes,
        [
            "cycle",
            "doing-closed",
            "duplicate-prio",
            "missing-prio",
            "missing-type"
        ]
    );
    assert_eq!(doc["warnings"][0]["code"], "unknown-label");

    let human = r.run(&["--format", "human", "lint"]);
    assert_eq!(human.code, 1);
    assert!(
        human.stdout.contains("3 issues, 5 errors, 1 warnings"),
        "{}",
        human.stdout
    );
}

#[test]
fn tree_shows_hierarchy_and_chains() {
    let Some(r) = repo("tree") else { return };
    r.identity();
    let epic = r.new_issue("epic", &["--type", "epic", "--prio", "1"]);
    let a = r.new_issue("a", &["--type", "feat", "--prio", "1", "--parent", &epic]);
    let b = r.new_issue(
        "b",
        &[
            "--type",
            "feat",
            "--prio",
            "1",
            "--parent",
            &epic,
            "--blocked-by",
            &a,
        ],
    );

    let doc = r.ok(&["tree", &b]);
    assert_eq!(doc["hierarchy"]["id"], Value::from(epic.clone()));
    assert_eq!(shorts(&doc["hierarchy"]["children"]), [s(&a), s(&b)]);
    assert_eq!(shorts(&doc["blocked_by"]["children"]), [s(&a)]);
    assert_eq!(doc["blocks"]["children"].as_array().unwrap().len(), 0);
    assert_eq!(shorts(&r.ok(&["tree", &a])["blocks"]["children"]), [s(&b)]);

    let human = r.run(&["--format", "human", "tree", &b]);
    assert!(
        human.stdout.contains(&format!("* {}", s(&b))),
        "{}",
        human.stdout
    );
}

/// Compact output (docs/cli-conventions.md) of every command, as `insta`
/// snapshots. Random git-bug ids become `<A>`, `<B>`…; the identity and the
/// git-bug version become placeholders too.
#[test]
fn compact_output_of_every_command() {
    let Some(r) = repo("compact") else { return };
    r.identity();
    let a = r.new_issue(
        "Parser bug",
        &[
            "--type",
            "bug",
            "--prio",
            "0",
            "--body",
            "Body\twith tab\nand newline",
        ],
    );
    let c = r.new_issue("Export", &["--type", "epic", "--prio", "2"]);
    let b = r.new_issue(
        "CSV export",
        &[
            "--type",
            "feat",
            "--prio",
            "1",
            "--blocked-by",
            &a,
            "--parent",
            &c,
        ],
    );
    let init = r.ok(&["init"]);
    let new_args = ["new", "Docs", "--type", "chore", "--prio", "3"];
    let new = r.run(&new_args);
    let d = new.stdout.trim().to_owned();
    let mut known: Vec<(String, String)> = vec![(d.clone(), "<D>".to_owned())];
    for (id, p) in [(&a, "<A>"), (&b, "<B>"), (&c, "<C>")] {
        known.push((id.clone(), p.to_owned()));
        known.push((s(id), p.to_owned()));
    }
    for key in ["id", "short", "name"] {
        let v = init["identity"][key].as_str().unwrap().to_owned();
        known.push((v, format!("<IDENTITY-{}>", key.to_uppercase())));
    }
    known.push((
        init["git_bug"]["version"].as_str().unwrap().to_owned(),
        "<VERSION>".into(),
    ));
    let norm = |text: &str| {
        let mut t = text.to_owned();
        for (v, p) in &known {
            t = t.replace(v.as_str(), p);
        }
        t
    };
    let compact = |args: &[&str]| {
        let run = r.run(args);
        format!(
            "$ issues {}  [exit {}]\n{}{}",
            norm(&args.join(" ")),
            run.code,
            norm(&run.stdout),
            norm(&run.stderr)
        )
    };
    let mut out = format!(
        "$ issues {}  [exit {}]\n{}",
        new_args.join(" "),
        new.code,
        norm(&new.stdout)
    );
    for args in [
        &["init"][..],
        &["ready"],
        &["show", &s(&b)],
        &["link", &s(&b), "--blocked-by", &s(&a)],
        &["unlink", &s(&b), "--blocked-by", &s(&a)],
        &["link", &s(&b), "--blocked-by", &s(&a)],
        &["start", &s(&b)],
        &["start", &s(&b)],
        &["stop", &s(&b)],
        &["tree", &s(&b)],
        &["close", &s(&a), "--reason", "fixed"],
        &["show", &s(&a)],
        &["lint"],
        &["show", "fffffff"],
    ] {
        out.push_str(&compact(args));
    }
    insta::assert_snapshot!("compact", out);
}
