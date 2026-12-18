//! End-to-end tests of the `ledger` binary against real git repositories.
//! Each test builds its own world (bare remote + clones); see `common/mod.rs`.

// Clones are named a, b, c, d after their machines (alpha, beta, ...).
#![allow(clippy::unwrap_used, clippy::many_single_char_names)]

mod common;

use common::World;
use serde_json::Value;

fn ids(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap().to_owned())
        .collect()
}

fn ops(log: &Value) -> Vec<String> {
    log["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["op"].as_str().unwrap().to_owned())
        .collect()
}

// ---- init (§6, ADR 0010, 0019) --------------------------------------------------------

#[test]
fn init_writes_machine_id_and_init_event() {
    let w = World::new("init_writes");
    let a = w.clone("a");
    let out = a.init("alpha");
    assert_eq!(out["event"]["op"], "init");
    assert_eq!(out["event"]["machine"], "alpha");
    assert_eq!(out["event"]["v"], 1);
    let id = std::fs::read_to_string(a.ledger_dir().join("machine-id")).unwrap();
    assert_eq!(id.trim(), "alpha");
    assert_eq!(a.ok(&["status"])["pending"], 1);
}

#[test]
fn init_twice_fails() {
    let w = World::new("init_twice");
    let a = w.clone("a");
    a.init("alpha");
    assert!(
        a.err(&["init", "--machine", "other"])
            .contains("already initialized")
    );
}

#[test]
fn init_rejects_invalid_machine_id() {
    let w = World::new("init_invalid");
    let a = w.clone("a");
    let r = a.run(&["init", "--machine", "My Laptop"]);
    assert!(!r.ok);
}

#[test]
fn init_detects_machine_id_used_on_remote() {
    let w = World::new("init_reuse");
    let a = w.clone("a");
    a.init("alpha");
    a.ok(&["sync"]);
    let b = w.clone("b");
    assert!(
        b.err(&["init", "--machine", "alpha"])
            .contains("already used")
    );
    b.init("beta");
}

#[test]
fn offline_init_collision_is_caught_by_sync_before_folding() {
    let w = World::new("init_collision");
    let a = w.clone("a");
    a.init("alpha");
    a.ok(&["sync"]);
    let b = w.clone("b");
    b.ok(&["init", "--machine", "alpha", "--offline"]);
    assert!(b.err(&["sync"]).contains("used by another clone"));
    let status = b.ok(&["status"]);
    assert_eq!(status["pending"], 1, "pending events must be untouched");
    assert!(status["ledger"].is_null(), "nothing may be folded");
}

#[test]
fn commands_require_init() {
    let w = World::new("require_init");
    let a = w.clone("a");
    assert!(a.err(&["record", "HEAD"]).contains("not initialized"));
    assert!(a.err(&["sync"]).contains("not initialized"));
    // Read commands work without init.
    assert!(a.ok(&["status"])["machine"].is_null());
}

// ---- record / attest / promote / delete (§3, §6) ----------------------------------------------

#[test]
fn record_pins_tree_and_stores_meta_blob() {
    let w = World::new("record_meta");
    let a = w.clone("a");
    a.init("alpha");
    std::fs::write(a.dir.join("..").join("prompt-a.md"), "do the thing\n").unwrap();
    let prompt = a.dir.join("..").join("prompt-a.md");
    let prompt = prompt.to_str().unwrap();
    let out = a.ok(&[
        "record",
        "HEAD",
        "--group",
        "task1",
        "--change-id",
        "kxqy",
        "--meta",
        "model=opus",
        "--meta",
        &format!("prompt=@{prompt}"),
        "--meta",
        "handle=@@me",
    ]);
    let ev = &out["event"];
    let tree = a.tree("HEAD");
    assert_eq!(ev["op"], "record");
    assert_eq!(ev["tree"], tree.as_str());
    assert_eq!(ev["group"], "task1");
    assert_eq!(ev["change_id"], "kxqy");
    assert_eq!(ev["meta"]["model"], "opus");
    assert_eq!(ev["meta"]["handle"], "@me");
    let blob = ev["meta"]["prompt"]["blob"].as_str().unwrap();
    assert_eq!(a.git(&["cat-file", "-p", blob]), "do the thing\n");
    // The pin is a parentless commit wrapping the tree (ADR 0023).
    let pin = format!("refs/ledger/c/{tree}");
    assert_eq!(a.git(&["cat-file", "-t", &pin]).trim(), "commit");
    assert_eq!(a.rev(&format!("{pin}^{{tree}}")), tree);
    let parents = a.git(&["rev-list", "--parents", "-n1", &pin]);
    assert_eq!(
        parents.split_whitespace().count(),
        1,
        "pin commit has no parents"
    );
}

#[test]
fn record_accepts_a_tree_id_and_is_idempotent_on_pins() {
    let w = World::new("record_tree");
    let a = w.clone("a");
    a.init("alpha");
    let tree = a.tree("HEAD");
    a.ok(&["record", &tree]);
    a.ok(&["record", "HEAD"]);
    let show = a.ok(&["show", &tree]);
    assert_eq!(show["events"].as_array().unwrap().len(), 2);
}

#[test]
fn record_rejects_unknown_revision_and_duplicate_meta() {
    let w = World::new("record_errors");
    let a = w.clone("a");
    a.init("alpha");
    assert!(
        a.err(&["record", "no-such-rev"])
            .contains("does not resolve")
    );
    assert!(
        a.err(&["record", "HEAD", "--meta", "k=1", "--meta", "k=2"])
            .contains("duplicate")
    );
    assert!(
        a.err(&["record", "HEAD", "--meta", "k=@does-not-exist.txt"])
            .contains("does-not-exist")
    );
}

#[test]
fn attest_requires_recorded_candidate_and_accepts_all_outcomes() {
    let w = World::new("attest");
    let a = w.clone("a");
    a.init("alpha");
    assert!(
        a.err(&["attest", "HEAD", "--check", "t", "--outcome", "pass"])
            .contains("has not been recorded")
    );
    a.ok(&["record", "HEAD"]);
    for o in ["pass", "fail", "skip", "error"] {
        let out = a.ok(&["attest", "HEAD", "--check", "cargo-test", "--outcome", o]);
        assert_eq!(out["event"]["outcome"], o);
    }
    assert!(
        !a.run(&["attest", "HEAD", "--check", "t", "--outcome", "flaky"])
            .ok
    );
}

#[test]
fn promote_defaults_to_candidate_commit_and_why_finds_it() {
    let w = World::new("promote_why");
    let a = w.clone("a");
    a.init("alpha");
    let c = a.commit_file("f", "1\n");
    a.ok(&["record", &c, "--group", "g"]);
    let out = a.ok(&["promote", &c]);
    assert_eq!(out["event"]["commit"], c.as_str());
    assert_eq!(out["event"]["tree"], a.tree(&c).as_str());

    let why = a.ok(&["why", &c]);
    assert_eq!(why["via"], "promote");
    let cand = &why["candidates"][0];
    assert_eq!(cand["state"], "promoted");
    assert_eq!(ids(&cand["groups"]), ["g"]);
}

#[test]
fn promote_with_rebased_commit_records_both() {
    let w = World::new("promote_rebased");
    let a = w.clone("a");
    a.init("alpha");
    let candidate = a.commit_file("f", "1\n");
    a.ok(&["record", &candidate]);
    let landed = a.commit_file("g", "2\n"); // stands in for "rebased onto main"
    let out = a.ok(&["promote", &a.tree(&candidate), "--commit", &landed]);
    assert_eq!(out["event"]["tree"], a.tree(&candidate).as_str());
    assert_eq!(out["event"]["commit"], landed.as_str());
    assert_eq!(a.ok(&["why", &landed])["via"], "promote");
}

#[test]
fn promote_of_a_bare_tree_needs_commit() {
    let w = World::new("promote_tree");
    let a = w.clone("a");
    a.init("alpha");
    let tree = a.tree("HEAD");
    a.ok(&["record", &tree]);
    assert!(
        a.err(&["promote", &tree])
            .contains("does not resolve to a commit")
    );
}

#[test]
fn why_falls_back_to_tree_and_reports_unknown() {
    let w = World::new("why_tree");
    let a = w.clone("a");
    a.init("alpha");
    a.ok(&["record", "HEAD"]);
    assert_eq!(a.ok(&["why", "HEAD"])["via"], "tree");
    let other = a.commit_file("x", "x\n");
    let why = a.ok(&["why", &other]);
    assert!(why["via"].is_null());
    assert!(why["candidates"].as_array().unwrap().is_empty());
}

#[test]
fn resolves_must_name_a_decision_about_the_same_tree() {
    let w = World::new("resolves_validation");
    let a = w.clone("a");
    a.init("alpha");
    let c1 = a.commit_file("f", "1\n");
    let c2 = a.commit_file("f", "2\n");
    a.ok(&["record", &c1]);
    let rec2 = a.ok(&["record", &c2])["event"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let prom2 = a.ok(&["promote", &c2])["event"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        a.err(&["delete", &c1, "--resolves", "01JFG7TAC1D2E3F4G5H6J7K8M9"])
            .contains("no such event")
    );
    assert!(
        a.err(&["delete", &c2, "--resolves", &rec2])
            .contains("not a promote or delete")
    );
    assert!(
        a.err(&["delete", &c1, "--resolves", &prom2])
            .contains("different candidate")
    );
    a.ok(&["delete", &c2, "--resolves", &prom2]);
}

// ---- log / show / status (§4, §8) ------------------------------------------------------------

#[test]
fn log_filters_and_orders_newest_first() {
    let w = World::new("log_filters");
    let a = w.clone("a");
    a.init("alpha");
    let c1 = a.commit_file("f", "1\n");
    let c2 = a.commit_file("f", "2\n");
    a.ok(&["record", &c1, "--group", "g1"]);
    a.ok(&["record", &c2, "--group", "g2"]);
    a.ok(&["attest", &c1, "--check", "t", "--outcome", "pass"]);

    let all = a.ok(&["log"]);
    assert_eq!(ops(&all), ["attest", "record", "record", "init"]);
    assert!(all["events"][0]["pending"].as_bool().unwrap());

    assert_eq!(ops(&a.ok(&["log", "--group", "g1"])), ["attest", "record"]);
    assert_eq!(ops(&a.ok(&["log", "--candidate", &c2])), ["record"]);
    assert_eq!(ops(&a.ok(&["log", "-n", "1"])), ["attest"]);
    assert_eq!(ops(&a.ok(&["log", "--machine", "nobody"])).len(), 0);
}

#[test]
fn json_events_keep_canonical_field_order() {
    let w = World::new("json_order");
    let a = w.clone("a");
    a.init("alpha");
    let r = a.run(&["--json", "log"]);
    assert!(
        r.stdout.starts_with(r#"{"events":[{"v":1,"id":""#),
        "{}",
        r.stdout
    );
}

#[test]
fn show_unknown_candidate_fails() {
    let w = World::new("show_unknown");
    let a = w.clone("a");
    a.init("alpha");
    assert!(a.err(&["show", "HEAD"]).contains("has not been recorded"));
}

#[test]
fn human_output_and_errors() {
    let w = World::new("human");
    let a = w.clone("a");
    let r = a.run(&["--format", "human", "status"]);
    assert!(r.ok);
    assert!(r.stdout.contains("not initialized"));
    let r = a.run(&["--format", "human", "record", "HEAD"]);
    assert!(!r.ok);
    assert!(r.stdout.is_empty());
    assert!(r.stderr.starts_with("ledger: "), "{}", r.stderr);
    // Not a terminal, no flag: compact, and errors as one tab-separated line.
    let r = a.run(&["record", "HEAD"]);
    assert!(!r.ok);
    assert!(r.stdout.is_empty());
    assert_eq!(
        r.stderr.lines().collect::<Vec<_>>(),
        [
            "error\tnot-initialized\tledger is not initialized in this repository; run `ledger init --machine <id>`"
        ]
    );
}

// ---- sync (§7) -----------------------------------------------------------------------------

#[test]
fn offline_sync_folds_into_ledger_ref_and_is_idempotent() {
    let w = World::new("sync_offline");
    let a = w.clone("a");
    a.init("alpha");
    let prompt = a.dir.join("..").join("p.md");
    std::fs::write(&prompt, "p\n").unwrap();
    let rec = a.ok(&[
        "record",
        "HEAD",
        "--meta",
        &format!("prompt=@{}", prompt.display()),
    ]);
    let blob = rec["event"]["meta"]["prompt"]["blob"]
        .as_str()
        .unwrap()
        .to_owned();

    let s = a.ok(&["sync", "--offline"]);
    assert_eq!(s["folded"], 2);
    assert!(s["before"].is_null());
    let head = s["after"].as_str().unwrap().to_owned();
    assert_eq!(a.ok(&["status"])["pending"], 0);

    let files = a.git(&["ls-tree", "-r", "--name-only", "refs/ledger/main"]);
    assert!(files.contains("events/alpha.jsonl"));
    assert!(files.contains(&format!("blobs/{}/{blob}", &blob[..2])));
    let lines = a.git(&["show", "refs/ledger/main:events/alpha.jsonl"]);
    assert_eq!(lines.lines().count(), 2);
    assert!(!lines.contains('\r'));

    let again = a.ok(&["sync", "--offline"]);
    assert_eq!(again["folded"], 0);
    assert_eq!(again["after"], head.as_str());
    // Nothing touched the remote.
    assert!(!w.remote_has_ref("refs/ledger/main"));
}

#[test]
fn fold_skips_events_already_folded() {
    // Simulates a crash between updating the ref and truncating pending.jsonl.
    let w = World::new("fold_crash");
    let a = w.clone("a");
    a.init("alpha");
    a.ok(&["record", "HEAD"]);
    let pending = std::fs::read(a.ledger_dir().join("pending.jsonl")).unwrap();
    a.ok(&["sync", "--offline"]);
    std::fs::write(a.ledger_dir().join("pending.jsonl"), pending).unwrap();
    assert_eq!(
        a.ok(&["log"])["events"].as_array().unwrap().len(),
        2,
        "no duplicates shown"
    );
    assert_eq!(a.ok(&["sync", "--offline"])["folded"], 0);
    assert_eq!(a.ok(&["status"])["pending"], 0);
}

#[test]
fn two_machines_exchange_events_and_pins() {
    let w = World::new("sync_two");
    let a = w.clone("a");
    let b = w.clone("b");
    a.init("alpha");
    b.init("beta");
    let ca = a.commit_file("fa", "a\n");
    a.ok(&["record", &ca]);
    let s = a.ok(&["sync"]);
    assert!(s["pushed"].as_bool().unwrap());
    assert_eq!(s["pins_pushed"], 1);
    let tree_a = a.tree(&ca);
    assert!(w.remote_has_ref(&format!("refs/ledger/c/{tree_a}")));

    let cb = b.commit_file("fb", "b\n");
    b.ok(&["record", &cb]);
    let s = b.ok(&["sync"]);
    assert_eq!(s["merge"], "merge");
    assert_eq!(s["pins_fetched"], 1);
    // b now has a's pinned tree object, though it never had a's commit.
    assert_eq!(b.git(&["cat-file", "-t", &tree_a]).trim(), "tree");

    let s = a.ok(&["sync"]);
    assert_eq!(s["merge"], "fast_forward");
    let log = a.ok(&["log"]);
    let machines: Vec<&str> = log["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["machine"].as_str().unwrap())
        .collect();
    assert!(machines.contains(&"alpha") && machines.contains(&"beta"));
    assert_eq!(a.ok(&["show", &b.tree(&cb)])["state"], "recorded");

    // Each machine's file is only written by that machine.
    let tree = a.git(&["ls-tree", "-r", "--name-only", "refs/ledger/main"]);
    assert!(tree.contains("events/alpha.jsonl") && tree.contains("events/beta.jsonl"));
    assert_eq!(
        a.git(&["show", "refs/ledger/main:events/beta.jsonl"]),
        b.git(&["show", "refs/ledger/main:events/beta.jsonl"])
    );
}

#[test]
fn concurrent_histories_merge_without_losing_events() {
    let w = World::new("sync_concurrent");
    let a = w.clone("a");
    let b = w.clone("b");
    a.init("alpha");
    a.ok(&["sync"]);
    b.init("beta");
    b.ok(&["sync"]);
    a.ok(&["sync"]);
    // Both write, both sync without seeing each other in between.
    a.ok(&["record", "HEAD"]);
    b.ok(&["record", "HEAD"]);
    a.ok(&["sync"]);
    assert_eq!(b.ok(&["sync"])["merge"], "merge");
    a.ok(&["sync"]);
    for c in [&a, &b] {
        assert_eq!(c.ok(&["log"])["events"].as_array().unwrap().len(), 4);
    }
    assert_eq!(a.rev("refs/ledger/main"), b.rev("refs/ledger/main"));
}

#[test]
fn sync_with_nothing_to_do_pushes_nothing() {
    let w = World::new("sync_noop");
    let a = w.clone("a");
    a.init("alpha");
    a.ok(&["sync"]);
    let s = a.ok(&["sync"]);
    assert_eq!(s["folded"], 0);
    assert_eq!(s["merge"], "up_to_date");
    assert!(!s["pushed"].as_bool().unwrap());
}

#[test]
fn sync_rejects_bad_remote_names() {
    let w = World::new("sync_bad_remote");
    let a = w.clone("a");
    a.init("alpha");
    assert!(
        a.err(&["sync", "--remote", "https://example.com/x.git"])
            .contains("invalid remote")
    );
    assert!(!a.err(&["sync", "--remote", "nope"]).is_empty());
}

// ---- conflicts, resolves, gc (§4, §7, ADR 0012, 0015, 0017) ------------------------------------

#[test]
fn cross_machine_contradiction_is_reported_and_settled_with_resolves() {
    let w = World::new("conflict");
    let a = w.clone("a");
    let b = w.clone("b");
    a.init("alpha");
    b.init("beta");
    let c = a.commit_file("f", "1\n");
    a.git(&["push", "--quiet", "origin", "HEAD:main"]);
    a.ok(&["record", &c]);
    a.ok(&["sync"]);
    b.git(&["pull", "--quiet", "--ff-only", "origin", "main"]);

    let prom = a.ok(&["promote", &c])["event"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    a.ok(&["sync"]);
    b.ok(&["sync"]); // b must know the record before deciding about it
    let del = b.ok(&["delete", &c, "--reason", "nope"])["event"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let s = b.ok(&["sync"]);
    let conflicts = s["conflicts"].as_array().unwrap();
    assert_eq!(conflicts.len(), 1);
    assert_eq!(
        ids(&conflicts[0]["promoted_by"]),
        std::slice::from_ref(&prom)
    );
    assert_eq!(ids(&conflicts[0]["deleted_by"]), [del]);

    let st = b.ok(&["status"]);
    assert_eq!(st["candidates"]["conflict"], 1);
    assert_eq!(
        ops(&b.ok(&["log", "--conflicts"])),
        ["delete", "promote", "record"]
    );
    assert_eq!(b.ok(&["show", &c])["state"], "conflict");

    // gc leaves conflicted candidates alone.
    assert!(b.ok(&["gc"])["dropped"].as_array().unwrap().is_empty());

    // Settle: b deletes again, overriding a's promote.
    b.ok(&["delete", &c, "--resolves", &prom]);
    let s = b.ok(&["sync"]);
    assert!(s["conflicts"].as_array().unwrap().is_empty());
    assert_eq!(s["pins_deleted_remotely"], 1);
    let tree = a.tree(&c);
    assert!(!w.remote_has_ref(&format!("refs/ledger/c/{tree}")));

    // gc drops the local pin on both machines; a's next sync doesn't re-push it.
    assert_eq!(
        ids(&b.ok(&["gc", "--dry-run"])["dropped"]),
        std::slice::from_ref(&tree)
    );
    assert!(
        b.git(&["for-each-ref", &format!("refs/ledger/c/{tree}")])
            .contains(&tree),
        "dry run keeps the pin"
    );
    b.ok(&["gc"]);
    assert!(b.git(&["for-each-ref", "refs/ledger/c/"]).is_empty());
    a.ok(&["sync"]);
    assert!(!w.remote_has_ref(&format!("refs/ledger/c/{tree}")));
    assert_eq!(a.ok(&["show", &tree])["state"], "deleted");
    a.ok(&["gc"]);
    assert!(a.git(&["for-each-ref", "refs/ledger/c/"]).is_empty());
    // A deleted, gc'd candidate can still be shown by tree id.
    assert_eq!(a.ok(&["show", &tree])["pinned"], false);
}

#[test]
fn same_machine_later_decision_supersedes() {
    let w = World::new("supersede");
    let a = w.clone("a");
    a.init("alpha");
    a.ok(&["record", "HEAD"]);
    a.ok(&["promote", "HEAD"]);
    a.ok(&["delete", "HEAD"]);
    let st = a.ok(&["status"]);
    assert_eq!(st["candidates"]["deleted"], 1);
    assert!(st["conflicts"].as_array().unwrap().is_empty());
}

// ---- cache (ADR 0009) ------------------------------------------------------------------------

#[test]
fn cache_is_disposable() {
    let w = World::new("cache");
    let a = w.clone("a");
    a.init("alpha");
    a.ok(&["record", "HEAD", "--group", "g"]);
    a.ok(&["sync", "--offline"]);
    let before = a.ok(&["log"]);
    std::fs::remove_file(a.ledger_dir().join("cache.db")).unwrap();
    assert_eq!(a.ok(&["log"]), before);
    std::fs::write(a.ledger_dir().join("cache.db"), b"not a database").unwrap();
    assert_eq!(a.ok(&["log"]), before);
}

#[test]
fn git_dir_flag_works_from_elsewhere() {
    let w = World::new("git_dir_flag");
    let a = w.clone("a");
    a.init("alpha");
    let other = w.clone("other");
    let git_dir = a.dir.join(".git");
    let st = other.ok(&["--git-dir", git_dir.to_str().unwrap(), "status"]);
    assert_eq!(st["machine"], "alpha");
}

// ---- merge safety, last sync, lock (ADR 0020) -------------------------------------------------

#[test]
fn merge_keeps_newer_copy_of_another_machines_file() {
    // A mirror remote holds an older copy of beta's file. Merging with it
    // must not drop beta's later events.
    let w = World::new("merge_newer_copy");
    let mirror = w.bare("mirror");
    let mirror = mirror.to_str().unwrap();
    let b = w.clone("b");
    b.git(&["remote", "add", "mirror", mirror]);
    b.init("beta");
    b.ok(&["sync"]);
    b.ok(&["sync", "--remote", "mirror"]); // mirror: beta has 1 event
    b.ok(&["record", "HEAD"]);
    b.ok(&["sync"]); // origin: beta has 2 events

    let c = w.clone("c");
    c.git(&["remote", "add", "mirror", mirror]);
    c.init("gamma");
    c.ok(&["sync"]); // c sees beta's 2 events

    // d writes to the mirror only, so the mirror diverges from c's history.
    let d = w.clone("d");
    d.git(&["remote", "add", "mirror", mirror]);
    d.ok(&["init", "--machine", "delta", "--offline"]);
    d.ok(&["sync", "--remote", "mirror"]);

    let s = c.ok(&["sync", "--remote", "mirror"]);
    assert_eq!(s["merge"], "merge");
    let beta_events = c.ok(&["log", "--machine", "beta"]);
    assert_eq!(
        ops(&beta_events),
        ["record", "init"],
        "beta's record must survive"
    );
    let mirror_copy = c.git(&["show", "refs/ledger/main:events/beta.jsonl"]);
    assert_eq!(mirror_copy.lines().count(), 2);
    // And the mirror now has the newer copy too.
    d.ok(&["sync", "--remote", "mirror"]);
    assert_eq!(
        ops(&d.ok(&["log", "--machine", "beta"])),
        ["record", "init"]
    );
}

#[test]
fn status_reports_last_online_sync() {
    let w = World::new("last_sync");
    let a = w.clone("a");
    a.init("alpha");
    assert!(a.ok(&["status"])["last_sync"].is_null());
    a.ok(&["sync", "--offline"]);
    assert!(
        a.ok(&["status"])["last_sync"].is_null(),
        "offline sync doesn't count"
    );
    a.ok(&["sync"]);
    let last = &a.ok(&["status"])["last_sync"];
    assert_eq!(last["remote"], "origin");
    assert!(last["at"].as_str().unwrap().ends_with('Z'));
    assert!(
        a.run(&["--format", "human", "status"])
            .stdout
            .contains("with origin")
    );
}

#[test]
fn writers_time_out_when_the_lock_is_held() {
    let w = World::new("lock_timeout");
    let a = w.clone("a");
    a.init("alpha");
    let held = std::fs::OpenOptions::new()
        .write(true)
        .open(a.ledger_dir().join("lock"))
        .unwrap();
    held.lock().unwrap();

    let r = a.run_env(
        &["--json", "record", "HEAD"],
        &[("LEDGER_LOCK_TIMEOUT", "1")],
    );
    assert!(!r.ok);
    let err = &r.json()["error"];
    assert_eq!(err["kind"], "lock-timeout");
    assert!(
        err["message"]
            .as_str()
            .unwrap()
            .contains("another ledger process holds")
    );
    // Readers don't take the lock.
    assert_eq!(a.ok(&["status"])["pending"], 1);

    drop(held);
    a.ok(&["record", "HEAD"]);
}

// ---- SHA-256 repositories (ADR 0022) ---------------------------------------------------------

#[test]
fn sha256_repositories_work_end_to_end() {
    let w = World::sha256("sha256");
    let a = w.clone("a");
    let b = w.clone("b");
    assert_eq!(
        a.git(&["rev-parse", "--show-object-format"]).trim(),
        "sha256"
    );
    a.init("alpha");
    b.init("beta");
    let prompt = a.dir.join("..").join("p256.md");
    std::fs::write(&prompt, "p\n").unwrap();
    let rec = a.ok(&[
        "record",
        "HEAD",
        "--meta",
        &format!("prompt=@{}", prompt.display()),
    ]);
    let tree = a.tree("HEAD");
    assert_eq!(tree.len(), 64);
    assert_eq!(rec["event"]["tree"], tree.as_str());
    assert_eq!(
        rec["event"]["meta"]["prompt"]["blob"]
            .as_str()
            .unwrap()
            .len(),
        64
    );
    a.ok(&["attest", "HEAD", "--check", "t", "--outcome", "pass"]);
    a.ok(&["sync"]);
    assert!(w.remote_has_ref(&format!("refs/ledger/c/{tree}")));

    let s = b.ok(&["sync"]);
    assert_eq!(s["merge"], "merge");
    assert_eq!(b.ok(&["show", &tree])["state"], "recorded");
    b.ok(&["promote", "HEAD"]);
    assert_eq!(b.ok(&["why", "HEAD"])["via"], "promote");
    b.ok(&["delete", "HEAD"]);
    assert_eq!(b.ok(&["sync"])["pins_deleted_remotely"], 1);
    assert!(!w.remote_has_ref(&format!("refs/ledger/c/{tree}")));
    assert_eq!(ids(&b.ok(&["gc"])["dropped"]), std::slice::from_ref(&tree));
}

#[test]
fn pin_commits_are_identical_across_machines() {
    // Both machines pin the same tree independently; their pin refs must
    // agree, or the non-force fetch/push of refs/ledger/c/* would fail.
    let w = World::new("pin_determinism");
    let a = w.clone("a");
    let b = w.clone("b");
    a.init("alpha");
    b.init("beta");
    let tree = a.tree("HEAD");
    a.ok(&["record", "HEAD"]);
    b.ok(&["record", "HEAD"]);
    let pin = format!("refs/ledger/c/{tree}");
    assert_eq!(a.rev(&pin), b.rev(&pin));
    a.ok(&["sync"]);
    b.ok(&["sync"]);
    a.ok(&["sync"]);
    assert_eq!(a.rev(&pin), b.rev(&pin));
    assert!(w.remote_has_ref(&pin));
}
