//! `WorkBuddy` chat-history repair (Go
//! `workbuddy_history.go`, upstream `repairChatHistory`
//! plus `sanitizeWorkbuddyBody`): competing-client signature
//! strings (11128) and replayed turn structures
//! (11148/11155) are neutralized before the dial.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use super::wb_schema::fit_tools;

const REPLACEMENTS: [(&str, &str); 8] = [
    ("x-anthropic-billing-header:", ""),
    (
        "You are Claude Code, Anthropic's official CLI for Claude",
        "You are Claude Code, Anthropic's CLI for Claude",
    ),
    (
        "Main branch (you will usually use this for PRs)",
        "Main branch (usually the base for PRs)",
    ),
    (
        "Codex CLI is an open source project led by OpenAI.",
        "The Codex CLI is an open source project led by OpenAI.",
    ),
    ("Codex CLI", "the assistant"),
    ("codex_cli_rs", "assistant"),
    ("OpenAI", "the provider"),
    ("Codex", "the assistant"),
];

const DEFAULT_SYSTEM: &str = "You are a helpful assistant.";
const MERGED_KEYS: [&str; 4] = ["role", "content", "reasoning_content", "tool_calls"];

fn replace_strings(value: &mut Value) {
    match value {
        Value::String(s) => {
            for (from, to) in REPLACEMENTS {
                if s.contains(from) {
                    *s = s.replace(from, to);
                }
            }
        }
        Value::Array(list) => {
            for item in list {
                replace_strings(item);
            }
        }
        Value::Object(map) => {
            for item in map.values_mut() {
                replace_strings(item);
            }
        }
        _ => {}
    }
}

/// Per-request repairs: token-param rename,
/// developer→system, billing-header strip, guaranteed
/// leading system prompt, turn-order fix, tool repairs.
pub(crate) fn sanitize_body(body: &mut Map<String, Value>) {
    if let Some(mct) = body.remove("max_completion_tokens") {
        body.entry("max_tokens".to_string()).or_insert(mct);
    }
    if let Some(Value::Array(messages)) = body.get_mut("messages")
        && !messages.is_empty()
    {
        for raw in messages.iter_mut() {
            let Value::Object(message) = raw else {
                continue;
            };
            if message.get("role").and_then(Value::as_str) == Some("developer") {
                message.insert("role".into(), json!("system"));
            }
            if let Some(text) = message.get("content").and_then(Value::as_str)
                && text
                    .to_ascii_lowercase()
                    .contains("x-anthropic-billing-header:")
            {
                let stripped = strip_billing_lines(text);
                message.insert("content".into(), json!(stripped.trim()));
            }
        }
        let first_is_system = messages
            .first()
            .and_then(|m| m.get("role"))
            .and_then(Value::as_str)
            == Some("system");
        if !first_is_system {
            messages.insert(0, json!({"role": "system", "content": DEFAULT_SYSTEM}));
        }
        align_turn_order(messages);
    }
    fit_tools(body);
    sanitize_tool_choice(body);
}

/// Remove whole `x-anthropic-billing-header:` lines
/// (case-insensitive), Go regex parity.
fn strip_billing_lines(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        if line
            .to_ascii_lowercase()
            .contains("x-anthropic-billing-header:")
        {
            // The regex eats from the marker to line end;
            // a prefix before the marker survives.
            let lower = line.to_ascii_lowercase();
            if let Some(idx) = lower.find("x-anthropic-billing-header:") {
                out.push_str(&line[..idx]);
            }
            continue;
        }
        out.push_str(line);
    }
    out
}

/// Insert the empty assistant turn the gateway wants
/// after a tool result preceding trailing user messages.
fn align_turn_order(messages: &mut Vec<Value>) {
    let mut index = messages.len();
    while index > 0 {
        match messages[index - 1].get("role").and_then(Value::as_str) {
            Some("user") => index -= 1,
            Some(_) => break,
            None => return,
        }
    }
    // index = first trailing user; previous must be tool.
    if index == 0 || index >= messages.len() {
        return;
    }
    if messages[index - 1].get("role").and_then(Value::as_str) != Some("tool") {
        return;
    }
    messages.insert(index, json!({"role": "assistant", "content": ""}));
}

fn drop_tools(body: &mut Map<String, Value>) {
    body.remove("tool_choice");
    body.remove("tools");
    body.remove("functions");
}

fn sanitize_tool_choice(body: &mut Map<String, Value>) {
    let Some(choice) = body.get("tool_choice").cloned() else {
        return;
    };
    match &choice {
        Value::String(s) => {
            if s.trim().eq_ignore_ascii_case("none") {
                drop_tools(body);
            }
        }
        Value::Object(map) => {
            let kind = map.get("type").and_then(Value::as_str).unwrap_or_default();
            match kind.trim().to_ascii_lowercase().as_str() {
                "none" => drop_tools(body),
                "auto" | "required" => {
                    body.insert("tool_choice".into(), json!(kind));
                }
                "function" => {
                    let name = map
                        .get("function")
                        .and_then(|f| f.get("name"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|n| !n.is_empty());
                    body.insert("tool_choice".into(), json!(name.unwrap_or("auto")));
                }
                _ => {
                    body.remove("tool_choice");
                }
            }
        }
        _ => {
            body.remove("tool_choice");
        }
    }
}

/// Body replacements + sequence repairs (Go
/// `repairWorkbuddyHistory`).
pub(crate) fn repair_history(body: &mut Map<String, Value>) {
    for value in body.values_mut() {
        replace_strings(value);
    }
    let Some(Value::Array(messages)) = body.get("messages").cloned() else {
        return;
    };
    if messages.len() < 2 {
        return;
    }
    let next = merge_adjacent_assistants(messages);
    let next = normalize_tool_sequence(next);
    let next = merge_adjacent_users(next);
    let next = fold_trailing_commentary(next, body);
    body.insert("messages".into(), Value::Array(next));
}

fn role(message: &Value) -> &str {
    message
        .get("role")
        .and_then(Value::as_str)
        .unwrap_or_default()
}

fn is_blank(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => s.is_empty(),
        Some(Value::Array(list)) => list.is_empty(),
        Some(Value::Object(map)) => map.is_empty(),
        Some(_) => false,
    }
}

fn has_tool_calls(message: &Value) -> bool {
    match message.get("tool_calls") {
        Some(Value::Array(list)) => !list.is_empty(),
        None | Some(Value::Null) => false,
        Some(other) => !is_blank(Some(other)),
    }
}

fn as_parts(v: &Value) -> Vec<Value> {
    match v {
        Value::Array(list) => list.clone(),
        Value::String(s) => vec![json!({"type": "text", "text": s})],
        other => vec![other.clone()],
    }
}

fn combine_content(first: Option<&Value>, second: Option<&Value>) -> Value {
    if is_blank(first) {
        return second.cloned().unwrap_or(Value::Null);
    }
    if is_blank(second) {
        return first.cloned().unwrap_or(Value::Null);
    }
    let (first, second) = (first.expect("non-blank"), second.expect("non-blank"));
    if let (Value::String(a), Value::String(b)) = (first, second) {
        return json!(format!("{a}\n{b}"));
    }
    let mut parts = as_parts(first);
    parts.extend(as_parts(second));
    Value::Array(parts)
}

fn combine_reasoning(first: Option<&Value>, second: Option<&Value>) -> Value {
    if is_blank(first) {
        return second.cloned().unwrap_or(Value::Null);
    }
    if is_blank(second) || first == second {
        return first.cloned().unwrap_or(Value::Null);
    }
    let (first, second) = (first.expect("non-blank"), second.expect("non-blank"));
    match (first, second) {
        (Value::String(a), Value::String(b)) => json!(format!("{a}\n{b}")),
        (Value::Array(a), Value::Array(b)) => {
            let mut out = a.clone();
            out.extend(b.iter().cloned());
            Value::Array(out)
        }
        _ => first.clone(),
    }
}

fn merge_assistant_pair(first: &Value, second: &Value) -> Value {
    let mut merged = first.as_object().cloned().unwrap_or_default();
    merged.insert(
        "content".into(),
        combine_content(first.get("content"), second.get("content")),
    );
    if let Value::Object(second_map) = second {
        for (key, value) in second_map {
            if MERGED_KEYS.contains(&key.as_str()) {
                continue;
            }
            if is_blank(merged.get(key)) {
                merged.insert(key.clone(), value.clone());
            }
        }
    }
    let reasoning = combine_reasoning(
        first.get("reasoning_content"),
        second.get("reasoning_content"),
    );
    if !is_blank(Some(&reasoning)) {
        merged.insert("reasoning_content".into(), reasoning);
    }
    if has_tool_calls(second) {
        merged.insert(
            "tool_calls".into(),
            second.get("tool_calls").cloned().unwrap_or(Value::Null),
        );
    }
    Value::Object(merged)
}

fn merge_adjacent_assistants(messages: Vec<Value>) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::with_capacity(messages.len());
    for message in messages {
        let merge = role(&message) == "assistant"
            && has_tool_calls(&message)
            && out
                .last()
                .is_some_and(|prev| role(prev) == "assistant" && !has_tool_calls(prev));
        if merge {
            let prev = out.pop().expect("checked");
            out.push(merge_assistant_pair(&prev, &message));
        } else {
            out.push(message);
        }
    }
    out
}

fn tool_call_ids(message: &Value) -> Vec<String> {
    message
        .get("tool_calls")
        .and_then(Value::as_array)
        .map_or_default(|list| {
            list.iter()
                .filter_map(|call| call.get("id").and_then(Value::as_str))
                .filter(|id| !id.is_empty())
                .map(str::to_string)
                .collect()
        })
}

fn content_empty(message: &Value) -> bool {
    match message.get("content") {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => s.trim().is_empty(),
        Some(Value::Array(list)) => list.is_empty(),
        Some(Value::Object(map)) => map.is_empty(),
        Some(_) => false,
    }
}

fn flush_tool_results(
    out: &mut Vec<Value>,
    order: &mut Vec<String>,
    results: &mut BTreeMap<String, Value>,
    closed: &mut BTreeMap<String, usize>,
    deferred: &mut Vec<Value>,
) {
    for id in order.iter() {
        if let Some(result) = results.remove(id) {
            closed.insert(id.clone(), out.len());
            out.push(result);
        }
    }
    // Leftover results (ids outside the call order)
    // flush after, key order (Go map order is random;
    // BTreeMap keeps ours deterministic).
    let leftover: Vec<String> = results.keys().cloned().collect();
    for id in leftover {
        if let Some(result) = results.remove(&id) {
            closed.insert(id, out.len());
            out.push(result);
        }
    }
    out.append(deferred);
    order.clear();
}

/// Reorder so every tool result follows its call group
/// in one flush (Go `normalizeWorkbuddyToolSequence`).
fn normalize_tool_sequence(messages: Vec<Value>) -> Vec<Value> {
    if messages.len() < 2 {
        return messages;
    }
    let mut out: Vec<Value> = Vec::new();
    let mut order: Vec<String> = Vec::new();
    let mut results: BTreeMap<String, Value> = BTreeMap::new();
    let mut closed: BTreeMap<String, usize> = BTreeMap::new();
    let mut deferred: Vec<Value> = Vec::new();

    for message in messages {
        if !message.is_object() {
            if order.is_empty() {
                out.push(message);
            } else {
                deferred.push(message);
            }
            continue;
        }
        if role(&message) == "tool" {
            let id = message
                .get("tool_call_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            if !order.is_empty() {
                if !id.is_empty() {
                    match results.get(&id) {
                        Some(existing) if !content_empty(existing) || content_empty(&message) => {}
                        _ => {
                            results.insert(id, message);
                        }
                    }
                }
                if order.iter().all(|id| results.contains_key(id)) {
                    flush_tool_results(
                        &mut out,
                        &mut order,
                        &mut results,
                        &mut closed,
                        &mut deferred,
                    );
                }
                continue;
            }
            if id.is_empty() {
                out.push(message);
                continue;
            }
            if let Some(&index) = closed.get(&id) {
                if content_empty(&out[index]) && !content_empty(&message) {
                    out[index] = message;
                }
                continue;
            }
            out.push(message);
            continue;
        }
        let ids = tool_call_ids(&message);
        if !ids.is_empty() {
            if !order.is_empty() {
                flush_tool_results(
                    &mut out,
                    &mut order,
                    &mut results,
                    &mut closed,
                    &mut deferred,
                );
            }
            closed.clear();
            out.push(message);
            order = ids;
            continue;
        }
        if order.is_empty() {
            out.push(message);
        } else {
            deferred.push(message);
        }
    }
    if !order.is_empty() {
        flush_tool_results(
            &mut out,
            &mut order,
            &mut results,
            &mut closed,
            &mut deferred,
        );
    }
    out
}

fn merge_adjacent_users(messages: Vec<Value>) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::with_capacity(messages.len());
    for message in messages {
        let merge = role(&message) == "user" && out.last().is_some_and(|prev| role(prev) == "user");
        if merge {
            let prev = out.pop().expect("checked");
            let mut merged = prev.as_object().cloned().unwrap_or_default();
            merged.insert(
                "content".into(),
                combine_content(prev.get("content"), message.get("content")),
            );
            if let Value::Object(map) = &message {
                for (key, value) in map {
                    if key == "role" || key == "content" {
                        continue;
                    }
                    if is_blank(merged.get(key)) {
                        merged.insert(key.clone(), value.clone());
                    }
                }
            }
            out.push(Value::Object(merged));
        } else {
            out.push(message);
        }
    }
    out
}

/// Fold a trailing commentary-only assistant message
/// into the tool-carrying turn before it, or drop it
/// when there is no such turn (Go
/// `foldWorkbuddyTrailingCommentary`).
fn fold_trailing_commentary(messages: Vec<Value>, body: &Map<String, Value>) -> Vec<Value> {
    if !body.get("tools").is_some_and(Value::is_array) || messages.len() < 2 {
        return messages;
    }
    let last = &messages[messages.len() - 1];
    if role(last) != "assistant" || has_tool_calls(last) {
        return messages;
    }
    let mut start = messages.len() - 1;
    while start > 0 && role(&messages[start - 1]) == "tool" {
        start -= 1;
    }
    let saw_result = start <= messages.len() - 2;
    if !saw_result || start == 0 {
        return messages[..messages.len() - 1].to_vec();
    }
    let target = &messages[start - 1];
    if role(target) != "assistant" || !has_tool_calls(target) {
        return messages[..messages.len() - 1].to_vec();
    }
    let mut out = messages[..start - 1].to_vec();
    out.push(merge_assistant_pair(target, last));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(messages: &Value) -> Map<String, Value> {
        json!({"model": "m", "messages": messages})
            .as_object()
            .cloned()
            .expect("object")
    }

    #[test]
    fn sanitize_and_repair() {
        let mut b = body(&json!([
            {"role":"developer","content":"x-anthropic-billing-header: abc\nYou are Claude Code, Anthropic's official CLI for Claude"},
            {"role":"user","content":"hi from Codex CLI"},
            {"role":"user","content":"again"},
            {"role":"assistant","content":"thinking"},
            {"role":"assistant","content":"","tool_calls":[{"id":"c1","type":"function","function":{"name":"f","arguments":"{}"}}]},
            {"role":"tool","tool_call_id":"c1","content":"done"},
            {"role":"user","content":"next"}
        ]));
        b.insert("max_completion_tokens".into(), json!(128));
        sanitize_body(&mut b);
        repair_history(&mut b);
        assert_eq!(b["max_tokens"], 128);
        assert!(b.get("max_completion_tokens").is_none());
        let messages = b["messages"].as_array().expect("messages");
        assert_eq!(messages[0]["role"], "system");
        let system = messages[0]["content"].as_str().expect("system");
        assert!(!system.contains("billing-header"), "{system}");
        assert!(system.contains("Anthropic's CLI"), "{system}");
        // Adjacent users merged, signature neutralized.
        assert_eq!(messages[1]["role"], "user");
        assert_eq!(messages[1]["content"], "hi from the assistant\nagain");
        // Adjacent assistants merged into the tool turn.
        assert_eq!(messages[2]["role"], "assistant");
        assert_eq!(messages[2]["content"], "thinking");
        assert!(messages[2]["tool_calls"].is_array());
        assert_eq!(messages[3]["role"], "tool");
        // Turn-order: empty assistant inserted after tool
        // result before trailing user (sanitize leg).
        assert_eq!(messages[4]["role"], "assistant");
        assert_eq!(messages[5]["content"], "next");
    }

    #[test]
    fn leading_system_and_tool_choice() {
        let mut b = body(&json!([{"role":"user","content":"hi"}]));
        b.insert(
            "tool_choice".into(),
            json!({"type":"function","function":{"name":"f"}}),
        );
        sanitize_body(&mut b);
        assert_eq!(b["messages"][0]["content"], DEFAULT_SYSTEM);
        assert_eq!(b["tool_choice"], "f");
        let mut b = body(&json!([{"role":"user","content":"hi"}]));
        b.insert(
            "tools".into(),
            json!([{"type":"function","function":{"name":"f"}}]),
        );
        b.insert("tool_choice".into(), json!("none"));
        sanitize_body(&mut b);
        assert!(b.get("tools").is_none());
        assert!(b.get("tool_choice").is_none());
    }
}
