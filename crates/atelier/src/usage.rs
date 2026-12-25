//! Usage parsers: read what an agent printed (`out.log`) and return the
//! well-known ledger keys it reports (docs/harness-spec.md, "Usage
//! parsers"). One function per parser id. A value the output doesn't give,
//! or gives unreliably, stays missing; it is never written as zero.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Parser ids a profile's `usage` may name.
pub const PARSERS: [&str; 2] = ["none", "claude-code-json"];

/// What a run cost, as far as the agent said.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_in: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_cached: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_out: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turns: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    /// The model the agent says it used (the `model` key), when it says.
    #[serde(skip)]
    pub model: Option<String>,
    /// The agent's last message: what it says it did. Not a ledger key;
    /// the job keeps it in `result.json` (`final_message`).
    #[serde(skip)]
    pub final_message: Option<String>,
    /// Tool calls the agent's permissions refused. `None` when the output
    /// doesn't say; `Some(empty)` when it says there were none.
    #[serde(skip)]
    pub denials: Option<Vec<Denial>>,
}

/// One tool call the agent was refused (`result.json`
/// `permission_denials`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Denial {
    /// The agent's tool, e.g. `Bash`, `Write`.
    pub tool: String,
    /// What it tried: the command's first line, the file path, or the
    /// input as JSON; at most [`DENIAL_INPUT_MAX`] characters.
    pub input: String,
}

/// Longest [`Denial::input`], in characters.
pub const DENIAL_INPUT_MAX: usize = 200;

/// At most `max` characters of `s`, with `…` when cut. Counts characters,
/// never bytes, so it can't split one.
pub fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

impl Usage {
    /// `(key, value)` pairs for `ledger record --meta`, known values only.
    pub fn meta(&self) -> Vec<(&'static str, String)> {
        let mut out = Vec::new();
        let counts = [
            ("tokens_in", self.tokens_in),
            ("tokens_cached", self.tokens_cached),
            ("tokens_out", self.tokens_out),
            ("turns", self.turns),
        ];
        for (k, v) in counts {
            if let Some(v) = v {
                out.push((k, v.to_string()));
            }
        }
        if let Some(c) = self.cost_usd {
            out.push(("cost_usd", decimal(c)));
        }
        out
    }
}

/// A non-negative decimal in the well-known `digits[.digits]` form, at most
/// six decimals: `0.0236165` → `0.023617`, `2.0` → `2`.
pub fn decimal(v: f64) -> String {
    let s = format!("{:.6}", v.max(0.0));
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() {
        "0".to_owned()
    } else {
        s.to_owned()
    }
}

/// Run parser `id` over the agent's output. Unknown ids give nothing
/// (profiles are validated against [`PARSERS`] when loaded).
pub fn parse(id: &str, output: &str) -> Usage {
    match id {
        "claude-code-json" => claude_code_json(output),
        _ => Usage::default(),
    }
}

/// The agent's final message, for the parsers whose output has one:
/// `claude-code-json`'s `result` text. Tried in [`PARSERS`] order, so the
/// caller doesn't need the job's profile. `None` when nothing matches.
pub fn final_message(output: &str) -> Option<String> {
    result_line(output)
        .and_then(|doc| doc["result"].as_str().map(str::to_owned))
        .filter(|m| !m.trim().is_empty())
}

/// The last line of `output` that is a JSON object with `"type": "result"`.
fn result_line(output: &str) -> Option<Value> {
    output.lines().rev().find_map(|l| {
        let l = l.trim();
        if !l.starts_with('{') {
            return None;
        }
        serde_json::from_str::<Value>(l)
            .ok()
            .filter(|v| v["type"] == "result")
    })
}

/// Claude Code with `--output-format json`: the last line that is a JSON
/// object with `"type": "result"` (docs/jobs-spike.md §3).
///
/// - `tokens_in` = `usage.input_tokens` + `usage.cache_creation_input_tokens`
///   (cache writes are input; cache reads are not);
/// - `tokens_cached` = `usage.cache_read_input_tokens`;
/// - `tokens_out` = `usage.output_tokens`;
/// - `turns` = `num_turns`; `cost_usd` = `total_cost_usd`;
/// - `model`: the only key of `modelUsage`, if there is exactly one;
/// - `final_message` = `result` (a string);
/// - `denials` = `permission_denials`: each `tool_name`, with
///   `tool_input.command` (first line), else `tool_input.file_path`, else
///   the input as JSON.
///
/// On an error result whose token counts are all zero (budget exhausted,
/// unknown model), the counts are unknown, not zero, and are left out.
fn claude_code_json(output: &str) -> Usage {
    let Some(doc) = result_line(output) else {
        return Usage::default();
    };
    let u = &doc["usage"];
    let count = |v: &Value| v.as_u64();
    let input = count(&u["input_tokens"]);
    let created = count(&u["cache_creation_input_tokens"]).unwrap_or(0);
    let mut usage = Usage {
        tokens_in: input.map(|i| i + created),
        tokens_cached: count(&u["cache_read_input_tokens"]),
        tokens_out: count(&u["output_tokens"]),
        turns: count(&doc["num_turns"]),
        cost_usd: doc["total_cost_usd"].as_f64().filter(|c| *c >= 0.0),
        model: doc["modelUsage"]
            .as_object()
            .filter(|m| m.len() == 1)
            .and_then(|m| m.keys().next().cloned()),
        final_message: doc["result"]
            .as_str()
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(str::to_owned),
        denials: doc["permission_denials"]
            .as_array()
            .map(|a| a.iter().map(denial).collect()),
    };
    let all_zero = [usage.tokens_in, usage.tokens_cached, usage.tokens_out]
        .iter()
        .all(|t| t.is_none_or(|t| t == 0));
    if doc["is_error"] == true && all_zero {
        usage.tokens_in = None;
        usage.tokens_cached = None;
        usage.tokens_out = None;
    }
    usage
}

/// One entry of Claude Code's `permission_denials`.
fn denial(v: &Value) -> Denial {
    let input = &v["tool_input"];
    let text = input["command"]
        .as_str()
        .map(|c| c.lines().next().unwrap_or_default().to_owned())
        .or_else(|| input["file_path"].as_str().map(str::to_owned))
        .unwrap_or_else(|| {
            if input.is_null() {
                String::new()
            } else {
                input.to_string()
            }
        });
    Denial {
        tool: v["tool_name"].as_str().unwrap_or("?").to_owned(),
        input: clip(&text, DENIAL_INPUT_MAX),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const SUCCESS: &str = include_str!("../tests/fixtures/usage/claude-code-json/success.json");
    const BUDGET: &str =
        include_str!("../tests/fixtures/usage/claude-code-json/budget-exceeded.json");
    const UNKNOWN_MODEL: &str =
        include_str!("../tests/fixtures/usage/claude-code-json/unknown-model.log");
    const DENIED: &str =
        include_str!("../tests/fixtures/usage/claude-code-json/permission-denied.json");

    #[test]
    fn claude_code_final_message_and_denials() {
        let u = parse("claude-code-json", SUCCESS);
        assert_eq!(u.final_message.as_deref(), Some("Done."));
        assert_eq!(u.denials, Some(vec![]));

        let u = parse("claude-code-json", DENIED);
        let message = u.final_message.unwrap();
        assert!(message.starts_with("Added the search"), "{message}");
        assert!(message.contains("é"), "non-ASCII kept: {message}");
        let denials = u.denials.unwrap();
        assert_eq!(denials.len(), 3, "{denials:?}");
        assert_eq!(
            denials[0],
            Denial {
                tool: "Bash".into(),
                input: "python scripts/gen_fixtures.py --count 3".into()
            }
        );
        assert_eq!(denials[1].tool, "Write");
        assert_eq!(
            denials[1].input,
            "C:\\Users\\me\\AppData\\Local\\Temp\\patch.py"
        );
        assert_eq!(denials[2].tool, "WebFetch");
        assert!(denials[2].input.starts_with('{'), "{:?}", denials[2]);
        // The counts are unchanged by the extra fields.
        assert_eq!(u.turns, Some(9));
    }

    #[test]
    fn clipping_counts_characters_not_bytes() {
        assert_eq!(clip("abc", 3), "abc");
        assert_eq!(clip("abcd", 3), "ab…");
        // Multi-byte characters at the cut: never split, never panic.
        assert_eq!(clip("éééé", 3), "éé…");
        assert_eq!(clip("日本語のテキスト", 4), "日本語…");
        assert_eq!(clip("é", 0), "…");
        let long = format!("{}{}", "é".repeat(DENIAL_INPUT_MAX), "x");
        assert_eq!(
            clip(&long, DENIAL_INPUT_MAX).chars().count(),
            DENIAL_INPUT_MAX
        );
    }

    #[test]
    fn claude_code_success() {
        // Agent chatter before the result line, as in a real out.log.
        let log = format!("some progress\n{{\"type\":\"system\"}}\n{SUCCESS}");
        let u = parse("claude-code-json", &log);
        assert_eq!(u.tokens_in, Some(17 + 8838));
        assert_eq!(u.tokens_cached, Some(44285));
        assert_eq!(u.tokens_out, Some(299));
        assert_eq!(u.turns, Some(2));
        // 0.0236165 sits on a rounding boundary; parsing may be one ulp off.
        assert!(u.cost_usd.is_some_and(|c| (c - 0.023_616_5).abs() < 1e-12));
        assert_eq!(u.model.as_deref(), Some("claude-haiku-4-5-20251001"));
        let keys: Vec<&str> = u.meta().iter().map(|(k, _)| *k).collect();
        assert_eq!(
            keys,
            [
                "tokens_in",
                "tokens_cached",
                "tokens_out",
                "turns",
                "cost_usd"
            ]
        );
    }

    #[test]
    fn claude_code_errors_leave_unknown_counts_out() {
        let u = parse("claude-code-json", BUDGET);
        assert_eq!(
            (u.tokens_in, u.tokens_cached, u.tokens_out),
            (None, None, None)
        );
        assert_eq!(u.turns, Some(1));
        assert_eq!(u.cost_usd.map(decimal).as_deref(), Some("0.010981"));

        let u = parse("claude-code-json", UNKNOWN_MODEL);
        assert_eq!(u.tokens_in, None);
        assert_eq!(u.cost_usd, Some(0.0));
    }

    #[test]
    fn final_message_is_the_result_text() {
        let log =
            format!("progress\n{SUCCESS}\n== atelier: gates: gates run\ngates: fmt: passed\n");
        let expected = serde_json::from_str::<Value>(SUCCESS.trim())
            .ok()
            .and_then(|d| d["result"].as_str().map(str::to_owned));
        assert!(expected.is_some());
        assert_eq!(final_message(&log), expected);
        for out in [
            "",
            "not json\n",
            "{\"type\":\"result\"}\n",
            "{\"type\":\"result\",\"result\":\" \"}\n",
        ] {
            assert_eq!(final_message(out), None, "{out:?}");
        }
    }

    #[test]
    fn nothing_parsable_gives_nothing() {
        for out in ["", "not json\n", "{\"type\":\"assistant\"}\n", "{broken\n"] {
            assert_eq!(parse("claude-code-json", out), Usage::default());
        }
        assert_eq!(parse("none", SUCCESS), Usage::default());
        assert!(Usage::default().meta().is_empty());
    }

    #[test]
    fn decimals_fit_the_well_known_grammar() {
        for (v, s) in [
            (0.0, "0"),
            (2.0, "2"),
            (0.5, "0.5"),
            (1e-9, "0"),
            (12.345_678_9, "12.345679"),
        ] {
            assert_eq!(decimal(v), s);
            assert!(ledger::wellknown::parse_decimal(s).is_some(), "{s}");
        }
    }
}
