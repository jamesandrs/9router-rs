use super::input::{canonical_provider, parse_object_or_null, raw_object_mut, unescape_segment};
use crate::dashboard::writes::{WriteOutcome, error, ok, ok_no_write};
use serde_json::{Map, Value, json};

// ---------- provider header overrides ----------

/// Headers an override may never carry (Go
/// `blockedOverrideHeaderNames`, wire order).
pub const BLOCKED_HEADERS: [&str; 14] = [
    "authorization",
    "connection",
    "content-length",
    "content-type",
    "cookie",
    "host",
    "transfer-encoding",
    // 1b-0: secret-carrying headers an override must never
    // smuggle past the vault/denylist (Go list + hardening).
    "x-api-key",
    "api-key",
    "x-goog-api-key",
    "proxy-authorization",
    "x-auth-token",
    "x-access-token",
    "set-cookie",
];

/// Stored override headers for one provider (canonical key
/// only, like Go's `providerOverrideFromRaw`).
#[must_use]
pub fn override_headers(raw: &Map<String, Value>, provider: &str) -> Map<String, Value> {
    let canonical = canonical_provider(provider);
    let stored = raw
        .get("providerOverrides")
        .and_then(Value::as_object)
        .and_then(|all| all.get(&canonical))
        .and_then(Value::as_object);
    // Pre-existing blocked headers (planted before the
    // 1b-0 blocklist, e.g. x-api-key) never surface or
    // apply upstream.
    stored.map_or_else(Map::new, |entry| {
        entry
            .get("headers")
            .and_then(Value::as_object)
            .map_or_else(Map::new, |headers| {
                headers
                    .iter()
                    .filter(|(name, _)| {
                        !BLOCKED_HEADERS.contains(&name.to_ascii_lowercase().as_str())
                    })
                    .map(|(name, value)| (name.clone(), value.clone()))
                    .collect()
            })
    })
}

/// Drop blocked override headers from every stored
/// provider entry (persist path: a pre-existing x-api-key
/// override must not survive the next save).
pub fn strip_blocked_overrides(raw: &mut Map<String, Value>) {
    let Some(all) = raw
        .get_mut("providerOverrides")
        .and_then(Value::as_object_mut)
    else {
        return;
    };
    for entry in all.values_mut() {
        if let Some(headers) = entry
            .as_object_mut()
            .and_then(|entry| entry.get_mut("headers"))
            .and_then(Value::as_object_mut)
        {
            headers
                .retain(|name, _| !BLOCKED_HEADERS.contains(&name.to_ascii_lowercase().as_str()));
        }
    }
}

/// `GET /api/providers/{id}/overrides`. Builtin headers are
/// empty for both lanes (Go registry carries no static
/// headers for opencode/kilocode; the Kilo authorization
/// header is a credential and never echoed).
#[must_use]
pub fn overrides_get(raw: &Map<String, Value>, provider: &str) -> WriteOutcome {
    let provider = unescape_segment(provider);
    if provider.is_empty() {
        return error(400, "missing provider id");
    }
    let canonical = canonical_provider(&provider);
    ok_no_write(json!({
        "provider": canonical,
        "headers": override_headers(raw, &provider),
        "builtinHeaders": {},
        "blockedHeaders": BLOCKED_HEADERS,
    }))
}

fn canonical_header_name(name: &str) -> String {
    // Go http.CanonicalHeaderKey: title-case each dash part,
    // unless the name carries non-token bytes (rejected here
    // before this runs).
    name.split('-')
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => {
                    first.to_ascii_uppercase().to_string() + &chars.as_str().to_ascii_lowercase()
                }
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join("-")
}

/// Go `db.NormalizeProviderOverrides`: ≤20 headers, RFC 7230
/// token names, blocked names, value byte rules, ≤8192
/// bytes, case-variant conflicts. Empty clears.
pub(super) fn normalize_overrides(
    headers: &Map<String, Value>,
) -> Result<Map<String, Value>, String> {
    if headers.len() > 20 {
        return Err("too many headers (max 20)".to_string());
    }
    let mut clean = Map::new();
    let mut seen: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    // Sorted iteration: Go map order is random, but the
    // first reported error should be deterministic here.
    let mut names: Vec<&String> = headers.keys().collect();
    names.sort();
    for name in names {
        let Some(value) = headers[name].as_str() else {
            return Err("invalid JSON".to_string());
        };
        if name.is_empty() {
            return Err("header name cannot be empty".to_string());
        }
        let token = name.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(
                    c,
                    '!' | '#'
                        | '$'
                        | '%'
                        | '&'
                        | '\''
                        | '*'
                        | '+'
                        | '-'
                        | '.'
                        | '^'
                        | '_'
                        | '`'
                        | '|'
                        | '~'
                )
        });
        if !token {
            return Err(format!("invalid header name: {name}"));
        }
        if BLOCKED_HEADERS.contains(&name.to_ascii_lowercase().as_str()) {
            return Err(format!("header {name} cannot be overridden"));
        }
        for byte in value.bytes() {
            if byte == 0 || byte == 0x7f || byte == b'\r' || byte == b'\n' {
                return Err(format!("header {name} forbidden char"));
            }
            if byte < 0x20 && byte != 0x09 {
                return Err(format!("header {name} invalid byte 0x{byte:02x}"));
            }
        }
        if value.len() > 8192 {
            return Err(format!("header {name} value too long (max 8192)"));
        }
        let lower = name.to_ascii_lowercase();
        if let Some(previous) = seen.get(&lower)
            && previous != value
        {
            return Err(format!("conflicting case-variant headers for {name}"));
        }
        seen.insert(lower, value.to_string());
        clean.insert(canonical_header_name(name), json!(value));
    }
    Ok(clean)
}

/// `PUT /api/providers/{id}/overrides` `{headers}`; an empty
/// payload clears the stored override.
#[must_use]
pub fn overrides_put(raw: &Map<String, Value>, provider: &str, body: &str) -> WriteOutcome {
    let provider = unescape_segment(provider);
    if provider.is_empty() {
        return error(400, "missing provider id");
    }
    let canonical = canonical_provider(&provider);
    let Some(payload) = parse_object_or_null(body) else {
        return error(400, "invalid JSON");
    };
    let headers = match payload.get("headers") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(map)) => map.clone(),
        Some(_) => return error(400, "invalid JSON"),
    };
    let clean = match normalize_overrides(&headers) {
        Ok(clean) => clean,
        Err(message) => return error(400, &message),
    };
    let mut next = raw.clone();
    {
        // Go writes only the headers key: neighbour fields
        // (seatBudgetMs, retryPolicy, ...) survive a save/clear.
        let all = raw_object_mut(&mut next, "providerOverrides");
        let entry = all
            .entry(canonical.clone())
            .or_insert_with(|| Value::Object(Map::new()));
        if !entry.is_object() {
            *entry = Value::Object(Map::new());
        }
        let entry = entry.as_object_mut().expect("object entry");
        if clean.is_empty() {
            entry.remove("headers");
        } else {
            entry.insert("headers".to_string(), Value::Object(clean.clone()));
        }
        if entry.is_empty() {
            all.remove(&canonical);
        }
        if all.is_empty() {
            next.remove("providerOverrides");
        }
    }
    ok(json!({ "provider": canonical, "headers": clean }), next)
}
