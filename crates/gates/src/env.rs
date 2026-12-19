//! The environment a gate runs with: cleared, then a small allowlist taken
//! from `gates`' own environment, then the gate's `env`. Secrets in the
//! caller's environment (API keys, tokens) don't reach gates unless a gate
//! names them in its `env`.
//!
//! The allowlist is what programs need to find themselves and the
//! toolchain: the search path, the user's home and temp directories, the
//! locale, and where cargo, rustup and mise keep their tools.

use std::collections::BTreeMap;
use std::ffi::OsString;

/// Variables passed through on every OS.
pub const COMMON: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LANG",
    "LC_ALL",
    "TZ",
    "TMPDIR",
    "TEMP",
    "TMP",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "MISE_DATA_DIR",
    "MISE_CONFIG_DIR",
    "MISE_CACHE_DIR",
];

/// Variables Windows programs need besides [`COMMON`].
pub const WINDOWS: &[&str] = &[
    "SystemRoot",
    "SystemDrive",
    "windir",
    "ComSpec",
    "PATHEXT",
    "USERPROFILE",
    "USERNAME",
    "APPDATA",
    "LOCALAPPDATA",
    "ProgramData",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "NUMBER_OF_PROCESSORS",
    "PROCESSOR_ARCHITECTURE",
];

/// The allowlist on this OS.
pub fn allowlist() -> Vec<&'static str> {
    let mut names = COMMON.to_vec();
    if cfg!(windows) {
        names.extend_from_slice(WINDOWS);
    }
    names
}

/// Whether variable `name` is allowed through. Windows variable names are
/// case-insensitive (`Path` is `PATH`).
pub fn allowed(name: &str) -> bool {
    allowlist().iter().any(|a| {
        if cfg!(windows) {
            a.eq_ignore_ascii_case(name)
        } else {
            *a == name
        }
    })
}

/// The environment for a gate: the allowed variables of `from` (normally
/// `std::env::vars_os()`), then `extra` (the gate's `env`), which wins.
pub fn build(
    from: impl IntoIterator<Item = (OsString, OsString)>,
    extra: &BTreeMap<String, String>,
) -> Vec<(OsString, OsString)> {
    let mut out: Vec<(OsString, OsString)> = from
        .into_iter()
        .filter(|(k, _)| k.to_str().is_some_and(allowed))
        .collect();
    for (k, v) in extra {
        out.retain(|(name, _)| {
            let name = name.to_string_lossy();
            if cfg!(windows) {
                !name.eq_ignore_ascii_case(k)
            } else {
                name != k.as_str()
            }
        });
        out.push((k.into(), v.into()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(pairs: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect()
    }

    #[test]
    fn only_the_allowlist_and_the_gate_env_get_through() {
        let from = vars(&[
            ("PATH", "/bin"),
            ("HOME", "/home/me"),
            ("ANTHROPIC_API_KEY", "secret"),
            ("GITHUB_TOKEN", "secret"),
            ("LEDGER_GIT_DIR", "/x"),
        ]);
        let extra = BTreeMap::from([("RUST_BACKTRACE".to_owned(), "1".to_owned())]);
        let got = build(from, &extra);
        let names: Vec<String> = got
            .iter()
            .map(|(k, _)| k.to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["PATH", "HOME", "RUST_BACKTRACE"]);
    }

    #[test]
    fn the_gate_env_overrides_the_allowlist() {
        let extra = BTreeMap::from([("LANG".to_owned(), "C".to_owned())]);
        let got = build(vars(&[("LANG", "fr_FR.UTF-8")]), &extra);
        assert_eq!(got, vars(&[("LANG", "C")]));
    }

    #[test]
    fn windows_names_are_case_insensitive_there_only() {
        assert_eq!(allowed("Path"), cfg!(windows));
        assert_eq!(allowed("SystemRoot"), cfg!(windows));
        assert!(allowed("PATH"));
        assert!(!allowed("AWS_SECRET_ACCESS_KEY"));
    }
}
