use serde_json::{Value, json};

use crate::activity::{Event, civil_from_days};

pub(super) const DAY_MS: i64 = 86_400_000;
pub(super) const HOUR_MS: i64 = 3_600_000;
/// `allUsageDays`: the daily-row bound for an unbounded period.
pub(super) const ALL_USAGE_DAYS: i64 = 3650;
/// `analyticsrange.maxWindowHours`.
pub(super) const MAX_WINDOW_HOURS: i64 = 10 * 365 * 24;

// ---------- shared mapping ----------

/// Dashboard provider id for an activity upstream: the two
/// keyless lanes take their synthetic connection's provider id,
/// anything else passes through unchanged.
pub(super) fn provider_of(upstream: &str) -> &str {
    match upstream {
        "zen" => "opencode",
        "kilo" => "kilocode",
        other => other,
    }
}

/// Synthetic connection id for an upstream, when one exists.
pub(super) fn connection_of(upstream: &str) -> Option<&'static str> {
    match upstream {
        "zen" => Some("opencode"),
        "kilo" => Some("kilocode"),
        _ => None,
    }
}

/// Display name of a synthetic connection (`connMap` in Go,
/// built from the connection rows `dashboard::api` serves).
pub(super) fn connection_name(connection_id: &str) -> Option<&'static str> {
    match connection_id {
        "opencode" => Some("OpenCode Free"),
        "kilocode" => Some("Kilo Code"),
        _ => None,
    }
}

pub(super) fn endpoint_of(kind: &str) -> &'static str {
    match kind {
        "chat" => "/v1/chat/completions",
        "responses" => "/v1/responses",
        "anthropic" => "/v1/messages",
        _ => "",
    }
}

pub(super) fn protocol_of(kind: &str) -> &'static str {
    // Go `resolveProtocol`: only the messages endpoint is special.
    if kind == "anthropic" {
        "Claude-Messages"
    } else {
        "OpenAI-Chat"
    }
}

pub(super) fn is_ok(event: &Event) -> bool {
    event.status == "ok"
}

pub(super) fn cached_of(event: &Event) -> i64 {
    event.cached_tokens.unwrap_or(0)
}

/// UTC RFC3339 at second precision (`time.RFC3339` on a UTC
/// time): the `usageHistory` timestamp format.
pub(super) fn rfc3339_s(ts_ms: i64) -> String {
    let days = ts_ms.div_euclid(DAY_MS);
    let day_ms = ts_ms.rem_euclid(DAY_MS);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        day_ms / HOUR_MS,
        (day_ms / 60_000) % 60,
        (day_ms / 1000) % 60
    )
}

/// UTC timestamp at millisecond precision
/// (`2006-01-02T15:04:05.000Z`): the `requestDetails` format.
pub(super) fn rfc3339_ms(ts_ms: i64) -> String {
    format!("{}.{:03}Z", &rfc3339_s(ts_ms)[..19], ts_ms.rem_euclid(1000))
}

/// UTC calendar day key (`2006-01-02`), the daily-row key.
pub(super) fn utc_day_key(ts_ms: i64) -> String {
    let (year, month, day) = civil_from_days(ts_ms.div_euclid(DAY_MS));
    format!("{year:04}-{month:02}-{day:02}")
}

/// Go `math.Round(n*10)/10` (`round1`): half away from zero.
pub(super) fn round1(n: f64) -> f64 {
    (n * 10.0).round() / 10.0
}

/// JSON number for an `f64` the way Go marshals it: integral
/// values stay integral (`0`, not `0.0`).
pub(super) fn num(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 {
        #[allow(clippy::cast_possible_truncation)]
        return json!(n as i64);
    }
    serde_json::Number::from_f64(n).map_or(Value::Null, Value::Number)
}

/// The `handlerutil.WriteJSONError` envelope.
#[must_use]
pub fn usage_error_view(status: u16, message: &str) -> Value {
    let (err_type, err_code) = match status {
        401 => ("authentication_error", "invalid_api_key"),
        404 => ("invalid_request_error", "model_not_found"),
        405 => ("invalid_request_error", "method_not_allowed"),
        500 => ("server_error", "internal_server_error"),
        _ => ("invalid_request_error", "bad_request"),
    };
    let code = if matches!(status, 400 | 401 | 404 | 405 | 500) {
        err_code.to_string()
    } else {
        status.to_string()
    };
    json!({ "error": { "message": message, "type": err_type, "code": code } })
}
