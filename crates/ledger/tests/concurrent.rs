//! Several `ledger` processes append to `pending.jsonl` while a reader reads
//! it without the lock (as `atelier-view` and `ledger status` do). Every read
//! must succeed and see only whole events; no append may be lost. Runs on
//! every OS (ADR 0038).

#![allow(clippy::unwrap_used)]

mod common;

use std::sync::atomic::{AtomicBool, Ordering};

use common::World;
use ledger::store::Store;

#[test]
fn appends_from_many_processes_under_a_concurrent_reader() {
    let w = World::new("concurrent-appends");
    let a = w.clone("a");
    a.init("a");
    let commit = a.commit_file("f", "x\n");
    let store = Store::discover_from(&a.dir.join(".git")).unwrap();
    let before = store.read_pending().unwrap().len();

    let writers = 4;
    let each = 5;
    let done = AtomicBool::new(false);
    let reads = std::thread::scope(|s| {
        let git_dir = a.dir.join(".git");
        let done = &done;
        let reader = s.spawn(move || {
            let store = Store::discover_from(&git_dir).unwrap();
            let mut reads = 0;
            while !done.load(Ordering::Relaxed) {
                let events = store.read_pending().unwrap();
                assert!(events.len() >= before);
                reads += 1;
            }
            reads
        });
        let handles: Vec<_> = (0..writers)
            .map(|i| {
                let (a, commit) = (&a, &commit);
                s.spawn(move || {
                    for j in 0..each {
                        a.ok(&["record", commit, "--group", &format!("w{i}-{j}")]);
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        done.store(true, Ordering::Relaxed);
        reader.join().unwrap()
    });
    assert!(reads > 0);
    let records = store
        .read_pending()
        .unwrap()
        .iter()
        .filter(|e| matches!(e.op, ledger::event::Op::Record(_)))
        .count();
    assert_eq!(records, writers * each, "no append lost");
}
