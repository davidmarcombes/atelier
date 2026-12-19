//! The definition hash of a gate: what it runs, so a result can be tied to
//! the exact check that produced it (docs/gates-spec.md, "Attestations").
//!
//! SHA-256 over a canonical JSON object (keys sorted, no whitespace):
//!
//! - `v`: 1, the version of this recipe;
//! - `argv` or `builtin`, `params`, `env`, `timeout_s`;
//! - `scripts`: for each `argv` element naming a script in
//!   `.atelier/gates/`, in `argv` order, its path and the SHA-256 of its
//!   contents;
//! - `gates`: the `gates` version, for built-in gates only (their code is
//!   the definition).
//!
//! Not included: the gate's name (already the check name) and `required`
//! (it changes the verdict, not what is checked).

use std::path::Path;

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::format::{Gate, SCRIPT_PREFIX};
use crate::{Result, io};

/// `sha256:<hex>` of `gate`, whose scripts are read from `scripts_root`
/// (the directory holding `.atelier/`).
pub fn definition(gate: &Gate, scripts_root: &Path) -> Result<String> {
    let mut doc = Map::new();
    doc.insert("v".into(), json!(1));
    if let Some(argv) = &gate.argv {
        doc.insert("argv".into(), json!(argv));
        let mut scripts = Vec::new();
        for a in argv.iter().filter(|a| a.starts_with(SCRIPT_PREFIX)) {
            let bytes = std::fs::read(scripts_root.join(a))
                .map_err(|e| io(format!("reading script {a}"), e))?;
            scripts.push(json!({ "path": a, "sha256": hex(&Sha256::digest(&bytes)) }));
        }
        if !scripts.is_empty() {
            doc.insert("scripts".into(), Value::Array(scripts));
        }
    }
    if let Some(b) = gate.builtin {
        doc.insert("builtin".into(), json!(b.name()));
        doc.insert("gates".into(), json!(crate::VERSION));
    }
    if !gate.params.is_empty() {
        doc.insert("params".into(), json!(gate.params));
    }
    if !gate.env.is_empty() {
        doc.insert("env".into(), json!(gate.env));
    }
    doc.insert("timeout_s".into(), json!(gate.timeout_s));
    let canonical = canonical(&Value::Object(doc));
    Ok(format!(
        "sha256:{}",
        hex(&Sha256::digest(canonical.as_bytes()))
    ))
}

/// JSON with object keys sorted at every level, no whitespace.
fn canonical(v: &Value) -> String {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .into_iter()
                .map(|k| format!("{}:{}", Value::String(k.clone()), canonical(&m[k])))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(a) => {
            let parts: Vec<String> = a.iter().map(canonical).collect();
            format!("[{}]", parts.join(","))
        }
        other => other.to_string(),
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::format::parse;

    fn gate(toml: &str) -> Gate {
        let f = parse(&format!("v = 1\n[gate.g]\n{toml}")).unwrap();
        f.gate["g"].clone()
    }

    #[test]
    fn the_hash_is_stable() {
        // A changed value here changes every recorded definition: only on
        // purpose, with a new `v` in the recipe.
        let h = definition(
            &gate("argv = [\"cargo\", \"test\"]\ntimeout_s = 1800\n"),
            Path::new("."),
        )
        .unwrap();
        assert_eq!(
            h,
            format!(
                "sha256:{}",
                hex(&Sha256::digest(
                    br#"{"argv":["cargo","test"],"timeout_s":1800,"v":1}"#
                ))
            )
        );
        assert_eq!(
            h,
            "sha256:d0c715d437ba2a76e89b5135fca65c6042f64e28f0677d1c6d056f87d14cb868"
        );
    }

    #[test]
    fn name_required_and_key_order_dont_count() {
        let a = gate("argv = [\"x\"]\nrequired = true\nenv = { A = \"1\", B = \"2\" }\n");
        let b = gate("env = { B = \"2\", A = \"1\" }\nrequired = false\nargv = [\"x\"]\n");
        let dir = Path::new(".");
        assert_eq!(definition(&a, dir).unwrap(), definition(&b, dir).unwrap());
    }

    #[test]
    fn what_runs_counts() {
        let dir = Path::new(".");
        let base = definition(&gate("argv = [\"x\"]\n"), dir).unwrap();
        for other in [
            "argv = [\"x\", \"y\"]\n",
            "argv = [\"x\"]\ntimeout_s = 5\n",
            "argv = [\"x\"]\nenv = { A = \"1\" }\n",
            "builtin = \"gates-config\"\n",
        ] {
            assert_ne!(definition(&gate(other), dir).unwrap(), base, "{other}");
        }
    }

    #[test]
    fn script_contents_count() {
        let root = std::env::temp_dir().join(format!("gates-hash-{}", std::process::id()));
        std::fs::create_dir_all(root.join(".atelier/gates")).unwrap();
        let g = gate("argv = [\"uv\", \"run\", \".atelier/gates/check.py\"]\n");
        std::fs::write(root.join(".atelier/gates/check.py"), "print(1)\n").unwrap();
        let one = definition(&g, &root).unwrap();
        std::fs::write(root.join(".atelier/gates/check.py"), "print(2)\n").unwrap();
        let two = definition(&g, &root).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        assert_ne!(one, two);
        assert!(
            definition(&g, &root).is_err(),
            "a missing script is an error"
        );
    }
}
