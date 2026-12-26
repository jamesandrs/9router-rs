use super::input::parse_object;
use crate::dashboard::writes::{WriteOutcome, error};
use serde_json::{Map, Value, json};

// ---------- model test validation ----------

/// Probe kinds Go knows; only `""`/`llm` run here.
pub const PROBE_KINDS: [&str; 7] = ["", "llm", "embedding", "image", "tts", "stt", "video"];
// (systemone is appended below to keep the list readable)

/// `POST /api/models/test` pure validation: returns the
/// model to probe, or the flat `{ok:false,error}` outcome.
/// Media kinds are a named gap in Go's verdict shape.
///
/// # Errors
/// The flat verdict outcome when the body is not a JSON object, `model`
/// is missing/empty/non-string, or `kind` is non-string; a 200 verdict
/// for media/system kinds outside this router's Zen/Kilo-free scope;
/// or a 400 for any other unsupported non-empty `kind`.
pub fn model_test_validate(body: &str) -> Result<String, Box<WriteOutcome>> {
    let flat = |status: u16, message: String| {
        Box::new(WriteOutcome {
            status,
            // Go testModelResult zero fields ride along (json/v2).
            body: json!({
                "ok": false, "latencyMs": 0, "status": 0,
                "error": message, "blocked": false,
            }),
            raw: None,
        })
    };
    let Some(payload) = parse_object(body) else {
        return Err(flat(400, "Model required".to_string()));
    };
    let untrimmed = payload
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let model = untrimmed.trim().to_string();
    // Go checks the untrimmed model; whitespace-only reaches
    // the probe as "".
    if untrimmed.is_empty() {
        return Err(flat(400, "Model required".to_string()));
    }
    if matches!(payload.get("kind"), Some(value) if !value.is_null() && !value.is_string()) {
        return Err(flat(400, "Model required".to_string()));
    }
    let kind = payload
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if kind == "systemone" || PROBE_KINDS[2..].contains(&kind) {
        return Err(flat(
            200,
            format!("model kind \"{kind}\" is not in the Zen/Kilo-free scope of this router"),
        ));
    }
    if !kind.is_empty() && kind != "llm" {
        return Err(flat(400, format!("unsupported model kind: {kind}")));
    }
    Ok(model)
}

/// Strip a lane prefix (`oc/`, `opencode/`, `kc/`,
/// `kilocode/`) for catalog resolution; bare ids and
/// `combo/<name>` pass through.
#[must_use]
pub fn strip_lane_prefix(model: &str) -> &str {
    for prefix in ["oc/", "opencode/", "kc/", "kilocode/"] {
        if let Some(rest) = model.strip_prefix(prefix) {
            return rest;
        }
    }
    model
}

/// `POST /api/combos/{id}/test-models` pure half: resolve
/// the model list (draft body wins, else the persisted
/// combo by name) and kind. Errors are Go's envelope.
///
/// # Errors
/// A 404 outcome when no draft models are given and no persisted combo
/// matches `id`, or a 400 when the resolved combo lists no models. A
/// draft whose entries are all blank is `Ok` with an empty list (Go
/// probes zero models), not an error.
pub fn combo_test_models(
    raw: &Map<String, Value>,
    id: &str,
    body: &str,
) -> Result<Vec<String>, Box<WriteOutcome>> {
    let error = |status: u16, message: &str| Box::new(error(status, message));
    let payload = if body.trim().is_empty() {
        Map::new()
    } else {
        parse_object(body).unwrap_or_default()
    };
    let draft_present = payload
        .get("models")
        .and_then(Value::as_array)
        .is_some_and(|items| !items.is_empty());
    let mut models: Vec<String> =
        payload
            .get("models")
            .and_then(Value::as_array)
            .map_or_else(Vec::new, |items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|m| m.trim().to_string())
                    .filter(|m| !m.is_empty())
                    .collect()
            });
    if models.is_empty() && draft_present {
        // Go probes the blank-filtered list: zero results, 200.
        return Ok(models);
    }
    if models.is_empty() && !id.is_empty() && id != "draft" {
        let combo = raw
            .get("combos")
            .and_then(Value::as_array)
            .and_then(|rows| {
                rows.iter()
                    .filter_map(Value::as_object)
                    .find(|row| row.get("name").and_then(Value::as_str) == Some(id))
            });
        let Some(combo) = combo else {
            return Err(error(404, "Combo not found"));
        };
        let stored = combo.get("models").and_then(Value::as_array);
        if stored.is_some_and(|items| !items.is_empty()) {
            models = stored.map_or_else(Vec::new, |items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|m| m.trim().to_string())
                    .filter(|m| !m.is_empty())
                    .collect()
            });
            return Ok(models);
        }
    }
    if models.is_empty() {
        return Err(error(400, "No models in combo to test"));
    }
    Ok(models)
}
