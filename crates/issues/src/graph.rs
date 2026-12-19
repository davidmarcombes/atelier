//! Pure: computed relations over a set of issues. Reverse directions (blocks,
//! children, discoveries) are derived here, never stored (spec §2).

use std::collections::{BTreeSet, HashMap, HashSet};

use crate::Result;
use crate::model::{self, Issue, Kind, Prio, Relation};

/// All issues of a repository, indexed by full id.
#[derive(Debug, Clone)]
pub struct Graph {
    issues: Vec<Issue>,
    index: HashMap<String, usize>,
}

/// A node of a rendered tree. `id` may name an issue that does not exist
/// (a dangling relation); `repeat` marks a node already shown higher up
/// (diamond or cycle), whose children are not expanded again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub id: String,
    pub repeat: bool,
    pub children: Vec<Node>,
}

/// Status of a relation target, which may not exist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefStatus {
    Open,
    Closed,
    Missing,
}

impl RefStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            RefStatus::Open => "open",
            RefStatus::Closed => "closed",
            RefStatus::Missing => "missing",
        }
    }
}

/// A relation target as shown to users.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueRef {
    pub id: String,
    pub short: String,
    /// `None` when the target does not exist.
    pub title: Option<String>,
    pub status: RefStatus,
}

/// Stored and computed relations of one issue (spec §2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relations {
    pub blocked_by: Vec<IssueRef>,
    pub blocks: Vec<IssueRef>,
    pub parent: Vec<IssueRef>,
    pub children: Vec<IssueRef>,
    pub found_in: Vec<IssueRef>,
    pub discoveries: Vec<IssueRef>,
}

/// Sort key for "most urgent first, then oldest": `p:`, creation, id.
/// Issues without a `p:` label sort after `p:3`.
fn order_key(issue: &Issue) -> (u8, i64, u64, &str) {
    (
        issue.prio().map_or(Prio::MAX + 1, Prio::get),
        issue.created,
        issue.created_lamport,
        &issue.id,
    )
}

impl Graph {
    pub fn new(issues: Vec<Issue>) -> Graph {
        let index = issues
            .iter()
            .enumerate()
            .map(|(i, issue)| (issue.id.clone(), i))
            .collect();
        Graph { issues, index }
    }

    pub fn issues(&self) -> &[Issue] {
        &self.issues
    }

    pub fn get(&self, full_id: &str) -> Option<&Issue> {
        self.index.get(full_id).map(|&i| &self.issues[i])
    }

    /// Resolve a user-given id or prefix.
    pub fn resolve(&self, query: &str) -> Result<&Issue> {
        model::resolve(&self.issues, query)
    }

    /// Issues that store `rel` pointing at `full_id`: for `BlockedBy` the
    /// issues it blocks, for `Parent` its children, for `FoundIn` its
    /// discoveries. Sorted most urgent first.
    pub fn reverse(&self, rel: Relation, full_id: &str) -> Vec<&Issue> {
        let mut out: Vec<&Issue> = self
            .issues
            .iter()
            .filter(|i| i.relation(rel).iter().any(|t| t == full_id))
            .collect();
        out.sort_by(|a, b| order_key(a).cmp(&order_key(b)));
        out
    }

    /// `id` as a reference, whether or not it exists.
    pub fn reference(&self, id: &str) -> IssueRef {
        match self.get(id) {
            Some(i) => IssueRef {
                id: i.id.clone(),
                short: i.short().to_owned(),
                title: Some(i.title.clone()),
                status: if i.is_open() {
                    RefStatus::Open
                } else {
                    RefStatus::Closed
                },
            },
            None => IssueRef {
                id: id.to_owned(),
                short: model::short(id).to_owned(),
                title: None,
                status: RefStatus::Missing,
            },
        }
    }

    /// Stored relations of `issue` plus the computed reverse ones.
    pub fn relations(&self, issue: &Issue) -> Relations {
        let refs = |ids: &[String]| ids.iter().map(|id| self.reference(id)).collect();
        let rev = |rel| {
            self.reverse(rel, &issue.id)
                .iter()
                .map(|i| self.reference(&i.id))
                .collect()
        };
        Relations {
            blocked_by: refs(&issue.blocked_by),
            blocks: rev(Relation::BlockedBy),
            parent: refs(&issue.parents),
            children: rev(Relation::Parent),
            found_in: refs(&issue.found_in),
            discoveries: rev(Relation::FoundIn),
        }
    }

    /// `blocked-by` targets that still block: open, or unknown (a dangling id
    /// counts as blocking).
    pub fn open_blockers<'a>(&self, issue: &'a Issue) -> Vec<&'a str> {
        issue
            .blocked_by
            .iter()
            .filter(|t| self.get(t).is_none_or(Issue::is_open))
            .map(String::as_str)
            .collect()
    }

    pub fn is_blocked(&self, issue: &Issue) -> bool {
        !self.open_blockers(issue).is_empty()
    }

    /// The ready queue (spec §5): open, no `state:` label, not an epic, every
    /// `blocked-by` target closed. Sorted by `p:`, then creation time.
    pub fn ready(&self, kind: Option<Kind>) -> Vec<&Issue> {
        let mut out: Vec<&Issue> = self
            .issues
            .iter()
            .filter(|i| i.is_open() && !i.doing && !i.review && !i.is_epic() && !self.is_blocked(i))
            .filter(|i| kind.is_none_or(|k| i.kinds.contains(&k)))
            .collect();
        out.sort_by(|a, b| order_key(a).cmp(&order_key(b)));
        out
    }

    /// Open issues that become unblocked once `full_id` is closed: those it
    /// blocks whose other blockers are all closed already.
    pub fn unblocked_by_closing(&self, full_id: &str) -> Vec<&Issue> {
        self.reverse(Relation::BlockedBy, full_id)
            .into_iter()
            .filter(|i| {
                let open = self.open_blockers(i);
                i.is_open() && open.contains(&full_id) && open.iter().all(|t| *t == full_id)
            })
            .collect()
    }

    /// Would storing `rel` from `from` to `to` create a cycle (including a
    /// self-reference)?
    pub fn would_cycle(&self, rel: Relation, from: &str, to: &str) -> bool {
        from == to || self.reaches(rel, to, from)
    }

    /// Is `goal` reachable from `start` by following stored `rel` edges?
    fn reaches(&self, rel: Relation, start: &str, goal: &str) -> bool {
        let mut seen = HashSet::new();
        let mut stack = vec![start];
        while let Some(id) = stack.pop() {
            if id == goal {
                return true;
            }
            if !seen.insert(id) {
                continue;
            }
            if let Some(issue) = self.get(id) {
                stack.extend(issue.relation(rel).iter().map(String::as_str));
            }
        }
        false
    }

    /// Cycles among stored `rel` edges, each as a list of full ids starting
    /// at its smallest id. Every cyclic component yields at least one cycle.
    pub fn cycles(&self, rel: Relation) -> Vec<Vec<String>> {
        #[derive(Clone, Copy, PartialEq)]
        enum Color {
            Gray,
            Black,
        }
        fn visit<'a>(
            g: &'a Graph,
            rel: Relation,
            id: &'a str,
            color: &mut HashMap<&'a str, Color>,
            stack: &mut Vec<&'a str>,
            found: &mut BTreeSet<Vec<String>>,
        ) {
            color.insert(id, Color::Gray);
            stack.push(id);
            if let Some(issue) = g.get(id) {
                for next in issue.relation(rel) {
                    match color.get(next.as_str()) {
                        Some(Color::Gray) => {
                            let start = stack.iter().position(|s| *s == next).unwrap_or(0);
                            let mut cycle: Vec<String> =
                                stack[start..].iter().map(|s| (*s).to_owned()).collect();
                            let min = (0..cycle.len()).min_by_key(|&i| &cycle[i]).unwrap_or(0);
                            cycle.rotate_left(min);
                            found.insert(cycle);
                        }
                        Some(Color::Black) => {}
                        None => visit(g, rel, next, color, stack, found),
                    }
                }
            }
            stack.pop();
            color.insert(id, Color::Black);
        }

        let mut color = HashMap::new();
        let mut found = BTreeSet::new();
        for issue in &self.issues {
            if !color.contains_key(issue.id.as_str()) {
                visit(
                    self,
                    rel,
                    &issue.id,
                    &mut color,
                    &mut Vec::new(),
                    &mut found,
                );
            }
        }
        found.into_iter().collect()
    }

    /// The topmost ancestor of `full_id`, following the first `parent:` label
    /// (stops at a cycle or a dangling parent).
    pub fn root_ancestor<'a>(&'a self, full_id: &'a str) -> &'a str {
        let mut seen = HashSet::new();
        let mut id = full_id;
        while seen.insert(id) {
            match self.get(id).and_then(|i| i.parents.first()) {
                Some(p) if self.get(p).is_some() => id = p,
                _ => break,
            }
        }
        id
    }

    /// Tree of children, rooted at `full_id`'s topmost ancestor.
    pub fn hierarchy(&self, full_id: &str) -> Node {
        let root = self.root_ancestor(full_id).to_owned();
        tree(&root, &|id| {
            self.reverse(Relation::Parent, id)
                .into_iter()
                .map(|i| i.id.clone())
                .collect()
        })
    }

    /// What `full_id` waits on, transitively (`blocked-by` edges).
    pub fn blocked_by_tree(&self, full_id: &str) -> Node {
        tree(full_id, &|id| {
            self.get(id).map_or_default(|i| i.blocked_by.clone())
        })
    }

    /// What waits on `full_id`, transitively (reverse `blocked-by` edges).
    pub fn blocks_tree(&self, full_id: &str) -> Node {
        tree(full_id, &|id| {
            self.reverse(Relation::BlockedBy, id)
                .into_iter()
                .map(|i| i.id.clone())
                .collect()
        })
    }
}

/// Depth-first tree from `root`; nodes seen before are marked `repeat`.
fn tree(root: &str, next: &dyn Fn(&str) -> Vec<String>) -> Node {
    fn build(id: String, next: &dyn Fn(&str) -> Vec<String>, seen: &mut HashSet<String>) -> Node {
        if !seen.insert(id.clone()) {
            return Node {
                id,
                repeat: true,
                children: Vec::new(),
            };
        }
        let children = next(&id)
            .into_iter()
            .map(|c| build(c, next, seen))
            .collect();
        Node {
            id,
            repeat: false,
            children,
        }
    }
    build(root.to_owned(), next, &mut HashSet::new())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::gitbug::{RawIssue, Status};

    /// Full id from a one-letter name: `"a"` → `"aaaa…a"`.
    fn id(name: &str) -> String {
        name.repeat(model::ID_LEN)
    }

    fn issue(name: &str, status: Status, created: i64, labels: &[String]) -> Issue {
        let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
        Issue::from_raw(&RawIssue::new(&id(name), name, status, created, &labels))
    }

    fn rel(r: Relation, name: &str) -> String {
        model::relation_label(r, &id(name))
    }

    fn l(s: &str) -> String {
        s.to_owned()
    }

    fn names(issues: &[&Issue]) -> Vec<String> {
        issues.iter().map(|i| i.title.clone()).collect()
    }

    use Relation::{BlockedBy, FoundIn, Parent};
    use Status::{Closed, Open};

    #[test]
    fn ready_sorts_by_prio_then_age_and_skips_states_epics_and_closed() {
        let g = Graph::new(vec![
            issue("a", Open, 30, &[l("type:bug"), l("p:1")]),
            issue("b", Open, 20, &[l("type:feat"), l("p:1")]),
            issue("c", Open, 99, &[l("type:bug"), l("p:0")]),
            issue("d", Open, 1, &[l("type:bug")]),
            issue("e", Open, 1, &[l("type:bug"), l("p:0"), l("state:doing")]),
            issue("g", Open, 1, &[l("type:bug"), l("p:0"), l("state:review")]),
            issue("f", Open, 1, &[l("type:epic"), l("p:0")]),
            issue("1", Closed, 1, &[l("type:bug"), l("p:0")]),
        ]);
        assert_eq!(names(&g.ready(None)), ["c", "b", "a", "d"]);
        assert_eq!(names(&g.ready(Some(Kind::Bug))), ["c", "a", "d"]);
    }

    #[test]
    fn blocked_until_every_blocker_is_closed() {
        let g = Graph::new(vec![
            issue("a", Closed, 1, &[]),
            issue("b", Open, 2, &[]),
            issue("c", Open, 3, &[rel(BlockedBy, "a")]),
            issue("d", Open, 4, &[rel(BlockedBy, "a"), rel(BlockedBy, "b")]),
        ]);
        assert_eq!(names(&g.ready(None)), ["b", "c"]);
        assert_eq!(
            g.open_blockers(g.get(&id("d")).unwrap()),
            [id("b").as_str()]
        );
        assert_eq!(names(&g.unblocked_by_closing(&id("b"))), ["d"]);
        assert!(g.unblocked_by_closing(&id("a")).is_empty());
    }

    #[test]
    fn dangling_blocker_counts_as_blocked() {
        let g = Graph::new(vec![issue("a", Open, 1, &[rel(BlockedBy, "9")])]);
        assert!(g.ready(None).is_empty());
        assert!(g.is_blocked(g.get(&id("a")).unwrap()));
    }

    #[test]
    fn reverse_relations_are_computed() {
        let g = Graph::new(vec![
            issue("a", Open, 1, &[l("type:epic")]),
            issue("b", Open, 2, &[rel(Parent, "a"), rel(FoundIn, "c")]),
            issue("c", Open, 3, &[rel(Parent, "a"), rel(BlockedBy, "b")]),
        ]);
        assert_eq!(names(&g.reverse(Parent, &id("a"))), ["b", "c"]);
        assert_eq!(names(&g.reverse(BlockedBy, &id("b"))), ["c"]);
        assert_eq!(names(&g.reverse(FoundIn, &id("c"))), ["b"]);
        assert!(g.reverse(FoundIn, &id("a")).is_empty());
    }

    #[test]
    fn relations_have_target_statuses() {
        let g = Graph::new(vec![
            issue("a", Closed, 1, &[]),
            issue("b", Open, 2, &[rel(BlockedBy, "a"), rel(BlockedBy, "9")]),
            issue("c", Open, 3, &[rel(FoundIn, "b")]),
        ]);
        let r = g.relations(g.get(&id("b")).unwrap());
        let st: Vec<RefStatus> = r.blocked_by.iter().map(|x| x.status).collect();
        assert_eq!(st, [RefStatus::Missing, RefStatus::Closed]);
        assert_eq!(r.blocked_by[0].title, None);
        assert_eq!(r.discoveries[0].short, "ccccccc");
        assert!(r.blocks.is_empty() && r.parent.is_empty());
        let a = g.relations(g.get(&id("a")).unwrap());
        assert_eq!(a.blocks[0].title.as_deref(), Some("b"));
    }

    #[test]
    fn detects_would_be_cycles() {
        let g = Graph::new(vec![
            issue("a", Open, 1, &[rel(BlockedBy, "b")]),
            issue("b", Open, 2, &[rel(BlockedBy, "c")]),
            issue("c", Open, 3, &[]),
        ]);
        assert!(g.would_cycle(BlockedBy, &id("c"), &id("a")));
        assert!(g.would_cycle(BlockedBy, &id("a"), &id("a")));
        assert!(!g.would_cycle(BlockedBy, &id("a"), &id("c")));
        // Other relations are separate graphs.
        assert!(!g.would_cycle(Parent, &id("c"), &id("a")));
    }

    #[test]
    fn finds_existing_cycles() {
        let g = Graph::new(vec![
            issue("b", Open, 1, &[rel(BlockedBy, "c")]),
            issue("c", Open, 2, &[rel(BlockedBy, "a")]),
            issue("a", Open, 3, &[rel(BlockedBy, "b")]),
            issue("d", Open, 4, &[rel(BlockedBy, "d")]),
            issue("e", Open, 5, &[rel(BlockedBy, "a")]),
        ]);
        let cycles = g.cycles(BlockedBy);
        assert_eq!(cycles, vec![vec![id("a"), id("b"), id("c")], vec![id("d")]]);
        assert!(g.cycles(Parent).is_empty());
    }

    #[test]
    fn trees_cut_repeats_and_keep_dangling_ids() {
        let g = Graph::new(vec![
            issue("a", Open, 1, &[l("type:epic")]),
            issue("b", Open, 2, &[rel(Parent, "a")]),
            issue(
                "c",
                Open,
                3,
                &[rel(Parent, "b"), rel(BlockedBy, "b"), rel(BlockedBy, "9")],
            ),
            issue("d", Open, 4, &[rel(BlockedBy, "c"), rel(BlockedBy, "b")]),
        ]);
        assert_eq!(g.root_ancestor(&id("c")), id("a"));
        let h = g.hierarchy(&id("c"));
        assert_eq!(h.id, id("a"));
        assert_eq!(h.children[0].id, id("b"));
        assert_eq!(h.children[0].children[0].id, id("c"));

        let up = g.blocked_by_tree(&id("d"));
        let kids: Vec<_> = up
            .children
            .iter()
            .map(|n| (n.id.clone(), n.repeat))
            .collect();
        // Labels are sorted, so blocked-by children come in id order.
        assert_eq!(kids, [(id("b"), false), (id("c"), false)]);
        let under_c: Vec<_> = up.children[1]
            .children
            .iter()
            .map(|n| (n.id.clone(), n.repeat))
            .collect();
        assert_eq!(under_c, [(id("9"), false), (id("b"), true)]);

        let down = g.blocks_tree(&id("b"));
        let kids: Vec<_> = down.children.iter().map(|n| n.id.clone()).collect();
        assert_eq!(kids, [id("c"), id("d")]);
    }

    #[test]
    fn root_ancestor_stops_on_parent_cycle() {
        let g = Graph::new(vec![
            issue("a", Open, 1, &[rel(Parent, "b")]),
            issue("b", Open, 2, &[rel(Parent, "a")]),
        ]);
        let a = id("a");
        let root = g.root_ancestor(&a);
        assert!(root == id("a") || root == id("b"));
        let tree = g.hierarchy(&id("a"));
        assert!(tree.children[0].children[0].repeat);
    }
}
