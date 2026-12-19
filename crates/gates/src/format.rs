//! `.atelier/gates.toml`, version 1 (docs/gates-spec.md, "Format").
//!
//! These types are the format: the parser rejects unknown fields, and the
//! published JSON Schema (`docs/gates.schema.json`, `gates schema`) is
//! generated from them. Rules a schema can't say (references between
//! tables, programs on this machine) are in [`crate::check`].

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Where the policy lives, relative to the repository root.
pub const FILE: &str = ".atelier/gates.toml";
/// Scripts the gates may run, relative to the repository root.
pub const SCRIPTS_DIR: &str = ".atelier/gates";
/// An `argv` element starting with this names a script in [`SCRIPTS_DIR`].
pub const SCRIPT_PREFIX: &str = ".atelier/gates/";
/// The policy `gates run` uses without `--policy`; every file has one.
pub const DEFAULT_POLICY: &str = "default";
/// Default for [`Gate::timeout_s`].
pub const DEFAULT_TIMEOUT_S: u64 = 600;
/// Default for [`GatesFile::log_max_bytes`]: 5 MB.
pub const DEFAULT_LOG_MAX_BYTES: u64 = 5_000_000;

/// A project's gates and the policies that group them.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(title = "atelier gates.toml (v1)")]
pub struct GatesFile {
    /// Format version; must be 1.
    #[schemars(range(min = 1, max = 1))]
    pub v: u32,
    /// Largest log kept per gate, in bytes; longer output keeps its head
    /// and tail around a truncation marker. Default 5000000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1024))]
    pub log_max_bytes: Option<u64>,
    /// The gates, by name. A name is the ledger check name.
    #[serde(default)]
    pub gate: BTreeMap<String, Gate>,
    /// Ordered lists of gates. A policy named `default` must exist.
    #[serde(default)]
    pub policy: BTreeMap<String, Policy>,
}

/// One gate: a command, or a check built into `gates`.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(extend("oneOf" = [{ "required": ["argv"] }, { "required": ["builtin"] }]))]
pub struct Gate {
    /// The command, run in the workspace. Never a shell string. An element
    /// starting with `.atelier/gates/` is a script from the base commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1))]
    pub argv: Option<Vec<String>>,
    /// A check built into `gates` (instead of `argv`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub builtin: Option<Builtin>,
    /// Seconds before the gate's whole process tree is killed. Default 600.
    #[serde(default = "default_timeout")]
    #[schemars(range(min = 1))]
    pub timeout_s: u64,
    /// `false`: advisory, never affects the verdict. Default `true`.
    #[serde(default = "yes")]
    pub required: bool,
    /// Extra environment variables, on top of the allowlist.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Parameters of a built-in gate.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, serde_json::Value>,
}

/// The gates built into `gates`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Builtin {
    /// Fails if the candidate modifies or deletes test files (params:
    /// `paths`, a list of globs). Adding tests is fine.
    TestsTouched,
    /// If the candidate changes the gates config, checks its version.
    GatesConfig,
}

impl Builtin {
    pub fn name(self) -> &'static str {
        match self {
            Builtin::TestsTouched => "tests-touched",
            Builtin::GatesConfig => "gates-config",
        }
    }
}

/// An ordered list of gates.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    /// Gate names, run in this order.
    #[schemars(length(min = 1))]
    pub gates: Vec<String>,
}

fn default_timeout() -> u64 {
    DEFAULT_TIMEOUT_S
}

fn yes() -> bool {
    true
}

impl GatesFile {
    pub fn log_max_bytes(&self) -> u64 {
        self.log_max_bytes.unwrap_or(DEFAULT_LOG_MAX_BYTES)
    }

    /// The gates of policy `name`, in order. `None` if there is no such
    /// policy; names it lists that aren't gates are skipped (`check`
    /// reports them).
    pub fn policy_gates(&self, name: &str) -> Option<Vec<(&str, &Gate)>> {
        let p = self.policy.get(name)?;
        Some(
            p.gates
                .iter()
                .filter_map(|g| self.gate.get_key_value(g.as_str()))
                .map(|(k, v)| (k.as_str(), v))
                .collect(),
        )
    }
}

/// Parse a gates file (syntax and types only; see [`crate::check`]).
pub fn parse(text: &str) -> Result<GatesFile, String> {
    toml_edit::de::from_str(text).map_err(|e| e.to_string().trim_end().to_owned())
}

/// The JSON Schema of [`GatesFile`], pretty-printed with a final newline.
pub fn schema() -> String {
    let schema = schemars::schema_for!(GatesFile);
    let mut s = serde_json::to_string_pretty(&schema).unwrap_or_default();
    s.push('\n');
    s
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const FULL: &str = r#"
v = 1
log_max_bytes = 2048

[gate.test]
argv = ["cargo", "test"]
timeout_s = 1800
env = { RUST_BACKTRACE = "1" }

[gate.lint]
argv = ["cargo", "clippy"]
required = false

[gate.tests-touched]
builtin = "tests-touched"
params = { paths = ["tests/**"] }

[policy.default]
gates = ["test", "lint", "tests-touched"]
"#;

    #[test]
    fn parses_every_field_with_defaults() {
        let f = parse(FULL).unwrap();
        assert_eq!(f.v, 1);
        assert_eq!(f.log_max_bytes(), 2048);
        let t = &f.gate["test"];
        assert_eq!(t.argv.as_deref().unwrap(), ["cargo", "test"]);
        assert_eq!(t.timeout_s, 1800);
        assert!(t.required);
        assert_eq!(t.env["RUST_BACKTRACE"], "1");
        let l = &f.gate["lint"];
        assert_eq!(l.timeout_s, DEFAULT_TIMEOUT_S);
        assert!(!l.required);
        let b = &f.gate["tests-touched"];
        assert_eq!(b.builtin, Some(Builtin::TestsTouched));
        assert_eq!(b.params["paths"], serde_json::json!(["tests/**"]));
        let names: Vec<_> = f
            .policy_gates("default")
            .unwrap()
            .into_iter()
            .map(|(n, _)| n)
            .collect();
        assert_eq!(names, ["test", "lint", "tests-touched"]);
        assert!(f.policy_gates("nope").is_none());
    }

    #[test]
    fn unknown_fields_and_values_are_errors() {
        for (bad, says) in [
            ("v = 1\nextra = 2\n", "extra"),
            (
                "v = 1\n[gate.a]\nargv = [\"x\"]\nif_exists = \"y\"\n",
                "if_exists",
            ),
            ("v = 1\n[gate.a]\nbuiltin = \"nope\"\n", "nope"),
            ("v = 1\n[policy.default]\ngates = [\"a\"]\nx = 1\n", "x"),
            (
                "v = 1\n[gate.a]\nargv = [\"x\"]\n[gate.a]\nargv = [\"y\"]\n",
                "duplicate",
            ),
            ("v = \"1\"\n", "invalid type"),
        ] {
            let e = parse(bad).unwrap_err();
            assert!(e.to_lowercase().contains(says), "{bad:?}: {e}");
        }
    }

    #[test]
    fn round_trips_through_toml() {
        let f = parse(FULL).unwrap();
        let text = toml_edit::ser::to_string(&f).unwrap();
        assert_eq!(parse(&text).unwrap(), f);
    }

    #[test]
    fn the_published_schema_is_up_to_date() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/gates.schema.json");
        let published = std::fs::read_to_string(path)
            .unwrap_or_default()
            .replace("\r\n", "\n");
        assert!(
            published == schema(),
            "docs/gates.schema.json is out of date: run \
             `cargo run -p gates -- schema > docs/gates.schema.json`"
        );
    }

    #[test]
    fn the_schema_says_what_the_parser_says() {
        let s: serde_json::Value = serde_json::from_str(&schema()).unwrap();
        assert_eq!(s["additionalProperties"], false);
        let gate = &s["$defs"]["Gate"];
        assert_eq!(gate["additionalProperties"], false);
        assert_eq!(gate["oneOf"][0]["required"][0], "argv");
        assert_eq!(gate["properties"]["timeout_s"]["default"], 600);
        let builtins = s["$defs"]["Builtin"].to_string();
        assert!(builtins.contains("tests-touched") && builtins.contains("gates-config"));
    }
}
