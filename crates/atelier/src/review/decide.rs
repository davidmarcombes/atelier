//! Decisions: `land`, `reject`, `revise`, `prune` (docs/review-spec.md §4–§6).
//!
//! Every decision is a ledger `promote` or `delete` written through the
//! library, with meta saying who decided and what the rule said. Only
//! `land` moves the target bookmark, and only a human deletes.

use std::fs::File;
use std::path::{Path, PathBuf};

use ledger::event::Oid;
use ledger::state::State as CandState;
use serde::Serialize;

use super::format::{self, Mode, Push, ReviewFile};
use super::queue::{Bases, Gates, Item, Review, text};
use super::rule::Verdict;
use super::{conflicts, describe, find, note_conflict, target};
use crate::exec::{self, Runner};
use crate::{Error, IoContext, Result};

/// Who decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DecidedBy {
    Human,
    Rule,
}

impl DecidedBy {
    pub fn as_str(self) -> &'static str {
        match self {
            DecidedBy::Human => "human",
            DecidedBy::Rule => "rule",
        }
    }
}

fn refuse(why: &'static str, message: impl Into<String>) -> Error {
    Error::Review {
        why,
        message: message.into(),
    }
}

fn tool_failed(command: &str, e: impl std::fmt::Display) -> Error {
    Error::ToolFailed {
        command: command.to_owned(),
        message: e.to_string(),
    }
}

/// `jj --color never <args>` in `root`; stdout and stderr together.
fn jj(root: &Path, args: &[&str]) -> Result<String> {
    let mut command = exec::argv(&["jj", "--color", "never"]);
    command.extend(args.iter().map(|a| (*a).to_owned()));
    Ok(Runner::new().run(root, &command)?.text())
}

/// The one commit revision `rev` names.
fn commit_of(root: &Path, rev: &str) -> Result<String> {
    let out = jj(
        root,
        &["log", "--no-graph", "-r", rev, "-T", "commit_id ++ \"\\n\""],
    )?;
    let ids: Vec<&str> = out
        .lines()
        .map(str::trim)
        .filter(|l| l.len() >= 40 && l.bytes().all(|b| b.is_ascii_hexdigit()))
        .collect();
    match ids.as_slice() {
        [one] => Ok((*one).to_owned()),
        _ => Err(refuse(
            "not-eligible",
            format!("`{rev}` must name exactly one commit, not {}", ids.len()),
        )),
    }
}

/// Held while landing: one land at a time per repository.
struct LandLock(#[allow(dead_code)] File);

fn land_lock(root: &Path) -> Result<LandLock> {
    let dir = crate::jobs::store::Runtime::open(root)?.dir.join("review");
    std::fs::create_dir_all(&dir).ctx(|| format!("creating {}", dir.display()))?;
    let path = dir.join("land.lock");
    let f = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .ctx(|| format!("opening {}", path.display()))?;
    f.lock().ctx(|| format!("locking {}", path.display()))?;
    Ok(LandLock(f))
}

/// A temporary file holding the base's `review.toml`, for the
/// `review_policy` blob; removed on drop.
struct PolicyBlob(Option<PathBuf>);

impl Drop for PolicyBlob {
    fn drop(&mut self) {
        if let Some(p) = &self.0 {
            let _ = std::fs::remove_file(p);
        }
    }
}

fn policy_blob(root: &Path, review: &Review, base: Option<&str>) -> Result<PolicyBlob> {
    let Some(base) = base else {
        return Ok(PolicyBlob(None));
    };
    let repo = review.store.repo();
    let bytes = review
        .store
        .resolve_commit(base)
        .ok()
        .and_then(|c| gates::source::tree_of(repo, c.to_gix()).ok())
        .and_then(|t| gates::source::file_at(repo, t, format::FILE).ok().flatten());
    let Some(bytes) = bytes else {
        return Ok(PolicyBlob(None));
    };
    let dir = crate::jobs::store::Runtime::open(root)?.dir.join("review");
    std::fs::create_dir_all(&dir).ctx(|| format!("creating {}", dir.display()))?;
    let path = dir.join(format!("review-policy-{}.toml", std::process::id()));
    std::fs::write(&path, bytes).ctx(|| format!("writing {}", path.display()))?;
    Ok(PolicyBlob(Some(path)))
}

/// The meta of a decision (docs/review-spec.md §6).
fn decision_meta(
    item: &Item,
    by: DecidedBy,
    action: &str,
    reason: Option<&str>,
    blob: &PolicyBlob,
) -> Result<ledger::cli::MetaArgs> {
    let mut entries = vec![
        format!("decided_by={}", by.as_str()),
        format!("review_mode={}", item.mode.as_str()),
        format!("review_action={action}"),
    ];
    if let Some(j) = &item.rule {
        entries.push(format!("rule_verdict={}", j.verdict.as_str()));
        if !j.reasons.is_empty() {
            entries.push(format!("rule_reasons={}", j.reasons.join(" ")));
        }
    }
    if let Some(p) = &blob.0 {
        entries.push(format!("review_policy=@{}", p.display()));
    }
    if let Some(r) = reason.filter(|r| !r.trim().is_empty()) {
        // `@` starts a file reference; `@@` keeps a literal `@`.
        let r = if r.starts_with('@') {
            format!("@{r}")
        } else {
            r.to_owned()
        };
        entries.push(format!("reason={r}"));
    }
    let entries = entries
        .iter()
        .map(|e| e.parse::<ledger::cli::MetaArg>())
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|e| tool_failed("ledger meta", e))?;
    Ok(ledger::cli::MetaArgs { entries })
}

/// The commit holding candidate `item`: its recorded change, at its tree.
fn candidate_commit(root: &Path, review: &Review, item: &Item) -> Result<String> {
    let change = item.change_id.as_deref().ok_or_else(|| {
        refuse(
            "not-eligible",
            format!("{} has no recorded change id", item.tree.short()),
        )
    })?;
    let commit = commit_of(root, change).map_err(|_| {
        refuse(
            "not-eligible",
            format!(
                "the change {change} of candidate {} is gone from the repository",
                item.tree.short()
            ),
        )
    })?;
    let tree = review
        .store
        .resolve(&commit)
        .map_err(|e| tool_failed("ledger", e))?
        .tree;
    if tree != item.tree {
        return Err(refuse(
            "not-eligible",
            format!(
                "the change {change} was edited after it was recorded (its tree is {}, not {})",
                tree.short(),
                item.tree.short()
            ),
        ));
    }
    Ok(commit)
}

/// What `land` did.
#[derive(Debug, Clone, Serialize)]
pub struct Landed {
    /// The candidate as reviewed.
    pub candidate: Oid,
    /// The tree that landed (the candidate's, or its rebase's).
    pub tree: Oid,
    pub commit: String,
    pub bookmark: String,
    pub rebased: bool,
    pub decided_by: DecidedBy,
    pub issue_closed: bool,
    /// `Some(true)` pushed, `Some(false)` push failed (see warnings),
    /// `None` not asked to.
    pub pushed: Option<bool>,
    /// What happened to the working copy of the workspace `land` ran in.
    pub working_copy: WorkingCopy,
    /// The install step (`[install]` in `.atelier/project.toml`); `None`
    /// when there is none or it was turned off (`--no-install`).
    pub install: Option<crate::install::Installed>,
    pub warnings: Vec<String>,
}

/// What `land` did with the working copy (`@`) of the workspace it ran in
/// (docs/review-spec.md §5.1 step 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkingCopy {
    /// `@` was an empty change on the old tip (or the old tip itself): a
    /// new empty change on the landed commit replaces it.
    Moved,
    /// `@` is a change with content (or a description) on the old tip: left
    /// where it is, with a warning saying how to rebase it.
    Kept,
    /// `@` was elsewhere, or already on the landed commit: nothing to do.
    Untouched,
}

impl WorkingCopy {
    pub fn as_str(self) -> &'static str {
        match self {
            WorkingCopy::Moved => "moved",
            WorkingCopy::Kept => "kept",
            WorkingCopy::Untouched => "untouched",
        }
    }
}

/// Check that `item` may be decided now.
fn undecided(review: &Review, item: &Item) -> Result<()> {
    let state = review
        .snapshot
        .candidates
        .get(&item.tree)
        .map_or(CandState::Recorded, |c| c.state);
    if state == CandState::Recorded {
        Ok(())
    } else {
        Err(refuse(
            "decided",
            format!("{} is already {}", item.tree.short(), state.as_str()),
        ))
    }
}

/// Land candidate `arg` on the target bookmark (docs/review-spec.md §5.1).
///
/// `by = Rule` lands only in `auto` mode with an `auto` verdict, before and
/// after a rebase. `install`: run the project's install step afterwards.
pub fn land(
    root: &Path,
    arg: &str,
    by: DecidedBy,
    reason: Option<&str>,
    install: bool,
) -> Result<Landed> {
    let _lock = land_lock(root)?;
    let review = Review::open(root)?;
    let tree = find(&review, arg)?;
    let item = describe(&review, root, &tree)?;
    let (policy, base) = eligible(&review, &item, by)?;
    let bookmark = target(root)?;
    let tip = commit_of(root, &bookmark)?;
    let c0 = candidate_commit(root, &review, &item)?;
    let policy_file = Bases::new(&review.store).review(&base).0;

    let mut warnings = Vec::new();
    let (commit, landed_tree, rebased) = if tip == base {
        (c0.clone(), tree.clone(), false)
    } else {
        let (commit, t1) = rebase(root, &review, &item, &c0, &tip, &policy, &mut warnings)?;
        if by == DecidedBy::Rule {
            let again = Review::open(root)?;
            let rebased_item = describe(&again, root, &t1)?;
            if !rule_may_land(&rebased_item) {
                return Err(refuse(
                    "rule-after-rebase",
                    format!(
                        "after the rebase the rule says human ({}): a human decides",
                        rebased_item
                            .rule
                            .map_or_else(String::new, |j| j.reasons.join(" "))
                    ),
                ));
            }
        }
        (commit, t1, true)
    };

    jj(root, &["bookmark", "set", &bookmark, "-r", &commit])?;
    promote_both(root, &item, by, reason, &commit, rebased)?;
    let (working_copy, at_tip) = follow(root, &tip, &commit, &bookmark, &mut warnings);

    let mut issue_closed = false;
    if policy_file.close_issue
        && let Some(issue) = &item.issue
    {
        let api = crate::doctor::issues_api(root);
        let message = format!(
            "landed on {bookmark} as {} (candidate {})",
            cliout::short(&commit),
            tree.short()
        );
        match api
            .load()
            .and_then(|g| api.close(&g, &issue.id, Some(&message)))
        {
            Ok((_, changed)) => issue_closed = changed,
            Err(e) => warnings.push(format!("issues close {}: {e}", issue.short)),
        }
    }
    let pushed = (policy_file.push == Push::Auto).then(|| push(root, &bookmark, &mut warnings));
    let install = if install {
        install_step(root, &commit, at_tip, &mut warnings)
    } else {
        None
    };
    Ok(Landed {
        candidate: tree,
        tree: landed_tree,
        commit,
        bookmark,
        rebased,
        decided_by: by,
        issue_closed,
        pushed,
        working_copy,
        install,
        warnings,
    })
}

/// The install step after a land, if the project has one (ADR 0049). It
/// runs only when the working copy is the landed commit; a failure is a
/// warning.
fn install_step(
    root: &Path,
    landed: &str,
    at_tip: bool,
    warnings: &mut Vec<String>,
) -> Option<crate::install::Installed> {
    let config = match crate::project::ProjectToml::read(root) {
        Ok(p) => p?.install?,
        Err(e) => {
            warnings.push(format!("install: {e}"));
            return None;
        }
    };
    let done = if at_tip {
        crate::install::run(root, &config, landed)
    } else {
        crate::install::Installed {
            status: "skipped".into(),
            command: config.command().map(exec::display),
            log: None,
            message: Some(
                "the working copy isn't the landed commit; move it there and run the \
                 install command by hand"
                    .into(),
            ),
        }
    };
    if done.status != "ok" {
        warnings.push(format!(
            "install {}: {}",
            done.status,
            done.message.as_deref().unwrap_or("-")
        ));
    }
    Some(done)
}

/// Where `@` of the workspace at `root` stands: its commit, whether it is
/// empty and undescribed, and its parents.
fn working_copy(root: &Path) -> Result<(String, bool, Vec<String>)> {
    let out = jj(
        root,
        &[
            "log",
            "--no-graph",
            "-r",
            "@",
            "-T",
            "\"wc\\t\" ++ commit_id ++ \"\\t\" ++ if(empty && !description, \"1\", \"0\") \
             ++ \"\\t\" ++ parents.map(|c| c.commit_id()).join(\",\") ++ \"\\n\"",
        ],
    )?;
    let line = out
        .lines()
        .find_map(|l| l.strip_prefix("wc\t"))
        .ok_or_else(|| tool_failed("jj log -r @", format!("unexpected output: {}", out.trim())))?;
    let mut f = line.split('\t');
    let commit = f.next().unwrap_or_default().to_owned();
    let discardable = f.next() == Some("1");
    let parents = f
        .next()
        .unwrap_or_default()
        .split(',')
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
        .collect();
    Ok((commit, discardable, parents))
}

/// After a land, move `@` along with the bookmark when it was an empty
/// change on the old tip, so the next change starts from what landed.
/// A change with content is never moved or discarded: it stays, with a
/// warning. Problems are warnings: the land itself is done. Also says
/// whether the working copy's files are now the landed commit's.
fn follow(
    root: &Path,
    old_tip: &str,
    landed: &str,
    bookmark: &str,
    warnings: &mut Vec<String>,
) -> (WorkingCopy, bool) {
    let (commit, discardable, parents) = match working_copy(root) {
        Ok(wc) => wc,
        Err(e) => {
            warnings.push(format!("reading the working copy: {e}"));
            return (WorkingCopy::Untouched, false);
        }
    };
    let on = |tip: &str| parents.len() == 1 && parents[0] == tip;
    if commit == landed || (on(landed) && discardable) {
        return (WorkingCopy::Untouched, true);
    }
    let on_old_tip = on(old_tip);
    if commit == old_tip || (on_old_tip && discardable) {
        // jj abandons the empty, undescribed change it leaves.
        return match jj(root, &["new", bookmark]) {
            Ok(_) => (WorkingCopy::Moved, true),
            Err(e) => {
                warnings.push(format!("jj new {bookmark}: {e}"));
                (WorkingCopy::Untouched, false)
            }
        };
    }
    if on_old_tip {
        warnings.push(format!(
            "your working-copy change {} is on the old {bookmark}; \
             `jj rebase -r @ -d {bookmark}` moves it onto {}",
            cliout::short(&commit),
            cliout::short(landed)
        ));
        return (WorkingCopy::Kept, false);
    }
    (WorkingCopy::Untouched, false)
}

/// Write the `promote` events: the landed tree, and the reviewed candidate
/// too when it was rebased (so its attempt counts as promoted).
fn promote_both(
    root: &Path,
    item: &Item,
    by: DecidedBy,
    reason: Option<&str>,
    commit: &str,
    rebased: bool,
) -> Result<()> {
    let review = Review::open(root)?;
    let blob = policy_blob(root, &review, item.base.as_deref())?;
    let meta = decision_meta(item, by, "land", reason, &blob)?;
    let promote = |candidate: &str, commit: Option<&str>| -> Result<()> {
        ledger::commands::promote(
            &review.store,
            &ledger::cli::PromoteArgs {
                candidate: candidate.to_owned(),
                commit: commit.map(str::to_owned),
                resolves: Vec::new(),
                meta: ledger::cli::MetaArgs {
                    entries: meta.entries.clone(),
                },
            },
        )
        .map(|_| ())
        .map_err(|e| tool_failed("ledger promote", e))
    };
    promote(commit, None)?;
    if rebased {
        promote(item.tree.as_str(), Some(commit))?;
    }
    Ok(())
}

/// May `item` be landed by `by`? Its gate policy and base if so.
fn eligible(review: &Review, item: &Item, by: DecidedBy) -> Result<(String, String)> {
    let tree = &item.tree;
    undecided(review, item)?;
    if let Some(original) = &item.rebased_from {
        return Err(refuse(
            "not-eligible",
            format!(
                "{} is a rebase made by land; land {original} instead",
                tree.short()
            ),
        ));
    }
    let Gates::Passed { policy } = item.gates.clone() else {
        return Err(refuse(
            "not-eligible",
            format!(
                "{}'s gates have not passed ({}); reject or revise it",
                tree.short(),
                item.gates.word()
            ),
        ));
    };
    if !item.marks.is_empty() {
        return Err(refuse(
            "not-eligible",
            format!("{} is marked {}", tree.short(), item.marks.join(", ")),
        ));
    }
    if by == DecidedBy::Rule && !rule_may_land(item) {
        return Err(refuse(
            "not-eligible",
            format!(
                "the rule may not land {} (mode {})",
                tree.short(),
                item.mode.as_str()
            ),
        ));
    }
    let base = item.base.clone().ok_or_else(|| {
        refuse(
            "not-eligible",
            format!("{} has no recorded base", tree.short()),
        )
    })?;
    Ok((policy, base))
}

/// The rule may land `item`: `auto` mode and an `auto` verdict.
pub fn rule_may_land(item: &Item) -> bool {
    item.mode == Mode::Auto
        && item
            .rule
            .as_ref()
            .is_some_and(|j| j.verdict == Verdict::Auto)
}

/// `ledger sync`, then `jj git push --bookmark`. Failures are warnings.
fn push(root: &Path, bookmark: &str, warnings: &mut Vec<String>) -> bool {
    let synced = Review::open(root).and_then(|review| {
        ledger::commands::sync(
            &review.store,
            &ledger::cli::SyncArgs {
                remote: "origin".into(),
                offline: false,
            },
        )
        .map_err(|e| tool_failed("ledger sync", e))
    });
    if let Err(e) = synced {
        warnings.push(format!("ledger sync: {e}"));
    }
    match jj(root, &["git", "push", "--bookmark", bookmark]) {
        Ok(_) => true,
        Err(e) => {
            warnings.push(format!("jj git push: {e}"));
            false
        }
    }
}

/// Duplicate the candidate's changes onto `tip`, record the result
/// (`rebased_from`) and gate it in a temporary workspace. Returns the new
/// head commit and tree.
fn rebase(
    root: &Path,
    review: &Review,
    item: &Item,
    c0: &str,
    tip: &str,
    policy: &str,
    warnings: &mut Vec<String>,
) -> Result<(String, Oid)> {
    let base = item.base.as_deref().unwrap_or_default();
    let range = format!("{base}..{c0}");
    let out = jj(root, &["duplicate", &range, "--onto", tip])?;
    let made: Vec<(String, String)> = out
        .lines()
        .filter_map(|l| {
            let mut w = l.split_whitespace();
            (w.next() == Some("Duplicated")).then_some(())?;
            let old = w.next()?;
            (w.next() == Some("as")).then_some(())?;
            Some((old.to_owned(), w.next()?.to_owned()))
        })
        .collect();
    let new: Vec<String> = made.iter().map(|(_, n)| n.clone()).collect();
    let head = made
        .iter()
        .find(|(old, _)| c0.starts_with(old.as_str()))
        .map(|(_, n)| n.clone())
        .ok_or_else(|| tool_failed("jj duplicate", format!("unexpected output: {}", out.trim())))?;
    let conflicted = jj(
        root,
        &[
            "log",
            "--no-graph",
            "-r",
            &new.join("|"),
            "-T",
            "if(conflict, \"conflict\\n\")",
        ],
    )?
    .contains("conflict");
    if conflicted {
        let mut args = vec!["abandon"];
        args.extend(new.iter().map(String::as_str));
        if let Err(e) = jj(root, &args) {
            warnings.push(format!("jj abandon: {e}"));
        }
        note_conflict(root, item.tree.as_str(), tip)?;
        return Err(refuse(
            "conflict",
            format!(
                "{} conflicts with {} at {}",
                item.tree.short(),
                target(root)?,
                cliout::short(tip)
            ),
        ));
    }
    let commit = commit_of(root, &head)?;
    let t1 = review
        .store
        .resolve(&commit)
        .map_err(|e| tool_failed("ledger", e))?
        .tree;

    // Record the rebased tree, tagged so stats don't count it as an attempt.
    let records = super::queue::latest_records(&review.snapshot.events);
    let job = records
        .get(&item.tree)
        .and_then(|(_, r)| text(&r.meta, "job"))
        .map(str::to_owned);
    let mut entries = vec![format!("base={tip}"), format!("rebased_from={}", item.tree)];
    if let Some(job) = job {
        entries.push(format!("job={job}"));
    }
    let meta = entries
        .iter()
        .map(|e| e.parse::<ledger::cli::MetaArg>())
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|e| tool_failed("ledger meta", e))?;
    ledger::commands::record(
        &review.store,
        &ledger::cli::RecordArgs {
            candidate: commit.clone(),
            change_id: Some(head.clone()),
            group: Some(item.group.clone()),
            meta: ledger::cli::MetaArgs { entries: meta },
        },
    )
    .map_err(|e| tool_failed("ledger record", e))?;

    let passed = gate_in_workspace(root, &commit, &t1, policy, warnings)?;
    if !passed {
        return Err(refuse(
            "gates-failed-after-rebase",
            format!(
                "{} rebased onto {} fails its gates (tree {})",
                item.tree.short(),
                cliout::short(tip),
                t1.short()
            ),
        ));
    }
    Ok((commit, t1))
}

/// Run `gates` on `tree` (the tree of `commit`) in a temporary workspace.
fn gate_in_workspace(
    root: &Path,
    commit: &str,
    tree: &Oid,
    policy: &str,
    warnings: &mut Vec<String>,
) -> Result<bool> {
    let name = format!("land-{}", &tree.as_str()[..12]);
    let config = crate::project::ProjectToml::read(root)?
        .and_then(|p| p.jobs)
        .unwrap_or_default();
    let template = config
        .workspaces
        .unwrap_or_else(|| crate::jobs::DEFAULT_WORKSPACES.to_owned());
    let ws = root.join(
        template
            .replace("{repo}", &crate::jobs::repo_name(root))
            .replace("{job_id}", &name),
    );
    if let Some(parent) = ws.parent() {
        std::fs::create_dir_all(parent).ctx(|| format!("creating {}", parent.display()))?;
    }
    let ws_arg = ws.display().to_string();
    jj(
        root,
        &["workspace", "add", "--name", &name, "-r", commit, &ws_arg],
    )?;
    let argv = exec::argv(&[
        "gates",
        "run",
        "--cand",
        tree.as_str(),
        "--workspace",
        &ws_arg,
        "--policy",
        policy,
        "--format",
        "json",
    ]);
    let ran = Runner::new().probe(root, &argv);
    // The workspace's empty working-copy commit goes with it.
    let wc = commit_of(root, &format!("{name}@")).ok();
    if let Err(e) = jj(root, &["workspace", "forget", &name]) {
        warnings.push(format!("jj workspace forget {name}: {e}"));
    }
    if let Some(wc) = wc
        && let Err(e) = jj(root, &["abandon", &wc])
    {
        warnings.push(format!("jj abandon {wc}: {e}"));
    }
    let _ = std::fs::remove_dir_all(&ws);
    let out = ran.map_err(|e| Error::MissingProgram {
        program: "gates".into(),
        needed_by: "atelier land".into(),
        detail: e.to_string(),
    })?;
    if !matches!(out.code, Some(0 | 1)) {
        return Err(tool_failed("gates run", out.text().trim()));
    }
    let report: serde_json::Value = serde_json::from_str(&out.stdout)
        .map_err(|e| tool_failed("gates run", format!("invalid JSON ({e})")))?;
    Ok(report["passed"] == true)
}

/// What `reject`, `revise` and `prune` did to one candidate.
#[derive(Debug, Clone, Serialize)]
pub struct Rejected {
    pub tree: Oid,
    pub action: String,
    pub reason: String,
    /// The issue went back to the ready queue.
    pub issue_ready: bool,
    pub warnings: Vec<String>,
}

/// `reject` / `revise` (the delete half): delete with the human's reason,
/// comment it on the issue and put the issue back in the ready queue.
pub fn reject(root: &Path, arg: &str, reason: &str, action: &str) -> Result<(Rejected, Item)> {
    if reason.trim().is_empty() {
        return Err(refuse("not-eligible", "a reason is required"));
    }
    let review = Review::open(root)?;
    let tree = find(&review, arg)?;
    let item = describe(&review, root, &tree)?;
    undecided(&review, &item)?;
    let blob = policy_blob(root, &review, item.base.as_deref())?;
    let meta = decision_meta(&item, DecidedBy::Human, action, Some(reason), &blob)?;
    ledger::commands::delete(
        &review.store,
        &ledger::cli::DeleteArgs {
            candidate: tree.as_str().to_owned(),
            reason: Some(reason.to_owned()),
            resolves: Vec::new(),
            meta,
        },
    )
    .map_err(|e| tool_failed("ledger delete", e))?;
    let mut warnings = Vec::new();
    let mut issue_ready = false;
    if let Some(issue) = &item.issue {
        let api = crate::doctor::issues_api(root);
        let verb = if action == "revise" {
            "needs changes"
        } else {
            "rejected"
        };
        let message = format!("Candidate {} {verb}: {reason}", tree.short());
        let r = api.load().and_then(|g| {
            api.comment(&g, &issue.id, &message)?;
            api.set_state(&g, &issue.id, None)
        });
        match r {
            Ok(_) => issue_ready = true,
            Err(e) => warnings.push(format!("issues {}: {e}", issue.short)),
        }
    }
    Ok((
        Rejected {
            tree,
            action: action.to_owned(),
            reason: reason.to_owned(),
            issue_ready,
            warnings,
        },
        item,
    ))
}

/// The revision job's request: the reviewed candidate's issue, its base,
/// and its commit to start from.
pub fn revision_request(root: &Path, item: &Item) -> Result<crate::jobs::Request> {
    let review = Review::open(root)?;
    let commit = candidate_commit(root, &review, item)?;
    let issue = item
        .issue
        .as_ref()
        .map_or_else(|| item.issue_short().to_owned(), |i| i.id.clone());
    Ok(crate::jobs::Request {
        issue,
        base: item.base.clone(),
        revise: Some(crate::jobs::spec::Revise {
            tree: item.tree.as_str().to_owned(),
            commit,
        }),
        ..crate::jobs::Request::default()
    })
}

/// `review prune`: the marked candidates (optionally only those with mark
/// `mark`); with `yes`, delete each (reason: its marks).
pub fn prune(root: &Path, mark: Option<&str>, yes: bool) -> Result<(Vec<Item>, Vec<Rejected>)> {
    let review = Review::open(root)?;
    let tip = super::tip(&review, &target(root)?);
    let marked: Vec<Item> = review
        .items(None, &conflicts(root, tip.as_deref()))?
        .into_iter()
        .filter(|i| !i.marks.is_empty())
        .filter(|i| mark.is_none_or(|m| i.marks.iter().any(|x| x == m)))
        .collect();
    if !yes {
        return Ok((marked, Vec::new()));
    }
    let mut done = Vec::new();
    for item in &marked {
        let reason = format!("marked {}", item.marks.join(", "));
        let blob = policy_blob(root, &review, item.base.as_deref())?;
        let meta = decision_meta(item, DecidedBy::Human, "prune", Some(&reason), &blob)?;
        ledger::commands::delete(
            &review.store,
            &ledger::cli::DeleteArgs {
                candidate: item.tree.as_str().to_owned(),
                reason: Some(reason.clone()),
                resolves: Vec::new(),
                meta,
            },
        )
        .map_err(|e| tool_failed("ledger delete", e))?;
        done.push(Rejected {
            tree: item.tree.clone(),
            action: "prune".into(),
            reason,
            issue_ready: false,
            warnings: Vec::new(),
        });
    }
    Ok((marked, done))
}

/// The review policy of `item`'s base (the fallback if there is none).
pub fn policy_of(review: &Review, item: &Item) -> ReviewFile {
    item.base.as_deref().map_or_else(ReviewFile::absent, |b| {
        Bases::new(&review.store).review(b).0
    })
}
