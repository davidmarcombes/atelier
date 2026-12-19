//! `gates run`, `show` and `check` end to end: a throwaway jj repository
//! under `<system temp>/gates-it/<test>/`, the real ledger (through its
//! library), the real `gates` binary, and gate commands from
//! `examples/fake_gate.rs`.
//!
//! Needs jj (`GATES_JJ`, `ATELIER_JJ` or `PATH`). Without it a test prints
//! `SKIPPED` and returns.

#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

use ledger::event::{MetaValue, Op};
use serde_json::Value;

fn jj_program() -> String {
    ["GATES_JJ", "ATELIER_JJ"]
        .iter()
        .find_map(|v| std::env::var(v).ok().filter(|p| !p.is_empty()))
        .unwrap_or_else(|| "jj".to_owned())
}

/// `examples/fake_gate`, built on first use if `cargo test` didn't build it.
fn fake_gate() -> String {
    static BUILT: OnceLock<bool> = OnceLock::new();
    let path = Path::new(env!("CARGO_BIN_EXE_gates"))
        .parent()
        .unwrap()
        .join("examples")
        .join(format!("fake_gate{}", std::env::consts::EXE_SUFFIX));
    if !path.exists() {
        BUILT.get_or_init(|| {
            let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
            Command::new(cargo)
                .args(["build", "-p", "gates", "--examples", "--quiet"])
                .status()
                .is_ok_and(|s| s.success())
        });
    }
    assert!(path.exists(), "{} is missing", path.display());
    path.display().to_string().replace('\\', "/")
}

struct Repo {
    root: PathBuf,
    dir: PathBuf,
    base: String,
}

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Run {
    fn json(&self) -> Value {
        serde_json::from_str(&self.stdout).unwrap_or_else(|e| {
            panic!("not JSON ({e}):\n{}\nstderr:\n{}", self.stdout, self.stderr)
        })
    }
}

/// `FAKE` in gate definitions is the fake gate program.
fn policy(toml: &str) -> String {
    toml.replace("FAKE", &fake_gate())
}

impl Repo {
    /// A repository whose `main` holds `files` (path, contents), with the
    /// ledger initialised. `None` (and `SKIPPED`) without jj.
    fn new(name: &str, files: &[(&str, &str)]) -> Option<Repo> {
        if !Command::new(jj_program())
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
        {
            eprintln!("SKIPPED {name}: jj is missing");
            return None;
        }
        let root = std::env::temp_dir().join("gates-it").join(name);
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("jjconfig.toml"), "").unwrap();
        let mut repo = Repo {
            dir: root.join("shop"),
            root,
            base: String::new(),
        };
        repo.jj(&repo.root.clone(), &["git", "init", "--colocate", "shop"]);
        repo.write(&[("README.md", "shop\n")]);
        repo.write(files);
        let dir = repo.dir.clone();
        repo.jj(&dir, &["commit", "-m", "base"]);
        repo.jj(&dir, &["bookmark", "create", "main", "-r", "@-"]);
        repo.base = repo.jj(
            &dir,
            &["log", "-r", "main", "--no-graph", "-T", "commit_id"],
        );
        let store = repo.store();
        ledger::commands::init(
            &store,
            &ledger::cli::InitArgs {
                machine: "it-1".parse().unwrap(),
                remote: "origin".into(),
                offline: true,
            },
        )
        .unwrap();
        Some(repo)
    }

    fn env(&self, cmd: &mut Command) {
        cmd.env("JJ_CONFIG", self.root.join("jjconfig.toml"))
            .env("JJ_USER", "Test")
            .env("JJ_EMAIL", "test@example.invalid")
            .env("GIT_CEILING_DIRECTORIES", &self.root)
            .env("GATES_JJ", jj_program())
            .env_remove("LEDGER_GIT_DIR");
    }

    fn jj(&self, dir: &Path, args: &[&str]) -> String {
        let mut cmd = Command::new(jj_program());
        self.env(&mut cmd);
        let out = cmd.args(args).current_dir(dir).output().unwrap();
        assert!(
            out.status.success(),
            "jj {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    fn write(&self, files: &[(&str, &str)]) {
        for (path, text) in files {
            let p = self.dir.join(path);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
    }

    fn store(&self) -> ledger::store::Store {
        ledger::store::Store::discover_from(&self.dir).unwrap()
    }

    /// Change the working copy and record it as a candidate with `base`
    /// = main. Returns the candidate's tree.
    fn candidate(&self, files: &[(&str, &str)], removed: &[&str]) -> String {
        self.write(files);
        for r in removed {
            std::fs::remove_file(self.dir.join(r)).unwrap();
        }
        let commit = self.jj(
            &self.dir,
            &["log", "-r", "@", "--no-graph", "-T", "commit_id"],
        );
        let store = self.store();
        ledger::commands::record(
            &store,
            &ledger::cli::RecordArgs {
                candidate: commit.clone(),
                change_id: None,
                group: None,
                meta: ledger::cli::MetaArgs {
                    entries: vec![format!("base={}", self.base).parse().unwrap()],
                },
            },
        )
        .unwrap();
        store.resolve(&commit).unwrap().tree.to_string()
    }

    fn gates(&self, args: &[&str], vars: &[(&str, &str)]) -> Run {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_gates"));
        self.env(&mut cmd);
        cmd.envs(vars.iter().copied());
        let out = cmd.args(args).current_dir(&self.dir).output().unwrap();
        Run {
            code: out.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        }
    }

    fn run(&self, cand: &str, extra: &[&str]) -> Run {
        let ws = self.dir.display().to_string();
        let mut args = vec![
            "run",
            "--cand",
            cand,
            "--workspace",
            &ws,
            "--format",
            "json",
        ];
        args.extend_from_slice(extra);
        self.gates(&args, &[])
    }

    /// Attest events for `tree`: (check, outcome, meta).
    fn attests(&self, tree: &str) -> Vec<(String, String, ledger::event::Meta)> {
        let (events, _) = ledger::commands::all_events(&self.store()).unwrap();
        events
            .into_iter()
            .filter_map(|e| match e.op {
                Op::Attest(a) if a.tree.as_str() == tree => Some((
                    a.check,
                    serde_json::to_value(a.outcome)
                        .unwrap()
                        .as_str()
                        .unwrap()
                        .to_owned(),
                    a.meta,
                )),
                _ => None,
            })
            .collect()
    }

    fn blob(&self, id: &str) -> String {
        let bytes = self.store().read_blob(&id.parse().unwrap()).unwrap();
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

fn text(meta: &ledger::event::Meta, key: &str) -> String {
    match meta.get(key) {
        Some(MetaValue::Text(t)) => t.clone(),
        other => panic!("{key}: {other:?}"),
    }
}

fn outcomes(doc: &Value) -> Vec<(String, String)> {
    doc["gates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| {
            (
                g["name"].as_str().unwrap().to_owned(),
                g["outcome"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

const PASS_AND_OPTIONAL_FAIL: &str = r#"v = 1
[gate.ok]
argv = ["FAKE", "pass"]
[gate.lint]
argv = ["FAKE", "fail", "3"]
required = false
[policy.default]
gates = ["ok", "lint"]
[policy.strict]
gates = ["ok", "bad"]
[gate.bad]
argv = ["FAKE", "fail", "7"]
"#;

#[test]
fn passing_and_optional_failing_gates_are_attested() {
    let Some(repo) = Repo::new(
        "pass",
        &[(".atelier/gates.toml", &policy(PASS_AND_OPTIONAL_FAIL))],
    ) else {
        return;
    };
    let cand = repo.candidate(&[("src/lib.rs", "fn main() {}\n")], &[]);
    let r = repo.run(&cand, &[]);
    assert_eq!(r.code, 0, "{}\n{}", r.stdout, r.stderr);
    let doc = r.json();
    assert_eq!(doc["v"], 1);
    assert_eq!(doc["candidate"], cand.as_str());
    assert_eq!(doc["policy"], "default");
    assert_eq!(doc["passed"], true);
    assert_eq!(
        outcomes(&doc),
        [
            ("ok".into(), "passed".into()),
            ("lint".into(), "failed".into())
        ]
    );
    assert_eq!(doc["gates"][1]["exit_code"], 3);
    assert_eq!(doc["gates"][1]["required"], false);
    assert!(r.stderr.contains("gates: ok: passed"), "{}", r.stderr);

    let attests = repo.attests(&cand);
    assert_eq!(attests.len(), 2);
    let (check, outcome, meta) = &attests[1];
    assert_eq!((check.as_str(), outcome.as_str()), ("lint", "fail"));
    assert_eq!(text(meta, "policy_name"), "default");
    assert_eq!(text(meta, "gate_outcome"), "failed");
    assert_eq!(text(meta, "exit_code"), "3");
    assert_eq!(text(meta, "base"), repo.base);
    assert!(text(meta, "definition").starts_with("sha256:"));
    let Some(MetaValue::Blob { blob }) = meta.get("log") else {
        panic!("no log blob: {meta:?}");
    };
    assert_eq!(doc["gates"][1]["log"], blob.as_str());
    let log = repo.blob(blob.as_str());
    assert!(
        log.contains("fake gate: failing") && log.contains("error on stderr"),
        "{log}"
    );
    assert!(matches!(meta.get("policy"), Some(MetaValue::Blob { .. })));
}

#[test]
fn a_failing_required_gate_fails_the_candidate() {
    let Some(repo) = Repo::new(
        "required-fail",
        &[(".atelier/gates.toml", &policy(PASS_AND_OPTIONAL_FAIL))],
    ) else {
        return;
    };
    let cand = repo.candidate(&[("a.txt", "a\n")], &[]);
    let r = repo.run(&cand, &["--policy", "strict"]);
    assert_eq!(r.code, 1, "{}\n{}", r.stdout, r.stderr);
    let doc = r.json();
    assert_eq!(doc["passed"], false);
    assert_eq!(doc["policy"], "strict");
    assert_eq!(
        outcomes(&doc),
        [
            ("ok".into(), "passed".into()),
            ("bad".into(), "failed".into())
        ]
    );
    let r = repo.run(&cand, &["--policy", "nope"]);
    assert_eq!(r.code, 2);
    assert_eq!(r.json()["error"]["kind"], "config");
}

#[test]
fn a_timeout_kills_the_whole_tree() {
    let marker_path = std::env::temp_dir().join("gates-it").join("timeout-marker");
    let _ = std::fs::remove_file(&marker_path);
    let marker = marker_path.display().to_string().replace('\\', "/");
    let toml = policy(&format!(
        "v = 1\n[gate.slow]\nargv = [\"FAKE\", \"spawn-sleep\", \"{marker}\"]\ntimeout_s = 1\n\
         [gate.after]\nargv = [\"FAKE\", \"pass\"]\n\
         [policy.default]\ngates = [\"slow\", \"after\"]\n"
    ));
    let Some(repo) = Repo::new("timeout", &[(".atelier/gates.toml", &toml)]) else {
        return;
    };
    let cand = repo.candidate(&[("b.txt", "b\n")], &[]);
    let r = repo.run(&cand, &[]);
    assert_eq!(r.code, 1, "{}\n{}", r.stdout, r.stderr);
    let doc = r.json();
    assert_eq!(
        outcomes(&doc),
        [
            ("slow".into(), "timeout".into()),
            ("after".into(), "passed".into())
        ],
        "a timed-out gate doesn't stop the others"
    );
    assert!(doc["gates"][0]["exit_code"].is_null());
    let log = repo.blob(doc["gates"][0]["log"].as_str().unwrap());
    assert!(log.contains("timed out after 1s"), "{log}");
    // The grandchild would write the marker 3 s after it started.
    std::thread::sleep(Duration::from_secs(4));
    assert!(
        !Path::new(&marker).exists(),
        "the gate's child survived the timeout"
    );
    let attests = repo.attests(&cand);
    assert_eq!(attests[0].1, "fail");
    assert_eq!(text(&attests[0].2, "gate_outcome"), "timeout");
}

#[test]
fn a_workspace_that_moved_on_is_a_gates_error() {
    let Some(repo) = Repo::new(
        "mismatch",
        &[(".atelier/gates.toml", &policy(PASS_AND_OPTIONAL_FAIL))],
    ) else {
        return;
    };
    let cand = repo.candidate(&[("a.txt", "a\n")], &[]);
    repo.write(&[("a.txt", "changed after recording\n")]);
    let r = repo.run(&cand, &[]);
    assert_eq!(r.code, 2, "{}\n{}", r.stdout, r.stderr);
    assert_eq!(r.json()["error"]["kind"], "tree-mismatch");
    assert!(
        repo.attests(&cand).is_empty(),
        "nothing ran, nothing attested"
    );
}

#[test]
fn the_policy_edited_in_the_candidate_is_ignored() {
    let base_policy = policy(
        "v = 1\n[gate.test]\nargv = [\"FAKE\", \"cat\", \".atelier/gates/expect.txt\"]\n\
         [gate.strict]\nargv = [\"FAKE\", \"fail\", \"1\"]\n\
         [gate.config]\nbuiltin = \"gates-config\"\n\
         [policy.default]\ngates = [\"test\", \"strict\", \"config\"]\n",
    );
    let Some(repo) = Repo::new(
        "policy-from-base",
        &[
            (".atelier/gates.toml", &base_policy),
            (".atelier/gates/expect.txt", "from the base\n"),
        ],
    ) else {
        return;
    };
    // The candidate weakens `strict` and edits the script.
    let weakened = base_policy.replace("\"fail\", \"1\"", "\"pass\"");
    let cand = repo.candidate(
        &[
            (".atelier/gates.toml", &weakened),
            (".atelier/gates/expect.txt", "from the candidate\n"),
        ],
        &[],
    );
    let r = repo.run(&cand, &[]);
    assert_eq!(r.code, 1, "{}\n{}", r.stdout, r.stderr);
    let doc = r.json();
    assert_eq!(
        outcomes(&doc),
        [
            ("test".into(), "passed".into()),
            ("strict".into(), "failed".into()),
            ("config".into(), "passed".into()),
        ]
    );
    let log = repo.blob(doc["gates"][0]["log"].as_str().unwrap());
    assert_eq!(log, "from the base\n");
    let config = repo.blob(doc["gates"][2]["log"].as_str().unwrap());
    assert!(config.contains("modified: .atelier/gates.toml"), "{config}");

    // `show` resolves the same policy, from the recorded base.
    let r = repo.gates(&["show", "--cand", &cand, "--format", "json"], &[]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    let shown = r.json();
    assert_eq!(shown["base"], repo.base.as_str());
    assert_eq!(shown["gates"][1]["command"][1], "fail");
}

#[test]
fn gates_config_checks_the_candidates_version() {
    let toml = policy(
        "v = 1\n[gate.ok]\nargv = [\"FAKE\", \"pass\"]\n\
         [gate.config]\nbuiltin = \"gates-config\"\n\
         [policy.default]\ngates = [\"ok\", \"config\"]\n",
    );
    let Some(repo) = Repo::new("gates-config", &[(".atelier/gates.toml", &toml)]) else {
        return;
    };
    let unchanged = repo.candidate(&[("a.txt", "a\n")], &[]);
    let doc = repo.run(&unchanged, &[]).json();
    assert_eq!(doc["gates"][1]["outcome"], "skipped");
    assert_eq!(doc["passed"], true);
    assert_eq!(repo.attests(&unchanged)[1].1, "skip");

    let broken = toml.replace("gates = [\"ok\", \"config\"]", "gates = [\"ok\", \"nope\"]");
    let cand = repo.candidate(&[(".atelier/gates.toml", &broken)], &[]);
    let r = repo.run(&cand, &[]);
    assert_eq!(r.code, 1, "{}\n{}", r.stdout, r.stderr);
    let doc = r.json();
    assert_eq!(doc["gates"][1]["outcome"], "failed");
    let log = repo.blob(doc["gates"][1]["log"].as_str().unwrap());
    assert!(log.contains("unknown gate `nope`"), "{log}");
}

#[test]
fn tests_touched_allows_new_tests_only() {
    let toml = "v = 1\n[gate.tests-touched]\nbuiltin = \"tests-touched\"\n\
         params = { paths = [\"tests/**\"] }\n\
         [policy.default]\ngates = [\"tests-touched\"]\n";
    let Some(repo) = Repo::new(
        "tests-touched",
        &[(".atelier/gates.toml", toml), ("tests/old.rs", "old\n")],
    ) else {
        return;
    };
    let added = repo.candidate(&[("tests/new.rs", "new\n"), ("src/a.rs", "a\n")], &[]);
    let doc = repo.run(&added, &[]).json();
    assert_eq!(doc["gates"][0]["outcome"], "passed");

    let touched = repo.candidate(&[("tests/old.rs", "weakened\n")], &[]);
    let r = repo.run(&touched, &[]);
    assert_eq!(r.code, 1, "{}\n{}", r.stdout, r.stderr);
    let log = repo.blob(r.json()["gates"][0]["log"].as_str().unwrap());
    assert!(log.contains("modified: tests/old.rs"), "{log}");

    let deleted = repo.candidate(&[("tests/old.rs", "old\n")], &["tests/old.rs"]);
    let r = repo.run(&deleted, &[]);
    assert_eq!(r.code, 1);
    let log = repo.blob(r.json()["gates"][0]["log"].as_str().unwrap());
    assert!(log.contains("deleted: tests/old.rs"), "{log}");
}

#[test]
fn gates_get_a_clean_environment_and_capped_logs() {
    let toml = policy(
        "v = 1\nlog_max_bytes = 2048\n\
         [gate.secret]\nargv = [\"FAKE\", \"env\", \"GATES_IT_SECRET\"]\n\
         [gate.given]\nargv = [\"FAKE\", \"env\", \"GATES_IT_GIVEN\"]\nenv = { GATES_IT_GIVEN = \"yes\" }\n\
         [gate.loud]\nargv = [\"FAKE\", \"print\", \"100000\"]\n\
         [policy.default]\ngates = [\"secret\", \"given\", \"loud\"]\n",
    );
    let Some(repo) = Repo::new("env-and-logs", &[(".atelier/gates.toml", &toml)]) else {
        return;
    };
    let cand = repo.candidate(&[("a.txt", "a\n")], &[]);
    let ws = repo.dir.display().to_string();
    let r = repo.gates(
        &[
            "run",
            "--cand",
            &cand,
            "--workspace",
            &ws,
            "--format",
            "json",
        ],
        &[("GATES_IT_SECRET", "leaked")],
    );
    assert_eq!(r.code, 0, "{}\n{}", r.stdout, r.stderr);
    let doc = r.json();
    let log = |i: usize| repo.blob(doc["gates"][i]["log"].as_str().unwrap());
    assert_eq!(log(0).trim(), "GATES_IT_SECRET unset");
    assert_eq!(log(1).trim(), "GATES_IT_GIVEN=yes");
    let loud = log(2);
    assert!(loud.len() <= 2048, "{}", loud.len());
    assert!(loud.contains("bytes truncated"));
}

#[test]
fn check_reports_problems_and_schema_prints() {
    let Some(repo) = Repo::new("check", &[]) else {
        return;
    };
    repo.write(&[(
        ".atelier/gates.toml",
        "v = 1\n[gate.t]\nargv = [\"gates-no-such-program-xyz\"]\n[policy.default]\ngates = [\"t\", \"u\"]\n",
    )]);
    let r = repo.gates(&["check", "--format", "compact"], &[]);
    assert_eq!(r.code, 1, "{}\n{}", r.stdout, r.stderr);
    assert!(
        r.stdout
            .contains("problem\tpolicy.default\tunknown gate `u`"),
        "{}",
        r.stdout
    );
    assert!(
        r.stdout
            .contains("problem\tgate.t\tprogram `gates-no-such-program-xyz`"),
        "{}",
        r.stdout
    );
    repo.write(&[(".atelier/gates.toml", &policy(PASS_AND_OPTIONAL_FAIL))]);
    let r = repo.gates(&["check", "--format", "compact"], &[]);
    assert_eq!(
        (r.code, r.stdout.as_str()),
        (0, "ok\t3\t2\n"),
        "{}",
        r.stderr
    );
    let r = repo.gates(&["schema"], &[]);
    assert_eq!(r.code, 0);
    assert!(r.stdout.contains("\"title\": \"atelier gates.toml (v1)\""));
}
