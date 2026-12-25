//! `gates check`: everything that can be wrong with a gates file, as a list
//! of problems. The format's own rules come first (parse, types, unknown
//! fields); then the rules between tables; then, optionally, this machine
//! (programs on `PATH`, scripts on disk).

use std::path::Path;

use serde::Serialize;

use crate::format::{self, Builtin, DEFAULT_POLICY, GatesFile, SCRIPT_PREFIX};

/// One thing wrong, and where (`gate.<name>`, `policy.<name>`, `file`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Problem {
    pub at: String,
    pub message: String,
}

fn problem(at: impl Into<String>, message: impl Into<String>) -> Problem {
    Problem {
        at: at.into(),
        message: message.into(),
    }
}

/// Whether `name` is usable as a gate or policy name (and a ledger check
/// name): ASCII letters, digits, `.`, `_`, `-`, starting with a letter or
/// digit.
pub fn valid_name(name: &str) -> bool {
    name.chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

/// Check gates file text. `root` is the directory holding `.atelier/` (for
/// scripts); `machine` also checks programs and scripts on this machine.
/// Returns the parsed file when it parsed, and every problem found.
pub fn text(text: &str, root: &Path, machine: bool) -> (Option<GatesFile>, Vec<Problem>) {
    match format::parse(text) {
        Ok(f) => {
            let mut problems = rules(&f);
            if machine {
                problems.extend(this_machine(&f, root));
            }
            (Some(f), problems)
        }
        Err(e) => (None, vec![problem("file", e)]),
    }
}

/// The rules the types can't express.
pub fn rules(f: &GatesFile) -> Vec<Problem> {
    let mut out = Vec::new();
    if f.v != 1 {
        out.push(problem("v", format!("v = {}: only version 1 exists", f.v)));
    }
    if f.log_max_bytes.is_some_and(|n| n < 1024) {
        out.push(problem("log_max_bytes", "must be at least 1024"));
    }
    for (name, g) in &f.gate {
        let at = format!("gate.{name}");
        if !valid_name(name) {
            out.push(problem(
                &at,
                "a gate name uses letters, digits, `.`, `_`, `-`, starting with a letter or digit",
            ));
        }
        match (&g.argv, g.builtin) {
            (Some(_), Some(_)) => out.push(problem(&at, "set `argv` or `builtin`, not both")),
            (None, None) => out.push(problem(&at, "set `argv` (a command) or `builtin`")),
            (Some(argv), None) => {
                if argv.first().is_none_or(String::is_empty) {
                    out.push(problem(&at, "`argv` needs a program as its first element"));
                }
                for a in argv.iter().filter(|a| a.starts_with(SCRIPT_PREFIX)) {
                    if a.split('/').any(|s| s == ".." || s.is_empty()) || a.contains('\\') {
                        out.push(problem(
                            &at,
                            format!(
                                "script `{a}`: use a plain path inside .atelier/gates/ with `/`"
                            ),
                        ));
                    }
                }
                if !g.params.is_empty() {
                    out.push(problem(&at, "`params` is for built-in gates only"));
                }
            }
            (None, Some(b)) => out.extend(builtin_params(&at, b, g)),
        }
        if g.timeout_s == 0 {
            out.push(problem(&at, "`timeout_s` must be at least 1"));
        }
        for k in g.env.keys() {
            if k.is_empty() || k.contains(['=', '\0']) {
                out.push(problem(&at, format!("env: `{k}` is not a variable name")));
            }
        }
    }
    if !f.policy.contains_key(DEFAULT_POLICY) {
        out.push(problem(
            "policy",
            format!("a policy named `{DEFAULT_POLICY}` must exist"),
        ));
    }
    for (name, p) in &f.policy {
        let at = format!("policy.{name}");
        if !valid_name(name) {
            out.push(problem(
                &at,
                "a policy name uses letters, digits, `.`, `_`, `-`",
            ));
        }
        if p.gates.is_empty() {
            out.push(problem(&at, "lists no gates"));
        }
        for (i, g) in p.gates.iter().enumerate() {
            if !f.gate.contains_key(g) {
                out.push(problem(&at, format!("unknown gate `{g}`")));
            }
            if p.gates[..i].contains(g) {
                out.push(problem(&at, format!("lists `{g}` twice")));
            }
        }
    }
    out
}

fn builtin_params(at: &str, b: Builtin, g: &format::Gate) -> Vec<Problem> {
    let mut out = Vec::new();
    let allowed: &[&str] = match b {
        Builtin::TestsTouched => &["paths", "inline"],
        Builtin::GatesConfig => &[],
    };
    for k in g.params.keys().filter(|k| !allowed.contains(&k.as_str())) {
        out.push(problem(
            at,
            format!("`{}` takes no parameter `{k}`", b.name()),
        ));
    }
    if b == Builtin::TestsTouched {
        let ok = g
            .params
            .get("paths")
            .and_then(|v| v.as_array())
            .is_some_and(|a| {
                !a.is_empty() && a.iter().all(|p| p.as_str().is_some_and(|s| !s.is_empty()))
            });
        if !ok {
            out.push(problem(
                at,
                "`tests-touched` needs `params.paths`, a non-empty list of globs",
            ));
        }
        if let Some(v) = g.params.get("inline")
            && v.as_str() != Some("rust")
        {
            out.push(problem(
                at,
                "`tests-touched`'s `params.inline` can only be \"rust\"",
            ));
        }
    }
    if !g.env.is_empty() {
        out.push(problem(at, "`env` is for command gates only"));
    }
    out
}

/// Programs and scripts on this machine.
pub fn this_machine(f: &GatesFile, root: &Path) -> Vec<Problem> {
    let mut out = Vec::new();
    for (name, g) in &f.gate {
        let Some(argv) = &g.argv else { continue };
        let at = format!("gate.{name}");
        for a in argv.iter().filter(|a| a.starts_with(SCRIPT_PREFIX)) {
            if !root.join(a).is_file() {
                out.push(problem(&at, format!("script `{a}` does not exist")));
            }
        }
        if let Some(program) = argv
            .first()
            .filter(|p| !p.is_empty() && !p.starts_with(SCRIPT_PREFIX))
            && let Err(e) = which::which(program)
        {
            out.push(problem(
                &at,
                format!("program `{program}` is not on PATH ({e})"),
            ));
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn problems(toml: &str) -> Vec<String> {
        let (_, p) = text(toml, Path::new("."), false);
        p.into_iter()
            .map(|p| format!("{}: {}", p.at, p.message))
            .collect()
    }

    const OK: &str =
        "v = 1\n[gate.t]\nargv = [\"cargo\", \"test\"]\n[policy.default]\ngates = [\"t\"]\n";

    #[test]
    fn a_valid_file_has_no_problems() {
        assert_eq!(problems(OK), Vec::<String>::new());
    }

    #[test]
    fn rules_between_tables() {
        let cases = [
            (
                "v = 2\n[gate.t]\nargv = [\"x\"]\n[policy.default]\ngates = [\"t\"]\n",
                "only version 1",
            ),
            (
                "v = 1\n[gate.t]\nargv = [\"x\"]\n[policy.ci]\ngates = [\"t\"]\n",
                "`default` must exist",
            ),
            (
                "v = 1\n[gate.t]\nargv = [\"x\"]\n[policy.default]\ngates = [\"t\", \"u\"]\n",
                "unknown gate `u`",
            ),
            (
                "v = 1\n[gate.t]\nargv = [\"x\"]\n[policy.default]\ngates = [\"t\", \"t\"]\n",
                "twice",
            ),
            (
                "v = 1\n[gate.t]\nargv = [\"x\"]\nbuiltin = \"gates-config\"\n[policy.default]\ngates = [\"t\"]\n",
                "not both",
            ),
            (
                "v = 1\n[gate.t]\ntimeout_s = 3\n[policy.default]\ngates = [\"t\"]\n",
                "set `argv`",
            ),
            (
                "v = 1\n[gate.t]\nargv = []\n[policy.default]\ngates = [\"t\"]\n",
                "needs a program",
            ),
            (
                "v = 1\n[gate.t]\nargv = [\"x\"]\ntimeout_s = 0\n[policy.default]\ngates = [\"t\"]\n",
                "at least 1",
            ),
            (
                "v = 1\n[gate.t]\nargv = [\"x\"]\nparams = { a = 1 }\n[policy.default]\ngates = [\"t\"]\n",
                "built-in gates only",
            ),
            (
                "v = 1\n[gate.t]\nbuiltin = \"tests-touched\"\n[policy.default]\ngates = [\"t\"]\n",
                "params.paths",
            ),
            (
                "v = 1\n[gate.t]\nbuiltin = \"tests-touched\"\nparams = { paths = [\"t/**\"], inline = \"go\" }\n[policy.default]\ngates = [\"t\"]\n",
                "can only be \"rust\"",
            ),
            (
                "v = 1\n[gate.t]\nbuiltin = \"gates-config\"\nparams = { paths = [\"x\"] }\n[policy.default]\ngates = [\"t\"]\n",
                "no parameter `paths`",
            ),
            (
                "v = 1\n[gate.\"a b\"]\nargv = [\"x\"]\n[policy.default]\ngates = [\"a b\"]\n",
                "gate name",
            ),
            (
                "v = 1\n[gate.t]\nargv = [\"sh\", \".atelier/gates/../x\"]\n[policy.default]\ngates = [\"t\"]\n",
                "plain path",
            ),
            (
                "v = 1\n[gate.t]\nargv = [\"x\"]\n[policy.default]\ngates = []\n",
                "lists no gates",
            ),
            (
                "v = 1\nlog_max_bytes = 10\n[gate.t]\nargv = [\"x\"]\n[policy.default]\ngates = [\"t\"]\n",
                "at least 1024",
            ),
            (
                "v = 1\n[gate.t]\nargv = [\"x\"]\n[gate.t]\nargv = [\"y\"]\n",
                "duplicate",
            ),
        ];
        for (toml, says) in cases {
            let p = problems(toml);
            assert!(
                p.iter().any(|m| m.contains(says)),
                "{toml:?} → {p:?}, wanted {says:?}"
            );
        }
    }

    #[test]
    fn this_machine_needs_the_programs_and_scripts() {
        let toml = "v = 1\n\
            [gate.a]\nargv = [\"gates-no-such-program-xyz\"]\n\
            [gate.b]\nargv = [\"cargo\", \".atelier/gates/missing.py\"]\n\
            [gate.c]\nargv = [\"cargo\", \"--version\"]\n\
            [policy.default]\ngates = [\"a\", \"b\", \"c\"]\n";
        let (_, p) = text(toml, Path::new("."), true);
        let msgs: Vec<String> = p
            .iter()
            .map(|p| format!("{}: {}", p.at, p.message))
            .collect();
        assert_eq!(msgs.len(), 2, "{msgs:?}");
        assert!(msgs[0].starts_with("gate.a: program `gates-no-such-program-xyz`"));
        assert!(msgs[1].starts_with("gate.b: script `.atelier/gates/missing.py` does not exist"));
    }
}
