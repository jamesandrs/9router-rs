//! S1 cross-turn tool-output deduplication.
//!
//! Ported from 9router-go @ `82f140b`
//! (`internal/tokensaver/dedup.go`): an identical tool
//! result repeated across turns (≥500B, ≤1MiB hashed) is
//! replaced, from the second occurrence on, by a short
//! reference stub carrying a 60-char first-line preview;
//! the first occurrence stays byte-for-byte intact and
//! message count / block shapes survive. Error results
//! and protected tools (Read/Grep/Edit/…) are never
//! touched — the same skips the RTK path applies, shared
//! from `rtk::integration`. The fold is deterministic
//! (conversation order, append-only history), so the
//! same conversation folds to the same bytes every turn
//! and a provider prompt cache still hits. Runs after
//! RTK, before the style savers, only when the
//! `toolDedupEnabled` setting is on (default off); the
//! token-saver bypass header skips it with the rest.

use std::collections::HashMap;

use router_translator::value::Value;

use super::rtk::integration::{build_tool_call_map, is_error_tool_result, is_protected_tool};
use super::rtk::{CategoryCounts, estimate_tokens, saved_tokens};

/// Smallest payload worth replacing with a reference.
const MIN_SIZE: usize = 500;
/// Largest payload this pass will hash; a bigger output
/// is neither recorded nor folded.
const MAX_PAYLOAD_BYTES: usize = 1 << 20;
/// First-line preview cap inside the stub.
const PREVIEW_CHARS: usize = 60;

/// Outcome of [`dedup_tool_outputs`]: the (possibly
/// unchanged) body plus counts-only savings under the
/// unified bytes/4 estimator, categorised as `dedup`.
#[derive(Debug, Clone, PartialEq)]
pub struct DedupOutcome {
    pub body: Value,
    pub changed: bool,
    pub categories: CategoryCounts,
    pub tokens_saved: i64,
    pub original_tokens: i64,
}

struct Origin {
    index: usize,
    preview: String,
}

struct Walk {
    first: HashMap<String, Origin>,
    changed: bool,
    categories: CategoryCounts,
    tokens_saved: i64,
    original_tokens: i64,
}

impl Walk {
    /// Fold one payload string; `Some(stub)` when this
    /// occurrence is a repeat worth referencing.
    fn fold(&mut self, text: &str, index: usize) -> Option<String> {
        if text.len() < MIN_SIZE || text.len() > MAX_PAYLOAD_BYTES {
            return None;
        }
        let hash = router_core::sha256::hex_digest(text.as_bytes());
        let Some(origin) = self.first.get(&hash) else {
            self.first.insert(
                hash,
                Origin {
                    index,
                    preview: preview(text),
                },
            );
            return None;
        };
        let stub = stub(text.len(), &hash, index - origin.index, &origin.preview);
        if stub.len() >= text.len() / 2 {
            // The reference would cost more than half the
            // payload — a gain too thin to rewrite for.
            return None;
        }
        let saved = saved_tokens(text.len(), stub.len());
        self.categories
            .entry("dedup".to_string())
            .or_default()
            .add(saved);
        self.tokens_saved += saved;
        self.original_tokens += estimate_tokens(text.len());
        self.changed = true;
        Some(stub)
    }

    fn field(&mut self, container: &Value, field: &str, index: usize) -> Value {
        match container.get(field) {
            Some(Value::String(text)) => match self.fold(text, index) {
                Some(stub) => container.with(field, Value::from(stub)),
                None => container.clone(),
            },
            Some(Value::Array(parts)) => {
                let next: Vec<Value> = parts
                    .iter()
                    .map(|part| {
                        let kind = part.get("type").and_then(Value::as_str).unwrap_or("");
                        if matches!(kind, "text" | "input_text")
                            && let Some(Value::String(text)) = part.get("text")
                            && let Some(stub) = self.fold(text, index)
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

    /// One tool-result container: error/protected results
    /// verbatim, else fold the named payload field(s).
    fn result(&mut self, container: &Value, fields: &[&str], name: &str, index: usize) -> Value {
        if is_error_tool_result(container) || is_protected_tool(name) {
            return container.clone();
        }
        let mut next = container.clone();
        for field in fields {
            next = self.field(&next, field, index);
        }
        next
    }
}

fn preview(text: &str) -> String {
    let line = text.trim();
    let line = line.split('\n').next().unwrap_or("").trim();
    if line.chars().count() > PREVIEW_CHARS {
        let cut: String = line.chars().take(PREVIEW_CHARS).collect();
        format!("{cut}…")
    } else {
        line.to_string()
    }
}

fn stub(size: usize, hash: &str, messages_back: usize, preview: &str) -> String {
    // Go `%q` quoting of the preview: double-quoted with
    // escapes. The preview is a single trimmed line, so
    // only quotes/backslashes/control chars need it.
    let mut quoted = String::with_capacity(preview.len() + 2);
    quoted.push('"');
    for ch in preview.chars() {
        match ch {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            c if c.is_control() => {
                use std::fmt::Write as _;
                let _ = write!(quoted, "\\u{{{:x}}}", c as u32);
            }
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    format!(
        "[duplicate tool output — identical to the result {messages_back} message(s) \
         earlier in this conversation; size {size} bytes, sha256 {}; \
         first copy began: {quoted}]",
        &hash[..12]
    )
}

fn tool_name(
    container: &Value,
    id_key: &str,
    tool_map: &HashMap<String, (String, String)>,
) -> String {
    if let Some(name) = container.get("name").and_then(Value::as_str)
        && !name.is_empty()
    {
        return name.to_string();
    }
    container
        .get(id_key)
        .and_then(Value::as_str)
        .and_then(|id| tool_map.get(id))
        .map_or_else(String::new, |(name, _)| name.clone())
}

/// Replace every repeat of an identical tool result with
/// a reference to its first occurrence. Walks `messages[]`
/// (chat + Claude `tool_result` blocks) else `input[]`
/// (Responses `function_call_output`); untouched when
/// nothing repeated.
#[must_use]
pub fn dedup_tool_outputs(body: &Value) -> DedupOutcome {
    let untouched = |body: &Value| DedupOutcome {
        body: body.clone(),
        changed: false,
        categories: CategoryCounts::new(),
        tokens_saved: 0,
        original_tokens: 0,
    };
    if !matches!(body, Value::Object(_)) {
        return untouched(body);
    }
    let (key, items) = match body.get("messages") {
        Some(Value::Array(items)) => ("messages", items.clone()),
        _ => match body.get("input") {
            Some(Value::Array(items)) => ("input", items.clone()),
            _ => return untouched(body),
        },
    };
    if items.is_empty() || items.iter().any(|item| !matches!(item, Value::Object(_))) {
        return untouched(body);
    }
    let tool_map = build_tool_call_map(&items);
    let mut walk = Walk {
        first: HashMap::new(),
        changed: false,
        categories: CategoryCounts::new(),
        tokens_saved: 0,
        original_tokens: 0,
    };
    let next_items: Vec<Value> = items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            if item.get("type").and_then(Value::as_str) == Some("function_call_output") {
                let name = tool_name(item, "call_id", &tool_map);
                return walk.result(item, &["output"], &name, index);
            }
            if item.get("role").and_then(Value::as_str) == Some("tool") {
                let name = tool_name(item, "tool_call_id", &tool_map);
                return walk.result(item, &["content"], &name, index);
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
            let next_blocks: Vec<Value> = blocks
                .iter()
                .map(|block| {
                    if block.get("type").and_then(Value::as_str) == Some("tool_result") {
                        let name = tool_name(block, "tool_use_id", &tool_map);
                        walk.result(block, &["text", "content"], &name, index)
                    } else {
                        block.clone()
                    }
                })
                .collect();
            item.with("content", Value::Array(next_blocks))
        })
        .collect();
    if walk.changed {
        DedupOutcome {
            body: body.with(key, Value::Array(next_items)),
            changed: true,
            categories: walk.categories,
            tokens_saved: walk.tokens_saved,
            original_tokens: walk.original_tokens,
        }
    } else {
        untouched(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn large(lines: usize) -> String {
        use std::fmt::Write as _;
        let mut out = String::new();
        for i in 0..lines {
            let _ = writeln!(
                out,
                "build step {i} completed with detailed diagnostic output line"
            );
        }
        out
    }

    fn chat_body(content: &str, repeat: usize) -> Value {
        let mut msgs = vec![Value::parse(r#"{"role":"user","content":"run twice"}"#).unwrap()];
        for _ in 0..repeat {
            msgs.push(
                Value::parse(
                    r#"{"role":"assistant","tool_calls":[{"id":"call_x","type":"function","function":{"name":"bash","arguments":"{\"command\":\"make\"}"}}]}"#,
                )
                .unwrap(),
            );
            msgs.push(Value::Object(vec![
                ("role".into(), Value::from("tool")),
                ("tool_call_id".into(), Value::from("call_x")),
                ("name".into(), Value::from("bash")),
                ("content".into(), Value::from(content)),
            ]));
        }
        Value::Object(vec![
            ("model".into(), Value::from("m")),
            ("messages".into(), Value::Array(msgs)),
        ])
    }

    fn tool_contents(body: &Value) -> Vec<String> {
        let Some(Value::Array(msgs)) = body.get("messages") else {
            return Vec::new();
        };
        msgs.iter()
            .filter(|m| m.get("role").and_then(Value::as_str) == Some("tool"))
            .filter_map(|m| m.get("content").and_then(Value::as_str).map(str::to_string))
            .collect()
    }

    #[test]
    fn folds_repeated_tool_result() {
        let content = large(60);
        let out = dedup_tool_outputs(&chat_body(&content, 2));
        assert!(out.changed);
        let contents = tool_contents(&out.body);
        assert_eq!(contents.len(), 2);
        assert_eq!(contents[0], content, "first occurrence intact");
        assert!(contents[1].contains("duplicate tool output"));
        assert!(contents[1].contains("sha256 "));
        assert!(contents[1].contains("2 message(s) earlier"));
        assert!(!contents[1].contains("build step 5 "));
        assert!(out.tokens_saved > 0);
        assert_eq!(out.categories["dedup"].count, 1);
    }

    #[test]
    fn deterministic_and_fixed_point() {
        let body = chat_body(&large(60), 3);
        let first = dedup_tool_outputs(&body);
        let second = dedup_tool_outputs(&body);
        assert_eq!(first.body.to_json_string(), second.body.to_json_string());
        assert!(!dedup_tool_outputs(&first.body).changed);
    }

    #[test]
    fn leaves_single_distinct_and_small_alone() {
        assert!(!dedup_tool_outputs(&chat_body(&large(60), 1)).changed);
        let small = "short line\n".repeat(20);
        assert!(!dedup_tool_outputs(&chat_body(&small, 2)).changed);
    }

    #[test]
    fn byte_gain_guard() {
        // Just above threshold; CJK preview inflates stub
        // past half the payload (Go fixture).
        let payload = "处理构建日志的详细信息以压缩上下文窗口".repeat(9);
        assert!(payload.len() >= MIN_SIZE && payload.len() <= MIN_SIZE + 100);
        assert!(!dedup_tool_outputs(&chat_body(&payload, 2)).changed);
    }

    #[test]
    fn skips_errors_and_protected() {
        let content = large(60);
        for name in ["read", "Read", "grep", "edit", "write", "patch"] {
            let mut body = chat_body(&content, 2);
            body = Value::parse(
                &body
                    .to_json_string()
                    .replace("\"bash\"", &format!("\"{name}\"")),
            )
            .unwrap();
            assert!(!dedup_tool_outputs(&body).changed, "protected {name}");
        }
        let body = Value::parse(
            &chat_body(&content, 2)
                .to_json_string()
                .replace("\"role\":\"tool\"", "\"role\":\"tool\",\"is_error\":true"),
        )
        .unwrap();
        assert!(!dedup_tool_outputs(&body).changed, "error results");
    }

    #[test]
    fn all_shapes_fold() {
        let content = large(60);
        let responses = Value::Object(vec![(
            "input".into(),
            Value::Array(vec![
                Value::parse(r#"{"type":"function_call","call_id":"f1","name":"shell"}"#).unwrap(),
                Value::Object(vec![
                    ("type".into(), Value::from("function_call_output")),
                    ("call_id".into(), Value::from("f1")),
                    ("output".into(), Value::from(content.as_str())),
                ]),
                Value::parse(r#"{"type":"function_call","call_id":"f2","name":"shell"}"#).unwrap(),
                Value::Object(vec![
                    ("type".into(), Value::from("function_call_output")),
                    ("call_id".into(), Value::from("f2")),
                    ("output".into(), Value::from(content.as_str())),
                ]),
            ]),
        )]);
        let out = dedup_tool_outputs(&responses);
        assert!(out.changed);
        assert_eq!(
            out.body
                .to_json_string()
                .matches("duplicate tool output")
                .count(),
            1
        );

        let claude = Value::Object(vec![(
            "messages".into(),
            Value::Array(vec![
                Value::parse(
                    r#"{"role":"assistant","content":[{"type":"tool_use","id":"tu1","name":"terminal","input":{}}]}"#,
                )
                .unwrap(),
                Value::Object(vec![
                    ("role".into(), Value::from("user")),
                    (
                        "content".into(),
                        Value::Array(vec![Value::Object(vec![
                            ("type".into(), Value::from("tool_result")),
                            ("tool_use_id".into(), Value::from("tu1")),
                            ("content".into(), Value::from(content.as_str())),
                        ])]),
                    ),
                ]),
                Value::parse(
                    r#"{"role":"assistant","content":[{"type":"tool_use","id":"tu2","name":"terminal","input":{}}]}"#,
                )
                .unwrap(),
                Value::Object(vec![
                    ("role".into(), Value::from("user")),
                    (
                        "content".into(),
                        Value::Array(vec![Value::Object(vec![
                            ("type".into(), Value::from("tool_result")),
                            ("tool_use_id".into(), Value::from("tu2")),
                            ("content".into(), Value::from(content.as_str())),
                        ])]),
                    ),
                ]),
            ]),
        )]);
        assert!(dedup_tool_outputs(&claude).changed);

        let part = || {
            Value::Array(vec![Value::Object(vec![
                ("type".into(), Value::from("text")),
                ("text".into(), Value::from(content.as_str())),
            ])])
        };
        let array_content = Value::Object(vec![(
            "messages".into(),
            Value::Array(vec![
                Value::Object(vec![
                    ("role".into(), Value::from("tool")),
                    ("tool_call_id".into(), Value::from("c1")),
                    ("name".into(), Value::from("bash")),
                    ("content".into(), part()),
                ]),
                Value::Object(vec![
                    ("role".into(), Value::from("tool")),
                    ("tool_call_id".into(), Value::from("c2")),
                    ("name".into(), Value::from("bash")),
                    ("content".into(), part()),
                ]),
            ]),
        )]);
        assert!(dedup_tool_outputs(&array_content).changed);
    }
}
