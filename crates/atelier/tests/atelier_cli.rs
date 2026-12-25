//! End-to-end tests: the real `atelier` binary driving the real jj, git,
//! git-bug, mise and gitleaks in throwaway directories under
//! `<system temp>/atelier-it/<test>/`. Not under `target/`: `cargo init`
//! would add a project inside this checkout to the workspace's members.
//!
//! Tools are found as atelier finds them: `ATELIER_<TOOL>` (and
//! `ISSUES_GIT_BUG`), else `PATH`. A test that needs a missing tool prints
//! `SKIPPED` and returns. `ledger` and `issues` are the workspace's own
//! binaries next to `atelier` in the target directory (`cargo test
//! --workspace` builds them). The python and node stacks make mise download
//! their runtimes once into the shared `<system temp>/atelier-it/mise`.

#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

const MACHINE: &str = "it-1";

/// The program atelier would run for `name`.
fn program(name: &str) -> String {
    let key = format!("ATELIER_{}", name.to_uppercase().replace('-', "_"));
    let mut vars = vec![key];
    if name == "git-bug" {
        vars.push("ISSUES_GIT_BUG".into());
    }
    vars.iter()
        .find_map(|v| std::env::var(v).ok().filter(|p| !p.is_empty()))
        .unwrap_or_else(|| name.to_owned())
}

fn runs(name: &str, arg: &str) -> bool {
    Command::new(program(name))
        .arg(arg)
        .output()
        .is_ok_and(|o| o.status.success())
}

/// A sibling binary of `atelier` in the target directory.
fn sibling(name: &str) -> PathBuf {
    Path::new(env!("CARGO_BIN_EXE_atelier"))
        .with_file_name(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

/// Outside any cargo workspace (see the module docs).
fn it_root() -> PathBuf {
    std::env::temp_dir().join("atelier-it")
}

struct Env {
    root: PathBuf,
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

/// `None` (and a message) when a tool `name`'s test needs is missing.
fn setup(name: &str, tools: &[(&str, &str)]) -> Option<Env> {
    let mut missing: Vec<String> = tools
        .iter()
        .filter(|(t, arg)| !runs(t, arg))
        .map(|(t, _)| (*t).to_owned())
        .collect();
    for b in ["ledger", "issues", "gates"] {
        if !sibling(b).exists() {
            missing.push(format!("{b} (cargo build --workspace)"));
        }
    }
    if !missing.is_empty() {
        eprintln!(
            "SKIPPED {name}: missing {} (set ATELIER_<TOOL> or add to PATH)",
            missing.join(", ")
        );
        return None;
    }
    let base = it_root();
    let root = base.join(name);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("xdg")).unwrap();
    std::fs::create_dir_all(root.join("cwd")).unwrap();
    std::fs::write(root.join("gitconfig"), "").unwrap();
    std::fs::write(root.join("jjconfig.toml"), "").unwrap();
    for d in ["data", "config", "cache", "state"] {
        std::fs::create_dir_all(base.join("mise").join(d)).unwrap();
    }
    Some(Env { root })
}

const CORE: [(&str, &str); 4] = [
    ("jj", "--version"),
    ("git", "--version"),
    ("mise", "--version"),
    ("gitleaks", "version"),
];

fn core_and(extra: &[(&'static str, &'static str)]) -> Vec<(&'static str, &'static str)> {
    let mut t = CORE.to_vec();
    t.push(("git-bug", "version"));
    t.extend_from_slice(extra);
    t
}

impl Env {
    /// The working directory for atelier: below the root, which is a
    /// `GIT_CEILING_DIRECTORIES` entry, so nothing finds the atelier checkout.
    fn cwd(&self) -> PathBuf {
        self.root.join("cwd")
    }

    fn env(&self, cmd: &mut Command) {
        let mise = self.root.parent().unwrap().join("mise");
        cmd.env("GIT_CONFIG_GLOBAL", self.root.join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CEILING_DIRECTORIES", &self.root)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
            .env("JJ_CONFIG", self.root.join("jjconfig.toml"))
            .env("JJ_USER", "Test")
            .env("JJ_EMAIL", "test@example.invalid")
            .env("XDG_CONFIG_HOME", self.root.join("xdg"))
            // jj keeps a repository's config under the user's config
            // directory (`APPDATA` on Windows, `XDG_CONFIG_HOME` elsewhere).
            .env("APPDATA", self.root.join("appdata"))
            .env("ATELIER_LEDGER", sibling("ledger"))
            .env("ATELIER_ISSUES", sibling("issues"))
            .env("ATELIER_GATES", sibling("gates"))
            .env("MISE_CONFIG_DIR", mise.join("config"))
            .env("MISE_CACHE_DIR", mise.join("cache"))
            .env("MISE_STATE_DIR", mise.join("state"))
            .env_remove("ATELIER_MACHINE_ID")
            .env_remove("MISE_GLOBAL_CONFIG_FILE");
        // Reuse a caller's mise downloads when given; else the shared one.
        if std::env::var_os("MISE_DATA_DIR").is_none() {
            cmd.env("MISE_DATA_DIR", mise.join("data"));
        }
    }

    fn atelier(&self, dir: &Path, args: &[&str]) -> Run {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_atelier"));
        self.env(&mut cmd);
        let out = cmd
            .arg("--json")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        Run {
            code: out.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        }
    }

    /// `atelier --json <args>`, asserting exit 0.
    fn ok(&self, dir: &Path, args: &[&str]) -> Value {
        let r = self.atelier(dir, args);
        assert_eq!(r.code, 0, "atelier {args:?}:\n{}\n{}", r.stdout, r.stderr);
        r.json()
    }

    fn tool(&self, name: &str, dir: &Path, args: &[&str]) -> String {
        let mut cmd = Command::new(program(name));
        self.env(&mut cmd);
        let out = cmd.args(args).current_dir(dir).output().unwrap();
        assert!(
            out.status.success(),
            "{name} {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn init(&self, dir: &Path, extra: &[&str]) -> Value {
        let repo = dir.to_str().unwrap();
        let mut args = vec!["init", "--repo", repo, "--machine-id", MACHINE];
        args.extend_from_slice(extra);
        self.ok(&self.cwd(), &args)["init"].clone()
    }

    /// Paths changed by revision `rev`.
    fn changed(&self, dir: &Path, rev: &str) -> Vec<String> {
        self.tool("jj", dir, &["diff", "--name-only", "-r", rev])
            .lines()
            .map(|l| l.replace('\\', "/"))
            .collect()
    }

    fn description(&self, dir: &Path, rev: &str) -> String {
        self.tool(
            "jj",
            dir,
            &["log", "--no-graph", "-r", rev, "-T", "description"],
        )
        .trim()
        .to_owned()
    }
}

fn step<'a>(plan: &'a Value, id: &str) -> &'a Value {
    plan["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == id)
        .unwrap_or_else(|| panic!("no step {id} in {plan:#}"))
}

/// `init` in new mode for `stack`, then the files and the jj change.
fn new_project(stack: &str, tools: &[(&'static str, &'static str)], marker: &str) {
    let Some(env) = setup(&format!("new-{stack}"), &core_and(tools)) else {
        return;
    };
    let dir = env.root.join("proj");
    let plan = env.init(&dir, &["--stack", stack]);
    assert_eq!(plan["mode"], "new");
    assert_eq!(plan["stack"], stack);
    assert!(
        plan["steps"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["status"] != "failed")
    );
    for f in [
        "AGENTS.md",
        "CLAUDE.md",
        "agents/jj.md",
        "agents/issues.md",
        "agents/ledger.md",
        "agents/gates.md",
        "mise.toml",
        ".gitignore",
        ".gitleaks.toml",
        ".atelier/project.toml",
        ".atelier/init.log",
        ".atelier/gates.toml",
        ".atelier/review.toml",
        marker,
    ] {
        assert!(dir.join(f).exists(), "{stack}: {f} missing");
    }
    assert_eq!(
        std::fs::read_to_string(dir.join("CLAUDE.md")).unwrap(),
        "@AGENTS.md\n"
    );
    if stack != "none" {
        let agents = std::fs::read_to_string(dir.join("AGENTS.md")).unwrap();
        assert!(dir.join(format!("agents/{stack}.md")).exists());
        assert!(agents.contains(&format!("agents/{stack}.md")), "{agents}");
    }
    assert!(dir.join(".jj").is_dir() && dir.join(".git").exists());
    assert_eq!(
        env.description(&dir, "@-"),
        format!(
            "Initialise workshop (atelier {}, stack {stack})",
            env!("CARGO_PKG_VERSION")
        )
    );
    assert!(env.changed(&dir, "@").is_empty(), "working copy not clean");
    // The review policy is valid, and points at a policy gates.toml has.
    let checked = env.ok(&dir, &["review", "check"]);
    assert_eq!(checked["ok"], true, "{checked}");
    assert_eq!(checked["review"]["mode"], "shadow");
    std::fs::write(
        dir.join("bad-review.toml"),
        "v = 1\n[auto]\npolicy = \"nope\"\n",
    )
    .unwrap();
    let bad = env.atelier(&dir, &["review", "check", "--file", "bad-review.toml"]);
    assert_eq!(bad.code, 1, "{}", bad.stdout);
    assert_eq!(bad.json()["problems"][0]["at"], "auto.policy");
    std::fs::remove_file(dir.join("bad-review.toml")).unwrap();
    let committed = env.changed(&dir, "@-");
    assert!(committed.iter().any(|p| p == marker), "{committed:?}");
    assert_eq!(step(&plan, "ledger")["status"], "applied");
    // No git-bug identity, and no git user to make one: a warning.
    assert_eq!(step(&plan, "issues")["status"], "warning");
    // Jobs start from `main`: init created it at the setup change.
    assert_eq!(step(&plan, "bookmark")["status"], "applied");
    let at = |rev: &str| {
        env.tool(
            "jj",
            &dir,
            &["log", "--no-graph", "-r", rev, "-T", "commit_id"],
        )
    };
    assert_eq!(at("main"), at("@-"));
    let log = std::fs::read_to_string(dir.join(".atelier/init.log")).unwrap();
    assert!(
        log.contains(&format!("ledger init --machine {MACHINE}")),
        "{log}"
    );
}

#[test]
fn init_new_rust() {
    new_project("rust", &[("cargo", "--version")], "Cargo.toml");
    // rust-toolchain.toml comes from the profile's files/.
    let dir = it_root().join("new-rust/proj");
    if dir.exists() {
        assert!(dir.join("rust-toolchain.toml").exists());
    }
}

#[test]
fn init_new_python() {
    new_project("python", &[], "pyproject.toml");
}

#[test]
fn init_new_node() {
    new_project("node", &[], "package.json");
}

/// `setup` writes the user config (in the test's own `XDG_CONFIG_HOME`), a
/// second run changes nothing, and `init` takes the machine id from it.
#[test]
fn setup_then_init_uses_the_saved_machine_id() {
    let Some(env) = setup("setup", &core_and(&[])) else {
        return;
    };
    let args = [
        "setup",
        "--no-install",
        "--machine-id",
        "from-setup",
        "--harness",
        "claude-code-default",
        "--model",
        "haiku",
    ];
    // The harness check fails where `claude` isn't installed (CI): the
    // config is written either way.
    let out = env.atelier(&env.cwd(), &args).json();
    let config = env.root.join("xdg").join("atelier").join("config.toml");
    let text = std::fs::read_to_string(&config).unwrap();
    assert!(text.contains("machine_id = \"from-setup\""), "{text}");
    // Where it found the tools, for shells whose PATH lacks them.
    assert!(text.contains("tool_dirs = ["), "{text}");
    assert!(text.contains("harness = \"claude-code-default\""), "{text}");
    let checks = out["checks"].as_array().unwrap();
    let detail = |name: &str| {
        checks
            .iter()
            .find(|c| c["area"] == "config" && c["name"] == name)
            .map(|c| c["detail"].as_str().unwrap().to_owned())
    };
    assert!(detail("config.toml").unwrap().ends_with("written"), "{out}");
    assert_eq!(detail("jobs.model").as_deref(), Some("haiku"));
    for tool in ["jj", "git", "mise", "ledger", "issues", "gates"] {
        assert!(
            checks
                .iter()
                .any(|c| c["area"] == "tools" && c["name"] == tool && c["level"] == "ok"),
            "{tool}: {out}"
        );
    }

    let again = env.atelier(&env.cwd(), &args).json();
    let unchanged = again["checks"].as_array().unwrap().iter().any(|c| {
        c["name"] == "config.toml" && c["detail"].as_str().unwrap().ends_with("unchanged")
    });
    assert!(unchanged, "{again}");

    // With a git user, init makes the git-bug identity from it.
    std::fs::write(
        env.root.join("gitconfig"),
        "[user]\n\tname = Setup Test\n\temail = setup@example.invalid\n",
    )
    .unwrap();
    let dir = env.root.join("proj");
    let repo = dir.to_str().unwrap();
    let plan = env.ok(&env.cwd(), &["init", "--repo", repo, "--stack", "none"])["init"].clone();
    let issues = plan["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "issues")
        .unwrap()
        .clone();
    assert_eq!(issues["status"], "applied", "{plan}");
    assert!(
        issues["detail"]
            .as_str()
            .unwrap()
            .starts_with("created git-bug identity: Setup Test"),
        "{issues}"
    );
    // The default harness is set, so the next steps start with an issue.
    assert_eq!(
        plan["next"][0].as_str().unwrap().split(' ').next(),
        Some("issues")
    );
    let ledger = plan["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "ledger")
        .unwrap()
        .clone();
    assert_eq!(ledger["status"], "applied", "{plan}");
    let status = env.tool(sibling("ledger").to_str().unwrap(), &dir, &["status"]);
    assert!(status.contains("from-setup"), "{status}");
}

#[test]
fn init_new_none() {
    new_project("none", &[], "AGENTS.md");
}

#[test]
fn init_twice_is_a_no_op() {
    let Some(env) = setup("twice", &core_and(&[])) else {
        return;
    };
    let dir = env.root.join("proj");
    env.init(&dir, &["--stack", "none"]);
    // ADR 0038: LF everywhere, long paths on Windows.
    let attrs = std::fs::read_to_string(dir.join(".gitattributes")).unwrap();
    assert!(attrs.contains("* text=auto eol=lf"), "{attrs}");
    for f in [
        "AGENTS.md",
        ".gitignore",
        ".gitattributes",
        ".atelier/project.toml",
    ] {
        let bytes = std::fs::read(dir.join(f)).unwrap();
        assert!(!bytes.contains(&b'\r'), "CR in {f}");
    }
    if cfg!(windows) {
        let v = env.tool("git", &dir, &["config", "--get", "core.longpaths"]);
        assert_eq!(v.trim(), "true");
    }
    let before = env.tool(
        "jj",
        &dir,
        &["log", "--no-graph", "-r", "@-", "-T", "commit_id"],
    );
    let log_before = std::fs::read_to_string(dir.join(".atelier/init.log")).unwrap();

    let plan = env.init(&dir, &[]);
    assert_eq!(plan["mode"], "reinit");
    for s in plan["steps"].as_array().unwrap() {
        assert!(
            ["already-done", "skipped", "warning"].contains(&s["status"].as_str().unwrap()),
            "second run did something: {s}"
        );
    }
    let after = env.tool(
        "jj",
        &dir,
        &["log", "--no-graph", "-r", "@-", "-T", "commit_id"],
    );
    assert_eq!(before, after, "a new change was made");
    assert!(env.changed(&dir, "@").is_empty());
    let log_after = std::fs::read_to_string(dir.join(".atelier/init.log")).unwrap();
    assert_eq!(log_before, log_after);
}

/// `init` gives jj the git identity when jj has none, and a size limit for
/// new files; the setup change is authored by that identity; a second run
/// changes nothing.
#[test]
fn init_copies_the_git_identity_to_jj() {
    let Some(env) = setup("jj-identity", &core_and(&[])) else {
        return;
    };
    std::fs::write(
        env.root.join("gitconfig"),
        "[user]\n\tname = Git Person\n\temail = git@example.invalid\n",
    )
    .unwrap();
    let dir = env.root.join("proj");
    let init = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_atelier"));
        env.env(&mut cmd);
        let out = cmd
            .env_remove("JJ_USER")
            .env_remove("JJ_EMAIL")
            .args(["--json", "init", "--repo", dir.to_str().unwrap()])
            .args(["--machine-id", MACHINE, "--stack", "none"])
            .current_dir(env.cwd())
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(
            out.status.success(),
            "{text}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_str::<Value>(&text).unwrap()["init"].clone()
    };
    let plan = init();
    for id in [
        "jj user.name",
        "jj user.email",
        "jj snapshot.max-new-file-size",
    ] {
        assert_eq!(step(&plan, id)["status"], "applied", "{id}: {plan:#}");
    }
    let repo_config = env.tool(
        "jj",
        &dir,
        &["config", "list", "--repo", "--include-overridden"],
    );
    assert!(
        repo_config.contains("name = \"Git Person\""),
        "{repo_config}"
    );
    assert!(
        repo_config.contains("email = \"git@example.invalid\""),
        "{repo_config}"
    );
    assert!(
        repo_config.contains("max-new-file-size = \"10MiB\""),
        "{repo_config}"
    );
    let mut cmd = Command::new(program("jj"));
    env.env(&mut cmd);
    let out = cmd
        .env_remove("JJ_USER")
        .env_remove("JJ_EMAIL")
        .args(["log", "--no-graph", "-r", "@-", "-T", "author.email()"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "git@example.invalid");

    let again = init();
    for id in [
        "jj user.name",
        "jj user.email",
        "jj snapshot.max-new-file-size",
    ] {
        assert_eq!(
            step(&again, id)["status"],
            "already-done",
            "{id}: {again:#}"
        );
    }
}

#[test]
fn init_adopts_an_existing_project() {
    let Some(env) = setup("adopt", &core_and(&[])) else {
        return;
    };
    let dir = env.root.join("proj");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    let cargo = "[package]\nname = \"proj\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";
    std::fs::write(dir.join("Cargo.toml"), cargo).unwrap();
    std::fs::write(dir.join("src/main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(dir.join("AGENTS.md"), "# my own rules\n").unwrap();
    std::fs::write(dir.join(".gitignore"), "/target\n").unwrap();

    // No --stack: detected from Cargo.toml.
    let plan = env.init(&dir, &[]);
    assert_eq!(plan["mode"], "adopt");
    assert_eq!(plan["stack"], "rust");
    assert_eq!(step(&plan, "stack init")["status"], "skipped");

    // The user's files are kept; atelier's version goes next to them.
    assert_eq!(
        std::fs::read_to_string(dir.join("Cargo.toml")).unwrap(),
        cargo
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("AGENTS.md")).unwrap(),
        "# my own rules\n"
    );
    assert!(dir.join("AGENTS.md.atelier-new").exists());
    assert_eq!(
        plan["sidecars"],
        serde_json::json!(["AGENTS.md.atelier-new"])
    );
    let ignore = std::fs::read_to_string(dir.join(".gitignore")).unwrap();
    assert!(ignore.starts_with("/target\n") && ignore.contains("mise.local.toml"));
    assert_eq!(ignore.matches("/target").count(), 1, "{ignore}");

    // The change holds only what atelier wrote.
    let committed = env.changed(&dir, "@-");
    for p in [
        "mise.toml",
        ".gitignore",
        "CLAUDE.md",
        ".atelier/project.toml",
    ] {
        assert!(committed.iter().any(|c| c == p), "{p} not in {committed:?}");
    }
    for p in [
        "Cargo.toml",
        "src/main.rs",
        "AGENTS.md",
        "AGENTS.md.atelier-new",
    ] {
        assert!(!committed.iter().any(|c| c == p), "{p} in {committed:?}");
    }
    let pending = env.changed(&dir, "@");
    assert!(pending.iter().any(|c| c == "src/main.rs"), "{pending:?}");
}

#[test]
fn sync_against_a_bare_repository() {
    let Some(env) = setup("sync", &core_and(&[])) else {
        return;
    };
    let dir = env.root.join("proj");
    env.init(&dir, &["--stack", "none"]);
    env.tool(
        "git-bug",
        &dir,
        &[
            "user",
            "new",
            "--non-interactive",
            "-n",
            "Test",
            "-e",
            "test@example.invalid",
        ],
    );
    let remote = env.root.join("remote.git");
    env.tool(
        "git",
        &env.root,
        &["init", "-q", "--bare", remote.to_str().unwrap()],
    );
    env.tool(
        "jj",
        &dir,
        &["git", "remote", "add", "origin", remote.to_str().unwrap()],
    );
    let repo = dir.to_str().unwrap();
    let refs = || env.tool("git", &remote, &["for-each-ref", "--format=%(refname)"]);

    // --no-push: fetch, pull (skipped: empty remote) and ledger sync only.
    let doc = env.ok(&env.cwd(), &["sync", "--repo", repo, "--no-push"]);
    let status: Vec<&str> = doc["sync"]["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["status"].as_str().unwrap())
        .collect();
    assert_eq!(
        status,
        ["applied", "skipped", "applied", "skipped", "skipped"]
    );
    let after_no_push = refs();
    // ledger sync always pushes the ledger refs (docs/atelier-spec.md §6).
    assert!(after_no_push.contains("refs/ledger/"), "{after_no_push}");
    assert!(!after_no_push.contains("refs/heads/"), "{after_no_push}");
    assert!(
        !after_no_push.contains("refs/identities/"),
        "{after_no_push}"
    );

    // An untracked bookmark (`main`, which init created) is reported with
    // the command that tracks it.
    let doc = env.ok(&env.cwd(), &["sync", "--repo", repo]);
    let warnings = doc["sync"]["warnings"].to_string();
    assert!(
        warnings.contains("jj bookmark track main --remote origin"),
        "{warnings}"
    );
    assert!(refs().contains("refs/identities/"));
    assert!(!refs().contains("refs/heads/main"));

    env.tool(
        "jj",
        &dir,
        &["bookmark", "track", "main", "--remote", "origin"],
    );
    let doc = env.ok(&env.cwd(), &["sync", "--repo", repo]);
    assert!(
        doc["sync"]["steps"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["status"] == "applied"),
        "{doc:#}"
    );
    assert!(refs().contains("refs/heads/main"));
}

#[test]
fn sync_outside_a_repository_fails() {
    let Some(env) = setup("sync-no-repo", &[]) else {
        return;
    };
    let r = env.atelier(&env.cwd(), &["sync"]);
    assert_eq!(r.code, 4, "{}", r.stdout);
    assert_eq!(r.json()["error"]["kind"], "not-a-repo");

    // Not a terminal, no flag: compact, the error as one tab-separated line.
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_atelier"));
    env.env(&mut cmd);
    let out = cmd.arg("sync").current_dir(env.cwd()).output().unwrap();
    assert_eq!(out.status.code(), Some(4));
    assert!(out.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(stderr.lines().count(), 1, "{stderr}");
    assert!(stderr.starts_with("error\tnot-a-repo\t"), "{stderr}");
}

#[test]
fn doctor_reports_a_missing_tool() {
    let Some(env) = setup("doctor-missing", &[]) else {
        return;
    };
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_atelier"));
    env.env(&mut cmd);
    let out = cmd
        .args(["--json", "doctor"])
        .current_dir(env.cwd())
        .env("ATELIER_GITLEAKS", env.root.join("no-such-gitleaks"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    let check = doc["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "gitleaks")
        .unwrap();
    assert_eq!(check["level"], "error", "{check}");
    assert!(
        !check["fix"].as_str().unwrap_or_default().is_empty(),
        "{check}"
    );

    // "This machine" (ADR 0038): the OS, the process capabilities, and
    // where each tool resolves.
    let system: Vec<&Value> = doc["checks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["area"] == "system")
        .collect();
    let level = |name: &str| {
        system
            .iter()
            .find(|c| c["name"] == name)
            .map(|c| c["level"].as_str().unwrap().to_owned())
    };
    assert_eq!(level("os").as_deref(), Some("ok"));
    for cap in ["detach", "cancel", "process trees"] {
        assert_eq!(level(cap).as_deref(), Some("ok"), "{cap}: {system:?}");
    }
    assert_eq!(
        level("sandbox claude-code-default").as_deref(),
        Some("warn")
    );
    assert_eq!(level("which gitleaks").as_deref(), Some("error"));
    assert!(
        system
            .iter()
            .any(|c| c["name"].as_str().unwrap().starts_with("long paths"))
    );
}

/// Copy the built-in profile `stack` into the user profile directory.
fn user_profile(env: &Env, stack: &str) -> PathBuf {
    fn copy(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for e in std::fs::read_dir(from).unwrap() {
            let e = e.unwrap();
            if e.path().is_dir() {
                copy(&e.path(), &to.join(e.file_name()));
            } else {
                std::fs::copy(e.path(), to.join(e.file_name())).unwrap();
            }
        }
    }
    let from = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../templates/stacks")
        .join(stack);
    let to = env.root.join("xdg/atelier/stacks").join(stack);
    copy(&from, &to);
    to
}

#[test]
fn doctor_reports_a_broken_profile_flag() {
    let Some(env) = setup(
        "doctor-flag",
        &[("mise", "--version"), ("cargo", "--version")],
    ) else {
        return;
    };
    let profile = user_profile(&env, "rust");
    let toml = std::fs::read_to_string(profile.join("profile.toml")).unwrap();
    let broken = toml.replace("\"--vcs\", \"none\"", "\"--no-such-flag\"");
    assert_ne!(toml, broken);
    std::fs::write(profile.join("profile.toml"), broken).unwrap();

    let r = env.atelier(&env.cwd(), &["doctor", "--profiles"]);
    assert_eq!(r.code, 1, "{}\n{}", r.stdout, r.stderr);
    let doc = r.json();
    let check = doc["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "rust init flags")
        .unwrap();
    assert_eq!(check["level"], "error", "{check}");
    assert!(
        check["detail"].as_str().unwrap().contains("--no-such-flag"),
        "{check}"
    );
}

#[test]
fn an_invalid_user_profile_is_refused() {
    let Some(env) = setup("bad-profile", &[]) else {
        return;
    };
    let profile = user_profile(&env, "none");
    let toml = std::fs::read_to_string(profile.join("profile.toml")).unwrap();
    std::fs::write(
        profile.join("profile.toml"),
        format!("{toml}colour = \"blue\"\n"),
    )
    .unwrap();
    let r = env.atelier(&env.cwd(), &["doctor", "--profiles"]);
    assert_eq!(r.code, 5, "{}\n{}", r.stdout, r.stderr);
    assert_eq!(r.json()["error"]["kind"], "invalid-profile");
}
