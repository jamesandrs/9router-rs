//! Responses input item lowering helpers for `ParseResponsesTurn`.

use super::value::{
    as_str, coalesce, get, has, is_arr, is_obj, items, js_template, js_trim, mem, obj, str_or,
    str_val, with,
};
use crate::json::value::Value;

// ---------- ParseResponsesTurn ----------

pub(super) fn responses_instructions(instructions: &Value) -> Option<String> {
    if let Some(s) = as_str(instructions)
        && !js_trim(s).is_empty()
    {
        return Some(s.to_string());
    }
    if is_arr(instructions) {
        let mut out = String::new();
        for item in items(instructions) {
            if (is_obj(&item) || is_arr(&item)) && has(&item, "text") {
                out.push_str(&js_template(&get(&item, "text")));
            }
        }
        if !js_trim(&out).is_empty() {
            return Some(out);
        }
    }
    None
}

pub(super) fn responses_effort(reasoning: &Value) -> Option<String> {
    if (is_obj(reasoning) || is_arr(reasoning)) && has(reasoning, "effort") {
        let effort_value = get(reasoning, "effort");
        let effort = str_or(&effort_value, "");
        // Go forwards any effort string ("none", unknown).
        if !effort.is_empty() {
            return Some(effort.to_string());
        }
    }
    None
}

pub(super) fn responses_tools_to_internal(tools: &Value) -> Option<Value> {
    fn collect(tools: &[Value], out: &mut Vec<Value>) {
        for t in tools {
            if !is_obj(t) {
                continue;
            }
            match str_or(&get(t, "type"), "") {
                "namespace" => {
                    for key in ["tools", "functions", "items"] {
                        if is_arr(&get(t, key)) {
                            collect(&items(&get(t, key)), out);
                        }
                    }
                }
                "custom" => {
                    // Go convertResponsesTool strips `functions.`
                    // and drops blank names.
                    let name = as_str(&get(t, "name")).unwrap_or("").to_string();
                    let name = name.strip_prefix("functions.").unwrap_or(&name);
                    if name.trim().is_empty() {
                        continue;
                    }
                    let mut tool = obj(vec![mem("name", str_val(name))]);
                    let desc = as_str(&get(t, "description")).unwrap_or("").to_string();
                    let desc = desc.as_str();
                    tool = with(
                        &tool,
                        "description",
                        str_val(&format!("{desc} (custom tool: pass input as a string)")),
                    );
                    tool = with(
                        &tool,
                        "parameters",
                        obj(vec![
                            mem("type", str_val("object")),
                            mem(
                                "properties",
                                obj(vec![mem(
                                    "input",
                                    obj(vec![mem("type", str_val("string"))]),
                                )]),
                            ),
                        ]),
                    );
                    out.push(tool);
                }
                "function" => {
                    // Flat or already-chat {function:{...}} shape.
                    // (is_obj counts undefined as object; a missing
                    // `function` member must stay flat.)
                    let chat_shaped = matches!(get(t, "function"), Value::Object(_));
                    let inner = if chat_shaped {
                        get(t, "function")
                    } else {
                        t.clone()
                    };
                    let name = as_str(&get(&inner, "name")).unwrap_or("").to_string();
                    // Go strips `functions.` on flat declarations;
                    // already-chat tools pass through verbatim.
                    let name = if chat_shaped {
                        name.as_str()
                    } else {
                        name.strip_prefix("functions.").unwrap_or(&name)
                    };
                    if name.trim().is_empty() {
                        continue;
                    }
                    let mut tool = obj(vec![mem("name", str_val(name))]);
                    if let Some(description) = as_str(&get(&inner, "description")) {
                        tool = with(&tool, "description", str_val(description));
                    }
                    let mut params = coalesce(get(&inner, "parameters"), obj(Vec::new()));
                    if !is_obj(&params) || str_or(&get(&params, "type"), "") != "object" {
                        params = obj(vec![
                            mem("type", str_val("object")),
                            mem("properties", obj(Vec::new())),
                        ]);
                    } else if !has(&params, "properties") {
                        params = with(&params, "properties", obj(Vec::new()));
                    }
                    tool = with(&tool, "parameters", params);
                    if let Some(strict) = get(&inner, "strict").as_bool() {
                        tool = with(&tool, "strict", Value::Bool(strict));
                    }
                    out.push(tool);
                }
                _ => {}
            }
        }
    }
    if !is_arr(tools) {
        return None;
    }
    let mut out: Vec<Value> = Vec::new();
    collect(&items(tools), &mut out);
    if out.is_empty() {
        None
    } else {
        Some(Value::Array(out))
    }
}

pub(super) fn reasoning_item_text(item: &Value) -> String {
    let texts = |parts: &Value| -> Vec<String> {
        let mut out = Vec::new();
        if is_arr(parts) {
            for part in items(parts) {
                if let Some(s) = as_str(&get(&part, "text"))
                    && !s.is_empty()
                {
                    out.push(s.to_string());
                }
            }
        }
        out
    };
    // Go: summary text wins over content text.
    let mut content = texts(&get(item, "summary"));
    if content.is_empty() {
        content = texts(&get(item, "content"));
    }
    content.join("\n")
}

pub(super) fn resp_blocks_to_text(blocks: &[Value]) -> String {
    blocks
        .iter()
        .filter_map(|b| match str_or(&get(b, "type"), "") {
            "text" => as_str(&get(b, "text")).map(str::to_string),
            "image_url" => Some("[image]".to_string()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Last member wins, as in Go's decoded-JSON maps.
pub(super) fn last_member<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    match value {
        Value::Object(members) => members.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v),
        _ => None,
    }
}

/// Go `convertResponsesContent` @`82f140b`: a string passes
/// through; a part array converts `input_text`/`output_text` to
/// chat text parts (text verbatim, `null` when absent) and
/// `input_image` to `image_url` (`image_url`, else `file_id`,
/// else `""`; `detail` else `"auto"`), and forwards every other
/// part untouched (`null` parts become `{}` in Go's map slice).
/// Anything else — scalar, object, or an array holding a
/// non-object part, which Go's `[]map[string]any` decode refuses
/// — is forwarded as-is; missing content is `null`.
pub(super) fn responses_content(content: &Value) -> Value {
    let Value::Array(parts) = content else {
        return if matches!(content, Value::Undefined) {
            Value::Null
        } else {
            content.clone()
        };
    };
    if !parts
        .iter()
        .all(|part| matches!(part, Value::Object(_) | Value::Null))
    {
        return content.clone();
    }
    Value::Array(
        parts
            .iter()
            .map(|part| {
                if matches!(part, Value::Null) {
                    return obj(Vec::new());
                }
                match last_member(part, "type").and_then(Value::as_str) {
                    Some("input_text" | "output_text") => obj(vec![
                        mem("type", str_val("text")),
                        mem(
                            "text",
                            last_member(part, "text").cloned().unwrap_or(Value::Null),
                        ),
                    ]),
                    Some("input_image") => {
                        let mut url = last_member(part, "image_url")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if url.is_empty()
                            && let Some(file_id) =
                                last_member(part, "file_id").and_then(Value::as_str)
                        {
                            url = file_id;
                        }
                        let detail = last_member(part, "detail")
                            .and_then(Value::as_str)
                            .filter(|d| !d.is_empty())
                            .unwrap_or("auto");
                        obj(vec![
                            mem("type", str_val("image_url")),
                            mem(
                                "image_url",
                                obj(vec![
                                    mem("url", str_val(url)),
                                    mem("detail", str_val(detail)),
                                ]),
                            ),
                        ])
                    }
                    _ => part.clone(),
                }
            })
            .collect(),
    )
}

pub(super) const SKIPPED_INPUT_ITEMS: [&str; 5] = [
    "item_reference",
    "web_search_call",
    "file_search_call",
    "computer_call",
    "image_generation_call",
];

/// Go `responsesItemLacksRole` @`82f140b` (`LiteLLM` rule): malformed
/// when role is missing, null or empty and the item is either a
/// typed message, or a typeless item carrying content. Typed tool
/// calls/results, reasoning and role-only items keep their handling;
/// a non-string role is refused by the shape gate above, never
/// forwarded upstream.
pub(super) fn responses_item_lacks_role(item: &Value) -> bool {
    if !matches!(item, Value::Object(_)) {
        return false;
    }
    if let Some(role) = item.get("role")
        && !matches!(role, Value::Null)
        && role.as_str() != Some("")
    {
        return false;
    }
    if let Some(item_type) = item.get("type")
        && !matches!(item_type, Value::Null)
    {
        return item_type.as_str() == Some("message");
    }
    item.get("content").is_some()
}

/// Go `markCustomTool` @`82f140b`: strip `functions.`, dedup
/// preserving first-seen order (history, then body tools, then
/// `additional_tools` — `consumeItems` runs before `applyTools`).
pub(super) fn mark_custom_tool(names: &mut Vec<String>, name: &str) {
    let name = name.strip_prefix("functions.").unwrap_or(name);
    if !name.is_empty() && !names.iter().any(|n| n == name) {
        names.push(name.to_string());
    }
}

/// Go `applyTools`/`unpackTool`/`convertResponsesTool` custom-name
/// collection @`82f140b`: namespace children unpack depth-first
/// (`tools`, then `functions`, then `items`); a declaration
/// carrying a `function` member is already chat-shaped and never
/// marks, even when typed `custom`; blank names never mark.
/// Duplicate keys are last-wins, as in Go's decoded maps.
pub(super) fn collect_custom_tool_names(tools: &[Value], names: &mut Vec<String>) {
    for tool in tools {
        if !matches!(tool, Value::Object(_)) {
            continue;
        }
        let tool_type = last_member(tool, "type").and_then(Value::as_str);
        if tool_type == Some("namespace") {
            for key in ["tools", "functions", "items"] {
                if let Some(Value::Array(sub)) = last_member(tool, key) {
                    collect_custom_tool_names(sub, names);
                }
            }
            continue;
        }
        if last_member(tool, "function").is_some() || tool_type != Some("custom") {
            continue;
        }
        let name = last_member(tool, "name")
            .and_then(Value::as_str)
            .unwrap_or("");
        let name = name.strip_prefix("functions.").unwrap_or(name);
        if !name.trim().is_empty() {
            mark_custom_tool(names, name);
        }
    }
}
