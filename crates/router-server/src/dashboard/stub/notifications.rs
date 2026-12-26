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
#[must_use]
pub fn notifications_action(raw: &Map<String, Value>, body: &str, now_ms: i64) -> WriteOutcome {
    let invalid = || flat_outcome(400, json!({ "error": "invalid JSON" }), None);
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
    let events = notification_events(raw);
    match payload_text(&payload, "action").as_str() {
        "read" => read_event(raw, &payload, events),
        "read-all" => read_all_events(raw, events),
        "clear-subject" => clear_subject_events(
            raw,
            events,
            &payload_text(&payload, "kind"),
            &payload_text(&payload, "subject"),
        ),
        "event" => intake_event(raw, &payload, events, now_ms),
        _ => flat_outcome(400, json!({ "error": "Unknown action" }), None),
    }
}

fn flat_outcome(status: u16, body: Value, raw: Option<Map<String, Value>>) -> WriteOutcome {
    WriteOutcome { status, body, raw }
}

fn stored_events(raw: &Map<String, Value>, events: Vec<Value>) -> Map<String, Value> {
    let mut next = raw.clone();
    next.insert("notifications".to_string(), Value::Array(events));
    next
}

fn payload_text(payload: &Map<String, Value>, key: &str) -> String {
    payload
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn mark_read(event: &mut Value) {
    if let Some(object) = event.as_object_mut() {
        object.insert("read".to_string(), json!(true));
    }
}

fn read_event(
    raw: &Map<String, Value>,
    payload: &Map<String, Value>,
    mut events: Vec<Value>,
) -> WriteOutcome {
    let Some(id) = payload.get("id").and_then(Value::as_i64) else {
        return flat_outcome(400, json!({ "error": "id is required" }), None);
    };
    let mut found = false;
    for event in &mut events {
        if event.get("id").and_then(Value::as_i64) == Some(id) {
            found = true;
            mark_read(event);
        }
    }
    if !found {
        return flat_outcome(404, json!({ "error": "Notification not found" }), None);
    }
    flat_outcome(200, json!({ "ok": true }), Some(stored_events(raw, events)))
}

fn read_all_events(raw: &Map<String, Value>, mut events: Vec<Value>) -> WriteOutcome {
    let mut cleared = 0;
    for event in &mut events {
        if event.get("read").and_then(Value::as_bool) != Some(true) {
            cleared += 1;
            mark_read(event);
        }
    }
    flat_outcome(
        200,
        json!({ "ok": true, "cleared": cleared }),
        Some(stored_events(raw, events)),
    )
}

fn clear_subject_events(
    raw: &Map<String, Value>,
    mut events: Vec<Value>,
    kind: &str,
    subject: &str,
) -> WriteOutcome {
    if kind.is_empty() || subject.is_empty() {
        return flat_outcome(
            400,
            json!({ "error": "kind and subject are required" }),
            None,
        );
    }
    let mut cleared = 0;
    for event in &mut events {
        // Go COALESCE(subject, ''): a null subject is "".
        let matches = event.get("kind").and_then(Value::as_str) == Some(kind)
            && event
                .get("subject")
                .and_then(Value::as_str)
                .unwrap_or_default()
                == subject
            && event.get("read").and_then(Value::as_bool) != Some(true);
        if matches {
            cleared += 1;
            mark_read(event);
        }
    }
    flat_outcome(
        200,
        json!({ "ok": true, "cleared": cleared }),
        Some(stored_events(raw, events)),
    )
}

fn intake_event(
    raw: &Map<String, Value>,
    payload: &Map<String, Value>,
    mut events: Vec<Value>,
    now_ms: i64,
) -> WriteOutcome {
    let (kind, title) = (
        payload_text(payload, "kind"),
        payload_text(payload, "title"),
    );
    if !NOTIFICATION_KINDS.contains(&kind.as_str()) || title.is_empty() {
        return flat_outcome(400, json!({ "error": "Unknown action" }), None);
    }
    let level = {
        let level = payload_text(payload, "level");
        if level.is_empty() {
            "info".to_string()
        } else {
            level
        }
    };
    let subject = payload_text(payload, "subject");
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
        return flat_outcome(200, json!({ "ok": true, "id": id }), None);
    }
    let id = events
        .iter()
        .filter_map(|event| event.get("id").and_then(Value::as_i64))
        .max()
        .unwrap_or_default()
        + 1;
    let detail = payload_text(payload, "detail");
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
    flat_outcome(
        200,
        json!({ "ok": true, "id": id }),
        Some(stored_events(raw, events)),
    )
}
