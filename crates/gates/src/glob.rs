//! Path globs for built-in gate parameters, on repo-relative paths with `/`.
//!
//! - `*` matches any characters within one path segment;
//! - `?` matches one character other than `/`;
//! - `**` as a whole segment matches zero or more segments;
//! - everything else matches itself (case-sensitive, on every OS).
//!
//! A pattern without `/` matches the file name in any directory
//! (`*_test.go` is `**/*_test.go`), as in `.gitignore`.

/// Whether `path` (repo-relative, `/`-separated) matches `pattern`.
pub fn matches(pattern: &str, path: &str) -> bool {
    let pattern = if pattern.contains('/') {
        pattern.trim_start_matches('/').to_owned()
    } else {
        format!("**/{pattern}")
    };
    let pat: Vec<&str> = pattern.split('/').collect();
    let segs: Vec<&str> = path.split('/').collect();
    segments(&pat, &segs)
}

/// Any of `patterns`.
pub fn any(patterns: &[String], path: &str) -> bool {
    patterns.iter().any(|p| matches(p, path))
}

fn segments(pat: &[&str], path: &[&str]) -> bool {
    match pat.split_first() {
        None => path.is_empty(),
        Some((&"**", rest)) => (0..=path.len()).any(|i| segments(rest, &path[i..])),
        Some((p, rest)) => match path.split_first() {
            Some((s, path_rest)) => {
                segment(p.as_bytes(), s.as_bytes()) && segments(rest, path_rest)
            }
            None => false,
        },
    }
}

fn segment(p: &[u8], s: &[u8]) -> bool {
    match p.split_first() {
        None => s.is_empty(),
        Some((b'*', rest)) => (0..=s.len()).any(|i| segment(rest, &s[i..])),
        Some((b'?', rest)) => {
            // One character: skip one UTF-8 scalar.
            let Some(&first) = s.first() else {
                return false;
            };
            let width = match first {
                0x00..=0x7f => 1,
                0xc0..=0xdf => 2,
                0xe0..=0xef => 3,
                _ => 4,
            };
            s.len() >= width && segment(rest, &s[width..])
        }
        Some((c, rest)) => s.first() == Some(c) && segment(rest, &s[1..]),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn examples() {
        let yes = [
            ("tests/**", "tests/a.rs"),
            ("tests/**", "tests/deep/b/c.rs"),
            ("**/tests/**", "crates/x/tests/it.rs"),
            ("**/tests/**", "tests/it.rs"),
            ("*_test.go", "pkg/a/b_test.go"),
            ("*_test.go", "b_test.go"),
            ("**/*.test.*", "src/app.test.ts"),
            ("test_?.py", "tests/test_a.py"),
            ("src/*.rs", "src/lib.rs"),
            ("/src/*.rs", "src/lib.rs"),
            ("**/__tests__/**", "web/__tests__/x/y.js"),
        ];
        for (p, s) in yes {
            assert!(matches(p, s), "{p} should match {s}");
        }
        let no = [
            ("tests/**", "src/tests.rs"),
            ("src/*.rs", "src/a/lib.rs"),
            ("*_test.go", "pkg/a/b_test.go.orig"),
            ("test_?.py", "tests/test_ab.py"),
            ("Tests/**", "tests/a.rs"),
            ("**/*.test.*", "src/app.ts"),
        ];
        for (p, s) in no {
            assert!(!matches(p, s), "{p} should not match {s}");
        }
    }

    fn path() -> impl Strategy<Value = String> {
        proptest::collection::vec("[a-z._é-]{1,6}", 1..5).prop_map(|v| v.join("/"))
    }

    proptest! {
        #[test]
        fn a_path_matches_itself(p in path()) {
            let pattern = format!("/{p}");
            prop_assert!(matches(&pattern, &p));
        }

        #[test]
        fn double_star_matches_everything(p in path()) {
            prop_assert!(matches("**", &p));
            prop_assert!(matches("/**", &p));
        }

        #[test]
        fn star_stays_within_a_segment(p in path()) {
            let n = p.split('/').count();
            prop_assert_eq!(matches("/*", &p), n == 1);
        }

        #[test]
        fn a_bare_name_matches_in_any_directory(p in path()) {
            let name = p.rsplit('/').next().unwrap_or_default().to_owned();
            prop_assert!(matches(&name, &p));
        }
    }
}
