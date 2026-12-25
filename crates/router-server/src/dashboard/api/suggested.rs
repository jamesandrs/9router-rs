//! Suggested-models fetcher guard + payload filters.

use serde_json::{Value, json};

use super::providers::{KILO_FETCHER_URL, OPENCODE_FETCHER_URL};

// ---------- suggested models ----------

/// Which upstream filter a suggested-models request runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuggestedFilter {
    OpencodeFree,
    OpenRouterFree,
}

/// SSRF guard, stricter than Go's public-IP dialer: only the
/// two catalog fetcher URL+type pairs this router advertises
/// may be fetched, exactly as spelled. Anything else is not
/// fetched at all.
#[must_use]
pub fn suggested_target(url: &str, filter_type: &str) -> Option<SuggestedFilter> {
    match (url, filter_type) {
        (OPENCODE_FETCHER_URL, "opencode-free") => Some(SuggestedFilter::OpencodeFree),
        (KILO_FETCHER_URL, "openrouter-free") => Some(SuggestedFilter::OpenRouterFree),
        _ => None,
    }
}

/// Go error envelope (`handlerutil.WriteJSONError` for 400).
#[must_use]
pub fn error_view(message: &str) -> Value {
    json!({
        "error": {
            "message": message,
            "type": "invalid_request_error",
            "code": "bad_request",
        }
    })
}

/// Model list out of a fetched catalog payload: `data`, else
/// `models`, else a bare array; non-object entries drop.
pub fn suggested_models_from_payload(payload: &Value) -> Vec<Value> {
    let raw = match payload {
        Value::Object(obj) => obj
            .get("data")
            .and_then(Value::as_array)
            .or_else(|| obj.get("models").and_then(Value::as_array)),
        Value::Array(items) => Some(items),
        _ => None,
    };
    raw.map_or_else(Vec::new, |items| {
        items
            .iter()
            .filter(|item| item.is_object())
            .cloned()
            .collect()
    })
}

fn model_string(model: &Value, key: &str) -> String {
    model
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// `filterOpencodeFree`: `-free` suffix or the known-free
/// table (`big-pickle`), minus the dead id.
#[must_use]
pub fn filter_opencode_free(models: &[Value]) -> Vec<Value> {
    models
        .iter()
        .filter_map(|model| {
            let id = model_string(model, "id");
            if id.is_empty() || id == "deepseek-v4-flash-free" {
                return None;
            }
            (id.ends_with("-free") || id == "big-pickle")
                .then(|| json!({ "id": id.clone(), "name": id }))
        })
        .collect()
}

/// `filterOpenRouterFree`: zero prompt/completion pricing
/// and a 200k+ context, largest context first.
#[must_use]
pub fn filter_openrouter_free(models: &[Value]) -> Vec<Value> {
    let mut out: Vec<(i64, Value)> = models
        .iter()
        .filter_map(|model| {
            let context = model.get("context_length").and_then(Value::as_f64)?;
            if context < 200_000.0 {
                return None;
            }
            let pricing = model.get("pricing").and_then(Value::as_object)?;
            if pricing.get("prompt").and_then(Value::as_str) != Some("0")
                || pricing.get("completion").and_then(Value::as_str) != Some("0")
            {
                return None;
            }
            #[allow(clippy::cast_possible_truncation)] // Go int64(float64)
            let context_length = context as i64;
            Some((
                context_length,
                json!({
                    "id": model_string(model, "id"),
                    "name": model_string(model, "name"),
                    "contextLength": context_length,
                }),
            ))
        })
        .collect();
    out.sort_by_key(|a| std::cmp::Reverse(a.0));
    out.into_iter().map(|(_, value)| value).collect()
}
