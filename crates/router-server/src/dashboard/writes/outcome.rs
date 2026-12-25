use serde_json::{Map, Value, json};

/// One write outcome: HTTP status, JSON body, and the new raw
/// config map when the write changed it (`None` = no persist).
#[derive(Debug, Clone, PartialEq)]
pub struct WriteOutcome {
    pub status: u16,
    pub body: Value,
    pub raw: Option<Map<String, Value>>,
}

pub(crate) fn ok(body: Value, raw: Map<String, Value>) -> WriteOutcome {
    WriteOutcome {
        status: 200,
        body,
        raw: Some(raw),
    }
}

pub(crate) fn ok_no_write(body: Value) -> WriteOutcome {
    WriteOutcome {
        status: 200,
        body,
        raw: None,
    }
}

/// Go `handlerutil.WriteJSONError` envelope; type/code derive
/// from the status.
pub(crate) fn error(status: u16, message: &str) -> WriteOutcome {
    let (typ, code) = match status {
        400 => ("invalid_request_error", "bad_request"),
        401 => ("authentication_error", "invalid_api_key"),
        404 => ("invalid_request_error", "model_not_found"),
        500 => ("server_error", "internal_server_error"),
        503 => ("server_error", "service_unavailable"),
        _ => ("invalid_request_error", ""),
    };
    let code = if code.is_empty() {
        status.to_string()
    } else {
        code.to_string()
    };
    let _ = typ;
    WriteOutcome {
        status,
        body: json!({
            "error": {
                "message": message,
                "type": match status {
                    401 => "authentication_error",
                    500 | 503 => "server_error",
                    _ => "invalid_request_error",
                },
                "code": code,
            }
        }),
        raw: None,
    }
}

/// Flat `{error, code, details}` body (smart-rule and
/// name-conflict errors in Go).
pub(crate) fn flat_error(status: u16, message: &str, code: &str) -> WriteOutcome {
    WriteOutcome {
        status,
        body: json!({ "error": message, "code": code, "details": message }),
        raw: None,
    }
}

pub(super) fn parse_body(body: &str) -> Option<Value> {
    serde_json::from_str(body).ok()
}

pub(super) fn object_body(body: &str) -> Option<Map<String, Value>> {
    match parse_body(body) {
        Some(Value::Object(map)) => Some(map),
        _ => None,
    }
}

pub(super) fn raw_object<'a>(
    raw: &'a Map<String, Value>,
    key: &str,
) -> Option<&'a Map<String, Value>> {
    raw.get(key).and_then(Value::as_object)
}

pub(super) fn raw_object_mut<'a>(
    raw: &'a mut Map<String, Value>,
    key: &str,
) -> &'a mut Map<String, Value> {
    if !matches!(raw.get(key), Some(Value::Object(_))) {
        raw.insert(key.to_string(), Value::Object(Map::new()));
    }
    match raw.get_mut(key) {
        Some(Value::Object(map)) => map,
        _ => unreachable!("just inserted an object"),
    }
}

pub(super) fn str_field<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    map.get(key).and_then(Value::as_str)
}
