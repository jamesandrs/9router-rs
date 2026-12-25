//! Shared body-shaping helpers for the executor cores.

use router_translator::value::Value;

pub(super) fn obj_members(value: &Value) -> Option<&Vec<(String, Value)>> {
    match value {
        Value::Object(members) => Some(members),
        _ => None,
    }
}

pub(super) fn without_keys(body: &Value, keys: &[&str]) -> Value {
    match body {
        Value::Object(members) => Value::Object(
            members
                .iter()
                .filter(|(k, _)| !keys.contains(&k.as_str()))
                .cloned()
                .collect(),
        ),
        other => other.clone(),
    }
}

pub(super) fn message(role: &str, content: &str) -> Value {
    Value::Object(vec![
        ("role".to_string(), Value::from(role)),
        ("content".to_string(), Value::from(content)),
    ])
}
