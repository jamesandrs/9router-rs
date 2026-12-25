use super::input::{parse_object_or_null, typed_string_fields};
use crate::dashboard::api::format_rfc3339;
use crate::dashboard::writes::WriteOutcome;
use serde_json::{Map, Value, json};

// ---------- notifications ----------

const NOTIFICATION_KINDS: [&str; 4] = ["quota", "failed-request", "security", "job"];

fn notification_events(raw: &Map<String, Value>) -> Vec<Value> {
    raw.get("notifications")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// `GET /api/notifications[?unread=1]`: newest first, cap
/// 100, `{events, unread}` (empty default unchanged).
#[must_use]
pub fn notifications_view(raw: &Map<String, Value>, unread_only: bool) -> Value {
    let mut events = notification_events(raw);
    let unread = events
        .iter()
        .filter(|event| event.get("read").and_then(Value::as_bool) != Some(true))
        .count();
    events.sort_by(|a, b| {
        let key = |event: &Value| {
            (
                event
                    .get("createdAt")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                event.get("id").and_then(Value::as_i64).unwrap_or_default(),
            )
        };
        key(b).cmp(&key(a))
    });
    if unread_only {
        events.retain(|event| event.get("read").and_then(Value::as_bool) != Some(true));
    }
    events.truncate(100);
    json!({ "events": events, "unread": unread })
}

/// `POST /api/notifications`: read / read-all /
/// clear-subject / event intake, Go shapes and errors.
/// `now_ms` stamps intake events.
#[allow(clippy::too_many_lines)] // one handler, Go action switch
pub fn notifications_action(raw: &Map<String, Value>, body: &str, now_ms: i64) -> WriteOutcome {
    let invalid = || WriteOutcome {
        status: 400,
        body: json!({ "error": "invalid JSON" }),
        raw: None,
    };
    let Some(payload) = parse_object_or_null(body) else {
        return invalid();
    };
    if !typed_string_fields(
        &payload,
        &["action", "kind", "subject", "level", "title", "detail"],
    ) || matches!(payload.get("id"), Some(value) if !value.is_null() && value.as_i64().is_none())
    {
        return invalid();
    }
    let text = |key: &str| {
        payload
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let flat = |status: u16, body: Value, raw: Option<Map<String, Value>>| WriteOutcome {
        status,
        body,
        raw,
    };
    let mut events = notification_events(raw);
    let store = |events: Vec<Value>| {
        let mut next = raw.clone();
        next.insert("notifications".to_string(), Value::Array(events));
        next
    };
    match text("action").as_str() {
        "read" => {
            let Some(id) = payload.get("id").and_then(Value::as_i64) else {
                return flat(400, json!({ "error": "id is required" }), None);
            };
            let mut found = false;
            for event in &mut events {
                if event.get("id").and_then(Value::as_i64) == Some(id) {
                    found = true;
                    if let Some(object) = event.as_object_mut() {
                        object.insert("read".to_string(), json!(true));
                    }
                }
            }
            if !found {
                return flat(404, json!({ "error": "Notification not found" }), None);
            }
            flat(200, json!({ "ok": true }), Some(store(events)))
        }
        "read-all" => {
            let mut cleared = 0;
            for event in &mut events {
                if event.get("read").and_then(Value::as_bool) != Some(true) {
                    cleared += 1;
                    if let Some(object) = event.as_object_mut() {
                        object.insert("read".to_string(), json!(true));
                    }
                }
            }
            flat(
                200,
                json!({ "ok": true, "cleared": cleared }),
                Some(store(events)),
            )
        }
        "clear-subject" => {
            let (kind, subject) = (text("kind"), text("subject"));
            if kind.is_empty() || subject.is_empty() {
                return flat(
                    400,
                    json!({ "error": "kind and subject are required" }),
                    None,
                );
            }
            let mut cleared = 0;
            for event in &mut events {
                // Go COALESCE(subject, ''): a null subject is "".
                let matches = event.get("kind").and_then(Value::as_str) == Some(kind.as_str())
                    && event
                        .get("subject")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        == subject.as_str()
                    && event.get("read").and_then(Value::as_bool) != Some(true);
                if matches {
                    cleared += 1;
                    if let Some(object) = event.as_object_mut() {
                        object.insert("read".to_string(), json!(true));
                    }
                }
            }
            flat(
                200,
                json!({ "ok": true, "cleared": cleared }),
                Some(store(events)),
            )
        }
        "event" => {
            let (kind, title) = (text("kind"), text("title"));
            if !NOTIFICATION_KINDS.contains(&kind.as_str()) || title.is_empty() {
                return flat(400, json!({ "error": "Unknown action" }), None);
            }
            let level = {
                let level = text("level");
                if level.is_empty() {
                    "info".to_string()
                } else {
                    level
                }
            };
            let subject = text("subject");
            // Dedupe on kind+subject+level while unread (Go).
            if let Some(existing) = events.iter().find(|event| {
                event.get("kind").and_then(Value::as_str) == Some(kind.as_str())
                    && event
                        .get("subject")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        == subject.as_str()
                    && event.get("level").and_then(Value::as_str) == Some(level.as_str())
                    && event.get("read").and_then(Value::as_bool) != Some(true)
            }) {
                let id = existing
                    .get("id")
                    .and_then(Value::as_i64)
                    .unwrap_or_default();
                return flat(200, json!({ "ok": true, "id": id }), None);
            }
            let id = events
                .iter()
                .filter_map(|event| event.get("id").and_then(Value::as_i64))
                .max()
                .unwrap_or_default()
                + 1;
            let detail = text("detail");
            events.push(json!({
                "id": id,
                "kind": kind,
                "level": level,
                "subject": subject,
                "title": title.chars().take(200).collect::<String>(),
                "detail": if detail.is_empty() { Value::Null } else { json!(detail) },
                "createdAt": format_rfc3339(now_ms),
                "read": false,
            }));
            flat(200, json!({ "ok": true, "id": id }), Some(store(events)))
        }
        _ => flat(400, json!({ "error": "Unknown action" }), None),
    }
}
