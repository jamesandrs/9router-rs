//! Flat/envelope/auth JSON error responses.

use crate::{Response, Value, header, json, reply_response};

// ---------- dashboard auth (1a-iii) ----------

/// Flat `{error: ...}` body (Go auth handler shape).
pub(crate) fn flat_error_response(status: u16, message: &str) -> Response {
    reply_response(
        status,
        Some("application/json"),
        json!({ "error": message }).to_string().into_bytes(),
    )
}

/// Go `WriteJSONError` envelope (gate/settings shape).
pub(crate) fn envelope_error_response(status: u16, message: &str) -> Response {
    let (typ, code) = match status {
        400 => ("invalid_request_error", "bad_request"),
        401 => ("authentication_error", "invalid_api_key"),
        403 => ("permission_error", "forbidden"),
        409 => ("invalid_request_error", "conflict"),
        429 => ("rate_limit_error", "rate_limit_exceeded"),
        501 => ("invalid_request_error", "not_implemented"),
        503 => ("server_error", "service_unavailable"),
        _ => ("server_error", "internal_server_error"),
    };
    reply_response(
        status,
        Some("application/json"),
        json!({"error": {"message": message, "type": typ, "code": code}})
            .to_string()
            .into_bytes(),
    )
}

/// JSON response with optional session cookie, `no-store`
/// (auth responses) and `Retry-After` (lockout).
#[allow(clippy::needless_pass_by_value)] // body consumed by serialization convention
pub(crate) fn auth_json_response(
    status: u16,
    body: Value,
    cookie: Option<String>,
    retry_after: Option<u64>,
) -> Response {
    let mut response = reply_response(
        status,
        Some("application/json"),
        body.to_string().into_bytes(),
    );
    let headers = response.headers_mut();
    headers.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    if let Some(cookie) = cookie
        && let Ok(value) = header::HeaderValue::from_str(&cookie)
    {
        headers.insert(header::SET_COOKIE, value);
    }
    if let Some(retry) = retry_after
        && let Ok(value) = header::HeaderValue::from_str(&retry.to_string())
    {
        headers.insert(header::RETRY_AFTER, value);
    }
    response
}
