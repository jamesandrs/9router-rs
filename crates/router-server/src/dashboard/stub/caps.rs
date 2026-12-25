use super::input::{canonical_provider, parse_object_or_null, raw_object_mut, unescape_segment};
use crate::dashboard::writes::{WriteOutcome, error, ok, ok_no_write};
use serde_json::{Map, Value, json};

// ---------- per-model caps overrides ----------

/// Editable caps fields (Go `CapsOverrideFields`).
#[must_use]
pub fn caps_fields() -> Value {
    let field = |key: &str, label: &str, desc: &str, kind: &str| json!({ "key": key, "label": label, "desc": desc, "type": kind });
    json!([
        field("vision", "Vision", "Reads image input", "boolean"),
        field("pdf", "PDF", "Reads PDF / documents", "boolean"),
        field("audioInput", "Audio input", "Reads audio input", "boolean"),
        field("videoInput", "Video input", "Reads video input", "boolean"),
        field("imageOutput", "Image output", "Generates images", "boolean"),
        field("audioOutput", "Audio output", "Generates audio", "boolean"),
        field(
            "search",
            "Web search",
            "Built-in web search / grounding",
            "boolean"
        ),
        field(
            "tools",
            "Tool calling",
            "Function / tool calling",
            "boolean"
        ),
        field("reasoning", "Reasoning", "Thinking / reasoning", "boolean"),
        field(
            "forcedToolChoice",
            "Forced tool choice",
            "Accepts forced/hosted tool_choice pins",
            "boolean",
        ),
        field(
            "contextWindow",
            "Context window",
            "Max input tokens",
            "number"
        ),
        field("maxOutput", "Max output", "Max output tokens", "number"),
    ])
}

const CAPS_BOOL_FIELDS: [&str; 10] = [
    "vision",
    "pdf",
    "audioInput",
    "videoInput",
    "imageOutput",
    "audioOutput",
    "search",
    "tools",
    "reasoning",
    "forcedToolChoice",
];
const CAPS_NUM_FIELDS: [&str; 2] = ["contextWindow", "maxOutput"];
/// Go `ModelCapsOverrideMaxTokens`.
pub const CAPS_MAX_TOKENS: i64 = 10_000_000;

/// Go `NormalizeModelCapsOverride`: unknown keys dropped,
/// booleans must be real booleans, numbers (or numeric
/// strings) integers in 1..=10^7, null = Auto (dropped).
#[must_use]
pub fn normalize_caps_override(input: &Map<String, Value>) -> Map<String, Value> {
    let mut out = Map::new();
    for field in CAPS_BOOL_FIELDS {
        if let Some(flag) = input.get(field).and_then(Value::as_bool) {
            out.insert(field.to_string(), json!(flag));
        }
    }
    for field in CAPS_NUM_FIELDS {
        let number = match input.get(field) {
            Some(Value::Number(n)) => n.as_f64(),
            Some(Value::String(text)) => parse_go_float(text.trim()),
            _ => None,
        };
        if let Some(value) = number
            && value.is_finite()
            && value.fract() == 0.0
            && (1.0..=10_000_000.0).contains(&value)
        {
            #[allow(clippy::cast_possible_truncation)]
            out.insert(field.to_string(), json!(value as i64));
        }
    }
    out
}

/// Go `strconv.ParseFloat`: decimal, hex float (`0x1p4`), and
/// Go-literal underscores.
fn parse_go_float(text: &str) -> Option<f64> {
    let cleaned: String = text.chars().filter(|c| *c != '_').collect();
    if let Ok(value) = cleaned.parse::<f64>() {
        return Some(value);
    }
    let (sign, rest) = match cleaned.strip_prefix('-') {
        Some(rest) => (-1.0, rest),
        None => (1.0, cleaned.strip_prefix('+').unwrap_or(&cleaned)),
    };
    let hex = rest
        .strip_prefix("0x")
        .or_else(|| rest.strip_prefix("0X"))?;
    let (mantissa, exponent) = hex.split_once(['p', 'P'])?;
    let exponent: i32 = exponent.parse().ok()?;
    let (whole, fraction) = match mantissa.split_once('.') {
        Some((whole, fraction)) => (whole, fraction),
        None => (mantissa, ""),
    };
    let mut value = 0.0_f64;
    for digit in whole.chars() {
        value = value * 16.0 + f64::from(digit.to_digit(16)?);
    }
    let mut place = 1.0 / 16.0;
    for digit in fraction.chars() {
        value += f64::from(digit.to_digit(16)?) * place;
        place /= 16.0;
    }
    Some(sign * value * 2.0_f64.powi(exponent))
}

/// Stored sparse caps override for one provider+model.
#[must_use]
pub fn caps_override(raw: &Map<String, Value>, provider: &str, model: &str) -> Map<String, Value> {
    let canonical = canonical_provider(provider);
    raw.get("modelCapsOverrides")
        .and_then(Value::as_object)
        .and_then(|all| all.get(&canonical))
        .and_then(Value::as_object)
        .and_then(|models| models.get(model))
        .and_then(Value::as_object)
        // Go returns the stored row verbatim on read; only
        // writes normalize.
        .cloned()
        .unwrap_or_default()
}

/// Detected caps block (Go `CapabilitiesDetail` shape) from
/// a catalog row when one resolved, else the floor values.
#[must_use]
pub fn detected_caps(model: Option<&router_providers::zen_catalog::ModelDef>) -> Value {
    let vision = model.is_some_and(|m| m.input.iter().any(|kind| kind == "image"));
    let reasoning = model.is_some_and(|m| m.reasoning);
    let tools = model.and_then(|m| m.supports_tools).unwrap_or(true);
    let context = model.map_or(0, |m| m.context_window);
    let max_output = model.map_or(0, |m| m.max_tokens);
    json!({
        "vision": vision,
        "pdf": false,
        "audioInput": false,
        "videoInput": false,
        "imageOutput": false,
        "audioOutput": false,
        "search": false,
        "tools": tools,
        "reasoning": reasoning,
        "jailbreak": false,
        "thinkingFormat": null,
        "thinkingCanDisable": false,
        "thinkingRange": null,
        "thinkingEffortSupported": reasoning,
        "contextWindow": if context > 0 { context } else { 128_000 },
        "maxOutput": if max_output > 0 { max_output } else { 4_096 },
    })
}

/// `GET /api/providers/{id}/models/{model}/caps`.
#[allow(clippy::needless_pass_by_value)] // detected moved into body
pub fn caps_get(
    raw: &Map<String, Value>,
    provider: &str,
    model: &str,
    detected: Value,
) -> WriteOutcome {
    let provider = unescape_segment(provider);
    let model = unescape_segment(model);
    if provider.is_empty() || model.is_empty() {
        return error(400, "missing provider id or model");
    }
    let canonical = canonical_provider(&provider);
    ok_no_write(json!({
        "provider": canonical,
        "model": model,
        "capsOverride": caps_override(raw, &provider, &model),
        "detected": detected,
        "fields": caps_fields(),
        "maxTokens": CAPS_MAX_TOKENS,
    }))
}

/// `PUT /api/providers/{id}/models/{model}/caps`
/// `{capsOverride}`; empty clears the row.
#[allow(clippy::needless_pass_by_value)] // detected moved into body
pub fn caps_put(
    raw: &Map<String, Value>,
    provider: &str,
    model: &str,
    body: &str,
    detected: Value,
) -> WriteOutcome {
    let provider = unescape_segment(provider);
    let model = unescape_segment(model);
    if provider.is_empty() || model.is_empty() {
        return error(400, "missing provider id or model");
    }
    let canonical = canonical_provider(&provider);
    let Some(payload) = parse_object_or_null(body) else {
        return error(400, "invalid JSON");
    };
    let input = match payload.get("capsOverride") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(map)) => map.clone(),
        Some(_) => return error(400, "invalid JSON"),
    };
    let clean = normalize_caps_override(&input);
    let mut next = raw.clone();
    {
        let all = raw_object_mut(&mut next, "modelCapsOverrides");
        let models = all
            .entry(canonical.clone())
            .or_insert_with(|| Value::Object(Map::new()));
        if !models.is_object() {
            *models = Value::Object(Map::new());
        }
        let models = models.as_object_mut().expect("object entry");
        if clean.is_empty() {
            models.remove(&model);
        } else {
            models.insert(model.clone(), Value::Object(clean.clone()));
        }
        if models.is_empty() {
            all.remove(&canonical);
        }
        if all.is_empty() {
            next.remove("modelCapsOverrides");
        }
    }
    ok(
        json!({
            "provider": canonical,
            "model": model,
            "capsOverride": clean,
            "detected": detected,
        }),
        next,
    )
}
