use super::input::{parse_object_or_null, typed_string_fields};
use crate::dashboard::api::format_rfc3339;
use crate::dashboard::writes::{WriteOutcome, ok};
use serde_json::{Map, Value, json};

// ---------- currency ----------

/// Public rate providers, Go order (allowlist).
pub const CURRENCY_SOURCES: [&str; 2] = [
    "https://open.er-api.com/v6/latest/USD",
    "https://api.frankfurter.app/latest?from=USD",
];

fn currency_code(value: Option<&Value>) -> Option<String> {
    let text = value.and_then(Value::as_str)?;
    let code = text.trim().to_ascii_uppercase();
    (code.len() == 3 && code.chars().all(|c| c.is_ascii_alphabetic())).then_some(code)
}

fn currency_rate(value: &Value) -> Option<f64> {
    let rate = value.as_f64()?;
    (rate.is_finite() && rate > 0.0 && rate <= 1e9).then_some(rate)
}

/// Normalized stored rate table (≤24 codes, sorted).
fn normalize_rates(value: Option<&Value>) -> Map<String, Value> {
    let mut valid: std::collections::BTreeMap<String, f64> = std::collections::BTreeMap::new();
    if let Some(table) = value.and_then(Value::as_object) {
        for (key, candidate) in table {
            if let Some(code) = currency_code(Some(&json!(key)))
                && let Some(rate) = currency_rate(candidate)
            {
                valid.entry(code).or_insert(rate);
            }
        }
    }
    valid
        .into_iter()
        .take(24)
        .map(|(code, rate)| (code, json!(rate)))
        .collect()
}

/// `POST /api/settings/currency/refresh` pure validation:
/// `(code, codes, showBoth)`. Errors are Go's flat
/// `{error}` shape.
///
/// # Errors
/// A 400 `WriteOutcome` when the body is not a JSON object, `code` is
/// not a string, `showBoth` is not a boolean/null, `codes` is not an
/// array of strings/null, `code` is not a three-letter currency code,
/// or `codes` yields no valid three-letter code.
#[allow(clippy::result_large_err)] // WriteOutcome is the error shape
pub fn currency_refresh_validate(
    body: &str,
) -> Result<(String, Vec<String>, Option<bool>), WriteOutcome> {
    let flat = |message: &str| WriteOutcome {
        status: 400,
        body: json!({ "error": message }),
        raw: None,
    };
    let Some(payload) = parse_object_or_null(body) else {
        return Err(flat("invalid JSON"));
    };
    if !typed_string_fields(&payload, &["code"])
        || matches!(payload.get("showBoth"), Some(value) if !value.is_null() && !value.is_boolean())
        || matches!(payload.get("codes"), Some(value) if !value.is_null() && !value.is_array())
        || payload
            .get("codes")
            .and_then(Value::as_array)
            .is_some_and(|items| items.iter().any(|item| !item.is_string()))
    {
        return Err(flat("invalid JSON"));
    }
    let Some(code) = currency_code(payload.get("code")) else {
        return Err(flat("code must be a three-letter currency code"));
    };
    let mut codes: Vec<String> = Vec::new();
    if let Some(requested) = payload.get("codes").and_then(Value::as_array) {
        for candidate in requested {
            if codes.len() == 24 {
                break;
            }
            if let Some(code) = currency_code(Some(candidate))
                && !codes.contains(&code)
            {
                codes.push(code);
            }
        }
    }
    if codes.is_empty() {
        return Err(flat(
            "codes must list at least one three-letter currency code",
        ));
    }
    let show_both = payload.get("showBoth").and_then(Value::as_bool);
    Ok((code, codes, show_both))
}

/// Overlay fetched rates on the stored table (manual rates
/// survive), persist `displayCurrency`, answer Go's shape.
pub fn currency_refresh_apply(
    raw: &Map<String, Value>,
    code: &str,
    codes: &[String],
    show_both: Option<bool>,
    fetched: &Map<String, Value>,
    source: &str,
    now_ms: i64,
) -> WriteOutcome {
    let stored = raw.get("displayCurrency").and_then(Value::as_object);
    let mut merged = normalize_rates(stored.and_then(|s| s.get("rates")));
    let mut fetched_codes: Vec<String> = fetched.keys().cloned().collect();
    fetched_codes.sort();
    for fetched_code in &fetched_codes {
        let Some(normalized) = currency_code(Some(&json!(fetched_code))) else {
            continue;
        };
        let Some(rate) = currency_rate(&fetched[fetched_code]) else {
            continue;
        };
        if !merged.contains_key(&normalized) && merged.len() >= 24 {
            continue;
        }
        merged.insert(normalized, json!(rate));
    }
    let merged = normalize_rates(Some(&Value::Object(merged)));
    let missing: Vec<String> = codes
        .iter()
        .filter(|code| !fetched.contains_key(code.as_str()))
        .cloned()
        .collect();
    let rates_stored = fetched
        .keys()
        .filter(|code| merged.contains_key(code.as_str()))
        .count();
    let show_both = show_both.unwrap_or_else(|| {
        stored
            .and_then(|s| s.get("showBoth"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    });
    let display = json!({
        "code": code,
        "rates": merged,
        "showBoth": show_both,
        "updatedAt": format_rfc3339(now_ms),
    });
    let mut next = raw.clone();
    next.insert("displayCurrency".to_string(), display.clone());
    ok(
        json!({
            "displayCurrency": display,
            "source": source,
            "ratesStored": rates_stored,
            "ratesMissing": missing,
        }),
        next,
    )
}
