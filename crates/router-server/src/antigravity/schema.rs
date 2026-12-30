//! JSON-Schema -> Gemini `Schema` proto sanitizing
//! for Antigravity function declarations.

use serde_json::{Value, json};

/// Gemini `Schema` proto types. The proto `type` field
/// is a scalar enum, not a JSON-Schema union: agent
/// clients send `type: ["string", "null"]` (and other
/// JSON-Schema keywords the proto does not know), and
/// CCA rejects the whole request with `Unknown name
/// "type" at '...parameters.properties[N].value': Proto
/// field is not repeating, cannot start list` (Harry
/// device, `ag/gemini-helium-high` 400 -> fallback).
const SCHEMA_TYPES: [&str; 6] = ["string", "number", "integer", "boolean", "array", "object"];

fn merge_schema(
    mut base: serde_json::Map<String, Value>,
    overlay: serde_json::Map<String, Value>,
) -> serde_json::Map<String, Value> {
    for (key, value) in overlay {
        match (key.as_str(), base.get_mut(&key), value) {
            ("properties", Some(Value::Object(existing)), Value::Object(extra)) => {
                existing.extend(extra);
            }
            ("required", Some(Value::Array(existing)), Value::Array(extra)) => {
                for item in extra {
                    if !existing.contains(&item) {
                        existing.push(item);
                    }
                }
            }
            ("nullable", Some(Value::Bool(existing)), Value::Bool(extra)) => {
                *existing = *existing || extra;
            }
            (_, _, value) => {
                base.insert(key, value);
            }
        }
    }
    base
}

fn is_null_schema(value: &Value) -> bool {
    value.get("type").and_then(Value::as_str) == Some("null")
        || value.get("const") == Some(&Value::Null)
        || value
            .get("enum")
            .and_then(Value::as_array)
            .is_some_and(|values| values.iter().all(Value::is_null))
}

type SchemaMap = serde_json::Map<String, Value>;

fn siblings_without(map: &SchemaMap, key: &str) -> SchemaMap {
    map.iter()
        .filter(|(name, _)| name.as_str() != key)
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect()
}

fn resolve_ref(map: &SchemaMap, defs: &SchemaMap, depth: usize) -> Option<SchemaMap> {
    let target = map
        .get("$ref")
        .and_then(Value::as_str)
        .and_then(|reference| reference.rsplit('/').next())
        .and_then(|name| defs.get(name))?;
    let resolved = gemini_schema(target, defs, depth + 1);
    let siblings = siblings_without(map, "$ref");
    if siblings.is_empty() {
        return Some(resolved);
    }
    let overlay = gemini_schema(&Value::Object(siblings), defs, depth + 1);
    Some(merge_schema(resolved, overlay))
}

fn composition_schema(map: &SchemaMap, defs: &SchemaMap, depth: usize) -> Option<SchemaMap> {
    for composition in ["allOf", "anyOf", "oneOf"] {
        let Some(variants) = map.get(composition).and_then(Value::as_array) else {
            continue;
        };
        let siblings = siblings_without(map, composition);
        let overlay = gemini_schema(&Value::Object(siblings), defs, depth + 1);
        if composition == "allOf" {
            let merged = variants.iter().fold(SchemaMap::new(), |acc, variant| {
                merge_schema(acc, gemini_schema(variant, defs, depth + 1))
            });
            return Some(merge_schema(merged, overlay));
        }
        let mut nullable = variants.iter().any(is_null_schema);
        let live: Vec<SchemaMap> = variants
            .iter()
            .filter(|variant| !is_null_schema(variant))
            .map(|variant| gemini_schema(variant, defs, depth + 1))
            .collect();
        // A variant can carry nullability itself
        // (`enum: ["y", null]`); merging must keep it.
        nullable = nullable
            || live
                .iter()
                .any(|variant| variant.get("nullable") == Some(&json!(true)));
        let mut picked = if live.len() > 1 && live.iter().all(|v| v.contains_key("enum")) {
            let mut merged = live[0].clone();
            let mut values: Vec<Value> = Vec::new();
            for variant in &live {
                if let Some(Value::Array(items)) = variant.get("enum") {
                    for item in items {
                        if !values.contains(item) {
                            values.push(item.clone());
                        }
                    }
                }
            }
            merged.insert("enum".into(), Value::Array(values));
            merged
        } else {
            live.into_iter().next().unwrap_or_default()
        };
        if nullable {
            picked.insert("nullable".into(), json!(true));
            if picked.len() == 1 {
                picked.insert("type".into(), json!("string"));
            }
        }
        return Some(merge_schema(picked, overlay));
    }
    None
}

/// Declared type + nullability. Union lists collapse
/// to one type, preferring the type the structure
/// describes (`properties` -> object, `items` ->
/// array) over list order.
fn declared_type(map: &SchemaMap) -> (Option<String>, bool) {
    let mut nullable = map
        .get("nullable")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let schema_type = match map.get("type") {
        Some(Value::String(name)) if SCHEMA_TYPES.contains(&name.as_str()) => Some(name.clone()),
        Some(Value::String(name)) if name == "null" => {
            nullable = true;
            None
        }
        Some(Value::Array(names)) => {
            let names: Vec<&str> = names.iter().filter_map(Value::as_str).collect();
            nullable = nullable || names.contains(&"null");
            let candidates: Vec<&str> = names
                .into_iter()
                .filter(|name| SCHEMA_TYPES.contains(name))
                .collect();
            if map.contains_key("properties") && candidates.contains(&"object") {
                Some("object".into())
            } else if (map.contains_key("items") || map.contains_key("prefixItems"))
                && candidates.contains(&"array")
            {
                Some("array".into())
            } else {
                candidates.first().map(|name| (*name).to_string())
            }
        }
        _ => None,
    };
    (schema_type, nullable)
}

fn enum_values(map: &SchemaMap, nullable: &mut bool) -> Vec<Value> {
    let mut values: Vec<Value> = Vec::new();
    if let Some(constant) = map.get("const") {
        if constant.is_null() {
            *nullable = true;
        } else {
            values.push(constant.clone());
        }
    }
    if let Some(items) = map.get("enum").and_then(Value::as_array) {
        for item in items {
            if item.is_null() {
                *nullable = true;
            } else if !values.contains(item) {
                values.push(item.clone());
            }
        }
    }
    values
}

fn inferred_type(map: &SchemaMap, values: &[Value]) -> Option<String> {
    if map.contains_key("properties") {
        return Some("object".into());
    }
    if map.contains_key("items") || map.contains_key("prefixItems") {
        return Some("array".into());
    }
    values.first().map(|first| {
        match first {
            Value::Bool(_) => "boolean",
            Value::Number(n) if n.is_i64() || n.is_u64() => "integer",
            Value::Number(_) => "number",
            Value::Array(_) => "array",
            Value::Object(_) => "object",
            _ => "string",
        }
        .to_string()
    })
}

fn insert_scalar_fields(out: &mut SchemaMap, map: &SchemaMap) {
    for key in ["description", "title", "format", "pattern"] {
        if let Some(text) = map.get(key).and_then(Value::as_str) {
            out.insert(key.into(), json!(text));
        }
    }
    for key in [
        "minItems",
        "maxItems",
        "minLength",
        "maxLength",
        "minProperties",
        "maxProperties",
    ] {
        if let Some(count) = map.get(key).and_then(Value::as_u64) {
            out.insert(key.into(), json!(count));
        }
    }
    for (key, exclusive) in [
        ("minimum", "exclusiveMinimum"),
        ("maximum", "exclusiveMaximum"),
    ] {
        let bound = map
            .get(key)
            .filter(|v| v.as_f64().is_some_and(f64::is_finite))
            .or_else(|| {
                map.get(exclusive)
                    .filter(|v| v.as_f64().is_some_and(f64::is_finite))
            });
        if let Some(bound) = bound {
            out.insert(key.into(), bound.clone());
        }
    }
    for key in ["default", "example"] {
        if let Some(example) = map.get(key) {
            out.insert(key.into(), example.clone());
        }
    }
}

fn insert_structure_fields(out: &mut SchemaMap, map: &SchemaMap, defs: &SchemaMap, depth: usize) {
    let mut property_names: Vec<String> = Vec::new();
    let has_properties = map.get("properties").is_some_and(Value::is_object);
    if let Some(properties) = map.get("properties").and_then(Value::as_object) {
        let sanitized: SchemaMap = properties
            .iter()
            .map(|(name, schema)| {
                property_names.push(name.clone());
                (
                    name.clone(),
                    Value::Object(gemini_schema(schema, defs, depth + 1)),
                )
            })
            .collect();
        out.insert("properties".into(), Value::Object(sanitized));
    }
    if let Some(ordering) = map.get("propertyOrdering").and_then(Value::as_array) {
        let ordering: Vec<Value> = ordering
            .iter()
            .filter(|name| {
                name.as_str()
                    .is_some_and(|name| property_names.iter().any(|known| known == name))
            })
            .cloned()
            .collect();
        if !ordering.is_empty() {
            out.insert("propertyOrdering".into(), Value::Array(ordering));
        }
    }
    if let Some(required) = map.get("required").and_then(Value::as_array) {
        let mut names: Vec<Value> = Vec::new();
        for name in required.iter().filter_map(Value::as_str) {
            if (!has_properties || property_names.iter().any(|known| known == name))
                && !names.contains(&json!(name))
            {
                names.push(json!(name));
            }
        }
        if !names.is_empty() {
            out.insert("required".into(), Value::Array(names));
        }
    }
    let items = map.get("items").or_else(|| {
        map.get("prefixItems")
            .and_then(Value::as_array)
            .and_then(|tuple| tuple.first())
    });
    match items {
        Some(Value::Array(tuple)) => {
            let first = tuple.first().map_or_else(SchemaMap::new, |schema| {
                gemini_schema(schema, defs, depth + 1)
            });
            out.insert("items".into(), Value::Object(first));
        }
        Some(schema) => {
            out.insert(
                "items".into(),
                Value::Object(gemini_schema(schema, defs, depth + 1)),
            );
        }
        None if out.get("type").and_then(Value::as_str) == Some("array") => {
            out.insert("items".into(), json!({}));
        }
        None => {}
    }
}

/// One JSON-Schema node -> Gemini `Schema` proto JSON.
/// Whitelist only: union `type` lists collapse to the
/// first non-null type plus `nullable`, `anyOf`/`oneOf`
/// collapse to the first non-null variant (enum unions
/// merge), `allOf` merges, local `$ref` resolves
/// against the parameter root's `$defs`, `const`
/// becomes a one-value `enum`, and keywords the proto
/// cannot parse (`additionalProperties`, `$schema`,
/// `not`, ...) drop instead of 400ing the request.
fn gemini_schema(value: &Value, defs: &SchemaMap, depth: usize) -> SchemaMap {
    let mut out = SchemaMap::new();
    if depth > 32 {
        return out;
    }
    let Some(map) = value.as_object() else {
        return out;
    };
    if let Some(resolved) = resolve_ref(map, defs, depth) {
        return resolved;
    }
    if let Some(composed) = composition_schema(map, defs, depth) {
        return composed;
    }
    let (declared, mut nullable) = declared_type(map);
    let values = enum_values(map, &mut nullable);
    if let Some(name) = declared.or_else(|| inferred_type(map, &values)) {
        out.insert("type".into(), json!(name));
    }
    if nullable {
        out.insert("nullable".into(), json!(true));
    }
    if !values.is_empty() {
        out.insert("enum".into(), Value::Array(values));
    }
    insert_scalar_fields(&mut out, map);
    insert_structure_fields(&mut out, map, defs, depth);
    out
}

/// Tool `parameters` -> Gemini function-declaration
/// parameters: always an object schema, sanitized by
/// [`gemini_schema`] with the root's `$defs` in scope.
pub(crate) fn gemini_tool_parameters(parameters: Option<&Value>) -> Value {
    let Some(parameters) = parameters else {
        return json!({ "type": "object", "properties": {} });
    };
    let mut defs = serde_json::Map::new();
    for key in ["$defs", "definitions"] {
        if let Some(found) = parameters.get(key).and_then(Value::as_object) {
            defs.extend(found.clone());
        }
    }
    let mut schema = gemini_schema(parameters, &defs, 0);
    schema.insert("type".into(), json!("object"));
    if !schema.contains_key("properties") {
        schema.insert("properties".into(), json!({}));
    }
    Value::Object(schema)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::gemini_tool_parameters;

    fn assert_no_type_list(value: &Value) {
        match value {
            Value::Object(map) => {
                assert!(
                    !matches!(map.get("type"), Some(Value::Array(_))),
                    "type list survived: {value}"
                );
                for nested in map.values() {
                    assert_no_type_list(nested);
                }
            }
            Value::Array(items) => items.iter().for_each(assert_no_type_list),
            _ => {}
        }
    }

    #[test]
    fn tool_schema_union_types_sanitize_for_proto() {
        // Harry device: `ag/gemini-helium-high` 400
        // `Unknown name "type" at
        // '...parameters.properties[5].value': Proto
        // field is not repeating, cannot start list` —
        // agent tools send JSON-Schema union types and
        // keywords the Gemini Schema proto cannot parse.
        let parameters = json!({
            "type": "object",
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "additionalProperties": false,
            "required": ["path", "ghost"],
            "$defs": {
                "range": { "type": "object", "properties": {
                    "start": { "type": ["integer", "null"] }
                }, "required": ["start"] }
            },
            "properties": {
                "path": { "type": ["string", "null"], "description": "file" },
                "mode": { "anyOf": [
                    { "type": "string", "enum": ["a", "b"] },
                    { "type": "null" }
                ]},
                "count": { "type": ["null", "integer"], "exclusiveMinimum": 0 },
                "tags": { "type": ["array", "null"],
                    "items": { "type": ["string", "number"] } },
                "kind": { "const": "edit" },
                "span": { "$ref": "#/$defs/range" },
                "choice": { "oneOf": [
                    { "enum": ["x"] }, { "enum": ["y", null] }
                ]},
                "nested": { "type": "object", "additionalProperties": false,
                    "properties": {
                        "flag": { "type": ["boolean", "null"] }
                    } }
            }
        });
        let sanitized = gemini_tool_parameters(Some(&parameters));
        let params = &sanitized;
        assert_no_type_list(params);
        assert_eq!(params["type"], "object");
        assert!(params.get("$schema").is_none());
        assert!(params.get("additionalProperties").is_none());
        assert!(params.get("$defs").is_none());
        assert_eq!(params["required"], json!(["path"]));
        let props = &params["properties"];
        assert_eq!(props["path"]["type"], "string");
        assert_eq!(props["path"]["nullable"], true);
        assert_eq!(props["path"]["description"], "file");
        assert_eq!(props["mode"]["type"], "string");
        assert_eq!(props["mode"]["enum"], json!(["a", "b"]));
        assert_eq!(props["mode"]["nullable"], true);
        assert_eq!(props["count"]["type"], "integer");
        assert_eq!(props["count"]["nullable"], true);
        assert_eq!(props["count"]["minimum"], 0);
        assert_eq!(props["tags"]["type"], "array");
        assert_eq!(props["tags"]["items"]["type"], "string");
        assert_eq!(props["kind"]["enum"], json!(["edit"]));
        assert_eq!(props["kind"]["type"], "string");
        assert_eq!(props["span"]["properties"]["start"]["type"], "integer");
        assert_eq!(props["span"]["properties"]["start"]["nullable"], true);
        assert_eq!(props["choice"]["enum"], json!(["x", "y"]));
        assert_eq!(props["choice"]["nullable"], true);
        assert!(props["nested"].get("additionalProperties").is_none());
        assert_eq!(props["nested"]["properties"]["flag"]["type"], "boolean");
        // No parameters at all still declares an object.
        assert_eq!(
            gemini_tool_parameters(None),
            json!({ "type": "object", "properties": {} })
        );
    }
}
