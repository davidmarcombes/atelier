//! Output conventions shared by `ledger`, `issues` and `atelier`
//! (docs/cli-conventions.md): the `--format` flag and its default, and the
//! compact line format.
//!
//! Compact output is one line per item, fields separated by a tab. Inside a
//! field, tab, newline, carriage return and backslash are escaped as `\t`,
//! `\n`, `\r` and `\\`. An absent value is `-`, a boolean is `0`/`1`, a list
//! is comma-separated.

use std::borrow::Cow;
use std::io::IsTerminal;

/// Output format: `human` (readable text), `json` (one JSON document on
/// stdout), `compact` (one tab-separated line per item, for scripts and
/// agents). No per-variant docs: they would switch clap to its long help.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Format {
    Human,
    Json,
    Compact,
}

/// The global `--format` / `--json` flags; flatten into a clap `Parser`.
#[derive(Debug, Clone, Default, clap::Args)]
pub struct FormatArgs {
    /// Output format [default: human on a terminal, else compact]
    #[arg(long, global = true, value_enum, value_name = "FORMAT")]
    pub format: Option<Format>,
    /// Same as `--format json`.
    #[arg(long, global = true, conflicts_with = "format")]
    pub json: bool,
}

impl FormatArgs {
    /// The format to use: `--json`, else `--format`, else `human` when stdout
    /// is a terminal and `compact` when it isn't.
    pub fn resolve(&self) -> Format {
        self.resolve_with(std::io::stdout().is_terminal())
    }

    /// [`FormatArgs::resolve`] with the terminal check given.
    pub fn resolve_with(&self, terminal: bool) -> Format {
        match (self.json, self.format) {
            (true, _) => Format::Json,
            (false, Some(f)) => f,
            (false, None) if terminal => Format::Human,
            (false, None) => Format::Compact,
        }
    }
}

/// Escape one compact field.
pub fn field(s: &str) -> Cow<'_, str> {
    if !s.contains(['\t', '\n', '\r', '\\']) {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len() + 4);
    for c in s.chars() {
        match c {
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\\' => out.push_str("\\\\"),
            c => out.push(c),
        }
    }
    Cow::Owned(out)
}

/// One compact line (no trailing newline): the fields, escaped, tab-separated.
pub fn line<S: AsRef<str>>(fields: &[S]) -> String {
    let parts: Vec<Cow<'_, str>> = fields.iter().map(|f| field(f.as_ref())).collect();
    parts.join("\t")
}

/// Append one compact line, with its newline, to `out`.
pub fn push<S: AsRef<str>>(out: &mut String, fields: &[S]) {
    out.push_str(&line(fields));
    out.push('\n');
}

/// Length of a short tree or commit id.
pub const SHORT_ID: usize = 8;

/// The first [`SHORT_ID`] characters of a hex id.
pub fn short(id: &str) -> &str {
    id.get(..SHORT_ID).unwrap_or(id)
}

/// `-` for an absent value.
pub fn opt(v: Option<&str>) -> &str {
    v.unwrap_or("-")
}

/// `-` for an empty value.
pub fn nonempty(v: &str) -> &str {
    if v.is_empty() { "-" } else { v }
}

/// `1` or `0`.
pub fn flag(b: bool) -> &'static str {
    if b { "1" } else { "0" }
}

/// A list as one field: comma-separated, `-` when empty.
pub fn list<S: AsRef<str>>(items: &[S]) -> String {
    if items.is_empty() {
        "-".to_owned()
    } else {
        items
            .iter()
            .map(AsRef::as_ref)
            .collect::<Vec<_>>()
            .join(",")
    }
}

/// The compact error line for stderr: `error<TAB><class><TAB><message>`.
pub fn error_line(class: &str, message: &str) -> String {
    line(&["error", class, message])
}

/// The compact warning line for stderr: `warning<TAB><class><TAB><message>`.
pub fn warning_line(class: &str, message: &str) -> String {
    line(&["warning", class, message])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_fields() {
        assert_eq!(field("plain"), "plain");
        assert_eq!(field("a\tb\nc\\d\re"), "a\\tb\\nc\\\\d\\re");
        assert_eq!(line(&["x", "y z", "1\t2"]), "x\ty z\t1\\t2");
    }

    #[test]
    fn small_helpers() {
        assert_eq!(short("4b825dc642cb6eb9"), "4b825dc6");
        assert_eq!(short("abc"), "abc");
        assert_eq!(opt(None), "-");
        assert_eq!(nonempty(""), "-");
        assert_eq!(nonempty("x"), "x");
        assert_eq!(flag(true), "1");
        assert_eq!(list::<&str>(&[]), "-");
        assert_eq!(list(&["a", "b"]), "a,b");
        assert_eq!(
            error_line("not-found", "no\tsuch"),
            "error\tnot-found\tno\\tsuch"
        );
    }

    #[test]
    fn default_format_follows_the_terminal() {
        let none = FormatArgs::default();
        assert_eq!(none.resolve_with(true), Format::Human);
        assert_eq!(none.resolve_with(false), Format::Compact);
        let json = FormatArgs {
            json: true,
            format: None,
        };
        assert_eq!(json.resolve_with(true), Format::Json);
        let human = FormatArgs {
            json: false,
            format: Some(Format::Human),
        };
        assert_eq!(human.resolve_with(false), Format::Human);
    }
}
