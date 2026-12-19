//! Human review: who may land a candidate, and how (docs/review-spec.md,
//! ADR 0040).
//!
//! - [`format`](mod@format): `.atelier/review.toml` as Rust types (and its JSON Schema).

pub mod format;

use std::fmt::Write as _;
use std::path::Path;

use cliout::push;

use crate::cli::Output;
use crate::{IoContext, Result};

/// `atelier review check`: problems in `file` (relative to `root` unless
/// absolute). Exit 0 when there are none, 1 otherwise; a file that can't be
/// read is an error.
pub fn check_cmd(root: &Path, file: &Path) -> Result<Output> {
    let path = if file.is_absolute() {
        file.to_path_buf()
    } else {
        root.join(file)
    };
    let bytes = std::fs::read(&path).ctx(|| format!("reading {}", path.display()))?;
    let text = String::from_utf8_lossy(&bytes);
    let (parsed, problems) = format::check(&text, Some(root));
    let mut human = String::new();
    let mut compact = String::new();
    for p in &problems {
        let at = if p.at.is_empty() { "-" } else { p.at.as_str() };
        let _ = writeln!(human, "{at}: {}", p.message);
        push(&mut compact, &["problem", at, &p.message]);
    }
    if problems.is_empty() {
        let mode = parsed.as_ref().map_or("-", |f| f.mode.as_str());
        let _ = writeln!(human, "{}: ok (mode {mode})", path.display());
        push(&mut compact, &["ok", mode]);
    }
    Ok(Output {
        json: serde_json::json!({
            "file": path.display().to_string(),
            "ok": problems.is_empty(),
            "problems": problems,
            "review": parsed,
        }),
        human,
        compact,
        warnings: Vec::new(),
        code: i32::from(!problems.is_empty()),
    })
}

/// `atelier review schema`: the JSON Schema, as is in every format.
pub fn schema_cmd() -> Output {
    let schema = format::schema();
    Output {
        json: serde_json::from_str(&schema).unwrap_or(serde_json::Value::Null),
        human: schema.clone(),
        compact: schema,
        warnings: Vec::new(),
        code: 0,
    }
}
