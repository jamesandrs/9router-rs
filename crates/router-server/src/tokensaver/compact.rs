//! S2 context compaction by budget.
//!
//! Ported from 9router-go @ `82f140b`
//! (`internal/tokensaver/compact.go`): when the estimated
//! request size (bytes/4) exceeds 85% of the serving
//! model's context window, aged tool outputs (≥200B)
//! behind the protected head (system/developer + first
//! user turn) and the last 2 turn boundaries fold into
//! head/tail summary stubs. Error results never fold.
//! Unknown window (0) is a stated no-op — a model the
//! catalog does not size is never compacted. Runs after
//! RTK + dedup, before style savers, only when
//! `compactEnabled` is on (default off); bypass header
//! skips it with the rest. Deterministic for a given
//! body+window.

use router_translator::value::Value;

use super::dedup::dedup_tool_outputs;
use super::rtk::integration::is_error_tool_result;
use super::rtk::{CategoryCounts, estimate_tokens, saved_tokens};

const BUDGET_RATIO_NUM: i64 = 85;
const BUDGET_RATIO_DEN: i64 = 100;
const PRESERVE_TURNS: usize = 2;
const MIN_OUTPUT: usize = 200;

/// Outcome mirroring [`super::DedupOutcome`], category
/// `compact`.
#[derive(Debug, Clone, PartialEq)]
pub struct CompactOutcome {
    pub body: Value,
    pub changed: bool,
    pub categories: CategoryCounts,
    pub tokens_saved: i64,
    pub original_tokens: i64,
}

fn summary(text: &str) -> String {
    let bytes = text.len();
    let lines: Vec<&str> = text.split('\n').collect();
    if lines.len() <= 5 {
        let runes: Vec<char> = text.chars().collect();
        if runes.len() > 120 {
            let head: String = runes[..80].iter().collect();
            let tail: String = runes[runes.len() - 40..].iter().collect();
            return format!(
                "{head}\n[output compacted: {bytes} bytes, {} lines omitted]\n{tail}",
                lines.len()
            );
        }
        return format!("[output compacted: {bytes} bytes]");
    }
    format!(
        "{}\n[output compacted: {bytes} bytes, {} lines omitted]\n{}",
        lines[..3].join("\n"),
        lines.len() - 5,
        lines[lines.len() - 2..].join("\n")
    )
}

struct Walk {
    changed: bool,
    categories: CategoryCounts,
    tokens_saved: i64,
    original_tokens: i64,
}

impl Walk {
    fn fold(&mut self, text: &str) -> Option<String> {
        if text.len() < MIN_OUTPUT {
            return None;
        }
        let stub = summary(text);
        if stub.len() >= text.len() {
            return None;
        }
        let saved = saved_tokens(text.len(), stub.len());
        self.categories
            .entry("compact".to_string())
            .or_default()
            .add(saved);
        self.tokens_saved += saved;
        self.original_tokens += estimate_tokens(text.len());
        self.changed = true;
        Some(stub)
    }

    fn field(&mut self, container: &Value, field: &str, kinds: &[&str]) -> Value {
        match container.get(field) {
            Some(Value::String(text)) => match self.fold(text) {
                Some(stub) => container.with(field, Value::from(stub)),
                None => container.clone(),
            },
            Some(Value::Array(parts)) => {
                let next: Vec<Value> = parts
                    .iter()
                    .map(|part| {
                        let kind = part.get("type").and_then(Value::as_str).unwrap_or("");
                        if kinds.contains(&kind)
                            && let Some(Value::String(text)) = part.get("text")
                            && let Some(stub) = self.fold(text)
                        {
                            part.with("text", Value::from(stub))
                        } else {
                            part.clone()
                        }
                    })
                    .collect();
                container.with(field, Value::Array(next))
            }
            _ => container.clone(),
        }
    }

    fn item(&mut self, item: &Value) -> Value {
        if item.get("type").and_then(Value::as_str) == Some("function_call_output") {
            return self.field(item, "output", &["text", "input_text"]);
        }
        if item.get("role").and_then(Value::as_str) == Some("tool") {
            return self.field(item, "content", &["text"]);
        }
        let Some(Value::Array(blocks)) = item.get("content") else {
            return item.clone();
        };
        if !blocks
            .iter()
            .any(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"))
        {
            return item.clone();
        }
        let next: Vec<Value> = blocks
            .iter()
            .map(|block| {
                if block.get("type").and_then(Value::as_str) != Some("tool_result")
                    || is_error_tool_result(block)
                {
                    return block.clone();
                }
                let next = self.field(block, "text", &["text"]);
                self.field(&next, "content", &["text"])
            })
            .collect();
        item.with("content", Value::Array(next))
    }
}

fn is_tool_result(item: &Value) -> bool {
    if item.get("type").and_then(Value::as_str) == Some("function_call_output")
        || item.get("role").and_then(Value::as_str) == Some("tool")
    {
        return true;
    }
    matches!(item.get("content"), Some(Value::Array(blocks))
        if blocks.iter().any(|b| b.get("type").and_then(Value::as_str) == Some("tool_result")))
}

fn requests_tools(item: &Value) -> bool {
    if item.get("type").and_then(Value::as_str) == Some("function_call") {
        return true;
    }
    if matches!(item.get("tool_calls"), Some(Value::Array(calls)) if !calls.is_empty()) {
        return true;
    }
    matches!(item.get("content"), Some(Value::Array(blocks))
        if blocks.iter().any(|b| b.get("type").and_then(Value::as_str) == Some("tool_use")))
}

/// Go `computeCompactionCutoff`: last 2 assistant/user
/// boundaries protected, plus the tool-result run feeding
/// the protected answer when its requesting turn precedes.
fn cutoff(items: &[Value]) -> usize {
    let n = items.len();
    if n <= 1 {
        return 0;
    }
    let mut found = 0;
    let mut cut = n;
    for i in (0..n).rev() {
        let role = items[i].get("role").and_then(Value::as_str);
        if matches!(role, Some("assistant" | "user"))
            || items[i].get("type").and_then(Value::as_str) == Some("message")
        {
            found += 1;
            cut = i;
            if found >= PRESERVE_TURNS {
                break;
            }
        }
    }
    let mut run_start = cut;
    while run_start > 0 && is_tool_result(&items[run_start - 1]) {
        run_start -= 1;
    }
    if run_start > 0
        && run_start < cut
        && cut < n
        && requests_tools(&items[run_start - 1])
        && !requests_tools(&items[cut])
    {
        cut = run_start;
    }
    cut
}

/// Compact aged tool outputs when `body` estimates over
/// 85% of `window` tokens. `window <= 0` (unknown) and
/// under-budget bodies return untouched.
#[must_use]
pub fn compact_context(body: &Value, window: i64) -> CompactOutcome {
    let untouched = |body: &Value| CompactOutcome {
        body: body.clone(),
        changed: false,
        categories: CategoryCounts::new(),
        tokens_saved: 0,
        original_tokens: 0,
    };
    if window <= 0 || !matches!(body, Value::Object(_)) {
        return untouched(body);
    }
    let estimated = i64::try_from(body.to_json_string().len()).unwrap_or(i64::MAX) / 4;
    if estimated <= window * BUDGET_RATIO_NUM / BUDGET_RATIO_DEN {
        return untouched(body);
    }
    let (key, items) = match body.get("messages") {
        Some(Value::Array(items)) => ("messages", items.clone()),
        _ => match body.get("input") {
            Some(Value::Array(items)) => ("input", items.clone()),
            _ => return untouched(body),
        },
    };
    if items.is_empty() || items.iter().any(|i| !matches!(i, Value::Object(_))) {
        return untouched(body);
    }
    let cut = cutoff(&items);
    if cut == 0 {
        return untouched(body);
    }
    let mut walk = Walk {
        changed: false,
        categories: CategoryCounts::new(),
        tokens_saved: 0,
        original_tokens: 0,
    };
    let mut first_user_seen = false;
    let next: Vec<Value> = items
        .iter()
        .enumerate()
        .map(|(i, item)| {
            if i >= cut {
                return item.clone();
            }
            let role = item.get("role").and_then(Value::as_str);
            if matches!(role, Some("system" | "developer")) {
                return item.clone();
            }
            if role == Some("user") && !first_user_seen {
                first_user_seen = true;
                // Claude shape carries tool_result in a user
                // turn; Go skips the whole first user item.
                return item.clone();
            }
            if is_error_tool_result(item) {
                return item.clone();
            }
            walk.item(item)
        })
        .collect();
    if walk.changed {
        CompactOutcome {
            body: body.with(key, Value::Array(next)),
            changed: true,
            categories: walk.categories,
            tokens_saved: walk.tokens_saved,
            original_tokens: walk.original_tokens,
        }
    } else {
        untouched(body)
    }
}

/// S1+S2 stacked passes (Go order dedup → compact) for
/// the forward lane: returns merged savings when either
/// changed the body.
#[must_use]
pub fn dedup_and_compact(
    body: &Value,
    dedup_on: bool,
    compact_on: bool,
    window: i64,
) -> Option<(Value, CategoryCounts, i64, i64)> {
    let mut current = body.clone();
    let mut categories = CategoryCounts::new();
    let (mut saved, mut original) = (0, 0);
    let mut changed = false;
    if dedup_on {
        let out = dedup_tool_outputs(&current);
        if out.changed {
            current = out.body;
            saved += out.tokens_saved;
            original += out.original_tokens;
            merge(&mut categories, out.categories);
            changed = true;
        }
    }
    if compact_on {
        let out = compact_context(&current, window);
        if out.changed {
            current = out.body;
            saved += out.tokens_saved;
            original += out.original_tokens;
            merge(&mut categories, out.categories);
            changed = true;
        }
    }
    changed.then_some((current, categories, saved, original))
}

fn merge(into: &mut CategoryCounts, from: CategoryCounts) {
    for (name, count) in from {
        let entry = into.entry(name).or_default();
        entry.count += count.count;
        entry.compressed_outputs += count.compressed_outputs;
        entry.tokens_saved += count.tokens_saved;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn large(lines: usize) -> String {
        use std::fmt::Write as _;
        let mut out = String::new();
        for i in 0..lines {
            let _ = writeln!(out, "aged tool output line {i} with diagnostic detail");
        }
        out
    }

    fn body() -> Value {
        let tool = |id: &str, content: String| {
            Value::Object(vec![
                ("role".into(), Value::from("tool")),
                ("tool_call_id".into(), Value::from(id)),
                ("name".into(), Value::from("bash")),
                ("content".into(), Value::from(content)),
            ])
        };
        Value::Object(vec![
            ("model".into(), Value::from("m")),
            (
                "messages".into(),
                Value::Array(vec![
                    Value::parse(r#"{"role":"system","content":"sys"}"#).unwrap(),
                    Value::parse(r#"{"role":"user","content":"task"}"#).unwrap(),
                    tool("c1", large(80)),
                    Value::parse(r#"{"role":"assistant","content":"mid"}"#).unwrap(),
                    tool("c2", large(80)),
                    Value::parse(r#"{"role":"user","content":"recent"}"#).unwrap(),
                    Value::parse(r#"{"role":"assistant","content":"answer"}"#).unwrap(),
                ]),
            ),
        ])
    }

    #[test]
    fn compacts_aged_preserves_recent_and_head() {
        // Body ~7.5KB → est ~1875 tokens; window 1000 →
        // budget 850, over. Cutoff protects last user+
        // assistant; both aged tools fold.
        let out = compact_context(&body(), 1000);
        assert!(out.changed);
        assert_eq!(out.categories["compact"].count, 2);
        let json = out.body.to_json_string();
        assert_eq!(json.matches("output compacted").count(), 2);
        assert!(json.contains("aged tool output line 0"));
        assert!(!json.contains("aged tool output line 40"));
        assert!(json.contains("\"task\"") && json.contains("\"answer\""));
        assert!(out.tokens_saved > 0);
    }

    #[test]
    fn unknown_window_and_under_budget_noop() {
        assert!(!compact_context(&body(), 0).changed);
        assert!(!compact_context(&body(), 1_000_000).changed);
    }

    #[test]
    fn deterministic_fixed_point() {
        let first = compact_context(&body(), 1000);
        assert_eq!(
            first.body.to_json_string(),
            compact_context(&body(), 1000).body.to_json_string()
        );
        // Stub still ≥200B? head+tail ~200B; second pass
        // over budget may re-stub identically or noop —
        // either way bytes must not grow.
        let second = compact_context(&first.body, 1000);
        assert!(second.body.to_json_string().len() <= first.body.to_json_string().len());
    }

    #[test]
    fn small_and_error_outputs_kept() {
        let mut b = body();
        b = Value::parse(
            &b.to_json_string()
                .replace("\"role\":\"tool\"", "\"role\":\"tool\",\"is_error\":true"),
        )
        .unwrap();
        assert!(!compact_context(&b, 1000).changed);
    }
}
