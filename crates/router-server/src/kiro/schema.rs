//! Kiro tool-spec normalization. The gateway answers
//! `400 Improperly formed request.` for tool names over
//! 64 chars / outside `[A-Za-z0-9_-]`, descriptions over
//! its cap, `additionalProperties`, and empty `required`
//! arrays (reference behavior, checked firsthand in
//! 9Router/OmniRoute; clean-room, nothing copied).

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use super::text;

pub(super) const NAME_MAX: usize = 64;
pub(super) const DESCRIPTION_MAX: usize = 10_237;
pub(super) const ID_MAX: usize = 64;

fn trim_chars(value: &str, limit: usize) -> String {
    value.chars().take(limit).collect()
}

/// Client tool name -> Kiro-safe unique name. Reverse
/// map (safe -> client) restores streamed/buffered
/// tool-call names for the client.
pub(super) fn tool_specs(parsed: &Value) -> (Vec<Value>, BTreeMap<String, String>) {
    let mut specs = Vec::new();
    let mut reverse = BTreeMap::new();
    let mut seen_raw: BTreeSet<String> = BTreeSet::new();
    let mut used: BTreeSet<String> = BTreeSet::new();
    let Some(tools) = parsed.get("tools").and_then(Value::as_array) else {
        return (specs, reverse);
    };
    for (index, tool) in tools.iter().enumerate() {
        let function = tool.get("function").unwrap_or(tool);
        let raw = text(function, "name");
        if raw.trim().is_empty() || !seen_raw.insert(raw.clone()) {
            continue;
        }
        let cleaned: String = raw
            .trim()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let cleaned = cleaned.trim_matches('_');
        let fallback = format!("tool_{}", index + 1);
        let base = trim_chars(
            if cleaned.is_empty() {
                &fallback
            } else {
                cleaned
            },
            NAME_MAX,
        );
        let mut name = base.clone();
        let mut suffix = 2;
        while used.contains(&name) {
            let tail = format!("_{suffix}");
            suffix += 1;
            name = format!(
                "{}{tail}",
                trim_chars(&base, NAME_MAX.saturating_sub(tail.len()))
            );
        }
        used.insert(name.clone());
        if name != raw {
            reverse.insert(name.clone(), raw.clone());
        }
        let description = text(function, "description");
        let description = if description.is_empty() {
            format!("Tool: {raw}")
        } else {
            description
        };
        let schema = function
            .get("parameters")
            .or_else(|| tool.get("input_schema"))
            .cloned()
            .unwrap_or_else(|| json!({"type": "object"}));
        specs.push(json!({
            "toolSpecification": {
                "name": name,
                "description": trim_chars(&description, DESCRIPTION_MAX),
                "inputSchema": { "json": root_schema(&schema) }
            }
        }));
    }
    (specs, reverse)
}

/// Forward map (client -> safe) for history tool uses.
pub(super) fn forward_name_map(
    specs: &[Value],
    reverse: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut map: BTreeMap<String, String> = reverse
        .iter()
        .map(|(safe, raw)| (raw.clone(), safe.clone()))
        .collect();
    for spec in specs {
        if let Some(name) = spec
            .pointer("/toolSpecification/name")
            .and_then(Value::as_str)
        {
            map.entry(name.to_string())
                .or_insert_with(|| name.to_string());
        }
    }
    map
}

fn clean(value: &Value, depth: usize) -> Value {
    if depth > 32 {
        return json!({});
    }
    match value {
        Value::Array(items) => Value::Array(items.iter().map(|v| clean(v, depth + 1)).collect()),
        Value::Object(map) => {
            // Unsupported composition keywords make the
            // gateway reject the whole request; collapse
            // to the first non-null variant, siblings win.
            for key in ["anyOf", "oneOf"] {
                if let Some(variants) = map.get(key).and_then(Value::as_array) {
                    let picked = variants
                        .iter()
                        .find(|v| v.get("type").and_then(Value::as_str) != Some("null"))
                        .map_or_else(|| json!({}), |v| clean(v, depth + 1));
                    let mut out = match picked {
                        Value::Object(inner) => inner,
                        _ => serde_json::Map::new(),
                    };
                    for (k, v) in map {
                        if k != key && k != "additionalProperties" {
                            out.insert(k.clone(), clean(v, depth + 1));
                        }
                    }
                    return Value::Object(out);
                }
            }
            let mut out = serde_json::Map::new();
            for (key, child) in map {
                match key.as_str() {
                    // Gateway-rejecting / meta keywords.
                    "additionalProperties"
                    | "$schema"
                    | "$id"
                    | "$defs"
                    | "definitions"
                    | "if"
                    | "then"
                    | "else"
                    | "not"
                    | "unevaluatedProperties" => {}
                    "required" if child.as_array().is_some_and(Vec::is_empty) => {}
                    "type" => {
                        // Union type lists collapse to the
                        // first non-null scalar type.
                        let scalar = match child {
                            Value::String(name) => Some(name.clone()),
                            Value::Array(names) => names
                                .iter()
                                .filter_map(Value::as_str)
                                .find(|name| *name != "null")
                                .map(str::to_string),
                            _ => None,
                        };
                        if let Some(name) = scalar.filter(|n| n != "null") {
                            out.insert(key.clone(), json!(name));
                        }
                    }
                    _ => {
                        out.insert(key.clone(), clean(child, depth + 1));
                    }
                }
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn root_schema(schema: &Value) -> Value {
    let mut cleaned = match clean(schema, 0) {
        Value::Object(map) => map,
        _ => serde_json::Map::new(),
    };
    cleaned.insert("type".into(), json!("object"));
    if !matches!(cleaned.get("properties"), Some(Value::Object(_))) {
        cleaned.insert("properties".into(), json!({}));
    }
    if let Some(required) = cleaned.get("required").and_then(Value::as_array).cloned() {
        let properties: BTreeSet<String> = cleaned
            .get("properties")
            .and_then(Value::as_object)
            .map_or_else(BTreeSet::new, |map| map.keys().cloned().collect());
        let mut kept: Vec<Value> = Vec::new();
        for name in required.iter().filter_map(Value::as_str) {
            if properties.contains(name) && !kept.iter().any(|v| v.as_str() == Some(name)) {
                kept.push(json!(name));
            }
        }
        if kept.is_empty() {
            cleaned.remove("required");
        } else {
            cleaned.insert("required".into(), Value::Array(kept));
        }
    }
    Value::Object(cleaned)
}

/// Kiro-safe unique tool-use id within one conversation.
pub(super) fn reserve_id(
    raw: &str,
    turn: usize,
    call: usize,
    name: &str,
    used: &mut BTreeSet<String>,
) -> String {
    let sanitized: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    let fallback = format!("call_msg{turn}_tc{call}_{name}");
    let base = trim_chars(
        if sanitized.is_empty() {
            &fallback
        } else {
            &sanitized
        },
        ID_MAX,
    );
    let mut candidate = base.clone();
    let mut suffix = 2;
    while used.contains(&candidate) {
        let tail = format!("_{suffix}");
        suffix += 1;
        candidate = format!(
            "{}{tail}",
            trim_chars(&base, ID_MAX.saturating_sub(tail.len()))
        );
    }
    used.insert(candidate.clone());
    candidate
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specs_sanitize_name_description_schema() {
        let long_name = format!("mcp__{}", "x".repeat(80));
        let parsed = json!({"tools": [
            {"type": "function", "function": {
                "name": long_name,
                "description": "d".repeat(20_000),
                "parameters": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["path", "ghost", "path"],
                    "properties": {
                        "path": {"type": ["string", "null"],
                                 "additionalProperties": false},
                        "mode": {"anyOf": [{"type": "null"},
                                            {"type": "string"}]}
                    }
                }
            }},
            {"type": "function", "function": {
                "name": "a/b c", "description": "",
                "parameters": {"type": "object", "required": []}
            }}
        ]});
        let (specs, reverse) = tool_specs(&parsed);
        let first = &specs[0]["toolSpecification"];
        assert_eq!(first["name"].as_str().unwrap().chars().count(), 64);
        assert_eq!(
            first["description"].as_str().unwrap().chars().count(),
            DESCRIPTION_MAX
        );
        let schema = &first["inputSchema"]["json"];
        assert!(schema.get("additionalProperties").is_none());
        assert_eq!(schema["required"], json!(["path"]));
        assert_eq!(schema["properties"]["path"]["type"], "string");
        assert_eq!(schema["properties"]["mode"]["type"], "string");
        assert_eq!(specs[1]["toolSpecification"]["name"], "a_b_c");
        assert!(
            specs[1]["toolSpecification"]["inputSchema"]["json"]
                .get("required")
                .is_none()
        );
        assert_eq!(reverse.len(), 2);
    }
}
