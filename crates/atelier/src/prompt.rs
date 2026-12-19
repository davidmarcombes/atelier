//! The worker's prompt: `.atelier/prompts/issue.md` if the project has one,
//! else the built-in `templates/prompts/issue.md`, rendered with minijinja
//! from the issue (docs/atelier-spec.md, "run").

use std::path::Path;

use issues::api::Detail;
use issues::graph::IssueRef;
use serde::Serialize;

use crate::templates::BUILTIN;
use crate::{Error, IoContext, Result};

/// The project's template, relative to the repository root.
pub const PROJECT_TEMPLATE: &str = ".atelier/prompts/issue.md";

#[derive(Debug, Serialize)]
struct Ctx<'a> {
    issue: IssueCtx<'a>,
    body: &'a str,
    comments: Vec<CommentCtx<'a>>,
    /// One section per relation kind, in a fixed order.
    relations: Vec<Section<'a>>,
    job: JobCtx<'a>,
}

#[derive(Debug, Serialize)]
struct IssueCtx<'a> {
    id: &'a str,
    short: &'a str,
    title: &'a str,
    status: &'a str,
    #[serde(rename = "type")]
    kind: Option<&'static str>,
    prio: Option<u8>,
    labels: &'a [String],
}

#[derive(Debug, Serialize)]
struct CommentCtx<'a> {
    author: &'a str,
    message: &'a str,
}

#[derive(Debug, Serialize)]
struct Section<'a> {
    name: &'static str,
    refs: Vec<RefCtx<'a>>,
}

#[derive(Debug, Serialize)]
struct RefCtx<'a> {
    short: &'a str,
    title: Option<&'a str>,
    status: &'static str,
}

#[derive(Debug, Serialize)]
struct JobCtx<'a> {
    id: &'a str,
    base: &'a str,
    workspace: &'a str,
}

/// What the template is rendered for.
pub struct Input<'a> {
    pub detail: &'a Detail,
    pub job_id: &'a str,
    pub base: &'a str,
    pub workspace: &'a str,
    /// `--prompt-file` content, appended after the rendered template.
    pub extra: Option<&'a str>,
}

fn section<'a>(name: &'static str, list: &'a [IssueRef]) -> Section<'a> {
    Section {
        name,
        refs: list
            .iter()
            .map(|r| RefCtx {
                short: &r.short,
                title: r.title.as_deref(),
                status: r.status.as_str(),
            })
            .collect(),
    }
}

/// The template's source: the project's, else the built-in one.
pub fn template(root: &Path) -> Result<(String, String)> {
    let path = root.join(PROJECT_TEMPLATE);
    if path.is_file() {
        let text = std::fs::read_to_string(&path).ctx(|| format!("reading {}", path.display()))?;
        return Ok((PROJECT_TEMPLATE.to_owned(), text));
    }
    let text = BUILTIN
        .get_file("prompts/issue.md")
        .and_then(|f| f.contents_utf8())
        .ok_or_else(|| {
            Error::Environment("templates/prompts/issue.md is missing from the binary".into())
        })?;
    Ok(("templates/prompts/issue.md".to_owned(), text.to_owned()))
}

/// Render `source` (named `name` in errors) for `input`.
pub fn render(name: &str, source: &str, input: &Input<'_>) -> Result<String> {
    let d = input.detail;
    let r = &d.relations;
    let ctx = Ctx {
        issue: IssueCtx {
            id: &d.issue.id,
            short: d.issue.short(),
            title: &d.issue.title,
            status: if d.issue.is_open() { "open" } else { "closed" },
            kind: d.issue.kind().map(issues::model::Kind::as_str),
            prio: d.issue.prio().map(issues::model::Prio::get),
            labels: &d.issue.labels,
        },
        body: d.body.trim(),
        comments: d
            .comments
            .iter()
            .map(|c| CommentCtx {
                author: &c.author,
                message: c.message.trim(),
            })
            .collect(),
        relations: vec![
            section("Blocked by", &r.blocked_by),
            section("Blocks", &r.blocks),
            section("Parent", &r.parent),
            section("Children", &r.children),
            section("Found in", &r.found_in),
            section("Discoveries", &r.discoveries),
        ],
        job: JobCtx {
            id: input.job_id,
            base: input.base,
            workspace: input.workspace,
        },
    };
    let bad = |e: minijinja::Error| Error::Environment(format!("prompt template {name}: {e}"));
    let mut env = minijinja::Environment::new();
    env.set_undefined_behavior(minijinja::UndefinedBehavior::Strict);
    env.set_syntax(
        minijinja::syntax::SyntaxConfig::builder()
            .keep_trailing_newline(true)
            .build()
            .map_err(bad)?,
    );
    let mut out = env
        .render_str(source, minijinja::value::Serde(&ctx))
        .map_err(bad)?;
    if let Some(extra) = input.extra {
        if !out.ends_with('\n') {
            out.push('\n');
        }
        out.push('\n');
        out.push_str(extra);
        if !out.ends_with('\n') {
            out.push('\n');
        }
    }
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use issues::api::Comment;
    use issues::gitbug::Status;
    use issues::graph::{RefStatus, Relations};
    use issues::model::{Issue, Kind};

    fn detail() -> Detail {
        let issue = Issue {
            id: "a1b2c3d4e5".repeat(4),
            human_id: "a1b2c3d".into(),
            title: "Parser drops the last line".into(),
            status: Status::Open,
            created: 0,
            created_time: String::new(),
            created_lamport: 0,
            author: "Test".into(),
            labels: vec!["type:bug".into()],
            kinds: vec![Kind::Bug],
            prios: vec![],
            doing: false,
            review: false,
            blocked_by: vec![],
            parents: vec![],
            found_in: vec![],
            invalid: vec![],
            other: vec![],
        };
        let target = IssueRef {
            id: "f".repeat(40),
            short: "fffffff".into(),
            title: Some("Tokenizer rewrite".into()),
            status: RefStatus::Closed,
        };
        Detail {
            issue,
            body: "Input `a\\nb` gives only `a`.\n".into(),
            comments: vec![Comment {
                author: "Ann".into(),
                message: "Seen on Windows too.".into(),
            }],
            relations: Relations {
                blocked_by: vec![target],
                blocks: vec![],
                parent: vec![],
                children: vec![],
                found_in: vec![],
                discoveries: vec![],
            },
        }
    }

    #[test]
    fn builtin_template_renders_the_issue() {
        let (name, source) = template(Path::new("/nonexistent")).unwrap();
        let d = detail();
        let input = Input {
            detail: &d,
            job_id: "20261218-093002-k3f9",
            base: "0123456789abcdef0123",
            workspace: "/w/ws",
            extra: Some("Also update the changelog."),
        };
        let out = render(&name, &source, &input).unwrap();
        assert!(
            out.starts_with("You are working on issue a1b2c3d (bug): Parser drops the last line\n"),
            "{out}"
        );
        assert!(out.contains("Input `a\\nb` gives only `a`."));
        assert!(out.contains("- Ann: Seen on Windows too."));
        assert!(
            out.contains("## Blocked by\n\n- fffffff (closed): Tokenizer rewrite"),
            "{out}"
        );
        assert!(!out.contains("## Blocks\n"));
        assert!(out.contains("at commit 0123456789ab."));
        assert!(out.ends_with("\nAlso update the changelog.\n"));
        assert!(
            render("t", "{{ nope }}", &input).is_err(),
            "undefined variables are errors"
        );
    }
}
