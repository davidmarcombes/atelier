//! Typed operations for programs that use `issues` as a library (the CLI and
//! `atelier-view`). Every write validates exactly like the CLI does.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::gitbug::GitBug;
use crate::graph::{Graph, Relations};
use crate::model::{self, Issue, Kind, Prio, Relation, State};
use crate::{Error, Result};

/// The current git-bug identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub id: String,
    pub short: String,
    pub name: String,
}

/// What [`Issues::check`] found when everything is in place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckReport {
    pub program: String,
    pub version: String,
    pub identity: Identity,
}

/// A request to create an issue. Relation targets are ids or unique prefixes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewIssue {
    pub title: String,
    pub body: String,
    pub kind: Kind,
    pub prio: Prio,
    pub blocked_by: Vec<String>,
    pub parent: Option<String>,
    pub found_in: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comment {
    pub author: String,
    pub message: String,
}

/// One issue with its text and relations.
#[derive(Debug, Clone)]
pub struct Detail {
    pub issue: Issue,
    pub body: String,
    /// Comments after the body, oldest first.
    pub comments: Vec<Comment>,
    pub relations: Relations,
}

/// The issues of one repository.
#[derive(Debug, Clone)]
pub struct Issues {
    gb: GitBug,
}

impl Issues {
    /// Issues of the repository containing `dir`. Runs nothing yet.
    pub fn open(dir: &Path) -> Issues {
        Issues {
            gb: GitBug::new(dir),
        }
    }

    /// Issues driven by an existing git-bug handle.
    pub fn from_git_bug(gb: GitBug) -> Issues {
        Issues { gb }
    }

    pub fn git_bug(&self) -> &GitBug {
        &self.gb
    }

    /// Is everything in place? git-bug runs, its version is tested, the
    /// repository is usable, and an identity is set. The error says how to fix
    /// what is missing (`init`'s logic).
    pub fn check(&self) -> Result<CheckReport> {
        let version = self.gb.version()?;
        GitBug::check_version(&version)?;
        let identities = self.gb.identities()?;
        let Some(current) = self.gb.current_identity()? else {
            let mut hint = String::from(
                ".\nCreate one:\n  git bug user new --non-interactive -n \"Your Name\" -e \"you@example.com\"",
            );
            if !identities.is_empty() {
                hint.push_str("\nor adopt an existing one:");
                for ident in &identities {
                    let _ = write!(
                        hint,
                        "\n  git bug user adopt {}   # {}",
                        ident.id, ident.name
                    );
                }
            }
            return Err(Error::NoIdentity { hint });
        };
        let ident = identities.iter().find(|i| i.id == current);
        Ok(CheckReport {
            program: self.gb.program(),
            version,
            identity: Identity {
                short: ident
                    .map_or_else(|| model::short(&current).to_owned(), |i| i.human_id.clone()),
                name: ident.map_or_default(|i| i.name.clone()),
                id: current,
            },
        })
    }

    /// Every issue, open and closed.
    pub fn load(&self) -> Result<Graph> {
        Ok(Graph::new(
            self.gb.list()?.iter().map(Issue::from_raw).collect(),
        ))
    }

    /// Validate `new` completely, then create the issue and add its labels.
    /// Returns the created issue with its labels.
    pub fn create(&self, new: &NewIssue) -> Result<Issue> {
        model::validate_title(&new.title)?;
        let before = self.load()?;

        let mut labels = vec![model::kind_label(new.kind), model::prio_label(new.prio)];
        let mut targets: Vec<(Relation, &str)> = new
            .blocked_by
            .iter()
            .map(|t| (Relation::BlockedBy, t.as_str()))
            .collect();
        targets.extend(new.parent.iter().map(|t| (Relation::Parent, t.as_str())));
        targets.extend(new.found_in.iter().map(|t| (Relation::FoundIn, t.as_str())));
        for (rel, query) in targets {
            let target = before.resolve(query)?;
            labels.push(model::relation_label(rel, &target.id));
        }
        labels.sort();
        labels.dedup();

        let human_id = self.gb.create(&new.title, &new.body)?;
        // `bug new` prints only the human id; find the full id by diffing listings.
        let after = self.load()?;
        let created: Vec<&Issue> = after
            .issues()
            .iter()
            .filter(|i| i.human_id == human_id && before.get(&i.id).is_none())
            .collect();
        let [issue] = created.as_slice() else {
            return Err(Error::BadOutput {
                what: "bug new".to_owned(),
                detail: format!("cannot find the issue `{human_id}` just created"),
            });
        };
        self.gb
            .add_labels(&issue.id, &labels)
            .map_err(|source| Error::LabelsAfterCreate {
                short: human_id.clone(),
                source: Box::new(source),
            })?;
        Ok(issue.relabel(labels))
    }

    /// `issues start` (`doing`) / `issues stop`: [`Issues::set_state`] with
    /// `state:doing` or no state.
    pub fn set_doing(&self, graph: &Graph, query: &str, doing: bool) -> Result<(Issue, bool)> {
        self.set_state(graph, query, doing.then_some(State::Doing))
    }

    /// Put the issue `query` resolves to in `graph` in state `want` (`None`:
    /// no state), removing the other state label. Returns the issue as it is
    /// now and whether anything changed. Idempotent. A state on a closed
    /// issue is [`Error::Invalid`], and so is `doing` on an issue waiting for
    /// review: a human decides first (ADR 0040).
    pub fn set_state(
        &self,
        graph: &Graph,
        query: &str,
        want: Option<State>,
    ) -> Result<(Issue, bool)> {
        let issue = graph.resolve(query)?;
        if want.is_some() && !issue.is_open() {
            return Err(Error::Invalid(format!("{} is closed", issue.short())));
        }
        if want == Some(State::Doing) && issue.review {
            return Err(Error::Invalid(format!(
                "{} is waiting for review: land, reject or revise its candidate first",
                issue.short()
            )));
        }
        let has = |s: State| issue.has_label(s.label());
        let add: Vec<String> = want
            .filter(|s| !has(*s))
            .map(|s| s.label().to_owned())
            .into_iter()
            .collect();
        let remove: Vec<String> = [State::Doing, State::Review]
            .into_iter()
            .filter(|s| Some(*s) != want && has(*s))
            .map(|s| s.label().to_owned())
            .collect();
        if add.is_empty() && remove.is_empty() {
            return Ok((issue.clone(), false));
        }
        let changed = self
            .gb
            .add_labels(&issue.id, &add)
            .and_then(|()| self.gb.remove_labels(&issue.id, &remove));
        let updated = issue.with_changes(&add, &remove);
        match changed {
            Ok(()) => Ok((updated, true)),
            // Another process got there first (two jobs on one issue): git-bug
            // refuses a label change that changes nothing. Fine if the labels
            // are now as wanted.
            Err(e) => {
                let now = self.gb.show(&issue.id)?;
                let labels = now.issue.labels();
                let on = |s: State| labels.iter().any(|l| l == s.label());
                if [State::Doing, State::Review]
                    .into_iter()
                    .all(|s| on(s) == (Some(s) == want))
                {
                    Ok((updated, false))
                } else {
                    Err(e)
                }
            }
        }
    }

    /// Add a comment to the issue `query` resolves to in `graph`.
    pub fn comment(&self, graph: &Graph, query: &str, message: &str) -> Result<()> {
        let issue = graph.resolve(query)?;
        self.gb.comment(&issue.id, message)
    }

    /// `issues close`: comment `reason` (if any), remove the `state:` labels,
    /// close. Returns the issue as it is now and whether anything changed;
    /// closing a closed issue changes nothing.
    pub fn close(&self, graph: &Graph, query: &str, reason: Option<&str>) -> Result<(Issue, bool)> {
        let issue = graph.resolve(query)?;
        if !issue.is_open() {
            return Ok((issue.clone(), false));
        }
        if let Some(reason) = reason {
            self.gb.comment(&issue.id, reason)?;
        }
        let remove: Vec<String> = issue
            .states()
            .into_iter()
            .map(|s| s.label().to_owned())
            .collect();
        self.gb.remove_labels(&issue.id, &remove)?;
        self.gb
            .set_status(&issue.id, crate::gitbug::Status::Closed)?;
        let mut updated = issue.with_changes(&[], &remove);
        updated.status = crate::gitbug::Status::Closed;
        Ok((updated, true))
    }

    /// Body, comments and relations of the issue `query` resolves to in `graph`.
    pub fn detail(&self, graph: &Graph, query: &str) -> Result<Detail> {
        let issue = graph.resolve(query)?;
        let shown = self.gb.show(&issue.id)?;
        let mut comments = shown.comments.into_iter().map(|c| Comment {
            author: c.author.name,
            message: c.message,
        });
        let body = comments.next().map_or_default(|c| c.message);
        Ok(Detail {
            relations: graph.relations(issue),
            issue: issue.clone(),
            body,
            comments: comments.collect(),
        })
    }

    /// Paths whose changes mean the issues may have changed: git-bug's refs
    /// and `packed-refs`. Some may not exist yet. Not git-bug's cache
    /// directory (`git-bug/`): git-bug writes it on every read, so a viewer
    /// that reloads on change would reload forever.
    pub fn watch_paths(&self) -> Result<Vec<PathBuf>> {
        let common = self.gb.git_common_dir()?;
        Ok(vec![
            common.join("refs").join("bugs"),
            common.join("refs").join("identities"),
            common.join("packed-refs"),
        ])
    }
}
