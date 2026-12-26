use serde_json::{Map, Value, json};

use super::combos::{combo_create, combo_delete, combo_reconcile, combo_smart, combo_update};
use super::models::{
    alias_delete, alias_write, auto_disable_write, custom_model_delete, custom_model_write,
    disabled_write, health_write, provider_models_delete,
};
use super::outcome::{WriteOutcome, ok_no_write};
use super::settings::settings_write;
use super::system::{
    breaker_reset, cache_delete, cache_entry_delete, console_level_write, playground_body,
    restart_validate,
};

/// so recorded cases compare byte-exact.
fn canonical(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            Value::Object(
                keys.into_iter()
                    .map(|key| (key.clone(), canonical(&map[key])))
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(items.iter().map(canonical).collect()),
        other => other.clone(),
    }
}

/// One recorded write case, unpacked: the bridge input
/// fields each op handler consumes.
struct WriteRequest<'a> {
    op: &'a str,
    raw: Map<String, Value>,
    body: &'a str,
    id: &'a str,
    provider: &'a str,
    key: &'a str,
    parsed: &'a Value,
    candidates: Vec<String>,
}

fn parse_write_request(parsed: &Value) -> WriteRequest<'_> {
    WriteRequest {
        op: parsed.get("op").and_then(Value::as_str).unwrap_or_default(),
        raw: parsed
            .get("raw")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default(),
        body: parsed
            .get("body")
            .and_then(Value::as_str)
            .unwrap_or_default(),
        id: parsed.get("id").and_then(Value::as_str).unwrap_or_default(),
        provider: parsed
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or_default(),
        key: parsed
            .get("key")
            .and_then(Value::as_str)
            .unwrap_or_default(),
        parsed,
        candidates: parsed
            .get("candidates")
            .and_then(Value::as_array)
            .map_or_default(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            }),
    }
}

/// Op dispatch table: one handler per recorded op, stub
/// ops fall through to the stub table.
fn dispatch_write(request: &WriteRequest<'_>) -> WriteOutcome {
    let raw = &request.raw;
    let body = request.body;
    let id = request.id;
    let provider = request.provider;
    let key = request.key;
    let candidates = &request.candidates;
    let query = |name: &str| {
        request
            .parsed
            .get("query")
            .and_then(Value::as_object)
            .and_then(|q| q.get(name))
            .and_then(Value::as_str)
    };
    match request.op {
        "settings" => settings_write(raw, body),
        "combo_create" => combo_create(raw, body),
        "combo_update" => combo_update(raw, id, body),
        "combo_delete" => combo_delete(raw, id),
        "combo_preview" => combo_smart(raw, id, body, candidates, false),
        "combo_load" => combo_smart(raw, id, body, candidates, true),
        "combo_reconcile" => combo_reconcile(raw, query("id"), candidates),
        "custom_write" => custom_model_write(raw, body),
        "custom_delete" => custom_model_delete(raw, key),
        "provider_models_delete" => provider_models_delete(raw, provider),
        "disabled_write" => disabled_write(raw, provider, body),
        "auto_disable" => auto_disable_write(raw, body),
        "health_write" => health_write(raw, body),
        "alias_write" => alias_write(raw, body),
        "alias_delete" => alias_delete(raw, query("alias")),
        "cache_delete" => cache_delete(query("model"), query("signature"), query("staleMs")),
        "cache_entry_delete" => cache_entry_delete(query("id"), query("signature")),
        "breaker_reset" => breaker_reset(provider, id),
        "breaker_reset_all" => ok_no_write(json!({ "status": "ok" })),
        "console_level" => console_level_write(body),
        "playground" => match playground_body(body) {
            Ok(chat) => ok_no_write(json!({ "chat": chat })),
            Err(outcome) => *outcome,
        },
        "restart" => restart_validate(query("contentType"), body)
            .unwrap_or_else(|| ok_no_write(json!({ "success": true, "restarting": true }))),
        op => crate::dashboard::stub::apply_stub_op(&crate::dashboard::stub::StubOp {
            op,
            raw,
            body,
            id,
            provider,
            key,
            query: &|name: &str| query(name).map(str::to_string),
            now_ms: request
                .parsed
                .get("nowMs")
                .and_then(Value::as_i64)
                .unwrap_or(0),
        })
        .unwrap_or(WriteOutcome {
            status: 400,
            body: json!({ "error": "bad input" }),
            raw: Some(Map::new()),
        }),
    }
}

/// Recorded-case normalization of `comboStrategies`:
/// combo ops keep only non-default strategies, mirrored
/// into `fallbackStrategy`; an empty map drops entirely.
fn normalize_combo_strategies(op: &str, final_raw: &mut Map<String, Value>) {
    if op.starts_with("combo_")
        && let Some(strategies) = final_raw
            .get_mut("comboStrategies")
            .and_then(Value::as_object_mut)
    {
        strategies.retain(|_, entry| {
            entry
                .as_object()
                .and_then(|entry| entry.get("strategy"))
                .and_then(Value::as_str)
                .is_some_and(|strategy| !strategy.is_empty() && strategy != "fallback")
        });
        for entry in strategies.values_mut().filter_map(Value::as_object_mut) {
            if let Some(strategy) = entry.get("strategy").cloned() {
                entry.insert("fallbackStrategy".to_string(), strategy);
            }
        }
    }
    if final_raw
        .get("comboStrategies")
        .and_then(Value::as_object)
        .is_some_and(Map::is_empty)
    {
        final_raw.remove("comboStrategies");
    }
}

/// One recorded write case as JSON in/out, the shape the
/// rust-anything bridge replays: input
/// `{op, raw, body, id, provider, key, query, candidates}`,
/// output `{status, body, raw}` where `raw` is the resulting
/// config map (unchanged input when the write persisted
/// nothing). Settings success bodies are the placeholder
/// here; the handler substitutes the sanitized view.
#[must_use]
pub fn apply_write_json(input: &str) -> String {
    let parsed: Value = match serde_json::from_str(input) {
        Ok(value @ Value::Object(_)) => value,
        _ => {
            return canonical(&json!({
                "status": 400,
                "body": { "error": "bad input" },
                "raw": {},
            }))
            .to_string();
        }
    };
    let request = parse_write_request(&parsed);
    let op = request.op;
    let outcome = dispatch_write(&request);
    let mut final_raw = outcome.raw.unwrap_or(request.raw);
    normalize_combo_strategies(op, &mut final_raw);
    canonical(&json!({
        "status": outcome.status,
        "body": outcome.body,
        "raw": final_raw,
    }))
    .to_string()
}
