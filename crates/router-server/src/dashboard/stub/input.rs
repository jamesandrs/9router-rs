use serde_json::{Map, Value};

pub(super) fn parse_object(body: &str) -> Option<Map<String, Value>> {
    match serde_json::from_str::<Value>(body) {
        Ok(Value::Object(map)) => Some(map),
        _ => None,
    }
}

/// Go typed-struct decode: a `null` body decodes to the zero
/// struct, not an error.
pub(super) fn parse_object_or_null(body: &str) -> Option<Map<String, Value>> {
    if body.trim() == "null" {
        return Some(Map::new());
    }
    parse_object(body)
}

/// Go typed-struct decode rejects a present non-string field.
pub(super) fn typed_string_fields(payload: &Map<String, Value>, fields: &[&str]) -> bool {
    fields.iter().all(|field| {
        matches!(
            payload.get(*field),
            None | Some(Value::Null | Value::String(_))
        )
    })
}

pub(super) fn raw_object_mut<'a>(
    raw: &'a mut Map<String, Value>,
    key: &str,
) -> &'a mut Map<String, Value> {
    if !matches!(raw.get(key), Some(Value::Object(_))) {
        raw.insert(key.to_string(), Value::Object(Map::new()));
    }
    match raw.get_mut(key) {
        Some(Value::Object(map)) => map,
        _ => unreachable!("just inserted an object"),
    }
}

/// Go `providers.ResolveAlias` for the two lanes this router
/// serves; any other spelling is its own canonical id.
#[must_use]
pub fn canonical_provider(provider: &str) -> String {
    match provider.trim() {
        "oc" => "opencode".to_string(),
        "kc" => "kilocode".to_string(),
        "antigravity" | "ag" | "agy" => "antigravity-cli".to_string(),
        other => other.to_string(),
    }
}

/// Percent-decode one path segment (Go `url.PathUnescape`
/// with the raw segment as fallback), trimmed.
#[must_use]
pub fn unescape_segment(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push(hi * 16 + lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_or_else(|_| raw.trim().to_string(), |s| s.trim().to_string())
}

fn hex_val(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}
