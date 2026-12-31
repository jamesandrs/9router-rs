use serde_json::{Map, Value, json};

use super::outcome::{WriteOutcome, error, object_body, ok_no_write, str_field};

/// are Go's unconfigured-cache answers; validation matches.
#[must_use]
pub fn cache_delete(
    model: Option<&str>,
    signature: Option<&str>,
    stale_ms: Option<&str>,
) -> WriteOutcome {
    if model.is_some_and(|m| !m.is_empty()) {
        return ok_no_write(json!({ "success": true, "count": 0 }));
    }
    if signature.is_some_and(|s| !s.is_empty()) {
        return ok_no_write(json!({ "success": false }));
    }
    if let Some(stale) = stale_ms {
        match stale.parse::<i64>() {
            Ok(value) if value > 0 => {
                return ok_no_write(json!({ "success": true, "count": 0 }));
            }
            _ => {
                return error(400, "staleMs must be a positive integer (milliseconds)");
            }
        }
    }
    ok_no_write(json!({ "success": true }))
}

/// `DELETE /api/cache/entries?id=|signature=`.
#[must_use]
pub fn cache_entry_delete(id: Option<&str>, signature: Option<&str>) -> WriteOutcome {
    let present = id
        .filter(|v| !v.is_empty())
        .or_else(|| signature.filter(|v| !v.is_empty()));
    if present.is_none() {
        return error(400, "missing entry id");
    }
    ok_no_write(json!({ "success": false }))
}

/// Breaker reset validation (`POST /api/model-breakers/...`).
#[must_use]
pub fn breaker_reset(provider: &str, model: &str) -> WriteOutcome {
    if provider.is_empty() || model.is_empty() {
        return error(400, "provider and model are required");
    }
    ok_no_write(json!({ "status": "ok" }))
}

/// `PUT /api/translator/console-logs/level`.
#[must_use]
pub fn console_level_write(body: &str) -> WriteOutcome {
    let level = object_body(body)
        .and_then(|map| {
            map.get("level")
                .and_then(Value::as_str)
                .map(|l| l.trim().to_ascii_lowercase())
        })
        .filter(|l| !l.is_empty());
    let Some(level) = level else {
        return error(400, "missing log level");
    };
    if !matches!(level.as_str(), "debug" | "info" | "warn" | "error") {
        return error(400, "invalid log level (debug, info, warn, error)");
    }
    ok_no_write(json!({ "success": true, "level": level }))
}

// ---------- playground / restart validation ----------

/// Playground payload validation + chat-body rebuild (Go
/// `playground.go`): returns the `/v1/chat/completions` body
/// to forward, or the error outcome. `key_id` non-empty is
/// refused: keys are undecided, so no key can resolve.
///
/// # Errors
/// A 400 outcome when the body exceeds 4 `MiB` or is not a JSON object,
/// `model`/`keyId` are non-string, `messages` is not an array, or
/// `maxTokens`/`stream` have the wrong JSON type; when `model` or
/// `messages` end up empty; or when a non-empty `keyId` is supplied
/// (no key can resolve on this surface).
pub fn playground_body(body: &str) -> Result<Value, Box<WriteOutcome>> {
    let error = |status: u16, message: &str| Box::new(error(status, message));
    if body.len() > 4 * 1024 * 1024 {
        return Err(error(400, "invalid JSON"));
    }
    let Some(payload) = object_body(body) else {
        return Err(error(400, "invalid JSON"));
    };
    for key in ["model", "keyId"] {
        if let Some(value) = payload.get(key)
            && !value.is_null()
            && !value.is_string()
        {
            return Err(error(400, "invalid JSON"));
        }
    }
    if let Some(messages) = payload.get("messages")
        && !messages.is_null()
        && !messages.is_array()
    {
        return Err(error(400, "invalid JSON"));
    }
    if let Some(max_tokens) = payload.get("maxTokens")
        && !max_tokens.is_null()
        && !max_tokens.is_i64()
    {
        return Err(error(400, "invalid JSON"));
    }
    if let Some(stream) = payload.get("stream")
        && !stream.is_null()
        && !stream.is_boolean()
    {
        return Err(error(400, "invalid JSON"));
    }
    let model = str_field(&payload, "model").unwrap_or_default();
    let messages = payload
        .get("messages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if model.is_empty() || messages.is_empty() {
        return Err(error(400, "model and messages are required"));
    }
    if str_field(&payload, "keyId").is_some_and(|k| !k.is_empty()) {
        return Err(error(400, "unknown or inactive key"));
    }
    let mut chat = Map::new();
    chat.insert("model".to_string(), json!(model));
    chat.insert("messages".to_string(), Value::Array(messages));
    chat.insert(
        "stream".to_string(),
        json!(
            payload
                .get("stream")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        ),
    );
    if let Some(max_tokens) = payload.get("maxTokens").filter(|v| !v.is_null()) {
        chat.insert("max_tokens".to_string(), max_tokens.clone());
    }
    if let Some(temperature) = payload.get("temperature").filter(|v| !v.is_null()) {
        chat.insert("temperature".to_string(), temperature.clone());
    }
    if let Some(effort) = payload
        .get("reasoning_effort")
        .or_else(|| payload.get("reasoningEffort"))
        .filter(|v| !v.is_null())
    {
        if !effort.is_string() {
            return Err(error(400, "invalid JSON"));
        }
        chat.insert("reasoning_effort".to_string(), effort.clone());
    }
    if let Some(thinking) = payload.get("thinking").filter(|v| !v.is_null()) {
        if !thinking.is_object() {
            return Err(error(400, "invalid JSON"));
        }
        chat.insert("thinking".to_string(), thinking.clone());
    }
    Ok(Value::Object(chat))
}

/// Restart request validation (Go `system_restart.go`):
/// JSON content type, <=1KiB, exactly `{"confirm":"restart"}`.
#[must_use]
pub fn restart_validate(content_type: Option<&str>, body: &str) -> Option<WriteOutcome> {
    let is_json = content_type.is_some_and(|ct| {
        ct.split(';')
            .next()
            .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"))
    });
    if !is_json {
        return Some(error(415, "application/json body required"));
    }
    if body.len() > 1024 {
        return Some(error(
            400,
            "send {\"confirm\":\"restart\"} to restart the gateway",
        ));
    }
    let mut stream = serde_json::Deserializer::from_str(body).into_iter::<Value>();
    let first = stream.next();
    let Some(Ok(value)) = first else {
        return Some(error(
            400,
            "send {\"confirm\":\"restart\"} to restart the gateway",
        ));
    };
    if stream.next().is_some() {
        return Some(error(400, "unexpected trailing data"));
    }
    let confirmed = value.as_object().is_some_and(|map| {
        map.len() == 1 && map.get("confirm").and_then(Value::as_str) == Some("restart")
    });
    if !confirmed {
        return Some(error(
            400,
            "send {\"confirm\":\"restart\"} to restart the gateway",
        ));
    }
    None
}
