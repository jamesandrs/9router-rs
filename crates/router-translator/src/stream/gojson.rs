use crate::json::ordered::format_go_float;
use crate::json::value::Value;

/// Go `encoding/json` map shape: objects dedupe last-wins, numbers
/// are `float64`. `None` where `json.Unmarshal` into
/// `map[string]any` would error (including an overflowing number
/// literal anywhere in the payload).
pub(super) fn go_any(value: &Value) -> Option<Value> {
    match value {
        Value::Null | Value::Bool(_) | Value::String(_) => Some(value.clone()),
        Value::Undefined => Some(Value::Null),
        Value::Number(literal) => {
            let f: f64 = literal.parse().ok()?;
            if !f.is_finite() {
                return None;
            }
            Some(Value::Number(format_go_float(f)))
        }
        Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(go_any(item)?);
            }
            Some(Value::Array(out))
        }
        Value::Object(members) => {
            let mut out: Vec<(String, Value)> = Vec::new();
            for (k, v) in members {
                let v = go_any(v)?;
                if let Some(slot) = out.iter_mut().find(|(key, _)| key == k) {
                    slot.1 = v;
                } else {
                    out.push((k.clone(), v));
                }
            }
            Some(Value::Object(out))
        }
    }
}

/// Go `encoding/json.Marshal` of a `map[string]any` value: keys
/// sorted, HTML escaping (`<`, `>`, `&`, U+2028/U+2029), `float64`
/// number formatting.
pub(super) fn go_json_marshal(value: &Value) -> String {
    let mut out = String::new();
    go_json_write(value, &mut out);
    out
}

fn go_json_write(value: &Value, out: &mut String) {
    match value {
        Value::Null | Value::Undefined => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        // Numbers here are already Go-formatted literals (go_any /
        // indexValue / envelope fallbacks).
        Value::Number(literal) => out.push_str(literal),
        Value::String(s) => go_json_string(s, out),
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                go_json_write(item, out);
            }
            out.push(']');
        }
        Value::Object(members) => {
            let mut sorted: Vec<&(String, Value)> = members.iter().collect();
            sorted.sort_by(|a, b| a.0.cmp(&b.0));
            out.push('{');
            for (i, (k, v)) in sorted.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                go_json_string(k, out);
                out.push(':');
                go_json_write(v, out);
            }
            out.push('}');
        }
    }
}

fn go_json_string(s: &str, out: &mut String) {
    use std::fmt::Write as _;
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}
