//! `WorkBuddy` JSON-Schema normalization (Go
//! `workbuddy_schema.go`, upstream `fitSchema`/`fitShape`):
//! the gateway rejects NUL escapes in patterns, tuple
//! `items` arrays, enum/type mismatches and boolean
//! sub-schemas (error 11133).

use serde_json::{Map, Value, json};

const MAX_DEPTH: usize = 64;
const TYPES: [&str; 7] = [
    "string", "number", "integer", "boolean", "object", "array", "null",
];
const SUB_ONE: [&str; 11] = [
    "items",
    "additionalItems",
    "unevaluatedItems",
    "contains",
    "not",
    "if",
    "then",
    "else",
    "propertyNames",
    "additionalProperties",
    "unevaluatedProperties",
];
const SUB_LIST: [&str; 4] = ["anyOf", "oneOf", "allOf", "prefixItems"];
const SUB_MAP: [&str; 5] = [
    "properties",
    "patternProperties",
    "$defs",
    "definitions",
    "dependentSchemas",
];

fn bool_slot(key: &str) -> bool {
    matches!(key, "additionalProperties" | "unevaluatedProperties")
}

/// Structural layer: tuple items collapse, NUL escapes
/// become `\u0000`. Returns whether anything changed.
fn fit_schema(schema: &mut Map<String, Value>, depth: usize) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    let mut changed = fit_nul_pattern(schema);
    changed = fit_tuple_items(schema) || changed;
    for value in schema.values_mut() {
        match value {
            Value::Object(sub) => {
                if fit_schema(sub, depth + 1) {
                    changed = true;
                }
            }
            Value::Array(list) => {
                for item in list {
                    if let Value::Object(sub) = item
                        && fit_schema(sub, depth + 1)
                    {
                        changed = true;
                    }
                }
            }
            _ => {}
        }
    }
    changed
}

fn fit_nul_pattern(schema: &mut Map<String, Value>) -> bool {
    let Some(pattern) = schema.get("pattern").and_then(Value::as_str) else {
        return false;
    };
    if !pattern.contains("\\0") {
        return false;
    }
    let pattern = pattern.to_string();
    let mut fixed = String::with_capacity(pattern.len());
    let bytes = pattern.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() && bytes[i + 1] == b'0' {
            // `\0` before a digit is an octal escape already
            // valid upstream; keep it and its digits verbatim.
            if i + 2 < bytes.len() && bytes[i + 2].is_ascii_digit() {
                let mut end = i + 2;
                while end < bytes.len() && end < i + 5 && (b'0'..=b'7').contains(&bytes[end]) {
                    end += 1;
                }
                fixed.push_str(&pattern[i..end]);
                i = end;
                continue;
            }
            fixed.push_str("\\u0000");
            i += 2;
            continue;
        }
        // Push one full char (pattern may carry UTF-8).
        let ch_len = pattern[i..].chars().next().map_or(1, char::len_utf8);
        fixed.push_str(&pattern[i..i + ch_len]);
        i += ch_len;
    }
    if fixed == pattern {
        return false;
    }
    schema.insert("pattern".into(), json!(fixed));
    true
}

fn fit_tuple_items(schema: &mut Map<String, Value>) -> bool {
    let Some(Value::Array(list)) = schema.get("items").cloned() else {
        return false;
    };
    let schemas: Vec<Value> = list.into_iter().filter(Value::is_object).collect();
    schema.remove("additionalItems");
    let items = match schemas.len() {
        0 => json!({}),
        1 => schemas.into_iter().next().unwrap_or_else(|| json!({})),
        _ => json!({"anyOf": schemas}),
    };
    schema.insert("items".into(), items);
    true
}

/// Vocabulary layer: type sets shrink, `required` keeps
/// strings, mixed enums split, boolean sub-schemas take
/// their object spelling.
fn fit_shape(schema: &mut Map<String, Value>, depth: usize) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    let mut changed = fit_type(schema);
    changed = fit_required(schema) || changed;
    changed = fit_enum(schema) || changed;
    for key in SUB_ONE {
        if let Some(slot) = schema.get_mut(key)
            && fit_slot(slot, key, depth)
        {
            changed = true;
        }
    }
    for key in SUB_LIST {
        if let Some(Value::Array(list)) = schema.get_mut(key) {
            for slot in list.iter_mut() {
                if fit_slot(slot, key, depth) {
                    changed = true;
                }
            }
        }
    }
    for key in SUB_MAP {
        if let Some(Value::Object(map)) = schema.get_mut(key) {
            let names: Vec<String> = map.keys().cloned().collect();
            for name in names {
                if let Some(slot) = map.get_mut(&name)
                    && fit_slot(slot, &name, depth)
                {
                    changed = true;
                }
            }
        }
    }
    changed
}

fn fit_slot(slot: &mut Value, key: &str, depth: usize) -> bool {
    let mut changed = false;
    if let Value::Bool(b) = *slot
        && !bool_slot(key)
    {
        *slot = if b { json!({}) } else { json!({"not": {}}) };
        changed = true;
    }
    if let Value::Object(sub) = slot
        && fit_shape(sub, depth + 1)
    {
        changed = true;
    }
    changed
}

fn fit_type(schema: &mut Map<String, Value>) -> bool {
    let Some(raw) = schema.get("type").cloned() else {
        return false;
    };
    let list: Vec<Value> = match &raw {
        Value::Array(list) => list.clone(),
        other => vec![other.clone()],
    };
    let mut uniq: Vec<String> = Vec::new();
    for item in &list {
        let Some(s) = item.as_str() else { continue };
        let s = s.to_ascii_lowercase();
        if TYPES.contains(&s.as_str()) && !uniq.contains(&s) {
            uniq.push(s);
        }
    }
    let want: Option<Value> = match uniq.len() {
        0 => None,
        1 => Some(json!(uniq[0])),
        _ => Some(json!(uniq)),
    };
    match want {
        None => {
            schema.remove("type");
            true
        }
        Some(want) if want == raw => false,
        Some(want) => {
            schema.insert("type".into(), want);
            true
        }
    }
}

fn fit_required(schema: &mut Map<String, Value>) -> bool {
    let Some(raw) = schema.get("required").cloned() else {
        return false;
    };
    let Value::Array(list) = raw else {
        schema.remove("required");
        return true;
    };
    let kept: Vec<Value> = list.iter().filter(|v| v.is_string()).cloned().collect();
    if kept.len() == list.len() {
        return false;
    }
    schema.insert("required".into(), Value::Array(kept));
    true
}

fn declared_types(schema: &Map<String, Value>) -> Vec<String> {
    match schema.get("type") {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(list)) => list
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    }
}

fn value_type(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(n) => {
            if n.as_i64().is_some() || n.as_u64().is_some() {
                "integer"
            } else {
                "number"
            }
        }
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn fit_enum(schema: &mut Map<String, Value>) -> bool {
    let Some(raw) = schema.get("enum").cloned() else {
        return false;
    };
    let Value::Array(list) = raw else {
        schema.remove("enum");
        return true;
    };
    if list.is_empty() {
        schema.remove("enum");
        return true;
    }
    let non_null = declared_types(schema)
        .iter()
        .filter(|t| t.as_str() != "null")
        .count();
    if non_null == 1 {
        return false;
    }
    // Group by JSON type, integer folding into number.
    let mut groups: Vec<(&'static str, Vec<Value>)> = Vec::new();
    for value in list {
        let ty = value_type(&value);
        if let Some((_, bucket)) = groups.iter_mut().find(|(t, _)| *t == ty) {
            bucket.push(value);
        } else {
            groups.push((ty, vec![value]));
        }
    }
    if let Some(pos) = groups.iter().position(|(t, _)| *t == "integer") {
        let (_, ints) = groups.remove(pos);
        if let Some((_, nums)) = groups.iter_mut().find(|(t, _)| *t == "number") {
            nums.extend(ints);
        } else {
            groups.push(("number", ints));
        }
    }
    let has_null = groups.iter().any(|(t, _)| *t == "null");
    groups.retain(|(t, _)| *t != "null");
    if groups.len() <= 1 {
        let only = groups.first().map(|(t, _)| *t);
        let ty = match (only, has_null) {
            (None, _) => json!("null"),
            (Some(only), true) => json!([only, "null"]),
            (Some(only), false) => json!(only),
        };
        schema.insert("type".into(), ty);
        return true;
    }
    let mut split: Vec<Value> = groups
        .into_iter()
        .map(|(ty, values)| json!({"type": ty, "enum": values}))
        .collect();
    if has_null {
        split.push(json!({"type": "null"}));
    }
    schema.remove("enum");
    schema.remove("type");
    if schema.get("anyOf").is_some_and(Value::is_array) {
        let all_of = schema
            .entry("allOf".to_string())
            .or_insert_with(|| json!([]));
        if let Value::Array(list) = all_of {
            list.push(json!({"anyOf": split}));
        }
    } else {
        schema.insert("anyOf".into(), Value::Array(split));
    }
    true
}

/// Repair every tool's parameters schema, nested
/// `{type:"function",function:{…}}` and flat spellings
/// (Go `fitWorkbuddyTools`).
pub(crate) fn fit_tools(body: &mut Map<String, Value>) {
    let Some(Value::Array(tools)) = body.get_mut("tools") else {
        return;
    };
    for tool in tools.iter_mut() {
        let Value::Object(tool) = tool else { continue };
        let target: Option<&mut Map<String, Value>> =
            if let Some(Value::Object(fn_obj)) = tool.get_mut("function") {
                Some(fn_obj)
            } else if tool.get("type").and_then(Value::as_str) == Some("function")
                && tool.get("name").is_some_and(Value::is_string)
            {
                Some(tool)
            } else {
                None
            };
        let Some(fn_obj) = target else { continue };
        match fn_obj.get_mut("parameters") {
            Some(Value::Object(params)) => {
                if !fit_schema(params, 0) {
                    fit_shape(params, 0);
                }
            }
            _ => {
                fn_obj.insert(
                    "parameters".into(),
                    json!({"type": "object", "properties": {}}),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repaired(mut body: Value) -> Value {
        if let Value::Object(map) = &mut body {
            fit_tools(map);
        }
        body
    }

    #[test]
    fn schema_repairs() {
        // Structural layer (fitSchema): NUL pattern + tuple
        // items. Go quirk: a structural change skips the
        // shape layer for that parameters schema, so the
        // type set below stays untouched in this body.
        let body = repaired(json!({"tools":[{"type":"function","function":{
        "name":"f","parameters":{"type":"object","properties":{
            "a":{"type":["string","bogus","string"],"pattern":"x\\0y"},
            "b":{"type":"array","items":[{"type":"string"},{"type":"integer"}],
                 "additionalItems":false}
        }}}}]}));
        let props = &body["tools"][0]["function"]["parameters"]["properties"];
        assert_eq!(props["a"]["pattern"], "x\\u0000y");
        assert_eq!(props["a"]["type"], json!(["string", "bogus", "string"]));
        assert_eq!(
            props["b"]["items"]["anyOf"].as_array().map(Vec::len),
            Some(2)
        );
        assert!(props["b"].get("additionalItems").is_none());
        // Shape layer (fitShape) on a structurally clean
        // schema: type shrink, mixed enum split, boolean
        // slots, required filtering.
        let body = repaired(json!({"tools":[{"type":"function","function":{
        "name":"f","parameters":{"type":"object","properties":{
            "a":{"type":["string","bogus","string"]},
            "c":{"enum":[1,"two",null]},
            "d":{"type":"object","additionalProperties":false,
                 "properties":{"e":true}},
            "e":{"required":["x",3],"type":"object"}
        }}}}]}));
        let props = &body["tools"][0]["function"]["parameters"]["properties"];
        assert_eq!(props["a"]["type"], "string");
        assert!(props["c"].get("enum").is_none());
        assert_eq!(props["c"]["anyOf"].as_array().map(Vec::len), Some(3));
        assert_eq!(props["d"]["additionalProperties"], false, "bool slot stays");
        assert_eq!(props["d"]["properties"]["e"], json!({}));
        assert_eq!(props["e"]["required"], json!(["x"]));
        // Missing parameters get the empty object schema.
        let body = repaired(json!({"tools":[{"type":"function","function":{"name":"g"}}]}));
        assert_eq!(
            body["tools"][0]["function"]["parameters"],
            json!({"type":"object","properties":{}})
        );
    }
}
