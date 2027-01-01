use serde_json::{Map, Value, json};

use crate::activity::{Event, InFlight, Tz, redact_headers, redact_payload};

use super::mapping::{
    cached_of, connection_name, connection_of, error_view, is_ok, num, protocol_of, provider_of,
    rfc3339_ms,
};
use super::period::{StatsWindow, add_local_days, resolve_stats_window};

// ---------- GET /api/usage/request-details[/{id}] ----------

/// The detail-row id, in the Go primary-key shape
/// (`<millis>-<model>`).
pub(super) fn detail_id(event: &Event) -> String {
    format!("{}-{}", event.timestamp, event.model)
}

fn detail_status(event: &Event) -> &'static str {
    if is_ok(event) { "success" } else { "error" }
}

/// Serving connection id for the row: the recorded
/// account when the lane picked one (Antigravity/Kiro
/// `antigravity-<hash>`), else the synthetic keyless
/// connection. Empty only when neither is known.
fn detail_connection_id(event: &Event) -> String {
    if !event.connection_id.is_empty() {
        return event.connection_id.clone();
    }
    connection_of(&event.upstream)
        .unwrap_or_default()
        .to_string()
}

fn detail_account(event: &Event) -> String {
    let id = detail_connection_id(event);
    if let Some(name) = connection_name(&id) {
        return name.to_string();
    }
    if id.is_empty() {
        "Default".to_string()
    } else {
        id
    }
}

fn detail_tokens(event: &Event) -> Value {
    json!({
        "prompt_tokens": event.input_tokens,
        "completion_tokens": event.output_tokens,
        "cached_tokens": cached_of(event).max(0),
        "cache_creation_input_tokens": event.cache_creation_tokens.unwrap_or(0).max(0),
        "reasoning_tokens": event.reasoning_tokens.unwrap_or(0).max(0),
    })
}

/// Model caps snapshot for the detail views: context/max
/// output/effort/thinking as recorded at serve time (`null`/
/// `""` when the forward path did not supply them, e.g.
/// older rows) so Gemini/Kiro caps are visible per request.
fn detail_caps(event: &Event) -> Value {
    json!({
        "contextWindow": event.context_window,
        "maxOutputTokens": event.max_output_tokens,
        "effort": event.effort,
        "thinking": event.thinking,
    })
}

/// Redacted headers as a JSON object. Re-redacted on
/// exposure (defense in depth): a legacy/imported row can
/// never serve a credential value through this API.
fn detail_headers(headers: &std::collections::BTreeMap<String, String>) -> Value {
    json!(redact_headers(headers))
}

/// Output tokens per second over the whole turn
/// (`OmniRoute` TPS column); `null` when unmeasurable.
fn detail_tps(event: &Event) -> Value {
    if event.output_tokens > 0 && event.duration_ms > 0 {
        // Tenths of a token/sec, integer math (no float cast).
        let tenths = (i128::from(event.output_tokens) * 10_000 + i128::from(event.duration_ms) / 2)
            / i128::from(event.duration_ms);
        let text = format!("{}.{}", tenths / 10, tenths % 10);
        text.parse::<serde_json::Number>()
            .map_or(Value::Null, Value::Number)
    } else {
        Value::Null
    }
}

fn detail_cache_source(event: &Event) -> &'static str {
    if cached_of(event) > 0 {
        "Upstream (Provider)"
    } else {
        "None"
    }
}

/// Stored payload for the API: re-redacted on exposure
/// (legacy/imported rows), parsed JSON when valid, the
/// raw (bounded) string otherwise (SSE/truncated), `null`
/// when nothing was captured/pruned.
fn payload_value(text: &str) -> Value {
    if text.is_empty() {
        return Value::Null;
    }
    let redacted = redact_payload(text);
    serde_json::from_str::<Value>(&redacted).unwrap_or_else(|_| json!(redacted))
}

/// Typed payload envelope: never a bare escaped string for
/// JSON/SSE-shaped text. `truncated` when storage elided.
fn payload_envelope(text: &str) -> Value {
    if text.is_empty() {
        return json!({"kind":"text","truncated":false,"value":null});
    }
    let redacted = redact_payload(text);
    let truncated = redacted.contains("[TRUNCATED]");
    if redacted.lines().any(|l| l.starts_with("data:")) {
        return json!({"kind":"sse","truncated":truncated,"value":redacted,"assembled":assemble_sse(&redacted)});
    }
    match serde_json::from_str::<Value>(&redacted) {
        Ok(v) => json!({"kind":"json","truncated":truncated,"value":v}),
        Err(_) => json!({"kind":"text","truncated":truncated,"value":redacted}),
    }
}

/// Assemble SSE frames (chat delta, Anthropic block delta,
/// Responses `output_text` delta) into one message view.
fn assemble_sse(text: &str) -> Value {
    let (mut content, mut reasoning) = (String::new(), String::new());
    let (mut tool_calls, mut chunks) = (Vec::new(), 0_i64);
    let (mut finish, mut usage, mut model) = (Value::Null, Value::Null, Value::Null);
    for line in text.lines() {
        let Some(data) = line.strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data == "[DONE]" || data.is_empty() {
            continue;
        }
        let Ok(f) = serde_json::from_str::<Value>(data) else {
            continue;
        };
        chunks += 1;
        if let Some(m) = f.get("model") {
            model = m.clone();
        }
        if let Some(u) = f.get("usage").filter(|u| !u.is_null()) {
            usage = u.clone();
        }
        if let Some(choice) = f
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|c| c.first())
        {
            if let Some(fr) = choice.get("finish_reason").filter(|v| !v.is_null()) {
                finish = fr.clone();
            }
            if let Some(d) = choice.get("delta") {
                if let Some(s) = content_text(d.get("content")) {
                    content.push_str(&s);
                }
                for k in ["reasoning_content", "reasoning"] {
                    if let Some(s) = d.get(k).and_then(Value::as_str) {
                        reasoning.push_str(s);
                    }
                }
                if let Some(calls) = d.get("tool_calls").and_then(Value::as_array) {
                    for c in calls {
                        tool_calls.push(c.clone());
                    }
                }
            }
        }
        if let Some(d) = f.get("delta") {
            match d.get("type").and_then(Value::as_str) {
                Some("text_delta") => {
                    if let Some(s) = d.get("text").and_then(Value::as_str) {
                        content.push_str(s);
                    }
                }
                Some("thinking_delta") => {
                    if let Some(s) = d.get("thinking").and_then(Value::as_str) {
                        reasoning.push_str(s);
                    }
                }
                _ => {}
            }
        }
        if f.get("type").and_then(Value::as_str) == Some("response.output_text.delta")
            && let Some(s) = f.get("delta").and_then(Value::as_str)
        {
            content.push_str(s);
        }
        if let Some(fr) = f.get("stop_reason").filter(|v| !v.is_null()) {
            finish = fr.clone();
        }
    }
    json!({"content":content,"reasoning":reasoning,"toolCalls":tool_calls,
           "finishReason":finish,"usage":usage,"model":model,"chunks":chunks})
}

/// `request.messages` from the captured client payload
/// (`messages`, else Responses `input` array).
fn payload_messages(request: &Value) -> Value {
    for key in ["messages", "input"] {
        if let Some(items) = request.get(key).and_then(Value::as_array) {
            return Value::Array(items.clone());
        }
    }
    json!([])
}

fn content_text(content: Option<&Value>) -> Option<String> {
    match content {
        Some(Value::String(text)) if !text.is_empty() => Some(text.clone()),
        Some(Value::Array(parts)) => {
            let joined: String = parts
                .iter()
                .filter_map(|part| {
                    part.get("text")
                        .and_then(Value::as_str)
                        .or_else(|| part.as_str())
                })
                .collect();
            (!joined.is_empty()).then_some(joined)
        }
        _ => None,
    }
}

/// Assistant text from the captured response payload:
/// chat `choices[].message.content`, Anthropic `content`
/// blocks, Responses `output_text`, or concatenated SSE
/// `delta.content` frames. Empty when not extractable.
fn payload_content(response_text: &str, response: &Value) -> String {
    if let Some(choice) = response
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
    {
        if let Some(text) = content_text(choice.get("message").and_then(|m| m.get("content"))) {
            return text;
        }
        if let Some(text) = choice.get("text").and_then(Value::as_str) {
            return text.to_string();
        }
    }
    if let Some(text) = content_text(response.get("content")) {
        return text;
    }
    if let Some(text) = response.get("output_text").and_then(Value::as_str) {
        return text.to_string();
    }
    // Buffered/live SSE: join delta content frames.
    let mut joined = String::new();
    for line in response_text.lines() {
        let Some(data) = line.strip_prefix("data:") else {
            continue;
        };
        let Ok(frame) = serde_json::from_str::<Value>(data.trim()) else {
            continue;
        };
        if let Some(delta) = frame
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|choices| choices.first())
            .and_then(|choice| choice.get("delta"))
            && let Some(text) = content_text(delta.get("content"))
        {
            joined.push_str(&text);
        }
    }
    joined
}

/// `detailsSince`: absent and `all` are unbounded; the rest
/// resolve through the stats period resolver (a daily window
/// starts that many local calendar days back).
pub(super) fn details_since(raw: &str, now_ms: i64, tz: &Tz) -> Option<i64> {
    if raw.is_empty() || raw == "all" {
        return None;
    }
    match resolve_stats_window(raw, now_ms, tz) {
        StatsWindow::Since(since_ms) => Some(since_ms),
        StatsWindow::Daily(days) => Some(add_local_days(tz, now_ms, -days)),
    }
}

/// `GET /api/usage/request-details?limit=&offset=&period=`.
/// `limit` outside 1..=100 falls back to 50 and a negative or
/// unparseable `offset` to 0, as in the handler. Rows are
/// newest first.
#[must_use]
pub fn request_details_view(
    events: &[Event],
    limit: Option<&str>,
    offset: Option<&str>,
    period: &str,
    now_ms: i64,
    tz: &Tz,
) -> Value {
    request_details_filtered(
        events,
        &DetailsQuery {
            limit,
            offset,
            period,
            q: "",
            status: "",
        },
        now_ms,
        tz,
    )
}

/// Server-side filtered variant: `q` substring over
/// model/provider/correlation/client/key-name, `status`
/// `ok|error|failover`.
/// List query: paging + period + server filters.
pub struct DetailsQuery<'a> {
    pub limit: Option<&'a str>,
    pub offset: Option<&'a str>,
    pub period: &'a str,
    pub q: &'a str,
    pub status: &'a str,
}

#[must_use]
pub fn request_details_filtered(
    events: &[Event],
    query: &DetailsQuery<'_>,
    now_ms: i64,
    tz: &Tz,
) -> Value {
    request_details_with_pending(events, &[], query, now_ms, tz)
}

/// Stored failover marker with the bare-vs-published
/// false positive healed (see `healed_failover_from`).
fn healed_failover(event: &Event) -> String {
    crate::forward::auth::healed_failover_from(
        &event.requested_model,
        &event.upstream,
        &event.model,
        &event.failover_from,
    )
}

fn event_row(event: &Event) -> Value {
    let mut item = Map::new();
    item.insert("id".to_string(), json!(detail_id(event)));
    item.insert("timestamp".to_string(), json!(rfc3339_ms(event.timestamp)));
    item.insert("provider".to_string(), json!(provider_of(&event.upstream)));
    item.insert("model".to_string(), json!(event.model));
    let connection_id = detail_connection_id(event);
    if !connection_id.is_empty() {
        item.insert("connectionId".to_string(), json!(connection_id));
    }
    item.insert("status".to_string(), json!(detail_status(event)));
    item.insert(
        "latency".to_string(),
        json!({ "ttft": event.ttft_ms.unwrap_or(0), "total": event.duration_ms }),
    );
    item.insert("correlationId".to_string(), json!(event.correlation_id));
    item.insert("ttftMs".to_string(), json!(event.ttft_ms));
    item.insert("tps".to_string(), detail_tps(event));
    item.insert("streamChunks".to_string(), json!(event.stream_chunks));
    item.insert("cacheSource".to_string(), json!(detail_cache_source(event)));
    item.insert("client".to_string(), json!(event.client));
    item.insert("apiKeyName".to_string(), json!(event.api_key_name));
    item.insert("failoverFrom".to_string(), json!(healed_failover(event)));
    item.insert("toolCalls".to_string(), json!(event.tool_calls));
    item.insert("tokensSaved".to_string(), json!(event.tokens_saved));
    item.insert("tokens".to_string(), detail_tokens(event));
    item.insert("account".to_string(), json!(detail_account(event)));
    // `cost,omitempty` under encoding/json/v2 does not
    // drop a zero float; combo and loopWarning are
    // empty strings and omitted.
    item.insert("cost".to_string(), num(event.cost));
    item.insert("protocol".to_string(), json!(protocol_of(&event.kind)));
    item.insert("requestedModel".to_string(), json!(event.requested_model));
    item.insert("statusCode".to_string(), json!(event.status_code));
    item.insert("durationMs".to_string(), json!(event.duration_ms));
    item.insert("attemptIndex".to_string(), json!(event.attempt_index));
    if event.started_at_ms > 0 {
        item.insert(
            "startedAt".to_string(),
            json!(rfc3339_ms(event.started_at_ms)),
        );
    }
    item.insert("leg".to_string(), json!(event.leg));
    item.insert("warpRouted".to_string(), json!(event.warp_routed));
    item.insert("egressKey".to_string(), json!(event.egress_key));
    item.insert("egressEpoch".to_string(), json!(event.egress_epoch));
    item.insert("resetAt".to_string(), json!(event.reset_at));
    item.insert("pending".to_string(), json!(false));
    item.insert("caps".to_string(), detail_caps(event));
    if !event.upstream_error.is_empty() {
        item.insert("upstreamError".to_string(), json!(event.upstream_error));
    }
    if !event.finish_reason.is_empty() {
        item.insert("finishReason".to_string(), json!(event.finish_reason));
    }
    Value::Object(item)
}

/// One live (pending) row from an in-flight request: same
/// list shape, `status: "pending"`, elapsed as duration.
/// Id is `pending-<flight>-<model>` so it never collides
/// with a completed row and the by-id read can answer it.
fn pending_row(flight: &InFlight, now_ms: i64) -> Value {
    let elapsed = (now_ms - flight.timestamp).max(0);
    json!({
        "id": format!("pending-{}-{}", flight.id, flight.model),
        "timestamp": rfc3339_ms(flight.timestamp),
        "startedAt": rfc3339_ms(flight.timestamp),
        "provider": provider_of(&flight.upstream),
        "model": flight.model,
        "requestedModel": flight.requested_model,
        "status": "pending",
        "pending": true,
        "elapsedMs": elapsed,
        "durationMs": elapsed,
        "latency": { "ttft": 0, "total": elapsed },
        "correlationId": flight.correlation_id,
        "ttftMs": null,
        "tps": null,
        "streamChunks": null,
        "cacheSource": "None",
        "client": flight.client,
        "apiKeyName": flight.api_key_name,
        "failoverFrom": "",
        "toolCalls": null,
        "tokensSaved": 0,
        "tokens": { "prompt_tokens": 0, "completion_tokens": 0, "cached_tokens": 0,
                     "cache_creation_input_tokens": 0, "reasoning_tokens": 0 },
        "account": "Default",
        "cost": 0,
        "protocol": protocol_of(&flight.kind),
        "statusCode": null,
        "attemptIndex": 0,
        "leg": false,
        "warpRouted": false,
        "caps": { "contextWindow": flight.context_window, "maxOutputTokens": flight.max_output_tokens, "effort": flight.effort, "thinking": flight.thinking },
    })
}

/// List with live pending rows merged in (newest first,
/// one sort/page/filter over both): a running request is
/// visible immediately, not only after it completes.
/// `status=pending` isolates them; ok/error/failover
/// exclude them. Total counts both.
#[must_use]
pub fn request_details_with_pending(
    events: &[Event],
    in_flight: &[InFlight],
    query: &DetailsQuery<'_>,
    now_ms: i64,
    tz: &Tz,
) -> Value {
    let (limit, offset, period, q, status) = (
        query.limit,
        query.offset,
        query.period,
        query.q,
        query.status,
    );
    let limit = limit
        .and_then(|r| r.parse::<i64>().ok())
        .filter(|v| (1..=100).contains(v))
        .unwrap_or(50);
    let offset = offset
        .and_then(|r| r.parse::<i64>().ok())
        .filter(|v| *v >= 0)
        .unwrap_or(0);
    let since = details_since(period, now_ms, tz);
    let q = q.trim().to_lowercase();
    // (timestamp, tiebreak id, row)
    let mut rows: Vec<(i64, i64, Value)> = events
        .iter()
        .filter(|e| since.is_none_or(|s| e.timestamp >= s))
        .filter(|e| match status {
            "ok" | "success" => is_ok(e),
            "error" => !is_ok(e),
            // Warn: succeeded but degraded (failover or an
            // upstream error recorded on an ok row).
            "warn" => is_ok(e) && (!healed_failover(e).is_empty() || !e.upstream_error.is_empty()),
            "error-warn" => {
                !is_ok(e) || !healed_failover(e).is_empty() || !e.upstream_error.is_empty()
            }
            "failover" => !healed_failover(e).is_empty(),
            "pending" => false,
            _ => true,
        })
        .filter(|e| {
            q.is_empty()
                || [
                    e.model.as_str(),
                    e.requested_model.as_str(),
                    provider_of(&e.upstream),
                    e.correlation_id.as_str(),
                    e.client.as_str(),
                    e.api_key_name.as_str(),
                ]
                .iter()
                .any(|h| h.to_lowercase().contains(&q))
                || (e.warp_routed && "warp".contains(&q))
        })
        .map(|e| (e.timestamp, e.id, event_row(e)))
        .collect();
    if matches!(status, "" | "all" | "pending") {
        rows.extend(
            in_flight
                .iter()
                .filter(|f| since.is_none_or(|s| f.timestamp >= s))
                .filter(|f| {
                    q.is_empty()
                        || [
                            f.model.as_str(),
                            f.requested_model.as_str(),
                            provider_of(&f.upstream),
                            f.client.as_str(),
                            f.api_key_name.as_str(),
                        ]
                        .iter()
                        .any(|h| h.to_lowercase().contains(&q))
                })
                .map(|f| (f.timestamp, i64::MAX - f.id, pending_row(f, now_ms))),
        );
    }
    rows.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
    let total = rows.len();
    let details: Vec<Value> = rows
        .into_iter()
        .skip(usize::try_from(offset).unwrap_or(usize::MAX))
        .take(usize::try_from(limit).unwrap_or(0))
        .map(|(_, _, row)| row)
        .collect();
    json!({
        "details": details,
        "total": total,
        "limit": limit,
        "offset": offset,
        "pending": in_flight.len(),
    })
}

/// By-id read for a pending row (`pending-<flight>-<model>`):
/// live elapsed plus the JSON in / caller headers captured
/// at ingress — provider/client-response stages are null
/// until the request completes or fails, never invented.
#[must_use]
pub fn pending_detail_view(in_flight: &[InFlight], id: &str, now_ms: i64) -> Option<Value> {
    let flight = in_flight
        .iter()
        .find(|f| format!("pending-{}-{}", f.id, f.model) == id)?;
    let mut detail = pending_row(flight, now_ms);
    let raw = payload_value(&flight.client_raw_request_payload);
    let openai_request = payload_value(&flight.request_payload);
    let client_request = if raw.is_null() {
        openai_request.clone()
    } else {
        raw.clone()
    };
    let headers = detail_headers(&flight.request_headers);
    if let Some(obj) = detail.as_object_mut() {
        obj.insert(
            "pipelinePayloads".to_string(),
            json!({ "clientRawRequest": raw, "clientRequest": client_request.clone(),
                     "openaiRequest": openai_request, "providerRequest": null,
                     "providerResponse": null, "openaiResponse": null,
                     "clientResponse": null, "error": null,
                     "streamChunks": { "provider": null, "openai": null, "client": null } }),
        );
        obj.insert("response".to_string(), json!({ "content": "" }));
        obj.insert(
            "request".to_string(),
            json!({ "messages": payload_messages(&client_request), "headers": headers.clone() }),
        );
        obj.insert("requestHeaders".to_string(), headers);
        obj.insert("responseHeaders".to_string(), json!({}));
        obj.insert("providerRequestHeaders".to_string(), json!({}));
        obj.insert("endedAt".to_string(), Value::Null);
    }
    Some(json!({ "detail": detail }))
}

/// `OmniRoute` pipeline stages, honestly separated:
/// exact caller JSON in -> translated `OpenAI` request ->
/// exact provider request sent -> raw provider response
/// -> normalized `OpenAI` response -> exact client body
/// sent. A stage the lane did not capture is null,
/// never another stage relabelled. Legacy rows (no raw
/// capture) fall back to the stored request/response
/// pair so their payloads stay readable.
fn pipeline_payloads(event: &Event) -> Value {
    let raw = payload_value(&event.client_raw_request_payload);
    let openai_request = payload_value(&event.request_payload);
    let openai_response = payload_value(&event.response_payload);
    let client_request = if raw.is_null() {
        openai_request.clone()
    } else {
        raw.clone()
    };
    let client_response = if !event.client_response_payload.is_empty() {
        payload_value(&event.client_response_payload)
    } else if event.client_raw_request_payload.is_empty() {
        // Legacy/internal row: response_payload was the
        // client-facing body when it was recorded.
        openai_response.clone()
    } else {
        Value::Null
    };
    let stream = |text: &str| {
        if text.lines().any(|line| line.starts_with("data:")) {
            json!(redact_payload(text))
        } else {
            Value::Null
        }
    };
    json!({
        "clientRawRequest": raw,
        "clientRequest": client_request,
        "openaiRequest": openai_request,
        "providerRequest": payload_value(&event.provider_request_payload),
        "providerResponse": payload_value(&event.provider_response_payload),
        "openaiResponse": openai_response,
        "clientResponse": client_response,
        "error": if event.upstream_error.is_empty() {
            Value::Null
        } else {
            json!({ "message": event.upstream_error, "status": event.status_code })
        },
        "streamChunks": {
            "provider": stream(&event.provider_response_payload),
            "openai": stream(&event.response_payload),
            "client": stream(&event.client_response_payload),
        },
        "requestEnvelope": payload_envelope(&event.request_payload),
        "responseEnvelope": payload_envelope(&event.response_payload),
        "clientRawRequestEnvelope": payload_envelope(&event.client_raw_request_payload),
        "clientResponseEnvelope": payload_envelope(&event.client_response_payload),
        "providerRequestEnvelope": payload_envelope(&event.provider_request_payload),
        "providerResponseEnvelope": payload_envelope(&event.provider_response_payload),
    })
}

fn detail_response(event: &Event) -> Value {
    let client_response = payload_value(&event.response_payload);
    let content = payload_content(&event.response_payload, &client_response);
    if is_ok(event) {
        json!({ "content": content })
    } else {
        let message = if !event.upstream_error.is_empty() {
            &event.upstream_error
        } else if event.finish_reason.is_empty() {
            "request failed"
        } else {
            &event.finish_reason
        };
        json!({
            "error": message,
            "status": event.status_code.unwrap_or(502),
            "content": content,
        })
    }
}

/// `GET /api/usage/request-details/{id}`: the full stored
/// payload shape. `pipelinePayloads.clientRequest` /
/// `clientResponse` carry the redacted bounded captured
/// payloads (parsed JSON when valid, else string, `null`
/// when uncaptured/pruned); `request.messages` and
/// `response.content` are extracted from them when
/// present. `request.headers`/`responseHeaders` are the
/// redacted bounded header maps, `caps` the recorded
/// context/max-output/effort/thinking snapshot. An error
/// row's message is its upstream error, else finish reason,
/// else the Go fallback text. Unknown
/// ids answer the Go 404 envelope. `id` must already be
/// percent-decoded by the caller.
#[must_use]
pub fn request_detail_view(events: &[Event], id: &str) -> (u16, Value) {
    if id.is_empty() {
        return (
            500,
            json!({"error": {
                "message": "get request detail: empty id",
                "type": "server_error",
                "code": "internal_server_error",
            }}),
        );
    }
    let Some(event) = events
        .iter()
        .filter(|e| detail_id(e) == id)
        .max_by(|a, b| a.timestamp.cmp(&b.timestamp).then(a.id.cmp(&b.id)))
    else {
        return (404, error_view(404, "request detail not found"));
    };
    let connection_id = detail_connection_id(event);
    let conn_name = connection_name(&connection_id).unwrap_or("");
    let client_request = if event.client_raw_request_payload.is_empty() {
        payload_value(&event.request_payload)
    } else {
        payload_value(&event.client_raw_request_payload)
    };
    let response = detail_response(event);
    let mut detail = json!({
        "id": detail_id(event),
        "provider": provider_of(&event.upstream),
        "model": event.model,
        "requestedModel": event.requested_model,
        "connectionId": connection_id,
        "connName": conn_name,
        "connEmail": "",
        "account": detail_account(event),
        "apiKey": "",
        "combo": "",
        "protocol": protocol_of(&event.kind),
        "cacheSource": detail_cache_source(event),
        "status": detail_status(event),
        "timestamp": rfc3339_ms(event.timestamp),
        "startedAt": rfc3339_ms(if event.started_at_ms > 0 {
            event.started_at_ms
        } else {
            event.timestamp - event.duration_ms
        }),
        "endedAt": rfc3339_ms(event.timestamp),
        "latency": { "ttft": event.ttft_ms.unwrap_or(0), "total": event.duration_ms },
        "correlationId": event.correlation_id,
        "ttftMs": event.ttft_ms,
        "tps": detail_tps(event),
        "streamChunks": event.stream_chunks,
        "pipelinePayloads": pipeline_payloads(event),
        "tokens": detail_tokens(event),
        "cost": num(event.cost),
        "request": {
            "messages": payload_messages(&client_request),
            "headers": detail_headers(&event.request_headers),
        },
        "response": response,
        "requestHeaders": detail_headers(&event.request_headers),
        "responseHeaders": detail_headers(&event.response_headers),
        "caps": detail_caps(event),
        "statusCode": event.status_code,
        "durationMs": event.duration_ms,
        "finishReason": event.finish_reason,
        "upstreamError": event.upstream_error,
        "client": event.client,
        "apiKeyName": event.api_key_name,
        "apiKeyDisplay": event.api_key_display,
        "toolCalls": event.tool_calls,
        "failoverFrom": healed_failover(event),
        "tokensSaved": event.tokens_saved,
    });
    if let Some(obj) = detail.as_object_mut() {
        obj.insert(
            "providerRequestHeaders".to_string(),
            detail_headers(&event.provider_request_headers),
        );
        obj.insert("attemptIndex".to_string(), json!(event.attempt_index));
        obj.insert("leg".to_string(), json!(event.leg));
        obj.insert("warpRouted".to_string(), json!(event.warp_routed));
        obj.insert("egressKey".to_string(), json!(event.egress_key));
        obj.insert("egressEpoch".to_string(), json!(event.egress_epoch));
        obj.insert("resetAt".to_string(), json!(event.reset_at));
        obj.insert("pending".to_string(), json!(false));
    }
    (200, json!({ "detail": detail }))
}
