//! The reviewer pass (docs/review-spec.md §3.1, ADR 0051): after a job's
//! gates pass, and when the base's review policy asks for it, a second
//! agent run gets the issue, its checklist and the candidate's diff, and
//! answers met / not-met / unclear for each checklist item. It runs through
//! a harness profile like the worker, so no agent is named here.
//!
//! The answer is stored with the job (`jobs/<id>/reviewer.json`, and in
//! `result.json`); the review rule reads it (`reviewer:` reasons) and
//! `review show` displays it. The reviewer's edits, if any, are discarded:
//! it works on a scratch change on top of the candidate, abandoned after.

use std::fmt::Write as _;
use std::path::Path;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::spec::Job;
use super::stages::{Ctx, GRACE};
use crate::exec::{self, Ended, Runner, Spawn};
use crate::harness::{Harness, Vars};
use crate::review::format::Reviewer;
use crate::review::rule::ReviewerFacts;
use crate::templates::BUILTIN;

/// The reviewer's answer, in the job directory.
pub const FILE: &str = "reviewer.json";
/// The reviewer's prompt and output, in the job directory.
pub const PROMPT_FILE: &str = "review-prompt.md";
pub const LOG_FILE: &str = "reviewer.log";
/// The project's prompt template, relative to the repository root.
pub const PROJECT_TEMPLATE: &str = ".atelier/prompts/review.md";
/// Most diff characters put in the prompt; the reviewer can read the rest.
pub const MAX_DIFF_CHARS: usize = 150_000;
/// The checklist item used when the issue has no list.
pub const WHOLE_ISSUE: &str = "Everything the issue asks for (its title and description)";

/// One checklist item, judged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Verdict {
    pub item: String,
    /// `met`, `not-met` or `unclear`.
    pub verdict: String,
    pub reason: String,
}

/// `reviewer.json` (v1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub v: u32,
    /// `ok`: `items` has a verdict per checklist item. `failed`: no usable
    /// answer (see `message`).
    pub status: String,
    pub message: Option<String>,
    /// The harness profile and model used.
    pub harness: String,
    pub model: String,
    pub items: Vec<Verdict>,
    pub cost_usd: Option<f64>,
    pub duration_s: Option<f64>,
}

impl Report {
    /// What the review rule looks at.
    pub fn facts(&self) -> ReviewerFacts {
        let count = |v: &str| self.items.iter().filter(|i| i.verdict == v).count();
        ReviewerFacts {
            found: self.status == "ok",
            met: count("met"),
            not_met: count("not-met"),
            unclear: count("unclear"),
        }
    }

    fn failed(harness: &str, model: &str, message: impl Into<String>) -> Report {
        Report {
            v: super::spec::V,
            status: "failed".into(),
            message: Some(message.into()),
            harness: harness.to_owned(),
            model: model.to_owned(),
            items: Vec::new(),
            cost_usd: None,
            duration_s: None,
        }
    }
}

/// The reviewer's answer for job `job`, if it ran and its file is still
/// there. `runtime` is `<git-common-dir>/atelier/runtime`.
pub fn load(runtime: &Path, job: &str) -> Option<Report> {
    let path = runtime.join("jobs").join(job).join(FILE);
    let bytes = ledger::files::read(&path).ok().flatten()?;
    serde_json::from_slice(&bytes).ok()
}

/// `met`, `not-met` or `unclear` for what the reviewer wrote, if it is one
/// of those (any case; `not met`, `not_met` and `can't tell` too).
fn verdict_word(s: &str) -> Option<&'static str> {
    let w: String = s
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| if c == ' ' || c == '_' { '-' } else { c })
        .collect();
    match w.as_str() {
        "met" => Some("met"),
        "not-met" | "unmet" => Some("not-met"),
        "unclear" | "can't-tell" | "cannot-tell" | "unknown" => Some("unclear"),
        _ => None,
    }
}

/// The JSON object with a `checklist` array in `text`: the last fenced
/// `json` block that has one, else the last line that is one.
fn verdict_block(text: &str) -> Option<Value> {
    let parse = |s: &str| {
        serde_json::from_str::<Value>(s.trim())
            .ok()
            .filter(|v| v["checklist"].is_array())
    };
    let mut found = None;
    let mut rest = text;
    while let Some(start) = rest.find("```json") {
        let after = &rest[start + "```json".len()..];
        let end = after.find("```").unwrap_or(after.len());
        if let Some(v) = parse(&after[..end]) {
            found = Some(v);
        }
        rest = &after[end..];
        rest = rest.strip_prefix("```").unwrap_or(rest);
    }
    found.or_else(|| text.lines().rev().find_map(parse))
}

/// The verdicts in the reviewer's answer `text`, one per item of `items`
/// (1-based `item` numbers). An item it didn't judge, or judged with an
/// unknown word, is `unclear`. No verdict block at all is an error.
pub fn parse_verdicts(text: &str, items: &[String]) -> Result<Vec<Verdict>, String> {
    let block = verdict_block(text)
        .ok_or("no ```json block with a \"checklist\" array in the reviewer's answer")?;
    let mut out: Vec<Verdict> = items
        .iter()
        .map(|i| Verdict {
            item: i.clone(),
            verdict: "unclear".into(),
            reason: "the reviewer gave no verdict for this item".into(),
        })
        .collect();
    for entry in block["checklist"].as_array().into_iter().flatten() {
        let n = entry["item"]
            .as_u64()
            .or_else(|| entry["item"].as_str().and_then(|s| s.trim().parse().ok()));
        let Some(slot) = n
            .and_then(|n| usize::try_from(n).ok())
            .and_then(|n| n.checked_sub(1))
            .and_then(|i| out.get_mut(i))
        else {
            continue;
        };
        let said = entry["verdict"].as_str().unwrap_or_default();
        let reason = crate::usage::clip(entry["reason"].as_str().unwrap_or_default().trim(), 500);
        match verdict_word(said) {
            Some(w) => {
                w.clone_into(&mut slot.verdict);
                slot.reason = reason;
            }
            None => {
                slot.reason = format!(
                    "unknown verdict `{}`: {reason}",
                    crate::usage::clip(said, 40)
                );
            }
        }
    }
    Ok(out)
}

/// The base → candidate diff as unified-diff text, cut to
/// [`MAX_DIFF_CHARS`] (on a character boundary). `true` when cut.
pub fn diff_text(
    store: &ledger::store::Store,
    base: &str,
    cand_tree: &str,
) -> Result<(String, bool), String> {
    let base_tree = store.resolve(base).map_err(|e| e.to_string())?.tree;
    let cand = ledger::event::Oid::try_from(cand_tree.to_owned()).map_err(|e| e.to_string())?;
    let files =
        ledger::query::diff_trees(store, &base_tree, &cand, 3).map_err(|e| e.to_string())?;
    let mut out = String::new();
    for f in files {
        let status = match &f.status {
            ledger::query::FileStatus::Added => "added".to_owned(),
            ledger::query::FileStatus::Deleted => "deleted".to_owned(),
            ledger::query::FileStatus::Modified => "modified".to_owned(),
            ledger::query::FileStatus::Renamed { from } => format!("renamed from {from}"),
            ledger::query::FileStatus::Copied { from } => format!("copied from {from}"),
        };
        let _ = writeln!(out, "--- {} ({status})", f.path);
        if let Some(why) = f.skipped {
            let _ = writeln!(out, "({why}: not shown)");
        }
        for h in &f.hunks {
            let _ = writeln!(out, "{}", h.header);
            for l in &h.lines {
                let mark = match l.kind {
                    ledger::query::LineKind::Add => '+',
                    ledger::query::LineKind::Remove => '-',
                    ledger::query::LineKind::Context => ' ',
                };
                let _ = writeln!(out, "{mark}{}", l.text);
            }
        }
    }
    match out.char_indices().nth(MAX_DIFF_CHARS) {
        Some((cut, _)) => {
            out.truncate(cut);
            Ok((out, true))
        }
        None => Ok((out, false)),
    }
}

#[derive(Serialize)]
struct PromptCtx<'a> {
    issue: IssueCtx<'a>,
    body: &'a str,
    checklist: &'a [String],
    diff: &'a str,
    diff_truncated: bool,
    job: JobCtx<'a>,
}

#[derive(Serialize)]
struct IssueCtx<'a> {
    short: &'a str,
    title: &'a str,
}

#[derive(Serialize)]
struct JobCtx<'a> {
    id: &'a str,
}

/// What the reviewer's prompt is made of.
pub struct PromptInput<'a> {
    pub short: &'a str,
    pub title: &'a str,
    pub body: &'a str,
    pub checklist: &'a [String],
    pub diff: &'a str,
    pub diff_truncated: bool,
    pub job_id: &'a str,
}

/// Render the project's `.atelier/prompts/review.md`, else the built-in
/// `templates/prompts/review.md`.
pub fn render_prompt(root: &Path, input: &PromptInput<'_>) -> Result<String, String> {
    let path = root.join(PROJECT_TEMPLATE);
    let (name, source) = if path.is_file() {
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("reading {}: {e}", path.display()))?;
        (PROJECT_TEMPLATE.to_owned(), text)
    } else {
        let text = BUILTIN
            .get_file("prompts/review.md")
            .and_then(|f| f.contents_utf8())
            .ok_or("templates/prompts/review.md is missing from the binary")?;
        ("templates/prompts/review.md".to_owned(), text.to_owned())
    };
    let ctx = PromptCtx {
        issue: IssueCtx {
            short: input.short,
            title: input.title,
        },
        body: input.body.trim(),
        checklist: input.checklist,
        diff: input.diff,
        diff_truncated: input.diff_truncated,
        job: JobCtx { id: input.job_id },
    };
    let mut env = minijinja::Environment::new();
    env.set_undefined_behavior(minijinja::UndefinedBehavior::Strict);
    env.render_str(&source, minijinja::value::Serde(&ctx))
        .map_err(|e| format!("prompt template {name}: {e}"))
}

/// The checklist the reviewer judges: the issue's (task-list items, else
/// list items), else the whole issue as one item.
pub fn checklist(body: &str) -> Vec<String> {
    let items: Vec<String> = crate::review::checklist::items(body)
        .into_iter()
        .map(|i| i.text)
        .collect();
    if items.is_empty() {
        vec![WHOLE_ISSUE.to_owned()]
    } else {
        items
    }
}

/// The harness and model the reviewer runs with.
fn harness_for(ctx: &Ctx<'_>, job: &Job, cfg: &Reviewer) -> Result<(Harness, String), String> {
    let h = match &cfg.harness {
        Some(name) if *name != ctx.harness.name => super::harnesses(&ctx.rt.root)
            .and_then(|all| all.get(name).cloned())
            .map_err(|e| e.to_string())?,
        _ => ctx.harness.clone(),
    };
    let model = cfg.model.clone().unwrap_or_else(|| {
        if h.name == ctx.harness.name {
            job.model.clone()
        } else {
            h.default_model.clone()
        }
    });
    Ok((h, model))
}

/// `jj -R <ws> <args>` from the repository root.
fn jj_ws(root: &Path, ws: &str, args: &[&str]) -> Result<String, String> {
    let mut command = exec::argv(&["jj", "--color", "never", "-R", ws]);
    command.extend(args.iter().map(|a| (*a).to_owned()));
    Runner::new()
        .run(root, &command)
        .map(|o| o.stdout)
        .map_err(|e| e.to_string())
}

/// Run the reviewer on the job's candidate (`commit`, `tree`) for issue
/// `detail`, and write `reviewer.json`. Never fails the job: a problem is a
/// `failed` report, which the rule treats as "no verdict".
pub fn run(
    ctx: &Ctx<'_>,
    job: &Job,
    detail: &issues::api::Detail,
    commit: &str,
    tree: &str,
    cfg: &Reviewer,
) -> Report {
    let report = match harness_for(ctx, job, cfg) {
        Ok((h, model)) => review(ctx, job, detail, commit, tree, &h, &model),
        Err(e) => Report::failed(cfg.harness.as_deref().unwrap_or("-"), "-", e),
    };
    let path = ctx.rt.file(&job.id, FILE);
    if let Ok(bytes) = serde_json::to_vec_pretty(&report) {
        let _ = ledger::files::write_atomic(&path, &bytes);
    }
    report
}

fn review(
    ctx: &Ctx<'_>,
    job: &Job,
    detail: &issues::api::Detail,
    commit: &str,
    tree: &str,
    h: &Harness,
    model: &str,
) -> Report {
    let root = &ctx.rt.root;
    let failed = |m: String| Report::failed(&h.name, model, m);
    let items = checklist(&detail.body);
    let base = job.base.clone().unwrap_or_default();
    let (diff, cut) = match ledger::store::Store::discover_from(root)
        .map_err(|e| e.to_string())
        .and_then(|s| diff_text(&s, &base, tree))
    {
        Ok(d) => d,
        Err(e) => return failed(format!("diff: {e}")),
    };
    let prompt = match render_prompt(
        root,
        &PromptInput {
            short: detail.issue.short(),
            title: &detail.issue.title,
            body: &detail.body,
            checklist: &items,
            diff: &diff,
            diff_truncated: cut,
            job_id: &job.id,
        },
    ) {
        Ok(p) => p,
        Err(e) => return failed(e),
    };
    let prompt_file = ctx.rt.file(&job.id, PROMPT_FILE);
    if let Err(e) = std::fs::write(&prompt_file, prompt) {
        return failed(format!("writing {}: {e}", prompt_file.display()));
    }

    // A scratch change on top of the candidate: whatever the reviewer
    // writes goes there, and is abandoned below.
    let ws = ctx.rt.native(&job.workspace).display().to_string();
    if let Err(e) = jj_ws(
        root,
        &ws,
        &["new", commit, "-m", "atelier reviewer (scratch)"],
    ) {
        return failed(format!("jj new: {e}"));
    }
    let ran = spawn(ctx, job, h, model, &prompt_file);
    let restored = jj_ws(
        root,
        &ws,
        &["log", "--no-graph", "-r", "@", "-T", "commit_id"],
    )
    .and_then(|scratch| {
        jj_ws(root, &ws, &["edit", commit])?;
        jj_ws(root, &ws, &["abandon", scratch.trim()])
    });
    let (output, duration) = match ran {
        Ok(x) => x,
        Err(e) => return failed(e),
    };
    let usage = crate::usage::parse(&h.usage, &output);
    let text = usage.final_message.clone().unwrap_or(output);
    let mut report = match parse_verdicts(&text, &items) {
        Ok(v) => Report {
            v: super::spec::V,
            status: "ok".into(),
            message: None,
            harness: h.name.clone(),
            model: usage.model.clone().unwrap_or_else(|| model.to_owned()),
            items: v,
            cost_usd: None,
            duration_s: None,
        },
        Err(e) => failed(e),
    };
    if let Err(e) = restored {
        report.message = Some(format!(
            "{}restoring the workspace after the reviewer: {e}",
            report.message.map_or_default(|m| format!("{m}; "))
        ));
    }
    report.cost_usd = usage.cost_usd;
    report.duration_s = Some(duration);
    report
}

/// Run the reviewer agent; its output (stdout and stderr) and wall time.
fn spawn(
    ctx: &Ctx<'_>,
    job: &Job,
    h: &Harness,
    model: &str,
    prompt_file: &Path,
) -> Result<(String, f64), String> {
    let host_workspace = ctx.rt.native(&job.workspace).display().to_string();
    let vars = Vars {
        prompt_file: prompt_file.display().to_string(),
        workspace: h
            .worker_workspace(&super::repo_name(&ctx.rt.root), &job.id)
            .unwrap_or_else(|| host_workspace.clone()),
        host_workspace,
        model: model.to_owned(),
        job_id: job.id.clone(),
        // The reviewer reads the workspace like the worker: same denials.
        private_paths: job
            .private_paths
            .iter()
            .map(std::path::PathBuf::from)
            .collect(),
    };
    let inv = h.invocation(&vars)?;
    let log = ctx.rt.file(&job.id, LOG_FILE);
    let start = Instant::now();
    let mut child = exec::spawn_supervised(&Spawn {
        dir: &inv.cwd,
        argv: &inv.argv,
        env: &inv.env,
        env_remove: &inv.env_remove,
        env_keep: &inv.env_keep,
        stdin: inv.stdin.as_deref(),
        stdout: &log,
        stderr: &log,
        tree: Some(&crate::proc::child_name(&job.id)),
    })
    .map_err(|e| format!("could not start `{}`: {e}", inv.argv[0]))?;
    let ended = exec::supervise(
        &mut child,
        Some(start + Duration::from_secs(h.timeout_s)),
        &|| ctx.cancelled(),
        GRACE,
    )
    .map_err(|e| format!("waiting for the reviewer: {e}"))?;
    let duration = start.elapsed().as_secs_f64();
    let output = String::from_utf8_lossy(&std::fs::read(&log).unwrap_or_default()).into_owned();
    match ended {
        Ended::Exited(Some(0)) => Ok((output, duration)),
        Ended::Exited(Some(c)) => Err(format!("the reviewer exited with code {c}")),
        Ended::Exited(None) => Err("the reviewer was killed by a signal".into()),
        Ended::TimedOut => Err(format!("the reviewer timed out after {}s", h.timeout_s)),
        Ended::Cancelled => Err("cancelled".into()),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn items() -> Vec<String> {
        vec![
            "recentre the wheel on click".into(),
            "a test covers it".into(),
            "docs".into(),
        ]
    }

    #[test]
    fn reads_the_last_json_block() {
        let answer = "I looked at the code.\n\n```json\n{\"checklist\": [{\"item\": 1, \"verdict\": \"met\", \"reason\": \"x\"}]}\n```\n\
                      On second thought:\n```json\n{\"checklist\": [\n {\"item\": 1, \"verdict\": \"not met\", \"reason\": \"opens the person page instead\"},\n \
                      {\"item\": \"2\", \"verdict\": \"MET\", \"reason\": \"fan_chart_click test\"},\n {\"item\": 9, \"verdict\": \"met\", \"reason\": \"no such item\"}\n]}\n```\n";
        let v = parse_verdicts(answer, &items()).unwrap();
        assert_eq!(
            v.iter().map(|x| x.verdict.as_str()).collect::<Vec<_>>(),
            ["not-met", "met", "unclear"]
        );
        assert_eq!(v[0].reason, "opens the person page instead");
        assert_eq!(v[0].item, "recentre the wheel on click");
        assert!(v[2].reason.contains("no verdict"), "{v:?}");
    }

    #[test]
    fn a_bare_json_line_works_and_unknown_words_are_unclear() {
        let answer = "done\n{\"checklist\":[{\"item\":1,\"verdict\":\"probably\",\"reason\":\"é\"},{\"item\":2,\"verdict\":\"can't tell\",\"reason\":\"UI only\"}]}\n";
        let v = parse_verdicts(answer, &items()).unwrap();
        assert_eq!(v[0].verdict, "unclear");
        assert!(
            v[0].reason.starts_with("unknown verdict `probably`"),
            "{v:?}"
        );
        assert_eq!(v[1].verdict, "unclear");
        assert!(parse_verdicts("no verdict here", &items()).is_err());
        assert!(parse_verdicts("```json\n{\"other\": 1}\n```", &items()).is_err());
    }

    #[test]
    fn facts_count_the_verdicts() {
        let r = Report {
            v: 1,
            status: "ok".into(),
            message: None,
            harness: "h".into(),
            model: "m".into(),
            items: parse_verdicts(
                "{\"checklist\":[{\"item\":1,\"verdict\":\"met\"},{\"item\":2,\"verdict\":\"not-met\"}]}",
                &items(),
            )
            .unwrap(),
            cost_usd: None,
            duration_s: None,
        };
        assert_eq!(
            r.facts(),
            ReviewerFacts {
                found: true,
                met: 1,
                not_met: 1,
                unclear: 1
            }
        );
        assert!(!Report::failed("h", "m", "x").facts().found);
        let json = serde_json::to_string(&r).unwrap();
        let back: Report = serde_json::from_str(&json).unwrap();
        assert_eq!(back, r);
    }

    #[test]
    fn the_checklist_falls_back_to_the_whole_issue() {
        assert_eq!(checklist("No list here."), [WHOLE_ISSUE]);
        assert_eq!(checklist("- [ ] é\n- [x] b\n"), ["é", "b"]);
    }

    #[test]
    fn the_builtin_prompt_renders() {
        let list = items();
        let out = render_prompt(
            Path::new("/nonexistent"),
            &PromptInput {
                short: "a1b2c3d",
                title: "Fan chart: recentre on click",
                body: "Clicking a person recentres the wheel.",
                checklist: &list,
                diff: "--- app.js (modified)\n+x\n",
                diff_truncated: true,
                job_id: "20261225-120000-abcd",
            },
        )
        .unwrap();
        assert!(out.contains("1. recentre the wheel on click"), "{out}");
        assert!(out.contains("3. docs"), "{out}");
        assert!(out.contains("+x"), "{out}");
        assert!(out.contains("cut"), "{out}");
    }

    proptest! {
        /// Any answer: no panic, and either an error or exactly one
        /// verdict per item, each a known word.
        #[test]
        fn verdicts_are_one_per_item(text in "(\\PC|\n|```json|```|\\{|\\}|\"checklist\"|:|\\[|\\]|\"item\"|1|2|\"met\"|\"verdict\"|,){0,40}") {
            if let Ok(v) = parse_verdicts(&text, &items()) {
                prop_assert_eq!(v.len(), 3);
                for x in v {
                    prop_assert!(["met", "not-met", "unclear"].contains(&x.verdict.as_str()));
                }
            }
        }
    }
}
