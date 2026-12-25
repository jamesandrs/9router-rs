use super::gap::{CUSTOM_GAP, gap};
use super::input::{parse_object, parse_object_or_null, raw_object_mut, typed_string_fields};
use crate::dashboard::api::{format_rfc3339, parse_media_bool, parse_rfc3339_ms};
use crate::dashboard::writes::{WriteOutcome, error, ok};
use serde_json::{Map, Value, json};

// ---------- connections ----------

/// The synthetic connection ids, in default priority order.
pub const SYNTHETIC_IDS: [&str; 2] = ["opencode", "kilocode"];

fn connection_state<'a>(raw: &'a Map<String, Value>, id: &str) -> Option<&'a Map<String, Value>> {
    raw.get("connectionState")
        .and_then(Value::as_object)
        .and_then(|state| state.get(id))
        .and_then(Value::as_object)
}

/// Effective `(is_active, priority)` for one synthetic lane.
#[must_use]
pub fn connection_flags(raw: &Map<String, Value>, id: &str) -> (bool, i64) {
    let default_priority = if id == "kilocode" { 2 } else { 1 };
    let state = connection_state(raw, id);
    let is_active = state
        .and_then(|s| s.get("isActive"))
        .and_then(parse_media_bool)
        .unwrap_or(true);
    let priority = state
        .and_then(|s| s.get("priority"))
        .and_then(Value::as_i64)
        .unwrap_or(default_priority);
    (is_active, priority)
}

/// `PUT /api/connections/{id}` (+ `/api/providers/{id}` alias)
/// for the synthetic lanes: Go's field set where it is
/// meaningful keyless (name/priority/isActive/note/expiry/
/// assignedModel/ignoreRateLimit/media flags/disabledKinds/
/// allowPrivateNetworking). A credential or a proxy-pool
/// binding is refused, never stored.
#[allow(clippy::too_many_lines)] // field sequence mirrors Go handler order
pub fn connection_update(raw: &Map<String, Value>, id: &str, body: &str) -> WriteOutcome {
    let id = id.trim();
    if id.is_empty() {
        return error(400, "missing connection id");
    }
    let Some(payload) = parse_object_or_null(body) else {
        return error(400, "invalid JSON");
    };
    if !SYNTHETIC_IDS.contains(&id) {
        return gap(CUSTOM_GAP);
    }
    if let Some(key) = payload.get("apiKey").and_then(Value::as_str)
        && !key.trim().is_empty()
    {
        return error(
            400,
            "apiKey is not supported for the keyless Zen/Kilo free lanes",
        );
    }
    if let Some(pool) = payload.get("proxyPoolId") {
        let bound = match pool {
            Value::String(text) => {
                let text = text.trim();
                !text.is_empty() && text != "__none__"
            }
            _ => false,
        };
        if bound {
            return error(400, "Proxy pool not found");
        }
    }
    // Expiry registry validation, Go order/messages.
    let expiry_type = payload.get("expiryType").and_then(Value::as_str);
    if let Some(kind) = expiry_type.map(str::trim).filter(|k| !k.is_empty())
        && !matches!(
            kind,
            "oauth_token" | "subscription" | "api_credits" | "free_tier_reset"
        )
    {
        return error(
            400,
            &format!(
                "invalid expiryType {kind} (want oauth_token, subscription, api_credits or free_tier_reset)"
            ),
        );
    }
    let expires_at = payload.get("expiresAt").and_then(Value::as_str);
    if let Some(stamp) = expires_at.map(str::trim).filter(|s| !s.is_empty())
        && parse_rfc3339_ms(stamp).is_none()
    {
        return error(
            400,
            &format!("invalid expiresAt {stamp} (want an RFC3339 timestamp)"),
        );
    }
    // Go truncates to int before the range check.
    #[allow(clippy::cast_possible_truncation)]
    let alert_days = payload
        .get("alertDays")
        .and_then(Value::as_f64)
        .map(|days| days as i64);
    if let Some(days) = alert_days
        && !(0..=365).contains(&days)
    {
        return error(400, "invalid alertDays (want 0..365)");
    }
    let note = payload.get("note").and_then(Value::as_str);
    if let Some(text) = note.map(str::trim)
        && text.len() > 500
    {
        // Go's message carries the constant name verbatim.
        return error(400, "note exceeds max maxConnectionNoteLen");
    }

    let (was_active, _) = connection_flags(raw, id);
    // The vendored UI toggles with numeric 1/0 (list emits
    // isActive as 1/0) while Go's handler parses bool only;
    // accept bool, number and "true"/"1"/"false"/"0" alike
    // (Go parseMediaBool shapes) so the UI toggle lands.
    let is_active = payload
        .get("isActive")
        .and_then(parse_media_bool)
        .unwrap_or(was_active);
    // Go fast path: an isActive-only update answers the
    // short shape (unknown fields ride along).
    let only_active = payload
        .get("isActive")
        .is_some_and(|v| parse_media_bool(v).is_some())
        && [
            "name",
            "priority",
            "data",
            "providerSpecificData",
            "assignedModel",
            "proxyPoolId",
            "allowPrivateNetworking",
            "expiryType",
            "expiresAt",
            "alertDays",
            "note",
        ]
        .iter()
        .all(|field| !payload.contains_key(*field))
        && ["ignoreRateLimit", "mediaEnabled", "isMediaActive"]
            .iter()
            .all(|field| {
                payload
                    .get(*field)
                    .is_none_or(|v| parse_media_bool(v).is_none())
            })
        && !payload.get("disabledKinds").is_some_and(Value::is_array)
        && payload
            .get("apiKey")
            .and_then(Value::as_str)
            .is_none_or(|key| key.trim().is_empty());
    let mut next = raw.clone();
    {
        let state = raw_object_mut(&mut next, "connectionState");
        let entry = state
            .entry(id.to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if !entry.is_object() {
            *entry = Value::Object(Map::new());
        }
        let entry = entry.as_object_mut().expect("object entry");
        if let Some(active) = payload.get("isActive").and_then(parse_media_bool) {
            entry.insert("isActive".to_string(), json!(active));
        }
        if let Some(name) = payload
            .get("name")
            .and_then(Value::as_str)
            .filter(|n| !n.is_empty())
        {
            entry.insert("name".to_string(), json!(name));
        }
        if let Some(priority) = payload.get("priority").and_then(Value::as_f64) {
            #[allow(clippy::cast_possible_truncation)] // Go int(float64)
            entry.insert("priority".to_string(), json!(priority as i64));
        }
        if let Some(text) = note {
            entry.insert("note".to_string(), json!(text.trim()));
        }
        if let Some(kind) = expiry_type {
            entry.insert("expiryType".to_string(), json!(kind.trim()));
        }
        if let Some(stamp) = expires_at {
            entry.insert("expiresAt".to_string(), json!(stamp.trim()));
        }
        if let Some(days) = alert_days {
            entry.insert("alertDays".to_string(), json!(days));
        }
        // Go stores media flags as given but deletes a false
        // ignoreRateLimit / non-true allowPrivateNetworking.
        for field in ["mediaEnabled", "isMediaActive"] {
            if let Some(flag) = payload.get(field).and_then(parse_media_bool) {
                entry.insert(field.to_string(), json!(flag));
            }
        }
        if let Some(flag) = payload.get("ignoreRateLimit").and_then(parse_media_bool) {
            if flag {
                entry.insert("ignoreRateLimit".to_string(), json!(true));
            } else {
                entry.remove("ignoreRateLimit");
            }
        }
        if payload.contains_key("allowPrivateNetworking") {
            if payload
                .get("allowPrivateNetworking")
                .and_then(parse_media_bool)
                == Some(true)
            {
                entry.insert("allowPrivateNetworking".to_string(), json!(true));
            } else {
                entry.remove("allowPrivateNetworking");
            }
        }
        if let Some(kinds) = payload.get("disabledKinds").and_then(Value::as_array) {
            let kinds: Vec<Value> = kinds
                .iter()
                .filter_map(Value::as_str)
                .map(|k| json!(k))
                .collect();
            entry.insert("disabledKinds".to_string(), Value::Array(kinds));
        }
        match payload.get("assignedModel") {
            Some(Value::String(model)) => {
                entry.insert("assignedModel".to_string(), json!(model));
            }
            Some(Value::Null) => {
                entry.remove("assignedModel");
            }
            _ => {}
        }
        // Safe `data` / `providerSpecificData` fields merge
        // like Go's blob merge; secret keys never land.
        for source in ["data", "providerSpecificData"] {
            // Go also merges a JSON-string `data` blob.
            let parsed_string;
            let blob = match payload.get(source) {
                Some(Value::Object(map)) => Some(map),
                Some(Value::String(text)) if source == "data" => {
                    parsed_string = parse_object(text);
                    parsed_string.as_ref()
                }
                _ => None,
            };
            if let Some(blob) = blob {
                for field in [
                    "displayName",
                    "defaultModel",
                    "testStatus",
                    "lastError",
                    "assignedModel",
                    "ignoreRateLimit",
                    "mediaEnabled",
                    "isMediaActive",
                    "disabledKinds",
                ] {
                    if let Some(value) = blob.get(field) {
                        entry.insert(field.to_string(), value.clone());
                    }
                }
            }
        }
    }
    if only_active {
        return ok(
            json!({ "status": "ok", "id": id, "isActive": is_active }),
            next,
        );
    }
    let media = connection_media_active(&next, id);
    ok(
        json!({
            "status": "ok",
            "id": id,
            "isActive": is_active,
            "mediaEnabled": media,
            "isMediaActive": media,
        }),
        next,
    )
}

/// Stored media flag for one lane (default active; an
/// explicit false or a `media` disabled kind turns it off).
#[must_use]
pub fn connection_media_active(raw: &Map<String, Value>, id: &str) -> bool {
    let Some(state) = connection_state(raw, id) else {
        return true;
    };
    // Go parseMediaBool: bool, number, "false"/"0"/"true"/"1".
    let media_flag = |field: &str| state.get(field).and_then(parse_media_bool);
    if ["mediaEnabled", "isMediaActive"]
        .iter()
        .any(|field| media_flag(field) == Some(false))
    {
        return false;
    }
    !state
        .get("disabledKinds")
        .and_then(Value::as_array)
        .is_some_and(|kinds| kinds.iter().any(|k| k.as_str() == Some("media")))
}

/// `POST /api/connections/{id}/reorder` for the synthetic
/// pair: swap priorities with the neighbour in `direction`
/// (clamped at the ends, Go renumbers 1..N), answer Go's
/// `{status, id, connections}` with the pair's sanitized
/// rows built by the caller (`connections` placeholder here
/// is replaced at the edge; the recording op sees ids).
pub fn connection_reorder(raw: &Map<String, Value>, id: &str, body: &str) -> WriteOutcome {
    let id = id.trim();
    if id.is_empty() {
        return error(400, "missing connection id");
    }
    let Some(payload) = parse_object_or_null(body) else {
        return error(400, "invalid JSON");
    };
    if !typed_string_fields(&payload, &["direction"]) {
        return error(400, "invalid JSON");
    }
    let direction = payload
        .get("direction")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if direction != "up" && direction != "down" {
        return error(400, "direction must be \"up\" or \"down\"");
    }
    if !SYNTHETIC_IDS.contains(&id) {
        return gap(CUSTOM_GAP);
    }
    let mut order: Vec<&str> = SYNTHETIC_IDS.to_vec();
    order.sort_by_key(|lane| connection_flags(raw, lane).1);
    let pos = order.iter().position(|lane| *lane == id).unwrap_or(0);
    let swap_with = if direction == "up" {
        pos.checked_sub(1)
    } else if pos + 1 < order.len() {
        Some(pos + 1)
    } else {
        None
    };
    if let Some(other) = swap_with {
        order.swap(pos, other);
    }
    let mut next = raw.clone();
    {
        let state = raw_object_mut(&mut next, "connectionState");
        for (index, lane) in order.iter().enumerate() {
            let entry = state
                .entry((*lane).to_string())
                .or_insert_with(|| Value::Object(Map::new()));
            if !entry.is_object() {
                *entry = Value::Object(Map::new());
            }
            entry
                .as_object_mut()
                .expect("object entry")
                .insert("priority".to_string(), json!(index + 1));
        }
    }
    ok(
        json!({ "status": "ok", "id": id, "connections": order }),
        next,
    )
}

/// Persist a connection probe outcome (`testStatus` /
/// `lastError` / `lastErrorAt`) like Go's probe persistence.
#[must_use]
pub fn connection_probe_record(
    raw: &Map<String, Value>,
    id: &str,
    valid: bool,
    message: &str,
    now_ms: i64,
) -> Map<String, Value> {
    let mut next = raw.clone();
    let state = raw_object_mut(&mut next, "connectionState");
    let entry = state
        .entry(id.to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if !entry.is_object() {
        *entry = Value::Object(Map::new());
    }
    let entry = entry.as_object_mut().expect("object entry");
    entry.insert(
        "testStatus".to_string(),
        json!(if valid { "active" } else { "error" }),
    );
    entry.insert("lastError".to_string(), json!(message));
    entry.insert("lastErrorAt".to_string(), json!(format_rfc3339(now_ms)));
    entry.insert("lastChecked".to_string(), json!(format_rfc3339(now_ms)));
    next
}
