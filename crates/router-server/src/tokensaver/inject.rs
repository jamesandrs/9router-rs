use router_translator::value::Value;

// ---------- injection (Go InjectSystemPrompt{,Claude}) ----------

/// Go `hasPrompt`: whole-string or `\n\n`-segment equality,
/// never substring.
fn has_prompt(haystack: &str, prompt: &str) -> bool {
    !haystack.is_empty()
        && !prompt.is_empty()
        && haystack.split("\n\n").any(|segment| segment == prompt)
}

fn text_block(kind: &str, text: &str) -> Value {
    Value::Object(vec![
        ("type".to_string(), Value::from(kind)),
        ("text".to_string(), Value::from(text)),
    ])
}

fn blocks_carry(blocks: &[Value], prompt: &str) -> bool {
    blocks.iter().any(|block| match block {
        Value::String(text) => has_prompt(text, prompt),
        _ => block
            .get("text")
            .and_then(Value::as_str)
            .is_some_and(|text| has_prompt(text, prompt)),
    })
}

/// Go `InjectSystemPrompt`: dispatch `instructions` string >
/// chat `messages[]` > Responses `input[]`. Appends to the
/// first system/developer turn (string merged, block array
/// extended, other content replaced) or prepends one.
/// Idempotent when the prompt is already present (whole-string
/// or `\n\n`-segment equality). Returns `(body, injected)`;
/// member order is preserved (Go re-marshals sorted, which
/// the upstream parsers do not observe).
#[must_use]
pub fn inject_system_prompt(body: &Value, prompt: &str) -> (Value, bool) {
    if !matches!(body, Value::Object(_)) {
        return (body.clone(), false);
    }
    if let Some(Value::String(instructions)) = body.get("instructions") {
        if has_prompt(instructions, prompt) {
            return (body.clone(), false);
        }
        let merged = if instructions.is_empty() {
            prompt.to_string()
        } else {
            format!("{instructions}\n\n{prompt}")
        };
        return (body.with("instructions", Value::from(merged)), true);
    }
    if let Some(Value::Array(messages)) = body.get("messages") {
        return inject_chat(body, messages, prompt);
    }
    if let Some(Value::Array(items)) = body.get("input") {
        return inject_responses(body, items, prompt);
    }
    (body.clone(), false)
}

fn inject_chat(body: &Value, messages: &[Value], prompt: &str) -> (Value, bool) {
    let mut messages = messages.to_vec();
    for msg in &mut messages {
        let role = msg.get("role").and_then(Value::as_str).unwrap_or("");
        if !matches!(role, "system" | "developer") {
            continue;
        }
        let content = match msg.get("content").cloned() {
            Some(Value::String(current)) => {
                if has_prompt(&current, prompt) {
                    return (body.clone(), false);
                }
                let merged = if current.is_empty() {
                    prompt.to_string()
                } else {
                    format!("{current}\n\n{prompt}")
                };
                Value::from(merged)
            }
            Some(Value::Array(blocks)) => {
                if blocks_carry(&blocks, prompt) {
                    return (body.clone(), false);
                }
                let mut next = blocks;
                next.push(text_block("text", prompt));
                Value::Array(next)
            }
            _ => Value::from(prompt),
        };
        *msg = msg.with("content", content);
        return (body.with("messages", Value::Array(messages)), true);
    }
    messages.insert(
        0,
        Value::Object(vec![
            ("role".to_string(), Value::from("system")),
            ("content".to_string(), Value::from(prompt)),
        ]),
    );
    (body.with("messages", Value::Array(messages)), true)
}

fn inject_responses(body: &Value, items: &[Value], prompt: &str) -> (Value, bool) {
    let mut items = items.to_vec();
    for item in &mut items {
        // Only typed message items carry the Responses item
        // contract; a bare Chat turn is never adopted.
        if item.get("type").and_then(Value::as_str) != Some("message") {
            continue;
        }
        let role = item.get("role").and_then(Value::as_str).unwrap_or("");
        if !matches!(role, "system" | "developer") {
            continue;
        }
        let carried = match item.get("content") {
            Some(Value::String(current)) => has_prompt(current, prompt),
            Some(Value::Array(blocks)) => blocks.iter().any(|block| {
                block
                    .get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|text| has_prompt(text, prompt))
            }),
            _ => false,
        };
        if carried {
            return (body.clone(), false);
        }
        let block = text_block("input_text", prompt);
        let content = match item.get("content").cloned() {
            Some(Value::String(current)) => {
                Value::Array(vec![text_block("input_text", &current), block])
            }
            Some(Value::Array(blocks)) => {
                let mut next = blocks;
                next.push(block);
                Value::Array(next)
            }
            _ => Value::Array(vec![block]),
        };
        *item = item.with("content", content);
        return (body.with("input", Value::Array(items)), true);
    }
    items.insert(
        0,
        Value::Object(vec![
            ("type".to_string(), Value::from("message")),
            ("role".to_string(), Value::from("system")),
            (
                "content".to_string(),
                Value::Array(vec![text_block("input_text", prompt)]),
            ),
        ]),
    );
    (body.with("input", Value::Array(items)), true)
}

/// Go `InjectSystemPromptClaude`: top-level `system` slot.
/// String merged; block array gets the prompt inserted before
/// the last `cache_control` block so the cache breakpoint
/// stays last, and never above a Claude Code identity block
/// at the insertion index (`OAuth` nodes 429 when `system[0]`
/// is not the identity line); absent/null sets the string;
/// any other type is left alone.
#[must_use]
pub fn inject_system_prompt_claude(body: &Value, prompt: &str) -> (Value, bool) {
    if !matches!(body, Value::Object(_)) {
        return (body.clone(), false);
    }
    match body.get("system").cloned() {
        Some(Value::String(current)) => {
            if has_prompt(&current, prompt) {
                return (body.clone(), false);
            }
            let merged = if current.is_empty() {
                prompt.to_string()
            } else {
                format!("{current}\n\n{prompt}")
            };
            (body.with("system", Value::from(merged)), true)
        }
        Some(Value::Array(blocks)) => {
            let mut last_cache: Option<usize> = None;
            for (index, block) in blocks.iter().enumerate() {
                if block
                    .get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|text| has_prompt(text, prompt))
                {
                    return (body.clone(), false);
                }
                if block
                    .get("cache_control")
                    .is_some_and(|v| *v != Value::Null)
                {
                    last_cache = Some(index);
                }
            }
            let mut insert_at = last_cache.unwrap_or(blocks.len());
            if insert_at < blocks.len()
                && blocks[insert_at]
                    .get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|text| text.starts_with("You are Claude Code"))
            {
                insert_at += 1;
            }
            let mut next = blocks;
            next.insert(insert_at, text_block("text", prompt));
            (body.with("system", Value::Array(next)), true)
        }
        None | Some(Value::Null) => (body.with("system", Value::from(prompt)), true),
        Some(_) => (body.clone(), false),
    }
}
