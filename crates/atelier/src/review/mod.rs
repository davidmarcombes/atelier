//! Human review: who may land a candidate, and how (docs/review-spec.md,
//! ADR 0040).
//!
//! - [`format`](mod@format): `.atelier/review.toml` as Rust types (and its JSON Schema).
//! - [`rule`]: may a candidate land without a human? (pure)
//! - [`queue`]: undecided candidates, their facts, verdicts and marks.
//! - [`stats`]: agreement between the rule and humans.

pub mod checklist;
pub mod decide;
pub mod format;
pub mod queue;
pub mod rule;
pub mod stats;

use std::fmt::Write as _;
use std::path::Path;

use cliout::{opt, push};

use crate::cli::Output;
use crate::{Error, IoContext, Result};

/// `atelier review check`: problems in `file` (relative to `root` unless
/// absolute). Exit 0 when there are none, 1 otherwise; a file that can't be
/// read is an error.
pub fn check_cmd(root: &Path, file: &Path) -> Result<Output> {
    let path = if file.is_absolute() {
        file.to_path_buf()
    } else {
        root.join(file)
    };
    let bytes = std::fs::read(&path).ctx(|| format!("reading {}", path.display()))?;
    let text = String::from_utf8_lossy(&bytes);
    let (parsed, problems) = format::check(&text, Some(root));
    let mut human = String::new();
    let mut compact = String::new();
    for p in &problems {
        let at = if p.at.is_empty() { "-" } else { p.at.as_str() };
        let _ = writeln!(human, "{at}: {}", p.message);
        push(&mut compact, &["problem", at, &p.message]);
    }
    if problems.is_empty() {
        let mode = parsed.as_ref().map_or("-", |f| f.mode.as_str());
        let _ = writeln!(human, "{}: ok (mode {mode})", path.display());
        push(&mut compact, &["ok", mode]);
    }
    Ok(Output {
        json: serde_json::json!({
            "file": path.display().to_string(),
            "ok": problems.is_empty(),
            "problems": problems,
            "review": parsed,
        }),
        human,
        compact,
        warnings: Vec::new(),
        code: i32::from(!problems.is_empty()),
    })
}

/// `atelier review schema`: the JSON Schema, as is in every format.
pub fn schema_cmd() -> Output {
    let schema = format::schema();
    Output {
        json: serde_json::from_str(&schema).unwrap_or(serde_json::Value::Null),
        human: schema.clone(),
        compact: schema,
        warnings: Vec::new(),
        code: 0,
    }
}

// ------------------------------------------------------------------ queue

use std::collections::BTreeMap;
use std::path::PathBuf;

use queue::{Gates, Item, Review};

/// The bookmark candidates land on: `[jobs] base`, else `main`.
pub fn target(root: &Path) -> Result<String> {
    Ok(crate::project::ProjectToml::read(root)?
        .and_then(|p| p.jobs)
        .and_then(|j| j.base)
        .unwrap_or_else(|| crate::jobs::DEFAULT_BASE.to_owned()))
}

fn conflicts_file(root: &Path) -> Result<PathBuf> {
    Ok(crate::jobs::store::Runtime::open(root)?
        .dir
        .join("review")
        .join("conflicts.json"))
}

/// Candidates `land` found conflicting with the target's current tip:
/// tree → that tip. Runtime state, not a fact: a conflict stops being one
/// when the target moves.
pub fn conflicts(root: &Path, tip: Option<&str>) -> BTreeMap<String, String> {
    let Some(tip) = tip else {
        return BTreeMap::new();
    };
    let all: BTreeMap<String, String> = conflicts_file(root)
        .ok()
        .and_then(|p| ledger::files::read(&p).ok().flatten())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    all.into_iter().filter(|(_, t)| t == tip).collect()
}

/// Remember that `tree` conflicts with `tip`.
pub fn note_conflict(root: &Path, tree: &str, tip: &str) -> Result<()> {
    let path = conflicts_file(root)?;
    let mut all: BTreeMap<String, String> = ledger::files::read(&path)
        .ok()
        .flatten()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    all.insert(tree.to_owned(), tip.to_owned());
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).ctx(|| format!("creating {}", dir.display()))?;
    }
    let bytes = serde_json::to_vec_pretty(&all).unwrap_or_default();
    ledger::files::write_atomic(&path, &bytes).ctx(|| format!("writing {}", path.display()))
}

/// The target's tip commit, if the bookmark exists.
pub fn tip(review: &Review, target: &str) -> Option<String> {
    review
        .store
        .resolve_commit(target)
        .ok()
        .map(|c| c.as_str().to_owned())
}

fn reasons(i: &Item) -> String {
    i.rule.as_ref().map_or_else(
        || "-".to_owned(),
        |j| {
            if j.reasons.is_empty() {
                "-".to_owned()
            } else {
                j.reasons.join(",")
            }
        },
    )
}

fn verdict(i: &Item) -> &'static str {
    i.rule.as_ref().map_or("-", |j| j.verdict.as_str())
}

fn title(i: &Item) -> &str {
    i.issue.as_ref().map_or("-", |x| x.title.as_str())
}

/// `atelier review [--group G]`: the queue, then what is marked for delete.
pub fn queue_cmd(root: &Path, group: Option<&str>) -> Result<Output> {
    let review = Review::open(root)?;
    let tip = tip(&review, &target(root)?);
    let items = review.items(group, &conflicts(root, tip.as_deref()))?;
    let (waiting, rest): (Vec<&Item>, Vec<&Item>) = items.iter().partition(|i| i.waiting());
    let marked: Vec<&Item> = rest
        .iter()
        .copied()
        .filter(|i| !i.marks.is_empty())
        .collect();
    let mut human = String::new();
    let mut compact = String::new();
    if waiting.is_empty() {
        human.push_str("nothing waits for review\n");
    }
    for i in &waiting {
        let rule = match (&i.rule, i.mode) {
            (Some(j), m) if j.verdict == rule::Verdict::Auto => {
                format!("rule: {} would land it", m.as_str())
            }
            (Some(_), _) => format!("rule: human ({})", reasons(i)),
            (None, _) => "humans decide".to_owned(),
        };
        let _ = writeln!(
            human,
            "{}  {}  {}  +{} lines, {} files  {rule}",
            i.tree.short(),
            i.issue_short(),
            title(i),
            i.facts.lines(),
            i.facts.changed.len()
        );
        push(
            &mut compact,
            &[
                "cand",
                i.tree.as_str(),
                i.issue_short(),
                i.mode.as_str(),
                verdict(i),
                &reasons(i),
                title(i),
            ],
        );
    }
    if !marked.is_empty() {
        human.push_str("\nmarked for delete (`atelier review prune`):\n");
    }
    for i in &marked {
        let _ = writeln!(
            human,
            "{}  {}  {}  {}",
            i.tree.short(),
            i.issue_short(),
            i.marks.join(","),
            title(i)
        );
        push(
            &mut compact,
            &["mark", i.tree.as_str(), i.issue_short(), &i.marks.join(",")],
        );
    }
    let mut warnings = Vec::new();
    if let Err(e) = &review.graph {
        let msg = format!("issues unavailable: {}", crate::doctor::first_line(e));
        let _ = writeln!(human, "warning: {msg}");
        warnings.push(("issues", msg));
    }
    Ok(Output {
        json: serde_json::json!({ "queue": waiting, "marked": marked }),
        human,
        compact,
        warnings,
        code: 0,
    })
}

/// The candidate `arg` names: a recorded tree id or a unique prefix of one,
/// else a revision whose tree is recorded.
pub fn find(review: &Review, arg: &str) -> Result<ledger::event::Oid> {
    let lower = arg.to_ascii_lowercase();
    let hits: Vec<_> = review
        .snapshot
        .candidates
        .keys()
        .filter(|t| lower.len() >= 4 && t.as_str().starts_with(&lower))
        .collect();
    match hits.as_slice() {
        [one] => return Ok((*one).clone()),
        [] => {}
        _ => {
            return Err(Error::UnknownJob(format!(
                "`{arg}` matches {} candidates; give more characters",
                hits.len()
            )));
        }
    }
    let tree = review
        .store
        .resolve(arg)
        .map_err(|_| Error::UnknownJob(format!("no candidate `{arg}`")))?
        .tree;
    if review.snapshot.candidates.contains_key(&tree) {
        Ok(tree)
    } else {
        Err(Error::UnknownJob(format!(
            "`{arg}` (tree {}) is not a recorded candidate",
            tree.short()
        )))
    }
}

/// One candidate, decided or not, as review sees it.
pub fn describe(review: &Review, root: &Path, tree: &ledger::event::Oid) -> Result<Item> {
    let records = queue::latest_records(&review.snapshot.events);
    let (event, record) = records
        .get(tree)
        .ok_or_else(|| Error::UnknownJob(format!("{} is not recorded", tree.short())))?;
    let mut bases = queue::Bases::new(&review.store);
    let mut item = review.item(&mut bases, tree, event, record)?;
    let tip = tip(review, &target(root)?);
    let mut all = vec![item.clone()];
    // stale-gates needs the rebased tree, if any
    for (t, (e, r)) in &records {
        if queue::text(&r.meta, "rebased_from") == Some(tree.as_str()) {
            all.push(review.item(&mut bases, t, e, r)?);
        }
    }
    queue::mark(&mut all, &conflicts(root, tip.as_deref()));
    item.marks = all.swap_remove(0).marks;
    Ok(item)
}

/// What the job that made a candidate left in its runtime files
/// (`result.json`), for `review show`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct JobFacts {
    pub id: String,
    pub outcome: Option<String>,
    pub cost_usd: Option<f64>,
    pub duration_s: Option<f64>,
    pub turns: Option<u64>,
    pub final_message: Option<String>,
    pub permission_denials: Option<Vec<crate::usage::Denial>>,
    /// The reviewer pass's answer (§3.1), when it ran.
    pub reviewer: Option<crate::jobs::reviewer::Report>,
}

/// The job recorded with `tree` (meta `job`), if its directory is still
/// there.
pub fn job_result(
    root: &Path,
    review: &Review,
    tree: &ledger::event::Oid,
) -> Option<(String, Option<crate::jobs::spec::JobResult>)> {
    let records = queue::latest_records(&review.snapshot.events);
    let (_, record) = records.get(tree)?;
    let job = queue::text(&record.meta, "job")?.to_owned();
    let result = crate::jobs::store::Runtime::open(root)
        .ok()
        .and_then(|rt| rt.load_result(&job).ok().flatten());
    Some((job, result))
}

fn job_facts(review: &Review, id: String, r: Option<&crate::jobs::spec::JobResult>) -> JobFacts {
    let reviewer = r.and_then(|r| r.reviewer.clone()).or_else(|| {
        review
            .runtime
            .as_deref()
            .and_then(|rt| crate::jobs::reviewer::load(rt, &id))
    });
    JobFacts {
        reviewer,
        id,
        outcome: r.map(|r| r.outcome.as_str().to_owned()),
        cost_usd: r.and_then(|r| r.usage.cost_usd),
        duration_s: r.and_then(|r| r.duration_s),
        turns: r.and_then(|r| r.usage.turns),
        final_message: r.and_then(|r| r.final_message.clone()),
        permission_denials: r.and_then(|r| r.permission_denials.clone()),
    }
}

/// The checklist of the candidate's issue (empty without an issue).
fn issue_checklist(root: &Path, review: &Review, i: &Item) -> Vec<checklist::Item> {
    let (Ok(graph), Some(issue)) = (&review.graph, &i.issue) else {
        return Vec::new();
    };
    crate::doctor::issues_api(root)
        .detail(graph, &issue.id)
        .map_or_else(|_| Vec::new(), |d| checklist::items(&d.body))
}

fn money(v: Option<f64>) -> String {
    v.map_or_else(
        || "-".to_owned(),
        |c| format!("${}", crate::usage::decimal(c)),
    )
}

fn check_mark(c: &checklist::Item) -> &'static str {
    match c.checked {
        Some(true) => "[x]",
        Some(false) => "[ ]",
        None => " - ",
    }
}

/// `review show`'s lines about the job and the issue's checklist.
fn show_job(
    human: &mut String,
    compact: &mut String,
    job: Option<&JobFacts>,
    list: &[checklist::Item],
) {
    if let Some(j) = job {
        let duration = j.duration_s.map(|d| format!("{d:.0}s"));
        let turns = j.turns.map(|t| t.to_string());
        let _ = writeln!(
            human,
            "job       {} ({}), cost {}, {}, {} turns",
            j.id,
            j.outcome.as_deref().unwrap_or("runtime files gone"),
            money(j.cost_usd),
            duration.as_deref().unwrap_or("?s"),
            turns.as_deref().unwrap_or("?")
        );
        push(
            compact,
            &[
                "job",
                j.id.as_str(),
                opt(j.outcome.as_deref()),
                &j.cost_usd
                    .map_or_else(|| "-".to_owned(), crate::usage::decimal),
                opt(duration.as_deref()),
                opt(turns.as_deref()),
            ],
        );
        match &j.permission_denials {
            Some(d) if d.is_empty() => human.push_str("denied    nothing\n"),
            Some(d) => {
                for x in d {
                    let _ = writeln!(human, "denied    {}: {}", x.tool, x.input);
                    push(compact, &["denied", x.tool.as_str(), x.input.as_str()]);
                }
            }
            None => {}
        }
    }
    if !list.is_empty() {
        human.push_str("checklist (from the issue)\n");
    }
    for c in list {
        let _ = writeln!(human, "  {} {}", check_mark(c), c.text);
        let state = match c.checked {
            Some(true) => "1",
            Some(false) => "0",
            None => "-",
        };
        push(compact, &["check", state, c.text.as_str()]);
    }
    if let Some(r) = job.and_then(|j| j.reviewer.as_ref()) {
        show_reviewer(human, compact, r);
    }
    if let Some(m) = job.and_then(|j| j.final_message.as_deref()) {
        human.push_str("the agent said:\n");
        for l in m.lines() {
            let _ = writeln!(human, "  {l}");
        }
        push(compact, &["message", m]);
    }
}

/// `review show`'s lines about the reviewer pass.
fn show_reviewer(human: &mut String, compact: &mut String, r: &crate::jobs::reviewer::Report) {
    let f = r.facts();
    let _ = writeln!(
        human,
        "reviewer  {}: {} met, {} not met, {} unclear ({} {}, cost {})",
        r.status,
        f.met,
        f.not_met,
        f.unclear,
        r.harness,
        r.model,
        money(r.cost_usd)
    );
    if let Some(m) = &r.message {
        let _ = writeln!(human, "          ({m})");
    }
    push(
        compact,
        &[
            "reviewer",
            r.status.as_str(),
            &f.met.to_string(),
            &f.not_met.to_string(),
            &f.unclear.to_string(),
        ],
    );
    for v in &r.items {
        let _ = writeln!(human, "  {:<8} {}: {}", v.verdict, v.item, v.reason);
        push(
            compact,
            &[
                "verdict",
                v.verdict.as_str(),
                v.item.as_str(),
                v.reason.as_str(),
            ],
        );
    }
}

/// `atelier review show <cand>`.
pub fn show_cmd(root: &Path, arg: &str) -> Result<Output> {
    let review = Review::open(root)?;
    let tree = find(&review, arg)?;
    let i = describe(&review, root, &tree)?;
    let job = job_result(root, &review, &tree).map(|(id, r)| job_facts(&review, id, r.as_ref()));
    let list = issue_checklist(root, &review, &i);
    let state = review
        .snapshot
        .candidates
        .get(&tree)
        .map_or("recorded", |c| c.state.as_str());
    let mut human = String::new();
    let _ = writeln!(human, "candidate {}  ({state})", i.tree);
    let _ = writeln!(human, "issue     {}  {}", i.issue_short(), title(&i));
    let _ = writeln!(human, "base      {}", i.base.as_deref().unwrap_or("-"));
    let gates_line = match &i.gates {
        Gates::NotRun => "not run".to_owned(),
        Gates::Passed { policy } => format!("passed (policy {policy})"),
        Gates::Failed { policy, failing } => {
            format!("failed (policy {policy}): {}", failing.join(", "))
        }
    };
    let _ = writeln!(human, "gates     {gates_line}");
    let _ = writeln!(
        human,
        "review    mode {}; rule {} {}",
        i.mode.as_str(),
        verdict(&i),
        reasons(&i)
    );
    if let Some(p) = &i.policy_problem {
        let _ = writeln!(human, "          ({p})");
    }
    if !i.marks.is_empty() {
        let _ = writeln!(human, "marks     {}", i.marks.join(", "));
    }
    let _ = writeln!(
        human,
        "changes   {} files, {} lines",
        i.facts.changed.len(),
        i.facts.lines()
    );
    let mut compact = String::new();
    push(
        &mut compact,
        &[
            "cand",
            i.tree.as_str(),
            state,
            i.issue_short(),
            i.gates.word(),
            i.mode.as_str(),
            verdict(&i),
            &reasons(&i),
        ],
    );
    for c in &i.facts.changed {
        let lines = c
            .lines
            .map_or_else(|| "binary".to_owned(), |n| n.to_string());
        let _ = writeln!(human, "  {lines:>6}  {}", c.path);
        push(&mut compact, &["file", &lines, &c.path]);
    }
    for m in &i.marks {
        push(&mut compact, &["mark", m]);
    }
    show_job(&mut human, &mut compact, job.as_ref(), &list);
    Ok(Output {
        json: serde_json::json!({
            "candidate": i,
            "state": state,
            "job": job,
            "checklist": list,
        }),
        human,
        compact,
        warnings: Vec::new(),
        code: 0,
    })
}

/// `atelier review stats [--since D]`.
pub fn stats_cmd(root: &Path, since: Option<&str>) -> Result<Output> {
    let review = Review::open(root)?;
    let since = since
        .map(|s| ledger::stats::parse_time(s, false))
        .transpose()
        .map_err(|e| Error::Environment(format!("--since: {e}")))?;
    let a = stats::agreement(&review.snapshot.events, since);
    let mut human = format!(
        "{} human decisions; the rule said auto on {} of them: {} landed, {} rejected or revised\n",
        a.decisions,
        a.agreed + a.overruled,
        a.agreed,
        a.overruled
    );
    let mut compact = String::new();
    push(
        &mut compact,
        &[
            "agreement",
            &a.decisions.to_string(),
            &a.agreed.to_string(),
            &a.overruled.to_string(),
        ],
    );
    for c in &a.cells {
        let _ = writeln!(human, "  rule {:<5}  {:<6}  {}", c.rule, c.action, c.count);
        push(
            &mut compact,
            &["cell", &c.rule, &c.action, &c.count.to_string()],
        );
    }
    Ok(Output {
        json: serde_json::to_value(&a).unwrap_or_default(),
        human,
        compact,
        warnings: Vec::new(),
        code: 0,
    })
}

// ------------------------------------------------------------------ decisions

/// `land`'s output.
pub fn landed_output(l: &decide::Landed) -> Output {
    let mut human = format!(
        "landed {} on {} as {}{}\n",
        l.candidate.short(),
        l.bookmark,
        cliout::short(&l.commit),
        if l.rebased {
            " (rebased, gates passed again)"
        } else {
            ""
        }
    );
    if l.issue_closed {
        human.push_str("issue closed\n");
    }
    match l.pushed {
        Some(true) => human.push_str("pushed\n"),
        Some(false) => human.push_str("push failed (see warnings)\n"),
        None => {}
    }
    if l.working_copy == decide::WorkingCopy::Moved {
        let _ = writeln!(human, "working copy moved to {}", l.bookmark);
    }
    if let Some(i) = &l.install
        && i.status == "ok"
    {
        let _ = writeln!(
            human,
            "installed: {} (log {})",
            i.command.as_deref().unwrap_or("-"),
            i.log.as_deref().unwrap_or("-")
        );
    }
    let mut warnings = Vec::new();
    for w in &l.warnings {
        let _ = writeln!(human, "warning: {w}");
        warnings.push(("land", w.clone()));
    }
    let pushed = match l.pushed {
        Some(true) => "1",
        Some(false) => "0",
        None => "-",
    };
    Output {
        json: serde_json::json!({ "landed": l }),
        human,
        compact: cliout::line(&[
            "landed",
            l.candidate.as_str(),
            l.tree.as_str(),
            &l.commit,
            &l.bookmark,
            if l.rebased { "1" } else { "0" },
            if l.issue_closed { "1" } else { "0" },
            pushed,
            l.working_copy.as_str(),
            l.install.as_ref().map_or("-", |i| i.status.as_str()),
        ]) + "\n",
        warnings,
        code: 0,
    }
}

/// `reject`'s (and `prune --yes`'s) output.
pub fn rejected_output(done: &[decide::Rejected]) -> Output {
    let mut human = String::new();
    let mut compact = String::new();
    let mut warnings = Vec::new();
    for r in done {
        let _ = writeln!(
            human,
            "{} {}: {}{}",
            r.action,
            r.tree.short(),
            r.reason,
            if r.issue_ready {
                " (issue ready again)"
            } else {
                ""
            }
        );
        push(
            &mut compact,
            &[
                r.action.as_str(),
                r.tree.as_str(),
                if r.issue_ready { "1" } else { "0" },
                r.reason.as_str(),
            ],
        );
        for w in &r.warnings {
            let _ = writeln!(human, "warning: {w}");
            warnings.push(("review", w.clone()));
        }
    }
    Output {
        json: serde_json::json!({ "decided": done }),
        human,
        compact,
        warnings,
        code: 0,
    }
}

/// `review prune`'s output: the marked candidates, and what was deleted.
pub fn pruned_output(marked: &[Item], done: &[decide::Rejected], yes: bool) -> Output {
    if yes {
        let mut out = rejected_output(done);
        if done.is_empty() {
            out.human.push_str("nothing marked\n");
        }
        return out;
    }
    let mut human = String::new();
    let mut compact = String::new();
    for i in marked {
        let _ = writeln!(
            human,
            "{}  {}  {}  {}",
            i.tree.short(),
            i.issue_short(),
            i.marks.join(","),
            title(i)
        );
        push(
            &mut compact,
            &["mark", i.tree.as_str(), i.issue_short(), &i.marks.join(",")],
        );
    }
    human.push_str(if marked.is_empty() {
        "nothing marked\n"
    } else {
        "run again with --yes to delete these\n"
    });
    Output {
        json: serde_json::json!({ "marked": marked, "deleted": [] }),
        human,
        compact,
        warnings: Vec::new(),
        code: 0,
    }
}
