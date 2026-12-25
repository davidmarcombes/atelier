//! Where a Rust source file keeps its tests: `#[cfg(test)]` items (usually
//! `mod tests { … }`) and `#[test]` functions (also `#[tokio::test]` and
//! other `…::test` attributes). Used by `tests-touched` with
//! `inline = "rust"` (docs/gates-spec.md, "Built-in gates"). Pure.
//!
//! A small lexer, not a parser: it skips comments, strings (raw ones too)
//! and character literals, so braces inside them don't count, and follows
//! brace depth to find where an item that carries a test attribute ends.
//! An item without a body (`#[cfg(test)] use x;`, `mod tests;`) has no
//! region.

/// A test region: lines `start..=end`, 1-based, from the attribute to the
/// item's closing brace.
pub type Region = (usize, usize);

/// Is the attribute's text (between `#[` and `]`, spaces removed) a test
/// marker?
fn is_test_attr(attr: &str) -> bool {
    if attr == "test" || attr.ends_with("::test") {
        return true;
    }
    // `cfg(test)`, `cfg(all(test, feature = "x"))`; not `cfg(not(test))`.
    let Some(inner) = attr.strip_prefix("cfg(") else {
        return false;
    };
    if inner.contains("not(") {
        return false;
    }
    inner
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .any(|w| w == "test")
}

/// The test regions of `text`, in order, not overlapping.
#[allow(clippy::too_many_lines)] // one lexer loop, clearer in one piece
pub fn regions(text: &str) -> Vec<Region> {
    let c: Vec<char> = text.chars().collect();
    let n = c.len();
    let mut out = Vec::new();
    let mut line = 1usize;
    let mut i = 0usize;
    let mut depth = 0usize;
    // A test attribute waiting for its item: (line, depth).
    let mut pending: Option<(usize, usize)> = None;
    // The region being read: (start line, depth outside it).
    let mut open: Option<(usize, usize)> = None;
    let ident = |ch: char| ch.is_alphanumeric() || ch == '_';
    while i < n {
        let ch = c[i];
        match ch {
            '\n' => {
                line += 1;
                i += 1;
            }
            '/' if c.get(i + 1) == Some(&'/') => {
                while i < n && c[i] != '\n' {
                    i += 1;
                }
            }
            '/' if c.get(i + 1) == Some(&'*') => {
                let mut nest = 0usize;
                while i < n {
                    if c[i] == '/' && c.get(i + 1) == Some(&'*') {
                        nest += 1;
                        i += 2;
                    } else if c[i] == '*' && c.get(i + 1) == Some(&'/') {
                        nest -= 1;
                        i += 2;
                        if nest == 0 {
                            break;
                        }
                    } else {
                        if c[i] == '\n' {
                            line += 1;
                        }
                        i += 1;
                    }
                }
            }
            'r' if (i == 0
                || !ident(c[i - 1])
                || (matches!(c[i - 1], 'b' | 'c') && (i < 2 || !ident(c[i - 2]))))
                && matches!(c.get(i + 1), Some('"' | '#')) =>
            {
                // Raw string r"…", r#"…"#, also after `b`/`c` (br, cr).
                let mut j = i + 1;
                let mut hashes = 0usize;
                while c.get(j) == Some(&'#') {
                    hashes += 1;
                    j += 1;
                }
                if c.get(j) != Some(&'"') {
                    i += 1; // `r#ident` (a raw identifier) or just `r`
                    continue;
                }
                j += 1;
                loop {
                    match c.get(j) {
                        None => break,
                        Some('"') if (1..=hashes).all(|k| c.get(j + k) == Some(&'#')) => {
                            j += 1 + hashes;
                            break;
                        }
                        Some('\n') => {
                            line += 1;
                            j += 1;
                        }
                        Some(_) => j += 1,
                    }
                }
                i = j;
            }
            '"' => {
                i += 1;
                while i < n && c[i] != '"' {
                    if c[i] == '\\' {
                        i += 1;
                    }
                    if i < n && c[i] == '\n' {
                        line += 1;
                    }
                    i += 1;
                }
                i += 1;
            }
            '\'' => {
                // A char literal ('a', '\n', '\u{e9}') or a lifetime ('a).
                if c.get(i + 1) == Some(&'\\') {
                    i += 2;
                    while i < n && c[i] != '\'' && c[i] != '\n' {
                        i += 1;
                    }
                    i += 1;
                } else if c.get(i + 2) == Some(&'\'') {
                    i += 3;
                } else {
                    i += 1;
                }
            }
            '#' if c.get(i + 1) == Some(&'[') || (c.get(i + 1) == Some(&'!')) => {
                // An attribute: read it up to its matching `]`.
                let start_line = line;
                let mut j = i + 1;
                if c.get(j) == Some(&'!') {
                    j += 1;
                }
                if c.get(j) != Some(&'[') {
                    i += 1;
                    continue;
                }
                let inner_attr = c[i + 1] == '!';
                j += 1;
                let mut brackets = 1usize;
                let mut attr = String::new();
                while j < n && brackets > 0 {
                    match c[j] {
                        '[' => brackets += 1,
                        ']' => brackets -= 1,
                        '\n' => line += 1,
                        _ => {}
                    }
                    if brackets > 0 && !c[j].is_whitespace() {
                        attr.push(c[j]);
                    }
                    j += 1;
                }
                i = j;
                if !inner_attr && open.is_none() && pending.is_none() && is_test_attr(&attr) {
                    pending = Some((start_line, depth));
                }
            }
            '{' => {
                if open.is_none()
                    && let Some((start, d)) = pending.take()
                    && d == depth
                {
                    open = Some((start, depth));
                }
                depth += 1;
                i += 1;
            }
            '}' => {
                depth = depth.saturating_sub(1);
                if let Some((start, d)) = open
                    && d == depth
                {
                    out.push((start, line));
                    open = None;
                }
                i += 1;
            }
            ';' => {
                if pending.is_some_and(|(_, d)| d == depth) {
                    pending = None;
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    if let Some((start, _)) = open {
        // Unbalanced braces: the region runs to the end.
        out.push((start, line));
    }
    out
}

/// Whether 1-based `line` is in one of `regions`.
pub fn contains(regions: &[Region], line: usize) -> bool {
    regions.iter().any(|(s, e)| (*s..=*e).contains(&line))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    const SRC: &str = r#"//! A module.
pub fn add(a: u8, b: u8) -> u8 { a + b }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds() {
        let s = "}"; // a brace in a string
        let c = '}';
        assert_eq!(add(1, 2), 3);
    }
}

#[test]
fn outside() { assert!(true) }

#[cfg(test)]
use std::fmt;

#[cfg(not(test))]
fn real() {}
"#;

    #[test]
    fn finds_test_modules_and_functions() {
        assert_eq!(regions(SRC), [(4, 14), (16, 17)]);
        assert!(contains(&regions(SRC), 12));
        assert!(!contains(&regions(SRC), 2));
    }

    #[test]
    fn braces_in_comments_strings_and_chars_dont_count() {
        let src = "#[cfg(test)]\nmod t {\n  /* { nested /* } */ { */\n  const R: &str = r#\"}\"#;\n  fn f<'a>(x: &'a str) -> char { '{' }\n  // }\n}\nfn after() {}\n";
        assert_eq!(regions(src), [(1, 7)]);
    }

    #[test]
    fn other_test_attributes() {
        let src = "#[tokio::test]\nasync fn a() {\n}\n#[cfg(all(test, feature = \"x\"))]\nmod m {\n}\n#[cfg_attr(test, derive(Debug))]\nstruct S {}\n";
        assert_eq!(regions(src), [(1, 3), (4, 6)]);
    }

    #[test]
    fn non_ascii_source() {
        // Multi-byte characters before, inside and after the region, and
        // in char literals: lines still count right and nothing panics.
        let src = "/// Hélène’s tree\nfn née() -> char { 'é' }\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn é() { assert_eq!(super::née(), 'é'); let _ = \"日本語 }\"; }\n}\nfn après() {}\n";
        assert_eq!(regions(src), [(3, 7)]);
    }

    #[test]
    fn unbalanced_input_runs_to_the_end() {
        assert_eq!(regions("#[test]\nfn f() {\n  {"), [(1, 3)]);
        assert!(regions("").is_empty());
        assert!(regions("#[test").is_empty());
    }

    proptest! {
        /// Any input: no panic; regions are ordered, disjoint, and within
        /// the file's lines.
        #[test]
        fn regions_are_well_formed(src in "(\\PC|\n|#\\[test\\]|#\\[cfg\\(test\\)\\]|\\{|\\}|'|\"|/|\\*|r#|;){0,60}") {
            let lines = src.matches('\n').count() + 1;
            let rs = regions(&src);
            let mut last = 0;
            for (s, e) in rs {
                prop_assert!(s >= 1 && s <= e && e <= lines, "{s}..{e} of {lines}");
                prop_assert!(s >= last);
                last = e;
            }
        }
    }
}
