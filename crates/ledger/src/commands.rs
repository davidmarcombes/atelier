//! Command handlers. Each returns an [`Output`]: one JSON document (for
//! `--format json`), its human rendering, and its compact rendering
//! (docs/cli-conventions.md; field orders in docs/ledger-spec.md §8).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt::Write as _;

use serde::Serialize;
use ulid::Ulid;

use cliout::{flag, list, opt, push, short};

use crate::cache::Cache;
use crate::cli::{
    AttestArgs, DeleteArgs, GcArgs, InitArgs, LogArgs, MetaArgs, MetaSource, PromoteArgs,
    RecordArgs, ShowArgs, StatsArgs, StatusArgs, SyncArgs, WhyArgs,
};
use crate::event::{
    Attest, Delete, Event, Init, MachineId, Meta, MetaValue, Oid, Op, Promote, Record,
};
use crate::state::{self, Candidate, Conflict, State};
use crate::store::{self, LEDGER_REF, Lock, REMOTE_TRACKING_PREFIX, Store, pin_ref};
use crate::sync::{self, SyncOptions};
use crate::wellknown::{self, Warning};
use crate::{Error, Result, stats};

/// What a command produced.
pub struct Output {
    /// One JSON document, fields in declaration order.
    pub json: String,
    pub human: String,
    /// Compact lines, each ending in a newline.
    pub compact: String,
    /// Printed on stderr (human, compact); already inside `json`.
    pub warnings: Vec<Warning>,
}

impl Output {
    fn new<T: Serialize>(value: &T, human: String, compact: String) -> Result<Output> {
        Ok(Output {
            json: serde_json::to_string(value)?,
            human,
            compact,
            warnings: Vec::new(),
        })
    }
}

/// Every known event: synced (from the cache) then pending, so each
/// machine's events stay in file order. Also returns the pending ids.
pub fn all_events(store: &Store) -> Result<(Vec<Event>, HashSet<Ulid>)> {
    let mut cache = Cache::open(&store.paths.cache)?;
    cache.refresh(store)?;
    let mut events = cache.events()?;
    let pending = store.read_pending()?;
    let pending_ids = pending.iter().map(|e| e.id).collect();
    let synced_ids: HashSet<Ulid> = events.iter().map(|e| e.id).collect();
    // After a crash between fold and truncation, pending may repeat synced events.
    events.extend(pending.into_iter().filter(|e| !synced_ids.contains(&e.id)));
    Ok((events, pending_ids))
}

// ---- writers ----------------------------------------------------------------------
//
// Spec §6: every writer takes the lock first and holds it until its event is
// appended, so validation, pinning and the append see one consistent state.

#[derive(Serialize)]
struct Written<'a> {
    event: &'a Event,
}

fn append(
    store: &Store,
    lock: &Lock,
    event: &Event,
    human: String,
    compact: &[&str],
) -> Result<Output> {
    store.append_pending(lock, event)?;
    let mut line = String::new();
    push(&mut line, compact);
    Output::new(&Written { event }, human, line)
}

pub fn init(store: &Store, args: &InitArgs) -> Result<Output> {
    let lock = store.lock()?;
    if let Some(m) = store.machine()? {
        return Err(Error::AlreadyInitialized(m));
    }
    if !args.offline && sync::remote_exists(store, &args.remote)? {
        sync::fetch_remote_ledger(store, &args.remote)?;
    }
    if store.machine_known(&args.machine)? {
        return Err(Error::MachineIdInUse(args.machine.clone()));
    }
    store.write_machine(&args.machine)?;
    let event = Event::new(args.machine.clone(), Op::Init(Init::default()));
    let human = format!(
        "initialized ledger as machine `{}` in {}",
        args.machine,
        store.paths.root.display()
    );
    let id = event.id.to_string();
    append(store, &lock, &event, human, &[args.machine.as_str(), &id])
}

/// `record`'s JSON: the event and the well-known-key warnings.
#[derive(Serialize)]
struct Recorded<'a> {
    event: &'a Event,
    warnings: &'a [Warning],
}

pub fn record(store: &Store, args: &RecordArgs) -> Result<Output> {
    let lock = store.lock()?;
    let me = store.require_machine()?;
    let r = store.resolve(&args.candidate)?;
    let meta = build_meta(store, &args.meta)?;
    let warnings = wellknown::validate(&meta);
    store.pin(&r.tree)?;
    let event = Event::new(
        me,
        Op::Record(Record {
            tree: r.tree.clone(),
            change_id: args.change_id.clone(),
            group: args.group.clone(),
            meta,
        }),
    );
    let human = format!("recorded {}", r.tree);
    store.append_pending(&lock, &event)?;
    let mut compact = String::new();
    let id = event.id.to_string();
    push(
        &mut compact,
        &[
            id.as_str(),
            short(r.tree.as_str()),
            opt(args.group.as_deref()),
        ],
    );
    let mut out = Output::new(
        &Recorded {
            event: &event,
            warnings: &warnings,
        },
        human,
        compact,
    )?;
    out.warnings = warnings;
    Ok(out)
}

pub fn attest(store: &Store, args: &AttestArgs) -> Result<Output> {
    let lock = store.lock()?;
    let me = store.require_machine()?;
    let tree = tree_arg(store, &args.candidate)?;
    let (events, _) = all_events(store)?;
    ensure_recorded(&events, &tree)?;
    let meta = build_meta(store, &args.meta)?;
    let outcome = args.outcome.into();
    let event = Event::new(
        me,
        Op::Attest(Attest {
            tree: tree.clone(),
            check: args.check.clone(),
            outcome,
            meta,
        }),
    );
    let human = format!("attested {} {}: {}", tree, args.check, outcome_str(outcome));
    let id = event.id.to_string();
    let fields = [
        id.as_str(),
        short(tree.as_str()),
        &args.check,
        outcome_str(outcome),
    ];
    append(store, &lock, &event, human, &fields)
}

pub fn promote(store: &Store, args: &PromoteArgs) -> Result<Output> {
    let lock = store.lock()?;
    let me = store.require_machine()?;
    let r = store.resolve(&args.candidate)?;
    let commit = match &args.commit {
        Some(c) => store.resolve_commit(c)?,
        None => r
            .commit
            .clone()
            .ok_or_else(|| Error::NotACommit(args.candidate.clone()))?,
    };
    let (events, _) = all_events(store)?;
    ensure_recorded(&events, &r.tree)?;
    validate_resolves(&events, &r.tree, &args.resolves)?;
    let meta = build_meta(store, &args.meta)?;
    let event = Event::new(
        me,
        Op::Promote(Promote {
            tree: r.tree.clone(),
            commit: commit.clone(),
            resolves: args.resolves.clone(),
            meta,
        }),
    );
    let human = format!("promoted {} as {}", r.tree, commit);
    let id = event.id.to_string();
    let fields = [id.as_str(), short(r.tree.as_str()), short(commit.as_str())];
    append(store, &lock, &event, human, &fields)
}

pub fn delete(store: &Store, args: &DeleteArgs) -> Result<Output> {
    let lock = store.lock()?;
    let me = store.require_machine()?;
    let tree = tree_arg(store, &args.candidate)?;
    let (events, _) = all_events(store)?;
    ensure_recorded(&events, &tree)?;
    validate_resolves(&events, &tree, &args.resolves)?;
    let meta = build_meta(store, &args.meta)?;
    let event = Event::new(
        me,
        Op::Delete(Delete {
            tree: tree.clone(),
            reason: args.reason.clone(),
            resolves: args.resolves.clone(),
            meta,
        }),
    );
    let human = format!("deleted {tree} (pin dropped by the next `ledger gc`)");
    let id = event.id.to_string();
    append(
        store,
        &lock,
        &event,
        human,
        &[id.as_str(), short(tree.as_str())],
    )
}

// ---- readers ------------------------------------------------------------------------

#[derive(Serialize)]
pub struct LogEntry {
    #[serde(flatten)]
    pub event: Event,
    /// Not yet folded by `sync`.
    pub pending: bool,
}

#[derive(Serialize)]
struct LogReport {
    events: Vec<LogEntry>,
    conflicts: Vec<Conflict>,
}

pub fn log(store: &Store, args: &LogArgs) -> Result<Output> {
    let (events, pending) = all_events(store)?;
    let conflicts = state::conflicts(&events);
    let candidates = state::candidates(&events);

    let tree = match &args.candidate {
        Some(c) => Some(tree_arg_known(store, &events, c)?),
        None => None,
    };
    let group_trees: Option<BTreeSet<&Oid>> = args.group.as_ref().map(|g| {
        candidates
            .values()
            .filter(|c| c.groups.contains(g))
            .map(|c| &c.tree)
            .collect()
    });
    let conflict_trees: BTreeSet<&Oid> = conflicts.iter().map(|c| &c.tree).collect();

    let mut selected: Vec<&Event> = events
        .iter()
        .filter(|e| tree.as_ref().is_none_or(|t| e.tree() == Some(t)))
        .filter(|e| {
            group_trees
                .as_ref()
                .is_none_or(|ts| e.tree().is_some_and(|t| ts.contains(t)))
        })
        .filter(|e| args.machine.as_ref().is_none_or(|m| e.machine == *m))
        .filter(|e| !args.conflicts || e.tree().is_some_and(|t| conflict_trees.contains(t)))
        .collect();
    selected.sort_by_key(|e| std::cmp::Reverse((e.at, e.id)));
    if let Some(n) = args.limit {
        selected.truncate(n);
    }

    let mut human = String::new();
    for e in &selected {
        let _ = writeln!(human, "{}", describe(e, pending.contains(&e.id)));
    }
    if selected.is_empty() {
        human.push_str("no events\n");
    }
    let shown_conflicts: Vec<Conflict> = conflicts
        .into_iter()
        .filter(|c| tree.as_ref().is_none_or(|t| c.tree == *t))
        .filter(|c| group_trees.as_ref().is_none_or(|ts| ts.contains(&c.tree)))
        .collect();
    write_conflicts(&mut human, &shown_conflicts);
    let mut compact = String::new();
    for e in &selected {
        compact_event(&mut compact, e, pending.contains(&e.id));
    }
    for c in &shown_conflicts {
        compact_conflict(&mut compact, c);
    }

    let report = LogReport {
        events: selected
            .into_iter()
            .map(|e| LogEntry {
                pending: pending.contains(&e.id),
                event: e.clone(),
            })
            .collect(),
        conflicts: shown_conflicts,
    };
    Output::new(&report, human.trim_end().to_owned(), compact)
}

#[derive(Serialize)]
pub struct CandidateReport {
    #[serde(flatten)]
    pub candidate: Candidate,
    pub pinned: bool,
    pub conflict: Option<Conflict>,
    pub events: Vec<LogEntry>,
}

/// Everything known about one candidate (the `show` report).
pub fn candidate_report<S: std::hash::BuildHasher>(
    store: &Store,
    events: &[Event],
    pending: &HashSet<Ulid, S>,
    tree: &Oid,
) -> Result<CandidateReport> {
    let mine: Vec<&Event> = events.iter().filter(|e| e.tree() == Some(tree)).collect();
    Ok(CandidateReport {
        candidate: state::candidate(tree, &mine),
        pinned: store.ref_id(&pin_ref(tree))?.is_some(),
        conflict: state::conflict_of(&mine, tree),
        events: mine
            .into_iter()
            .map(|e| LogEntry {
                pending: pending.contains(&e.id),
                event: e.clone(),
            })
            .collect(),
    })
}

fn render_candidate(out: &mut String, r: &CandidateReport) {
    let c = &r.candidate;
    let _ = writeln!(out, "candidate {}", c.tree);
    let _ = writeln!(out, "  state:  {}", c.state.as_str());
    if !c.groups.is_empty() {
        let groups: Vec<&str> = c.groups.iter().map(String::as_str).collect();
        let _ = writeln!(out, "  groups: {}", groups.join(", "));
    }
    for commit in &c.commits {
        let _ = writeln!(out, "  landed: {commit}");
    }
    let _ = writeln!(out, "  pinned: {}", if r.pinned { "yes" } else { "no" });
    if let Some(conflict) = &r.conflict {
        write_conflicts(out, std::slice::from_ref(conflict));
    }
    for e in &r.events {
        let _ = writeln!(out, "  {}", describe(&e.event, e.pending));
    }
}

pub fn show(store: &Store, args: &ShowArgs) -> Result<Output> {
    let (events, pending) = all_events(store)?;
    let tree = tree_arg_known(store, &events, &args.candidate)?;
    if !events.iter().any(|e| e.tree() == Some(&tree)) {
        return Err(Error::UnknownCandidate(tree));
    }
    let report = candidate_report(store, &events, &pending, &tree)?;
    let mut human = String::new();
    render_candidate(&mut human, &report);
    let mut compact = String::new();
    compact_candidate(&mut compact, &report);
    Output::new(&report, human.trim_end().to_owned(), compact)
}

/// The `why` report: which candidates a commit came from.
#[derive(Serialize)]
pub struct WhyReport {
    pub commit: Oid,
    /// How the candidates were found: `promote` (a promote names this
    /// commit) or `tree` (same tree as a recorded candidate). `None` if unknown.
    pub via: Option<&'static str>,
    pub candidates: Vec<CandidateReport>,
}

/// Typed `why`: resolve `rev` to a commit and find its candidates.
pub fn why_report(store: &Store, rev: &str) -> Result<WhyReport> {
    let commit = store.resolve_commit(rev)?;
    let commit_tree = store.resolve(commit.as_str())?.tree;
    let (events, pending) = all_events(store)?;
    let promoted: BTreeSet<&Oid> = events
        .iter()
        .filter_map(|e| match &e.op {
            Op::Promote(p) if p.commit == commit => Some(&p.tree),
            _ => None,
        })
        .collect();
    let (via, trees): (Option<&'static str>, Vec<Oid>) = if !promoted.is_empty() {
        (Some("promote"), promoted.into_iter().cloned().collect())
    } else if events.iter().any(|e| e.tree() == Some(&commit_tree)) {
        (Some("tree"), vec![commit_tree])
    } else {
        (None, Vec::new())
    };
    let candidates = trees
        .iter()
        .map(|t| candidate_report(store, &events, &pending, t))
        .collect::<Result<Vec<_>>>()?;
    Ok(WhyReport {
        commit,
        via,
        candidates,
    })
}

pub fn why(store: &Store, args: &WhyArgs) -> Result<Output> {
    let report = why_report(store, &args.commit)?;
    let WhyReport {
        commit,
        via,
        candidates,
    } = &report;
    let mut human = String::new();
    match via {
        None => {
            let _ = writeln!(human, "no ledger facts about {commit}");
        }
        Some(v) => {
            let how = if *v == "promote" {
                "promoted as this commit"
            } else {
                "same tree as this commit (no promote names it)"
            };
            let _ = writeln!(human, "{commit}: {how}");
            for c in candidates {
                render_candidate(&mut human, c);
            }
        }
    }
    let mut compact = String::new();
    push(&mut compact, &["via", via.unwrap_or("-")]);
    for c in candidates {
        compact_candidate(&mut compact, c);
    }
    Output::new(&report, human.trim_end().to_owned(), compact)
}

/// The `status` report.
#[derive(Serialize)]
pub struct StatusReport {
    pub machine: Option<MachineId>,
    pub group: Option<String>,
    pub pending: usize,
    /// Last successful online sync (local; `None` = never).
    pub last_sync: Option<store::LastSync>,
    pub ledger: Option<Oid>,
    pub remotes: BTreeMap<String, Oid>,
    pub candidates: BTreeMap<State, usize>,
    pub pins: usize,
    pub conflicts: Vec<Conflict>,
}

/// Typed `status`, optionally restricted to one group.
pub fn status_report(store: &Store, group: Option<&str>) -> Result<StatusReport> {
    let machine = store.machine()?;
    let pending_count = store.read_pending()?.len();
    let (events, _) = all_events(store)?;
    let candidates = state::candidates(&events);
    let in_group = |c: &Candidate| group.is_none_or(|g| c.groups.contains(g));
    let mut counts: BTreeMap<State, usize> = BTreeMap::new();
    for c in candidates.values().filter(|c| in_group(c)) {
        *counts.entry(c.state).or_default() += 1;
    }
    let conflicts: Vec<Conflict> = state::conflicts(&events)
        .into_iter()
        .filter(|c| candidates.get(&c.tree).is_some_and(&in_group))
        .collect();
    let remotes: BTreeMap<String, Oid> = store
        .refs_under(REMOTE_TRACKING_PREFIX)?
        .into_iter()
        .filter_map(|(name, id)| {
            name.strip_prefix(REMOTE_TRACKING_PREFIX)?
                .strip_suffix("/main")
                .map(|r| (r.to_owned(), id))
        })
        .collect();
    Ok(StatusReport {
        machine,
        group: group.map(str::to_owned),
        pending: pending_count,
        last_sync: store.last_sync()?,
        ledger: store.ref_id(LEDGER_REF)?,
        remotes,
        candidates: counts,
        pins: store.pins()?.len(),
        conflicts,
    })
}

pub fn status(store: &Store, args: &StatusArgs) -> Result<Output> {
    let report = status_report(store, args.group.as_deref())?;

    let mut h = String::new();
    match &report.machine {
        Some(m) => {
            let _ = writeln!(h, "machine:  {m}");
        }
        None => {
            let _ = writeln!(
                h,
                "machine:  (not initialized; run `ledger init --machine <id>`)"
            );
        }
    }
    let _ = writeln!(h, "pending:  {} event(s) not yet synced", report.pending);
    match &report.last_sync {
        Some(s) => {
            let at =
                s.at.format(&time::format_description::well_known::Rfc3339)
                    .unwrap_or_default();
            let _ = writeln!(h, "synced:   {at} with {}", s.remote);
        }
        None => {
            let _ = writeln!(h, "synced:   never");
        }
    }
    let _ = writeln!(
        h,
        "ledger:   {}",
        report.ledger.as_ref().map_or("(none)", Oid::as_str)
    );
    for (r, id) in &report.remotes {
        let _ = writeln!(h, "remote:   {r} at {id}");
    }
    if let Some(g) = &report.group {
        let _ = writeln!(h, "group:    {g}");
    }
    let counts: Vec<String> = report
        .candidates
        .iter()
        .map(|(s, n)| format!("{n} {}", s.as_str()))
        .collect();
    let _ = writeln!(
        h,
        "candidates: {}",
        if counts.is_empty() {
            "none".into()
        } else {
            counts.join(", ")
        }
    );
    let _ = writeln!(h, "pins:     {}", report.pins);
    write_conflicts(&mut h, &report.conflicts);
    Output::new(&report, h.trim_end().to_owned(), compact_status(&report))
}

// ---- sync / gc ------------------------------------------------------------------------

pub fn sync(store: &Store, args: &SyncArgs) -> Result<Output> {
    let report = sync::sync(
        store,
        &SyncOptions {
            remote: args.remote.clone(),
            offline: args.offline,
        },
    )?;
    let mut h = String::new();
    let _ = writeln!(h, "folded {} pending event(s)", report.folded);
    if let Some(remote) = &report.remote {
        let merge = match report.merge {
            Some(sync::MergeKind::Merge) => "merged",
            Some(sync::MergeKind::FastForward) => "fast-forwarded",
            _ => "up to date",
        };
        let _ = writeln!(h, "{remote}: {merge}");
        let _ = writeln!(
            h,
            "pushed: {} ({} pin(s) pushed, {} deleted remotely, {} fetched)",
            if report.pushed {
                "yes"
            } else {
                "nothing to push"
            },
            report.pins_pushed,
            report.pins_deleted_remotely,
            report.pins_fetched
        );
    }
    let _ = writeln!(
        h,
        "ledger: {}",
        report.after.as_ref().map_or("(none)", Oid::as_str)
    );
    write_conflicts(&mut h, &report.conflicts);
    let mut c = String::new();
    let merge = match report.merge {
        Some(sync::MergeKind::Merge) => "merge",
        Some(sync::MergeKind::FastForward) => "fast-forward",
        _ if report.remote.is_some() => "up-to-date",
        _ => "-",
    };
    let n = |v: usize| v.to_string();
    push(&mut c, &["folded", &n(report.folded)]);
    push(&mut c, &["remote", opt(report.remote.as_deref())]);
    push(&mut c, &["merge", merge]);
    push(&mut c, &["pushed", flag(report.pushed)]);
    push(&mut c, &["pins_fetched", &n(report.pins_fetched)]);
    push(&mut c, &["pins_pushed", &n(report.pins_pushed)]);
    push(
        &mut c,
        &["pins_deleted_remotely", &n(report.pins_deleted_remotely)],
    );
    push(
        &mut c,
        &[
            "ledger",
            opt(report.after.as_ref().map(|o| short(o.as_str()))),
        ],
    );
    for x in &report.conflicts {
        compact_conflict(&mut c, x);
    }
    Output::new(&report, h.trim_end().to_owned(), c)
}

#[derive(Serialize)]
struct GcReport {
    dry_run: bool,
    dropped: Vec<Oid>,
}

pub fn gc(store: &Store, args: &GcArgs) -> Result<Output> {
    let lock = store.lock()?;
    let (events, _) = all_events(store)?;
    let candidates = state::candidates(&events);
    let dropped: Vec<Oid> = store
        .pins()?
        .into_iter()
        .filter(|t| candidates.get(t).is_some_and(|c| c.state == State::Deleted))
        .collect();
    if !args.dry_run {
        for t in &dropped {
            store.unpin(t)?;
        }
    }
    drop(lock);
    let verb = if args.dry_run {
        "would drop"
    } else {
        "dropped"
    };
    let mut h = format!("{verb} {} pin(s)\n", dropped.len());
    for t in &dropped {
        let _ = writeln!(h, "  {t}");
    }
    let mut compact = String::new();
    for t in &dropped {
        push(&mut compact, &[short(t.as_str())]);
    }
    let report = GcReport {
        dry_run: args.dry_run,
        dropped,
    };
    Output::new(&report, h.trim_end().to_owned(), compact)
}

// ---- helpers ------------------------------------------------------------------------------

fn build_meta(store: &Store, args: &MetaArgs) -> Result<Meta> {
    let mut meta = Meta::new();
    for m in &args.entries {
        let value = match &m.value {
            MetaSource::Text(s) => MetaValue::Text(s.clone()),
            MetaSource::File(p) => MetaValue::Blob {
                blob: store.write_blob_file(p)?,
            },
        };
        if meta.insert(m.key.clone(), value).is_some() {
            return Err(Error::InvalidMeta(format!("{}: duplicate key", m.key)));
        }
    }
    Ok(meta)
}

/// Resolve a CANDIDATE argument to a tree id.
fn tree_arg(store: &Store, arg: &str) -> Result<Oid> {
    Ok(store.resolve(arg)?.tree)
}

/// Like [`tree_arg`], but a full tree id already known to the ledger is
/// accepted even if the object is gone (e.g. a deleted, gc'd candidate).
fn tree_arg_known(store: &Store, events: &[Event], arg: &str) -> Result<Oid> {
    if let Ok(oid) = arg.parse::<Oid>()
        && events.iter().any(|e| e.tree() == Some(&oid))
    {
        return Ok(oid);
    }
    tree_arg(store, arg)
}

fn ensure_recorded(events: &[Event], tree: &Oid) -> Result<()> {
    let recorded = events
        .iter()
        .any(|e| matches!(&e.op, Op::Record(r) if r.tree == *tree));
    if recorded {
        Ok(())
    } else {
        Err(Error::UnknownCandidate(tree.clone()))
    }
}

fn validate_resolves(events: &[Event], tree: &Oid, ids: &[Ulid]) -> Result<()> {
    for id in ids {
        let invalid = |why: &str| Error::InvalidResolves {
            id: id.to_string(),
            why: why.to_owned(),
        };
        let e = events
            .iter()
            .find(|e| e.id == *id)
            .ok_or_else(|| invalid("no such event"))?;
        if !matches!(e.op, Op::Promote(_) | Op::Delete(_)) {
            return Err(invalid("not a promote or delete event"));
        }
        if e.tree() != Some(tree) {
            return Err(invalid("is about a different candidate"));
        }
    }
    Ok(())
}

fn outcome_str(o: crate::event::Outcome) -> &'static str {
    use crate::event::Outcome::{Error, Fail, Pass, Skip};
    match o {
        Pass => "pass",
        Fail => "fail",
        Skip => "skip",
        Error => "error",
    }
}

/// One human line per event.
fn describe(e: &Event, pending: bool) -> String {
    let tree = e.tree().map_or("            ", Oid::short);
    let detail = match &e.op {
        Op::Init(_) => String::new(),
        Op::Record(r) => {
            let mut parts = Vec::new();
            if let Some(g) = &r.group {
                parts.push(format!("group={g}"));
            }
            if let Some(c) = &r.change_id {
                parts.push(format!("change={c}"));
            }
            parts.extend(r.meta.keys().map(|k| format!("+{k}")));
            parts.join(" ")
        }
        Op::Attest(a) => format!("{}={}", a.check, outcome_str(a.outcome)),
        Op::Promote(p) => with_resolves(format!("-> {}", p.commit.short()), &p.resolves),
        Op::Delete(d) => with_resolves(
            d.reason
                .as_ref()
                .map_or(String::new(), |r| format!("reason={r}")),
            &d.resolves,
        ),
    };
    let at =
        e.at.format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_default();
    format!(
        "{at} {id} {machine:<14} {op:<8} {tree} {detail}{p}",
        id = e.id,
        machine = e.machine.as_str(),
        op = e.op_name(),
        p = if pending { " (pending)" } else { "" },
    )
    .trim_end()
    .to_owned()
}

fn with_resolves(mut s: String, resolves: &[Ulid]) -> String {
    if !resolves.is_empty() {
        let ids: Vec<String> = resolves.iter().map(Ulid::to_string).collect();
        let _ = write!(s, " resolves={}", ids.join(","));
    }
    s.trim_start().to_owned()
}

fn write_conflicts(out: &mut String, conflicts: &[Conflict]) {
    for c in conflicts {
        let ids = |v: &[Ulid]| v.iter().map(Ulid::to_string).collect::<Vec<_>>().join(",");
        let _ = writeln!(
            out,
            "CONFLICT {}: promoted by [{}], deleted by [{}]; settle with --resolves",
            c.tree,
            ids(&c.promoted_by),
            ids(&c.deleted_by)
        );
    }
}

// ---- compact rendering (docs/ledger-spec.md §8, "Compact output") ----------------------

fn rfc3339(t: time::OffsetDateTime) -> String {
    t.format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}

/// `event <id> <at> <machine> <op> <tree8|-> <detail> <pending>`.
fn compact_event(out: &mut String, e: &Event, pending: bool) {
    let detail = match &e.op {
        Op::Init(_) => "-".to_owned(),
        Op::Record(r) => opt(r.group.as_deref()).to_owned(),
        Op::Attest(a) => format!("{}={}", a.check, outcome_str(a.outcome)),
        Op::Promote(p) => short(p.commit.as_str()).to_owned(),
        Op::Delete(d) => opt(d.reason.as_deref()).to_owned(),
    };
    let id = e.id.to_string();
    push(
        out,
        &[
            "event",
            &id,
            &rfc3339(e.at),
            e.machine.as_str(),
            e.op_name(),
            opt(e.tree().map(|t| short(t.as_str()))),
            &detail,
            flag(pending),
        ],
    );
}

/// `conflict <tree8> <promote-ids> <delete-ids>`.
fn compact_conflict(out: &mut String, c: &Conflict) {
    let ids = |v: &[Ulid]| list(&v.iter().map(Ulid::to_string).collect::<Vec<_>>());
    push(
        out,
        &[
            "conflict",
            short(c.tree.as_str()),
            &ids(&c.promoted_by),
            &ids(&c.deleted_by),
        ],
    );
}

/// `candidate <tree8> <state> <groups> <commits8> <pinned>`, then its
/// `event` lines and its `conflict` line.
fn compact_candidate(out: &mut String, r: &CandidateReport) {
    let c = &r.candidate;
    let groups: Vec<&str> = c.groups.iter().map(String::as_str).collect();
    let commits: Vec<&str> = c.commits.iter().map(|o| short(o.as_str())).collect();
    push(
        out,
        &[
            "candidate",
            short(c.tree.as_str()),
            c.state.as_str(),
            &list(&groups),
            &list(&commits),
            flag(r.pinned),
        ],
    );
    for e in &r.events {
        compact_event(out, &e.event, e.pending);
    }
    if let Some(x) = &r.conflict {
        compact_conflict(out, x);
    }
}

/// `<key> <value>` lines, then `conflict` lines.
fn compact_status(r: &StatusReport) -> String {
    let mut c = String::new();
    push(
        &mut c,
        &["machine", opt(r.machine.as_ref().map(MachineId::as_str))],
    );
    push(&mut c, &["group", opt(r.group.as_deref())]);
    push(&mut c, &["pending", &r.pending.to_string()]);
    let synced = r.last_sync.as_ref().map(|s| rfc3339(s.at));
    push(&mut c, &["last_sync", opt(synced.as_deref())]);
    let remote = r.last_sync.as_ref().map(|s| s.remote.as_str());
    push(&mut c, &["last_sync_remote", opt(remote)]);
    push(
        &mut c,
        &["ledger", opt(r.ledger.as_ref().map(|o| short(o.as_str())))],
    );
    for (name, id) in &r.remotes {
        push(
            &mut c,
            &[format!("remote.{name}").as_str(), short(id.as_str())],
        );
    }
    for (state, n) in &r.candidates {
        push(
            &mut c,
            &[format!("state.{}", state.as_str()).as_str(), &n.to_string()],
        );
    }
    push(&mut c, &["pins", &r.pins.to_string()]);
    for x in &r.conflicts {
        compact_conflict(&mut c, x);
    }
    c
}

// ---- stats ---------------------------------------------------------------------------------

/// `ledger stats`.
pub fn stats(store: &Store, args: &StatsArgs) -> Result<Output> {
    let q = args.query()?;
    let report = stats::stats(store, &q)?;
    Output::new(&report, stats_human(&report), stats_compact(&report))
}

/// A number with at most two decimals, trailing zeros dropped.
pub fn number(v: f64) -> String {
    let s = format!("{v:.2}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" {
        "0".to_owned()
    } else {
        s.to_owned()
    }
}

fn stats_cell(v: &stats::Value) -> String {
    let mut notes = vec![format!("n={}", v.n)];
    if v.missing > 0 {
        notes.push(format!("{} missing", v.missing));
    }
    if v.invalid > 0 {
        notes.push(format!("{} invalid", v.invalid));
    }
    format!(
        "{} ({})",
        v.value.map_or("-".to_owned(), number),
        notes.join(", ")
    )
}

fn stats_human(r: &stats::Report) -> String {
    if r.buckets.is_empty() {
        return "no candidates match".to_owned();
    }
    let mut header: Vec<String> = r.by.clone();
    header.extend(["cand", "gates", "prom", "del", "conf"].map(str::to_owned));
    header.extend(
        r.aggregates
            .iter()
            .map(|a| format!("{}({})", a.func.as_str(), a.expr)),
    );
    let rows: Vec<Vec<String>> = r
        .buckets
        .iter()
        .map(|b| {
            let mut row: Vec<String> =
                r.by.iter()
                    .map(|k| b.key[k].clone().unwrap_or_else(|| "(none)".to_owned()))
                    .collect();
            row.push(b.candidates.to_string());
            row.push(format!("{}/{}", b.gates_passed, b.with_gates));
            row.push(b.promoted.to_string());
            row.push(b.deleted.to_string());
            row.push(b.conflict.to_string());
            row.extend(b.values.iter().map(stats_cell));
            row
        })
        .collect();
    let widths: Vec<usize> = (0..header.len())
        .map(|i| {
            rows.iter()
                .map(|r| r[i].chars().count())
                .chain([header[i].chars().count()])
                .max()
                .unwrap_or(0)
        })
        .collect();
    let mut out = String::new();
    for row in std::iter::once(&header).chain(&rows) {
        let cells: Vec<String> = row
            .iter()
            .zip(&widths)
            .map(|(c, w)| format!("{c:<w$}"))
            .collect();
        let _ = writeln!(out, "{}", cells.join("  ").trim_end());
    }
    out.trim_end().to_owned()
}

/// `<by…> <candidates> <with_gates> <gates_passed> <promoted> <deleted>
/// <conflict>`, then `<value> <n> <missing> <invalid>` per aggregate.
fn stats_compact(r: &stats::Report) -> String {
    let mut out = String::new();
    for b in &r.buckets {
        let mut f: Vec<String> =
            r.by.iter()
                .map(|k| b.key[k].clone().unwrap_or_else(|| "-".to_owned()))
                .collect();
        f.extend(
            [
                b.candidates,
                b.with_gates,
                b.gates_passed,
                b.promoted,
                b.deleted,
                b.conflict,
            ]
            .map(|n| n.to_string()),
        );
        for v in &b.values {
            f.push(v.value.map_or("-".to_owned(), number));
            f.extend([v.n, v.missing, v.invalid].map(|n| n.to_string()));
        }
        push(&mut out, &f);
    }
    out
}
