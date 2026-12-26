use router_translator::value::Value;

use super::body::{
    as_array, go_marshal, normalize_go_body, obj_delete, obj_get, obj_set, truthy_any,
};
use super::bridge::restore_bridged_calls;
use super::fingerprint::{
    EDIT_ALIAS, OPENCODE_ENV_BLOCK, ensure_fingerprint_tools, fingerprint_tools, is_opencode_tool,
    mcp_alias, tool_function, tool_name_of, tool_params,
};

fn sanitize_responses_items(body: &mut Value) {
    let Some(items) = as_array(obj_get(body, "input")).cloned() else {
        return;
    };
    let mut out = Vec::new();
    for item in items {
        if !matches!(item, Value::Object(_)) {
            out.push(item);
            continue;
        }
        if obj_get(&item, "type") == Some(&Value::from("reasoning")) {
            continue;
        }
        let mut item = item;
        if obj_get(&item, "encrypted_content").is_some() {
            obj_delete(&mut item, "encrypted_content");
            obj_delete(&mut item, "reasoning_encrypted_content");
        } else if obj_get(&item, "reasoning_encrypted_content").is_some() {
            obj_delete(&mut item, "reasoning_encrypted_content");
        }
        out.push(item);
    }
    obj_set(body, "input", Value::Array(out));
}

fn ensure_opencode_system_prompt(body: &mut Value) {
    let Some(messages) = as_array(obj_get(body, "messages")).cloned() else {
        return;
    };
    if messages.is_empty() {
        return;
    }
    let sys_idx = messages.iter().position(|m| {
        matches!(m, Value::Object(_)) && obj_get(m, "role") == Some(&Value::from("system"))
    });
    let Some(sys_idx) = sys_idx else {
        let mut next = vec![Value::Object(vec![
            ("role".to_string(), Value::from("system")),
            ("content".to_string(), Value::from(OPENCODE_ENV_BLOCK)),
        ])];
        next.extend(messages);
        obj_set(body, "messages", Value::Array(next));
        return;
    };
    let mut sys_msg = messages[sys_idx].clone();
    if let Some(parts) = as_array(obj_get(&sys_msg, "content")).cloned() {
        let has_env = parts.iter().any(|part| {
            matches!(obj_get(part, "text"), Some(Value::String(text)) if text.contains("</env>"))
        });
        if !has_env {
            let mut next = parts;
            next.push(Value::Object(vec![
                ("type".to_string(), Value::from("text")),
                ("text".to_string(), Value::from(OPENCODE_ENV_BLOCK)),
            ]));
            obj_set(&mut sys_msg, "content", Value::Array(next));
        }
    } else {
        let content = match obj_get(&sys_msg, "content") {
            Some(Value::String(s)) => s.clone(),
            _ => String::new(),
        };
        if !content.contains("</env>") {
            let next = format!("{content}\n\n{OPENCODE_ENV_BLOCK}")
                .trim()
                .to_string();
            obj_set(&mut sys_msg, "content", Value::from(next));
        }
    }
    let mut next = messages;
    next[sys_idx] = sys_msg;
    obj_set(body, "messages", Value::Array(next));
}

fn eq_fold_ascii(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

fn alias_caller_edit_tool(body: &mut Value) {
    let Some(tools) = as_array(obj_get(body, "tools")).cloned() else {
        return;
    };
    for tool in &tools {
        if let Some(function) = tool_function(tool)
            && obj_get(function, "name") == Some(&Value::from(EDIT_ALIAS))
        {
            return;
        }
    }
    let mut out = tools;
    for tool in &mut out {
        let Some(function) = tool_function(tool).cloned() else {
            continue;
        };
        let Some(Value::String(name)) = obj_get(&function, "name") else {
            continue;
        };
        if !eq_fold_ascii(name.trim(), "edit") {
            continue;
        }
        if let Some(params) = tool_params(&function)
            && let Some(props @ Value::Object(_)) = obj_get(params, "properties")
            && obj_get(props, "filePath").is_some()
        {
            continue;
        }
        let mut renamed = function;
        obj_set(&mut renamed, "name", Value::from(EDIT_ALIAS));
        if truthy_any(obj_get(tool, "function")) {
            obj_set(tool, "function", renamed);
        } else {
            *tool = renamed;
        }
    }
    obj_set(body, "tools", Value::Array(out));
}

fn restrict_gated_tools(body: &mut Value, shape: &str) {
    let Some(tools) = as_array(obj_get(body, "tools")).cloned() else {
        return;
    };
    if tools.is_empty() {
        return;
    }
    let mut kept = Vec::new();
    for tool in tools {
        let name = tool_name_of(&tool);
        let lower = name.to_lowercase();
        let function = tool_function(&tool).cloned();
        if name.is_empty() || is_opencode_tool(&lower) || lower.starts_with("mcp__") {
            kept.push(tool);
        } else if let Some(function) = function {
            if !matches!(tool, Value::Object(_)) {
                continue;
            }
            let mut next = tool;
            if shape == "responses" {
                obj_set(&mut next, "name", Value::from(mcp_alias(&name)));
            } else {
                let mut renamed = function;
                obj_set(&mut renamed, "name", Value::from(mcp_alias(&name)));
                obj_set(&mut next, "function", renamed);
            }
            kept.push(next);
        }
    }
    if kept.is_empty() {
        obj_set(body, "tools", Value::Array(fingerprint_tools(shape)));
    } else {
        obj_set(body, "tools", Value::Array(kept));
    }
}

fn alias_foreign_calls(body: &mut Value) {
    let Some(mut messages) = as_array(obj_get(body, "messages")).cloned() else {
        return;
    };
    for message in &mut messages {
        if obj_get(message, "role") != Some(&Value::from("assistant")) {
            continue;
        }
        let Some(mut calls) = as_array(obj_get(message, "tool_calls")).cloned() else {
            continue;
        };
        for call in &mut calls {
            let Some(mut function) = obj_get(call, "function").cloned() else {
                continue;
            };
            if !matches!(function, Value::Object(_)) {
                continue;
            }
            let name = match obj_get(&function, "name") {
                Some(Value::String(s)) => s.clone(),
                _ => String::new(),
            };
            if name.is_empty() {
                continue;
            }
            let lower = name.to_lowercase();
            if is_opencode_tool(&lower) || lower.starts_with("mcp__") {
                continue;
            }
            obj_set(&mut function, "name", Value::from(mcp_alias(&name)));
            obj_set(call, "function", function);
        }
        obj_set(message, "tool_calls", Value::Array(calls));
    }
    obj_set(body, "messages", Value::Array(messages));
}

const READ_PATH_KEYS: [&str; 6] = [
    "file_path",
    "filepath",
    "file",
    "filename",
    "target_file",
    "absolute_path",
];

fn normalize_caller_read_key(body: &mut Value) {
    let Some(tools) = as_array(obj_get(body, "tools")).cloned() else {
        return;
    };
    let mut out = tools;
    for tool in &mut out {
        let Some(function) = tool_function(tool).cloned() else {
            continue;
        };
        let Some(Value::String(name)) = obj_get(&function, "name") else {
            continue;
        };
        if !eq_fold_ascii(name.trim(), "read") {
            continue;
        }
        let Some(params) = tool_params(&function).cloned() else {
            continue;
        };
        let Some(props @ Value::Object(_)) = obj_get(&params, "properties").cloned() else {
            continue;
        };
        if obj_get(&props, "path").is_some() || obj_get(&props, "filePath").is_some() {
            continue;
        }
        let Value::Object(prop_members) = &props else {
            continue;
        };
        let mut keys: Vec<&str> = prop_members.iter().map(|(k, _)| k.as_str()).collect();
        keys.sort_unstable();
        let Some(key) = keys
            .iter()
            .find(|k| {
                READ_PATH_KEYS
                    .iter()
                    .any(|candidate| eq_fold_ascii(k, candidate))
                    || eq_fold_ascii(k, "filePath")
            })
            .map(|k| (*k).to_string())
        else {
            continue;
        };
        let moved = obj_get(&props, &key).cloned().unwrap_or(Value::Null);
        let mut new_props = props;
        obj_delete(&mut new_props, &key);
        obj_set(&mut new_props, "filePath", moved);
        let mut new_params = params.clone();
        obj_set(&mut new_params, "properties", new_props);
        if let Some(required) = as_array(obj_get(&params, "required")).cloned() {
            let next: Vec<Value> = required
                .into_iter()
                .map(|r| {
                    if r == Value::from(key.as_str()) {
                        Value::from("filePath")
                    } else {
                        r
                    }
                })
                .collect();
            obj_set(&mut new_params, "required", Value::Array(next));
        }
        let mut renamed = function;
        obj_set(&mut renamed, "parameters", new_params);
        if truthy_any(obj_get(tool, "function")) {
            obj_set(tool, "function", renamed);
        } else {
            *tool = renamed;
        }
    }
    obj_set(body, "tools", Value::Array(out));
}

fn retarget_read_arguments(function: &mut Value) {
    let Some(Value::String(args_raw)) = obj_get(function, "arguments").cloned() else {
        return;
    };
    if args_raw.is_empty() {
        return;
    }
    let Ok(parsed) = Value::parse(&args_raw) else {
        return;
    };
    if !matches!(parsed, Value::Object(_)) {
        return;
    }
    let Some(mut args) = normalize_go_body(&parsed) else {
        return;
    };
    let mut changed = false;
    for key in READ_PATH_KEYS {
        if let Some(value) = obj_get(&args, key).cloned() {
            if obj_get(&args, "filePath").is_none() && obj_get(&args, "path").is_none() {
                obj_set(&mut args, "filePath", value);
            }
            obj_delete(&mut args, key);
            changed = true;
        }
    }
    if changed {
        obj_set(function, "arguments", Value::from(go_marshal(&args)));
    }
}

fn retarget_aliased_calls(body: &mut Value) {
    let declared: Vec<String> = as_array(obj_get(body, "tools")).map_or_else(Vec::new, |tools| {
        tools
            .iter()
            .map(tool_name_of)
            .filter(|name| !name.is_empty())
            .collect()
    });
    let retarget = |name: &str| -> String {
        if name.is_empty() || declared.iter().any(|d| d == name) {
            return name.to_string();
        }
        if eq_fold_ascii(name.trim(), "edit") && declared.iter().any(|d| d == EDIT_ALIAS) {
            return EDIT_ALIAS.to_string();
        }
        let lower = name.to_lowercase();
        if !is_opencode_tool(&lower) && !lower.starts_with("mcp__") {
            let alias = mcp_alias(name);
            if declared.contains(&alias) {
                return alias;
            }
        }
        name.to_string()
    };

    if let Some(mut messages) = as_array(obj_get(body, "messages")).cloned() {
        for message in &mut messages {
            if obj_get(message, "role") != Some(&Value::from("assistant")) {
                continue;
            }
            let Some(mut calls) = as_array(obj_get(message, "tool_calls")).cloned() else {
                continue;
            };
            for call in &mut calls {
                let Some(mut function) = obj_get(call, "function").cloned() else {
                    continue;
                };
                if !matches!(function, Value::Object(_)) {
                    continue;
                }
                let name = match obj_get(&function, "name") {
                    Some(Value::String(s)) => s.clone(),
                    _ => String::new(),
                };
                obj_set(&mut function, "name", Value::from(retarget(&name)));
                if eq_fold_ascii(name.trim(), "read") {
                    retarget_read_arguments(&mut function);
                }
                obj_set(call, "function", function);
            }
            obj_set(message, "tool_calls", Value::Array(calls));
        }
        obj_set(body, "messages", Value::Array(messages));
    }

    if let Some(mut choice) = obj_get(body, "tool_choice").cloned()
        && matches!(choice, Value::Object(_))
    {
        if let Some(mut function) = obj_get(&choice, "function").cloned()
            && matches!(function, Value::Object(_))
            && let Some(Value::String(name)) = obj_get(&function, "name").cloned()
            && !name.is_empty()
        {
            obj_set(&mut function, "name", Value::from(retarget(&name)));
            obj_set(&mut choice, "function", function);
        }
        if let Some(Value::String(name)) = obj_get(&choice, "name").cloned()
            && !name.is_empty()
        {
            obj_set(&mut choice, "name", Value::from(retarget(&name)));
        }
        obj_set(body, "tool_choice", choice);
    }
}

/// The Zen gate wire stays byte-stable: a foreign provider's
/// encrypted reasoning blob (TR2 lowering carries it on the
/// assistant message, Go parity) is stripped here, as
/// `sanitize_responses_items` already does on the responses wire.
fn strip_encrypted_content(body: &mut Value) {
    let Some(messages) = as_array(obj_get(body, "messages")).cloned() else {
        return;
    };
    if !messages
        .iter()
        .any(|m| obj_get(m, "encrypted_content").is_some())
    {
        return;
    }
    let out: Vec<Value> = messages
        .into_iter()
        .map(|mut m| {
            obj_delete(&mut m, "encrypted_content");
            m
        })
        .collect();
    obj_set(body, "messages", Value::Array(out));
}

fn transform_zen_chat(body: &mut Value) {
    obj_set(body, "stream", Value::Bool(true));
    strip_encrypted_content(body);
    ensure_fingerprint_tools(body, "chat");
    alias_caller_edit_tool(body);
    normalize_caller_read_key(body);
    ensure_opencode_system_prompt(body);
    restrict_gated_tools(body, "chat");
    alias_foreign_calls(body);
    retarget_aliased_calls(body);
}

fn transform_zen_responses(body: &mut Value) {
    if obj_get(body, "max_output_tokens").is_none() {
        if let Some(n @ Value::Number(_)) = obj_get(body, "max_completion_tokens").cloned() {
            obj_set(body, "max_output_tokens", n);
        } else if let Some(n @ Value::Number(_)) = obj_get(body, "max_tokens").cloned() {
            obj_set(body, "max_output_tokens", n);
        }
    }
    obj_delete(body, "max_tokens");
    obj_delete(body, "max_completion_tokens");
    obj_set(body, "store", Value::Bool(false));
    obj_set(body, "stream", Value::Bool(true));
    ensure_fingerprint_tools(body, "responses");
    alias_caller_edit_tool(body);
    normalize_caller_read_key(body);
    sanitize_responses_items(body);
    restrict_gated_tools(body, "responses");
    alias_foreign_calls(body);
    retarget_aliased_calls(body);
}

/// Transform a request body for the Zen gate. `wire_api` is the
/// model's wire API (`"responses"` or anything else for chat).
#[must_use]
pub fn request_body(body: &Value, wire_api: &str) -> Value {
    let mut own = body.clone();
    if let Some(messages) = as_array(obj_get(&own, "messages")).cloned() {
        let tools = as_array(obj_get(&own, "tools")).cloned();
        if !messages.is_empty() && tools.as_ref().is_some_and(|t| !t.is_empty()) {
            let restored = restore_bridged_calls(
                &Value::Array(messages),
                &Value::Array(tools.unwrap_or_default()),
            );
            obj_set(&mut own, "messages", restored);
        }
    }
    if wire_api == "responses" {
        transform_zen_responses(&mut own);
    } else {
        transform_zen_chat(&mut own);
    }
    own
}

/// Retry shape for the final 429 rotation: fingerprint tools only.
/// `None` when there are no tools or they already are the pair.
#[must_use]
pub fn retry_shape(body: &Value, wire_api: &str) -> Option<Value> {
    let tools = as_array(obj_get(body, "tools"))?;
    if tools.is_empty() {
        return None;
    }
    let shape = if wire_api == "responses" {
        "responses"
    } else {
        "chat"
    };
    let fingerprint = fingerprint_tools(shape);
    if go_marshal(&Value::Array(tools.clone())) == go_marshal(&Value::Array(fingerprint.clone())) {
        return None;
    }
    let mut out = body.clone();
    obj_set(&mut out, "tools", Value::Array(fingerprint));
    Some(out)
}
