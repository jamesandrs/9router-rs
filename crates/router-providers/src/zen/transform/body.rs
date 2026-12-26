use router_translator::value::Value;

pub(super) fn obj_get<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    let Value::Object(members) = value else {
        return None;
    };
    members.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v)
}

pub(super) fn obj_set(value: &mut Value, key: &str, new: Value) {
    if let Value::Object(members) = value {
        members.retain(|(k, _)| k != key);
        members.push((key.to_string(), new));
    }
}

pub(super) fn obj_delete(value: &mut Value, key: &str) {
    if let Value::Object(members) = value {
        members.retain(|(k, _)| k != key);
    }
}

pub(super) fn as_array(value: Option<&Value>) -> Option<&Vec<Value>> {
    match value {
        Some(Value::Array(items)) => Some(items),
        _ => None,
    }
}

pub(super) fn truthy_any(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null | Value::Undefined) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Number(_)) => value
            .and_then(Value::as_f64)
            .is_some_and(|f| f != 0.0 && !f.is_nan()),
        Some(_) => true,
    }
}

/// Go map shape: duplicate keys last-wins, numbers float64. `None`
/// when a number overflows float64 (Go unmarshal error).
#[must_use]
pub fn normalize_go_body(value: &Value) -> Option<Value> {
    match value {
        Value::Number(_) => {
            let f = value.as_f64()?;
            if f.is_finite() {
                Some(Value::float(f))
            } else {
                None
            }
        }
        Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(normalize_go_body(item)?);
            }
            Some(Value::Array(out))
        }
        Value::Object(members) => {
            let mut out: Vec<(String, Value)> = Vec::new();
            for (key, val) in members {
                let normalized = normalize_go_body(val)?;
                out.retain(|(k, _)| k != key);
                out.push((key.clone(), normalized));
            }
            Some(Value::Object(out))
        }
        other => Some(other.clone()),
    }
}

/// Go `encoding/json` marshal: sorted keys, HTML escaping, float64
/// formatting. Used for retargeted argument strings and retry-shape
/// comparison; the executor's ordered marshal is separate.
#[must_use]
pub fn go_marshal(value: &Value) -> String {
    match value {
        Value::Null | Value::Undefined => "null".to_string(),
        Value::Bool(true) => "true".to_string(),
        Value::Bool(false) => "false".to_string(),
        Value::Number(_) => value.as_f64().filter(|f| f.is_finite()).map_or_else(
            || "null".to_string(),
            router_translator::ordered::format_go_float,
        ),
        Value::String(s) => Value::from(s.as_str())
            .to_json_string()
            .replace('<', "\\u003c")
            .replace('>', "\\u003e")
            .replace('&', "\\u0026"),
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(go_marshal).collect();
            format!("[{}]", parts.join(","))
        }
        Value::Object(members) => {
            // Go map: last duplicate wins, keys sorted.
            let mut deduped: Vec<(&String, &Value)> = Vec::new();
            for (key, val) in members {
                deduped.retain(|(k, _)| *k != key);
                deduped.push((key, val));
            }
            deduped.sort_by(|a, b| a.0.cmp(b.0));
            let parts: Vec<String> = deduped
                .iter()
                .map(|(k, v)| format!("{}:{}", go_marshal(&Value::from(k.as_str())), go_marshal(v)))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
    }
}
