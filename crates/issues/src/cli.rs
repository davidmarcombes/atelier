//! Command-line interface. Mirrors `docs/issues-spec.md` §4 (commands), §7
//! (JSON shapes) and the compact output fields (docs/cli-conventions.md). Each command loads the full listing once, resolves ids
//! locally, and passes only full ids to git-bug.

use std::fmt::Write as _;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use clap::{ArgGroup, Args, Parser, Subcommand};
use cliout::{flag, push};
use serde_json::{Value, json};

use crate::api::{Issues, NewIssue};
use crate::gitbug::{GitBug, Status};
use crate::graph::{Graph, IssueRef, Node};
use crate::lint::{self, Finding};
use crate::model::{self, Issue, Kind, Prio, Relation, State};
use crate::{Error, Result};

#[derive(Debug, Parser)]
#[command(
    name = "issues",
    version,
    about = "Planning on top of git-bug: relations, a ready queue, validated labels",
    disable_help_subcommand = true,
    after_help = "Examples (more in `issues <command> --help`):
  issues ready --limit 5
  issues new \"Fix login timeout\" --type bug --prio 1 --blocked-by 3f2a91c"
)]
pub struct Cli {
    #[command(flatten)]
    pub format: cliout::FormatArgs,

    /// Run as if started in PATH (any directory inside the repository).
    #[arg(short = 'C', global = true, value_name = "PATH")]
    pub dir: Option<PathBuf>,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Check git-bug (installed, tested version) and that an identity exists.
    #[command(after_help = "Examples:\n  issues init\n  issues -C ../other-repo init")]
    Init,
    /// Create an issue with validated labels; prints its id.
    #[command(
        after_help = "Examples:\n  issues new \"Fix login timeout\" --type bug --prio 1\n  issues new \"Split the parser\" --type chore --prio 2 --parent 9be0d4a -F notes.md"
    )]
    New(NewArgs),
    /// An issue plus its computed relations.
    #[command(after_help = "Examples:\n  issues show 3f2a91c\n  issues --json show 3f2")]
    Show(IdArg),
    /// Open, unblocked, not-in-progress, non-epic issues, most urgent first.
    #[command(after_help = "Examples:\n  issues ready\n  issues ready --type bug --limit 3")]
    Ready(ReadyArgs),
    /// Add relation labels (refuses cycles).
    #[command(
        after_help = "Examples:\n  issues link 3f2a91c --blocked-by 9be0d4a\n  issues link 3f2a91c --parent 1c0ffee --found-in 77aa001"
    )]
    Link(LinkArgs),
    /// Remove relation labels.
    #[command(after_help = "Examples:\n  issues unlink 3f2a91c --blocked-by 9be0d4a")]
    Unlink(LinkArgs),
    /// Mark an issue in progress (`state:doing`); refuses one waiting for review.
    #[command(after_help = "Examples:\n  issues start 3f2a91c")]
    Start(IdArg),
    /// Mark an issue waiting for a human review of its candidate (`state:review`).
    #[command(after_help = "Examples:\n  issues review 3f2a91c")]
    Review(IdArg),
    /// Clear `state:doing` or `state:review`.
    #[command(after_help = "Examples:\n  issues stop 3f2a91c")]
    Stop(IdArg),
    /// Close an issue; prints the issues this unblocks.
    #[command(
        after_help = "Examples:\n  issues close 3f2a91c\n  issues close 3f2a91c --reason \"fixed in main\""
    )]
    Close(CloseArgs),
    /// Parent/child and blocking chains as indented trees.
    #[command(after_help = "Examples:\n  issues tree 3f2a91c")]
    Tree(IdArg),
    /// Check label conventions and relations; exit 1 if there are errors.
    #[command(after_help = "Examples:\n  issues lint")]
    Lint,
}

#[derive(Debug, Args)]
pub struct IdArg {
    /// Issue id or unique prefix.
    pub id: String,
}

#[derive(Debug, Args)]
pub struct NewArgs {
    /// One-line title.
    pub title: String,
    #[arg(long = "type", value_parser = parse_kind)]
    pub kind: Kind,
    /// 0 (most urgent) to 3.
    #[arg(long, value_parser = parse_prio)]
    pub prio: Prio,
    /// Body text.
    #[arg(long, conflicts_with = "file")]
    pub body: Option<String>,
    /// Read the body from FILE (`-` for stdin).
    #[arg(short = 'F', long, value_name = "FILE")]
    pub file: Option<PathBuf>,
    #[arg(long, value_name = "ID")]
    pub blocked_by: Vec<String>,
    #[arg(long, value_name = "ID")]
    pub parent: Option<String>,
    #[arg(long, value_name = "ID")]
    pub found_in: Option<String>,
}

#[derive(Debug, Args)]
pub struct ReadyArgs {
    /// Only issues of this type.
    #[arg(long = "type", value_parser = parse_kind)]
    pub kind: Option<Kind>,
    /// At most N issues.
    #[arg(long, value_name = "N")]
    pub limit: Option<usize>,
}

#[derive(Debug, Args)]
#[command(group(ArgGroup::new("relation").required(true).multiple(true)))]
pub struct LinkArgs {
    /// Issue id or unique prefix.
    pub id: String,
    #[arg(long, value_name = "ID", group = "relation")]
    pub blocked_by: Vec<String>,
    #[arg(long, value_name = "ID", group = "relation")]
    pub parent: Option<String>,
    #[arg(long, value_name = "ID", group = "relation")]
    pub found_in: Vec<String>,
}

impl LinkArgs {
    fn targets(&self) -> Vec<(Relation, &str)> {
        let mut out: Vec<(Relation, &str)> = Vec::new();
        out.extend(
            self.blocked_by
                .iter()
                .map(|t| (Relation::BlockedBy, t.as_str())),
        );
        out.extend(self.parent.iter().map(|t| (Relation::Parent, t.as_str())));
        out.extend(
            self.found_in
                .iter()
                .map(|t| (Relation::FoundIn, t.as_str())),
        );
        out
    }
}

#[derive(Debug, Args)]
pub struct CloseArgs {
    /// Issue id or unique prefix.
    pub id: String,
    /// Added as a comment before closing.
    #[arg(long)]
    pub reason: Option<String>,
}

fn parse_kind(s: &str) -> std::result::Result<Kind, String> {
    Kind::parse(s).ok_or_else(|| "expected one of bug, feat, chore, epic".to_owned())
}

fn parse_prio(s: &str) -> std::result::Result<Prio, String> {
    s.parse::<u8>()
        .ok()
        .and_then(Prio::new)
        .ok_or_else(|| "expected 0, 1, 2 or 3".to_owned())
}

/// What a command produced: human text, the JSON document, compact lines
/// (each ending in a newline), the exit code.
#[derive(Debug)]
pub struct Output {
    pub human: String,
    pub json: Value,
    pub compact: String,
    pub exit: u8,
}

impl Output {
    fn ok(human: String, json: Value, compact: String) -> Output {
        Output {
            human,
            json,
            compact,
            exit: 0,
        }
    }
}

/// `-` or the prio number.
fn prio_field(i: &Issue) -> String {
    i.prio()
        .map_or_else(|| "-".to_owned(), |p| p.get().to_string())
}

/// `<id7> <prio> <type> <title>`, as in `ready`.
fn compact_issue(out: &mut String, tag: Option<&str>, i: &Issue) {
    let mut f: Vec<String> = tag.map(str::to_owned).into_iter().collect();
    f.extend([
        i.short().to_owned(),
        prio_field(i),
        i.kind().map_or("-", Kind::as_str).to_owned(),
        i.title.clone(),
    ]);
    push(out, &f);
}

impl Cli {
    pub fn run(&self) -> Result<Output> {
        let dir = match &self.dir {
            Some(d) if !d.is_dir() => {
                return Err(Error::Invalid(format!(
                    "no such directory: {}",
                    d.display()
                )));
            }
            Some(d) => d.clone(),
            None => std::env::current_dir()?,
        };
        let gb = GitBug::new(&dir);
        let result = match &self.command {
            Command::Init => init(&gb),
            Command::New(a) => new(&gb, a),
            Command::Show(a) => show(&gb, &a.id),
            Command::Ready(a) => ready(&gb, a),
            Command::Link(a) => link(&gb, a),
            Command::Unlink(a) => unlink(&gb, a),
            Command::Start(a) => set_state(&gb, &a.id, Some(State::Doing)),
            Command::Review(a) => set_state(&gb, &a.id, Some(State::Review)),
            Command::Stop(a) => set_state(&gb, &a.id, None),
            Command::Close(a) => close(&gb, a),
            Command::Tree(a) => tree(&gb, &a.id),
            Command::Lint => lint(&gb),
        };
        result.map_err(|e| match e {
            Error::NoIdentity { hint } if hint.is_empty() => Error::NoIdentity {
                hint: "; run `issues init` to see how to create one".to_owned(),
            },
            e => e,
        })
    }
}

fn load(gb: &GitBug) -> Result<Graph> {
    Issues::from_git_bug(gb.clone()).load()
}

// ---------------------------------------------------------------- formatting

/// Stable JSON summary of an issue (spec §5).
pub fn summary(i: &Issue) -> Value {
    json!({
        "id": i.id,
        "short": i.short(),
        "title": i.title,
        "status": i.status.as_str(),
        "type": i.kind().map(Kind::as_str),
        "prio": i.prio().map(Prio::get),
        "doing": i.doing,
        "review": i.review,
        "labels": i.labels,
        "created": i.created_time,
        "author": i.author,
    })
}

fn line(i: &Issue) -> String {
    let prio = i
        .prio()
        .map_or_else(|| "p-".to_owned(), |p| format!("p{}", p.get()));
    let kind = i.kind().map_or("-", Kind::as_str);
    let doing = match (i.doing, i.review) {
        (true, _) => "  [doing]",
        (false, true) => "  [review]",
        (false, false) => "",
    };
    format!(
        "{}  {:<6}  {prio}  {kind:<5}  {}{doing}",
        i.short(),
        i.status.as_str(),
        i.title
    )
}

fn ref_line(g: &Graph, id: &str) -> String {
    g.get(id)
        .map_or_else(|| format!("{}  missing", model::short(id)), line)
}

fn lines(issues: &[&Issue]) -> String {
    issues
        .iter()
        .map(|i| line(i))
        .collect::<Vec<_>>()
        .join("\n")
}

// ---------------------------------------------------------------- commands

fn init(gb: &GitBug) -> Result<Output> {
    let r = Issues::from_git_bug(gb.clone()).check()?;
    let id = &r.identity;
    Ok(Output::ok(
        format!(
            "git-bug {} ({})\nidentity: {} {}",
            r.version, r.program, id.short, id.name
        ),
        json!({
            "git_bug": { "program": r.program, "version": r.version },
            "identity": { "id": id.id, "short": id.short, "name": id.name },
        }),
        cliout::line(&[r.version.as_str(), &id.short, &id.name]) + "\n",
    ))
}

fn read_body(a: &NewArgs) -> Result<String> {
    match (&a.body, &a.file) {
        (Some(b), _) => Ok(b.clone()),
        (None, Some(p)) if p == Path::new("-") => {
            let mut s = String::new();
            std::io::stdin().read_to_string(&mut s)?;
            Ok(s)
        }
        (None, Some(p)) => Ok(std::fs::read_to_string(p)?),
        (None, None) => Ok(String::new()),
    }
}

fn new(gb: &GitBug, a: &NewArgs) -> Result<Output> {
    model::validate_title(&a.title)?;
    let request = NewIssue {
        title: a.title.clone(),
        body: read_body(a)?,
        kind: a.kind,
        prio: a.prio,
        blocked_by: a.blocked_by.clone(),
        parent: a.parent.clone(),
        found_in: a.found_in.clone(),
    };
    let issue = Issues::from_git_bug(gb.clone()).create(&request)?;
    Ok(Output::ok(
        issue.short().to_owned(),
        json!({ "issue": summary(&issue) }),
        format!("{}\n", issue.short()),
    ))
}

fn ref_json(r: &IssueRef) -> Value {
    json!({ "id": r.id, "short": r.short, "title": r.title, "status": r.status.as_str() })
}

fn show(gb: &GitBug, query: &str) -> Result<Output> {
    let issues = Issues::from_git_bug(gb.clone());
    let g = issues.load()?;
    let d = issues.detail(&g, query)?;
    let issue = &d.issue;
    let r = &d.relations;
    let list = |refs: &[IssueRef]| refs.iter().map(ref_json).collect::<Vec<_>>();
    let relations = json!({
        "blocked_by": list(&r.blocked_by),
        "blocks": list(&r.blocks),
        "parent": list(&r.parent),
        "children": list(&r.children),
        "found_in": list(&r.found_in),
        "discoveries": list(&r.discoveries),
    });
    let mut doc = summary(issue);
    doc["body"] = json!(d.body);
    doc["comments"] = d
        .comments
        .iter()
        .map(|c| json!({ "author": c.author, "message": c.message }))
        .collect();

    let mut human = line(issue);
    let _ = write!(
        human,
        "\nauthor: {}, created {}",
        issue.author, issue.created_time
    );
    if !issue.other.is_empty() {
        let _ = write!(human, "\nother labels: {}", issue.other.join(", "));
    }
    let sections: [(&str, &[IssueRef]); 6] = [
        ("blocked by", &r.blocked_by),
        ("blocks", &r.blocks),
        ("parent", &r.parent),
        ("children", &r.children),
        ("found in", &r.found_in),
        ("discoveries", &r.discoveries),
    ];
    for (title, refs) in sections {
        for x in refs {
            let _ = write!(human, "\n{title:<12} {}", ref_line(&g, &x.id));
        }
    }
    if !d.body.is_empty() {
        let _ = write!(human, "\n\n{}", d.body);
    }
    for c in &d.comments {
        let _ = write!(human, "\n\n--- {}\n{}", c.author, c.message);
    }
    let mut compact = String::new();
    push(
        &mut compact,
        &[
            "issue",
            issue.short(),
            issue.status.as_str(),
            issue.kind().map_or("-", Kind::as_str),
            &prio_field(issue),
            &issue.title,
        ],
    );
    for l in &issue.labels {
        push(&mut compact, &["label", l.as_str()]);
    }
    let kinds: [(&str, &[IssueRef]); 6] = [
        ("blocked-by", &r.blocked_by),
        ("blocks", &r.blocks),
        ("parent", &r.parent),
        ("children", &r.children),
        ("found-in", &r.found_in),
        ("discoveries", &r.discoveries),
    ];
    for (kind, refs) in kinds {
        for x in refs {
            push(&mut compact, &["rel", kind, &x.short, x.status.as_str()]);
        }
    }
    if !d.body.is_empty() {
        push(&mut compact, &["body", d.body.as_str()]);
    }
    for c in &d.comments {
        push(&mut compact, &["comment", c.author.as_str(), &c.message]);
    }
    Ok(Output::ok(
        human,
        json!({ "issue": doc, "relations": relations }),
        compact,
    ))
}

fn ready(gb: &GitBug, a: &ReadyArgs) -> Result<Output> {
    let g = load(gb)?;
    let mut list = g.ready(a.kind);
    if let Some(n) = a.limit {
        list.truncate(n);
    }
    let human = if list.is_empty() {
        "nothing ready".to_owned()
    } else {
        lines(&list)
    };
    let json: Vec<Value> = list.iter().map(|i| summary(i)).collect();
    let mut compact = String::new();
    for i in &list {
        compact_issue(&mut compact, None, i);
    }
    Ok(Output::ok(human, json!({ "issues": json }), compact))
}

fn link(gb: &GitBug, a: &LinkArgs) -> Result<Output> {
    let g = load(gb)?;
    let issue = g.resolve(&a.id)?;
    let mut add: Vec<String> = Vec::new();
    let mut present: Vec<String> = Vec::new();
    for (rel, query) in a.targets() {
        let target = g.resolve(query)?;
        if g.would_cycle(rel, &issue.id, &target.id) {
            return Err(Error::Invalid(format!(
                "{} {rel} {} would create a cycle",
                issue.short(),
                target.short()
            )));
        }
        if rel == Relation::Parent
            && let Some(p) = issue.parents.iter().find(|p| **p != target.id)
        {
            return Err(Error::Invalid(format!(
                "{} already has parent {}; unlink it first",
                issue.short(),
                model::short(p)
            )));
        }
        let label = model::relation_label(rel, &target.id);
        if issue.has_label(&label) {
            if !present.contains(&label) {
                present.push(label);
            }
        } else if !add.contains(&label) {
            add.push(label);
        }
    }
    gb.add_labels(&issue.id, &add)?;
    let updated = issue.with_changes(&add, &[]);
    let mut compact = String::new();
    for l in &add {
        push(&mut compact, &["added", l.as_str()]);
    }
    for l in &present {
        push(&mut compact, &["present", l.as_str()]);
    }
    Ok(Output::ok(
        change_human(&updated, "added", &add),
        json!({ "issue": summary(&updated), "added": add }),
        compact,
    ))
}

fn unlink(gb: &GitBug, a: &LinkArgs) -> Result<Output> {
    let g = load(gb)?;
    let issue = g.resolve(&a.id)?;
    let mut remove: Vec<String> = Vec::new();
    for (rel, query) in a.targets() {
        // Resolve against the issue's own labels: the target may be dangling.
        let target = model::resolve_in(issue.relation(rel), query)?;
        let label = model::relation_label(rel, target);
        if !remove.contains(&label) {
            remove.push(label);
        }
    }
    gb.remove_labels(&issue.id, &remove)?;
    let updated = issue.with_changes(&[], &remove);
    let mut compact = String::new();
    for l in &remove {
        push(&mut compact, &["removed", l.as_str()]);
    }
    Ok(Output::ok(
        change_human(&updated, "removed", &remove),
        json!({ "issue": summary(&updated), "removed": remove }),
        compact,
    ))
}

fn change_human(issue: &Issue, verb: &str, labels: &[String]) -> String {
    if labels.is_empty() {
        format!("{}: nothing to change", issue.short())
    } else {
        let shown: Vec<String> = labels.iter().map(|l| model::display_label(l)).collect();
        format!("{}: {verb} {}", issue.short(), shown.join(", "))
    }
}

fn set_state(gb: &GitBug, query: &str, want: Option<State>) -> Result<Output> {
    let g = load(gb)?;
    let (updated, changed) = Issues::from_git_bug(gb.clone()).set_state(&g, query, want)?;
    let issue = &updated;
    let human = match (changed, want) {
        (false, Some(State::Doing)) => format!("{}: already in progress", issue.short()),
        (false, Some(State::Review)) => format!("{}: already waiting for review", issue.short()),
        (false, None) => format!("{}: not in progress", issue.short()),
        (true, Some(State::Doing)) => format!("{}: started", issue.short()),
        (true, Some(State::Review)) => format!("{}: waiting for review", issue.short()),
        (true, None) => format!("{}: stopped", issue.short()),
    };
    Ok(Output::ok(
        human,
        json!({ "issue": summary(&updated), "changed": changed }),
        cliout::line(&[issue.short(), flag(changed)]) + "\n",
    ))
}

fn close(gb: &GitBug, a: &CloseArgs) -> Result<Output> {
    let g = load(gb)?;
    let issue = g.resolve(&a.id)?;
    if !issue.is_open() {
        return Ok(Output::ok(
            format!("{}: already closed", issue.short()),
            json!({ "issue": summary(issue), "changed": false, "unblocked": [] }),
            cliout::line(&["closed", issue.short(), "0"]) + "\n",
        ));
    }
    if let Some(reason) = &a.reason {
        gb.comment(&issue.id, reason)?;
    }
    let remove: Vec<String> = issue
        .states()
        .into_iter()
        .map(|s| s.label().to_owned())
        .collect();
    gb.remove_labels(&issue.id, &remove)?;
    gb.set_status(&issue.id, Status::Closed)?;

    let mut updated = issue.with_changes(&[], &remove);
    updated.status = Status::Closed;
    let unblocked = g.unblocked_by_closing(&issue.id);
    let mut human = format!("{}: closed", issue.short());
    if !unblocked.is_empty() {
        let _ = write!(human, "\nnow unblocked:\n{}", lines(&unblocked));
    }
    let mut compact = cliout::line(&["closed", issue.short(), "1"]) + "\n";
    for i in &unblocked {
        push(&mut compact, &["unblocked", i.short(), &i.title]);
    }
    let unblocked: Vec<Value> = unblocked.iter().map(|i| summary(i)).collect();
    Ok(Output::ok(
        human,
        json!({ "issue": summary(&updated), "changed": true, "unblocked": unblocked }),
        compact,
    ))
}

fn node_json(g: &Graph, n: &Node) -> Value {
    let mut v = ref_json(&g.reference(&n.id));
    v["repeat"] = json!(n.repeat);
    v["children"] = n.children.iter().map(|c| node_json(g, c)).collect();
    v
}

fn node_human(g: &Graph, n: &Node, mark: &str, depth: usize, out: &mut String) {
    let star = if n.id == mark { "* " } else { "" };
    let repeat = if n.repeat { "  (see above)" } else { "" };
    let _ = write!(
        out,
        "\n{}{star}{}{repeat}",
        "  ".repeat(depth + 1),
        ref_line(g, &n.id)
    );
    for c in &n.children {
        node_human(g, c, mark, depth + 1, out);
    }
}

/// `<section> <depth> <id7> <status> <is-target> <repeat> <title>`.
fn node_compact(g: &Graph, section: &str, n: &Node, mark: &str, depth: usize, out: &mut String) {
    let r = g.reference(&n.id);
    let title = r.title.as_deref().unwrap_or("-");
    push(
        out,
        &[
            section,
            &depth.to_string(),
            &r.short,
            r.status.as_str(),
            flag(n.id == mark),
            flag(n.repeat),
            title,
        ],
    );
    for c in &n.children {
        node_compact(g, section, c, mark, depth + 1, out);
    }
}

fn tree(gb: &GitBug, query: &str) -> Result<Output> {
    let g = load(gb)?;
    let issue = g.resolve(query)?;
    let trees = [
        (
            "hierarchy",
            "hierarchy (parent > children)",
            g.hierarchy(&issue.id),
            "hierarchy",
        ),
        (
            "blocked_by",
            "waits on (blocked-by)",
            g.blocked_by_tree(&issue.id),
            "waits-on",
        ),
        (
            "blocks",
            "waited on by (blocks)",
            g.blocks_tree(&issue.id),
            "waited-by",
        ),
    ];
    let mut human = String::new();
    let mut compact = String::new();
    let mut doc = json!({ "id": issue.id });
    for (key, title, node, section) in &trees {
        node_compact(&g, section, node, &issue.id, 0, &mut compact);
        if !human.is_empty() {
            human.push('\n');
        }
        human.push_str(title);
        human.push(':');
        node_human(&g, node, &issue.id, 0, &mut human);
        doc[*key] = node_json(&g, node);
    }
    Ok(Output::ok(human, doc, compact))
}

// ---------------------------------------------------------------- lint

fn lint(gb: &GitBug) -> Result<Output> {
    let g = load(gb)?;
    let findings = lint::findings(&g);
    let to_json = |f: &Finding| {
        json!({
            "code": f.code,
            "id": f.id,
            "short": f.id.as_deref().map(model::short),
            "message": f.message,
        })
    };
    let errors: Vec<Value> = findings.iter().filter(|f| f.error).map(to_json).collect();
    let warnings: Vec<Value> = findings.iter().filter(|f| !f.error).map(to_json).collect();
    let mut compact = String::new();
    for f in &findings {
        let level = if f.error { "error" } else { "warning" };
        let short = f.id.as_deref().map_or("-", model::short);
        push(&mut compact, &[level, f.code, short, &f.message]);
    }
    let mut human = String::new();
    for f in &findings {
        let level = if f.error { "error  " } else { "warning" };
        let short = f.id.as_deref().map_or("-", model::short);
        let _ = writeln!(human, "{level}  {short}  {}: {}", f.code, f.message);
    }
    let _ = write!(
        human,
        "{} issues, {} errors, {} warnings",
        g.issues().len(),
        errors.len(),
        warnings.len()
    );
    Ok(Output {
        human,
        compact,
        exit: u8::from(!errors.is_empty()),
        json: json!({ "errors": errors, "warnings": warnings }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn every_command_has_examples() {
        for sub in Cli::command().get_subcommands() {
            let help = sub
                .get_after_help()
                .map_or_else(String::new, ToString::to_string);
            assert!(
                help.starts_with("Examples:"),
                "{} has no examples",
                sub.get_name()
            );
        }
    }
}
