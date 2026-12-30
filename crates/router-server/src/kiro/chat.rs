//! Kiro chat translation (O2): `OpenAI` messages/tools ->
//! `conversationState`, eventstream events -> `OpenAI`
//! SSE / JSON. Metadata-only completion is a named
//! empty-response error, never silent success.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use router_providers::zen_catalog::ModelDef;
use serde_json::{Value, json};

use super::eventstream;
use super::{
    KiroData, call_with_port, ensure_fresh, identity_headers, load_credentials_for_model,
    strip_variant, text, url,
};
use crate::forward::auth::{ForwardError, UpstreamReply, forward_error_for};
use crate::{AppState, now_ms};

fn content_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str).map(str::to_string))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn images_of(content: &Value) -> Vec<Value> {
    let Value::Array(parts) = content else {
        return Vec::new();
    };
    parts
        .iter()
        .filter_map(|part| {
            let url = part
                .pointer("/image_url/url")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let (meta, data) = url.split_once(',')?;
            if !meta.starts_with("data:image/") || !meta.contains(";base64") {
                return None;
            }
            let format = meta
                .trim_start_matches("data:image/")
                .split(';')
                .next()
                .unwrap_or("png");
            Some(json!({
                "format": format,
                "source": { "bytes": data }
            }))
        })
        .collect()
}

fn tool_specs(parsed: &Value) -> Vec<Value> {
    parsed
        .get("tools")
        .and_then(Value::as_array)
        .map_or_default(|tools| {
            tools
                .iter()
                .filter_map(|tool| {
                    let function = tool.get("function").unwrap_or(tool);
                    let name = text(function, "name");
                    if name.is_empty() {
                        return None;
                    }
                    Some(json!({
                        "toolSpecification": {
                            "name": name,
                            "description": text(function, "description"),
                            "inputSchema": {
                                "json": function.get("parameters")
                                    .cloned()
                                    .unwrap_or_else(|| json!({"type": "object"}))
                            }
                        }
                    }))
                })
                .collect()
        })
}

// (role, text, images, tool uses, tool results)
type Turn = (String, String, Vec<Value>, Vec<Value>, Vec<Value>);

fn collect_turns(parsed: &Value) -> (String, Vec<Turn>) {
    let messages = parsed
        .get("messages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut system = String::new();
    let mut turns: Vec<Turn> = Vec::new();
    let mut pending_results: Vec<Value> = Vec::new();
    for message in &messages {
        let role = text(message, "role");
        match role.as_str() {
            "system" | "developer" => {
                let text = content_text(message.get("content").unwrap_or(&Value::Null));
                if !text.is_empty() {
                    if !system.is_empty() {
                        system.push('\n');
                    }
                    system.push_str(&text);
                }
            }
            "tool" => {
                pending_results.push(json!({
                    "toolUseId": text(message, "tool_call_id"),
                    "content": [{
                        "text": content_text(message.get("content").unwrap_or(&Value::Null))
                    }],
                    "status": "success"
                }));
            }
            "assistant" => {
                let tool_uses: Vec<Value> = message
                    .get("tool_calls")
                    .and_then(Value::as_array)
                    .map_or_default(|calls| {
                        calls
                            .iter()
                            .map(|call| {
                                let args = call
                                    .pointer("/function/arguments")
                                    .and_then(Value::as_str)
                                    .unwrap_or("{}");
                                json!({
                                    "toolUseId": text(call, "id"),
                                    "name": call.pointer("/function/name")
                                        .and_then(Value::as_str).unwrap_or_default(),
                                    "input": serde_json::from_str::<Value>(args)
                                        .unwrap_or_else(|_| json!({}))
                                })
                            })
                            .collect()
                    });
                turns.push((
                    "assistant".into(),
                    content_text(message.get("content").unwrap_or(&Value::Null)),
                    Vec::new(),
                    tool_uses,
                    Vec::new(),
                ));
            }
            _ => {
                let content = message.get("content").unwrap_or(&Value::Null);
                turns.push((
                    "user".into(),
                    content_text(content),
                    images_of(content),
                    Vec::new(),
                    std::mem::take(&mut pending_results),
                ));
            }
        }
    }
    if !pending_results.is_empty() {
        turns.push((
            "user".into(),
            String::new(),
            Vec::new(),
            Vec::new(),
            pending_results,
        ));
    }
    if turns.last().is_none_or(|turn| turn.0 != "user") {
        turns.push((
            "user".into(),
            String::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ));
    }
    (system, turns)
}

/// Build the `generateAssistantResponse` body. System text
/// rides `systemPrompt`; tool results attach to the next
/// user turn; consecutive same-role turns merge.
#[must_use]
pub fn build_request(parsed: &Value, model_id: &str, profile_arn: &str) -> Value {
    let upstream_model = strip_variant(model_id)
        .strip_prefix("kr/")
        .unwrap_or_else(|| strip_variant(model_id));
    let (system, turns) = collect_turns(parsed);
    let tools = tool_specs(parsed);
    let user_message = |turn: &Turn, with_tools: bool| {
        let mut context = json!({});
        if with_tools && !tools.is_empty() {
            context["tools"] = json!(tools);
        }
        if !turn.4.is_empty() {
            context["toolResults"] = json!(turn.4);
        }
        let mut message = json!({
            "content": if turn.1.is_empty() { "Continue".to_string() } else { turn.1.clone() },
            "modelId": upstream_model,
            "origin": "AI_EDITOR",
            "userInputMessageContext": context,
        });
        if !turn.2.is_empty() {
            message["images"] = json!(turn.2);
        }
        json!({ "userInputMessage": message })
    };
    let (current, history_turns) = turns.split_last().expect("turns non-empty");
    let history: Vec<Value> = history_turns
        .iter()
        .map(|turn| {
            if turn.0 == "assistant" {
                let mut message = json!({ "content": turn.1 });
                if !turn.3.is_empty() {
                    message["toolUses"] = json!(turn.3);
                }
                json!({ "assistantResponseMessage": message })
            } else {
                user_message(turn, false)
            }
        })
        .collect();
    let mut body = json!({
        "conversationState": {
            "chatTriggerType": "MANUAL",
            "currentMessage": user_message(current, true),
            "history": history,
        }
    });
    if !profile_arn.is_empty() {
        body["profileArn"] = json!(profile_arn);
    }
    if !system.is_empty() {
        body["systemPrompt"] = json!(system);
    }
    body
}

struct Decoded {
    content: String,
    reasoning: String,
    tool_calls: Vec<Value>,
    credits: f64,
    context_pct: f64,
}

/// Fold eventstream events into one completion.
///
/// # Errors
/// Named upstream error / empty response.
pub fn decode_events(bytes: &[u8]) -> Result<(String, String, Vec<Value>, f64), String> {
    let events = eventstream::decode(bytes)?;
    let mut decoded = Decoded {
        content: String::new(),
        reasoning: String::new(),
        tool_calls: Vec::new(),
        credits: 0.0,
        context_pct: 0.0,
    };
    // toolUseId -> (name, input chunks)
    let mut pending_tools: BTreeMap<String, (String, String)> = BTreeMap::new();
    let mut tool_order: Vec<String> = Vec::new();
    for event in events {
        let payload: Value = serde_json::from_slice(&event.payload).unwrap_or(Value::Null);
        if event.message_type == "error" || event.message_type == "exception" {
            let message = text(&payload, "message");
            return Err(format!(
                "kiro upstream error: {}",
                if message.is_empty() {
                    event.kind.clone()
                } else {
                    message
                }
            ));
        }
        match event.kind.as_str() {
            "assistantResponseEvent" => {
                decoded.content.push_str(&text(&payload, "content"));
            }
            "reasoningContentEvent" => {
                let chunk = text(&payload, "text");
                if chunk.is_empty() {
                    decoded.reasoning.push_str(&text(&payload, "content"));
                } else {
                    decoded.reasoning.push_str(&chunk);
                }
            }
            "toolUseEvent" => {
                let id = text(&payload, "toolUseId");
                let entry = pending_tools.entry(id.clone()).or_insert_with(|| {
                    tool_order.push(id.clone());
                    (String::new(), String::new())
                });
                let name = text(&payload, "name");
                if !name.is_empty() {
                    entry.0 = name;
                }
                match payload.get("input") {
                    Some(Value::String(chunk)) => entry.1.push_str(chunk),
                    Some(other) if !other.is_null() => {
                        entry.1 = other.to_string();
                    }
                    _ => {}
                }
            }
            "meteringEvent" => {
                decoded.credits = payload
                    .get("usage")
                    .and_then(Value::as_f64)
                    .unwrap_or(decoded.credits);
            }
            "contextUsageEvent" => {
                decoded.context_pct = payload
                    .get("contextUsagePercentage")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
            }
            _ => {}
        }
    }
    for id in tool_order {
        if let Some((name, input)) = pending_tools.remove(&id) {
            decoded.tool_calls.push(json!({
                "id": id,
                "type": "function",
                "function": {
                    "name": name,
                    "arguments": if input.is_empty() { "{}".to_string() } else { input }
                }
            }));
        }
    }
    if decoded.content.is_empty() && decoded.tool_calls.is_empty() {
        return Err("kiro returned an empty response (metadata only)".into());
    }
    Ok((
        decoded.content,
        decoded.reasoning,
        decoded.tool_calls,
        decoded.credits,
    ))
}

fn completion_json(
    model_id: &str,
    content: &str,
    reasoning: &str,
    tool_calls: &[Value],
    credits: f64,
) -> Value {
    let mut message = json!({ "role": "assistant", "content": content });
    if !reasoning.is_empty() {
        message["reasoning_content"] = json!(reasoning);
    }
    if !tool_calls.is_empty() {
        message["tool_calls"] = json!(tool_calls);
    }
    json!({
        "id": format!("chatcmpl-kiro-{}", now_ms()),
        "object": "chat.completion",
        "created": now_ms() / 1000,
        "model": model_id,
        "choices": [{
            "index": 0,
            "message": message,
            "finish_reason": if tool_calls.is_empty() { "stop" } else { "tool_calls" }
        }],
        "usage": {
            "prompt_tokens": 0,
            "completion_tokens": 0,
            "total_tokens": 0,
            "kiro_credits": credits
        }
    })
}

fn completion_sse(
    model_id: &str,
    content: &str,
    reasoning: &str,
    tool_calls: &[Value],
    credits: f64,
) -> Vec<u8> {
    let id = format!("chatcmpl-kiro-{}", now_ms());
    let created = now_ms() / 1000;
    let mut out = String::new();
    let mut frame = |delta: Value, finish: Value| {
        let chunk = json!({
            "id": id,
            "object": "chat.completion.chunk",
            "created": created,
            "model": model_id,
            "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }]
        });
        let _ = write!(out, "data: {chunk}\n\n");
    };
    frame(json!({ "role": "assistant" }), Value::Null);
    if !reasoning.is_empty() {
        frame(json!({ "reasoning_content": reasoning }), Value::Null);
    }
    if !content.is_empty() {
        frame(json!({ "content": content }), Value::Null);
    }
    for (index, call) in tool_calls.iter().enumerate() {
        let mut delta_call = call.clone();
        delta_call["index"] = json!(index);
        frame(json!({ "tool_calls": [delta_call] }), Value::Null);
    }
    frame(
        json!({}),
        json!(if tool_calls.is_empty() {
            "stop"
        } else {
            "tool_calls"
        }),
    );
    let usage = json!({
        "id": id,
        "object": "chat.completion.chunk",
        "created": created,
        "model": model_id,
        "choices": [],
        "usage": {
            "prompt_tokens": 0,
            "completion_tokens": 0,
            "total_tokens": 0,
            "kiro_credits": credits
        }
    });
    let _ = write!(out, "data: {usage}\n\n");
    out.push_str("data: [DONE]\n\n");
    out.into_bytes()
}

fn reply(
    model: &ModelDef,
    stream: bool,
    content: &str,
    reasoning: &str,
    tool_calls: &[Value],
    credits: f64,
) -> UpstreamReply {
    let (body, content_type) = if stream {
        (
            completion_sse(&model.id, content, reasoning, tool_calls, credits),
            "text/event-stream",
        )
    } else {
        (
            completion_json(&model.id, content, reasoning, tool_calls, credits)
                .to_string()
                .into_bytes(),
            "application/json",
        )
    };
    UpstreamReply {
        status: 200,
        content_type: Some(content_type.into()),
        headers: BTreeMap::new(),
        body,
        model_id: model.id.clone(),
        source: "kiro".into(),
        responses_wire: false,
        extra_activity: Vec::new(),
        guardrail_stream_block: false,
        warp_429_terminal: false,
    }
}

/// Verbatim terminal 429 for a Warp-lane inference:
/// Kiro 429 is account quota, not egress IP — no
/// burn, no reactive rotation, no endpoint/connect
/// retry, and `warp_429_terminal` stops the outer
/// attempt driver redialing. Body + Retry-After kept.
fn terminal_429(model: &ModelDef, body: Vec<u8>, retry_after: Option<u64>) -> UpstreamReply {
    let mut headers = BTreeMap::new();
    if let Some(secs) = retry_after {
        headers.insert("retry-after".to_string(), secs.to_string());
    }
    UpstreamReply {
        status: 429,
        content_type: Some("application/json".into()),
        headers,
        body,
        model_id: model.id.clone(),
        source: "kiro".into(),
        responses_wire: false,
        extra_activity: Vec::new(),
        guardrail_stream_block: false,
        warp_429_terminal: true,
    }
}

/// Chat via Kiro: refresh-if-due, endpoint failover
/// (runtime -> codewhisperer -> q on network/5xx), one
/// forced-refresh retry on 401.
///
/// # Errors
/// Forward error with model identity for failover layers.
pub async fn send_chat(
    state: &AppState,
    model: &ModelDef,
    parsed: &Value,
    warp_port: Option<u16>,
) -> Result<UpstreamReply, Box<ForwardError>> {
    let stream = parsed
        .get("stream")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let creds = load_credentials_for_model(state, &model.id)
        .map_err(|message| forward_error_for(model, 401, message))?;
    let mut creds = ensure_fresh(state, creds, false)
        .await
        .map_err(|message| forward_error_for(model, 401, message))?;
    let mut refreshed = false;
    loop {
        let data = KiroData::parse(&creds.data);
        let api_key = data.auth_method == "api-key";
        let profile = if api_key {
            ""
        } else {
            data.profile_arn.as_str()
        };
        let body = build_request(parsed, &model.id, profile);
        let mut last_error = String::new();
        let mut unauthorized = false;
        for kind in ["runtime", "codewhisperer", "q"] {
            let target = url(kind, data.region(), "/generateAssistantResponse");
            let headers = inference_headers(&creds.access, api_key);
            // Inference POST only through Warp;
            // ensure_fresh above stayed direct.
            match call_with_port(
                "POST",
                &target,
                &headers,
                Some(body.to_string().into_bytes()),
                warp_port,
            )
            .await
            {
                Ok((status, bytes, _)) if status < 400 => {
                    let (content, reasoning, tool_calls, credits) = decode_events(&bytes)
                        .map_err(|message| forward_error_for(model, 502, message))?;
                    return Ok(reply(
                        model,
                        stream,
                        &content,
                        &reasoning,
                        &tool_calls,
                        credits,
                    ));
                }
                Ok((401 | 403, _, _)) => {
                    unauthorized = true;
                    break;
                }
                Ok((429, bytes, retry_after)) if warp_port.is_some() => {
                    return Ok(terminal_429(model, bytes, retry_after));
                }
                Ok((status, bytes, _)) => {
                    let detail: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                    let message = text(&detail, "message");
                    last_error = format!(
                        "kiro {kind} failed ({status}){}",
                        if message.is_empty() {
                            String::new()
                        } else {
                            format!(": {message}")
                        }
                    );
                    if status < 500 && status != 429 {
                        return Err(forward_error_for(model, i64::from(status), last_error));
                    }
                }
                Err(error) => last_error = error,
            }
        }
        if unauthorized && !refreshed && !api_key {
            refreshed = true;
            creds = ensure_fresh(state, creds, true)
                .await
                .map_err(|message| forward_error_for(model, 401, message))?;
            continue;
        }
        if unauthorized {
            return Err(forward_error_for(
                model,
                401,
                "kiro credential rejected; reconnect Kiro".into(),
            ));
        }
        return Err(forward_error_for(model, 502, last_error));
    }
}

/// Incremental eventstream -> chat SSE transform:
/// content/reasoning/tool-input deltas emit as events
/// arrive; finish emits finish + usage + `[DONE]`.
/// Metadata-only / error events become an error
/// frame (peek fails over pre-commit when first).
pub(crate) struct KiroStreamTransform {
    model_id: String,
    id: String,
    created: i64,
    buffer: Vec<u8>,
    // flags: role_sent | saw_content | saw_tool | errored
    flags: u8,
    credits: f64,
    tool_index: BTreeMap<String, usize>,
}

impl KiroStreamTransform {
    pub(crate) fn new(model_id: &str) -> Self {
        Self {
            model_id: model_id.to_string(),
            id: format!("chatcmpl-kiro-{}", now_ms()),
            created: now_ms() / 1000,
            buffer: Vec::new(),
            flags: 0,
            credits: 0.0,
            tool_index: BTreeMap::new(),
        }
    }

    fn frame(&mut self, out: &mut String, delta: &Value, finish: &Value) {
        if self.flags & 1 == 0 {
            self.flags |= 1;
            let role = json!({
                "id": self.id, "object": "chat.completion.chunk",
                "created": self.created, "model": self.model_id,
                "choices": [{ "index": 0, "delta": { "role": "assistant" }, "finish_reason": null }]
            });
            let _ = write!(out, "data: {role}\n\n");
        }
        let chunk = json!({
            "id": self.id, "object": "chat.completion.chunk",
            "created": self.created, "model": self.model_id,
            "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }]
        });
        let _ = write!(out, "data: {chunk}\n\n");
    }

    fn error_frame(&mut self, out: &mut String, message: &str) {
        self.flags |= 8;
        let chunk = json!({ "error": { "message": message, "type": "api_error" } });
        let _ = write!(out, "data: {chunk}\n\n");
    }

    fn event(&mut self, event: &eventstream::Event, out: &mut String) {
        let payload: Value = serde_json::from_slice(&event.payload).unwrap_or(Value::Null);
        if event.message_type == "error" || event.message_type == "exception" {
            let message = text(&payload, "message");
            self.error_frame(
                out,
                &format!(
                    "kiro upstream error: {}",
                    if message.is_empty() {
                        event.kind.clone()
                    } else {
                        message
                    }
                ),
            );
            return;
        }
        match event.kind.as_str() {
            "assistantResponseEvent" => {
                let content = text(&payload, "content");
                if !content.is_empty() {
                    self.flags |= 2;
                    self.frame(out, &json!({ "content": content }), &Value::Null);
                }
            }
            "reasoningContentEvent" => {
                let mut chunk = text(&payload, "text");
                if chunk.is_empty() {
                    chunk = text(&payload, "content");
                }
                if !chunk.is_empty() {
                    self.frame(out, &json!({ "reasoning_content": chunk }), &Value::Null);
                }
            }
            "toolUseEvent" => {
                self.flags |= 4;
                let id = text(&payload, "toolUseId");
                let next = self.tool_index.len();
                let index = *self.tool_index.entry(id.clone()).or_insert(next);
                let name = text(&payload, "name");
                let input = match payload.get("input") {
                    Some(Value::String(chunk)) => chunk.clone(),
                    Some(other) if !other.is_null() => other.to_string(),
                    _ => String::new(),
                };
                let mut call = json!({
                    "index": index,
                    "function": { "arguments": input }
                });
                if index == next {
                    call["id"] = json!(id);
                    call["type"] = json!("function");
                    call["function"]["name"] = json!(name);
                } else if !name.is_empty() {
                    call["function"]["name"] = json!(name);
                }
                self.frame(out, &json!({ "tool_calls": [call] }), &Value::Null);
            }
            "meteringEvent" => {
                self.credits = payload
                    .get("usage")
                    .and_then(Value::as_f64)
                    .unwrap_or(self.credits);
            }
            _ => {}
        }
    }
}

impl crate::forward::stream::ByteTransform for KiroStreamTransform {
    fn push(&mut self, bytes: &[u8]) -> Result<Vec<u8>, String> {
        self.buffer.extend_from_slice(bytes);
        let (events, consumed) = eventstream::decode_partial(&self.buffer)?;
        self.buffer.drain(..consumed);
        let mut out = String::new();
        for event in &events {
            self.event(event, &mut out);
        }
        Ok(out.into_bytes())
    }

    fn finish(&mut self) -> Result<Vec<u8>, String> {
        let mut out = String::new();
        if !self.buffer.is_empty() {
            // Trailing partial frame: corrupt/truncated.
            let rest = std::mem::take(&mut self.buffer);
            match eventstream::decode(&rest) {
                Ok(events) => {
                    for event in &events {
                        self.event(event, &mut out);
                    }
                }
                Err(message) => self.error_frame(&mut out, &message),
            }
        }
        if self.flags & 8 != 0 {
            out.push_str("data: [DONE]\n\n");
            return Ok(out.into_bytes());
        }
        if self.flags & 6 == 0 {
            self.error_frame(&mut out, "kiro returned an empty response (metadata only)");
            out.push_str("data: [DONE]\n\n");
            return Ok(out.into_bytes());
        }
        let finish = if self.flags & 4 != 0 {
            "tool_calls"
        } else {
            "stop"
        };
        self.frame(&mut out, &json!({}), &json!(finish));
        let usage = json!({
            "id": self.id, "object": "chat.completion.chunk",
            "created": self.created, "model": self.model_id,
            "choices": [],
            "usage": {
                "prompt_tokens": 0, "completion_tokens": 0,
                "total_tokens": 0, "kiro_credits": self.credits
            }
        });
        let _ = write!(out, "data: {usage}\n\n");
        out.push_str("data: [DONE]\n\n");
        Ok(out.into_bytes())
    }
}

fn inference_headers(access: &str, api_key: bool) -> Vec<(String, String)> {
    let mut headers = identity_headers(access, "codewhispererstreaming");
    headers.push(("authorization".into(), format!("Bearer {access}")));
    headers.push(("content-type".into(), "application/json".into()));
    headers.push(("accept".into(), "application/vnd.amazon.eventstream".into()));
    if api_key {
        headers.push(("tokentype".into(), "API_KEY".into()));
    }
    headers
}

/// Live chat via Kiro: same auth/endpoint failover as
/// [`send_chat`], eventstream normalized incrementally
/// and peeked pre-commit. Error statuses drain bounded.
///
/// # Errors
/// Forward error with model identity.
pub async fn send_chat_live(
    state: &AppState,
    model: &ModelDef,
    parsed: &Value,
    warp_port: Option<u16>,
) -> Result<crate::forward::stream::SendOutcome, Box<ForwardError>> {
    use crate::forward::stream::{FIRST_FRAME_SECONDS, SendOutcome, transform_stream};
    let creds = load_credentials_for_model(state, &model.id)
        .map_err(|message| forward_error_for(model, 401, message))?;
    let mut creds = ensure_fresh(state, creds, false)
        .await
        .map_err(|message| forward_error_for(model, 401, message))?;
    let mut refreshed = false;
    loop {
        let data = KiroData::parse(&creds.data);
        let api_key = data.auth_method == "api-key";
        let profile = if api_key {
            ""
        } else {
            data.profile_arn.as_str()
        };
        let body = build_request(parsed, &model.id, profile);
        let mut last_error = String::new();
        let mut unauthorized = false;
        for kind in ["runtime", "codewhisperer", "q"] {
            let target = url(kind, data.region(), "/generateAssistantResponse");
            let headers = inference_headers(&creds.access, api_key);
            let dial_started = tokio::time::Instant::now();
            match super::stream_call_with_port(
                &target,
                &headers,
                body.to_string().into_bytes(),
                warp_port,
            )
            .await
            {
                Ok((status, raw, _)) if status < 400 => {
                    let normalized =
                        transform_stream(raw, Box::new(KiroStreamTransform::new(&model.id)));
                    let deadline =
                        dial_started + std::time::Duration::from_secs(FIRST_FRAME_SECONDS);
                    return crate::forward::stream::peek_live_outcome(
                        normalized,
                        status,
                        BTreeMap::new(),
                        &model.id,
                        "kiro",
                        deadline,
                    )
                    .await
                    .map_err(|message| forward_error_for(model, 502, message));
                }
                Ok((401 | 403, _, _)) => {
                    unauthorized = true;
                    break;
                }
                Ok((429, raw, retry_after)) if warp_port.is_some() => {
                    let bytes = crate::forward::stream::drain_bounded(raw, 1 << 20).await;
                    return Ok(SendOutcome::Buffered(terminal_429(
                        model,
                        bytes,
                        retry_after,
                    )));
                }
                Ok((status, raw, _)) => {
                    let bytes = crate::forward::stream::drain_bounded(raw, 1 << 20).await;
                    let detail: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                    let message = text(&detail, "message");
                    last_error = format!(
                        "kiro {kind} failed ({status}){}",
                        if message.is_empty() {
                            String::new()
                        } else {
                            format!(": {message}")
                        }
                    );
                    if status < 500 && status != 429 {
                        return Err(forward_error_for(model, i64::from(status), last_error));
                    }
                }
                Err(error) => last_error = error,
            }
        }
        if unauthorized && !refreshed && !api_key {
            refreshed = true;
            creds = ensure_fresh(state, creds, true)
                .await
                .map_err(|message| forward_error_for(model, 401, message))?;
            continue;
        }
        if unauthorized {
            return Err(forward_error_for(
                model,
                401,
                "kiro credential rejected; reconnect Kiro".into(),
            ));
        }
        return Err(forward_error_for(model, 502, last_error));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warp_429_terminal_verbatim() {
        let model = ModelDef {
            id: "kr/auto".into(),
            source: "kiro".into(),
            ..ModelDef::default()
        };
        let reply = terminal_429(&model, br#"{"message":"quota"}"#.to_vec(), Some(42));
        assert_eq!(reply.status, 429);
        assert!(reply.warp_429_terminal);
        assert_eq!(reply.body, br#"{"message":"quota"}"#);
        assert_eq!(reply.headers["retry-after"], "42");
    }

    #[test]
    fn request_translation() {
        let parsed = json!({
            "messages": [
                {"role": "system", "content": "Be terse"},
                {"role": "user", "content": "hi"},
                {"role": "assistant", "content": "",
                 "tool_calls": [{"id": "t1", "type": "function",
                    "function": {"name": "read", "arguments": "{\"p\":1}"}}]},
                {"role": "tool", "tool_call_id": "t1", "content": "file body"},
                {"role": "user", "content": "summarize"}
            ],
            "tools": [{"type": "function", "function": {
                "name": "read", "description": "read file",
                "parameters": {"type": "object"}}}]
        });
        let body = build_request(&parsed, "kr/claude-sonnet-4.5-thinking", "arn:aws:x");
        assert_eq!(body["systemPrompt"], "Be terse");
        assert_eq!(body["profileArn"], "arn:aws:x");
        let state = &body["conversationState"];
        assert_eq!(
            state["currentMessage"]["userInputMessage"]["modelId"],
            "claude-sonnet-4.5"
        );
        assert_eq!(
            state["currentMessage"]["userInputMessage"]["content"],
            "summarize"
        );
        let history = state["history"].as_array().unwrap();
        assert_eq!(history.len(), 2);
        assert_eq!(
            history[1]["assistantResponseMessage"]["toolUses"][0]["name"],
            "read"
        );
        // Tool result attaches to the next user turn (current).
        assert_eq!(
            state["currentMessage"]["userInputMessage"]["userInputMessageContext"]["toolResults"]
                [0]["toolUseId"],
            "t1"
        );
    }

    #[test]
    fn eventstream_to_completion() {
        let mut bytes = eventstream::encode("reasoningContentEvent", br#"{"text":"thinking"}"#);
        bytes.extend(eventstream::encode(
            "assistantResponseEvent",
            br#"{"content":"Hel"}"#,
        ));
        bytes.extend(eventstream::encode(
            "assistantResponseEvent",
            br#"{"content":"lo"}"#,
        ));
        bytes.extend(eventstream::encode(
            "toolUseEvent",
            br#"{"toolUseId":"t1","name":"read","input":"{\"p\":"}"#,
        ));
        bytes.extend(eventstream::encode(
            "toolUseEvent",
            br#"{"toolUseId":"t1","input":"1}"}"#,
        ));
        bytes.extend(eventstream::encode("meteringEvent", br#"{"usage":1.3}"#));
        let (content, reasoning, tools, credits) = decode_events(&bytes).expect("decode");
        assert_eq!(content, "Hello");
        assert_eq!(reasoning, "thinking");
        assert_eq!(tools[0]["function"]["arguments"], "{\"p\":1}");
        assert!((credits - 1.3).abs() < f64::EPSILON);
        // Metadata-only = named empty error.
        let empty = eventstream::encode("metadataEvent", b"{}");
        assert!(decode_events(&empty).unwrap_err().contains("empty"));
    }
}
