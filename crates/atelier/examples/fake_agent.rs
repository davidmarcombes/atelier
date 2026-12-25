//! Test double for an agent CLI (crates/atelier/tests/jobs.rs). Not shipped.
//!
//! `fake_agent --version` prints `fake-agent 1.2.3 (test build)`.
//! `fake_agent <job-id>` reads the prompt on stdin, then acts on
//! `FAKE_AGENT_MODE`:
//!
//! - `edit` (default): write `$FAKE_AGENT_FILE` (default `fake.txt`) in the
//!   working directory, creating its directory;
//! - `nochange`: change nothing;
//! - `fail`: print an error result and exit 1;
//! - `sleep`: start a grandchild that sleeps too, write both pids to
//!   `$FAKE_AGENT_PIDS`, then sleep `$FAKE_AGENT_SLEEP` seconds (default
//!   300) before editing.
//!
//! It prints a result line in the `claude-code-json` shape on stdout, and on
//! stderr its arguments and the variables named in `$FAKE_AGENT_SHOW`
//! (comma-separated), as `fake agent: NAME=value` or `NAME unset`.
//!
//! Given a reviewer prompt (it starts with `You are reviewing`), it writes
//! `reviewer-was-here.txt` (which atelier must discard) and answers every
//! numbered checklist item with `$FAKE_REVIEWER` (default `met`; `garbage`
//! answers without a verdict block).

use std::io::Read as _;
use std::time::Duration;

const RESULT: &str = r#"{"type":"result","subtype":"success","is_error":false,"num_turns":3,"total_cost_usd":0.5,"usage":{"input_tokens":100,"cache_creation_input_tokens":20,"cache_read_input_tokens":1000,"output_tokens":50},"modelUsage":{"fake-model-1":{"costUSD":0.5}},"result":"Edited the file. I couldn't run python.","permission_denials":[{"tool_name":"Bash","tool_use_id":"toolu_0","tool_input":{"command":"python gen.py"}}]}"#;
const ERROR: &str = r#"{"type":"result","subtype":"error_max_budget_usd","is_error":true,"num_turns":1,"total_cost_usd":0.01,"usage":{"input_tokens":0,"cache_creation_input_tokens":0,"cache_read_input_tokens":0,"output_tokens":0}}"#;

fn sleep_secs() -> u64 {
    std::env::var("FAKE_AGENT_SLEEP")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(300)
}

/// Answer a reviewer prompt: one verdict per numbered checklist item.
fn review(prompt: &str) {
    let _ = std::fs::write("reviewer-was-here.txt", "scratch\n");
    let verdict = std::env::var("FAKE_REVIEWER").unwrap_or_else(|_| "met".into());
    let checklist = prompt
        .split("## The checklist")
        .nth(1)
        .and_then(|s| s.split("## ").next())
        .unwrap_or_default();
    let items = checklist
        .lines()
        .filter(|l| {
            l.split_once(". ")
                .is_some_and(|(n, _)| n.parse::<u32>().is_ok())
        })
        .count();
    let entries: Vec<serde_json::Value> = (1..=items)
        .map(|i| {
            // Only the first item gets the chosen verdict; the rest are met.
            let v = if i == 1 { verdict.as_str() } else { "met" };
            serde_json::json!({"item": i, "verdict": v, "reason": format!("item {i}: {v}")})
        })
        .collect();
    let answer = if verdict == "garbage" {
        "I looked around.".to_owned()
    } else {
        format!(
            "Checked it.\n\n```json\n{}\n```\n",
            serde_json::json!({ "checklist": entries })
        )
    };
    let result = serde_json::json!({
        "type": "result", "subtype": "success", "is_error": false, "num_turns": 1,
        "total_cost_usd": 0.05, "result": answer,
    });
    println!("{result}");
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--version") {
        println!("fake-agent 1.2.3 (test build)");
        return;
    }
    if args.first().map(String::as_str) == Some("--grandchild") {
        std::thread::sleep(Duration::from_secs(sleep_secs()));
        return;
    }
    let job = args.first().cloned().unwrap_or_default();
    let mut prompt = String::new();
    let _ = std::io::stdin().read_to_string(&mut prompt);
    eprintln!("fake agent: job {job}, prompt of {} bytes", prompt.len());
    eprintln!("fake agent: args {args:?}");
    for name in std::env::var("FAKE_AGENT_SHOW")
        .unwrap_or_default()
        .split(',')
        .filter(|n| !n.is_empty())
    {
        match std::env::var(name) {
            Ok(v) => eprintln!("fake agent: {name}={v}"),
            Err(_) => eprintln!("fake agent: {name} unset"),
        }
    }
    if prompt.starts_with("You are reviewing") {
        review(&prompt);
        return;
    }
    let mode = std::env::var("FAKE_AGENT_MODE").unwrap_or_else(|_| "edit".into());
    match mode.as_str() {
        "nochange" => {}
        "fail" => {
            println!("{ERROR}");
            std::process::exit(1);
        }
        "sleep" => {
            let exe = std::env::current_exe().expect("current exe");
            // Left running on purpose: the tests check that atelier kills it.
            #[allow(clippy::zombie_processes)]
            let grandchild = std::process::Command::new(exe)
                .arg("--grandchild")
                .spawn()
                .expect("spawn grandchild");
            if let Ok(path) = std::env::var("FAKE_AGENT_PIDS") {
                let _ = std::fs::write(
                    path,
                    format!("{} {}\n", std::process::id(), grandchild.id()),
                );
            }
            std::thread::sleep(Duration::from_secs(sleep_secs()));
            std::fs::write("fake.txt", format!("slept, then edited by job {job}\n"))
                .expect("write");
        }
        _ => {
            let file = std::env::var("FAKE_AGENT_FILE").unwrap_or_else(|_| "fake.txt".into());
            let path = std::path::Path::new(&file);
            if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
                std::fs::create_dir_all(dir).expect("create the file's directory");
            }
            std::fs::write(path, format!("edited by job {job}\n")).expect("write the file");
        }
    }
    println!("{RESULT}");
}
