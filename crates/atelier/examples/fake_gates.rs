//! Test double for the `gates` tool (docs/gates-spec.md, "Runner"), used by
//! crates/atelier/tests/jobs.rs. Not shipped.
//!
//! `fake_gates run --cand <tree> --workspace <path> [--policy <p>] --format json`
//! checks that the workspace's tree is `<tree>`, attests one required gate
//! `test` (and an optional `lint`) to the ledger with a log blob, and prints
//! the JSON report. `FAKE_GATES_MODE`: `pass` (default), `fail` (required
//! gate fails, exit 1), `optional-fail` (only `lint` fails, exit 0),
//! `error` (exit 3 before running anything).

use std::path::Path;
use std::process::Command;

use ledger::cli::{AttestArgs, MetaArgs, OutcomeArg};

/// `ATELIER_<NAME>` or the name, as atelier finds tools.
fn program(name: &str) -> String {
    std::env::var(format!("ATELIER_{}", name.to_uppercase().replace('-', "_")))
        .ok()
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| name.to_owned())
}

fn run(dir: &Path, prog: &str, args: &[&str]) -> String {
    let out = Command::new(program(prog))
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap_or_else(|e| fail(&format!("{prog}: {e}")));
    if !out.status.success() {
        fail(&format!(
            "{prog} {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn fail(msg: &str) -> ! {
    eprintln!("fake gates: {msg}");
    std::process::exit(2);
}

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1).cloned())
}

fn attest(root: &Path, tree: &str, check: &str, pass: bool) -> String {
    let store = ledger::store::Store::discover_from(root).unwrap_or_else(|e| fail(&e.to_string()));
    let log = std::env::temp_dir().join(format!("fake-gates-{}-{check}.log", std::process::id()));
    std::fs::write(
        &log,
        format!("{check}: {}\n", if pass { "ok" } else { "1 failure" }),
    )
    .unwrap_or_else(|e| fail(&e.to_string()));
    let meta = format!("log=@{}", log.display())
        .parse()
        .unwrap_or_else(|e: ledger::Error| fail(&e.to_string()));
    let out = ledger::commands::attest(
        &store,
        &AttestArgs {
            candidate: tree.to_owned(),
            check: check.to_owned(),
            outcome: if pass {
                OutcomeArg::Pass
            } else {
                OutcomeArg::Fail
            },
            meta: MetaArgs {
                entries: vec![meta],
            },
        },
    )
    .unwrap_or_else(|e| fail(&format!("attest: {e}")));
    let _ = std::fs::remove_file(&log);
    let doc: serde_json::Value = serde_json::from_str(&out.json).unwrap_or_default();
    doc["event"]["meta"]["log"]["blob"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) != Some("run") {
        fail("usage: fake_gates run --cand <tree> --workspace <path> --format json");
    }
    let mode = std::env::var("FAKE_GATES_MODE").unwrap_or_else(|_| "pass".into());
    if mode == "error" {
        eprintln!("fake gates: broken on purpose");
        std::process::exit(3);
    }
    let cand = flag(&args, "--cand").unwrap_or_else(|| fail("--cand is required"));
    let ws = flag(&args, "--workspace").unwrap_or_else(|| fail("--workspace is required"));
    let ws = Path::new(&ws);
    eprintln!("fake gates: checking {cand}");
    run(ws, "jj", &["util", "snapshot"]);
    let commit = run(
        ws,
        "jj",
        &[
            "--ignore-working-copy",
            "log",
            "--no-graph",
            "-r",
            "@",
            "-T",
            "commit_id",
        ],
    );
    let tree = run(ws, "git", &["rev-parse", &format!("{commit}^{{tree}}")]);
    if tree != cand {
        fail(&format!("workspace tree {tree} is not --cand {cand}"));
    }
    let test_ok = mode != "fail";
    let lint_ok = mode != "optional-fail";
    let test_log = attest(ws, &cand, "test", test_ok);
    let lint_log = attest(ws, &cand, "lint", lint_ok);
    let outcome = |ok: bool| if ok { "passed" } else { "failed" };
    let doc = serde_json::json!({
        "v": 1,
        "candidate": cand,
        "policy": flag(&args, "--policy"),
        "passed": test_ok,
        "gates": [
            {"name": "test", "outcome": outcome(test_ok), "required": true,
             "exit_code": i32::from(!test_ok), "log": test_log, "duration_s": 0.1},
            {"name": "lint", "outcome": outcome(lint_ok), "required": false,
             "exit_code": i32::from(!lint_ok), "log": lint_log, "duration_s": 0.1},
        ],
    });
    println!("{doc}");
    std::process::exit(i32::from(!test_ok));
}
