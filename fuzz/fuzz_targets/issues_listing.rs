//! Any bytes as `git-bug bug --format json` output: parsing never panics, and
//! every graph query is total over whatever was accepted (dangling ids,
//! cycles, duplicate and malformed labels included).
#![no_main]

use issues::gitbug::parse_list;
use issues::graph::Graph;
use issues::model::{Issue, Kind, Relation};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let Ok(raw) = parse_list(text) else {
        return;
    };
    let g = Graph::new(raw.iter().map(Issue::from_raw).collect());
    let _ = g.ready(None);
    let _ = g.ready(Some(Kind::Bug));
    let _ = issues::lint::findings(&g);
    for rel in [Relation::BlockedBy, Relation::Parent, Relation::FoundIn] {
        let _ = g.cycles(rel);
    }
    for issue in g.issues() {
        let _ = g.relations(issue);
        let _ = g.unblocked_by_closing(&issue.id);
        let _ = g.hierarchy(&issue.id);
        let _ = g.blocked_by_tree(&issue.id);
        let _ = g.blocks_tree(&issue.id);
        let _ = g.resolve(&issue.human_id);
        let _ = g.would_cycle(Relation::Parent, &issue.id, &issue.id);
    }
});
