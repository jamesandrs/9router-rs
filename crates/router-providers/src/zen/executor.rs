//! Zen executor: attempt build, 429 fingerprint rotation, catalog
//! fetch classification, and client error mapping.
//!
//! Ported from bansos-router-go `internal/server/chat.go` (forward
//! pipeline Zen parts) and `internal/upstreams/clients.go` (catalog
//! fetch) under rust-anything (`docs/PORTING.md`).
//!
//! The gate contract: a free-tier 429 resends the same turn under a
//! fresh fingerprint, up to 3 rotations, reshaping to fingerprint
//! tools only on the final rotation; `prompt_cache_key` tracks the
//! session on the responses wire. Provider failures never reach the
//! client as 401/403 (see [`client_error`]).

use std::collections::BTreeMap;

use router_core::convert::{float64_from_i64, saturating_int64};
use router_translator::ordered::marshal_with_order;
use router_translator::responses::chat_to_responses_body;
use router_translator::value::Value;

use super::catalog::{ModelDef, classify};
use super::transform::{normalize_go_body, request_body, retry_shape};

const MIN_REASONING_MAX_TOKENS: f64 = 8192.0;
const REASONING_HEADROOM: f64 = 4096.0;
/// Zen 429 fingerprint rotations per client request. Bound is 3:
/// one rotation proves a burned session/identity, a second covers
/// a colliding fresh identity, a third is the last cheap probe —
/// beyond that a uniform 429 is quota-shaped and further churn
/// only multiplies upstream load and latency before failover.
/// Daily-limit and long Retry-After 429s never rotate at all
/// (zero rotations, fixtured in `rotation_matrix`).
pub const MAX_ZEN_ROTATIONS: u32 = 3;

fn obj_get<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    let Value::Object(members) = value else {
        return None;
    };
    members.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn obj_set(value: &mut Value, key: &str, new: Value) {
    if let Value::Object(members) = value {
        members.retain(|(k, _)| k != key);
        members.push((key.to_string(), new));
    }
}

/// Strip cross-protocol reasoning history that strict
/// upstreams reject (OpenCode 400: `reasoning_details`
/// cannot be preserved across protocols /
/// `provider_metadata`, Harry device 2026-12-30).
/// Detail text survives as `reasoning_content` when the
/// message has none; opaque metadata/signatures drop.
pub fn strip_reasoning_details_history(body: &mut Value) {
    fn clean_message(message: &mut Value) {
        let Value::Object(members) = message else {
            return;
        };
        let mut detail_text = String::new();
        if let Some((_, Value::Array(details))) =
            members.iter().find(|(k, _)| k == "reasoning_details")
        {
            for detail in details {
                for key in ["text", "summary", "content"] {
                    if let Some(text) = obj_get(detail, key).and_then(Value::as_str)
                        && !text.is_empty()
                    {
                        if !detail_text.is_empty() {
                            detail_text.push('\n');
                        }
                        detail_text.push_str(text);
                        break;
                    }
                }
            }
        }
        let has_reasoning = members
            .iter()
            .any(|(k, v)| k == "reasoning_content" && v.as_str().is_some_and(|t| !t.is_empty()));
        members.retain(|(k, _)| {
            !matches!(
                k.as_str(),
                "reasoning_details" | "provider_metadata" | "providerMetadata"
            )
        });
        if !has_reasoning && !detail_text.is_empty() {
            members.push((
                "reasoning_content".to_string(),
                Value::from(detail_text.as_str()),
            ));
        }
        // Content parts can carry the same opaque fields.
        for (_, value) in members.iter_mut() {
            if let Value::Array(parts) = value {
                for part in parts.iter_mut() {
                    if let Value::Object(part_members) = part {
                        part_members.retain(|(k, _)| {
                            !matches!(
                                k.as_str(),
                                "provider_metadata" | "providerMetadata" | "reasoning_details"
                            )
                        });
                    }
                }
            }
        }
    }
    for key in ["messages", "input"] {
        if let Some(Value::Array(messages)) = obj_get(body, key).cloned() {
            let mut messages = messages;
            for message in &mut messages {
                clean_message(message);
            }
            obj_set(body, key, Value::Array(messages));
        }
    }
    if let Value::Object(members) = body {
        members.retain(|(k, _)| k != "provider_metadata" && k != "providerMetadata");
    }
}

/// Gemini 3 tool history requires a thought signature on
/// every functionCall (omp 400 `thought_signature`
/// missing, Harry device 2026-12-30). Preserve a real
/// signature when the client replays one; otherwise send
/// Google's documented dummy skip-validator value, the
/// reference workaround for cross-client history.
pub fn ensure_gemini_thought_signatures(body: &mut Value) {
    const DUMMY: &str = "skip_thought_signature_validator";
    let Some(Value::Array(messages)) = obj_get(body, "messages").cloned() else {
        return;
    };
    let mut messages = messages;
    for message in &mut messages {
        let Value::Object(members) = message else {
            continue;
        };
        for (key, value) in members.iter_mut() {
            match (key.as_str(), value) {
                ("tool_calls", Value::Array(calls)) => {
                    for call in calls.iter_mut() {
                        let has = obj_get(call, "extra_content")
                            .and_then(|extra| obj_get(extra, "google"))
                            .and_then(|google| obj_get(google, "thought_signature"))
                            .and_then(Value::as_str)
                            .is_some_and(|sig| !sig.is_empty());
                        if !has && let Value::Object(call_members) = call {
                            call_members.retain(|(k, _)| k != "extra_content");
                            call_members.push((
                                "extra_content".to_string(),
                                Value::Object(vec![(
                                    "google".to_string(),
                                    Value::Object(vec![(
                                        "thought_signature".to_string(),
                                        Value::from(DUMMY),
                                    )]),
                                )]),
                            ));
                        }
                    }
                }
                ("content", Value::Array(parts)) => {
                    for part in parts.iter_mut() {
                        let is_call = obj_get(part, "functionCall").is_some()
                            || obj_get(part, "function_call").is_some();
                        let has = obj_get(part, "thoughtSignature")
                            .and_then(Value::as_str)
                            .is_some_and(|sig| !sig.is_empty());
                        if is_call
                            && !has
                            && let Value::Object(part_members) = part
                        {
                            part_members.push(("thoughtSignature".to_string(), Value::from(DUMMY)));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    obj_set(body, "messages", Value::Array(messages));
}

/// Caller effort in any spelling, clamped to the
/// Gemini compat ladder for `lower` (bare model id).
fn gemini_effort(body: &Value, lower: &str) -> Option<&'static str> {
    // Thinking can be disabled only on 2.5 non-Pro.
    let can_disable = lower.contains("gemini-2.5") && !lower.contains("pro");
    let clamp_effort = |effort: &str| -> Option<&'static str> {
        match effort.to_ascii_lowercase().as_str() {
            "none" | "off" | "disabled" => Some(if can_disable { "none" } else { "low" }),
            // Pro lanes reject `minimal` (maps to low).
            "minimal" => Some(if lower.contains("pro") {
                "low"
            } else {
                "minimal"
            }),
            "low" => Some("low"),
            "medium" => Some("medium"),
            "high" | "xhigh" | "max" => Some("high"),
            _ => None,
        }
    };
    obj_get(body, "reasoning_effort")
        .and_then(Value::as_str)
        .and_then(clamp_effort)
        .or_else(|| {
            obj_get(body, "reasoning")
                .and_then(|r| obj_get(r, "effort"))
                .and_then(Value::as_str)
                .and_then(clamp_effort)
        })
        .or_else(|| {
            obj_get(body, "output_config")
                .and_then(|c| obj_get(c, "effort"))
                .and_then(Value::as_str)
                .and_then(clamp_effort)
        })
        .or_else(|| {
            // Anthropic `thinking` spelling: disabled ->
            // none/low, a budget maps onto the ladder
            // (Google's own 2.5 budgets: 1024/8192/24576).
            let thinking = obj_get(body, "thinking")?;
            match thinking {
                Value::Bool(false) => clamp_effort("none"),
                Value::Bool(true) => Some("medium"),
                _ => {
                    let kind = obj_get(thinking, "type").and_then(Value::as_str);
                    if matches!(kind, Some("disabled" | "off" | "none")) {
                        return clamp_effort("none");
                    }
                    match obj_get(thinking, "budget_tokens").and_then(Value::as_f64) {
                        Some(budget) if budget <= 0.0 => clamp_effort("none"),
                        Some(budget) if budget <= 2048.0 => Some("low"),
                        Some(budget) if budget <= 16384.0 => Some("medium"),
                        Some(_) => Some("high"),
                        None => Some("medium"),
                    }
                }
            }
        })
}

/// Normalize a chat body for the Gemini API
/// OpenAI-compatibility lane (Harry device: Gemini API
/// 502 upstream reject). Our model rows advertise the full thinking
/// ladder (`none`..`max`), but Google's compat layer
/// accepts `reasoning_effort` `minimal|low|medium|high`
/// only — `none` disables thinking solely on Gemini 2.5
/// non-Pro, `xhigh` exists on a few models only, `max`
/// never — and output above 65,536 tokens rejects.
/// Agent callers also send the Anthropic/Responses
/// spellings (`thinking`, `reasoning.effort`,
/// `output_config.effort`, `max_completion_tokens`),
/// which the compat layer does not read. Map every
/// spelling onto the accepted wire shape instead of
/// forwarding a body upstream refuses whole:
/// effort clamps into the accepted ladder (`none` ->
/// `low` where thinking cannot be disabled), explicit
/// `extra_body.google.thinking_config` wins over
/// `reasoning_effort` (the pair rejects), and the
/// output cap folds into clamped `max_tokens`.
pub fn normalize_gemini_body(body: &mut Value, bare_model: &str) {
    let effort = gemini_effort(body, &bare_model.to_ascii_lowercase());
    // Explicit Google thinking_config + reasoning_effort
    // is a rejected pair; the explicit config wins.
    let explicit_thinking = obj_get(body, "extra_body")
        .and_then(|extra| obj_get(extra, "google"))
        .is_some_and(|google| obj_get(google, "thinking_config").is_some());
    if let Value::Object(members) = body {
        members.retain(|(k, _)| {
            !matches!(
                k.as_str(),
                "reasoning_effort" | "reasoning" | "output_config" | "thinking"
            )
        });
    }
    if let Some(effort) = effort.filter(|_| !explicit_thinking) {
        obj_set(body, "reasoning_effort", Value::from(effort));
    }
    // Output cap: fold every spelling into `max_tokens`
    // clamped to the 65,536 wire ceiling.
    let cap = ["max_tokens", "max_completion_tokens", "max_output_tokens"]
        .iter()
        .find_map(|field| obj_get(body, field).and_then(Value::as_f64))
        .filter(|n| *n > 0.0);
    if let Value::Object(members) = body {
        members.retain(|(k, _)| {
            !matches!(
                k.as_str(),
                "max_tokens" | "max_completion_tokens" | "max_output_tokens"
            )
        });
    }
    if let Some(cap) = cap {
        obj_set(body, "max_tokens", Value::float(cap.min(65_536.0)));
    }
    sanitize_gemini_tools(body);
}

/// Reduce every tool parameter schema in `body` to
/// Google's Schema subset.
fn sanitize_gemini_tools(body: &mut Value) {
    // Tool schemas: Google's Schema proto rejects
    // JSON-Schema spellings agent clients emit (`type`
    // arrays — "Proto field is not repeating" — `$ref`,
    // `anyOf`, `additionalProperties`, constraint
    // keywords) with a whole-request 400. Reduce every
    // function parameter schema to the accepted subset.
    if let Some(Value::Array(tools)) = obj_get(body, "tools").cloned() {
        let mut tools = tools;
        for tool in &mut tools {
            for holder_key in ["function", ""] {
                let holder = if holder_key.is_empty() {
                    Some(tool.clone())
                } else {
                    obj_get(tool, holder_key).cloned()
                };
                let Some(mut holder) = holder else { continue };
                if let Some(params) = obj_get(&holder, "parameters").cloned() {
                    obj_set(&mut holder, "parameters", sanitize_gemini_schema(&params));
                    if holder_key.is_empty() {
                        *tool = holder;
                    } else {
                        obj_set(tool, holder_key, holder);
                    }
                }
            }
        }
        obj_set(body, "tools", Value::Array(tools));
    }
}

/// One JSON-Schema node reduced to Google's Schema
/// subset (see `normalize_gemini_body`). Union types
/// fold to the first non-null branch plus `nullable`;
/// `anyOf`/`oneOf` adopt the first non-null branch;
/// unsupported keywords drop rather than rejecting the
/// whole request upstream.
/// `anyOf`/`oneOf` branch adoption for
/// `sanitize_gemini_schema`; `None` when the node has
/// a concrete shape of its own.
fn sanitize_gemini_union(schema: &Value) -> Option<Value> {
    let get = |key: &str| obj_get(schema, key).cloned();
    for key in ["anyOf", "oneOf"] {
        if let Some(Value::Array(branches)) = get(key)
            && get("type").is_none()
            && get("properties").is_none()
        {
            let nullable = branches
                .iter()
                .any(|b| obj_get(b, "type").and_then(Value::as_str) == Some("null"));
            let branch = branches
                .iter()
                .find(|b| obj_get(b, "type").and_then(Value::as_str) != Some("null"))
                .cloned()
                .unwrap_or(Value::Object(Vec::new()));
            let mut clean = sanitize_gemini_schema(&branch);
            if nullable {
                obj_set(&mut clean, "nullable", Value::Bool(true));
            }
            if let Some(description) = get("description") {
                obj_set(&mut clean, "description", description);
            }
            return Some(clean);
        }
    }
    None
}

fn sanitize_gemini_schema(schema: &Value) -> Value {
    let Value::Object(members) = schema else {
        return Value::Object(vec![("type".to_string(), Value::from("object"))]);
    };
    let get = |key: &str| {
        members
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
    };
    if let Some(clean) = sanitize_gemini_union(schema) {
        return clean;
    }
    let mut out: Vec<(String, Value)> = Vec::new();
    let mut push = |key: &str, value: Value| {
        out.retain(|(k, _)| k != key);
        out.push((key.to_string(), value));
    };
    match get("type") {
        Some(Value::Array(types)) => {
            let names: Vec<&str> = types.iter().filter_map(Value::as_str).collect();
            if names.contains(&"null") {
                push("nullable", Value::Bool(true));
            }
            let concrete = names.iter().find(|n| **n != "null").copied();
            push("type", Value::from(concrete.unwrap_or("string")));
        }
        Some(Value::String(name)) if name != "null" => {
            push("type", Value::from(name.to_ascii_lowercase().as_str()));
        }
        Some(_) => {
            push("type", Value::from("string"));
            push("nullable", Value::Bool(true));
        }
        None if get("properties").is_some() => push("type", Value::from("object")),
        None if get("items").is_some() => push("type", Value::from("array")),
        None => {}
    }
    for key in ["description", "format", "default", "nullable"] {
        if let Some(value) = get(key) {
            push(key, value);
        }
    }
    if let Some(Value::Array(values)) = get("enum") {
        let scalars: Vec<Value> = values
            .into_iter()
            .filter(|v| matches!(v, Value::String(_) | Value::Number(_) | Value::Bool(_)))
            .collect();
        if !scalars.is_empty() {
            push("enum", Value::Array(scalars));
        }
    } else if let Some(value) = get("const") {
        push("enum", Value::Array(vec![value]));
    }
    if let Some(Value::Object(properties)) = get("properties") {
        let names: Vec<String> = properties.iter().map(|(k, _)| k.clone()).collect();
        let clean: Vec<(String, Value)> = properties
            .iter()
            .map(|(k, v)| (k.clone(), sanitize_gemini_schema(v)))
            .collect();
        push("properties", Value::Object(clean));
        if let Some(Value::Array(required)) = get("required") {
            let kept: Vec<Value> = required
                .into_iter()
                .filter(|v| v.as_str().is_some_and(|n| names.iter().any(|p| p == n)))
                .collect();
            if !kept.is_empty() {
                push("required", Value::Array(kept));
            }
        }
    }
    match get("items") {
        Some(Value::Array(tuple)) => {
            if let Some(first) = tuple.first() {
                push("items", sanitize_gemini_schema(first));
            }
        }
        Some(items) => push("items", sanitize_gemini_schema(&items)),
        None => {}
    }
    Value::Object(out)
}

/// Clamp `max_completion_tokens`/`max_tokens` to the model limit,
/// with reasoning headroom.
pub fn clamp_max_tokens(body: &mut Value, max_tokens: i64, reasoning: bool) {
    if max_tokens <= 0 {
        return;
    }
    for field in ["max_completion_tokens", "max_tokens"] {
        let Some(value) = obj_get(body, field).and_then(Value::as_f64) else {
            continue;
        };
        if !matches!(obj_get(body, field), Some(Value::Number(_))) || value <= 0.0 {
            continue;
        }
        let wanted = if reasoning {
            (value + REASONING_HEADROOM).max(MIN_REASONING_MAX_TOKENS)
        } else {
            value
        };
        let capped = wanted.min(float64_from_i64(max_tokens));
        obj_set(body, field, Value::float(capped));
    }
}

fn parse_retry_after_header(header: &str) -> Option<i64> {
    if header.is_empty() {
        return None;
    }
    if let Ok(secs) = header.trim().parse::<f64>() {
        if secs > 0.0 {
            return Some(saturating_int64(secs * 1000.0));
        }
        return None;
    }
    // HTTP-date form: absolute reset instant; wait is
    // date - now (system clock; stale date = no wait).
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
    parse_http_date_unix(header)
        .filter(|reset| *reset > now)
        .map(|reset| (reset - now) * 1000)
}

/// HTTP-date (RFC 7231 IMF-fixdate, plus obsolete
/// RFC 850 / asctime shapes) to unix seconds.
fn parse_http_date_unix(text: &str) -> Option<i64> {
    let text = text.trim();
    // IMF-fixdate: `Fri, 01 Jan 2027 00:00:00 GMT`
    // RFC 850:     `Friday, 01-Jan-27 00:00:00 GMT`
    // asctime:     `Fri Jan  1 00:00:00 2027`
    let month_of = |name: &str| {
        [
            "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
        ]
        .iter()
        .position(|m| *m == name.to_ascii_lowercase())
        .map(|at| i64::try_from(at + 1).unwrap_or(0))
    };
    let (day, month, year, clock) = if let Some((_, rest)) = text.split_once(", ") {
        let rest = rest.strip_suffix(" GMT").unwrap_or(rest);
        let mut parts = rest.split_whitespace();
        let date = parts.next()?;
        if let Some((d, rest)) = date.split_once('-') {
            let (m, y) = rest.split_once('-')?;
            let year: i64 = y.parse().ok()?;
            (
                d.parse().ok()?,
                month_of(m)?,
                if year < 70 { year + 2000 } else { year + 1900 },
                parts.next()?,
            )
        } else {
            let month = month_of(parts.next()?)?;
            let year: i64 = parts.next()?.parse().ok()?;
            (date.parse().ok()?, month, year, parts.next()?)
        }
    } else {
        let mut parts = text.split_whitespace();
        let _weekday = parts.next()?;
        let month = month_of(parts.next()?)?;
        let day: i64 = parts.next()?.parse().ok()?;
        let clock = parts.next()?;
        (day, month, parts.next()?.parse().ok()?, clock)
    };
    // Reuse the RFC3339 civil-date math.
    parse_rfc3339_unix(&format!("{year:04}-{month:02}-{day:02}T{clock}Z"))
}

fn retry_after_from_message(msg: &str) -> Option<i64> {
    let lower = msg.to_lowercase();
    let mut search = 0;
    while let Some(at) = lower[search..].find("retry ") {
        let rest = &lower[search + at + 6..];
        let rest = if let Some(r) = rest.strip_prefix("after ") {
            r
        } else if let Some(r) = rest.strip_prefix("in ") {
            r
        } else {
            search += at + 6;
            continue;
        };
        let num_len = rest
            .bytes()
            .take_while(|b| b.is_ascii_digit() || *b == b'.')
            .count();
        if num_len == 0 {
            search += at + 6;
            continue;
        }
        let Ok(n) = rest[..num_len].parse::<f64>() else {
            search += at + 6;
            continue;
        };
        let after = rest[num_len..]
            .strip_prefix(' ')
            .unwrap_or(&rest[num_len..]);
        let unit_len = after.bytes().take_while(u8::is_ascii_alphabetic).count();
        let unit = &after[..unit_len];
        let ms = match unit {
            "ms" => n,
            "m" | "min" | "minute" | "minutes" => n * 60_000.0,
            "s" | "sec" | "second" | "seconds" => n * 1000.0,
            _ => {
                search += at + 6;
                continue;
            }
        };
        return Some(saturating_int64(ms));
    }
    None
}

/// Retry wait from `Retry-After` / `Retry-After-Ms` headers or an
/// error message hint.
#[must_use]
pub fn retry_after_ms(retry_after: &str, retry_after_ms_header: &str, msg: &str) -> Option<i64> {
    if let Some(ms) = parse_retry_after_header(retry_after) {
        return Some(ms);
    }
    if let Ok(n) = retry_after_ms_header.parse::<f64>()
        && n > 0.0
    {
        return Some(saturating_int64(n));
    }
    if !msg.is_empty() {
        return retry_after_from_message(msg);
    }
    None
}

/// Exact per-IP usage reset from a 429 response, as a
/// unix instant: `Retry-After` / `Retry-After-Ms` /
/// message wait (Zen sends seconds to its UTC-midnight
/// reset; Kilo sends seconds to its per-IP hourly
/// reset), rate-limit reset headers, or body reset
/// fields (`retry_after`, `resets_at`, `reset_at`,
/// epoch s/ms or RFC3339). `None` = upstream gave no
/// exact reset; caller falls back to the provider
/// window, never a shared day countdown for Kilo.
#[must_use]
pub fn warp_429_reset_unix(
    now: i64,
    resp_headers: &BTreeMap<String, String>,
    resp_body: &[u8],
) -> Option<i64> {
    let sane = |reset: i64| (reset > now && reset <= now + 31 * 86_400).then_some(reset);
    // Absolute reset headers (epoch s or ms).
    for name in [
        "x-ratelimit-reset",
        "ratelimit-reset",
        "x-rate-limit-reset",
        "x-ratelimit-reset-requests",
    ] {
        if let Some(raw) = resp_headers.get(name)
            && let Ok(value) = raw.trim().parse::<f64>()
            && value > 0.0
        {
            let epoch = if value > 10_000_000_000.0 {
                value / 1000.0
            } else {
                value
            };
            if let Some(reset) = sane(saturating_int64(epoch)) {
                return Some(reset);
            }
        }
    }
    // Body reset fields, nested under `error` or top.
    if let Ok(body) = Value::parse_bytes(resp_body) {
        for holder in [Some(&body), obj_get(&body, "error")] {
            let Some(holder) = holder else { continue };
            for field in ["resets_at", "reset_at", "resetAt", "resetsAt"] {
                match obj_get(holder, field) {
                    Some(Value::Number(_)) => {
                        if let Some(value) = obj_get(holder, field).and_then(Value::as_f64) {
                            let epoch = if value > 10_000_000_000.0 {
                                value / 1000.0
                            } else {
                                value
                            };
                            if let Some(reset) = sane(saturating_int64(epoch)) {
                                return Some(reset);
                            }
                        }
                    }
                    Some(Value::String(text)) => {
                        if let Some(reset) = parse_rfc3339_unix(text).and_then(sane) {
                            return Some(reset);
                        }
                    }
                    _ => {}
                }
            }
            for field in ["retry_after", "retryAfter", "retry_after_seconds"] {
                if let Some(secs) = obj_get(holder, field).and_then(Value::as_f64)
                    && secs > 0.0
                    && let Some(reset) = sane(now + saturating_int64(secs.ceil()))
                {
                    return Some(reset);
                }
            }
        }
    }
    // Relative wait headers / message.
    let body = String::from_utf8_lossy(resp_body).to_lowercase();
    let wait_ms = retry_after_ms(
        resp_headers.get("retry-after").map_or("", String::as_str),
        resp_headers
            .get("retry-after-ms")
            .map_or("", String::as_str),
        &body,
    )?;
    sane(now + (wait_ms + 999) / 1000)
}

/// RFC3339 (`2027-01-01T00:00:00Z`, optional fraction /
/// offset) to unix seconds; `None` on any other shape.
fn parse_rfc3339_unix(text: &str) -> Option<i64> {
    let text = text.trim();
    let (date, rest) = text.split_once('T')?;
    let mut parts = date.split('-');
    let year: i64 = parts.next()?.parse().ok()?;
    let month: i64 = parts.next()?.parse().ok()?;
    let day: i64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let (time, offset_secs) = if let Some(time) = rest.strip_suffix('Z') {
        (time, 0i64)
    } else if let Some(at) = rest.rfind(['+', '-']) {
        let (time, offset) = rest.split_at(at);
        let sign = if offset.starts_with('-') { -1 } else { 1 };
        let mut digits = offset[1..].split(':');
        let hours: i64 = digits.next()?.parse().ok()?;
        let minutes: i64 = digits.next().unwrap_or("0").parse().ok()?;
        (time, sign * (hours * 3600 + minutes * 60))
    } else {
        (rest, 0)
    };
    let mut clock = time.split(':');
    let hour: i64 = clock.next()?.parse().ok()?;
    let minute: i64 = clock.next()?.parse().ok()?;
    let second: f64 = clock.next().unwrap_or("0").parse().ok()?;
    if !(0..24).contains(&hour) || !(0..60).contains(&minute) || !(0.0..60.0).contains(&second) {
        return None;
    }
    // Days from civil (Howard Hinnant), proleptic Gregorian.
    let shifted = if month <= 2 { year - 1 } else { year };
    let era = shifted.div_euclid(400);
    let year_of_era = shifted.rem_euclid(400);
    let month_prime = (month + 9) % 12;
    let day_of_year = (153 * month_prime + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    Some(days * 86_400 + hour * 3600 + minute * 60 + saturating_int64(second) - offset_secs)
}

/// Client-facing error mapping for a forward failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientError {
    pub status: i64,
    pub typ: String,
    pub code: String,
    pub retry_after_sec: i64,
    pub retryable: bool,
}

/// Map an internal forward failure to the schema clients act on.
/// Provider deactivation (401/403/404) becomes retryable 503, never
/// a fatal auth error.
#[must_use]
pub fn client_error(status: i64, typ: &str, message: &str, retry_after: i64) -> ClientError {
    let mut retry_after_sec = (retry_after + 999) / 1000;
    let (status, typ, code, retryable) = if typ == "security_policy_error" {
        (
            status,
            "invalid_request_error",
            "security_policy_error",
            false,
        )
    } else if typ == "authentication_error" {
        (
            status,
            "authentication_error",
            "authentication_error",
            false,
        )
    } else if status == 429 {
        if retry_after_sec <= 0 {
            retry_after_sec = 60;
        }
        retry_after_sec = retry_after_sec.min(60);
        (429, "rate_limit_error", "rate_limit_exceeded", true)
    } else if matches!(status, 401 | 403 | 404) {
        if retry_after_sec <= 0 {
            retry_after_sec = 30;
        }
        retry_after_sec = retry_after_sec.min(60);
        (503, "server_error", "provider_unavailable", true)
    } else if status >= 500 {
        if retry_after_sec <= 0 {
            retry_after_sec = 5;
        }
        retry_after_sec = retry_after_sec.min(60);
        (status, "server_error", "upstream_error", true)
    } else if status == 400 && message.starts_with("unknown model") {
        (400, "invalid_request_error", "model_not_found", false)
    } else {
        (
            status,
            "invalid_request_error",
            "invalid_request_error",
            false,
        )
    };
    if !retryable {
        retry_after_sec = 0;
    }
    ClientError {
        status,
        typ: typ.to_string(),
        code: code.to_string(),
        retry_after_sec,
        retryable,
    }
}

/// Retry headers for a client error.
#[must_use]
pub fn retry_headers(error: &ClientError) -> BTreeMap<String, String> {
    let mut headers = BTreeMap::from([
        ("Retry-After".to_string(), String::new()),
        ("x-9router-retryable".to_string(), "false".to_string()),
        ("x-should-retry".to_string(), "false".to_string()),
    ]);
    headers.remove("Retry-After");
    if error.retryable {
        headers.insert("x-should-retry".to_string(), "true".to_string());
        headers.insert("x-9router-retryable".to_string(), "true".to_string());
        if error.retry_after_sec > 0 {
            headers.insert("Retry-After".to_string(), error.retry_after_sec.to_string());
        }
    }
    headers
}

/// One Zen attempt: transformed body plus its wire encoding.
#[derive(Debug, Clone)]
pub struct AttemptPlan {
    pub transformed: Value,
    /// Wire bytes: ordered marshal on the chat wire; on the
    /// responses wire the ordered bytes parsed back and encoded
    /// through `chat_to_responses_body`, exactly as the original's
    /// `encode` closure does (translator sub-unit A).
    pub outbound: Vec<u8>,
    pub responses_wire: bool,
    pub model_id: String,
}

/// Encode a transformed body for the wire, as the original's
/// `encode` closure: responses wire goes ordered-bytes -> parse ->
/// `ChatToResponsesBody` -> `String()`; anything else (or a parse
/// failure) is the ordered marshal.
fn encode_outbound(transformed: &Value, responses_wire: bool, model_id: &str) -> Vec<u8> {
    let ordered = match transformed {
        Value::Object(members) => marshal_with_order(members, &[]),
        _ => Vec::new(),
    };
    if responses_wire && let Ok(parsed) = Value::parse_bytes(&ordered) {
        return chat_to_responses_body(&parsed, model_id)
            .to_json_string()
            .into_bytes();
    }
    ordered
}

/// Build a Zen attempt: model set, clamp, transform,
/// `prompt_cache_key` on the responses wire, ordered encode.
#[must_use]
pub fn attempt_plan(
    body: &Value,
    model_id: &str,
    wire_api: &str,
    max_tokens: i64,
    reasoning: bool,
    session: &str,
) -> AttemptPlan {
    let mut attempt_body = body.clone();
    obj_set(&mut attempt_body, "model", Value::from(model_id));
    strip_reasoning_details_history(&mut attempt_body);
    clamp_max_tokens(&mut attempt_body, max_tokens, reasoning);
    let mut transformed = request_body(&attempt_body, wire_api);
    let responses_wire = wire_api == "responses";
    if responses_wire && !session.is_empty() {
        obj_set(&mut transformed, "prompt_cache_key", Value::from(session));
    }
    let outbound = encode_outbound(&transformed, responses_wire, model_id);
    AttemptPlan {
        transformed,
        outbound,
        responses_wire,
        model_id: model_id.to_string(),
    }
}

/// Classify a catalog fetch from listing/index HTTP results.
/// `None` when the fetch fails (listing non-2xx/malformed/empty, or
/// index malformed); a non-2xx index degrades to no index.
#[must_use]
pub fn classify_catalog_fetch(
    listing_status: i64,
    listing_body: &str,
    index_status: i64,
    index_body: &str,
) -> Option<Vec<ModelDef>> {
    if !(200..=299).contains(&listing_status) {
        return None;
    }
    let listing = Value::parse(listing_body).ok()?;
    let indexed = if (200..=299).contains(&index_status) {
        let envelope = Value::parse(index_body).ok()?;
        match obj_get(&envelope, "opencode") {
            None => Value::Undefined,
            Some(opencode) => {
                if !matches!(opencode, Value::Object(_)) {
                    return None;
                }
                obj_get(opencode, "models")
                    .cloned()
                    .unwrap_or(Value::Undefined)
            }
        }
    } else {
        Value::Undefined
    };
    classify(&listing, &indexed)
}

/// Parse a request body the way the server does (Go map shape).
#[must_use]
pub fn parse_request_body(body_json: &str) -> Option<Value> {
    let value = Value::parse(body_json).ok()?;
    if !matches!(value, Value::Object(_)) {
        return None;
    }
    normalize_go_body(&value)
}

/// Outcome of a Zen execution: final status/headers/body plus how
/// many fingerprint rotations were spent.
#[derive(Debug)]
pub struct ZenOutcome {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
    pub rotations: u32,
}

/// Outbound gate-shape self-check before any 429 rotation: the
/// transformed body must carry forced streaming and at least the
/// read+shell allowlisted fingerprint tools; the chat wire also
/// carries the `<env>` system block (the responses transform
/// never injects it — bansos parity — so requiring it there
/// classified every responses-wire 429 shape-invalid and no
/// rotation/hop ever fired, playground included). A
/// shape-invalid 429 is our bug, not a burned session —
/// rotating identity cannot fix it and only churns.
#[must_use]
pub fn gate_shape_ok(transformed: &Value, responses_wire: bool) -> bool {
    if obj_get(transformed, "stream") != Some(&Value::Bool(true)) {
        return false;
    }
    let Some(Value::Array(messages)) = obj_get(transformed, "messages") else {
        return false;
    };
    let has_env = responses_wire
        || messages.iter().any(|m| {
            obj_get(m, "role") == Some(&Value::from("system"))
            && match obj_get(m, "content") {
                Some(Value::String(s)) => s.contains("</env>"),
                Some(Value::Array(parts)) => parts.iter().any(|part| {
                    matches!(obj_get(part, "text"), Some(Value::String(t)) if t.contains("</env>"))
                }),
                _ => false,
            }
        });
    if !has_env {
        return false;
    }
    let Some(Value::Array(tools)) = obj_get(transformed, "tools") else {
        return false;
    };
    let names: Vec<String> = tools
        .iter()
        .filter_map(|tool| {
            obj_get(tool, "name")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| {
                    obj_get(tool, "function")
                        .and_then(|f| obj_get(f, "name"))
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
        })
        .collect();
    names.iter().any(|n| n == "read") && names.iter().any(|n| n == "shell")
}

/// Structured provider error code/type from a 429 body
/// (`error.code`, `error.type`, top-level `code`/`type`),
/// lowercased. Substring body matching alone classified
/// `FreeUsageLimitError` / `security_policy_error` as
/// generic burns; the code field is the upstream's own
/// taxonomy and wins over message wording.
fn structured_error_code(resp_body: &[u8]) -> String {
    let Ok(body) = Value::parse_bytes(resp_body) else {
        return String::new();
    };
    for holder in [obj_get(&body, "error"), Some(&body)] {
        let Some(holder) = holder else { continue };
        for field in ["code", "type", "name"] {
            if let Some(Value::String(text)) = obj_get(holder, field)
                && !text.trim().is_empty()
            {
                return text.trim().to_ascii_lowercase();
            }
        }
    }
    String::new()
}

fn code_is_quota(code: &str) -> bool {
    code.contains("freeusagelimit")
        || code.contains("free_usage")
        || code.contains("quota")
        || code.contains("insufficient")
}

fn code_is_policy(code: &str) -> bool {
    code.contains("security_policy") || code.contains("policy_error") || code.contains("forbidden")
}

/// Transient overload 429: structured code first,
/// wording only when no code field present.
#[must_use]
pub fn transient_429(resp_body: &[u8]) -> bool {
    let code = structured_error_code(resp_body);
    if !code.is_empty() {
        return code_is_transient(&code);
    }
    let body = String::from_utf8_lossy(resp_body).to_lowercase();
    ["overload", "capacity", "temporarily", "try again"]
        .iter()
        .any(|word| body.contains(word))
}

fn code_is_transient(code: &str) -> bool {
    code.contains("overload")
        || code.contains("capacity")
        || code.contains("service_unavailable")
        || code.contains("temporarily")
}

/// Per-leg jitter entropy: body+rotation hashing made
/// identical parallel 429 legs redial in lockstep.
/// Mix a process counter + clock nanos so each leg
/// draws its own wait inside the same bounds.
fn jitter_entropy() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::from(d.subsec_nanos()));
    seq.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ nanos.wrapping_mul(0x2545_f491_4f6c_dd1d)
}

/// 429 rotation decision. Identity rotation on 429 is our kept
/// improvement (Jayden 2026-12-23); this refines when it fires.
/// Uniform Zen 429s are indistinguishable from quota, so the
/// outbound shape is checked first and daily/long waits never churn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RotationDecision {
    /// Rotate identity (after waiting `wait_ms`, bounded small).
    Rotate { wait_ms: i64 },
    /// Do not rotate; surface the 429 for failover/client retry.
    NoRotate(&'static str),
}

/// Classify a Zen 429 for rotation. `rotations` already spent.
#[must_use]
pub fn rotation_decision(
    shape_ok: bool,
    rotations: u32,
    resp_headers: &BTreeMap<String, String>,
    resp_body: &[u8],
) -> RotationDecision {
    if !shape_ok {
        return RotationDecision::NoRotate("shape-invalid");
    }
    if rotations >= MAX_ZEN_ROTATIONS {
        return RotationDecision::NoRotate("bounded-attempts");
    }
    if resp_headers.get("x-should-retry").map(String::as_str) == Some("false") {
        return RotationDecision::NoRotate("x-should-retry-false");
    }
    let body = String::from_utf8_lossy(resp_body).to_lowercase();
    let code = structured_error_code(resp_body);
    if code_is_policy(&code) {
        return RotationDecision::NoRotate("security-policy");
    }
    let wait = retry_after_ms(
        resp_headers.get("retry-after").map_or("", String::as_str),
        resp_headers
            .get("retry-after-ms")
            .map_or("", String::as_str),
        &body,
    );
    if code_is_quota(&code) || body.contains("daily") || wait.is_some_and(|ms| ms > 3_600_000) {
        return RotationDecision::NoRotate("daily-limit");
    }
    let session_shaped = ["session", "identity", "fingerprint"]
        .iter()
        .any(|word| body.contains(word));
    if session_shaped && rotations >= 1 {
        return RotationDecision::NoRotate("session-shaped-once");
    }
    match wait {
        Some(ms) if ms > 2_000 => RotationDecision::NoRotate("retry-after"),
        Some(ms) => RotationDecision::Rotate { wait_ms: ms },
        // Jittered backoff (DeepSeek audit): parallel legs
        // hitting the same 429 must not redial in lockstep.
        // Deterministic per body+rotation so tests pin it;
        // 100..500ms, growing with rotations spent.
        None => {
            let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
            for byte in resp_body {
                hash = (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3);
            }
            hash ^= u64::from(rotations).wrapping_mul(0x9e37_79b9);
            hash ^= jitter_entropy();
            let jitter = i64::try_from(hash % 400).unwrap_or(0);
            RotationDecision::Rotate {
                wait_ms: 100 + jitter + i64::from(rotations) * 100,
            }
        }
    }
}

/// Warp-hop decision for a 429: whether the egress is
/// quota-burnt, merely worth leaving, or the 429 must
/// surface untouched. Identity rotation (above) and
/// egress rotation are different remedies: a daily /
/// quota 429 is per-egress-/64, so hopping escapes it
/// and the /64 burns until UTC reset; a session-shaped
/// or transient-overload 429 says nothing about the
/// egress quota, so hopping (fresh identity per epoch)
/// may help but burning the /64 for the day only
/// shrinks the pool; a shape-invalid 429 is our own
/// outbound bug and `x-should-retry: false` is the
/// upstream saying stop — neither burns nor hops.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Warp429Decision {
    /// Quota-shaped: burn the egress, hop.
    BurnHop,
    /// Hop to a fresh egress/identity, do not burn.
    HopNoBurn(&'static str),
    /// Surface the 429; no burn, no hop.
    Surface(&'static str),
}

/// Classify a Zen/Kilo 429 for Warp reactive hops.
/// `shape_ok` is the outbound gate-shape self-check
/// (Kilo passes `true`: no gate shape to validate).
#[must_use]
pub fn warp_429_decision(
    shape_ok: bool,
    resp_headers: &BTreeMap<String, String>,
    resp_body: &[u8],
) -> Warp429Decision {
    if !shape_ok {
        return Warp429Decision::Surface("shape-invalid");
    }
    let body = String::from_utf8_lossy(resp_body).to_lowercase();
    // Structured code wins over message wording:
    // policy refusals surface (rotation cannot fix
    // them), free-usage/quota codes burn, overload
    // codes hop clean.
    let code = structured_error_code(resp_body);
    if code_is_policy(&code) {
        return Warp429Decision::Surface("security-policy");
    }
    if code_is_quota(&code) {
        return Warp429Decision::BurnHop;
    }
    // x-should-retry:false only surfaces non-quota 429s:
    // quota burns+hops to a fresh egress regardless (the
    // header refuses this egress, not rotation itself).
    let no_retry = resp_headers.get("x-should-retry").map(String::as_str) == Some("false");
    if code_is_transient(&code) {
        return Warp429Decision::HopNoBurn("transient");
    }
    // Hard quota markers first; generic "rate limit"
    // after the session check, because a session-shaped
    // body ("session rate limited") contains it too and
    // must not burn the egress for an identity limit.
    let quota_shaped = [
        "daily",
        "quota",
        "limit reached",
        "free limit",
        "free tier",
        "free usage",
        "exhausted",
    ]
    .iter()
    .any(|word| body.contains(word));
    if quota_shaped {
        return Warp429Decision::BurnHop;
    }
    if no_retry {
        return Warp429Decision::Surface("x-should-retry-false");
    }
    if ["session", "identity", "fingerprint"]
        .iter()
        .any(|word| body.contains(word))
    {
        return Warp429Decision::HopNoBurn("session-shaped");
    }
    // Transient overload wording before generic
    // "rate limit": an overloaded inference service
    // that also says "rate limited" is pacing, not a
    // burnt /64 (pi-bansos triage ordering).
    if ["overload", "capacity", "temporarily", "try again"]
        .iter()
        .any(|word| body.contains(word))
    {
        return Warp429Decision::HopNoBurn("transient");
    }
    if ["rate limit", "rate_limit", "too many requests"]
        .iter()
        .any(|word| body.contains(word))
    {
        return Warp429Decision::BurnHop;
    }
    let wait = retry_after_ms(
        resp_headers.get("retry-after").map_or("", String::as_str),
        resp_headers
            .get("retry-after-ms")
            .map_or("", String::as_str),
        &body,
    );
    // A long wait is a quota window on this egress;
    // a short one is pacing, not a day-long burn.
    if wait.is_some_and(|ms| ms > 3_600_000) {
        return Warp429Decision::BurnHop;
    }
    if wait.is_some() {
        return Warp429Decision::HopNoBurn("retry-after-short");
    }
    // Unlabelled Zen/Kilo free-lane 429: quota-shaped
    // in practice (uniform gate response).
    Warp429Decision::BurnHop
}

/// 403 triage (pi-bansos): IP-flag wording hops egress
/// clean; fingerprint/shape-gate and policy 403s
/// surface (identity rotation is the executor's job,
/// egress burn never). Unknown 403 surfaces: account/
/// permission errors must not churn egresses.
#[must_use]
pub fn warp_403_decision(
    _resp_headers: &BTreeMap<String, String>,
    resp_body: &[u8],
) -> Warp429Decision {
    let code = structured_error_code(resp_body);
    if code_is_policy(&code) {
        return Warp429Decision::Surface("security-policy");
    }
    let body = String::from_utf8_lossy(resp_body).to_lowercase();
    // Shape gate: identity/shape refusal, egress
    // movement cannot fix it and must not burn.
    if body.contains("only be used from within")
        || body.contains("fingerprint")
        || body.contains("shape")
    {
        return Warp429Decision::Surface("shape-gate");
    }
    if [
        "ip blocked",
        "ip flagged",
        "ip address blocked",
        "access denied from your ip",
        "your ip",
        "egress blocked",
    ]
    .iter()
    .any(|word| body.contains(word))
    {
        return Warp429Decision::HopNoBurn("ip-flag");
    }
    Warp429Decision::Surface("forbidden")
}

/// Unified in-request rotation classification: keep
/// rotating inside the same client request on every
/// retryable upstream error — quota/transient 429,
/// IP-flag 403, upstream 5xx (network/connect failures
/// are classified by the caller, no response exists).
/// Non-retryable 4xx and policy/shape refusals surface.
#[must_use]
pub fn warp_retry_decision(
    status: u16,
    shape_ok: bool,
    resp_headers: &BTreeMap<String, String>,
    resp_body: &[u8],
) -> Warp429Decision {
    match status {
        429 => warp_429_decision(shape_ok, resp_headers, resp_body),
        403 => warp_403_decision(resp_headers, resp_body),
        500 | 502 | 503 | 504 => Warp429Decision::HopNoBurn("upstream-5xx"),
        _ => Warp429Decision::Surface("non-retryable"),
    }
}

/// Zen/Kilo Warp-lane classification: like
/// [`warp_retry_decision`], but an unknown 403 on these
/// free lanes hops egress clean (IP-flag in practice;
/// burn only on quota/IP evidence, which the 429 path
/// owns). Policy/shape-gate 403s still surface — egress
/// movement cannot fix them. Scoped to Zen/Kilo Warp
/// lanes by the caller; non-Warp auth 403s and other
/// lanes keep [`warp_retry_decision`].
#[must_use]
pub fn warp_zen_kilo_retry_decision(
    status: u16,
    shape_ok: bool,
    resp_headers: &BTreeMap<String, String>,
    resp_body: &[u8],
) -> Warp429Decision {
    if status == 403 {
        return match warp_403_decision(resp_headers, resp_body) {
            Warp429Decision::Surface("forbidden") => Warp429Decision::HopNoBurn("forbidden-hop"),
            other => other,
        };
    }
    warp_retry_decision(status, shape_ok, resp_headers, resp_body)
}

/// One recorded Zen attempt: endpoint, plan and lane flags.
pub struct ZenAttempt<'a> {
    pub url: &'a str,
    pub plan: &'a AttemptPlan,
    pub wire_api: &'a str,
    pub headers: BTreeMap<String, String>,
    pub free_auth: bool,
    pub rotation_disabled: bool,
}

/// Execute one Zen turn with 429 fingerprint rotation.
///
/// `send` performs one HTTP POST (url, headers, payload) and returns
/// (status, headers, body). `rotate` mints/adopts the next identity
/// header set (lowercase keys, multi-value shape) — the caller
/// owns the identity store lock and CAS generation, so execution
/// itself never holds the lock across HTTP and parallel panel
/// legs run truly concurrently. Rotation only happens on the
/// free lane (`free_auth`), while rotation is enabled, and while
/// the upstream does not say `x-should-retry: false`; the final
/// rotation reshapes to fingerprint tools and refreshes
/// `prompt_cache_key`.
///
/// # Errors
/// Propagates the first send error when no response was received; a
/// send error mid-rotation surfaces as a 502 outcome, matching the
/// original.
pub async fn execute_zen<F, Fut, R, RFut>(
    attempt: ZenAttempt<'_>,
    mut rotate: R,
    mut send: F,
) -> Result<ZenOutcome, String>
where
    F: FnMut(String, BTreeMap<String, String>, Vec<u8>) -> Fut,
    Fut: std::future::Future<Output = Result<(u16, BTreeMap<String, String>, Vec<u8>), String>>,
    R: FnMut(BTreeMap<String, Vec<String>>) -> RFut,
    RFut: std::future::Future<Output = Result<BTreeMap<String, Vec<String>>, String>>,
{
    let ZenAttempt {
        url,
        plan,
        wire_api,
        headers,
        free_auth,
        rotation_disabled,
    } = attempt;
    let (mut status, mut resp_headers, mut resp_body) =
        send(url.to_string(), headers.clone(), plan.outbound.clone()).await?;
    let mut headers = headers;
    let mut rotations = 0;
    let shape_ok = gate_shape_ok(&plan.transformed, plan.responses_wire);
    while status == 429 && free_auth && !rotation_disabled {
        let wait_ms = match rotation_decision(shape_ok, rotations, &resp_headers, &resp_body) {
            RotationDecision::Rotate { wait_ms } => wait_ms,
            RotationDecision::NoRotate(_) => break,
        };
        if wait_ms > 0 {
            std::thread::sleep(std::time::Duration::from_millis(
                u64::try_from(wait_ms).unwrap_or(0),
            ));
        }
        let prev: BTreeMap<String, Vec<String>> = headers
            .iter()
            .map(|(k, v)| (k.clone(), vec![v.clone()]))
            .collect();
        let rotated = rotate(prev).await?;
        headers = rotated
            .into_iter()
            .filter_map(|(k, vs)| vs.into_iter().next().map(|v| (k, v)))
            .collect();
        rotations += 1;
        let mut payload = plan.transformed.clone();
        if rotations >= MAX_ZEN_ROTATIONS
            && let Some(shaped) = retry_shape(&payload, wire_api)
        {
            payload = shaped;
        }
        if plan.responses_wire
            && let Some(session) = headers.get("x-opencode-session")
            && !session.is_empty()
        {
            obj_set(
                &mut payload,
                "prompt_cache_key",
                Value::from(session.as_str()),
            );
        }
        let outbound = encode_outbound(&payload, plan.responses_wire, &plan.model_id);
        match send(url.to_string(), headers.clone(), outbound).await {
            Ok((s, h, b)) => {
                status = s;
                resp_headers = h;
                resp_body = b;
            }
            Err(_) => {
                return Ok(ZenOutcome {
                    status: 502,
                    headers: BTreeMap::new(),
                    body: Vec::new(),
                    rotations,
                });
            }
        }
    }
    Ok(ZenOutcome {
        status,
        headers: resp_headers,
        body: resp_body,
        rotations,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn gemini_thought_signature_dummy_and_preserve() {
        let mut body = router_translator::value::Value::parse(
            r#"{"messages":[
              {"role":"assistant","tool_calls":[{"id":"1","type":"function","function":{"name":"read","arguments":"{}"}}]},
              {"role":"assistant","tool_calls":[{"id":"2","type":"function","function":{"name":"read","arguments":"{}"},
                "extra_content":{"google":{"thought_signature":"real-sig"}}}]}]}"#,
        )
        .expect("parse");
        super::ensure_gemini_thought_signatures(&mut body);
        let text =
            String::from_utf8_lossy(&router_translator::ordered::marshal(&body)).into_owned();
        assert!(text.contains("skip_thought_signature_validator"), "{text}");
        assert!(text.contains("real-sig"), "{text}");
    }

    #[test]
    fn normalize_gemini_body_clamps_effort_and_cap() {
        let run = |json: &str, model: &str| {
            let mut body = router_translator::value::Value::parse(json).expect("parse");
            super::normalize_gemini_body(&mut body, model);
            String::from_utf8_lossy(&router_translator::ordered::marshal(&body)).into_owned()
        };
        // Advertised ladder top + uncapped output: the
        // Harry 502 shape.
        let text = run(
            r#"{"reasoning_effort":"xhigh","max_completion_tokens":131072}"#,
            "gemini-3-flash-preview",
        );
        assert!(text.contains(r#""reasoning_effort":"high""#), "{text}");
        assert!(text.contains(r#""max_tokens":65536"#), "{text}");
        assert!(!text.contains("max_completion_tokens"), "{text}");
        // `none` only disables on 2.5 non-Pro.
        let text = run(r#"{"reasoning_effort":"none"}"#, "gemini-3-pro-preview");
        assert!(text.contains(r#""reasoning_effort":"low""#), "{text}");
        let text = run(r#"{"reasoning_effort":"none"}"#, "gemini-2.5-flash");
        assert!(text.contains(r#""reasoning_effort":"none""#), "{text}");
        // Anthropic/Responses spellings fold across.
        let text = run(
            r#"{"thinking":{"type":"enabled","budget_tokens":24576},"max_tokens":4096}"#,
            "gemini-2.5-pro",
        );
        assert!(text.contains(r#""reasoning_effort":"high""#), "{text}");
        assert!(!text.contains(r#""thinking""#), "{text}");
        assert!(text.contains(r#""max_tokens":4096"#), "{text}");
        let text = run(r#"{"reasoning":{"effort":"max"}}"#, "gemini-2.5-flash");
        assert!(text.contains(r#""reasoning_effort":"high""#), "{text}");
        // Explicit Google thinking_config wins; the pair
        // would reject.
        let text = run(
            r#"{"reasoning_effort":"high","extra_body":{"google":{"thinking_config":{"thinking_level":"low"}}}}"#,
            "gemini-3-flash-preview",
        );
        assert!(!text.contains("reasoning_effort"), "{text}");
        assert!(text.contains("thinking_config"), "{text}");
        // Unknown effort drops instead of rejecting whole.
        let text = run(r#"{"reasoning_effort":"turbo"}"#, "gemini-2.5-flash");
        assert!(!text.contains("reasoning_effort"), "{text}");
        // Tool schema proto rejects: `type` array,
        // `$ref`/`anyOf`/`additionalProperties` and
        // constraint keywords reduce to the subset.
        let text = run(
            r##"{"tools":[{"type":"function","function":{"name":"read","parameters":{"type":"object","additionalProperties":false,"properties":{"path":{"type":["string","null"],"minLength":1},"mode":{"anyOf":[{"type":"string","enum":["a","b"]},{"type":"null"}]},"ref":{"$ref":"#/$defs/x"}},"required":["path","ghost"]}}}]}"##,
            "gemini-3-flash-preview",
        );
        assert!(text.contains(r#""type":"string""#), "{text}");
        assert!(text.contains(r#""nullable":true"#), "{text}");
        assert!(text.contains(r#""enum":["a","b"]"#), "{text}");
        assert!(text.contains(r#""required":["path"]"#), "{text}");
        for rejected in [
            "additionalProperties",
            "minLength",
            "anyOf",
            "$ref",
            "ghost",
        ] {
            assert!(!text.contains(rejected), "{rejected}: {text}");
        }
    }

    #[test]
    fn strip_reasoning_details_history_keeps_text() {
        let mut body = router_translator::value::Value::parse(
            r#"{"provider_metadata":{"x":1},"messages":[
              {"role":"assistant","content":"hi",
               "reasoning_details":[{"type":"reasoning.text","text":"thought","signature":"sig"}],
               "provider_metadata":{"anthropic":{"signature":"s"}}},
              {"role":"assistant","content":"yo","reasoning_content":"kept",
               "reasoning_details":[{"text":"dropped"}]}]}"#,
        )
        .expect("parse");
        super::strip_reasoning_details_history(&mut body);
        let text = router_translator::ordered::marshal(&body);
        let text = String::from_utf8_lossy(&text);
        assert!(!text.contains("reasoning_details"), "{text}");
        assert!(!text.contains("provider_metadata"), "{text}");
        assert!(!text.contains("signature"), "{text}");
        assert!(text.contains(r#""reasoning_content":"thought""#), "{text}");
        assert!(text.contains(r#""reasoning_content":"kept""#), "{text}");
    }

    use super::*;

    #[test]
    fn clamp_reasoning_headroom() {
        let mut body = parse_request_body(r#"{"max_tokens":100}"#).expect("parse");
        clamp_max_tokens(&mut body, 8192, true);
        assert_eq!(
            obj_get(&body, "max_tokens").and_then(Value::as_f64),
            Some(8192.0)
        );
    }

    #[test]
    fn retry_after_hints() {
        assert_eq!(retry_after_ms("120", "", ""), Some(120_000));
        assert_eq!(retry_after_ms("", "", "retry after 30s"), Some(30_000));
        assert_eq!(retry_after_ms("", "", "no hint"), None);
    }

    #[test]
    fn warp_429_exact_reset_per_ip() {
        let now = 1_798_480_000;
        // Zen: Retry-After counts to its UTC-midnight reset.
        let zen = BTreeMap::from([("retry-after".to_string(), "18912".to_string())]);
        assert_eq!(warp_429_reset_unix(now, &zen, b"{}"), Some(now + 18_912));
        // Kilo: Retry-After counts to its hourly per-IP reset.
        let kilo = BTreeMap::from([("retry-after".to_string(), "1234".to_string())]);
        assert_eq!(warp_429_reset_unix(now, &kilo, b"{}"), Some(now + 1_234));
        // Body absolute reset wins over a relative hint.
        let body = format!(
            r#"{{"error":{{"resets_at":{},"retry_after":60}}}}"#,
            now + 7_200
        );
        assert_eq!(
            warp_429_reset_unix(now, &zen, body.as_bytes()),
            Some(now + 7_200)
        );
        // RFC3339 + epoch-ms header forms.
        let rfc = br#"{"error":{"reset_at":"2027-01-01T00:00:00Z"}}"#;
        assert_eq!(
            warp_429_reset_unix(now, &BTreeMap::new(), rfc),
            Some(1_798_761_600)
        );
        let header = BTreeMap::from([(
            "x-ratelimit-reset".to_string(),
            ((now + 900) * 1000).to_string(),
        )]);
        assert_eq!(warp_429_reset_unix(now, &header, b"{}"), Some(now + 900));
        // No exact signal / stale reset: caller window fallback.
        assert_eq!(
            warp_429_reset_unix(now, &BTreeMap::new(), b"rate limit"),
            None
        );
        let stale = BTreeMap::from([("retry-after".to_string(), "0".to_string())]);
        assert_eq!(warp_429_reset_unix(now, &stale, b"{}"), None);
    }

    #[test]
    fn provider_auth_becomes_retryable_503() {
        let error = client_error(401, "", "no", 0);
        assert_eq!(error.status, 503);
        assert!(error.retryable);
        assert_eq!(error.retry_after_sec, 30);
    }

    #[test]
    fn responses_wire_outbound_is_encoded() {
        let body = parse_request_body(
            r#"{"model":"x","messages":[{"role":"system","content":"be terse"},{"role":"user","content":"hi"}]}"#,
        )
        .expect("parse");
        let plan = attempt_plan(&body, "m1", "responses", 0, false, "ses_1");
        let outbound = String::from_utf8(plan.outbound).expect("utf8");
        assert!(
            outbound.contains(r#""input":[{"role":"user""#),
            "{outbound}"
        );
        assert!(outbound.contains(r#""instructions":"#), "{outbound}");
        assert!(
            outbound.contains(r#""prompt_cache_key":"ses_1""#),
            "{outbound}"
        );
        assert!(!outbound.contains(r#""messages""#), "{outbound}");
    }

    #[test]
    fn rotation_matrix() {
        let none = BTreeMap::new();
        // Shape-invalid: never rotate (our bug, not burned session).
        assert_eq!(
            rotation_decision(false, 0, &none, b"rate limited"),
            RotationDecision::NoRotate("shape-invalid")
        );
        // Session-shaped: rotate once, then stop.
        match rotation_decision(true, 0, &none, b"session rate limited") {
            RotationDecision::Rotate { wait_ms } => {
                assert!((100..500).contains(&wait_ms), "jitter {wait_ms}");
            }
            other @ RotationDecision::NoRotate(_) => panic!("expected rotate, got {other:?}"),
        }
        assert_eq!(
            rotation_decision(true, 1, &none, b"session rate limited"),
            RotationDecision::NoRotate("session-shaped-once")
        );
        // Daily limit: no churn, surface for failover.
        assert_eq!(
            rotation_decision(true, 0, &none, b"daily limit reached"),
            RotationDecision::NoRotate("daily-limit")
        );
        // Standard: short Retry-After waits then rotates; long honoured.
        let short = BTreeMap::from([("retry-after".to_string(), "1".to_string())]);
        assert_eq!(
            rotation_decision(true, 0, &short, b"slow down"),
            RotationDecision::Rotate { wait_ms: 1000 }
        );
        let long = BTreeMap::from([("retry-after".to_string(), "60".to_string())]);
        assert_eq!(
            rotation_decision(true, 0, &long, b"slow down"),
            RotationDecision::NoRotate("retry-after")
        );
        // Bounded attempts + upstream no-retry.
        assert_eq!(
            rotation_decision(true, MAX_ZEN_ROTATIONS, &none, b"slow down"),
            RotationDecision::NoRotate("bounded-attempts")
        );
        let no = BTreeMap::from([("x-should-retry".to_string(), "false".to_string())]);
        assert_eq!(
            rotation_decision(true, 0, &no, b"slow down"),
            RotationDecision::NoRotate("x-should-retry-false")
        );
        // Gate shape: transformed attempt passes; raw body fails.
        let body =
            parse_request_body(r#"{"model":"x","messages":[{"role":"user","content":"hi"}]}"#)
                .expect("parse");
        let plan = attempt_plan(&body, "m1", "chat", 0, false, "ses_1");
        assert!(gate_shape_ok(&plan.transformed, false));
        assert!(!gate_shape_ok(&body, false));
        // Responses wire: no <env> injection (bansos parity),
        // shape must still pass or 429s never rotate/hop.
        let plan = attempt_plan(&body, "m1", "responses", 0, false, "ses_1");
        assert!(gate_shape_ok(&plan.transformed, true));
    }

    #[test]
    fn warp_429_classification() {
        let none = BTreeMap::new();
        // Quota/daily burns + hops (per-/64 window).
        assert_eq!(
            warp_429_decision(true, &none, b"daily limit reached"),
            Warp429Decision::BurnHop
        );
        assert_eq!(
            warp_429_decision(true, &none, b"rate limit exceeded"),
            Warp429Decision::BurnHop
        );
        // Session/transient hops without burning the /64.
        assert_eq!(
            warp_429_decision(true, &none, b"session rate limited"),
            Warp429Decision::HopNoBurn("session-shaped")
        );
        assert_eq!(
            warp_429_decision(true, &none, b"model overloaded, try again"),
            Warp429Decision::HopNoBurn("transient")
        );
        // Shape-invalid / upstream no-retry surfaces.
        assert_eq!(
            warp_429_decision(false, &none, b"daily limit reached"),
            Warp429Decision::Surface("shape-invalid")
        );
        // x-should-retry:false means "don't retry this
        // egress/identity" — a quota 429 still burns+hops
        // to a fresh egress inside the same client request.
        let no = BTreeMap::from([("x-should-retry".to_string(), "false".to_string())]);
        assert_eq!(
            warp_429_decision(true, &no, b"daily limit reached"),
            Warp429Decision::BurnHop
        );
        // Long Retry-After = quota window; short = pacing.
        let long = BTreeMap::from([("retry-after".to_string(), "7200".to_string())]);
        assert_eq!(
            warp_429_decision(true, &long, b"slow down"),
            Warp429Decision::BurnHop
        );
        let short = BTreeMap::from([("retry-after".to_string(), "30".to_string())]);
        assert_eq!(
            warp_429_decision(true, &short, b"slow down"),
            Warp429Decision::HopNoBurn("retry-after-short")
        );
    }

    #[test]
    fn warp_retry_decision_covers_retryable_classes() {
        let none = BTreeMap::new();
        // 429 quota with transient wording still hops.
        assert_eq!(
            warp_retry_decision(429, true, &none, b"free limit reached, try again later"),
            Warp429Decision::BurnHop
        );
        // 403 IP-flag hops clean; policy/shape surfaces.
        assert_eq!(
            warp_retry_decision(403, true, &none, b"your ip is blocked"),
            Warp429Decision::HopNoBurn("ip-flag")
        );
        assert!(matches!(
            warp_retry_decision(403, true, &none, b"forbidden"),
            Warp429Decision::Surface(_)
        ));
        // Zen/Kilo Warp lanes: unknown 403 hops clean,
        // policy/shape still surfaces.
        assert_eq!(
            warp_zen_kilo_retry_decision(403, true, &none, b"forbidden"),
            Warp429Decision::HopNoBurn("forbidden-hop")
        );
        assert!(matches!(
            warp_zen_kilo_retry_decision(
                403,
                true,
                &none,
                b"this model can only be used from within OpenCode"
            ),
            Warp429Decision::Surface(_)
        ));
        // 5xx upstream errors rotate clean, keep retrying
        // in-request; non-retryable 4xx surfaces.
        for status in [500, 502, 503, 504] {
            assert_eq!(
                warp_retry_decision(status, true, &none, b"upstream error"),
                Warp429Decision::HopNoBurn("upstream-5xx"),
                "{status}"
            );
        }
        for status in [400, 401, 404, 422] {
            assert!(
                matches!(
                    warp_retry_decision(status, true, &none, b"bad request"),
                    Warp429Decision::Surface(_)
                ),
                "{status}"
            );
        }
        // Single client request: 429, 429, 200 = hop, hop, done.
        let sequence = [429u16, 429, 200];
        let hops = sequence
            .iter()
            .filter(|status| {
                matches!(
                    warp_retry_decision(**status, true, &none, b"daily limit reached"),
                    Warp429Decision::BurnHop | Warp429Decision::HopNoBurn(_)
                )
            })
            .count();
        assert_eq!(hops, 2);
    }

    #[test]
    fn catalog_fetch_classification() {
        let listing = r#"{"data":[{"id":"big-pickle","type":"chat"}]}"#;
        let index = r#"{"opencode":{"models":{"big-pickle":{"cost":{"input":0,"output":0}}}}}"#;
        let models = classify_catalog_fetch(200, listing, 200, index).expect("models");
        assert_eq!(models.len(), 1);
        assert!(classify_catalog_fetch(500, listing, 200, index).is_none());
        assert!(classify_catalog_fetch(200, listing, 200, "not json").is_none());
    }

    #[test]
    fn http_date_forms_parse() {
        let want = super::parse_rfc3339_unix("2027-01-01T00:00:00Z").unwrap();
        assert_eq!(
            super::parse_http_date_unix("Fri, 01 Jan 2027 00:00:00 GMT"),
            Some(want)
        );
        assert_eq!(
            super::parse_http_date_unix("Friday, 01-Jan-27 00:00:00 GMT"),
            Some(want)
        );
        assert_eq!(
            super::parse_http_date_unix("Fri Jan  1 00:00:00 2027"),
            Some(want)
        );
        assert_eq!(super::parse_http_date_unix("garbage"), None);
    }

    #[test]
    fn structured_codes_and_403_triage() {
        use std::collections::BTreeMap;
        let h = BTreeMap::new();
        assert_eq!(
            super::warp_429_decision(true, &h, br#"{"error":{"code":"FreeUsageLimitError"}}"#),
            super::Warp429Decision::BurnHop
        );
        assert!(matches!(
            super::warp_429_decision(true, &h, br#"{"error":{"code":"security_policy_error"}}"#),
            super::Warp429Decision::Surface(_)
        ));
        assert!(matches!(
            super::warp_429_decision(true, &h, br#"{"error":{"code":"overloaded_error"}}"#),
            super::Warp429Decision::HopNoBurn(_)
        ));
        assert!(matches!(
            super::warp_403_decision(&h, b"access denied from your ip"),
            super::Warp429Decision::HopNoBurn("ip-flag")
        ));
        assert!(matches!(
            super::warp_403_decision(&h, b"forbidden"),
            super::Warp429Decision::Surface(_)
        ));
        // Recorded-shape fixtures (AUDIT v3 P0):
        // transient / quota / shape-gate bodies.
        assert!(matches!(
            super::warp_429_decision(true, &h, b"inference service overloaded, rate limited"),
            super::Warp429Decision::HopNoBurn("transient")
        ));
        assert_eq!(
            super::warp_429_decision(true, &h, br#"{"error":{"message":"Free usage exceeded"}}"#),
            super::Warp429Decision::BurnHop
        );
        assert!(matches!(
            super::warp_403_decision(&h, b"this model can only be used from within OpenCode"),
            super::Warp429Decision::Surface("shape-gate")
        ));
        // Classifier matrix: structured code wins over
        // wording; transient structured-first.
        assert!(super::transient_429(
            br#"{"error":{"code":"overloaded_error","message":"quota"}}"#
        ));
        assert!(!super::transient_429(
            br#"{"error":{"code":"FreeUsageLimitError","message":"overloaded"}}"#
        ));
        assert!(super::transient_429(b"capacity, try again"));
        assert_eq!(
            super::warp_429_decision(true, &h, br#"{"error":{"code":"quota_exceeded"}}"#),
            super::Warp429Decision::BurnHop
        );
        assert!(matches!(
            super::warp_429_decision(true, &h, b"fingerprint mismatch, rate limit"),
            super::Warp429Decision::HopNoBurn("session-shaped")
        ));
    }
}
