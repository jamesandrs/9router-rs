//! Chat -> Responses request encode (`SanitizeChatBody`,
//! `ChatToResponsesBody`).

use super::value::{
    as_str, coalesce, get, has, is_arr, is_num, is_obj, is_undef, items, js_template, mem, members,
    obj, random_id, str_or, str_val, with,
};
use crate::json::value::Value;

// ---------- openai-chat ----------

/// Strip thinking-control fields and `thought` message members;
/// downgrade `developer` to `system` when unsupported.
///
/// # Errors
/// The recorded `TypeError` when `body` is neither object nor array.
pub fn sanitize_chat_body(body: &Value, supports_developer_role: bool) -> Result<Value, String> {
    if !is_obj(body) && !is_arr(body) {
        return Err(format!(
            "TypeError: Cannot use 'in' operator to search for 'preserve_thinking' in {}",
            js_template(body)
        ));
    }
    let mut out = body.clone();
    let mut modified = false;
    for field in [
        "preserve_thinking",
        "chat_template_kwargs",
        "enable_thinking",
    ] {
        if has(&out, field) {
            out = obj(members(&out)
                .into_iter()
                .filter(|(k, _)| k != field)
                .collect());
            modified = true;
        }
    }
    let messages = get(&out, "messages");
    if !is_arr(&messages) {
        return Ok(if modified { out } else { body.clone() });
    }
    let mut messages_modified = false;
    let mut new_messages = Vec::new();
    for m in items(&messages) {
        if !is_obj(&m) && !is_arr(&m) {
            new_messages.push(m);
            continue;
        }
        let mut next = m.clone();
        if has(&next, "thought") {
            next = obj(members(&next)
                .into_iter()
                .filter(|(k, _)| k != "thought")
                .collect());
            messages_modified = true;
        }
        if !supports_developer_role && str_or(&get(&m, "role"), "") == "developer" {
            next = with(&next, "role", str_val("system"));
            messages_modified = true;
        }
        new_messages.push(next);
    }
    if messages_modified {
        out = with(&out, "messages", Value::Array(new_messages));
        modified = true;
    }
    Ok(if modified { out } else { body.clone() })
}

// ---------- responses-upstream ----------

pub(super) fn text_of(content: &Value) -> String {
    if let Some(s) = as_str(content) {
        return s.to_string();
    }
    if !is_arr(content) {
        return String::new();
    }
    let mut out = String::new();
    for part in items(content) {
        if let Some(t) = as_str(&get(&part, "text")) {
            out.push_str(t);
        }
    }
    out
}

fn input_parts(content: &Value, role: &str) -> Vec<Value> {
    let text_type = if role == "assistant" {
        "output_text"
    } else {
        "input_text"
    };
    if let Some(s) = as_str(content) {
        return vec![obj(vec![
            mem("type", str_val(text_type)),
            mem("text", str_val(s)),
        ])];
    }
    if !is_arr(content) {
        return Vec::new();
    }
    let mut parts = Vec::new();
    for part in items(content) {
        let part_type = str_or(&get(&part, "type"), "").to_string();
        if part_type == "image_url" {
            let image_url = get(&part, "image_url");
            let url = if as_str(&image_url).is_some() {
                image_url
            } else {
                get(&image_url, "url")
            };
            if let Some(s) = as_str(&url) {
                parts.push(obj(vec![
                    mem("type", str_val("input_image")),
                    mem("image_url", str_val(s)),
                ]));
            }
            continue;
        }
        if part_type == "file" || part_type == "input_file" {
            let file = coalesce(get(&part, "file"), part.clone());
            let mut file_members = vec![mem("type", str_val("input_file"))];
            for key in ["file_id", "file_data", "filename"] {
                if let Some(s) = as_str(&get(&file, key)) {
                    file_members.push(mem(key, str_val(s)));
                }
            }
            parts.push(obj(file_members));
            continue;
        }
        if let Some(t) = as_str(&get(&part, "text")) {
            parts.push(obj(vec![
                mem("type", str_val(text_type)),
                mem("text", str_val(t)),
            ]));
        }
    }
    parts
}

/// Encode a chat-completions body as a Responses request body.
#[must_use]
pub fn chat_to_responses_body(chat_body: &Value, model_id: &str) -> Value {
    let messages = if is_arr(&get(chat_body, "messages")) {
        items(&get(chat_body, "messages"))
    } else {
        Vec::new()
    };
    let (instructions, input) = lower_messages(&messages);
    let mut body = obj(vec![
        mem("model", str_val(model_id)),
        mem("input", Value::Array(input)),
    ]);
    if !instructions.is_empty() {
        body = with(&body, "instructions", str_val(&instructions.join("\n\n")));
    }
    let max_tokens = coalesce(
        get(chat_body, "max_completion_tokens"),
        get(chat_body, "max_tokens"),
    );
    if is_num(&max_tokens) {
        body = with(&body, "max_output_tokens", max_tokens);
    }
    if is_num(&get(chat_body, "temperature")) {
        body = with(&body, "temperature", get(chat_body, "temperature"));
    }
    if is_num(&get(chat_body, "top_p")) {
        body = with(&body, "top_p", get(chat_body, "top_p"));
    }
    if get(chat_body, "stream").as_bool() == Some(true) {
        body = with(&body, "stream", Value::Bool(true));
    }
    // The CLI carries prompt_cache_key=<root session> on Responses
    // requests; the gate fingerprints that field set.
    let key = get(chat_body, "prompt_cache_key");
    if !str_or(&key, "").is_empty() {
        body = with(&body, "prompt_cache_key", key);
    }
    let tools = get(chat_body, "tools");
    if is_arr(&tools) && !items(&tools).is_empty() {
        let out: Vec<Value> = items(&tools)
            .iter()
            .map(|t| {
                let function = get(t, "function");
                obj(vec![
                    mem("type", str_val("function")),
                    mem("name", coalesce(get(&function, "name"), get(t, "name"))),
                    mem(
                        "description",
                        coalesce(get(&function, "description"), get(t, "description")),
                    ),
                    mem(
                        "parameters",
                        coalesce(get(&function, "parameters"), get(t, "parameters")),
                    ),
                ])
            })
            .collect();
        body = with(&body, "tools", Value::Array(out));
    }
    if has(chat_body, "tool_choice") && !is_undef(&get(chat_body, "tool_choice")) {
        let tc = get(chat_body, "tool_choice");
        if str_or(&get(&tc, "type"), "") == "function" {
            body = with(
                &body,
                "tool_choice",
                obj(vec![
                    mem("type", str_val("function")),
                    mem(
                        "name",
                        coalesce(get(&get(&tc, "function"), "name"), get(&tc, "name")),
                    ),
                ]),
            );
        } else {
            body = with(&body, "tool_choice", tc);
        }
    }
    body
}

fn lower_messages(messages: &[Value]) -> (Vec<String>, Vec<Value>) {
    let mut instructions: Vec<String> = Vec::new();
    let mut input: Vec<Value> = Vec::new();
    for m in messages {
        let role = str_or(&get(m, "role"), "\0").to_string();
        if role == "system" || role == "developer" {
            let text = text_of(&get(m, "content"));
            if !text.is_empty() {
                instructions.push(text);
            }
            continue;
        }
        if role == "tool" {
            let call_id = coalesce(get(m, "tool_call_id"), str_val(&random_id("call")));
            input.push(obj(vec![
                mem("type", str_val("function_call_output")),
                mem("call_id", call_id),
                mem("output", str_val(&text_of(&get(m, "content")))),
            ]));
            continue;
        }
        if role == "assistant"
            && is_arr(&get(m, "tool_calls"))
            && !items(&get(m, "tool_calls")).is_empty()
        {
            let text = text_of(&get(m, "content"));
            if !text.is_empty() {
                input.push(obj(vec![
                    mem("role", str_val("assistant")),
                    mem(
                        "content",
                        Value::Array(vec![obj(vec![
                            mem("type", str_val("output_text")),
                            mem("text", str_val(&text)),
                        ])]),
                    ),
                ]));
            }
            for tc in items(&get(m, "tool_calls")) {
                input.push(obj(vec![
                    mem("type", str_val("function_call")),
                    mem(
                        "call_id",
                        coalesce(get(&tc, "id"), str_val(&random_id("call"))),
                    ),
                    mem(
                        "name",
                        coalesce(get(&get(&tc, "function"), "name"), str_val("tool")),
                    ),
                    mem(
                        "arguments",
                        coalesce(get(&get(&tc, "function"), "arguments"), str_val("{}")),
                    ),
                ]));
            }
            continue;
        }
        let parts = input_parts(&get(m, "content"), &role);
        if !parts.is_empty() {
            let role_val = coalesce(get(m, "role"), str_val("user"));
            input.push(obj(vec![
                mem("role", role_val),
                mem("content", Value::Array(parts)),
            ]));
        }
    }
    (instructions, input)
}
