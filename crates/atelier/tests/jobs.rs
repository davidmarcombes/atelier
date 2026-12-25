//! End-to-end tests of `atelier run` and the job commands, on throwaway jj
//! repositories under `<system temp>/atelier-it/jobs-<test>/`, with a fake
//! agent and fake gates (`examples/fake_agent.rs`, `examples/fake_gates.rs`);
//! one test runs the real `gates` with its `fake_gate` example.
//!
//! Needs jj, git and git-bug (`ATELIER_<TOOL>` or `PATH`, as atelier finds
//! them) and the workspace's `ledger` and `issues` binaries next to
//! `atelier` (`cargo test --workspace`). A test whose tools are missing
//! prints `SKIPPED` and returns.

#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde_json::Value;

fn program(name: &str) -> String {
    let mut vars = vec![format!("ATELIER_{}", name.to_uppercase().replace('-', "_"))];
    if name == "git-bug" {
        vars.push("ISSUES_GIT_BUG".into());
    }
    vars.iter()
        .find_map(|v| std::env::var(v).ok().filter(|p| !p.is_empty()))
        .unwrap_or_else(|| name.to_owned())
}

fn bin_dir() -> PathBuf {
    Path::new(env!("CARGO_BIN_EXE_atelier"))
        .parent()
        .unwrap()
        .to_path_buf()
}

fn sibling(name: &str) -> PathBuf {
    bin_dir().join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

/// `examples/<name>`, built on first use if `cargo test` didn't build it.
fn example(name: &str) -> PathBuf {
    static BUILT: OnceLock<bool> = OnceLock::new();
    let path = bin_dir()
        .join("examples")
        .join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    if !path.exists() {
        BUILT.get_or_init(|| {
            let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
            Command::new(cargo)
                .args(["build", "-p", "atelier", "--examples", "--quiet"])
                .status()
                .is_ok_and(|s| s.success())
        });
    }
    assert!(path.exists(), "{} is missing", path.display());
    path
}

/// The workspace's real `gates` binary and its `fake_gate` example, built
/// on first use if `cargo test` didn't build them.
fn real_gates() -> (PathBuf, String) {
    static BUILT: OnceLock<bool> = OnceLock::new();
    let gates = sibling("gates");
    let fake = bin_dir()
        .join("examples")
        .join(format!("fake_gate{}", std::env::consts::EXE_SUFFIX));
    if !gates.exists() || !fake.exists() {
        BUILT.get_or_init(|| {
            let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
            Command::new(cargo)
                .args(["build", "-p", "gates", "--bins", "--examples", "--quiet"])
                .status()
                .is_ok_and(|s| s.success())
        });
    }
    assert!(
        gates.exists() && fake.exists(),
        "gates or fake_gate is missing"
    );
    (gates, fake.display().to_string().replace('\\', "/"))
}

struct Env {
    root: PathBuf,
    repo: PathBuf,
    issue: String,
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

fn runs(name: &str, arg: &str) -> bool {
    Command::new(program(name))
        .arg(arg)
        .output()
        .is_ok_and(|o| o.status.success())
}

const FAKE_PROFILE: &str = r#"name = "fake"
agent = "fake-agent"
version_cmd = ["AGENT", "--version"]
argv = ["AGENT", "{job_id}", "{private_paths}"]
private_path_args = ["deny:{path}", "posix:{posix_path}"]
stdin = "{prompt_file}"
cwd = "{workspace}"
env = { FAKE_JOB = "{job_id}" }
timeout_s = TIMEOUT
default_model = "fake-model"
usage = "claude-code-json"
sandbox = { wrap = [] }
"#;

/// A repository with `main`, an initialised ledger, a git-bug identity, one
/// issue, and a `fake` harness (user profile) with `timeout_s`.
fn setup(name: &str, timeout_s: u64) -> Option<Env> {
    let mut missing: Vec<String> = [
        ("jj", "--version"),
        ("git", "--version"),
        ("git-bug", "version"),
    ]
    .iter()
    .filter(|(t, a)| !runs(t, a))
    .map(|(t, _)| (*t).to_owned())
    .collect();
    for b in ["ledger", "issues"] {
        if !sibling(b).exists() {
            missing.push(format!("{b} (cargo build --workspace)"));
        }
    }
    if !missing.is_empty() {
        eprintln!("SKIPPED {name}: missing {}", missing.join(", "));
        return None;
    }
    let root = std::env::temp_dir()
        .join("atelier-it")
        .join(format!("jobs-{name}"));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("xdg/atelier/harnesses")).unwrap();
    std::fs::write(root.join("gitconfig"), "").unwrap();
    std::fs::write(root.join("jjconfig.toml"), "").unwrap();
    let agent = example("fake_agent")
        .display()
        .to_string()
        .replace('\\', "/");
    std::fs::write(
        root.join("xdg/atelier/harnesses/fake.toml"),
        FAKE_PROFILE
            .replace("AGENT", &agent)
            .replace("TIMEOUT", &timeout_s.to_string()),
    )
    .unwrap();
    let mut env = Env {
        repo: root.join("shop"),
        root,
        issue: String::new(),
    };
    env.tool("jj", &env.root, &["git", "init", "--colocate", "shop"]);
    std::fs::write(env.repo.join("README.md"), "shop\n").unwrap();
    env.tool("jj", &env.repo, &["commit", "-m", "base"]);
    env.tool("jj", &env.repo, &["bookmark", "create", "main", "-r", "@-"]);
    env.tool(
        sibling("ledger").to_str().unwrap(),
        &env.repo,
        &["init", "--machine", "it-1"],
    );
    env.tool(
        "git-bug",
        &env.repo,
        &[
            "user",
            "new",
            "--non-interactive",
            "-n",
            "Test Agent",
            "-e",
            "agent@example.invalid",
        ],
    );
    let out = env.tool(
        sibling("issues").to_str().unwrap(),
        &env.repo,
        &[
            "--json",
            "new",
            "Parser drops the last line",
            "--type",
            "bug",
            "--prio",
            "1",
            "--body",
            "Input `a\\nb` gives `a`.\n\n- [ ] the last line is kept\n- [ ] a test covers it\n",
        ],
    );
    let doc: Value = serde_json::from_str(&out).unwrap();
    env.issue = doc["issue"]["short"]
        .as_str()
        .or_else(|| doc["issue"]["id"].as_str())
        .unwrap()
        .chars()
        .take(7)
        .collect();
    Some(env)
}

impl Env {
    fn env(&self, cmd: &mut Command) {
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
            .env("ATELIER_GATES", example("fake_gates"))
            .env_remove("FAKE_AGENT_MODE")
            .env_remove("FAKE_AGENT_SHOW")
            .env_remove("CARGO_TARGET_DIR")
            .env_remove("FAKE_AGENT_FILE")
            .env_remove("FAKE_GATES_MODE");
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

    /// `atelier <args>` in the repository, with extra environment.
    fn atelier(&self, args: &[&str], vars: &[(&str, &str)]) -> Run {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_atelier"));
        self.env(&mut cmd);
        cmd.envs(vars.iter().copied());
        let out = cmd.args(args).current_dir(&self.repo).output().unwrap();
        Run {
            code: out.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        }
    }

    /// `atelier --json run <issue> --harness fake <extra>`.
    fn run(&self, extra: &[&str], vars: &[(&str, &str)]) -> (i32, Value) {
        let mut args = vec!["--json", "run", self.issue.as_str(), "--harness", "fake"];
        args.extend_from_slice(extra);
        let r = self.atelier(&args, vars);
        let doc = r.json();
        assert!(
            doc.get("result").is_some() || doc.get("job").is_some(),
            "{}\n{}",
            r.stdout,
            r.stderr
        );
        (r.code, doc)
    }

    fn runtime(&self) -> PathBuf {
        self.repo.join(".git/atelier/runtime")
    }

    fn job_file(&self, id: &str, name: &str) -> PathBuf {
        self.runtime().join("jobs").join(id).join(name)
    }

    fn doing(&self) -> bool {
        let out = self.tool(
            sibling("issues").to_str().unwrap(),
            &self.repo,
            &["--json", "show", &self.issue],
        );
        let doc: Value = serde_json::from_str(&out).unwrap();
        doc["doing"]
            .as_bool()
            .or_else(|| doc["issue"]["doing"].as_bool())
            .unwrap()
    }

    fn ledger_json(&self, args: &[&str]) -> Value {
        let mut a = vec!["--json"];
        a.extend_from_slice(args);
        serde_json::from_str(&self.tool(sibling("ledger").to_str().unwrap(), &self.repo, &a))
            .unwrap()
    }
}

fn alive(pid: u64) -> bool {
    if cfg!(windows) {
        let out = Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).contains(&pid.to_string())
    } else {
        Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .is_ok_and(|s| s.success())
    }
}

fn wait_until(what: &str, secs: u64, mut f: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < until {
        if f() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("timed out waiting for {what}");
}

#[test]
#[allow(clippy::too_many_lines)] // one scenario, checked end to end
fn a_successful_job_is_recorded_gated_and_cleaned_up() {
    let Some(env) = setup("success", 60) else {
        return;
    };
    let (code, doc) = env.run(&[], &[]);
    let r = &doc["result"];
    assert_eq!(code, 0, "{doc:#}");
    assert_eq!(r["outcome"], "gates-passed");
    assert_eq!(r["stage"], "review");
    assert_eq!(r["review"]["mode"], "human", "no review.toml: human");
    assert_eq!(r["review"]["landed"], false);
    assert_eq!(r["harness"], "fake-agent@1.2.3/fake");
    assert_eq!(r["model"], "fake-model-1", "the model the agent reported");
    assert_eq!(r["usage"]["tokens_in"], 120);
    assert_eq!(r["usage"]["tokens_cached"], 1000);
    assert_eq!(r["usage"]["tokens_out"], 50);
    assert_eq!(r["usage"]["turns"], 3);
    assert_eq!(r["gates"]["passed"], true);
    assert_eq!(r["workspace"]["kept"], false);
    assert!(
        doc["warnings"][0]
            .as_str()
            .unwrap()
            .contains("NOT sandboxed")
    );
    let id = r["job"].as_str().unwrap();
    let tree = r["candidate"]["tree"].as_str().unwrap();
    let ws_stored = r["workspace"]["path"].as_str().unwrap();
    assert!(
        ws_stored.starts_with("../") && !ws_stored.contains('\\'),
        "stored relative to the repo, with /: {ws_stored}"
    );
    let ws = env.repo.join(ws_stored);
    assert!(!ws.exists(), "workspace removed");
    assert!(!env.doing(), "issues stop ran");
    let issue = env.issue_json();
    assert_eq!(
        issue["review"]
            .as_bool()
            .or_else(|| issue["issue"]["review"].as_bool()),
        Some(true),
        "the issue waits for review: {issue:#}"
    );

    // The prompt went to the agent on stdin; the ledger has everything.
    let prompt = std::fs::read_to_string(env.job_file(id, "prompt.md")).unwrap();
    assert!(prompt.contains("Parser drops the last line"), "{prompt}");
    let log = std::fs::read_to_string(env.job_file(id, "out.log")).unwrap();
    assert!(
        log.contains(&format!("prompt of {} bytes", prompt.len())),
        "{log}"
    );
    let show = env.ledger_json(&["show", tree]);
    assert_eq!(show["state"], "recorded", "{show:#}");
    assert_eq!(show["groups"][0], format!("bug:{}", env.issue));
    let meta = &show["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["op"] == "record")
        .unwrap()["meta"];
    assert_eq!(meta["harness"], "fake-agent@1.2.3/fake");
    assert_eq!(meta["tokens_in"], "120");
    assert_eq!(meta["cost_usd"], "0.5");
    assert_eq!(meta["job"], id);
    assert!(
        meta["prompt"]["blob"].is_string(),
        "prompt stored as a blob"
    );
    assert!(meta["base"].as_str().unwrap().len() >= 40);
    assert!(
        show["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["op"] == "attest")
    );

    // Runtime files.
    let job: Value =
        serde_json::from_str(&std::fs::read_to_string(env.job_file(id, "job.json")).unwrap())
            .unwrap();
    assert_eq!(job["status"], "finished");
    let stages: Vec<&str> = job["stages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["stage"].as_str().unwrap())
        .collect();
    assert_eq!(
        stages,
        [
            "prepare", "prompt", "agent", "snapshot", "record", "gating", "review", "finish"
        ]
    );
    let events = std::fs::read_to_string(env.runtime().join("events.jsonl")).unwrap();
    assert!(
        events
            .lines()
            .any(|l| l.contains("\"job-finished\"") && l.contains("gates-passed"))
    );
    assert!(env.runtime().join("state.json").is_file());

    // The job commands see it.
    let r = env.atelier(&["jobs", "--all"], &[]);
    assert_eq!(r.code, 0);
    let line: Vec<&str> = r.stdout.lines().next().unwrap().split('\t').collect();
    assert_eq!(line[0], id);
    assert_eq!(line[6], "gates-passed");
    let r = env.atelier(&["status"], &[]);
    assert!(r.stdout.lines().count() <= 15, "{}", r.stdout);
    assert!(
        r.stdout
            .contains(&format!("result\t{id}\t{}\tgates-passed", env.issue)),
        "{}",
        r.stdout
    );
    let r = env.atelier(&["wait", id], &[]);
    assert_eq!(r.code, 0);
    assert!(
        r.stdout
            .starts_with(&format!("{id}\tgates-passed\treview\t")),
        "{}",
        r.stdout
    );
    let r = env.atelier(&["logs", &id[16..], "--tail", "1"], &[]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(r.stdout.lines().count(), 1);
}

/// `.atelier/project.toml` for a project of stack `stack`, plus `extra`.
fn project_toml(env: &Env, stack: &str, extra: &str) {
    std::fs::create_dir_all(env.repo.join(".atelier")).unwrap();
    std::fs::write(
        env.repo.join(".atelier/project.toml"),
        format!(
            "version = 1\nstack = \"{stack}\"\natelier_version = \"0.1.0\"\n\
             initialized = \"2026-12-25\"\n{extra}\n[profile]\nsource = \"builtin\"\n\
             hash = \"sha256:00\"\n"
        ),
    )
    .unwrap();
}

/// The rust stack's jobs share a `CARGO_TARGET_DIR` under the project's
/// cache directory, the project adds its own variables, an inherited
/// variable wins, and the unsandboxed warning is shown once.
#[test]
fn jobs_share_a_build_cache_and_warn_once() {
    let Some(env) = setup("jobenv", 60) else {
        return;
    };
    project_toml(
        &env,
        "rust",
        "\n[jobs]\nenv = { SHARED = \"{cache}/shared\" }\n",
    );
    let show = ("FAKE_AGENT_SHOW", "CARGO_TARGET_DIR,SHARED");
    // Gates fail, so the issue is free for the next job.
    let (code, doc) = env.run(&[], &[show, ("FAKE_GATES_MODE", "fail")]);
    assert_eq!(code, 7, "{doc:#}");
    let warnings = doc["warnings"].as_array().unwrap();
    assert!(
        warnings
            .iter()
            .any(|w| w.as_str().unwrap().contains("NOT sandboxed")),
        "{doc:#}"
    );
    let id = doc["result"]["job"].as_str().unwrap();
    let log = std::fs::read_to_string(env.job_file(id, "out.log")).unwrap();
    let cache = env.repo.join(".git/atelier/cache");
    let cache = cache.display().to_string().replace('\\', "/");
    assert!(
        log.contains(&format!("CARGO_TARGET_DIR={cache}/cargo-target")),
        "{log}"
    );
    assert!(log.contains(&format!("SHARED={cache}/shared")), "{log}");
    let job = job_json(&env, id);
    assert_eq!(job["env"]["SHARED"], format!("{cache}/shared"), "{job:#}");

    let (code, doc) = env.run(
        &[],
        &[
            show,
            ("FAKE_GATES_MODE", "fail"),
            ("CARGO_TARGET_DIR", "/elsewhere"),
        ],
    );
    assert_eq!(code, 7, "{doc:#}");
    assert_eq!(
        doc["warnings"],
        serde_json::json!([]),
        "shown once: {doc:#}"
    );
    let id = doc["result"]["job"].as_str().unwrap();
    let log = std::fs::read_to_string(env.job_file(id, "out.log")).unwrap();
    assert!(log.contains("CARGO_TARGET_DIR=/elsewhere"), "{log}");
    assert!(job_json(&env, id)["env"].get("CARGO_TARGET_DIR").is_none());
    // Every job still logs it.
    let events = std::fs::read_to_string(env.runtime().join("events.jsonl")).unwrap();
    assert_eq!(events.matches("\"unsandboxed\"").count(), 2, "{events}");
}

/// The project's private paths reach the agent as its profile's deny
/// arguments; a profile that can't deny them is refused.
#[test]
fn private_paths_are_denied_to_the_agent() {
    let Some(env) = setup("private", 60) else {
        return;
    };
    let slashed = |p: &Path| p.display().to_string().replace('\\', "/");
    let secret = env.root.join("family tree");
    std::fs::create_dir_all(&secret).unwrap();
    let home = env.root.join("home");
    project_toml(
        &env,
        "none",
        &format!("private_paths = ['{}', \"~/notes\"]", secret.display()),
    );
    let home_s = home.to_str().unwrap();
    let vars = [
        ("HOME", home_s),
        ("USERPROFILE", home_s),
        ("FAKE_GATES_MODE", "fail"),
    ];
    let (code, doc) = env.run(&[], &vars);
    assert_eq!(code, 7, "{doc:#}");
    let id = doc["result"]["job"].as_str().unwrap();
    let log = std::fs::read_to_string(env.job_file(id, "out.log")).unwrap();
    let notes = slashed(&home.join("notes"));
    for arg in [
        format!("deny:{}", slashed(&secret)),
        format!("deny:{notes}"),
    ] {
        assert!(log.contains(&format!("\"{arg}\"")), "{arg} not in {log}");
    }
    assert!(log.contains("\"posix:/"), "{log}");
    let job = job_json(&env, id);
    assert_eq!(job["private_paths"].as_array().unwrap().len(), 2, "{job:#}");

    std::fs::write(
        env.root.join("xdg/atelier/harnesses/plain.toml"),
        std::fs::read_to_string(env.root.join("xdg/atelier/harnesses/fake.toml"))
            .unwrap()
            .replace("name = \"fake\"", "name = \"plain\"")
            .replace(", \"{private_paths}\"", "")
            .replace(
                "private_path_args = [\"deny:{path}\", \"posix:{posix_path}\"]\n",
                "",
            ),
    )
    .unwrap();
    let r = env.atelier(&["--json", "run", &env.issue, "--harness", "plain"], &vars);
    assert_ne!(r.code, 0, "{}", r.stdout);
    let err = &r.json()["error"];
    assert_eq!(err["kind"], "invalid-harness", "{err}");
    assert!(
        err["message"].as_str().unwrap().contains("private_paths"),
        "{err}"
    );
}

#[test]
fn gate_failures_no_change_and_agent_failures() {
    let Some(env) = setup("outcomes", 60) else {
        return;
    };
    let (code, doc) = env.run(&[], &[("FAKE_GATES_MODE", "fail")]);
    assert_eq!(
        (code, doc["result"]["outcome"].as_str()),
        (7, Some("gates-failed")),
        "{doc:#}"
    );
    assert_eq!(doc["result"]["gates"]["failed"][0], "test");
    assert_eq!(doc["result"]["workspace"]["kept"], false);

    let (code, doc) = env.run(&[], &[("FAKE_AGENT_MODE", "nochange")]);
    assert_eq!(
        (code, doc["result"]["outcome"].as_str()),
        (8, Some("no-change")),
        "{doc:#}"
    );
    assert!(doc["result"]["candidate"].is_null());
    assert_eq!(doc["result"]["stage"], "snapshot");

    let (code, doc) = env.run(&[], &[("FAKE_AGENT_MODE", "fail")]);
    let r = &doc["result"];
    assert_eq!(
        (code, r["outcome"].as_str()),
        (9, Some("failed")),
        "{doc:#}"
    );
    assert_eq!(r["stage"], "agent");
    assert_eq!(r["reason"], "agent exited with code 1");
    assert!(r["usage"]["tokens_in"].is_null(), "unknown, not zero");
    assert_eq!(r["usage"]["cost_usd"], 0.01);
    assert_eq!(
        r["workspace"]["kept"], true,
        "failed jobs keep their workspace"
    );
    let kept = env.repo.join(r["workspace"]["path"].as_str().unwrap());
    assert!(kept.is_dir());
    assert!(!env.doing());
    // A kept workspace stays as long as its job does.
    let c = env.atelier(&["jobs", "clean", "--older-than", "1h"], &[]);
    assert_eq!(c.code, 0, "{}", c.stderr);
    assert!(kept.is_dir(), "clean removed a young job's workspace");

    let (code, doc) = env.run(&[], &[("FAKE_GATES_MODE", "error")]);
    assert_eq!(code, 9, "{doc:#}");
    assert_eq!(doc["result"]["stage"], "gating");
    assert!(
        doc["result"]["reason"]
            .as_str()
            .unwrap()
            .contains("gates error (exit 3)")
    );

    let missing = env.root.join("no-such-gates");
    let (code, doc) = env.run(&[], &[("ATELIER_GATES", missing.to_str().unwrap())]);
    assert_eq!(code, 9);
    assert!(
        doc["result"]["reason"]
            .as_str()
            .unwrap()
            .contains("`gates` is not installed"),
        "{doc:#}"
    );

    let (code, doc) = env.run(&[], &[("FAKE_GATES_MODE", "optional-fail")]);
    assert_eq!(code, 0, "an optional gate doesn't fail the job: {doc:#}");
    assert_eq!(doc["result"]["gates"]["failed"][0], "lint");

    // Its issue now waits for a decision: no other job on it.
    let r = env.atelier(&["--json", "run", &env.issue, "--harness", "fake"], &[]);
    assert_eq!(r.code, 11, "{}", r.stdout);
    assert_eq!(r.json()["error"]["kind"], "issue-busy");

    // Only the jobs that produced a change recorded a candidate.
    let log = env.ledger_json(&["log", "--group", &format!("bug:{}", env.issue)]);
    let records = log["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["op"] == "record")
        .count();
    assert_eq!(records, 4, "{log:#}");

    // Bad requests fail before a job exists.
    let r = env.atelier(&["run", &env.issue, "--harness", "nope"], &[]);
    assert_eq!(r.code, 5);
    assert!(
        r.stderr.starts_with("error\tunknown-harness\t"),
        "{}",
        r.stderr
    );
    let r = env.atelier(&["run", &env.issue], &[]);
    assert_eq!(r.code, 5, "no harness given or configured");
    // The user config's harness is the last default (`atelier setup`).
    let config = env.root.join("xdg").join("atelier").join("config.toml");
    std::fs::write(&config, "[jobs]\nharness = \"from-config\"\n").unwrap();
    let r = env.atelier(&["run", &env.issue], &[]);
    assert_eq!(r.code, 5);
    assert!(r.stderr.contains("`from-config`"), "{}", r.stderr);
    std::fs::remove_file(&config).unwrap();
}

#[test]
fn a_timeout_kills_the_agent_and_its_children() {
    let Some(env) = setup("timeout", 2) else {
        return;
    };
    let pids = env.root.join("pids");
    // The user config's model goes with its harness (atelier setup).
    std::fs::write(
        env.root.join("xdg/atelier/config.toml"),
        "[jobs]\nharness = \"fake\"\nmodel = \"from-config\"\n",
    )
    .unwrap();
    let start = Instant::now();
    let (code, doc) = env.run(
        &[],
        &[
            ("FAKE_AGENT_MODE", "sleep"),
            ("FAKE_AGENT_SLEEP", "120"),
            ("FAKE_AGENT_PIDS", pids.to_str().unwrap()),
        ],
    );
    assert!(
        start.elapsed() < Duration::from_secs(60),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(code, 9, "{doc:#}");
    assert_eq!(doc["result"]["stage"], "agent");
    assert_eq!(doc["result"]["reason"], "agent timed out after 2s");
    assert_eq!(doc["result"]["model"], "from-config", "{doc:#}");
    let text = std::fs::read_to_string(&pids).unwrap();
    for pid in text.split_whitespace() {
        let pid: u64 = pid.parse().unwrap();
        wait_until("the agent's processes to die", 10, || !alive(pid));
    }
}

#[test]
fn lost_jobs_are_reported_and_cleaned() {
    let Some(env) = setup("lost", 60) else {
        return;
    };
    // A finished job, turned back into "running" with no process behind it.
    let (_, doc) = env.run(&["--keep-workspace"], &[("FAKE_AGENT_MODE", "fail")]);
    let id = doc["result"]["job"].as_str().unwrap().to_owned();
    let ws = env
        .repo
        .join(doc["result"]["workspace"]["path"].as_str().unwrap());
    let path = env.job_file(&id, "job.json");
    let mut job: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    job["status"] = "running".into();
    job["stage"] = "agent".into();
    job["outcome"] = Value::Null;
    std::fs::write(&path, job.to_string()).unwrap();
    std::fs::remove_file(env.job_file(&id, "result.json")).unwrap();

    let r = env.atelier(&["jobs"], &[]);
    assert!(r.stdout.trim_end().ends_with("\tlost"), "{}", r.stdout);
    let r = env.atelier(&["wait", &id], &[]);
    assert_eq!(r.code, 9);
    let r = env.atelier(&["status"], &[]);
    assert!(r.stdout.contains("warn\tlost\t"), "{}", r.stdout);
    let r = env.atelier(&["--json", "jobs", "clean"], &[]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    let kinds: Vec<String> = r.json()["removed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            format!(
                "{}:{}",
                c["kind"].as_str().unwrap(),
                c["name"].as_str().unwrap()
            )
        })
        .collect();
    assert!(kinds.contains(&format!("lost-job:{id}")), "{kinds:?}");
    assert!(kinds.contains(&format!("workspace:{id}")), "{kinds:?}");
    assert!(!ws.exists());
    assert!(!env.job_file(&id, "job.json").exists());
    let r = env.atelier(&["jobs", "--all"], &[]);
    assert_eq!(r.stdout, "");
}

fn detach(env: &Env, vars: &[(&str, &str)]) -> String {
    let r = env.atelier(&["run", &env.issue, "--harness", "fake", "--detach"], vars);
    assert_eq!(r.code, 0, "{}\n{}", r.stdout, r.stderr);
    // Shown the first time the harness runs in the project only.
    assert!(
        r.stderr.is_empty() || r.stderr.starts_with("warning\tunsandboxed\t"),
        "{}",
        r.stderr
    );
    let id = r.stdout.trim().to_owned();
    assert_eq!(r.stdout, format!("{id}\n"), "only the id");
    id
}

fn job_json(env: &Env, id: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(env.job_file(id, "job.json")).unwrap()).unwrap()
}

#[test]
fn detach_then_wait() {
    let Some(env) = setup("detach", 60) else {
        return;
    };
    let a = detach(
        &env,
        &[("FAKE_AGENT_MODE", "sleep"), ("FAKE_AGENT_SLEEP", "2")],
    );
    let b = detach(&env, &[("FAKE_AGENT_MODE", "nochange")]);
    let r = env.atelier(&["jobs"], &[]);
    assert!(r.stdout.contains(&a), "{}", r.stdout);
    let r = env.atelier(&["wait", "--any", &a, &b], &[]);
    assert_eq!(r.code, 8, "b finishes first: {}", r.stdout);
    let r = env.atelier(&["wait", "--timeout", "0.2"], &[]);
    assert_eq!(r.code, 124, "a is still sleeping: {}", r.stdout);
    let r = env.atelier(&["wait", &a, &b], &[]);
    assert_eq!(r.code, 8, "worst of gates-passed (0) and no-change (8)");
    let lines: Vec<&str> = r.stdout.lines().collect();
    assert!(
        lines[0].starts_with(&format!("{a}\tgates-passed\t")),
        "{}",
        r.stdout
    );
    let job = job_json(&env, &a);
    assert!(
        job["pid"].as_u64().is_some(),
        "the background process recorded its pid"
    );
    assert_eq!(job["spec"]["detach"], true);
    let r = env.atelier(&["logs", &a], &[]);
    assert!(r.stdout.contains("== atelier: gates:"), "{}", r.stdout);
}

#[test]
fn cancel_stops_the_agent_and_finishes_the_job() {
    let Some(env) = setup("cancel", 600) else {
        return;
    };
    let pids = env.root.join("pids");
    let id = detach(
        &env,
        &[
            ("FAKE_AGENT_MODE", "sleep"),
            ("FAKE_AGENT_SLEEP", "300"),
            ("FAKE_AGENT_PIDS", pids.to_str().unwrap()),
        ],
    );
    wait_until("the agent to start", 30, || pids.exists());
    assert!(env.doing(), "issues start ran");
    let r = env.atelier(&["--json", "cancel", &id[16..]], &[]);
    assert_eq!(r.code, 0, "{}\n{}", r.stdout, r.stderr);
    let doc = r.json();
    assert_eq!(doc["result"]["outcome"], "cancelled");
    assert_eq!(doc["result"]["stage"], "agent");
    assert_eq!(doc["result"]["workspace"]["kept"], false);
    for pid in std::fs::read_to_string(&pids).unwrap().split_whitespace() {
        let pid: u64 = pid.parse().unwrap();
        wait_until("the agent's processes to die", 10, || !alive(pid));
    }
    assert!(!env.doing(), "issues stop ran");
    let r = env.atelier(&["wait", &id], &[]);
    assert_eq!(r.code, 10);
}

#[test]
fn a_killed_job_process_is_lost() {
    let Some(env) = setup("killed", 600) else {
        return;
    };
    let pids = env.root.join("pids");
    let id = detach(
        &env,
        &[
            ("FAKE_AGENT_MODE", "sleep"),
            ("FAKE_AGENT_SLEEP", "300"),
            ("FAKE_AGENT_PIDS", pids.to_str().unwrap()),
        ],
    );
    wait_until("the agent to start", 30, || pids.exists());
    let pid = job_json(&env, &id)["pid"].as_u64().unwrap();
    // Only the job's own process, not its tree: whatever it started must
    // not keep its lock (and so the job) alive.
    assert!(kill_one(pid), "killing the job process {pid}");
    wait_until("the job to be lost", 10, || {
        env.atelier(&["jobs"], &[]).stdout.contains("\tlost")
    });
    let r = env.atelier(&["wait", &id], &[]);
    assert_eq!(r.code, 9);
    let r = env.atelier(&["jobs", "clean"], &[]);
    assert!(
        r.stdout.contains(&format!("lost-job\t{id}")),
        "{}",
        r.stdout
    );
    for pid in std::fs::read_to_string(&pids).unwrap().split_whitespace() {
        kill_one(pid.parse().unwrap());
    }
}

/// Kill one process (not its children).
fn kill_one(pid: u64) -> bool {
    let mut cmd = if cfg!(windows) {
        let mut c = Command::new("taskkill");
        c.args(["/F", "/PID", &pid.to_string()]);
        c
    } else {
        let mut c = Command::new("kill");
        c.args(["-9", &pid.to_string()]);
        c
    };
    cmd.stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// `cancel` reaches a job running in the foreground too (through its cancel
/// file on Windows, SIGTERM on unix).
#[test]
fn cancel_reaches_a_foreground_job() {
    let Some(env) = setup("cancel-fg", 600) else {
        return;
    };
    let pids = env.root.join("pids");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_atelier"));
    env.env(&mut cmd);
    cmd.args(["--json", "run", &env.issue, "--harness", "fake"])
        .current_dir(&env.repo)
        .envs([
            ("FAKE_AGENT_MODE", "sleep"),
            ("FAKE_AGENT_SLEEP", "300"),
            ("FAKE_AGENT_PIDS", pids.to_str().unwrap()),
        ])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    let run = cmd.spawn().unwrap();
    wait_until("the agent to start", 30, || pids.exists());
    let id = env
        .atelier(&["jobs"], &[])
        .stdout
        .split('\t')
        .next()
        .unwrap()
        .to_owned();
    let r = env.atelier(&["--json", "cancel", &id], &[]);
    assert_eq!(r.code, 0, "{}\n{}", r.stdout, r.stderr);
    assert_eq!(r.json()["result"]["outcome"], "cancelled");
    let out = run.wait_with_output().unwrap();
    assert_eq!(
        out.status.code(),
        Some(10),
        "the foreground run reports cancelled"
    );
    for pid in std::fs::read_to_string(&pids).unwrap().split_whitespace() {
        let pid: u64 = pid.parse().unwrap();
        wait_until("the agent's processes to die", 10, || !alive(pid));
    }
    assert!(!env.doing(), "issues stop ran");
}

/// The OS stop request alone, without the cancel file, makes a detached job
/// finish as cancelled: SIGTERM on unix, `atelier __ctrl-break` (joining
/// the job's hidden console) on Windows.
#[test]
fn a_stop_request_alone_cancels_a_detached_job() {
    let Some(env) = setup("stop-request", 600) else {
        return;
    };
    let pids = env.root.join("pids");
    let id = detach(
        &env,
        &[
            ("FAKE_AGENT_MODE", "sleep"),
            ("FAKE_AGENT_SLEEP", "300"),
            ("FAKE_AGENT_PIDS", pids.to_str().unwrap()),
        ],
    );
    wait_until("the agent to start", 30, || pids.exists());
    let pid = job_json(&env, &id)["pid"].as_u64().unwrap().to_string();
    let sent = if cfg!(windows) {
        let r = env.atelier(&["__ctrl-break", &pid], &[]);
        (r.code == 0, r.stderr)
    } else {
        let ok = Command::new("kill")
            .args(["-TERM", &pid])
            .status()
            .is_ok_and(|s| s.success());
        (ok, String::new())
    };
    assert!(sent.0, "stop request: {}", sent.1);
    assert!(!env.job_file(&id, "cancel").exists());
    let r = env.atelier(&["--json", "wait", "--timeout", "30", &id], &[]);
    assert_eq!(r.code, 10, "{}", r.stdout);
    let result: Value =
        serde_json::from_str(&std::fs::read_to_string(env.job_file(&id, "result.json")).unwrap())
            .unwrap();
    assert_eq!(result["reason"], "cancelled", "the job finished by itself");
    for pid in std::fs::read_to_string(&pids).unwrap().split_whitespace() {
        let pid: u64 = pid.parse().unwrap();
        wait_until("the agent's processes to die", 10, || !alive(pid));
    }
}

#[test]
fn a_profile_workspace_root_places_workspaces() {
    let Some(env) = setup("profile-root", 60) else {
        return;
    };
    let profile = env.root.join("xdg/atelier/harnesses/fake.toml");
    let text = std::fs::read_to_string(&profile).unwrap();
    let worker = env
        .root
        .join("worker")
        .display()
        .to_string()
        .replace('\\', "/");
    let with_root = |sandbox: &str| text.replace("sandbox = { wrap = [] }", sandbox);
    std::fs::write(
        &profile,
        with_root(&format!(
            "sandbox = {{ wrap = [], workspace_root = \"{worker}/{{repo}}\" }}"
        )),
    )
    .unwrap();
    let (code, doc) = env.run(&["--keep-workspace"], &[]);
    let r = &doc["result"];
    assert_eq!(code, 0, "{doc:#}");
    let id = r["job"].as_str().unwrap();
    let stored = r["workspace"]["path"].as_str().unwrap();
    assert!(stored.ends_with(&format!("worker/shop/{id}")), "{stored}");
    assert!(
        env.root
            .join("worker/shop")
            .join(id)
            .join("README.md")
            .exists()
    );

    // A host_root this machine can't reach fails before anything starts.
    let missing = env
        .root
        .join("missing")
        .display()
        .to_string()
        .replace('\\', "/");
    std::fs::write(
        &profile,
        with_root(&format!(
            "sandbox = {{ wrap = [], workspace_root = \"~/ws\", host_root = \"{missing}\" }}"
        )),
    )
    .unwrap();
    let r = env.atelier(&["--json", "run", &env.issue, "--harness", "fake"], &[]);
    assert_eq!(r.code, 5, "{}\n{}", r.stdout, r.stderr);
    let doc = r.json();
    assert_eq!(doc["error"]["kind"], "invalid-harness");
    assert!(doc.to_string().contains("not a directory"), "{doc:#}");
}

/// The real `gates` (not the fake): the policy committed on `main` is run
/// in the job's workspace and every gate is attested to the ledger.
#[test]
fn a_job_is_gated_by_the_real_gates() {
    let Some(env) = setup("real-gates", 60) else {
        return;
    };
    let (gates, fake) = real_gates();
    let policy = format!(
        "v = 1\n\
         [gate.check]\nargv = [\"{fake}\", \"cat\", \"fake.txt\"]\n\
         [gate.lint]\nargv = [\"{fake}\", \"fail\", \"4\"]\nrequired = false\n\
         [gate.tests-touched]\nbuiltin = \"tests-touched\"\nparams = {{ paths = [\"tests/**\"] }}\n\
         [policy.default]\ngates = [\"check\", \"lint\", \"tests-touched\"]\n"
    );
    std::fs::create_dir_all(env.repo.join(".atelier")).unwrap();
    std::fs::write(env.repo.join(".atelier/gates.toml"), policy).unwrap();
    env.tool("jj", &env.repo, &["commit", "-m", "gates policy"]);
    env.tool("jj", &env.repo, &["bookmark", "set", "main", "-r", "@-"]);
    let jj = program("jj");
    let (code, doc) = env.run(
        &[],
        &[
            ("ATELIER_GATES", gates.to_str().unwrap()),
            ("GATES_JJ", &jj),
        ],
    );
    let r = &doc["result"];
    assert_eq!(code, 0, "{doc:#}");
    assert_eq!(r["outcome"], "gates-passed", "{doc:#}");
    assert_eq!(r["gates"]["passed"], true);
    let tree = r["candidate"]["tree"].as_str().unwrap();
    let show = env.ledger_json(&["show", tree]);
    let attests: Vec<&Value> = show["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["op"] == "attest")
        .collect();
    let got: Vec<(String, String)> = attests
        .iter()
        .map(|e| {
            (
                e["check"].as_str().unwrap().to_owned(),
                e["outcome"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            ("check".into(), "pass".into()),
            ("lint".into(), "fail".into()),
            ("tests-touched".into(), "pass".into()),
        ],
        "{show:#}"
    );
    let meta = &attests[0]["meta"];
    assert_eq!(meta["policy_name"], "default");
    assert!(meta["definition"].as_str().unwrap().starts_with("sha256:"));
    assert!(meta["log"]["blob"].is_string(), "{meta:#}");
}

// ------------------------------------------------------------------ review

/// A gates policy (one passing gate) and a review policy in `mode`,
/// committed on `main`.
fn review_policies(env: &Env, mode: &str) {
    let (_, fake) = real_gates();
    std::fs::create_dir_all(env.repo.join(".atelier")).unwrap();
    std::fs::write(
        env.repo.join(".atelier/gates.toml"),
        format!(
            "v = 1\n[gate.check]\nargv = [\"{fake}\", \"pass\"]\n\
             [policy.default]\ngates = [\"check\"]\n"
        ),
    )
    .unwrap();
    std::fs::write(
        env.repo.join(".atelier/review.toml"),
        format!(
            "v = 1\nmode = \"{mode}\"\n[auto]\nissue_types = [\"bug\"]\n\
             always_human = [\".atelier/**\"]\n"
        ),
    )
    .unwrap();
    env.tool("jj", &env.repo, &["commit", "-m", "policies"]);
    env.tool("jj", &env.repo, &["bookmark", "set", "main", "-r", "@-"]);
}

/// `atelier run` with the real gates; returns the candidate tree.
fn gated_job(env: &Env, vars: &[(&str, &str)]) -> String {
    let (code, r) = gated_run(env, vars);
    assert_eq!(code, 0, "{r:#}");
    assert_eq!(r["outcome"], "gates-passed", "{r:#}");
    r["candidate"]["tree"].as_str().unwrap().to_owned()
}

/// `atelier <args>` with the real `gates` (land re-gates rebases).
fn with_gates(env: &Env, args: &[&str]) -> Run {
    let (gates, _) = real_gates();
    let jj = program("jj");
    env.atelier(
        args,
        &[
            ("ATELIER_GATES", gates.to_str().unwrap()),
            ("GATES_JJ", &jj),
        ],
    )
}

fn review_json(env: &Env, args: &[&str]) -> Value {
    let mut a = vec!["--json", "review"];
    a.extend_from_slice(args);
    let r = env.atelier(&a, &[]);
    assert_eq!(r.code, 0, "{}\n{}", r.stdout, r.stderr);
    r.json()
}

/// The queue lists a gated candidate with the rule's verdict (shadow mode:
/// computed, not acted on), and `show` explains it.
#[test]
fn review_lists_a_gated_candidate_with_the_rules_verdict() {
    let Some(env) = setup("review-queue", 60) else {
        return;
    };
    review_policies(&env, "shadow");
    let tree = gated_job(&env, &[]);
    let q = review_json(&env, &[]);
    let queue = q["queue"].as_array().unwrap();
    assert_eq!(queue.len(), 1, "{q:#}");
    let item = &queue[0];
    assert_eq!(item["tree"], tree.as_str());
    assert_eq!(item["mode"], "shadow");
    assert_eq!(item["gates"]["state"], "passed");
    assert_eq!(item["rule"]["verdict"], "auto", "{item:#}");
    assert_eq!(item["issue"]["type"], "bug");

    let shown = review_json(&env, &["show", &tree[..10]]);
    let changed = &shown["candidate"]["facts"]["changed"];
    assert_eq!(changed[0]["path"], "fake.txt", "{shown:#}");
    assert_eq!(changed[0]["lines"], 1);
    assert_eq!(shown["state"], "recorded");
    // What the job left: the agent's last message, cost, refusals; and
    // the issue's checklist.
    let job = &shown["job"];
    assert_eq!(
        job["final_message"], "Edited the file. I couldn't run python.",
        "{shown:#}"
    );
    assert_eq!(job["cost_usd"], 0.5);
    assert_eq!(job["turns"], 3);
    assert_eq!(job["permission_denials"][0]["input"], "python gen.py");
    assert_eq!(
        shown["checklist"][0]["text"], "the last line is kept",
        "{shown:#}"
    );
    assert_eq!(shown["checklist"][1]["checked"], false);
    let human = env
        .atelier(&["--format", "human", "review", "show", &tree[..10]], &[])
        .stdout;
    assert!(human.contains("denied    Bash: python gen.py"), "{human}");
    assert!(human.contains("[ ] a test covers it"), "{human}");
    assert!(
        human.contains("the agent said:\n  Edited the file."),
        "{human}"
    );

    // `status` adds up what the jobs cost.
    let st = env.atelier(&["--json", "status"], &[]).json();
    assert_eq!(st["costs"]["cost_usd"], 0.5, "{st:#}");
    assert_eq!(st["costs"]["issues"][0]["issue"], env.issue.as_str());
    assert_eq!(st["costs"]["issues"][0]["jobs"], 1);
    let later = env
        .atelier(&["--json", "status", "--since", "2999-01-01"], &[])
        .json();
    assert_eq!(later["costs"]["jobs"], 0, "{later:#}");

    let stats = review_json(&env, &["stats"]);
    assert_eq!(stats["decisions"], 0);
}

impl Env {
    /// `issues --json show <issue>`.
    fn issue_json(&self) -> Value {
        serde_json::from_str(&self.tool(
            sibling("issues").to_str().unwrap(),
            &self.repo,
            &["--json", "show", &self.issue],
        ))
        .unwrap()
    }

    /// The commit `rev` names.
    fn commit(&self, rev: &str) -> String {
        self.tool(
            "jj",
            &self.repo,
            &["log", "--no-graph", "-r", rev, "-T", "commit_id"],
        )
        .trim()
        .to_owned()
    }

    /// Commit `file` = `text` on top of `main` and move `main` there.
    fn advance_main(&self, file: &str, text: &str) {
        self.tool("jj", &self.repo, &["new", "main"]);
        let path = self.repo.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
        self.tool(
            "jj",
            &self.repo,
            &["commit", "-m", &format!("main: {file}")],
        );
        self.tool("jj", &self.repo, &["bookmark", "set", "main", "-r", "@-"]);
    }

    /// The ledger events about `tree`.
    fn events(&self, tree: &str) -> Vec<Value> {
        self.ledger_json(&["show", tree])["events"]
            .as_array()
            .unwrap()
            .clone()
    }
}

/// A human lands a candidate whose base is still `main`'s tip: `main`
/// moves to it, the ledger says who decided and what the rule said, the
/// issue closes, and stats count the agreement.
#[test]
fn land_fast_forwards_main_and_records_the_decision() {
    let Some(env) = setup("review-land", 60) else {
        return;
    };
    review_policies(&env, "shadow");
    let tree = gated_job(&env, &[]);
    let r = with_gates(
        &env,
        &["--json", "land", &tree[..12], "--reason", "looks right"],
    );
    assert_eq!(r.code, 0, "{}\n{}", r.stdout, r.stderr);
    let landed = &r.json()["landed"];
    assert_eq!(landed["rebased"], false, "{landed:#}");
    assert_eq!(landed["issue_closed"], true);
    let main = env.commit("main");
    assert_eq!(landed["commit"], main.as_str());
    // `@` was an empty change on the old main: it follows main.
    assert_eq!(landed["working_copy"], "moved", "{landed:#}");
    assert_eq!(env.commit("@-"), main);
    let tree_of_main = env.tool("git", &env.repo, &["rev-parse", "main^{tree}"]);
    assert_eq!(tree_of_main.trim(), tree);

    let promote = env
        .events(&tree)
        .into_iter()
        .find(|e| e["op"] == "promote")
        .expect("a promote event");
    let meta = &promote["meta"];
    assert_eq!(meta["decided_by"], "human");
    assert_eq!(meta["review_mode"], "shadow");
    assert_eq!(meta["rule_verdict"], "auto");
    assert_eq!(meta["review_action"], "land");
    assert_eq!(meta["reason"], "looks right");
    assert!(meta["review_policy"]["blob"].is_string(), "{meta:#}");
    assert_eq!(env.issue_json()["issue"]["status"], "closed");

    let stats = review_json(&env, &["stats"]);
    assert_eq!(
        (stats["decisions"].as_u64(), stats["agreed"].as_u64()),
        (Some(1), Some(1))
    );
    // Decided: the queue is empty and a second land refuses.
    assert!(
        review_json(&env, &[])["queue"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let again = with_gates(&env, &["--json", "land", &tree]);
    assert_eq!(again.code, 11);
    assert_eq!(again.json()["error"]["kind"], "decided");
}

/// `main` moved: land duplicates the change onto the new tip, records the
/// result (tagged `rebased_from`), gates it with the new base's policy, and
/// promotes both trees. Stats count one attempt with `--without`.
#[test]
fn land_rebases_and_regates_when_main_moved() {
    let Some(env) = setup("review-rebase", 60) else {
        return;
    };
    review_policies(&env, "shadow");
    let tree = gated_job(&env, &[]);
    env.advance_main("other.txt", "unrelated\n");
    let r = with_gates(&env, &["--json", "land", &tree]);
    assert_eq!(r.code, 0, "{}\n{}", r.stdout, r.stderr);
    let landed = &r.json()["landed"];
    assert_eq!(landed["rebased"], true, "{landed:#}");
    let t1 = landed["tree"].as_str().unwrap();
    assert_ne!(t1, tree);
    let ls = env.tool("git", &env.repo, &["ls-tree", "--name-only", "main"]);
    assert!(ls.contains("fake.txt") && ls.contains("other.txt"), "{ls}");
    assert_eq!(landed["working_copy"], "moved", "{landed:#}");
    assert_eq!(env.commit("@-"), env.commit("main"));

    let rebased = env.events(t1);
    let record = rebased.iter().find(|e| e["op"] == "record").unwrap();
    assert_eq!(record["meta"]["rebased_from"], tree.as_str());
    assert!(
        rebased
            .iter()
            .any(|e| e["op"] == "attest" && e["outcome"] == "pass")
    );
    assert!(rebased.iter().any(|e| e["op"] == "promote"));
    assert!(env.events(&tree).iter().any(|e| e["op"] == "promote"));

    let all = env.ledger_json(&["stats", "--group-prefix", "bug:"]);
    let once = env.ledger_json(&[
        "stats",
        "--group-prefix",
        "bug:",
        "--without",
        "rebased_from",
    ]);
    assert_eq!(all["buckets"][0]["candidates"], 2);
    assert_eq!(once["buckets"][0]["candidates"], 1);
    assert_eq!(once["buckets"][0]["promoted"], 1);
}

/// A conflict lands nothing and marks the candidate; so does a rebase that
/// fails the gates of the new base's policy. Only `prune --yes` deletes.
#[test]
fn conflicts_and_failed_rebases_are_marked_not_landed() {
    let Some(env) = setup("review-conflict", 60) else {
        return;
    };
    review_policies(&env, "shadow");
    let conflicting = gated_job(&env, &[("FAKE_AGENT_FILE", "README.md")]);
    env.advance_main("README.md", "shop, changed on main\n");
    let main_before = env.commit("main");
    let r = with_gates(&env, &["--json", "land", &conflicting]);
    assert_eq!(r.code, 11, "{}\n{}", r.stdout, r.stderr);
    assert_eq!(r.json()["error"]["kind"], "conflict");
    assert_eq!(env.commit("main"), main_before);
    let q = review_json(&env, &[]);
    assert_eq!(q["marked"][0]["tree"], conflicting.as_str(), "{q:#}");
    assert_eq!(q["marked"][0]["marks"][0], "conflict");

    let listed = review_json(&env, &["prune"]);
    assert_eq!(listed["marked"].as_array().unwrap().len(), 1);
    assert!(env.events(&conflicting).iter().all(|e| e["op"] != "delete"));
    let pruned = review_json(&env, &["prune", "--yes"]);
    assert_eq!(pruned["decided"][0]["action"], "prune", "{pruned:#}");
    let delete = env
        .events(&conflicting)
        .into_iter()
        .find(|e| e["op"] == "delete")
        .unwrap();
    assert_eq!(delete["meta"]["decided_by"], "human");
    assert_eq!(delete["meta"]["review_action"], "prune");
}

/// The new base's policy is what a rebase is judged by: a gate added on
/// `main` that the candidate fails stops the land, and both trees are
/// marked.
#[test]
fn a_rebase_judged_by_the_new_policy_can_fail() {
    let Some(env) = setup("review-regate", 60) else {
        return;
    };
    review_policies(&env, "shadow");
    let tree = gated_job(&env, &[]);
    let (_, fake) = real_gates();
    env.advance_main(
        ".atelier/gates.toml",
        &format!(
            "v = 1\n[gate.check]\nargv = [\"{fake}\", \"pass\"]\n\
             [gate.needs]\nargv = [\"{fake}\", \"fail\", \"3\"]\n\
             [policy.default]\ngates = [\"check\", \"needs\"]\n"
        ),
    );
    let r = with_gates(&env, &["--json", "land", &tree]);
    assert_eq!(r.code, 11, "{}\n{}", r.stdout, r.stderr);
    assert_eq!(r.json()["error"]["kind"], "gates-failed-after-rebase");
    let q = review_json(&env, &[]);
    let marked: Vec<(String, String)> = q["marked"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["tree"].as_str().unwrap().to_owned(),
                i["marks"][0].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert!(
        marked.contains(&(tree.clone(), "stale-gates".to_owned())),
        "{q:#}"
    );
    assert!(marked.iter().any(|(_, m)| m == "failed"), "{q:#}");
}

/// Reject: deleted with the reason, which reaches the issue. Revise: the
/// same, then a job continues from the candidate, keeps the original base,
/// and records `revises`.
#[test]
fn reject_and_revise_send_the_reason_to_the_issue() {
    let Some(env) = setup("review-reject", 60) else {
        return;
    };
    review_policies(&env, "shadow");
    let first = gated_job(&env, &[]);
    let r = env.atelier(&["--json", "reject", &first, "--reason", "wrong file"], &[]);
    assert_eq!(r.code, 0, "{}\n{}", r.stdout, r.stderr);
    let delete = env
        .events(&first)
        .into_iter()
        .find(|e| e["op"] == "delete")
        .unwrap();
    assert_eq!(delete["reason"], "wrong file");
    assert_eq!(delete["meta"]["review_action"], "reject");
    let issue = env.issue_json();
    assert!(issue.to_string().contains("wrong file"), "{issue:#}");
    assert_eq!(issue["issue"]["status"], "open");

    let second = gated_job(&env, &[("FAKE_AGENT_FILE", "src/second.txt")]);
    let base = env.events(&second)[0]["meta"]["base"].clone();
    let (gates, _) = real_gates();
    let jj = program("jj");
    let r = env.atelier(
        &[
            "--json",
            "revise",
            &second,
            "--reason",
            "also add notes",
            "--harness",
            "fake",
        ],
        &[
            ("ATELIER_GATES", gates.to_str().unwrap()),
            ("GATES_JJ", &jj),
            ("FAKE_AGENT_FILE", "notes.txt"),
        ],
    );
    assert_eq!(r.code, 0, "{}\n{}", r.stdout, r.stderr);
    let result = &r.json()["result"];
    assert_eq!(result["outcome"], "gates-passed", "{result:#}");
    let third = result["candidate"]["tree"].as_str().unwrap();
    let record = env.events(third)[0].clone();
    assert_eq!(record["meta"]["revises"], second.as_str());
    assert_eq!(record["meta"]["base"], base);
    let ls = env.tool("git", &env.repo, &["ls-tree", "-r", "--name-only", third]);
    assert!(
        ls.contains("src/second.txt") && ls.contains("notes.txt"),
        "{ls}"
    );
    assert_eq!(
        env.events(&second)
            .iter()
            .find(|e| e["op"] == "delete")
            .unwrap()["meta"]["review_action"],
        "revise"
    );
}

/// `atelier run` with the real gates and `vars`: `(exit code, result)`.
fn gated_run(env: &Env, vars: &[(&str, &str)]) -> (i32, Value) {
    let (gates, _) = real_gates();
    let jj = program("jj");
    let mut all = vec![
        ("ATELIER_GATES", gates.to_str().unwrap()),
        ("GATES_JJ", jj.as_str()),
    ];
    all.extend_from_slice(vars);
    let (code, doc) = env.run(&[], &all);
    (code, doc["result"].clone())
}

/// In `auto` mode the job's review stage lands a change the rule accepts:
/// outcome `landed`, `main` moved, the rule recorded as the decider.
#[test]
fn auto_mode_lands_what_the_rule_accepts() {
    let Some(env) = setup("review-auto", 60) else {
        return;
    };
    review_policies(&env, "auto");
    let (code, r) = gated_run(&env, &[]);
    assert_eq!((code, r["outcome"].as_str()), (0, Some("landed")), "{r:#}");
    assert_eq!(r["stage"], "review");
    assert_eq!(r["review"]["mode"], "auto");
    assert_eq!(r["review"]["verdict"], "auto");
    assert_eq!(r["review"]["landed"], true);
    assert_eq!(r["review"]["commit"], env.commit("main").as_str());
    let tree = r["candidate"]["tree"].as_str().unwrap();
    let promote = env
        .events(tree)
        .into_iter()
        .find(|e| e["op"] == "promote")
        .expect("a promote event");
    assert_eq!(promote["meta"]["decided_by"], "rule");
    assert_eq!(promote["meta"]["review_mode"], "auto");
    assert_eq!(env.issue_json()["issue"]["status"], "closed");
}

/// In `auto` mode a change to a path the policy keeps for humans waits:
/// outcome `gates-passed`, the issue in review, `main` untouched, and no
/// other job may start on the issue until a human decides.
#[test]
fn auto_mode_leaves_reserved_paths_to_a_human() {
    let Some(env) = setup("review-auto-human", 60) else {
        return;
    };
    review_policies(&env, "auto");
    let main = env.commit("main");
    let (code, r) = gated_run(&env, &[("FAKE_AGENT_FILE", ".atelier/notes.txt")]);
    assert_eq!(
        (code, r["outcome"].as_str()),
        (0, Some("gates-passed")),
        "{r:#}"
    );
    assert_eq!(r["review"]["verdict"], "human");
    assert_eq!(r["review"]["landed"], false);
    assert!(
        r["review"]["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x == "always-human:.atelier/notes.txt"),
        "{r:#}"
    );
    assert_eq!(env.commit("main"), main);
    assert_eq!(env.issue_json()["issue"]["review"], true);

    let again = env.atelier(&["--json", "run", &env.issue, "--harness", "fake"], &[]);
    assert_eq!(again.code, 11, "{}", again.stdout);
    assert_eq!(again.json()["error"]["kind"], "issue-busy");
    // A human rejects it: the issue is ready again, and a job may run.
    let tree = r["candidate"]["tree"].as_str().unwrap();
    let rej = env.atelier(&["--json", "reject", tree, "--reason", "not there"], &[]);
    assert_eq!(rej.code, 0, "{}\n{}", rej.stdout, rej.stderr);
    assert_eq!(env.issue_json()["issue"]["review"], false);
    let (code, r) = gated_run(&env, &[]);
    assert_eq!((code, r["outcome"].as_str()), (0, Some("landed")), "{r:#}");
}

/// A working-copy change with content is never moved or discarded by
/// `land`: it stays on the old main, with a warning saying how to rebase it.
#[test]
fn land_leaves_a_working_copy_change_in_place() {
    let Some(env) = setup("review-land-wc", 60) else {
        return;
    };
    review_policies(&env, "shadow");
    let tree = gated_job(&env, &[]);
    let old_main = env.commit("main");
    std::fs::write(env.repo.join("notes.txt"), "mine\n").unwrap();
    let r = with_gates(&env, &["--json", "land", &tree]);
    assert_eq!(r.code, 0, "{}\n{}", r.stdout, r.stderr);
    let landed = &r.json()["landed"];
    assert_eq!(landed["working_copy"], "kept", "{landed:#}");
    assert!(
        landed["warnings"][0]
            .as_str()
            .is_some_and(|w| w.contains("jj rebase -r @ -d main")),
        "{landed:#}"
    );
    assert_eq!(env.commit("@-"), old_main);
    assert!(env.repo.join("notes.txt").exists());
    assert_ne!(env.commit("main"), old_main);
}

impl Env {
    /// Another issue (`issues new <title> --type bug`); its short id.
    fn new_issue(&self, title: &str) -> String {
        let out = self.tool(
            sibling("issues").to_str().unwrap(),
            &self.repo,
            &["--json", "new", title, "--type", "bug", "--prio", "2"],
        );
        let doc: Value = serde_json::from_str(&out).unwrap();
        doc["issue"]["short"]
            .as_str()
            .or_else(|| doc["issue"]["id"].as_str())
            .unwrap()
            .chars()
            .take(7)
            .collect()
    }

    /// `atelier --json drain --harness fake <extra>` with the real gates.
    fn drain(&self, extra: &[&str], vars: &[(&str, &str)]) -> (i32, Value) {
        let (gates, _) = real_gates();
        let jj = program("jj");
        let mut all = vec![
            ("ATELIER_GATES", gates.to_str().unwrap()),
            ("GATES_JJ", jj.as_str()),
        ];
        all.extend_from_slice(vars);
        let mut args = vec!["--json", "drain", "--harness", "fake"];
        args.extend_from_slice(extra);
        let r = self.atelier(&args, &all);
        (r.code, r.json())
    }
}

/// In `auto` mode `drain` runs ready issues one after the other, each from
/// the tip the previous one landed on, and the working copy follows `main`;
/// `--limit` stops it early.
#[test]
fn drain_runs_ready_issues_until_none_is_left() {
    let Some(env) = setup("drain-auto", 60) else {
        return;
    };
    review_policies(&env, "auto");
    let second = env.new_issue("Lexer drops the first line");
    let (code, d) = env.drain(&["--limit", "1"], &[]);
    assert_eq!(code, 0, "{d:#}");
    assert_eq!(d["stopped"], "limit", "{d:#}");
    assert_eq!(d["jobs"].as_array().unwrap().len(), 1);
    assert_eq!(d["jobs"][0]["issue"], env.issue.as_str());
    let first_landed = env.commit("main");

    let (code, d) = env.drain(&[], &[("FAKE_AGENT_FILE", "second.txt")]);
    assert_eq!(code, 0, "{d:#}");
    assert_eq!(d["stopped"], "empty", "{d:#}");
    let jobs = d["jobs"].as_array().unwrap();
    assert_eq!(jobs.len(), 1, "{d:#}");
    assert_eq!(jobs[0]["issue"], second.as_str());
    assert_eq!(jobs[0]["outcome"], "landed");
    // It started from the first land, and main and `@` moved on.
    assert_eq!(jobs[0]["base"], first_landed.as_str());
    let ls = env.tool("git", &env.repo, &["ls-tree", "--name-only", "main"]);
    assert!(ls.contains("fake.txt") && ls.contains("second.txt"), "{ls}");
    assert_eq!(env.commit("@-"), env.commit("main"));
}

/// In `shadow` mode the first gated candidate waits for a human: `drain`
/// stops there and says so.
#[test]
fn drain_stops_at_a_candidate_that_needs_review() {
    let Some(env) = setup("drain-review", 60) else {
        return;
    };
    review_policies(&env, "shadow");
    env.new_issue("Lexer drops the first line");
    let (code, d) = env.drain(&[], &[]);
    assert_eq!(code, 0, "{d:#}");
    assert_eq!(d["stopped"], "review", "{d:#}");
    let jobs = d["jobs"].as_array().unwrap();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0]["outcome"], "gates-passed");

    // A failing job stops it too, with that job's exit code.
    let (code, d) = env.drain(&[], &[("FAKE_AGENT_MODE", "fail")]);
    assert_eq!(code, 9, "{d:#}");
    assert_eq!(d["stopped"], "job");
}

/// `[install]` runs after a land, from the repository root at the landed
/// commit; a failing install is reported and the land stays; `--no-install`
/// skips it.
#[test]
fn land_runs_the_install_step() {
    let Some(env) = setup("review-install", 60) else {
        return;
    };
    review_policies(&env, "shadow");
    let agent = example("fake_agent")
        .display()
        .to_string()
        .replace('\\', "/");
    env.advance_main(
        ".atelier/project.toml",
        &format!(
            "version = 1\nstack = \"none\"\natelier_version = \"0.1.0\"\n\
             initialized = \"2026-12-25\"\n[profile]\nsource = \"builtin\"\n\
             hash = \"sha256:00\"\n[install]\nargv = [\"{agent}\", \"install\"]\n"
        ),
    );
    let marker = env.root.join("installed.txt");
    let marker_s = marker.display().to_string();
    let (gates, _) = real_gates();
    let jj = program("jj");
    // The install command (the fake agent) sees `land`'s environment.
    let land = |tree: &str, extra: &[&str], mode: &str| {
        let mut args = vec!["--json", "land", tree];
        args.extend_from_slice(extra);
        env.atelier(
            &args,
            &[
                ("ATELIER_GATES", gates.to_str().unwrap()),
                ("GATES_JJ", &jj),
                ("FAKE_AGENT_MODE", mode),
                ("FAKE_AGENT_FILE", &marker_s),
            ],
        )
    };
    let run = |issue: &str| {
        let r = env.atelier(
            &["--json", "run", issue, "--harness", "fake"],
            &[
                ("ATELIER_GATES", gates.to_str().unwrap()),
                ("GATES_JJ", &jj),
            ],
        );
        assert_eq!(r.code, 0, "{}\n{}", r.stdout, r.stderr);
        r.json()["result"]["candidate"]["tree"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let tree = run(&env.issue);
    let r = land(&tree, &[], "edit");
    assert_eq!(r.code, 0, "{}\n{}", r.stdout, r.stderr);
    let landed = &r.json()["landed"];
    assert_eq!(landed["install"]["status"], "ok", "{landed:#}");
    assert!(marker.exists(), "the install command ran");

    // A failing install leaves the land in place, with a warning.
    let second = env.new_issue("Lexer drops the first line");
    let tree = run(&second);
    let failed = land(&tree, &[], "fail");
    assert_eq!(failed.code, 0, "{}\n{}", failed.stdout, failed.stderr);
    let landed = &failed.json()["landed"];
    assert_eq!(landed["install"]["status"], "failed", "{landed:#}");
    assert_eq!(landed["commit"], env.commit("main").as_str());
    assert!(
        landed["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w.as_str().unwrap().starts_with("install failed")),
        "{landed:#}"
    );

    let third = env.new_issue("Tokens lose their spans");
    let tree = run(&third);
    std::fs::remove_file(&marker).unwrap();
    let skipped = land(&tree, &["--no-install"], "edit");
    assert_eq!(skipped.code, 0, "{}\n{}", skipped.stdout, skipped.stderr);
    assert!(skipped.json()["landed"]["install"].is_null());
    assert!(!marker.exists());
}

/// With `[reviewer] enabled`, a second agent run judges the candidate
/// against the issue's checklist after its gates pass. A `not-met` sends
/// it to a human even in `auto` mode, `review show` shows the verdicts,
/// and whatever the reviewer wrote is discarded; all `met` lets the rule
/// land it.
#[test]
fn the_reviewer_pass_can_send_a_candidate_to_a_human() {
    let Some(env) = setup("review-reviewer", 60) else {
        return;
    };
    review_policies(&env, "auto");
    env.advance_main(
        ".atelier/review.toml",
        "v = 1\nmode = \"auto\"\n[auto]\nissue_types = [\"bug\"]\n\
         always_human = [\".atelier/**\"]\n[reviewer]\nenabled = true\n",
    );
    let main = env.commit("main");
    let (code, r) = gated_run(&env, &[("FAKE_REVIEWER", "not-met")]);
    assert_eq!(
        (code, r["outcome"].as_str()),
        (0, Some("gates-passed")),
        "{r:#}"
    );
    assert_eq!(r["reviewer"]["status"], "ok", "{r:#}");
    let items = r["reviewer"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 2, "{r:#}");
    assert_eq!(items[0]["item"], "the last line is kept");
    assert_eq!(items[0]["verdict"], "not-met");
    assert_eq!(items[1]["verdict"], "met");
    assert!(
        r["review"]["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x == "reviewer:not-met:1"),
        "{r:#}"
    );
    assert_eq!(env.commit("main"), main);
    let tree = r["candidate"]["tree"].as_str().unwrap().to_owned();
    let ls = env.tool("git", &env.repo, &["ls-tree", "-r", "--name-only", &tree]);
    assert!(!ls.contains("reviewer-was-here"), "{ls}");

    // `review` and `review show` say the same, from the stored answer.
    let shown = review_json(&env, &["show", &tree]);
    assert_eq!(
        shown["candidate"]["facts"]["reviewer"]["not_met"], 1,
        "{shown:#}"
    );
    assert_eq!(shown["job"]["reviewer"]["items"][0]["verdict"], "not-met");
    let human = env
        .atelier(&["--format", "human", "review", "show", &tree], &[])
        .stdout;
    assert!(
        human.contains("reviewer  ok: 1 met, 1 not met, 0 unclear"),
        "{human}"
    );
    assert!(
        human.contains("not-met  the last line is kept: item 1: not-met"),
        "{human}"
    );

    let rej = env.atelier(&["--json", "reject", &tree, "--reason", "keep it"], &[]);
    assert_eq!(rej.code, 0, "{}\n{}", rej.stdout, rej.stderr);
    let (code, r) = gated_run(&env, &[]);
    assert_eq!((code, r["outcome"].as_str()), (0, Some("landed")), "{r:#}");
    let ls = env.tool("git", &env.repo, &["ls-tree", "-r", "--name-only", "main"]);
    assert!(!ls.contains("reviewer-was-here"), "{ls}");
}

/// A reviewer that gives no verdict counts as none: a human decides.
#[test]
fn a_reviewer_without_a_verdict_leaves_it_to_a_human() {
    let Some(env) = setup("review-reviewer-none", 60) else {
        return;
    };
    review_policies(&env, "auto");
    env.advance_main(
        ".atelier/review.toml",
        "v = 1\nmode = \"auto\"\n[auto]\nissue_types = [\"bug\"]\n[reviewer]\nenabled = true\n",
    );
    let (code, r) = gated_run(&env, &[("FAKE_REVIEWER", "garbage")]);
    assert_eq!(
        (code, r["outcome"].as_str()),
        (0, Some("gates-passed")),
        "{r:#}"
    );
    assert_eq!(r["reviewer"]["status"], "failed");
    assert!(
        r["review"]["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x == "reviewer:none"),
        "{r:#}"
    );
}
