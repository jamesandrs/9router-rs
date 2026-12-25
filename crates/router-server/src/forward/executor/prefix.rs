//! Custom-prompt prefix injection across wire shapes.

use router_translator::value::Value;

use super::body::message;

/// Custom-prompt prefix injection (Go tokensaver
/// `InjectPrefixSystemPrompt`): dispatch on wire shape —
/// Claude-native or a top-level `system` field takes the
/// Anthropic slot (string merged, block array prepended,
/// absent set); `instructions`/`input[]` takes the Responses
/// slot (instructions string merged, else first typed
/// system/developer item gets an `input_text` block prepended
/// with bare-string content upgraded, else a new system item);
/// else chat `messages[]` first system/developer string turn
/// merged or a new system turn prepended. Already-present
/// text is a no-op. Returns `(body, injected)`.
#[must_use]
#[allow(clippy::too_many_lines)] // wire-shape dispatch mirrors Go slots
pub fn inject_prefix_system(body: &Value, text: &str, claude_native: bool) -> (Value, bool) {
    if text.trim().is_empty() || !matches!(body, Value::Object(_)) {
        return (body.clone(), false);
    }
    if claude_native || body.get("system").is_some() {
        return match body.get("system").cloned() {
            Some(Value::String(current)) => match join_prefix(&current, text) {
                Some(merged) => (body.with("system", Value::from(merged.as_str())), true),
                None => (body.clone(), false),
            },
            Some(Value::Array(blocks)) => {
                let carried = blocks.iter().any(|block| {
                    block
                        .get("text")
                        .and_then(Value::as_str)
                        .is_some_and(|t| t.contains(text))
                });
                if carried {
                    return (body.clone(), false);
                }
                let mut next = vec![Value::Object(vec![
                    ("type".to_string(), Value::from("text")),
                    ("text".to_string(), Value::from(text)),
                ])];
                next.extend(blocks);
                (body.with("system", Value::Array(next)), true)
            }
            None | Some(Value::Null | Value::Undefined) => {
                (body.with("system", Value::from(text)), true)
            }
            Some(_) => (body.clone(), false),
        };
    }
    let input_is_array = matches!(body.get("input"), Some(Value::Array(_)));
    if body.get("instructions").is_some() || input_is_array {
        if let Some(Value::String(current)) = body.get("instructions").cloned() {
            return match join_prefix(&current, text) {
                Some(merged) => (
                    body.with("instructions", Value::from(merged.as_str())),
                    true,
                ),
                None => (body.clone(), false),
            };
        }
        let Some(Value::Array(items)) = body.get("input").cloned() else {
            return (body.clone(), false);
        };
        let mut items = items;
        for item in &mut items {
            let typed_message = item.get("type").and_then(Value::as_str) == Some("message");
            let role = item.get("role").and_then(Value::as_str).unwrap_or("");
            if typed_message && matches!(role, "system" | "developer") {
                if responses_content_has_prompt(item.get("content"), text) {
                    return (body.clone(), false);
                }
                let block = input_text_block(text);
                let content = match item.get("content").cloned() {
                    Some(Value::String(current)) => {
                        Value::Array(vec![block, input_text_block(&current)])
                    }
                    Some(Value::Array(blocks)) => {
                        let mut next = vec![block];
                        next.extend(blocks);
                        Value::Array(next)
                    }
                    _ => Value::Array(vec![block]),
                };
                *item = item.with("content", content);
                return (body.with("input", Value::Array(items)), true);
            }
        }
        items.insert(
            0,
            Value::Object(vec![
                ("type".to_string(), Value::from("message")),
                ("role".to_string(), Value::from("system")),
                (
                    "content".to_string(),
                    Value::Array(vec![input_text_block(text)]),
                ),
            ]),
        );
        return (body.with("input", Value::Array(items)), true);
    }
    let Some(Value::Array(messages)) = body.get("messages").cloned() else {
        return (body.clone(), false);
    };
    let mut messages = messages;
    for msg in &mut messages {
        let role = msg.get("role").and_then(Value::as_str).unwrap_or("");
        if matches!(role, "system" | "developer")
            && let Some(current) = msg
                .get("content")
                .and_then(Value::as_str)
                .map(str::to_string)
        {
            return match join_prefix(&current, text) {
                Some(merged) => {
                    *msg = msg.with("content", Value::from(merged.as_str()));
                    (body.with("messages", Value::Array(messages)), true)
                }
                None => (body.clone(), false),
            };
        }
    }
    messages.insert(0, message("system", text));
    (body.with("messages", Value::Array(messages)), true)
}

fn input_text_block(text: &str) -> Value {
    Value::Object(vec![
        ("type".to_string(), Value::from("input_text")),
        ("text".to_string(), Value::from(text)),
    ])
}

/// Go `hasPrompt`: exact or `\n\n`-segment equality, not
/// substring (Responses slot only).
fn responses_content_has_prompt(content: Option<&Value>, text: &str) -> bool {
    fn has_prompt(haystack: &str, prompt: &str) -> bool {
        !haystack.is_empty()
            && !prompt.is_empty()
            && haystack.split("\n\n").any(|segment| segment == prompt)
    }
    match content {
        Some(Value::String(current)) => has_prompt(current, text),
        Some(Value::Array(blocks)) => blocks.iter().any(|block| {
            block
                .get("text")
                .and_then(Value::as_str)
                .is_some_and(|t| has_prompt(t, text))
        }),
        _ => false,
    }
}

fn join_prefix(current: &str, text: &str) -> Option<String> {
    if current.contains(text) {
        return None;
    }
    if current.is_empty() {
        Some(text.to_string())
    } else {
        Some(format!("{text}\n\n{current}"))
    }
}
