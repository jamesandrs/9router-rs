use crate::json::value::Value;
use crate::responses::{
    as_str, coalesce, get, is_arr, is_obj, items, mem, nullish, obj, str_or, str_val, with,
};

/// Go `applyInlineToolEdits` (`request_toolcalls.go:168`):
/// replay mid-conversation `tool_addition` / `tool_removal`
/// blocks into the outgoing tool list, then remove those
/// blocks (and turns left empty). Addition replaces a same-name
/// tool in place, appends in first-addition order (last
/// definition wins); removal deletes by name — including the
/// Go quirk that a removal does not cancel a pending addition
/// of a not-yet-listed tool. JS has no inline-tools handling
/// (blocks ignored, tool never reaches `tools`); Go wins.
/// Returns `(messages, tools)`; tools is `None` when the
/// outgoing list is empty after edits.
pub(super) fn apply_inline_tool_edits(
    messages: Vec<Value>,
    tools: &Value,
) -> (Vec<Value>, Option<Value>) {
    use std::collections::{HashMap, HashSet};
    let mut added: HashMap<String, Value> = HashMap::new();
    let mut added_order: Vec<String> = Vec::new();
    let mut removed: HashSet<String> = HashSet::new();
    let mut changed = false;
    let mut kept: Vec<Value> = Vec::new();
    for m in &messages {
        let m = m.clone();
        let content = get(&m, "content");
        if !is_obj(&m) || !is_arr(&content) {
            kept.push(m);
            continue;
        }
        let mut kept_blocks: Vec<Value> = Vec::new();
        for b in items(&content) {
            if !is_obj(&b) {
                kept_blocks.push(b);
                continue;
            }
            match str_or(&get(&b, "type"), "") {
                "tool_addition" => {
                    changed = true;
                    let def = get(&b, "tool");
                    let name = str_or(&get(&def, "name"), "").to_string();
                    if name.is_empty() {
                        continue;
                    }
                    let mut tool = obj(vec![mem("name", str_val(&name))]);
                    let desc = str_or(&get(&def, "description"), "").to_string();
                    if !desc.is_empty() {
                        tool = with(&tool, "description", str_val(&desc));
                    }
                    let params = get(&def, "input_schema");
                    let params = if nullish(&params) {
                        obj(vec![
                            mem("type", str_val("object")),
                            mem("properties", obj(Vec::new())),
                        ])
                    } else {
                        params
                    };
                    tool = with(&tool, "input_schema", params);
                    tool = preserve_tool_fields(tool, &def);
                    if !added.contains_key(&name) {
                        added_order.push(name.clone());
                    }
                    added.insert(name, tool);
                }
                "tool_removal" => {
                    changed = true;
                    let name = str_or(&get(&b, "name"), "").to_string();
                    if !name.is_empty() {
                        removed.insert(name);
                    }
                }
                _ => kept_blocks.push(b),
            }
        }
        if kept_blocks.is_empty() {
            continue;
        }
        kept.push(with(&m, "content", Value::Array(kept_blocks)));
    }
    if !changed {
        // Go returns the body untouched.
        let tools = if is_arr(tools) {
            Some(tools.clone())
        } else {
            None
        };
        return (messages, tools);
    }
    let mut out: Vec<Value> = Vec::new();
    if is_arr(tools) {
        for t in items(tools) {
            if !is_obj(&t) {
                out.push(t);
                continue;
            }
            let name = str_or(&get(&t, "name"), "").to_string();
            if removed.contains(&name) {
                continue;
            }
            if let Some(repl) = added.remove(&name) {
                out.push(repl);
                continue;
            }
            out.push(t);
        }
    }
    for name in &added_order {
        if let Some(repl) = added.remove(name) {
            out.push(repl);
        }
    }
    let tools = if out.is_empty() {
        None
    } else {
        Some(Value::Array(out))
    };
    (kept, tools)
}

pub(super) fn convert_tools(tools: &Value) -> Option<Value> {
    if !is_arr(tools) || items(tools).is_empty() {
        return None;
    }
    let out: Vec<Value> = items(tools)
        .iter()
        .map(|t| {
            // Server tools (web_search etc.) pass verbatim,
            // never become plain function tools.
            let kind_val = get(t, "type");
            let kind = str_or(&kind_val, "");
            if !kind.is_empty() && kind != "custom" && kind != "function" {
                return t.clone();
            }
            let mut function = obj(vec![mem("name", get(t, "name"))]);
            // Go omits empty description (`omitempty`).
            let desc = get(t, "description");
            if as_str(&desc).is_some_and(|d| !d.is_empty()) {
                function = with(&function, "description", desc);
            }
            function = with(
                &function,
                "parameters",
                coalesce(get(t, "input_schema"), obj(Vec::new())),
            );
            // Go preserves boolean `strict`, drops non-bool.
            if let Some(strict) = get(t, "strict").as_bool() {
                function = with(&function, "strict", Value::Bool(strict));
            }
            let mut tool = obj(vec![
                mem("type", str_val("function")),
                mem("function", function),
            ]);
            for key in [
                "cache_control",
                "defer_loading",
                "allowed_callers",
                "input_examples",
            ] {
                let v = get(t, key);
                if !nullish(&v) {
                    tool = with(&tool, key, v);
                }
            }
            tool
        })
        .collect();
    Some(Value::Array(out))
}

pub(super) fn convert_tool_choice(tc: &Value) -> Option<Value> {
    // Go: string form passes through verbatim ("none" must
    // not fold to auto); unknown object type -> "auto".
    if let Some(s) = as_str(tc) {
        return Some(str_val(s));
    }
    if !matches!(tc, Value::Object(_)) {
        return None;
    }
    match str_or(&get(tc, "type"), "") {
        "any" => Some(str_val("required")),
        "none" => Some(str_val("none")),
        "tool" => Some(obj(vec![
            mem("type", str_val("function")),
            mem("function", obj(vec![mem("name", get(tc, "name"))])),
        ])),
        _ => Some(str_val("auto")),
    }
}

fn preserve_tool_fields(mut tool: Value, def: &Value) -> Value {
    for key in [
        "strict",
        "cache_control",
        "defer_loading",
        "allowed_callers",
        "input_examples",
    ] {
        let v = get(def, key);
        if !nullish(&v) {
            tool = with(&tool, key, v);
        }
    }
    tool
}
