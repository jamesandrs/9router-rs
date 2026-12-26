use router_core::convert::saturating_int64;
use serde_json::{Map, Value, json};

use super::combos::combo_name_conflict;
use super::outcome::{
    WriteOutcome, error, object_body, ok, ok_no_write, parse_body, raw_object, raw_object_mut,
    str_field,
};

/// Go `validateModelID` reason, or `None` when valid.
fn model_id_error(id: &str) -> Option<&'static str> {
    if id.is_empty() {
        return Some("model id is required");
    }
    if id.chars().count() > 200 {
        return Some("model id exceeds 200 characters");
    }
    if id
        .chars()
        .any(|c| matches!(c, ' ' | '\t' | '\r' | '\n' | ',' | ';'))
    {
        return Some("whitespace, comma and semicolon separate ids; this id was never split");
    }
    if id
        .chars()
        .any(|c| matches!(c, '|' | '"' | '\'' | '\\' | '<' | '>' | '`'))
    {
        return Some("model id contains a forbidden character");
    }
    if id.starts_with('/') || id.ends_with('/') {
        return Some("an id cannot start or end with a slash");
    }
    if id.contains("//") {
        return Some("an id cannot contain consecutive slashes");
    }
    None
}

fn invalid_id(id: &str, reason: &str) -> WriteOutcome {
    WriteOutcome {
        status: 400,
        body: json!({ "error": reason, "code": "INVALID_ID", "id": id }),
        raw: None,
    }
}

fn sanitize_upstream_model_id(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.chars().count() > 256 || trimmed.chars().any(|c| matches!(c, '\r' | '\n' | '\0')) {
        String::new()
    } else {
        trimmed.to_string()
    }
}

/// Custom rows as the object map the reads consume
/// (`{key: row}`); an array-form store is keyed by
/// `providerAlias|id|type` on first write.
fn custom_map(raw: &Map<String, Value>) -> Map<String, Value> {
    match raw.get("customModels") {
        Some(Value::Object(map)) => map.clone(),
        Some(Value::Array(rows)) => {
            let mut map = Map::new();
            for row in rows.iter().filter_map(Value::as_object) {
                let alias = str_field(row, "providerAlias").unwrap_or_default();
                let id = str_field(row, "id").unwrap_or_default();
                let kind = str_field(row, "type").unwrap_or("llm");
                if !id.is_empty() {
                    map.insert(format!("{alias}|{id}|{kind}"), Value::Object(row.clone()));
                }
            }
            map
        }
        _ => Map::new(),
    }
}

/// Append ids to `disabledModels[provider]` (delete side
/// effect in Go), deduped, order preserved.
fn append_disabled(raw: &mut Map<String, Value>, provider: &str, ids: &[String]) {
    if provider.is_empty() || ids.is_empty() {
        return;
    }
    let buckets = raw_object_mut(raw, "disabledModels");
    let mut current: Vec<String> = buckets
        .get(provider)
        .and_then(Value::as_array)
        .map_or_default(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        });
    for id in ids {
        if !current.iter().any(|c| c == id) {
            current.push(id.clone());
        }
    }
    buckets.insert(provider.to_string(), json!(current));
}

/// Storage key for a single custom-model write: explicit
/// `key`, else `providerAlias|id|type`, else bare id.
fn custom_model_key(payload: &Map<String, Value>) -> Result<String, Box<WriteOutcome>> {
    if let Some(key) = str_field(payload, "key").filter(|k| !k.is_empty()) {
        return Ok(key.to_string());
    }
    let alias = str_field(payload, "providerAlias").unwrap_or_default();
    let id = str_field(payload, "id").unwrap_or_default();
    if !alias.is_empty() {
        let kind = str_field(payload, "type")
            .filter(|t| !t.is_empty())
            .unwrap_or("llm");
        Ok(format!("{alias}|{id}|{kind}"))
    } else if !id.is_empty() {
        Ok(id.to_string())
    } else {
        Err(Box::new(error(400, "missing custom model key or id")))
    }
}

/// Model id for a single write: payload `id`, else the
/// key's middle segment, else the whole key.
fn custom_model_id(payload: &Map<String, Value>, key: &str) -> String {
    str_field(payload, "id")
        .filter(|id| !id.is_empty())
        .map_or_else(
            || {
                key.split('|')
                    .nth(1)
                    .filter(|segment| !segment.is_empty())
                    .unwrap_or(key)
                    .to_string()
            },
            str::to_string,
        )
}

/// Stored row: `value` object/string-parsed, else the
/// whole body. A bare string value that is not an object
/// stores as `{id}` so reads can see the row.
fn custom_model_row(payload: &Map<String, Value>, model_id: &str) -> Map<String, Value> {
    let mut row: Map<String, Value> = match payload.get("value") {
        Some(Value::Object(value)) => value.clone(),
        Some(Value::String(text)) => {
            if let Ok(Value::Object(value)) = serde_json::from_str::<Value>(text) {
                value
            } else {
                let mut row = Map::new();
                row.insert("id".to_string(), json!(model_id));
                row
            }
        }
        Some(other) => {
            let mut row = Map::new();
            row.insert("id".to_string(), json!(model_id));
            row.insert("value".to_string(), other.clone());
            row
        }
        None => payload.clone(),
    };
    row.entry("id".to_string())
        .or_insert_with(|| json!(model_id));
    if let Some(upstream) = row
        .get("upstreamModelId")
        .and_then(Value::as_str)
        .map(str::to_string)
    {
        row.insert(
            "upstreamModelId".to_string(),
            json!(sanitize_upstream_model_id(&upstream)),
        );
    }
    row
}

/// `extraBody`: only openrouter, JSON object <= 8192 bytes;
/// null/"" deletes. Mutates the row in place on success.
fn validate_extra_body(
    row: &mut Map<String, Value>,
    payload: &Map<String, Value>,
    model_id: &str,
) -> Option<WriteOutcome> {
    let extra = row
        .get("extraBody")
        .cloned()
        .or_else(|| payload.get("extraBody").cloned())?;
    if extra.is_null() || extra.as_str() == Some("") {
        row.remove("extraBody");
        return None;
    }
    let alias = str_field(row, "providerAlias")
        .or_else(|| str_field(payload, "providerAlias"))
        .unwrap_or_default();
    let canonical = match alias {
        "or" => "openrouter",
        other => other,
    };
    if canonical != "openrouter" {
        return Some(WriteOutcome {
            status: 400,
            body: json!({
                "error": "extraBody is only supported for openrouter custom models",
                "code": "INVALID_EXTRA_BODY",
                "id": model_id,
            }),
            raw: None,
        });
    }
    let parsed = match &extra {
        Value::Object(_) => Some(extra.clone()),
        Value::String(text) => serde_json::from_str::<Value>(text).ok(),
        _ => None,
    };
    match parsed {
        Some(Value::Object(object)) => {
            if Value::Object(object.clone()).to_string().len() > 8192 {
                return Some(WriteOutcome {
                    status: 400,
                    body: json!({
                        "error": "extraBody exceeds 8192 bytes",
                        "code": "INVALID_EXTRA_BODY",
                        "id": model_id,
                    }),
                    raw: None,
                });
            }
            row.insert("extraBody".to_string(), Value::Object(object));
            None
        }
        _ => Some(WriteOutcome {
            status: 400,
            body: json!({
                "error": "extraBody must be a JSON object",
                "code": "INVALID_EXTRA_BODY",
                "id": model_id,
            }),
            raw: None,
        }),
    }
}

/// `POST /api/models/custom` single + bulk (a `models` key
/// diverts to bulk, as in Go).
#[must_use]
pub fn custom_model_write(raw: &Map<String, Value>, body: &str) -> WriteOutcome {
    let Some(payload) = object_body(body) else {
        return error(400, "invalid JSON");
    };
    if payload.contains_key("models") {
        return custom_models_bulk(raw, &payload);
    }
    let key = match custom_model_key(&payload) {
        Ok(key) => key,
        Err(outcome) => return *outcome,
    };
    let model_id = custom_model_id(&payload, &key);
    if let Some(reason) = model_id_error(&model_id) {
        return invalid_id(&model_id, reason);
    }
    let mut row = custom_model_row(&payload, &model_id);
    if let Some(outcome) = validate_extra_body(&mut row, &payload, &model_id) {
        return outcome;
    }
    let mut next = raw.clone();
    let mut map = custom_map(raw);
    map.insert(key.clone(), Value::Object(row));
    next.insert("customModels".to_string(), Value::Object(map));
    ok(json!({ "status": "ok", "key": key }), next)
}

/// One parsed bulk-save entry (id string or model object).
struct BulkEntry {
    id: String,
    name: String,
    kind: String,
    vision: bool,
    reasoning: bool,
    context: i64,
    max_output: i64,
}

/// Parse one bulk entry; wrong-typed numeric fields are
/// Go decode errors, other shapes are rejected outright.
fn parse_bulk_entry(entry: &Value, kind: &str) -> Result<BulkEntry, Box<WriteOutcome>> {
    match entry {
        Value::String(id) => Ok(BulkEntry {
            id: id.clone(),
            name: id.clone(),
            kind: kind.to_string(),
            vision: false,
            reasoning: false,
            context: 0,
            max_output: 0,
        }),
        Value::Object(obj) => {
            for field in ["contextWindow", "maxOutput"] {
                if let Some(value) = obj.get(field)
                    && !value.is_null()
                    && !value.is_i64()
                {
                    return Err(Box::new(error(400, "invalid JSON")));
                }
            }
            let id = str_field(obj, "id").unwrap_or_default().to_string();
            Ok(BulkEntry {
                name: str_field(obj, "name")
                    .filter(|n| !n.is_empty())
                    .unwrap_or(&id)
                    .to_string(),
                kind: str_field(obj, "type")
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .unwrap_or(kind)
                    .to_string(),
                vision: obj.get("vision").and_then(Value::as_bool).unwrap_or(false),
                reasoning: obj
                    .get("reasoning")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                context: obj
                    .get("contextWindow")
                    .and_then(Value::as_i64)
                    .unwrap_or_default(),
                max_output: obj
                    .get("maxOutput")
                    .and_then(Value::as_i64)
                    .unwrap_or_default(),
                id,
            })
        }
        _ => Err(Box::new(error(
            400,
            "a model entry must be an id string or a model object",
        ))),
    }
}

/// Skip reason/code for a bulk entry, or `None` to store
/// it. Records the id in `seen` at the same point the
/// inline sequence did (after the duplicate check,
/// before the exists check), so a repeated
/// already-existing id reports `DUPLICATE_IN_BATCH`.
fn bulk_skip_reason(
    entry: &BulkEntry,
    alias: &str,
    seen: &mut Vec<String>,
    map: &Map<String, Value>,
) -> Option<(&'static str, &'static str)> {
    if entry.id.trim().is_empty() {
        return Some(("empty id", "EMPTY_ID"));
    }
    if let Some(reason) = model_id_error(&entry.id) {
        return Some((reason, "INVALID_ID"));
    }
    if seen.iter().any(|s| s == &entry.id) {
        return Some(("repeated in this batch", "DUPLICATE_IN_BATCH"));
    }
    seen.push(entry.id.clone());
    let key = format!("{alias}|{}|{}", entry.id, entry.kind);
    if map.contains_key(&key) {
        return Some(("already exists on this provider", "ALREADY_EXISTS"));
    }
    None
}

fn custom_models_bulk(raw: &Map<String, Value>, payload: &Map<String, Value>) -> WriteOutcome {
    let alias = str_field(payload, "providerAlias")
        .unwrap_or_default()
        .trim()
        .to_string();
    if alias.is_empty() {
        return error(400, "missing providerAlias for a bulk save");
    }
    let kind = str_field(payload, "type")
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .unwrap_or("llm")
        .to_string();
    let Some(entries) = payload.get("models").and_then(Value::as_array) else {
        return error(400, "models must be a list of ids or model objects");
    };
    let mut map = custom_map(raw);
    let mut added: Vec<String> = Vec::new();
    let mut skipped: Vec<Value> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for entry in entries {
        let entry = match parse_bulk_entry(entry, &kind) {
            Ok(entry) => entry,
            Err(outcome) => return *outcome,
        };
        if let Some((reason, code)) = bulk_skip_reason(&entry, &alias, &mut seen, &map) {
            skipped.push(json!({ "id": entry.id, "reason": reason, "code": code }));
            continue;
        }
        let key = format!("{alias}|{}|{}", entry.id, entry.kind);
        map.insert(
            key,
            json!({
                "providerAlias": alias,
                "id": entry.id,
                "type": entry.kind,
                "name": entry.name,
                "caps": { "vision": entry.vision, "reasoning": entry.reasoning },
                "contextWindow": entry.context,
                "maxOutput": entry.max_output,
            }),
        );
        added.push(entry.id);
    }
    let mut next = raw.clone();
    next.insert("customModels".to_string(), Value::Object(map));
    ok(
        json!({ "status": "ok", "added": added, "skipped": skipped }),
        next,
    )
}

/// `DELETE /api/models/custom/{key}`: no existence check;
/// side effects disable + prune the model when identifiable.
pub fn custom_model_delete(raw: &Map<String, Value>, key: &str) -> WriteOutcome {
    if key.is_empty() {
        return error(400, "missing model key");
    }
    let mut map = custom_map(raw);
    let removed = map.remove(key);
    let (provider, model_id) = {
        let mut parts = key.split('|');
        let first = parts.next().unwrap_or_default();
        match parts.next() {
            Some(second) if !second.is_empty() => (first.to_string(), second.to_string()),
            _ => {
                let row = removed.as_ref().and_then(Value::as_object);
                (
                    row.and_then(|r| str_field(r, "providerAlias"))
                        .unwrap_or_default()
                        .to_string(),
                    row.and_then(|r| str_field(r, "id"))
                        .unwrap_or_default()
                        .to_string(),
                )
            }
        }
    };
    let mut next = raw.clone();
    next.insert("customModels".to_string(), Value::Object(map));
    if !model_id.is_empty() {
        append_disabled(&mut next, &provider, std::slice::from_ref(&model_id));
    }
    ok(json!({ "status": "ok", "key": key }), next)
}

/// `DELETE /api/providers/{id}/models`.
pub fn provider_models_delete(raw: &Map<String, Value>, provider: &str) -> WriteOutcome {
    if provider.is_empty() {
        return error(400, "missing provider");
    }
    let mut map = custom_map(raw);
    let mut removed_keys: Vec<String> = Vec::new();
    let mut removed_ids: Vec<String> = Vec::new();
    let keys: Vec<String> = map.keys().cloned().collect();
    for key in keys {
        let row_alias = map
            .get(&key)
            .and_then(Value::as_object)
            .and_then(|row| str_field(row, "providerAlias"))
            .unwrap_or_default()
            .to_string();
        if (key.split('|').next() == Some(provider) || row_alias == provider)
            && let Some(row) = map.remove(&key)
        {
            let id = row
                .as_object()
                .and_then(|r| str_field(r, "id"))
                .map(str::to_string)
                .or_else(|| key.split('|').nth(1).map(str::to_string))
                .unwrap_or_default();
            if !id.is_empty() {
                removed_ids.push(id);
            }
            removed_keys.push(key);
        }
    }
    removed_keys.sort();
    let mut next = raw.clone();
    next.insert("customModels".to_string(), Value::Object(map));
    let mut removed_aliases: Vec<String> = Vec::new();
    if let Some(aliases) = next.get_mut("modelAliases").and_then(Value::as_object_mut) {
        let prefix = format!("{provider}/");
        let names: Vec<String> = aliases
            .iter()
            .filter(|(_, target)| {
                target.as_str().is_some_and(|t| {
                    let unquoted =
                        serde_json::from_str::<String>(t).unwrap_or_else(|_| t.to_string());
                    unquoted.starts_with(&prefix)
                })
            })
            .map(|(name, _)| name.clone())
            .collect();
        for name in names {
            aliases.remove(&name);
            removed_aliases.push(name);
        }
    }
    removed_aliases.sort();
    append_disabled(&mut next, provider, &removed_ids);
    let count = removed_keys.len() + removed_aliases.len();
    ok(
        json!({
            "status": "ok",
            "provider": provider,
            "removedModels": removed_keys,
            "removedAliases": removed_aliases,
            "count": count,
        }),
        next,
    )
}

/// `PUT /api/models/disabled/{provider}`: whole-list replace,
/// no element validation (Go stores the value verbatim).
#[must_use]
pub fn disabled_write(raw: &Map<String, Value>, provider: &str, body: &str) -> WriteOutcome {
    if provider.is_empty() {
        return error(400, "missing provider");
    }
    let Some(value) = parse_body(body) else {
        return error(400, "invalid JSON");
    };
    let stored = match &value {
        Value::Array(_) => value.clone(),
        Value::Object(obj) => obj
            .get("models")
            .or_else(|| obj.get("disabledModels"))
            .cloned()
            .unwrap_or_else(|| json!([])),
        _ => json!([]),
    };
    let mut next = raw.clone();
    raw_object_mut(&mut next, "disabledModels").insert(provider.to_string(), stored.clone());
    ok(
        json!({
            "status": "ok",
            "provider": provider,
            "disabledModels": stored,
        }),
        next,
    )
}

/// `POST /api/models/auto-disable`.
pub fn auto_disable_write(raw: &Map<String, Value>, body: &str) -> WriteOutcome {
    let Some(payload) = object_body(body) else {
        return error(400, "invalid JSON");
    };
    if let Some(models) = payload.get("models")
        && !models.is_null()
        && (!models.is_array()
            || models
                .as_array()
                .is_some_and(|items| items.iter().any(|i| !i.is_string())))
    {
        return error(400, "invalid JSON");
    }
    let provider = str_field(&payload, "provider")
        .unwrap_or_default()
        .trim()
        .to_string();
    if provider.is_empty() {
        return error(400, "missing provider");
    }
    let dry_run = payload
        .get("dryRun")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut requested: Vec<String> = payload
        .get("models")
        .and_then(Value::as_array)
        .map_or_default(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(|id| id.trim().to_string())
                .filter(|id| !id.is_empty())
                .collect()
        });
    requested.sort();
    requested.dedup();
    let current: Vec<String> = raw_object(raw, "disabledModels")
        .and_then(|buckets| buckets.get(&provider))
        .and_then(Value::as_array)
        .map_or_default(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        });
    let mut disabled: Vec<String> = Vec::new();
    let mut already: Vec<String> = Vec::new();
    for id in &requested {
        if current.iter().any(|c| c == id) {
            already.push(id.clone());
        } else {
            disabled.push(id.clone());
        }
    }
    let body = json!({
        "provider": provider,
        "disabled": disabled,
        "alreadyDisabled": already,
        "total": requested.len(),
        "dryRun": dry_run,
    });
    if dry_run || disabled.is_empty() {
        return ok_no_write(body);
    }
    let mut merged = current;
    merged.extend(disabled);
    merged.sort();
    let mut next = raw.clone();
    raw_object_mut(&mut next, "disabledModels").insert(provider, json!(merged));
    ok(body, next)
}

/// `PUT /api/models/health`: merge known typed fields into
/// the canonical config, preserving audit/failures siblings.
pub fn health_write(raw: &Map<String, Value>, body: &str) -> WriteOutcome {
    let Some(payload) = parse_body(body) else {
        return error(400, "invalid JSON");
    };
    let Some(payload) = payload.as_object() else {
        return error(400, "modelHealth must be an object");
    };
    if let Some(scope) = payload.get("scope").and_then(Value::as_str) {
        let scope = scope.trim();
        if !scope.is_empty() && !matches!(scope, "history" | "failed") {
            return error(400, "scope must be \"history\" or \"failed\"");
        }
    }
    let mut next = raw.clone();
    let stored = raw_object_mut(&mut next, "modelHealth");
    for key in ["enabled", "autoEnable"] {
        if let Some(value) = payload.get(key).and_then(Value::as_bool) {
            stored.insert(key.to_string(), json!(value));
        }
    }
    for key in ["intervalMin", "threshold"] {
        if let Some(value) = payload.get(key).and_then(Value::as_f64) {
            let value = saturating_int64(value);
            stored.insert(key.to_string(), json!(value));
        }
    }
    if let Some(scope) = payload.get("scope").and_then(Value::as_str) {
        let scope = scope.trim();
        stored.insert(
            "scope".to_string(),
            json!(if scope.is_empty() { "history" } else { scope }),
        );
    }
    // Go stores only the canonical five fields; audit and
    // failures live in their own stores there.
    if let Some(stored) = next.get_mut("modelHealth").and_then(Value::as_object_mut) {
        stored.remove("audit");
        stored.remove("failures");
    }
    // Canonicalize in place with Go defaults/clamps.
    let canonical = crate::dashboard::models::health_view(&next);
    let config = canonical
        .get("config")
        .cloned()
        .unwrap_or_else(|| json!({}));
    if let Some(config_map) = config.as_object() {
        let stored = raw_object_mut(&mut next, "modelHealth");
        for (key, value) in config_map {
            stored.insert(key.clone(), value.clone());
        }
    }
    ok(json!({ "status": "ok", "config": config }), next)
}

/// `PUT /api/models/alias`.
#[must_use]
pub fn alias_write(raw: &Map<String, Value>, body: &str) -> WriteOutcome {
    let Some(payload) = object_body(body) else {
        return error(400, "invalid JSON");
    };
    for key in ["model", "alias"] {
        if let Some(value) = payload.get(key)
            && !value.is_null()
            && !value.is_string()
        {
            return error(400, "invalid JSON");
        }
    }
    let model = str_field(&payload, "model").unwrap_or_default();
    let alias = str_field(&payload, "alias").unwrap_or_default();
    if model.is_empty() || alias.is_empty() {
        return error(400, "model and alias required");
    }
    if let Some(conflict) = combo_name_conflict(raw, alias) {
        return conflict;
    }
    let mut next = raw.clone();
    raw_object_mut(&mut next, "modelAliases").insert(
        alias.to_string(),
        json!(serde_json::to_string(model).unwrap_or_default()),
    );
    ok(
        json!({ "success": true, "model": model, "alias": alias }),
        next,
    )
}

/// `DELETE /api/models/alias?alias=`.
pub fn alias_delete(raw: &Map<String, Value>, alias: Option<&str>) -> WriteOutcome {
    let Some(alias) = alias.filter(|a| !a.is_empty()) else {
        return error(400, "alias required");
    };
    let mut next = raw.clone();
    if let Some(aliases) = next.get_mut("modelAliases").and_then(Value::as_object_mut) {
        aliases.remove(alias);
    }
    ok(json!({ "success": true }), next)
}
