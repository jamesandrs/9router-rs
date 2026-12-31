//! Antigravity chat translation: `OpenAI` -> CCA envelope,
//! Gemini response/SSE -> `OpenAI`.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use router_providers::zen_catalog::ModelDef;
use serde_json::{Value, json};

use super::schema::gemini_tool_parameters;
use super::{
    AgData, CONSUMER_PROJECT, ag_headers_track, call_with_port, credential_ids_for_model,
    ensure_fresh, ensure_project_budget, hosts, load_credentials_for, text,
};
use crate::forward::auth::{ForwardError, UpstreamReply, forward_error_for};
use crate::{AppState, now_ms};

fn content_parts(content: &Value) -> Vec<Value> {
    match content {
        Value::String(text) if !text.is_empty() => vec![json!({ "text": text })],
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| {
                if let Some(text) = part.get("text").and_then(Value::as_str) {
                    return Some(json!({ "text": text }));
                }
                let url = part.pointer("/image_url/url").and_then(Value::as_str)?;
                let (meta, data) = url.split_once(',')?;
                let mime = meta
                    .strip_prefix("data:")?
                    .split(';')
                    .next()
                    .unwrap_or("image/png");
                Some(json!({ "inlineData": { "mimeType": mime, "data": data } }))
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Clean CCA wire id: catalog `upstreamModelId` values
/// carry a synthetic `(tier)` suffix (`gemini-helium-
/// high(high)`) that upstream rejects on some lanes
/// (9router firsthand); the tier rides `thinkingLevel`.
fn wire_model_id(model_id: &str) -> &str {
    let bare = model_id.strip_prefix("ag/").unwrap_or(model_id);
    match bare.rsplit_once('(') {
        Some((head, tail)) if tail.ends_with(')') && !head.is_empty() => head,
        _ => bare,
    }
}

/// Thinking level for one CCA request. Tiered wire ids
/// own the level (`-low`/`-medium`/`-high`/`-xhigh`,
/// bare `gemini-helium` = high per catalog); otherwise
/// an explicit caller effort maps across. CCA accepts
/// LOW/MEDIUM/HIGH only, so minimal clamps to LOW and
/// xhigh/max to HIGH (`OmniRoute` Helium levels; numeric
/// `thinkingBudget` is rejected on Helium). Harry
/// device 2026-12-30: `gemini-helium-high` 502ed via
/// API while `-low` answered — no `thinkingConfig`
/// was sent at all.
fn thinking_level(parsed: &Value, wire: &str) -> Option<&'static str> {
    let lower = wire.to_ascii_lowercase();
    if lower.contains("gemini") {
        for (suffix, level) in [
            ("-xhigh", "HIGH"),
            ("-high", "HIGH"),
            ("-medium", "MEDIUM"),
            ("-low", "LOW"),
            ("-minimal", "LOW"),
        ] {
            if lower.ends_with(suffix) {
                return Some(level);
            }
        }
        if lower == "gemini-helium" {
            return Some("HIGH");
        }
    }
    let effort = parsed
        .get("reasoning_effort")
        .and_then(Value::as_str)
        .or_else(|| parsed.pointer("/reasoning/effort").and_then(Value::as_str))
        .or_else(|| {
            parsed
                .pointer("/output_config/effort")
                .and_then(Value::as_str)
        })?;
    match effort.to_ascii_lowercase().as_str() {
        "minimal" | "low" => Some("LOW"),
        "medium" => Some("MEDIUM"),
        "high" | "xhigh" | "max" => Some("HIGH"),
        _ => None,
    }
}

fn add_generation_and_tools(request: &mut Value, parsed: &Value, wire: &str) {
    let mut generation = serde_json::Map::new();
    if let Some(temp) = parsed.get("temperature") {
        generation.insert("temperature".into(), temp.clone());
    }
    if let Some(max) = parsed
        .get("max_tokens")
        .or_else(|| parsed.get("max_completion_tokens"))
        .or_else(|| parsed.get("maxTokens"))
    {
        // CCA wire profiles cap output at 65536; larger
        // caller values (agent clients) fail upstream.
        let capped = max
            .as_u64()
            .map_or_else(|| max.clone(), |n| json!(n.min(65_536)));
        generation.insert("maxOutputTokens".into(), capped);
    }
    if let Some(level) = thinking_level(parsed, wire) {
        generation.insert(
            "thinkingConfig".into(),
            json!({ "thinkingLevel": level, "includeThoughts": true }),
        );
    }
    if !generation.is_empty() {
        request["generationConfig"] = Value::Object(generation);
    }
    let declarations: Vec<Value> = parsed
        .get("tools")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|tool| {
            let function = tool.get("function").unwrap_or(&tool);
            let name = text(function, "name");
            if name.is_empty() {
                return None;
            }
            Some(json!({
                "name": name,
                "description": text(function, "description"),
                // Never verbatim: JSON-Schema unions /
                // keywords 400 the Gemini Schema proto.
                "parameters": gemini_tool_parameters(
                    function.get("parameters")
                        .or_else(|| function.get("input_schema")),
                ),
            }))
        })
        .collect();
    if !declarations.is_empty() {
        request["tools"] = json!([{ "functionDeclarations": declarations }]);
    }
}

/// `OpenAI` messages/tools -> Gemini `request` + CCA
/// envelope. Tool results ride `functionResponse` parts.
#[must_use]
pub fn build_envelope(parsed: &Value, model_id: &str, project: &str) -> Value {
    let upstream = wire_model_id(model_id);
    let mut system = String::new();
    let mut contents: Vec<Value> = Vec::new();
    for message in parsed
        .get("messages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
    {
        let role = text(&message, "role");
        let content = message.get("content").cloned().unwrap_or(Value::Null);
        match role.as_str() {
            "system" | "developer" => {
                for part in content_parts(&content) {
                    if let Some(text) = part.get("text").and_then(Value::as_str) {
                        if !system.is_empty() {
                            system.push('\n');
                        }
                        system.push_str(text);
                    }
                }
            }
            "tool" => {
                let name = {
                    let named = text(&message, "name");
                    if named.is_empty() {
                        text(&message, "tool_call_id")
                    } else {
                        named
                    }
                };
                let output = content_parts(&content)
                    .iter()
                    .filter_map(|p| p.get("text").and_then(Value::as_str).map(str::to_string))
                    .collect::<Vec<_>>()
                    .join("\n");
                contents.push(json!({
                    "role": "user",
                    "parts": [{ "functionResponse": {
                        "name": name,
                        "response": { "output": output },
                    }}],
                }));
            }
            "assistant" => {
                let mut parts = content_parts(&content);
                for call in message
                    .get("tool_calls")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default()
                {
                    let args = call
                        .pointer("/function/arguments")
                        .and_then(Value::as_str)
                        .unwrap_or("{}");
                    // Replay the real thought signature when
                    // the client kept it; dummy skip-validator
                    // otherwise (Gemini 3 rejects unsigned
                    // functionCall history, omp 400).
                    let signature = call
                        .pointer("/extra_content/google/thought_signature")
                        .and_then(Value::as_str)
                        .filter(|sig| !sig.is_empty())
                        .unwrap_or("skip_thought_signature_validator");
                    parts.push(json!({
                        "functionCall": {
                            "name": call.pointer("/function/name").and_then(Value::as_str).unwrap_or_default(),
                            "args": serde_json::from_str::<Value>(args).unwrap_or_else(|_| json!({})),
                        },
                        "thoughtSignature": signature,
                    }));
                }
                if parts.is_empty() {
                    parts.push(json!({ "text": "" }));
                }
                contents.push(json!({ "role": "model", "parts": parts }));
            }
            _ => {
                let parts = content_parts(&content);
                contents.push(json!({
                    "role": "user",
                    "parts": if parts.is_empty() { vec![json!({ "text": "" })] } else { parts },
                }));
            }
        }
    }
    let mut request = json!({ "contents": contents });
    if !system.is_empty() {
        request["systemInstruction"] = json!({ "parts": [{ "text": system }] });
    }
    add_generation_and_tools(&mut request, parsed, upstream);
    json!({
        "project": project,
        "model": upstream,
        "requestId": format!("agent-{}", now_ms()),
        "userAgent": "antigravity",
        // No requestType on text: the "agent" lane is a
        // rate-limited bucket answering bare false-429
        // RESOURCE_EXHAUSTED (minhgv/9router firsthand);
        // official consumer client omits it.
        "request": request,
    })
}

/// Decode one Gemini response object (already unwrapped
/// from `response`) into content/reasoning/tool calls.
fn decode_response(value: &Value) -> (String, String, Vec<Value>) {
    let mut content = String::new();
    let mut reasoning = String::new();
    let mut tools = Vec::new();
    let parts = value
        .pointer("/candidates/0/content/parts")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for part in parts {
        if let Some(call) = part.get("functionCall") {
            let mut tool = json!({
                "id": format!("call_{}", tools.len()),
                "type": "function",
                "function": {
                    "name": text(call, "name"),
                    "arguments": call.get("args").cloned().unwrap_or_else(|| json!({})).to_string(),
                },
            });
            // Preserve thoughtSignature for client replay.
            if let Some(signature) = part
                .get("thoughtSignature")
                .and_then(Value::as_str)
                .filter(|sig| !sig.is_empty())
            {
                tool["extra_content"] = json!({
                    "google": { "thought_signature": signature }
                });
            }
            tools.push(tool);
        } else if let Some(text) = part.get("text").and_then(Value::as_str) {
            if part.get("thought").and_then(Value::as_bool) == Some(true) {
                reasoning.push_str(text);
            } else {
                content.push_str(text);
            }
        }
    }
    (content, reasoning, tools)
}

/// Parse SSE `data:` frames (each `{"response": {...}}`).
///
/// # Errors
/// Empty completion is a named error.
pub fn decode_sse(bytes: &[u8]) -> Result<(String, String, Vec<Value>), String> {
    let raw = String::from_utf8_lossy(bytes);
    let mut content = String::new();
    let mut reasoning = String::new();
    let mut tools = Vec::new();
    for line in raw.lines() {
        let Some(payload) = line.strip_prefix("data:") else {
            continue;
        };
        let payload = payload.trim();
        if payload.is_empty() || payload == "[DONE]" {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(payload) else {
            continue;
        };
        let inner = value.get("response").unwrap_or(&value);
        let (c, r, t) = decode_response(inner);
        content.push_str(&c);
        reasoning.push_str(&r);
        tools.extend(t);
    }
    if content.is_empty() && tools.is_empty() {
        return Err("antigravity returned an empty response".into());
    }
    Ok((content, reasoning, tools))
}

/// Decode one inference body (SSE or JSON envelope).
fn decode_inference(stream: bool, bytes: &[u8]) -> Result<(String, String, Vec<Value>), String> {
    if stream {
        return decode_sse(bytes);
    }
    let value: Value = serde_json::from_slice(bytes).unwrap_or(Value::Null);
    let (content, reasoning, tools) = decode_response(value.get("response").unwrap_or(&value));
    if content.is_empty() && tools.is_empty() {
        return Err("antigravity returned an empty response".into());
    }
    Ok((content, reasoning, tools))
}

fn reply(
    model: &ModelDef,
    stream: bool,
    content: &str,
    reasoning: &str,
    tool_calls: &[Value],
    connection_id: &str,
) -> UpstreamReply {
    let mut message = json!({ "role": "assistant", "content": content });
    if !reasoning.is_empty() {
        message["reasoning_content"] = json!(reasoning);
    }
    if !tool_calls.is_empty() {
        message["tool_calls"] = json!(tool_calls);
    }
    let finish = if tool_calls.is_empty() {
        "stop"
    } else {
        "tool_calls"
    };
    let (body, content_type) = if stream {
        let id = format!("chatcmpl-ag-{}", now_ms());
        let created = now_ms() / 1000;
        let mut out = String::new();
        let mut frame = |delta: Value, finish: Value| {
            let chunk = json!({
                "id": id, "object": "chat.completion.chunk", "created": created,
                "model": model.id,
                "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }],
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
            let mut delta = call.clone();
            delta["index"] = json!(index);
            frame(json!({ "tool_calls": [delta] }), Value::Null);
        }
        frame(json!({}), json!(finish));
        out.push_str("data: [DONE]\n\n");
        (out.into_bytes(), "text/event-stream")
    } else {
        let body = json!({
            "id": format!("chatcmpl-ag-{}", now_ms()),
            "object": "chat.completion",
            "created": now_ms() / 1000,
            "model": model.id,
            "choices": [{
                "index": 0, "message": message, "finish_reason": finish,
            }],
            "usage": { "prompt_tokens": 0, "completion_tokens": 0, "total_tokens": 0 },
        });
        (body.to_string().into_bytes(), "application/json")
    };
    UpstreamReply {
        status: 200,
        content_type: Some(content_type.into()),
        headers: BTreeMap::new(),
        body,
        model_id: model.id.clone(),
        source: "antigravity".into(),
        connection_id: connection_id.to_string(),
        responses_wire: false,
        extra_activity: Vec::new(),
        guardrail_stream_block: false,
        warp_429_terminal: false,
    }
}

/// Forward error naming the serving account, so the
/// detailed log row carries `connectionId` + account
/// instead of an anonymous 401.
fn ag_error(
    model: &ModelDef,
    status: i64,
    message: String,
    connection_id: &str,
) -> Box<ForwardError> {
    let mut error = forward_error_for(model, status, message);
    error.connection_id = connection_id.to_string();
    error
}

/// Bounded upstream `error.message` from an error body
/// (empty when absent): auth failures used to discard
/// this, leaving only "credential rejected" in the log.
fn upstream_message(bytes: &[u8]) -> String {
    let detail: Value = serde_json::from_slice(bytes).unwrap_or(Value::Null);
    detail
        .pointer("/error/message")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .chars()
        .take(256)
        .collect()
}

/// Verbatim terminal 429 for a Warp-lane inference:
/// Antigravity 429 is account quota, not egress IP —
/// no burn, no reactive rotation, no host/connect
/// retry, and `warp_429_terminal` stops the outer
/// attempt driver redialing. Body + Retry-After kept.
fn terminal_429(
    model: &ModelDef,
    body: Vec<u8>,
    retry_after: Option<u64>,
    connection_id: &str,
) -> UpstreamReply {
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
        source: "antigravity".into(),
        connection_id: connection_id.to_string(),
        responses_wire: false,
        extra_activity: Vec::new(),
        guardrail_stream_block: false,
        warp_429_terminal: true,
    }
}

/// Load + refresh-if-due + best-effort project resolve
/// for one candidate account. Chat answered with an
/// empty project on Harry's device, so a resolve failure
/// must not block a working lane; success persists for
/// sync/usage.
async fn prepare_account(
    state: &AppState,
    model: &ModelDef,
    connection_id: &str,
) -> Result<crate::providers::oauth::OAuthCredentials, Box<ForwardError>> {
    let creds = load_credentials_for(state, Some(connection_id))
        .map_err(|m| ag_error(model, 401, m, connection_id))?;
    let creds = ensure_fresh(state, creds, false)
        .await
        .map_err(|m| ag_error(model, 401, m, connection_id))?;
    Ok(ensure_project_budget(state, creds.clone(), 3)
        .await
        .unwrap_or(creds))
}

/// Terminal auth error for one candidate: account +
/// bounded upstream detail, for client and detailed log.
fn credential_rejected(
    model: &ModelDef,
    connection_id: &str,
    auth_detail: &str,
) -> Box<ForwardError> {
    crate::oauth::record_refresh_status(connection_id, false, "401 after refresh; reconnect");
    ag_error(
        model,
        401,
        format!(
            "AntigravityCLI credential rejected for account {connection_id} \
             after refresh; reconnect{}",
            if auth_detail.is_empty() {
                String::new()
            } else {
                format!(": {auth_detail}")
            }
        ),
        connection_id,
    )
}

/// Chat via Cloud Code Assist: credential candidates in
/// selection order (model owners first), each with
/// refresh-if-due, daily -> prod host failover, and one
/// forced-refresh retry on 401/403. An account whose
/// credential is still rejected after refresh fails over
/// to the next signed-in account instead of terminally
/// 401ing the request; non-auth errors return at once.
/// Playground and API share this exact selection.
///
/// # Errors
/// Forward error with model + serving-account identity.
pub async fn send_chat(
    state: &AppState,
    model: &ModelDef,
    parsed: &Value,
    warp_port: Option<u16>,
) -> Result<UpstreamReply, Box<ForwardError>> {
    let ids = credential_ids_for_model(state, &model.id);
    if ids.is_empty() {
        return Err(forward_error_for(
            model,
            401,
            "no active Antigravity connection; connect first".into(),
        ));
    }
    let mut last_auth: Option<Box<ForwardError>> = None;
    for id in &ids {
        match send_chat_account(state, model, parsed, warp_port, id).await {
            Ok(reply) => return Ok(reply),
            Err(error) if error.status == 401 => last_auth = Some(error),
            Err(error) => return Err(error),
        }
    }
    match last_auth {
        Some(error) => Err(error),
        None => Err(ag_error(
            model,
            401,
            "no active Antigravity connection; connect first".to_string(),
            "",
        )),
    }
}

async fn send_chat_account(
    state: &AppState,
    model: &ModelDef,
    parsed: &Value,
    warp_port: Option<u16>,
    connection_id: &str,
) -> Result<UpstreamReply, Box<ForwardError>> {
    let stream = parsed
        .get("stream")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut creds = prepare_account(state, model, connection_id).await?;
    let mut refreshed = false;
    loop {
        let data = AgData::parse(&creds.data);
        // Empty stored project (onboard 429): consumer
        // accounts generate under the shared project.
        let project = if data.project.is_empty() {
            CONSUMER_PROJECT
        } else {
            &data.project
        };
        let envelope = build_envelope(parsed, &model.id, project);
        let method = if stream {
            "streamGenerateContent?alt=sse"
        } else {
            "generateContent"
        };
        let mut last_error = String::new();
        let mut unauthorized = false;
        let mut auth_detail = String::new();
        for host in hosts() {
            let target = format!("{host}/v1internal:{method}");
            let mut headers = ag_headers_track(&creds.access, project == CONSUMER_PROJECT);
            // Inference identity parity (never on
            // load/onboard): request source + client
            // metadata, as the IDE sends on generate.
            headers.push(("x-request-source".into(), "local".into()));
            headers.push((
                "client-metadata".into(),
                "ideType=ANTIGRAVITY,platform=LINUX,pluginType=GEMINI".into(),
            ));
            // Inference POST only through Warp;
            // ensure_fresh/ensure_project stayed direct.
            let outcome = call_with_port(
                &target,
                &headers,
                envelope.to_string().into_bytes(),
                warp_port,
            )
            .await;
            match outcome {
                Ok((status, bytes, _)) if status < 400 => {
                    let (content, reasoning, tools) = decode_inference(stream, &bytes)
                        .map_err(|m| ag_error(model, 502, m, connection_id))?;
                    return Ok(reply(
                        model,
                        stream,
                        &content,
                        &reasoning,
                        &tools,
                        connection_id,
                    ));
                }
                Ok((401 | 403, bytes, _)) => {
                    unauthorized = true;
                    auth_detail = upstream_message(&bytes);
                    break;
                }
                Ok((429, bytes, retry_after)) if warp_port.is_some() => {
                    return Ok(terminal_429(model, bytes, retry_after, connection_id));
                }
                Ok((status, bytes, _)) => {
                    let message = upstream_message(&bytes);
                    last_error = format!(
                        "antigravity failed ({status}){}",
                        if message.is_empty() {
                            String::new()
                        } else {
                            format!(": {message}")
                        }
                    );
                    if status < 500 && status != 429 {
                        return Err(ag_error(
                            model,
                            i64::from(status),
                            last_error,
                            connection_id,
                        ));
                    }
                }
                Err(error) => last_error = error,
            }
        }
        if unauthorized && !refreshed {
            refreshed = true;
            creds = ensure_fresh(state, creds, true)
                .await
                .map_err(|m| ag_error(model, 401, m, connection_id))?;
            continue;
        }
        if unauthorized {
            return Err(credential_rejected(model, connection_id, &auth_detail));
        }
        return Err(ag_error(model, 502, last_error, connection_id));
    }
}

/// Incremental Gemini SSE -> chat SSE transform:
/// content/reasoning/tool deltas emit per frame;
/// finish emits finish + `[DONE]`; empty/error
/// completions become an error frame.
pub(crate) struct AgStreamTransform {
    model_id: String,
    id: String,
    created: i64,
    partial: String,
    // flags: role_sent | saw_content | saw_tool | errored
    flags: u8,
    tool_count: usize,
}

impl AgStreamTransform {
    pub(crate) fn new(model_id: &str) -> Self {
        Self {
            model_id: model_id.to_string(),
            id: format!("chatcmpl-ag-{}", now_ms()),
            created: now_ms() / 1000,
            partial: String::new(),
            flags: 0,
            tool_count: 0,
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

    fn line(&mut self, line: &str, out: &mut String) {
        let Some(payload) = line.strip_prefix("data:") else {
            return;
        };
        let payload = payload.trim();
        if payload.is_empty() || payload == "[DONE]" {
            return;
        }
        let Ok(value) = serde_json::from_str::<Value>(payload) else {
            return;
        };
        if let Some(message) = value
            .pointer("/error/message")
            .and_then(Value::as_str)
            .filter(|m| !m.is_empty())
        {
            self.flags |= 8;
            let chunk = json!({ "error": { "message": message, "type": "api_error" } });
            let _ = write!(out, "data: {chunk}\n\n");
            return;
        }
        let inner = value.get("response").unwrap_or(&value);
        let (content, reasoning, tools) = decode_response(inner);
        if !reasoning.is_empty() {
            self.frame(
                out,
                &json!({ "reasoning_content": reasoning }),
                &Value::Null,
            );
        }
        if !content.is_empty() {
            self.flags |= 2;
            self.frame(out, &json!({ "content": content }), &Value::Null);
        }
        for call in tools {
            self.flags |= 4;
            let mut delta = call;
            delta["index"] = json!(self.tool_count);
            self.tool_count += 1;
            self.frame(out, &json!({ "tool_calls": [delta] }), &Value::Null);
        }
    }
}

impl crate::forward::stream::ByteTransform for AgStreamTransform {
    fn push(&mut self, bytes: &[u8]) -> Result<Vec<u8>, String> {
        self.partial.push_str(&String::from_utf8_lossy(bytes));
        let mut out = String::new();
        while let Some(at) = self.partial.find('\n') {
            let line: String = self.partial.drain(..=at).collect();
            self.line(line.trim_end(), &mut out);
        }
        Ok(out.into_bytes())
    }

    fn finish(&mut self) -> Result<Vec<u8>, String> {
        let mut out = String::new();
        if !self.partial.is_empty() {
            let rest = std::mem::take(&mut self.partial);
            self.line(rest.trim_end(), &mut out);
        }
        if self.flags & 8 != 0 {
            out.push_str("data: [DONE]\n\n");
            return Ok(out.into_bytes());
        }
        if self.flags & 6 == 0 {
            let chunk = json!({
                "error": {
                    "message": "antigravity returned an empty response",
                    "type": "api_error"
                }
            });
            let _ = write!(out, "data: {chunk}\n\n");
            out.push_str("data: [DONE]\n\n");
            return Ok(out.into_bytes());
        }
        let finish = if self.flags & 4 != 0 {
            "tool_calls"
        } else {
            "stop"
        };
        self.frame(&mut out, &json!({}), &json!(finish));
        out.push_str("data: [DONE]\n\n");
        Ok(out.into_bytes())
    }
}

fn inference_headers(access: &str, consumer: bool) -> Vec<(String, String)> {
    let mut headers = ag_headers_track(access, consumer);
    headers.push(("x-request-source".into(), "local".into()));
    headers.push((
        "client-metadata".into(),
        "ideType=ANTIGRAVITY,platform=LINUX,pluginType=GEMINI".into(),
    ));
    headers
}

/// Live chat via Cloud Code Assist: same credential
/// selection + auth failover as [`send_chat`] (the API
/// streaming surface must not diverge from playground),
/// Gemini SSE normalized incrementally and peeked
/// pre-commit — auth rejection happens pre-commit, so
/// the next account can still take the request.
///
/// # Errors
/// Forward error with model + serving-account identity.
pub async fn send_chat_live(
    state: &AppState,
    model: &ModelDef,
    parsed: &Value,
    warp_port: Option<u16>,
) -> Result<crate::forward::stream::SendOutcome, Box<ForwardError>> {
    let ids = credential_ids_for_model(state, &model.id);
    if ids.is_empty() {
        return Err(forward_error_for(
            model,
            401,
            "no active Antigravity connection; connect first".into(),
        ));
    }
    let mut last_auth: Option<Box<ForwardError>> = None;
    for id in &ids {
        match send_chat_live_account(state, model, parsed, warp_port, id).await {
            Ok(outcome) => return Ok(outcome),
            Err(error) if error.status == 401 => last_auth = Some(error),
            Err(error) => return Err(error),
        }
    }
    match last_auth {
        Some(error) => Err(error),
        None => Err(ag_error(
            model,
            401,
            "no active Antigravity connection; connect first".to_string(),
            "",
        )),
    }
}

async fn send_chat_live_account(
    state: &AppState,
    model: &ModelDef,
    parsed: &Value,
    warp_port: Option<u16>,
    connection_id: &str,
) -> Result<crate::forward::stream::SendOutcome, Box<ForwardError>> {
    use crate::forward::stream::{FIRST_FRAME_SECONDS, SendOutcome, transform_stream};
    let mut creds = prepare_account(state, model, connection_id).await?;
    let mut refreshed = false;
    loop {
        let data = AgData::parse(&creds.data);
        let project = if data.project.is_empty() {
            CONSUMER_PROJECT
        } else {
            &data.project
        };
        let envelope = build_envelope(parsed, &model.id, project);
        let mut last_error = String::new();
        let mut unauthorized = false;
        let mut auth_detail = String::new();
        for host in hosts() {
            let target = format!("{host}/v1internal:streamGenerateContent?alt=sse");
            let headers = inference_headers(&creds.access, project == CONSUMER_PROJECT);
            let dial_started = tokio::time::Instant::now();
            let outcome = super::stream_call_with_port(
                &target,
                &headers,
                envelope.to_string().into_bytes(),
                warp_port,
            )
            .await;
            match outcome {
                Ok((status, raw, _)) if status < 400 => {
                    let normalized =
                        transform_stream(raw, Box::new(AgStreamTransform::new(&model.id)));
                    let deadline =
                        dial_started + std::time::Duration::from_secs(FIRST_FRAME_SECONDS);
                    return crate::forward::stream::peek_live_outcome(
                        normalized,
                        status,
                        BTreeMap::new(),
                        &model.id,
                        "antigravity",
                        connection_id,
                        deadline,
                    )
                    .await
                    .map_err(|message| ag_error(model, 502, message, connection_id));
                }
                Ok((401 | 403, raw, _)) => {
                    unauthorized = true;
                    let bytes = crate::forward::stream::drain_bounded(raw, 1 << 20).await;
                    auth_detail = upstream_message(&bytes);
                    break;
                }
                Ok((429, raw, retry_after)) if warp_port.is_some() => {
                    let bytes = crate::forward::stream::drain_bounded(raw, 1 << 20).await;
                    return Ok(SendOutcome::Buffered(terminal_429(
                        model,
                        bytes,
                        retry_after,
                        connection_id,
                    )));
                }
                Ok((status, raw, _)) => {
                    let bytes = crate::forward::stream::drain_bounded(raw, 1 << 20).await;
                    let message = upstream_message(&bytes);
                    last_error = format!(
                        "antigravity failed ({status}){}",
                        if message.is_empty() {
                            String::new()
                        } else {
                            format!(": {message}")
                        }
                    );
                    if status < 500 && status != 429 {
                        return Err(ag_error(
                            model,
                            i64::from(status),
                            last_error,
                            connection_id,
                        ));
                    }
                }
                Err(error) => last_error = error,
            }
        }
        if unauthorized && !refreshed {
            refreshed = true;
            creds = ensure_fresh(state, creds, true)
                .await
                .map_err(|m| ag_error(model, 401, m, connection_id))?;
            continue;
        }
        if unauthorized {
            return Err(credential_rejected(model, connection_id, &auth_detail));
        }
        return Err(ag_error(model, 502, last_error, connection_id));
    }
}

#[cfg(test)]
mod tests {
    use super::{ModelDef, ag_error, terminal_429, upstream_message};

    #[test]
    fn auth_error_names_account_and_upstream_detail() {
        let model = ModelDef {
            id: "ag/gemini-3-flash".into(),
            source: "antigravity".into(),
            ..ModelDef::default()
        };
        let detail = upstream_message(
            br#"{"error":{"code":401,"message":"Request had invalid authentication credentials"}}"#,
        );
        assert_eq!(detail, "Request had invalid authentication credentials");
        assert_eq!(upstream_message(b"not json"), "");
        let error = ag_error(&model, 401, detail, "antigravity-abc");
        assert_eq!(error.status, 401);
        assert_eq!(error.connection_id, "antigravity-abc");
        assert_eq!(error.source, "antigravity");
    }

    #[test]
    fn warp_429_terminal_verbatim() {
        let model = ModelDef {
            id: "ag/gemini-3-flash".into(),
            source: "antigravity".into(),
            ..ModelDef::default()
        };
        let reply = terminal_429(
            &model,
            br#"{"error":{"code":429}}"#.to_vec(),
            Some(7),
            "antigravity-abc",
        );
        assert_eq!(reply.status, 429);
        assert!(reply.warp_429_terminal);
        assert_eq!(reply.headers["retry-after"], "7");
        assert_eq!(reply.connection_id, "antigravity-abc");
    }
}
