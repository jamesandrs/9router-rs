use super::content::{
    blocks_to_text, document_to_open_ai, empty_tool_input, image_to_open_ai, text_part,
    tool_result_content,
};
use crate::json::value::Value;
use crate::responses::{
    as_str, coalesce, get, is_arr, is_obj, items, js_stringify, js_template, js_trim, mem, obj,
    str_or, str_val, with,
};

/// Go `DropArgumentlessToolCalls` @82f140b, converted lane: a
/// bare `tool_use` drops only when another call to the same
/// tool in this conversation carries arguments (a tool only
/// ever called bare survives); its paired `tool_result` /
/// `web_search_tool_result` drops with it, never orphaned.
pub(super) fn drop_argumentless(messages: Vec<Value>) -> Vec<Value> {
    use std::collections::HashSet;
    let mut with_args: HashSet<String> = HashSet::new();
    for m in &messages {
        for b in items(&get(m, "content")) {
            if str_or(&get(&b, "type"), "") == "tool_use" {
                let name = str_or(&get(&b, "name"), "").to_string();
                let name = name.as_str();
                if !name.is_empty() && !empty_tool_input(&get(&b, "input")) {
                    with_args.insert(name.to_string());
                }
            }
        }
    }
    if with_args.is_empty() {
        return messages;
    }
    let mut dropped: HashSet<String> = HashSet::new();
    for m in &messages {
        for b in items(&get(m, "content")) {
            if str_or(&get(&b, "type"), "") == "tool_use"
                && with_args.contains(str_or(&get(&b, "name"), ""))
                && empty_tool_input(&get(&b, "input"))
            {
                let id = str_or(&get(&b, "id"), "").to_string();
                let id = id.as_str();
                if !id.is_empty() {
                    dropped.insert(id.to_string());
                }
            }
        }
    }
    messages
        .into_iter()
        .map(|m| {
            let content = get(&m, "content");
            if !is_arr(&content) {
                return m;
            }
            let kept: Vec<Value> = items(&content)
                .into_iter()
                .filter(|b| {
                    let ty = str_or(&get(b, "type"), "").to_string();
                    let ty = ty.as_str();
                    if ty == "tool_use"
                        && with_args.contains(str_or(&get(b, "name"), ""))
                        && empty_tool_input(&get(b, "input"))
                    {
                        return false;
                    }
                    if (ty == "tool_result" || ty == "web_search_tool_result")
                        && dropped.contains(str_or(&get(b, "tool_use_id"), ""))
                    {
                        return false;
                    }
                    true
                })
                .collect();
            with(&m, "content", Value::Array(kept))
        })
        .collect()
}

/// Go `EnsureToolCallIDs` + `fixMissingToolResponsesOpenAI`
/// @82f140b, run on the converted `OpenAI` history: an id-less
/// assistant call mints `call_<seq>_<k>` (`seq` counts assistant
/// turns carrying calls), an id-less tool result pairs with the
/// oldest pending call or mints `call_tool_<i>` (`i` = message
/// index, system turn included), and every call left without a
/// result in the contiguous tool block after its turn gets a
/// `[No response received]` result inserted at that block's end
/// — a result arriving after a non-tool turn does not count.
pub(super) fn repair_tool_history(messages: Vec<Value>) -> Vec<Value> {
    use std::collections::HashSet;
    let mut messages = messages;
    let mut pending: Vec<String> = Vec::new();
    let mut tool_seq = 0_usize;
    for (i, msg) in messages.iter_mut().enumerate() {
        let role = str_or(&get(msg, "role"), "").to_string();
        let calls = items(&get(msg, "tool_calls"));
        if role == "assistant" && !calls.is_empty() {
            let mut fixed: Vec<Value> = Vec::new();
            for (k, tc) in calls.into_iter().enumerate() {
                let mut id = str_or(&get(&tc, "id"), "").to_string();
                let tc = if id.is_empty() {
                    id = format!("call_{tool_seq}_{k}");
                    with(&tc, "id", str_val(&id))
                } else {
                    tc
                };
                pending.push(id);
                fixed.push(tc);
            }
            *msg = with(msg, "tool_calls", Value::Array(fixed));
            tool_seq += 1;
        } else if role == "tool" {
            let id = str_or(&get(msg, "tool_call_id"), "").to_string();
            if id.is_empty() {
                let minted = if pending.is_empty() {
                    format!("call_tool_{i}")
                } else {
                    pending.remove(0)
                };
                *msg = with(msg, "tool_call_id", str_val(&minted));
            } else if let Some(pos) = pending.iter().position(|p| p == &id) {
                pending.remove(pos);
            }
        }
    }
    let mut result = messages;
    let mut i = 0;
    while i < result.len() {
        let calls = if str_or(&get(&result[i], "role"), "") == "assistant" {
            items(&get(&result[i], "tool_calls"))
        } else {
            Vec::new()
        };
        if !calls.is_empty() {
            let mut responded: HashSet<String> = HashSet::new();
            let mut insert = i + 1;
            for m in &result[i + 1..] {
                let tid = str_or(&get(m, "tool_call_id"), "").to_string();
                if str_or(&get(m, "role"), "") == "tool" && !tid.is_empty() {
                    responded.insert(tid);
                    insert += 1;
                } else {
                    break;
                }
            }
            let missing: Vec<Value> = calls
                .iter()
                .map(|tc| str_or(&get(tc, "id"), "").to_string())
                .filter(|id| !responded.contains(id))
                .map(|id| {
                    obj(vec![
                        mem("role", str_val("tool")),
                        mem("tool_call_id", str_val(&id)),
                        mem("content", str_val("[No response received]")),
                    ])
                })
                .collect();
            if !missing.is_empty() {
                let n = missing.len();
                let tail: Vec<Value> = result.drain(insert..).collect();
                result.extend(missing);
                result.extend(tail);
                i = insert + n - 1;
            }
        }
        i += 1;
    }
    result
}

fn content_text(content: &Value) -> String {
    if let Some(s) = as_str(content) {
        return s.to_string();
    }
    if is_arr(content) {
        return blocks_to_text(&items(content));
    }
    String::new()
}

fn convert_assistant(content: &Value) -> Vec<Value> {
    if let Some(s) = as_str(content) {
        return vec![obj(vec![
            mem("role", str_val("assistant")),
            mem("content", str_val(s)),
        ])];
    }
    let blocks = if is_arr(content) {
        items(content)
    } else {
        Vec::new()
    };
    let mut parts: Vec<Value> = Vec::new();
    let mut reasoning_parts: Vec<String> = Vec::new();
    let mut tool_calls: Vec<Value> = Vec::new();
    for b in &blocks {
        if !is_obj(b) {
            continue;
        }
        match str_or(&get(b, "type"), "") {
            "text" => parts.push(text_part(str_or(&get(b, "text"), ""))),
            "image" => {
                let img = image_to_open_ai(b);
                if img != Value::Null {
                    parts.push(img);
                }
            }
            "document" => {
                let doc = document_to_open_ai(b);
                if doc != Value::Null {
                    parts.push(doc);
                }
            }
            "thinking" => {
                if let Some(t) = as_str(&get(b, "thinking"))
                    && !t.is_empty()
                {
                    reasoning_parts.push(t.to_string());
                }
            }
            "tool_use" => {
                let input = coalesce(get(b, "input"), obj(Vec::new()));
                tool_calls.push(obj(vec![
                    mem("id", get(b, "id")),
                    mem("type", str_val("function")),
                    mem(
                        "function",
                        obj(vec![
                            mem("name", get(b, "name")),
                            mem("arguments", str_val(&js_stringify(&input))),
                        ]),
                    ),
                ]));
            }
            _ => {}
        }
    }
    let reasoning = reasoning_parts.join("\n");
    let text_only = parts.iter().all(|p| str_or(&get(p, "type"), "") == "text");
    let joined = parts
        .iter()
        .filter(|p| str_or(&get(p, "type"), "") == "text")
        .map(|p| str_or(&get(p, "text"), "").to_string())
        .collect::<Vec<_>>()
        .join("\n");
    if !tool_calls.is_empty() {
        let c = if joined.is_empty() {
            Value::Null
        } else {
            str_val(&joined)
        };
        let mut msg = obj(vec![mem("role", str_val("assistant")), mem("content", c)]);
        if !reasoning.is_empty() {
            msg = with(&msg, "reasoning_content", str_val(&reasoning));
        }
        msg = with(&msg, "tool_calls", Value::Array(tool_calls));
        return vec![msg];
    }
    // Go drops assistant turns whose blocks convert to
    // nothing (e.g. a lone url document).
    if parts.is_empty() && reasoning.is_empty() {
        return Vec::new();
    }
    let content = if text_only {
        if joined.is_empty() {
            Value::Null
        } else {
            str_val(&joined)
        }
    } else {
        Value::Array(parts)
    };
    let mut msg = obj(vec![
        mem("role", str_val("assistant")),
        mem("content", content),
    ]);
    if !reasoning.is_empty() {
        msg = with(&msg, "reasoning_content", str_val(&reasoning));
    }
    vec![msg]
}

fn convert_user(content: &Value) -> Vec<Value> {
    // Go `convertClaudeMessage`: parts keep document
    // order; text-only collapses to a `\n`-joined string,
    // any media part keeps the array. Tool-result images
    // lift into the following user turn behind a
    // `[Image from tool result <id>]` marker (JS
    // `claude-to-openai.js:241` same).
    let blocks: Vec<Value> = if let Some(s) = as_str(content) {
        vec![obj(vec![
            mem("type", str_val("text")),
            mem("text", str_val(s)),
        ])]
    } else if is_arr(content) {
        items(content)
    } else if is_obj(content) {
        vec![content.clone()]
    } else {
        Vec::new()
    };
    let mut parts: Vec<Value> = Vec::new();
    let mut tool_results: Vec<Value> = Vec::new();
    for b in &blocks {
        if !is_obj(b) {
            continue;
        }
        match str_or(&get(b, "type"), "") {
            "text" => parts.push(text_part(str_or(&get(b, "text"), ""))),
            "image" => {
                let img = image_to_open_ai(b);
                if img != Value::Null {
                    parts.push(img);
                }
            }
            "document" => {
                let doc = document_to_open_ai(b);
                if doc != Value::Null {
                    parts.push(doc);
                }
            }
            "tool_result" => {
                let (out, images) = tool_result_content(&get(b, "content"));
                tool_results.push(obj(vec![
                    mem("role", str_val("tool")),
                    mem("tool_call_id", get(b, "tool_use_id")),
                    mem(
                        "content",
                        if out.is_empty() {
                            Value::Null
                        } else {
                            str_val(&out)
                        },
                    ),
                ]));
                if !images.is_empty() {
                    parts.push(obj(vec![
                        mem("type", str_val("text")),
                        mem(
                            "text",
                            str_val(&format!(
                                "[Image from tool result {}]",
                                js_template(&get(b, "tool_use_id"))
                            )),
                        ),
                    ]));
                    parts.extend(images);
                }
            }
            _ => {}
        }
    }
    let collapse = |parts: Vec<Value>| -> Value {
        if parts.iter().all(|p| str_or(&get(p, "type"), "") == "text") {
            let texts: Vec<String> = parts
                .iter()
                .map(|p| str_or(&get(p, "text"), "").to_string())
                .collect();
            str_val(&texts.join("\n"))
        } else {
            Value::Array(parts)
        }
    };
    if !tool_results.is_empty() {
        let mut result = tool_results;
        if !parts.is_empty() {
            result.push(obj(vec![
                mem("role", str_val("user")),
                mem("content", collapse(parts)),
            ]));
        }
        return result;
    }
    if parts.is_empty() {
        return Vec::new();
    }
    let collapsed = collapse(parts);
    // Go drops empty user turns instead of forwarding
    // `user:""` (upstream 400 / cache split).
    if as_str(&collapsed).is_some_and(|s| js_trim(s).is_empty()) {
        return Vec::new();
    }
    vec![obj(vec![
        mem("role", str_val("user")),
        mem("content", collapsed),
    ])]
}

pub(super) fn convert_message(m: &Value) -> Option<Vec<Value>> {
    if !is_obj(m) {
        return None;
    }
    let role = str_or(&get(m, "role"), "\0").to_string();
    let content = get(m, "content");
    match role.as_str() {
        "system" | "developer" => {
            // Go: mid-conversation system becomes a user
            // `<instructions>` turn; empty drops.
            let text = content_text(&content);
            let text = js_trim(&text);
            if text.is_empty() {
                Some(Vec::new())
            } else {
                Some(vec![obj(vec![
                    mem("role", str_val("user")),
                    mem(
                        "content",
                        str_val(&format!("<instructions>\n{text}\n</instructions>")),
                    ),
                ])])
            }
        }
        "tool" => {
            // Empty id stays empty: `repair_tool_history` pairs
            // or mints it (Go `EnsureToolCallIDs`).
            let id = coalesce(
                coalesce(get(m, "tool_call_id"), get(m, "tool_use_id")),
                str_val(""),
            );
            Some(vec![obj(vec![
                mem("role", str_val("tool")),
                mem("tool_call_id", id),
                mem(
                    "content",
                    if content_text(&content).is_empty() {
                        Value::Null
                    } else {
                        str_val(&content_text(&content))
                    },
                ),
            ])])
        }
        "assistant" => Some(convert_assistant(&content)),
        "user" => Some(convert_user(&content)),
        _ => Some(vec![obj(vec![
            mem("role", str_val("user")),
            mem(
                "content",
                if content_text(&content).is_empty() {
                    Value::Null
                } else {
                    str_val(&content_text(&content))
                },
            ),
        ])]),
    }
}
