//! Anthropic `/v1/messages` and Responses endpoints.

use crate::forward::log_detail::bounded_raw_capture;
use crate::forward::pipeline::LiveLane;
use crate::forward::{
    ChatOutcome, LiveForward, forward_chat_live, live_reply_response, stamp_client_outcome,
    stamp_client_response,
};
use crate::{
    AuthLane, CallerHeaders, HttpRequest, PendingJson, PendingJsonRejoiner, Response,
    ResponsesEncoder, State, TtValue, UpstreamReply, anthropic_error_response, authenticate,
    body_stream_flag, client_error, decode_responses_reply, err_body, fetch_catalog, fold_tools,
    frame_data, governance_refusal, guardrails, guardrails_apply_chat,
    guardrails_outbound_block_response, guardrails_stream_precommit_response,
    hook_rejection_response, json, looks_like_sse, parse_anthropic_request, pricing_seed,
    render_response, reply_response, responses_turn_to_chat_body, split_frames, sse_error_message,
    transform_anthropic_reply, zen_caller_tools,
};

/// `POST /v1/messages`: Anthropic request -> chat forward ->
/// Anthropic reply.
pub(crate) async fn messages(
    req: HttpRequest,
    State(state): State,
    caller_headers: CallerHeaders,
    body: String,
) -> Response {
    let started = std::time::Instant::now();
    let identity = match authenticate(&state, &req, AuthLane::Anthropic, body_stream_flag(&body)) {
        Ok(identity) => identity,
        Err(refusal) => return *refusal,
    };
    let raw_capture = bounded_raw_capture(&body);
    let (body, inbound_guard) = match guardrails_apply_chat(&state, identity.as_ref(), body) {
        Ok(pair) => pair,
        Err(response) => return *response,
    };
    // Go seeds (len(body)+3)/4 as the terminal-usage input
    // fallback (chat_messages.go @82f140b).
    let prompt_estimate = i64::try_from(body.len().div_ceil(4)).unwrap_or(0);
    // CPU-bound parse/translation off the async workers.
    let parsed = tokio::task::spawn_blocking(move || {
        let value = TtValue::parse(&body).map_err(|_| "invalid JSON body".to_string())?;
        let envelope = parse_anthropic_request(&value);
        if envelope.get("ok").and_then(TtValue::as_bool) != Some(true) {
            let message = envelope
                .get("error")
                .and_then(|e| e.as_str())
                .unwrap_or("invalid request")
                .to_string();
            return Err(message);
        }
        let value = envelope.get("value").cloned().unwrap_or(TtValue::Null);
        let model = value
            .get("model")
            .and_then(|m| m.as_str())
            .unwrap_or_default()
            .to_string();
        let stream = value
            .get("stream")
            .and_then(TtValue::as_bool)
            .unwrap_or(false);
        let chat_body = value.get("chatBody").cloned().unwrap_or(TtValue::Null);
        Ok((model, stream, chat_body))
    })
    .await;
    let (model, stream, chat_body) = match parsed {
        Ok(Ok(parsed)) => parsed,
        Ok(Err(message)) => return anthropic_error_response(400, &message),
        Err(_) => return anthropic_error_response(500, "translation failed"),
    };
    let _ = &model;
    match forward_chat_live(
        &state,
        &caller_headers,
        &chat_body,
        started,
        identity.as_ref(),
        &inbound_guard,
        LiveForward {
            lane: LiveLane::Anthropic {
                prompt_estimate,
                seed: None,
            },
            raw_client_request: &raw_capture,
        },
    )
    .await
    {
        Ok(ChatOutcome::Live(live)) => live_reply_response(live),
        Ok(ChatOutcome::Buffered(reply, activity_id)) => {
            let reply = *reply;
            return finish_anthropic(
                &state,
                reply,
                &chat_body,
                stream,
                prompt_estimate,
                activity_id,
            )
            .await;
        }
        Err(e) if e.governance.is_some() => {
            governance_refusal(AuthLane::Anthropic, e.governance.as_deref().unwrap())
        }
        Err(e) if e.hook.is_some() => hook_rejection_response(&e),
        Err(e) if e.guardrail_stream_precommit => guardrails_stream_precommit_response(),
        Err(e) if e.guardrail_blocked => guardrails_outbound_block_response(),
        Err(e) => {
            let status = u16::try_from(e.status).unwrap_or(502);
            let body = serde_json::json!({
                "type": "error",
                "error": { "type": crate::forward::reply::anthropic_error_type(status), "message": e.message },
            })
            .to_string();
            stamp_client_response(&state, e.activity_id, body.as_bytes());
            anthropic_error_response(status, &e.message)
        }
    }
}

async fn finish_anthropic(
    state: &std::sync::Arc<crate::AppState>,
    reply: UpstreamReply,
    chat_body: &TtValue,
    stream: bool,
    prompt_estimate: i64,
    activity_id: i64,
) -> Response {
    let status = reply.status;
    let seed = pricing_seed(state, &reply.source, &reply.model_id);
    let chat_body = chat_body.clone();
    let transformed = tokio::task::spawn_blocking(move || {
        transform_anthropic_reply(&reply, &chat_body, stream, prompt_estimate, &seed)
    })
    .await;
    match transformed {
        Ok(Ok((content_type, body))) => {
            stamp_client_outcome(state, activity_id, status, &body);
            reply_response(status, Some(&content_type), body)
        }
        Ok(Err((status, message))) => {
            stamp_client_outcome(state, activity_id, status, message.as_bytes());
            anthropic_error_response(status, &message)
        }
        Err(_) => {
            stamp_client_outcome(state, activity_id, 500, b"translation failed");
            anthropic_error_response(500, "translation failed")
        }
    }
}

/// Forward-error shape for `/v1/responses` (the original's
/// `sendForwardError`): message/type/param/code/retryable.
pub(crate) fn responses_forward_error(status: i64, message: &str) -> Response {
    let error = client_error(status, "", message, 0);
    let body = json!({
        "error": {
            "message": message,
            "type": error.typ,
            "param": null,
            "code": error.code,
            "retryable": error.retryable,
        }
    });
    reply_response(
        u16::try_from(error.status).unwrap_or(502),
        Some("application/json"),
        body.to_string().into_bytes(),
    )
}

pub(crate) fn responses_err_body(status: u16, message: &str) -> Response {
    reply_response(
        status,
        Some("application/json"),
        err_body(message).to_json_string().into_bytes(),
    )
}

/// Raise a buffered chat reply to Responses shape: `RenderResponse`
/// JSON for non-streaming, Responses-encoder SSE for streaming. A
/// responses-wire reply is decoded to chat first; a forced-stream
/// SSE reply folds for a non-stream caller. `Err((status, message))`
/// for an upstream error reply or an unparseable body.
pub(crate) fn transform_responses_reply(
    reply: &UpstreamReply,
    chat_body: &TtValue,
    stream: bool,
    custom_tool_names: &[String],
) -> Result<(String, Vec<u8>), (u16, String)> {
    if !(200..300).contains(&reply.status) {
        let message = TtValue::parse_bytes(&reply.body)
            .ok()
            .and_then(|v| {
                v.get("error")
                    .and_then(|e| e.get("message"))
                    .and_then(|m| m.as_str())
                    .map(str::to_string)
            })
            .unwrap_or_else(|| "upstream error".to_string());
        return Err((reply.status, message));
    }
    let (content_type, body) = if reply.responses_wire {
        match decode_responses_reply(reply, stream) {
            Some(decoded) => decoded,
            None => (
                reply.content_type.clone().unwrap_or_default(),
                reply.body.clone(),
            ),
        }
    } else {
        (
            reply.content_type.clone().unwrap_or_default(),
            reply.body.clone(),
        )
    };
    if !stream {
        let parsed = if looks_like_sse(&body, Some(&content_type)) {
            let tools = zen_caller_tools(reply, chat_body);
            crate::forward::reply::fold_chat_sse_for(
                &body,
                &reply.model_id,
                fold_tools(reply, tools.as_ref()),
                Some(chat_body),
            )
            .map_err(|message| (502, message))?
        } else {
            TtValue::parse_bytes(&body)
                .map_err(|_| (502, "invalid upstream response".to_string()))?
        };
        let rendered = render_response(&parsed, &reply.model_id);
        return Ok((
            "application/json".to_string(),
            rendered.to_json_string().into_bytes(),
        ));
    }
    let tools = zen_caller_tools(reply, chat_body);
    let mut encoder = ResponsesEncoder::new(&reply.model_id, tools);
    // Go CustomToolNames threading: names collected at request
    // lowering mark the stream encoder (all lanes; caller-tools
    // bridging above stays Zen-scoped). Non-stream render keeps
    // Go parity: ChatResponseToResponses receives no names there.
    encoder.set_custom_tool_names(custom_tool_names);
    let mut out = String::new();
    let mut finished = false;
    let mut failed: Option<String> = None;
    let mut rejoiner = PendingJsonRejoiner::new();
    for frame in split_frames(&body) {
        let Some(data) = frame_data(&frame) else {
            continue;
        };
        if data == "[DONE]" {
            continue;
        }
        let PendingJson::Complete(data) = rejoiner.push(&data) else {
            continue;
        };
        let Ok(chunk) = TtValue::parse(&data) else {
            continue;
        };
        if chunk
            .get("choices")
            .and_then(|choices| match choices {
                TtValue::Array(items) => items.first(),
                _ => None,
            })
            .and_then(|choice| choice.get("finish_reason"))
            .and_then(|v| v.as_str())
            .is_some_and(|reason| !reason.is_empty())
        {
            finished = true;
        }
        let message = sse_error_message(&chunk);
        if !finished && !message.is_empty() {
            failed = Some(message);
            break;
        }
        for frame in encoder.push(&chunk) {
            out.push_str(&frame);
        }
    }
    let tail = if reply.guardrail_stream_block {
        // Post-commit block: Go responses terminal
        // (response.failed, code guardrail_blocked).
        vec![guardrails::RESPONSES_BLOCK_FRAMES.to_string()]
    } else {
        match failed {
            Some(message) => encoder.fail(&message),
            None => encoder.finish(),
        }
    };
    for frame in tail {
        out.push_str(&frame);
    }
    Ok(("text/event-stream".to_string(), out.into_bytes()))
}

/// `POST /v1/responses`: Responses turn -> chat forward -> Responses
/// reply.
pub(crate) async fn responses(
    req: HttpRequest,
    State(state): State,
    caller_headers: CallerHeaders,
    body: String,
) -> Response {
    let started = std::time::Instant::now();
    let identity = match authenticate(&state, &req, AuthLane::Responses, body_stream_flag(&body)) {
        Ok(identity) => identity,
        Err(refusal) => return *refusal,
    };
    let raw_capture = bounded_raw_capture(&body);
    let (body, inbound_guard) = match guardrails_apply_chat(&state, identity.as_ref(), body) {
        Ok(pair) => pair,
        Err(response) => return *response,
    };
    let parsed = tokio::task::spawn_blocking(move || {
        let value = TtValue::parse(&body).map_err(|_| "invalid JSON body".to_string())?;
        let envelope = router_translator::responses::parse_responses_turn(&value);
        if envelope.get("ok").and_then(TtValue::as_bool) != Some(true) {
            let message = envelope
                .get("error")
                .and_then(|e| e.as_str())
                .filter(|m| !m.is_empty())
                .unwrap_or("invalid request")
                .to_string();
            return Err(message);
        }
        Ok(envelope.get("value").cloned().unwrap_or(TtValue::Null))
    })
    .await;
    let turn = match parsed {
        Ok(Ok(turn)) => turn,
        Ok(Err(message)) => return responses_err_body(400, &message),
        Err(_) => return responses_err_body(500, "translation failed"),
    };
    let (stream, custom_tool_names, supports_dev) = responses_turn_meta(&state, &turn);
    let chat_body =
        tokio::task::spawn_blocking(move || responses_turn_to_chat_body(&turn, supports_dev)).await;
    let Ok(chat_body) = chat_body else {
        return responses_err_body(500, "translation failed");
    };
    match forward_chat_live(
        &state,
        &caller_headers,
        &chat_body,
        started,
        identity.as_ref(),
        &inbound_guard,
        LiveForward {
            lane: LiveLane::Responses {
                custom_tool_names: custom_tool_names.clone(),
            },
            raw_client_request: &raw_capture,
        },
    )
    .await
    {
        Ok(ChatOutcome::Live(live)) => live_reply_response(live),
        Ok(ChatOutcome::Buffered(reply, activity_id)) => {
            finish_responses(
                &state,
                *reply,
                &chat_body,
                stream,
                &custom_tool_names,
                activity_id,
            )
            .await
        }
        Err(e) if e.governance.is_some() => {
            governance_refusal(AuthLane::Responses, e.governance.as_deref().unwrap())
        }
        Err(e) if e.hook.is_some() => hook_rejection_response(&e),
        Err(e) if e.guardrail_stream_precommit => guardrails_stream_precommit_response(),
        Err(e) if e.guardrail_blocked => guardrails_outbound_block_response(),
        Err(e) => {
            let error = crate::client_error(e.status, "", &e.message, 0);
            let body = json!({
                "error": {
                    "message": e.message,
                    "type": error.typ,
                    "param": null,
                    "code": error.code,
                    "retryable": error.retryable,
                }
            })
            .to_string();
            stamp_client_response(&state, e.activity_id, body.as_bytes());
            responses_forward_error(e.status, &e.message)
        }
    }
}

async fn finish_responses(
    state: &std::sync::Arc<crate::AppState>,
    reply: UpstreamReply,
    chat_body: &TtValue,
    stream: bool,
    custom_tool_names: &[String],
    activity_id: i64,
) -> Response {
    let status = reply.status;
    let chat_body = chat_body.clone();
    let custom_tool_names = custom_tool_names.to_vec();
    let transformed = tokio::task::spawn_blocking(move || {
        transform_responses_reply(&reply, &chat_body, stream, &custom_tool_names)
    })
    .await;
    match transformed {
        Ok(Ok((content_type, body))) => {
            stamp_client_outcome(state, activity_id, status, &body);
            reply_response(status, Some(&content_type), body)
        }
        Ok(Err((status, message))) => {
            stamp_client_outcome(state, activity_id, status, message.as_bytes());
            responses_forward_error(i64::from(status), &message)
        }
        Err(_) => {
            stamp_client_outcome(state, activity_id, 500, b"translation failed");
            responses_err_body(500, "translation failed")
        }
    }
}

fn responses_turn_meta(
    state: &std::sync::Arc<crate::AppState>,
    turn: &TtValue,
) -> (bool, Vec<String>, bool) {
    let model = turn
        .get("model")
        .and_then(|m| m.as_str())
        .unwrap_or_default()
        .to_string();
    let stream = turn
        .get("stream")
        .and_then(TtValue::as_bool)
        .unwrap_or(false);
    let custom_tool_names: Vec<String> = match turn.get("customToolNames") {
        Some(TtValue::Array(names)) => names
            .iter()
            .filter_map(|name| name.as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    };
    let catalog = fetch_catalog(state);
    let supports_dev = catalog
        .iter()
        .find(|m| m.id == model || m.aliases.iter().any(|a| a == &model))
        .is_some_and(|m| m.compat.supports_developer_role);
    (stream, custom_tool_names, supports_dev)
}
